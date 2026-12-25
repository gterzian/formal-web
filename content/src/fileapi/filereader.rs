//! <https://w3c.github.io/FileAPI/#APIASynch>

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::filesystem::{FileSystemError, FileSystemRequest, SerializedBlob};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::dom::event::{EventTarget, EventTargetAccess};
use crate::dom::fire_event;
use crate::fileapi::blob::blob_from_js_value;
use crate::fileapi::blob::{Blob, bytes_to_js_value};
use crate::filesystem::realm::{
    PromiseKind, error_value, file_system_realm_info, send_file_system_request,
    with_file_system_realm,
};
use crate::html::event_loop::Task;
use crate::js::Types;
use crate::js::platform_objects::with_global_scope;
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

    #[ignore_trace]
    pending_bytes: Rc<RefCell<Vec<u8>>>,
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
            pending_bytes: Rc::new(RefCell::new(Vec::new())),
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
    pub(crate) fn initiate_read(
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
        // Step 5: Let stream be the result of calling get stream on blob.
        // Step 6: Let reader be the result of getting a reader from stream.
        // Step 7: Let bytes be an empty byte sequence.
        // Step 8: Let chunkPromise be the result of reading a chunk from stream with reader.
        // Step 9: Let isFirstChunk be true.
        // Step 10: In parallel, while true:
        // Note: The read is driven by file reading tasks queued on the event loop; the net tasks
        // deliver the Blob's bytes.
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.pending_bytes.borrow_mut().clear();
        queue_file_reader_task(
            ec,
            FileReaderTask::Start {
                reader: self.clone(),
                generation,
                blob,
                operation,
            },
        )?;
        // Step 11: Return undefined.
        Ok(())
    }

    /// <https://w3c.github.io/FileAPI/#dom-filereader-abort>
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
        fire_event(ec, &self.event_target, "loadend", false, 0.0, None)?;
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
    Start {
        reader: FileReader,
        generation: u64,
        blob: Blob,
        operation: FileReaderOperation,
    },
    Progress {
        reader: FileReader,
        generation: u64,
        bytes: Vec<u8>,
        media_type: String,
        operation: FileReaderOperation,
    },
    Complete {
        reader: FileReader,
        generation: u64,
        bytes: Vec<u8>,
        media_type: String,
        operation: FileReaderOperation,
    },
    Error {
        reader: FileReader,
        generation: u64,
        error: JsValue,
    },
    LoadEnd {
        reader: FileReader,
        generation: u64,
    },
}

