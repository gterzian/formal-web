//! <https://w3c.github.io/FileAPI/#APIASynch>

use std::cell::Cell;
use std::rc::Rc;

use ipc_messages::filesystem::{FileSystemError, FileSystemRequest};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::dom::event::{EventTarget, EventTargetAccess};
use crate::dom::fire_event;
use crate::fileapi::blob::{Blob, blob_from_js_value, bytes_to_js_value, start_get_stream};
use crate::filesystem::realm::{
    PromiseKind, error_value, file_system_realm_info, send_file_system_request,
    with_file_system_realm,
};
use crate::html::event_loop::Task;
use crate::js::Types;
use crate::js::platform_objects::{log_tla_event_with_environment, with_global_scope};
use crate::webidl::dom_exception::invalid_state_error_value;

type JsValue = <Types as JsTypes>::JsValue;

pub(crate) const EMPTY: u16 = 0;
pub(crate) const LOADING: u16 = 1;
pub(crate) const DONE: u16 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileReaderOperation {
    ArrayBuffer,
    BinaryString,
    Text(Option<String>),
    DataUrl,
}

/// <https://w3c.github.io/FileAPI/#dfn-filereader>
#[gc_struct]
pub(crate) struct FileReader {
    /// <https://dom.spec.whatwg.org/#interface-eventtarget>
    pub(crate) event_target: EventTarget,

    /// <https://w3c.github.io/FileAPI/#filereader-state>
    #[ignore_trace]
    pub(crate) state: Rc<Cell<u16>>,

    /// <https://w3c.github.io/FileAPI/#filereader-result>
    result: GcCell<Option<JsValue>>,

    /// <https://w3c.github.io/FileAPI/#filereader-error>
    error: GcCell<Option<JsValue>>,

    #[ignore_trace]
    generation: Rc<Cell<u64>>,
}

impl EventTargetAccess for FileReader {
    fn get_event_target(&self, _ec: &mut dyn ExecutionContext<Types>) -> EventTarget {
        self.event_target.clone()
    }
}

