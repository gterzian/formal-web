//! <https://fs.spec.whatwg.org/#api-filesystemwritablefilestream>

use ipc_messages::filesystem::{
    FileSystemRequest, FileSystemWriteChunk, FileSystemWriteData, SerializedBlob,
};
use js_engine::gc_struct;
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::filesystem::realm::{
    PromiseKind, file_system_realm_info, send_file_system_request, start_file_system_call,
};
use crate::js::Types;
use crate::js::platform_objects::{
    log_tla_event_with_environment, tla_trace_enabled, tla_value_token,
};
use crate::streams::{
    AbortAlgorithm, CloseAlgorithm, WritableStartAlgorithm, WriteAlgorithm,
    create_writable_stream_with_prototype, with_writable_stream_default_writer_ref,
    writable_stream_default_writer_release,
};
use crate::webidl::bindings::get_registry_prototype;
use crate::webidl::buffer_source::convert_js_to_buffer_source;
use crate::webidl::dom_exception::syntax_error_value;
use crate::webidl::{
    convert_js_to_unsigned_long_long, convert_js_to_usv_string, rejected_promise, resolved_promise,
};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// Marker type for the `FileSystemWritableFileStream` interface; instances are
/// `WritableStream` platform objects with this interface's prototype.
#[gc_struct]
pub(crate) struct FileSystemWritableFileStream {}

/// <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream>
pub(crate) fn create_from_stream_id(
    stream_id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let prototype = get_registry_prototype::<Types, FileSystemWritableFileStream>(ec)
        .ok_or_else(|| ec.new_type_error("FileSystemWritableFileStream is not registered"))?;
    // Step 1: Let stream be a new FileSystemWritableFileStream in realm.
    // Step 2: Set stream’s [[file]] to file.
    // Note: The parallel side stores the file entry under stream_id; stream is
    // this interface's marker platform object with its prototype.
    // Step 3: Let writeAlgorithm be an algorithm which takes a chunk argument and returns the result of running the write a chunk algorithm with stream and chunk.
    // Step 6: Let highWaterMark be 1.
    // Step 7: Let sizeAlgorithm be an algorithm that returns 1.
    // Step 8: Set up stream with writeAlgorithm set to writeAlgorithm, closeAlgorithm set to closeAlgorithm, abortAlgorithm set to abortAlgorithm, highWaterMark set to highWaterMark, and sizeAlgorithm set to sizeAlgorithm.
    let (_, stream_object) = create_writable_stream_with_prototype(
        WritableStartAlgorithm::ReturnUndefined,
        WriteAlgorithm::FileSystemWritable { stream_id },
        // Step 4: Let closeAlgorithm be these steps:
        // Note: The close algorithm steps run in close_algorithm below and in
        // net/src/filesystem/manager.rs::close_algorithm.
        CloseAlgorithm::FileSystemWritable { stream_id },
        // Step 5: Let abortAlgorithm be these steps:
        // Note: The abort algorithm step runs in abort_algorithm below and in
        // net/src/filesystem/manager.rs::abort_algorithm.
        AbortAlgorithm::FileSystemWritable { stream_id },
        Some(1.0),
        None,
        Some(prototype),
        ec,
    )?;
    // Step 9: Return stream.
    Ok(Types::value_from_object(stream_object))
}

fn is_buffer_source_object(object: &JsObject) -> bool {
    Types::object_as_array_buffer(object).is_some()
        || Types::object_as_shared_array_buffer(object).is_some()
        || Types::object_as_typed_array(object).is_some()
        || Types::object_as_data_view(object).is_some()
}

pub(crate) fn serialized_blob_from_value(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<SerializedBlob> {
    let object = Types::value_as_object(value)?;
    let blob = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<crate::fileapi::Blob>().cloned())
        .or_else(|| {
            ec.with_object_any(&object)
                .and_then(|data| data.downcast_ref::<crate::fileapi::File>().cloned())
                .map(|file| file.blob.clone())
        })?;
    Some(blob.serialized())
}

