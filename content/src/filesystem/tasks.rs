//! Tasks queued by the File System and File API parallel steps.

use ipc_messages::filesystem::{FileSystemTask, FileSystemTaskValue};
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::filesystem::realm::{
    PendingOperation, PromiseKind, StreamChunkDelivery, error_value, make_handle_object,
    request_stream_pull, with_file_system_realm,
};
use crate::filesystem::sync_access_handle::FileSystemSyncAccessHandle;
use crate::filesystem::writable::create_from_stream_id;
use crate::js::Types;
use crate::streams::{
    close_readable_stream_from_native, enqueue_chunk_into_readable_stream,
    error_readable_stream_from_native,
};
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::create_uint8_array_from_bytes;

type JsValue = <Types as JsTypes>::JsValue;

/// Runs one queued storage task's steps.
pub(crate) fn handle_file_system_task(
    task: FileSystemTask,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    match task {
        FileSystemTask::Settle { call, result } => handle_settle(call, result, ec),
        FileSystemTask::StreamChunk {
            stream_id,
            result,
            done,
        } => handle_stream_chunk(stream_id, result, done, ec),
    }
}

fn handle_settle(
    call: u64,
    result: Result<FileSystemTaskValue, ipc_messages::filesystem::FileSystemError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let pending = with_file_system_realm(ec, |realm, ec| Ok(realm.take_pending(call, ec)))?;
    let Some(pending) = pending else {
        return Ok(());
    };
    match pending {
        PendingOperation::Promise {
            kind,
            resolvers,
            past_results,
        } => {
            let undefined = ec.value_undefined();
            match result {
                Err(error) => {
                    let reason = error_value(&error, ec);
                    ec.call(&resolvers.reject, &undefined, &[reason])?;
                }
                Ok(value) => {
                    if let (Some(past_results), FileSystemTaskValue::IterationEntry { name, .. }) =
                        (&past_results, &value)
                    {
                        past_results.borrow_mut().push(name.clone());
                    }
                    let js_value = task_value_to_js(value, kind, ec)?;
                    ec.call(&resolvers.resolve, &undefined, &[js_value])?;
                }
            }
            Ok(())
        }
    }
}

fn task_value_to_js(
    value: FileSystemTaskValue,
    kind: PromiseKind,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match value {
        FileSystemTaskValue::Undefined => {
            if matches!(
                kind,
                PromiseKind::IterationEntries
                    | PromiseKind::IterationKeys
                    | PromiseKind::IterationValues
            ) {
                make_iterator_result(ec.value_undefined(), true, ec)
            } else {
                Ok(ec.value_undefined())
            }
        }
        FileSystemTaskValue::Boolean(value) => Ok(ec.value_from_bool(value)),
        FileSystemTaskValue::Handle(locator) => make_handle_object(locator, ec),
        FileSystemTaskValue::IterationEntry { name, locator } => {
            let value = match kind {
                PromiseKind::IterationKeys => ec.value_from_string(ec.js_string_from_str(&name)),
                PromiseKind::IterationValues => make_handle_object(locator, ec)?,
                _ => {
                    let handle = make_handle_object(locator, ec)?;
                    let array = ec.create_empty_array();
                    let name_value = ec.value_from_string(ec.js_string_from_str(&name));
                    ec.array_push(&array, name_value)?;
                    ec.array_push(&array, handle)?;
                    Types::value_from_object(array)
                }
            };
            make_iterator_result(value, false, ec)
        }
        FileSystemTaskValue::File {
            reference,
            name,
            last_modified,
            size,
            media_type,
        } => crate::fileapi::create_file_from_reference(
            reference,
            name,
            last_modified,
            size,
            media_type,
            ec,
        ),
        FileSystemTaskValue::WritableStream { stream_id } => create_from_stream_id(stream_id, ec),
        FileSystemTaskValue::SyncAccessHandle { access_id } => {
            let handle = FileSystemSyncAccessHandle::new(access_id);
            let object =
                create_interface_instance::<Types, FileSystemSyncAccessHandle>(handle, ec)?;
            Ok(Types::value_from_object(object))
        }
        FileSystemTaskValue::Resolve(path) => match path {
            None => Ok(ec.value_null()),
            Some(segments) => {
                let array = ec.create_empty_array();
                for segment in segments {
                    let value = ec.value_from_string(ec.js_string_from_str(&segment));
                    ec.array_push(&array, value)?;
                }
                Ok(Types::value_from_object(array))
            }
        },
        FileSystemTaskValue::Bytes(bytes) => {
            crate::fileapi::blob::bytes_to_js_value(&bytes, kind, ec)
        }
    }
}