impl FileReader {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>) -> Self {
        Self {
            event_target: EventTarget::new(ec),
            state: Rc::new(Cell::new(EMPTY)),
            result: gc_cell_new(None, ec),
            error: gc_cell_new(None, ec),
            generation: Rc::new(Cell::new(0)),
        }
    }

    /// <https://w3c.github.io/FileAPI/#dom-filereader-readystate>
    pub(crate) fn ready_state(&self) -> u16 {
        // The readyState attribute’s getter, when invoked, switches on this’s
        // state and runs the associated step: EMPTY -> return EMPTY,
        // LOADING -> return LOADING, DONE -> return DONE.
        self.state.get()
    }

    /// <https://w3c.github.io/FileAPI/#dom-filereader-result>
    pub(crate) fn result_value(&self, ec: &mut dyn ExecutionContext<Types>) -> JsValue {
        // The result attribute’s getter, when invoked, must return this’s result.
        match self.result.get(ec) {
            Some(value) => value,
            None => ec.value_null(),
        }
    }

    /// <https://w3c.github.io/FileAPI/#dom-filereader-error>
    pub(crate) fn error_value(&self, ec: &mut dyn ExecutionContext<Types>) -> JsValue {
        // The error attribute’s getter, when invoked, must return this’s error.
        match self.error.get(ec) {
            Some(value) => value,
            None => ec.value_null(),
        }
    }

    /// <https://w3c.github.io/FileAPI/#readOperation>
    pub(crate) fn read_operation(
        &self,
        blob: Blob,
        operation: FileReaderOperation,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: If fr’s state is "loading", throw an InvalidStateError DOMException.
        if self.state.get() == LOADING {
            return Err(invalid_state_error_value(ec));
        }
        // Step 2: Set fr’s state to "loading".
        self.state.set(LOADING);
        // Step 3: Set fr’s result to null.
        self.result.set(None, ec);
        // Step 4: Set fr’s error to null.
        self.error.set(None, ec);
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let type_ = blob.type_();
        if let Some(bytes) = blob.memory_bytes() {
            // Note: An all-in-memory blob's bytes are already available, so
            // steps 5-9 are skipped; the loop's event tasks (loadstart,
            // progress, load and loadend) run on the file reading task source
            // without the Start task the network blob path no longer needs.
            return self.schedule_local_result(generation, operation, type_, Ok(bytes), ec);
        }
        // Step 5: Let stream be the result of calling get stream on blob.
        // Step 6: Let reader be the result of getting a reader from stream.
        // Step 7: Let bytes be an empty byte sequence.
        // Step 8: Let chunkPromise be the result of reading a chunk from stream with reader.
        // Step 9: Let isFirstChunk be true.
        // Note: The stream reader is the FileReader stream consumer in
        // content/src/filesystem/realm.rs; net reads the whole blob and sends
        // one FileSystemTask::StreamChunk, which content handles as the queued
        // file reading task.
        let (stream_id, realm) =
            with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
        realm.register_file_reader_stream(
            stream_id,
            self.clone(),
            generation,
            operation.clone(),
            type_.clone(),
            ec,
        );
        if let Some(snapshot_state) = blob.first_file_reference() {
            log_tla_event_with_environment(
                ec,
                "FileSystem",
                "BlobGetStream",
                vec![
                    snapshot_state.entry.to_string(),
                    snapshot_state.version.to_string(),
                    stream_id.to_string(),
                ],
            );
        }
        let serialized = blob.serialized();
        match start_get_stream(stream_id, &serialized, ec)? {
            Ok(()) => Ok(()),
            Err(error) => {
                with_file_system_realm(ec, |realm, ec| Ok(realm.remove_stream(stream_id, ec)))?;
                self.schedule_local_result(generation, operation, type_, Err(error), ec)
            }
        }
    }

    fn schedule_local_result(
        &self,
        generation: u64,
        operation: FileReaderOperation,
        type_: String,
        result: Result<Vec<u8>, FileSystemError>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        match result {
            Ok(bytes) => queue_file_reader_task(
                ec,
                FileReaderTask::Fulfilled {
                    reader: self.clone(),
                    generation,
                    operation,
                    type_,
                    bytes,
                },
            ),
            Err(error) => {
                let error = error_value(&error, ec);
                queue_file_reader_task(
                    ec,
                    FileReaderTask::Rejected {
                        reader: self.clone(),
                        generation,
                        error,
                    },
                )
            }
        }
    }

    /// Runs steps 10.2 to 10.6 of <https://w3c.github.io/FileAPI/#readOperation> in the
    /// current file reading task once a fulfilled or rejected chunk arrives.
    pub(crate) fn handle_read_operation_result(
        &self,
        generation: u64,
        operation: FileReaderOperation,
        type_: String,
        result: Result<Vec<u8>, FileSystemError>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        if self.generation.get() != generation || self.state.get() != LOADING {
            return Ok(());
        }
        match result {
            Ok(bytes) => {
                // Step 10.1: Wait for chunkPromise to be fulfilled or rejected.
                // Step 10.2: If chunkPromise is fulfilled, and isFirstChunk is true, queue a task to fire a progress event called loadstart at fr.
                // Note: This runs in that task (the net StreamChunk task for a
                // file-backed blob, or FileReaderTask::Fulfilled for a memory
                // blob).
                fire_event(ec, &self.event_target, "loadstart", false, 0.0, None)?;
                if self.generation.get() != generation || self.state.get() != LOADING {
                    return Ok(());
                }
                // Step 10.3: Set isFirstChunk to false.
                if bytes.is_empty() {
                    queue_file_reader_task(
                        ec,
                        FileReaderTask::Complete {
                            reader: self.clone(),
                            generation,
                            operation,
                            type_,
                            bytes,
                        },
                    )
                } else {
                    queue_file_reader_task(
                        ec,
                        FileReaderTask::Progress {
                            reader: self.clone(),
                            generation,
                            operation,
                            type_,
                            bytes,
                        },
                    )
                }
            }
            Err(error) => {
                // Step 10.6: Otherwise, if chunkPromise is rejected with an error error, queue a task to run the following steps and abort this algorithm:
                // Step 10.6.1: Set fr’s state to "done".
                self.state.set(DONE);
                // Step 10.6.2: Set fr’s error to error.
                let reason = error_value(&error, ec);
                self.error.set(Some(reason), ec);
                // Step 10.6.3: Fire a progress event called error at fr.
                fire_event(ec, &self.event_target, "error", false, 0.0, None)?;
                // Step 10.6.4: If fr’s state is not "loading", fire a progress event called loadend at fr.
                if self.state.get() != LOADING {
                    queue_file_reader_task(
                        ec,
                        FileReaderTask::LoadEnd {
                            reader: self.clone(),
                            generation,
                        },
                    )
                } else {
                    Ok(())
                }
            }
        }
    }

    /// <https://w3c.github.io/FileAPI/#dfn-abort>
    pub(crate) fn abort(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        // Step 1: If this’s state is "empty" or if this’s state is "done" set this’s result to null and terminate this algorithm.
        if self.state.get() == EMPTY || self.state.get() == DONE {
            self.result.set(None, ec);
            return Ok(());
        }
        // Step 2: If this’s state is "loading" set this’s state to "done" and set this’s result to null.
        self.state.set(DONE);
        self.result.set(None, ec);
        // Step 3: If there are any tasks from this on the file reading task source in an affiliated task queue, then remove those tasks from that task queue.
        self.generation.set(self.generation.get() + 1);
        // Step 4: Terminate the algorithm for the read method being processed.
        // Step 5: Fire a progress event called abort at this.
        fire_event(ec, &self.event_target, "abort", false, 0.0, None)?;
        // Step 6: If this’s state is not "loading", fire a progress event called loadend at this.
        if self.state.get() != LOADING {
            fire_event(ec, &self.event_target, "loadend", false, 0.0, None)?;
        }
        Ok(())
    }

    pub(crate) fn reader_from_event_target_object(
        this: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<Self> {
        let object = Types::value_as_object(this)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<FileReader>().cloned())
    }
}

