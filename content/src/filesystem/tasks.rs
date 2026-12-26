//! Tasks queued by the File System and File API parallel steps.

use ipc_messages::filesystem::{FileSystemError, FileSystemTask, FileSystemTaskValue};
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::blob::bytes_to_js_value;
use crate::fileapi::create_file_from_reference;
use crate::filesystem::realm::{
    PendingOperation, PromiseKind, StreamDelivery, error_value, make_handle_object,
    with_file_system_realm,
};
use crate::filesystem::sync_access_handle::FileSystemSyncAccessHandle;
use crate::filesystem::writable::create_from_stream_id;
use crate::js::Types;
use crate::streams::{
    ReadableStream, close_readable_stream_from_native, enqueue_chunk_into_readable_stream,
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
        FileSystemTask::StreamChunk { stream_id, result } => {
            handle_stream_chunk(stream_id, result.map(|bytes| bytes.into_vec()), ec)
        }
    }
}

fn handle_settle(
    call: u64,
    result: Result<FileSystemTaskValue, FileSystemError>,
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
            type_,
        } => create_file_from_reference(reference, name, last_modified, size, type_, ec),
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
        FileSystemTaskValue::Bytes(bytes) => bytes_to_js_value(bytes.as_slice(), kind, ec),
    }
}

fn handle_stream_chunk(
    stream_id: u64,
    result: Result<Vec<u8>, FileSystemError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let delivery = with_file_system_realm(ec, |realm, ec| {
        Ok(realm.take_stream_chunk(stream_id, result, ec))
    })?;
    let Some(delivery) = delivery else {
        return Ok(());
    };
    match delivery {
        StreamDelivery::Readable { stream, result } => {
            deliver_readable_stream_chunk(&stream, result, ec)?;
        }
        StreamDelivery::BlobBytes {
            kind,
            resolvers,
            result,
        } => {
            let undefined = ec.value_undefined();
            match result {
                Err(error) => {
                    let reason = error_value(&error, ec);
                    ec.call(&resolvers.reject, &undefined, &[reason])?;
                }
                Ok(bytes) => {
                    let value = bytes_to_js_value(&bytes, kind, ec)?;
                    ec.call(&resolvers.resolve, &undefined, &[value])?;
                }
            }
        }
        StreamDelivery::FileReader {
            reader,
            generation,
            operation,
            type_,
            result,
        } => {
            reader.handle_read_operation_result(generation, operation, type_, result, ec)?;
        }
    }
    Ok(())
}

/// <https://w3c.github.io/FileAPI/#blob-get-stream>
fn deliver_readable_stream_chunk(
    stream: &ReadableStream,
    result: Result<Vec<u8>, FileSystemError>,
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
            // chunk; net delivers the whole byte sequence in one task and the
            // stream closes here.
            close_readable_stream_from_native(stream, ec)?;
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