fn queue_file_reader_task(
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

/// <https://w3c.github.io/FileAPI/#queue-a-task> on the file reading task source.
pub(crate) fn handle_file_reader_task(
    task: FileReaderTask,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    match task {
        FileReaderTask::Start {
            reader,
            generation,
            blob,
            operation,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            // Step 10.2: If chunkPromise is fulfilled, and isFirstChunk is true, queue a task to fire a progress event called loadstart at fr.
            fire_event(ec, &reader.event_target, "loadstart", false, 0.0, None)?;
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            let media_type = blob.media_type();
            if let Some(bytes) = blob.memory_bytes() {
                queue_file_reader_task(
                    ec,
                    FileReaderTask::Progress {
                        reader,
                        generation,
                        bytes,
                        media_type,
                        operation,
                    },
                )?;
            } else {
                read_blob_for_reader(reader, generation, operation, blob.serialized(), ec)?;
            }
            Ok(())
        }
        FileReaderTask::Progress {
            reader,
            generation,
            bytes,
            media_type,
            operation,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            if !bytes.is_empty() {
                // Step 10.4.3: If roughly 50ms have passed since these steps were last invoked, queue a task to fire a progress event called progress at fr.
                fire_event(ec, &reader.event_target, "progress", false, 0.0, None)?;
            }
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            queue_file_reader_task(
                ec,
                FileReaderTask::Complete {
                    reader,
                    generation,
                    bytes,
                    media_type,
                    operation,
                },
            )
        }
        FileReaderTask::Complete {
            reader,
            generation,
            bytes,
            media_type,
            operation,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            // Step 10.5.1: Set fr’s state to "done".
            reader.state.set(DONE);
            let prepared = package_data(&bytes, &media_type, &operation, ec);
            match prepared {
                Err(error) => {
                    // Step 10.5.3.1: Set fr’s error to error.
                    reader.error.set(Some(error.clone()), ec);
                    // Step 10.5.3.2: Fire a progress event called error at fr.
                    fire_event(ec, &reader.event_target, "error", false, 0.0, None)?;
                }
                Ok(result) => {
                    // Step 10.5.4.1: Set fr’s result to result.
                    reader.result.set(Some(result), ec);
                    // Step 10.5.4.2: Fire a progress event called load at the fr.
                    fire_event(ec, &reader.event_target, "load", false, 0.0, None)?;
                }
            }
            queue_file_reader_task(ec, FileReaderTask::LoadEnd { reader, generation })
        }
        FileReaderTask::Error {
            reader,
            generation,
            error,
        } => {
            if reader.generation.get() != generation || reader.state.get() != LOADING {
                return Ok(());
            }
            // Step 10.6.1: Set fr’s state to "done".
            reader.state.set(DONE);
            // Step 10.6.2: Set fr’s error to error.
            reader.error.set(Some(error), ec);
            // Step 10.6.3: Fire a progress event called error at fr.
            fire_event(ec, &reader.event_target, "error", false, 0.0, None)?;
            // Step 10.6.4: If fr’s state is not "loading", fire a progress event called loadend at fr.
            queue_file_reader_task(ec, FileReaderTask::LoadEnd { reader, generation })
        }
        FileReaderTask::LoadEnd { reader, generation } => {
            if reader.generation.get() != generation {
                return Ok(());
            }
            if reader.state.get() != LOADING {
                // Step 10.5.5 / Step 10.6.4: fire loadend when state is not loading.
                fire_event(ec, &reader.event_target, "loadend", false, 0.0, None)?;
            }
            Ok(())
        }
    }
}

fn read_blob_for_reader(
    reader: FileReader,
    generation: u64,
    operation: FileReaderOperation,
    blob: SerializedBlob,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let (call, realm) =
        with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
    let media_type = blob.media_type.clone();
    realm.register_file_reader_read(call, reader.clone(), generation, operation, media_type, ec);
    let info = match file_system_realm_info(ec)? {
        Ok(info) => info,
        Err(error) => {
            let reason = error_value(&error, ec);
            queue_file_reader_task(
                ec,
                FileReaderTask::Error {
                    reader,
                    generation,
                    error: reason,
                },
            )?;
            return Ok(());
        }
    };
    let request = FileSystemRequest::ReadBlob {
        reply: info.reply,
        call,
        content_process: info.content_process,
        env: info.env,
        storage_key: info.storage_key,
        blob,
    };
    if let Err(error) = send_file_system_request(ec, request) {
        queue_file_reader_task(
            ec,
            FileReaderTask::Error {
                reader,
                generation,
                error,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn handle_file_reader_read_result(
    reader: FileReader,
    generation: u64,
    operation: FileReaderOperation,
    media_type: String,
    result: Result<Vec<u8>, FileSystemError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    match result {
        Err(error) => {
            let reason = error_value(&error, ec);
            queue_file_reader_task(
                ec,
                FileReaderTask::Error {
                    reader,
                    generation,
                    error: reason,
                },
            )
        }
        Ok(bytes) => queue_file_reader_task(
            ec,
            FileReaderTask::Progress {
                reader,
                generation,
                bytes,
                media_type,
                operation,
            },
        ),
    }
}

fn package_data(
    bytes: &[u8],
    media_type: &str,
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
                .or_else(|| charset_from_media_type(media_type))
                .unwrap_or(encoding_rs::UTF_8);
            let (decoded, _, _) = encoding.decode(bytes);
            Ok(ec.value_from_string(ec.js_string_from_str(&decoded)))
        }
        FileReaderOperation::DataUrl => {
            let media_type = if media_type.is_empty() {
                String::from("application/octet-stream")
            } else {
                media_type.to_owned()
            };
            let encoded = base64_encode(bytes);
            let result = format!("data:{media_type};base64,{encoded}");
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
        incoming.payload.map_err(|error| error_value(&error, ec))
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsArrayBufferSync>
    pub(crate) fn read_as_array_buffer(
        &self,
        blob: Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let bytes = self.read_sync_bytes(&blob, ec)?;
        bytes_to_js_value(&bytes, PromiseKind::ArrayBuffer, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsBinaryStringSync>
    pub(crate) fn read_as_binary_string(
        &self,
        blob: Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let bytes = self.read_sync_bytes(&blob, ec)?;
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
        let bytes = self.read_sync_bytes(&blob, ec)?;
        let encoding = label
            .as_ref()
            .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
            .or_else(|| charset_from_media_type(&blob.media_type()))
            .unwrap_or(encoding_rs::UTF_8);
        let (decoded, _, _) = encoding.decode(&bytes);
        Ok(ec.value_from_string(ec.js_string_from_str(&decoded)))
    }

    /// <https://w3c.github.io/FileAPI/#dfn-readAsDataURLSync>
    pub(crate) fn read_as_data_url(
        &self,
        blob: Blob,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let bytes = self.read_sync_bytes(&blob, ec)?;
        let media_type = if blob.media_type().is_empty() {
            String::from("application/octet-stream")
        } else {
            blob.media_type()
        };
        let result = format!("data:{media_type};base64,{}", base64_encode(&bytes));
        Ok(ec.value_from_string(ec.js_string_from_str(&result)))
    }
}

fn charset_from_media_type(media_type: &str) -> Option<&'static encoding_rs::Encoding> {
    let mut parts = media_type.split(';').skip(1);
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