fn handle_stream_chunk(
    stream_id: u64,
    result: Result<Vec<u8>, ipc_messages::filesystem::FileSystemError>,
    done: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let delivery = with_file_system_realm(ec, |realm, ec| {
        realm.take_stream_chunk(stream_id, result, done, ec)
    })?;
    let Some(delivery) = delivery else {
        return Ok(());
    };
    match delivery {
        StreamChunkDelivery::Readable {
            stream,
            result,
            done,
        } => deliver_readable_stream_chunk(&stream, result, done, ec)?,
        StreamChunkDelivery::BlobBytes {
            kind,
            resolvers,
            bytes,
            result,
            done,
        } => match result {
            Err(error) => {
                let reason = error_value(&error, ec);
                let undefined = ec.value_undefined();
                ec.call(&resolvers.reject, &undefined, &[reason])?;
            }
            Ok(_) => {
                if done {
                    let value = crate::fileapi::blob::bytes_to_js_value(&bytes, kind, ec)?;
                    let undefined = ec.value_undefined();
                    ec.call(&resolvers.resolve, &undefined, &[value])?;
                } else if let Err(error) = request_stream_pull(stream_id, ec) {
                    let undefined = ec.value_undefined();
                    ec.call(&resolvers.reject, &undefined, &[error])?;
                }
            }
        },
        StreamChunkDelivery::FileReader {
            reader,
            generation,
            operation,
            media_type,
            bytes,
            result,
            done,
        } => match result {
            Err(error) => {
                let reason = error_value(&error, ec);
                crate::fileapi::filereader::queue_file_reader_task(
                    ec,
                    crate::fileapi::filereader::FileReaderTask::Error {
                        reader,
                        generation,
                        error: reason,
                    },
                )?;
            }
            Ok(chunk) => {
                if !chunk.is_empty() {
                    crate::fileapi::filereader::queue_file_reader_task(
                        ec,
                        crate::fileapi::filereader::FileReaderTask::Progress {
                            reader: reader.clone(),
                            generation,
                            bytes: chunk,
                        },
                    )?;
                }
                if done {
                    crate::fileapi::filereader::queue_file_reader_task(
                        ec,
                        crate::fileapi::filereader::FileReaderTask::Complete {
                            reader,
                            generation,
                            bytes,
                            media_type,
                            operation,
                        },
                    )?;
                } else if let Err(error) = request_stream_pull(stream_id, ec) {
                    crate::fileapi::filereader::queue_file_reader_task(
                        ec,
                        crate::fileapi::filereader::FileReaderTask::Error {
                            reader,
                            generation,
                            error,
                        },
                    )?;
                }
            }
        },
    }
    Ok(())
}

/// <https://w3c.github.io/FileAPI/#blob-get-stream>
fn deliver_readable_stream_chunk(
    stream: &crate::streams::ReadableStream,
    result: Result<Vec<u8>, ipc_messages::filesystem::FileSystemError>,
    done: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    match result {
        Err(error) => {
            // Step 3.1.2.1: If bytes is failure, then error stream with a failure reason and abort these steps.
            let reason = error_value(&error, ec);
            error_readable_stream_from_native(stream, reason, ec)?;
        }
        Ok(bytes) => {
            // Step 3.1.2.2: Let chunk be a new Uint8Array wrapping an ArrayBuffer containing bytes. If creating the ArrayBuffer throws an exception, then error stream with that exception and abort these steps.
            if !bytes.is_empty() {
                let view = create_uint8_array_from_bytes(&bytes, ec)?;
                // Step 3.1.2.3: Enqueue chunk in stream.
                enqueue_chunk_into_readable_stream(stream, Types::value_from_object(view), ec)?;
            }
            // Note: The spec's reading loop closes the stream after the last
            // chunk; a done chunk carries no bytes and closes stream here.
            if done {
                close_readable_stream_from_native(stream, ec)?;
            }
        }
    }
    Ok(())
}

fn make_iterator_result(
    value: JsValue,
    done: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = ec.create_plain_object(None);
    let value_key = ec.property_key_from_str("value");
    ec.create_data_property(object.clone(), value_key, value)?;
    let done_key = ec.property_key_from_str("done");
    let done_value = ec.value_from_bool(done);
    ec.create_data_property(object.clone(), done_key, done_value)?;
    Ok(Types::value_from_object(object))
}