#[derive(Clone)]
pub(crate) enum FileReaderTask {
    Fulfilled {
        reader: FileReader,
        generation: u64,
        operation: FileReaderOperation,
        type_: String,
        bytes: Vec<u8>,
    },
    Rejected {
        reader: FileReader,
        generation: u64,
        error: JsValue,
    },
    Progress {
        reader: FileReader,
        generation: u64,
        operation: FileReaderOperation,
        type_: String,
        bytes: Vec<u8>,
    },
    Complete {
        reader: FileReader,
        generation: u64,
        operation: FileReaderOperation,
        type_: String,
        bytes: Vec<u8>,
    },
    LoadEnd {
        reader: FileReader,
        generation: u64,
    },
}

pub(crate) fn queue_file_reader_task(
    ec: &mut dyn ExecutionContext<Types>,
    task: FileReaderTask,
) -> Completion<(), Types> {
    let target = with_global_scope(ec, |global_scope, _ec| {
        let document_id = global_scope.document_id();
        let queue = global_scope
            .task_sources()
            .ok()
            .map(|sources| sources.task_queue());
        Ok((document_id, queue))
    })?;
    if let (Some(document_id), Some(queue)) = target {
        queue.queue_a_task(Task::RunFileReader { document_id, task });
    }
    Ok(())
}

pub(crate) fn handle_file_reader_task(
    task: FileReaderTask,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    match task {
        FileReaderTask::Fulfilled {
            reader,
            generation,
            operation,
            type_,
            bytes,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            reader.handle_read_operation_result(generation, operation, type_, Ok(bytes), ec)
        }
        FileReaderTask::Rejected {
            reader,
            generation,
            error,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            // Step 10.6: Otherwise, if chunkPromise is rejected with an error error, queue a task to run the following steps and abort this algorithm:
            // Step 10.6.1: Set fr’s state to "done".
            reader.state.set(DONE);
            // Step 10.6.2: Set fr’s error to error.
            reader.error.set(Some(error), ec);
            // Step 10.6.3: Fire a progress event called error at fr.
            fire_event(ec, &reader.event_target, "error", false, 0.0, None)?;
            // Step 10.6.4: If fr’s state is not "loading", fire a progress event called loadend at fr.
            if reader.state.get() != LOADING {
                queue_file_reader_task(ec, FileReaderTask::LoadEnd { reader, generation })
            } else {
                Ok(())
            }
        }
        FileReaderTask::Progress {
            reader,
            generation,
            operation,
            type_,
            bytes,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            // Step 10.4: If chunkPromise is fulfilled with an object whose done property is false and whose value property is a Uint8Array object, run these steps:
            // Step 10.4.1: Let bs be the byte sequence represented by the Uint8Array object.
            // Step 10.4.2: Append bs to bytes.
            // Step 10.4.3: If roughly 50ms have passed since these steps were last invoked, queue a task to fire a progress event called progress at fr.
            // Note: One progress event fires for the delivered non-empty byte sequence instead of throttling to roughly 50ms.
            fire_event(ec, &reader.event_target, "progress", false, 0.0, None)?;
            // Step 10.4.4: Set chunkPromise to the result of reading a chunk from stream with reader.
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            queue_file_reader_task(
                ec,
                FileReaderTask::Complete {
                    reader,
                    generation,
                    operation,
                    type_,
                    bytes,
                },
            )
        }
        FileReaderTask::Complete {
            reader,
            generation,
            operation,
            type_,
            bytes,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            // Step 10.5: Otherwise, if chunkPromise is fulfilled with an object whose done property is true, queue a task to run the following steps and abort this algorithm:
            // Step 10.5.1: Set fr’s state to "done".
            reader.state.set(DONE);
            // Step 10.5.2: Let result be the result of package data given bytes, type, blob’s type, and encodingLabel.
            let prepared = package_data(&bytes, &type_, &operation, ec);
            match prepared {
                Err(error) => {
                    // Step 10.5.3: If package data threw an exception error:
                    // Step 10.5.3.1: Set fr’s error to error.
                    reader.error.set(Some(error.clone()), ec);
                    // Step 10.5.3.2: Fire a progress event called error at fr.
                    fire_event(ec, &reader.event_target, "error", false, 0.0, None)?;
                }
                Ok(result) => {
                    // Step 10.5.4: Else:
                    // Step 10.5.4.1: Set fr’s result to result.
                    reader.result.set(Some(result), ec);
                    // Step 10.5.4.2: Fire a progress event called load at the fr.
                    fire_event(ec, &reader.event_target, "load", false, 0.0, None)?;
                }
            }
            // Step 10.5.5: If fr’s state is not "loading", fire a progress event called loadend at the fr.
            if reader.state.get() != LOADING {
                queue_file_reader_task(ec, FileReaderTask::LoadEnd { reader, generation })
            } else {
                Ok(())
            }
        }
        FileReaderTask::LoadEnd { reader, generation } => {
            if reader.generation.get() != generation || reader.state.get() == LOADING {
                return Ok(());
            }
            fire_event(ec, &reader.event_target, "loadend", false, 0.0, None)?;
            Ok(())
        }
    }
}