fn convert_data(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<FileSystemWriteData, Types> {
    if let Some(blob) = serialized_blob_from_value(&value, ec) {
        return Ok(FileSystemWriteData::Blob(blob));
    }
    if let Some(object) = Types::value_as_object(&value)
        && is_buffer_source_object(&object)
    {
        let source = convert_js_to_buffer_source(&value, ec)?;
        let bytes = source.get_a_copy_of_the_buffer_source(ec)?;
        return Ok(FileSystemWriteData::Bytes(bytes));
    }
    let string = convert_js_to_usv_string(value, ec)?;
    Ok(FileSystemWriteData::Text(string.to_rust_string()))
}

fn required_member(
    object: &JsObject,
    name: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let key = ec.property_key_from_str(name);
    if !ec.has_property(object.clone(), key.clone())? {
        return Err(ec.new_type_error(&format!("missing required member `{name}`")));
    }
    EcmascriptHost::get(ec, object, name)
}

fn optional_member(
    object: &JsObject,
    name: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<JsValue>, Types> {
    let key = ec.property_key_from_str(name);
    if !ec.has_property(object.clone(), key)? {
        return Ok(None);
    }
    let value = EcmascriptHost::get(ec, object, name)?;
    if value.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(value))
    }
}

/// <https://fs.spec.whatwg.org/#write-a-chunk>
pub(crate) fn convert_write_chunk(
    chunk: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<FileSystemWriteChunk, Types> {
    // Step 1: Let input be the result of converting chunk to a FileSystemWriteChunkType. If this throws an exception, then return a promise rejected with that exception.
    // Note: This returns the conversion error; write_a_chunk rejects the
    // promise with it and releases the stream's lock (a discrepancy noted there).
    if let Some(blob) = serialized_blob_from_value(&chunk, ec) {
        return Ok(FileSystemWriteChunk::Write {
            data: FileSystemWriteData::Blob(blob),
            position: None,
        });
    }
    if let Some(object) = Types::value_as_object(&chunk)
        && is_buffer_source_object(&object)
    {
        let source = convert_js_to_buffer_source(&chunk, ec)?;
        let bytes = source.get_a_copy_of_the_buffer_source(ec)?;
        return Ok(FileSystemWriteChunk::Write {
            data: FileSystemWriteData::Bytes(bytes),
            position: None,
        });
    }
    if let Some(object) = Types::value_as_object(&chunk) {
        // Web IDL dictionary conversion reads and converts WriteParams members
        // in lexicographical order: data, position, size, type.
        let data_member = optional_member(&object, "data", ec)?;
        let data = match data_member.as_ref() {
            Some(value) if !Types::value_is_null(value) => Some(convert_data(value.clone(), ec)?),
            Some(value) if Types::value_is_null(value) => {
                return Err(ec.new_type_error("WriteParams.data is not null"));
            }
            _ => None,
        };
        let position = match optional_member(&object, "position", ec)? {
            Some(value) if !Types::value_is_null(&value) => {
                Some(convert_js_to_unsigned_long_long(&value, ec)?)
            }
            _ => None,
        };
        let size = match optional_member(&object, "size", ec)? {
            Some(value) if !Types::value_is_null(&value) => {
                Some(convert_js_to_unsigned_long_long(&value, ec)?)
            }
            _ => None,
        };
        let type_value = required_member(&object, "type", ec)?;
        let type_string = convert_js_to_usv_string(type_value, ec)?.to_rust_string();
        match type_string.as_str() {
            "write" => {
                let Some(data) = data else {
                    return Err(syntax_error_value(ec));
                };
                Ok(FileSystemWriteChunk::Write { data, position })
            }
            "seek" => {
                let Some(position) = position else {
                    return Err(syntax_error_value(ec));
                };
                Ok(FileSystemWriteChunk::Seek { position })
            }
            "truncate" => {
                let Some(size) = size else {
                    return Err(syntax_error_value(ec));
                };
                Ok(FileSystemWriteChunk::Truncate { size })
            }
            _ => Err(ec.new_type_error("unknown WriteCommandType")),
        }
    } else if Types::value_is_null(&chunk) || Types::value_is_undefined(&chunk) {
        // Union conversion: null and undefined go to the dictionary member,
        // whose required type member is missing.
        Err(ec.new_type_error("WriteParams.type is required"))
    } else {
        let string = convert_js_to_usv_string(chunk, ec)?;
        Ok(FileSystemWriteChunk::Write {
            data: FileSystemWriteData::Text(string.to_rust_string()),
            position: None,
        })
    }
}

fn send_abort_writable(stream_id: u64, ec: &mut dyn ExecutionContext<Types>) {
    let info = match file_system_realm_info(ec) {
        Ok(Ok(info)) => info,
        Ok(Err(error)) => {
            log::error!(
                "failed to resolve the file system environment for aborting stream {stream_id}: {}",
                error.message
            );
            return;
        }
        Err(error) => {
            log::error!(
                "failed to resolve the file system environment for aborting stream {stream_id}: {}",
                error.display()
            );
            return;
        }
    };
    if let Err(error) = send_file_system_request(
        ec,
        FileSystemRequest::AbortWritable {
            content_process: info.content_process,
            env: info.env,
            stream_id,
        },
    ) {
        log::error!("failed to send abort for file system stream {stream_id}: {error:?}");
    }
}

/// <https://fs.spec.whatwg.org/#write-a-chunk>
pub(crate) fn write_a_chunk(
    stream_id: u64,
    chunk: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 1: Let input be the result of converting chunk to a FileSystemWriteChunkType. If this throws an exception, then return a promise rejected with that exception.
    let converted = match convert_write_chunk(chunk, ec) {
        Ok(converted) => converted,
        Err(error) => {
            // Note: The standard releases no lock when content rejects a chunk;
            // we enqueue the release here (the discrepancy in the design).
            log_tla_event_with_environment(
                ec,
                "FileSystem",
                "WriteAChunkRejectedInScript",
                vec![stream_id.to_string()],
            );
            send_abort_writable(stream_id, ec);
            return rejected_promise(error, ec);
        }
    };
    if tla_trace_enabled(ec) {
        match &converted {
            FileSystemWriteChunk::Write {
                data: FileSystemWriteData::Blob(blob),
                ..
            } if blob.parts.len() == 1
                && matches!(
                    blob.parts[0],
                    ipc_messages::filesystem::SerializedBlobPart::File { .. }
                ) =>
            {
                if let ipc_messages::filesystem::SerializedBlobPart::File { reference, .. } =
                    &blob.parts[0]
                {
                    log_tla_event_with_environment(
                        ec,
                        "FileSystem",
                        "WriteAChunkWithFile",
                        vec![
                            stream_id.to_string(),
                            reference.entry.to_string(),
                            reference.version.to_string(),
                        ],
                    );
                }
            }
            FileSystemWriteChunk::Write { data, .. } => {
                let token = match data {
                    FileSystemWriteData::Bytes(bytes) => tla_value_token(bytes),
                    FileSystemWriteData::Text(text) => tla_value_token(text.as_bytes()),
                    FileSystemWriteData::Blob(blob) => {
                        let mut bytes = Vec::new();
                        for part in &blob.parts {
                            match part {
                                ipc_messages::filesystem::SerializedBlobPart::Bytes(data) => {
                                    bytes.extend_from_slice(data);
                                }
                                ipc_messages::filesystem::SerializedBlobPart::File {
                                    reference,
                                    offset,
                                    length,
                                } => {
                                    bytes.extend_from_slice(
                                        format!(
                                            "{}:{}:{}:{}",
                                            reference.entry, reference.version, offset, length
                                        )
                                        .as_bytes(),
                                    );
                                }
                            }
                        }
                        tla_value_token(&bytes)
                    }
                };
                log_tla_event_with_environment(
                    ec,
                    "FileSystem",
                    "WriteAChunkWithBufferSource",
                    vec![stream_id.to_string(), token],
                );
            }
            FileSystemWriteChunk::Seek { .. } | FileSystemWriteChunk::Truncate { .. } => {
                // Note: The model leaves out seek and truncate.
            }
        }
    }
    // Step 2: Let p be a new promise.
    // Step 3: Enqueue the following steps to the file system queue:
    // Note: Steps 3.1 and 3.2 run in the network process
    // (net/src/filesystem/manager.rs::write_chunk); the queued storage task's
    // settlement runs in content/src/filesystem/tasks.rs::handle_settle.
    // Step 4: Return p.
    start_file_system_call(ec, PromiseKind::Value, |info, call| {
        FileSystemRequest::WriteChunk {
            reply: info.reply.clone(),
            call,
            content_process: info.content_process,
            env: info.env,
            storage_key: info.storage_key.clone(),
            stream_id,
            chunk: converted,
        }
    })
}

/// <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream> step 4.
pub(crate) fn close_algorithm(
    stream_id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 4.1: Let closeResult be a new promise.
    // Step 4.2: Enqueue the following steps to the file system queue:
    // Note: Steps 4.2.1 to 4.2.2.4.1 run in the network process
    // (net/src/filesystem/manager.rs::close_algorithm); step 4.2.2.4.2 runs in
    // content/src/filesystem/tasks.rs::handle_settle.
    // Step 4.3: Return closeResult.
    log_tla_event_with_environment(
        ec,
        "FileSystem",
        "CloseAlgorithm",
        vec![stream_id.to_string()],
    );
    start_file_system_call(ec, PromiseKind::Value, |info, call| {
        FileSystemRequest::CloseWritable {
            reply: info.reply.clone(),
            call,
            content_process: info.content_process,
            env: info.env,
            storage_key: info.storage_key.clone(),
            stream_id,
        }
    })
}

/// <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream> step 5.
pub(crate) fn abort_algorithm(
    stream_id: u64,
    _reason: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 5.1: Enqueue this step to the file system queue:
    // Step 5.1.1: Release the lock on stream’s [[file]].
    // Note: The release runs in the network process
    // (net/src/filesystem/manager.rs::abort_algorithm).
    send_abort_writable(stream_id, ec);
    resolved_promise(ec.value_undefined(), ec)
}

fn write_through_writer(
    stream: &crate::streams::WritableStream,
    chunk: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    let writer_object = stream.get_writer(ec)?;
    let writer =
        with_writable_stream_default_writer_ref(&writer_object, ec, |writer, _ec| writer.clone())?;
    let result = writer.write(chunk, ec)?;
    writable_stream_default_writer_release(writer, ec)?;
    Ok(result)
}

/// <https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-write>
pub(crate) fn write_method(
    stream: &crate::streams::WritableStream,
    data: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 1: Let writer be the result of getting a writer for this.
    // Step 2: Let result be the result of writing a chunk to writer given data.
    // Step 3: Release writer.
    // Step 4: Return result.
    write_through_writer(stream, data, ec)
}

/// <https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-seek>
pub(crate) fn seek_method(
    stream: &crate::streams::WritableStream,
    position: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 1: Let writer be the result of getting a writer for this.
    // Step 2: Let result be the result of writing a chunk to writer given «[ "type" → "seek", "position" → position ]».
    // Step 3: Release writer.
    // Step 4: Return result.
    let dictionary = ec.create_plain_object(None);
    let type_key = ec.property_key_from_str("type");
    let type_value = ec.value_from_string(ec.js_string_from_str("seek"));
    ec.create_data_property(dictionary.clone(), type_key, type_value)?;
    let position_key = ec.property_key_from_str("position");
    ec.create_data_property(dictionary.clone(), position_key, position)?;
    write_through_writer(stream, Types::value_from_object(dictionary), ec)
}

/// <https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-truncate>
pub(crate) fn truncate_method(
    stream: &crate::streams::WritableStream,
    size: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 1: Let writer be the result of getting a writer for this.
    // Step 2: Let result be the result of writing a chunk to writer given «[ "type" → "truncate", "size" → size ]».
    // Step 3: Release writer.
    // Step 4: Return result.
    let dictionary = ec.create_plain_object(None);
    let type_key = ec.property_key_from_str("type");
    let type_value = ec.value_from_string(ec.js_string_from_str("truncate"));
    ec.create_data_property(dictionary.clone(), type_key, type_value)?;
    let size_key = ec.property_key_from_str("size");
    ec.create_data_property(dictionary.clone(), size_key, size)?;
    write_through_writer(stream, Types::value_from_object(dictionary), ec)
}

pub(crate) fn with_stream_ref<T>(
    object: &JsObject,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(
        &crate::streams::WritableStream,
        &mut dyn ExecutionContext<Types>,
    ) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let stream = ec
        .with_object_any(object)
        .and_then(|data| {
            data.downcast_ref::<crate::streams::WritableStream>()
                .cloned()
        })
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemWritableFileStream"))?;
    f(&stream, ec)
}