fn package_data(
    bytes: &[u8],
    type_: &str,
    operation: &FileReaderOperation,
    ec: &mut dyn ExecutionContext<Types>,
) -> Result<JsValue, JsValue> {
    match operation {
        FileReaderOperation::ArrayBuffer => bytes_to_js_value(bytes, PromiseKind::ArrayBuffer, ec),
        FileReaderOperation::BinaryString => {
            let string: String = bytes.iter().map(|byte| *byte as char).collect();
            Ok(ec.value_from_string(ec.js_string_from_str(&string)))
        }
        FileReaderOperation::Text(label) => {
            let encoding = label
                .as_ref()
                .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
                .or_else(|| charset_from_type(type_))
                .unwrap_or(encoding_rs::UTF_8);
            let (decoded, _, _) = encoding.decode(bytes);
            Ok(ec.value_from_string(ec.js_string_from_str(&decoded)))
        }
        FileReaderOperation::DataUrl => {
            let type_ = if type_.is_empty() {
                String::from("application/octet-stream")
            } else {
                type_.to_owned()
            };
            let encoded = base64_encode(bytes);
            let result = format!("data:{type_};base64,{encoded}");
            Ok(ec.value_from_string(ec.js_string_from_str(&result)))
        }
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::new();
    let mut index = 0;
    while index < bytes.len() {
        let b0 = bytes[index];
        let b1 = *bytes.get(index + 1).unwrap_or(&0);
        let b2 = *bytes.get(index + 2).unwrap_or(&0);
        output.push(TABLE[(b0 >> 2) as usize] as char);
        output.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if index + 1 < bytes.len() {
            output.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            output.push('=');
        }
        if index + 2 < bytes.len() {
            output.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            output.push('=');
        }
        index += 3;
    }
    output
}

/// <https://w3c.github.io/FileAPI/#dfn-FileReaderSync>
#[gc_struct]
pub(crate) struct FileReaderSync {}

impl FileReaderSync {
    fn read_sync_bytes(
        &self,
        blob: &Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Vec<u8>, Types> {
        if let Some(bytes) = blob.memory_bytes() {
            return Ok(bytes);
        }
        // Note: The synchronous IPC reply channel is used only here and in
        // FileSystemSyncAccessHandle, because the FileReaderSync read methods
        // are specified as synchronous and their caller is a dedicated worker
        // thread; synchronous IPC is disallowed everywhere else.
        let info = match file_system_realm_info(ec)? {
            Ok(info) => info,
            Err(error) => return Err(error_value(&error, ec)),
        };
        let (reply_sender, reply_receiver) = ipc::channel()
            .map_err(|error| ec.new_type_error(&format!("sync blob reply channel: {error}")))?;
        send_file_system_request(
            ec,
            FileSystemRequest::ReadBlobSync {
                reply: reply_sender,
                content_process: info.content_process,
                storage_key: info.storage_key,
                blob: blob.serialized(),
            },
        )?;
        let incoming = reply_receiver
            .recv()
            .map_err(|error| ec.new_type_error(&format!("sync blob reply failed: {error}")))?;
        incoming
            .payload
            .map(|bytes| bytes.into_vec())
            .map_err(|error| error_value(&error, ec))
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsArrayBufferSync>
    pub(crate) fn read_as_array_buffer(
        &self,
        blob: Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let stream be the result of calling get stream on blob.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Wait for promise to be fulfilled or rejected.
        // Note: read_sync_bytes runs the whole read synchronously through the
        // network process's ReadBlobSync reply channel.
        let bytes = match self.read_sync_bytes(&blob, ec) {
            Ok(bytes) => bytes,
            Err(error) => {
                // Step 6: Throw promise’s rejection reason.
                return Err(error);
            }
        };
        // Step 5: If promise fulfilled with a byte sequence bytes:
        // Step 5.1: Return the result of package data given bytes, ArrayBuffer, and blob’s type.
        bytes_to_js_value(&bytes, PromiseKind::ArrayBuffer, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsBinaryStringSync>
    pub(crate) fn read_as_binary_string(
        &self,
        blob: Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let stream be the result of calling get stream on blob.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Wait for promise to be fulfilled or rejected.
        // Note: read_sync_bytes runs the whole read synchronously through the
        // network process's ReadBlobSync reply channel.
        let bytes = match self.read_sync_bytes(&blob, ec) {
            Ok(bytes) => bytes,
            Err(error) => {
                // Step 6: Throw promise’s rejection reason.
                return Err(error);
            }
        };
        // Step 5: If promise fulfilled with a byte sequence bytes:
        // Step 5.1: Return the result of package data given bytes, BinaryString, and blob’s type.
        let string: String = bytes.iter().map(|byte| *byte as char).collect();
        Ok(ec.value_from_string(ec.js_string_from_str(&string)))
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsTextSync>
    pub(crate) fn read_as_text(
        &self,
        blob: Blob,
        label: Option<String>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let stream be the result of calling get stream on blob.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Wait for promise to be fulfilled or rejected.
        // Note: read_sync_bytes runs the whole read synchronously through the
        // network process's ReadBlobSync reply channel.
        let bytes = match self.read_sync_bytes(&blob, ec) {
            Ok(bytes) => bytes,
            Err(error) => {
                // Step 6: Throw promise’s rejection reason.
                return Err(error);
            }
        };
        // Step 5: If promise fulfilled with a byte sequence bytes:
        let encoding = label
            .as_ref()
            .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
            .or_else(|| charset_from_type(&blob.type_()))
            .unwrap_or(encoding_rs::UTF_8);
        // Step 5.1: Return the result of package data given bytes, Text, blob’s type, and encoding.
        let (decoded, _, _) = encoding.decode(&bytes);
        Ok(ec.value_from_string(ec.js_string_from_str(&decoded)))
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsDataURLSync>
    pub(crate) fn read_as_data_url(
        &self,
        blob: Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let stream be the result of calling get stream on blob.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Wait for promise to be fulfilled or rejected.
        // Note: read_sync_bytes runs the whole read synchronously through the
        // network process's ReadBlobSync reply channel.
        let bytes = match self.read_sync_bytes(&blob, ec) {
            Ok(bytes) => bytes,
            Err(error) => {
                // Step 6: Throw promise’s rejection reason.
                return Err(error);
            }
        };
        // Step 5: If promise fulfilled with a byte sequence bytes:
        // Step 5.1: Return the result of package data given bytes, DataURL, and blob’s type.
        let type_ = if blob.type_().is_empty() {
            String::from("application/octet-stream")
        } else {
            blob.type_()
        };
        let result = format!("data:{type_};base64,{}", base64_encode(&bytes));
        Ok(ec.value_from_string(ec.js_string_from_str(&result)))
    }
}

fn charset_from_type(type_: &str) -> Option<&'static encoding_rs::Encoding> {
    let mut parts = type_.split(';').skip(1);
    for part in parts.by_ref() {
        let part = part.trim();
        if let Some(value) = part.strip_prefix("charset=") {
            return encoding_rs::Encoding::for_label(value.trim().trim_matches('"').as_bytes());
        }
    }
    None
}

pub(crate) fn reader_blob_from_value(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Blob, Types> {
    blob_from_js_value(&value, ec).ok_or_else(|| ec.new_type_error("argument is not a Blob"))
}
