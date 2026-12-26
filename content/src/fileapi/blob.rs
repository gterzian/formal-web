//! <https://w3c.github.io/FileAPI/#blob-section>

use std::rc::Rc;

use ipc_messages::filesystem::{
    FileReference, FileSystemError, FileSystemRequest, SerializedBlob, SerializedBlobPart,
};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::filesystem::realm::{
    PromiseKind, error_value, file_system_realm_info, send_file_system_request,
    with_file_system_realm,
};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event_with_environment;
use crate::streams::{
    CancelAlgorithm, PullAlgorithm, StartAlgorithm, close_readable_stream_from_native,
    create_readable_byte_stream, enqueue_chunk_into_readable_stream,
};
use crate::webidl::{create_array_buffer_from_bytes, create_uint8_array_from_bytes};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/FileAPI/#dfn-Blob>
#[derive(Clone)]
pub(crate) struct BlobData {
    /// <https://w3c.github.io/FileAPI/#dfn-type>
    pub(crate) media_type: String,

    /// The blob's byte-sequence parts.
    pub(crate) parts: Vec<SerializedBlobPart>,
}

/// <https://w3c.github.io/FileAPI/#dfn-Blob>
#[gc_struct]
pub(crate) struct Blob {
    #[ignore_trace]
    pub(crate) data: Rc<BlobData>,
}

pub(crate) enum BlobInputPart {
    Bytes(Vec<u8>),
    Blob(SerializedBlob),
    String(String),
}

impl Blob {
    pub(crate) fn from_serialized(serialized: SerializedBlob) -> Self {
        Self {
            data: Rc::new(BlobData {
                media_type: serialized.media_type,
                parts: serialized.parts,
            }),
        }
    }

    /// <https://w3c.github.io/FileAPI/#process-blob-parts>
    pub(crate) fn from_parts(parts: Vec<BlobInputPart>, media_type: String, endings: &str) -> Self {
        let media_type = normalize_media_type(media_type);
        // Step 1: Let bytes be an empty sequence of bytes.
        let mut collected = Vec::new();
        // Step 2: For each element in parts:
        for part in parts {
            match part {
                BlobInputPart::String(string) => {
                    // Step 2.1: If element is a USVString, run the following substeps:
                    // Step 2.1.1: Let s be element.
                    let string = if endings == "native" {
                        // Step 2.1.2: If the endings member of options is "native", set s to the result of converting line endings to native of element.
                        convert_line_endings_to_native(&string)
                    } else {
                        string
                    };
                    // Step 2.1.3: Append the result of UTF-8 encoding s to bytes.
                    collected.push(SerializedBlobPart::Bytes(string.into_bytes()));
                }
                BlobInputPart::Bytes(bytes) => {
                    // Step 2.2: If element is a BufferSource, get a copy of the bytes held by the buffer source, and append those bytes to bytes.
                    collected.push(SerializedBlobPart::Bytes(bytes));
                }
                BlobInputPart::Blob(serialized) => {
                    // Step 2.3: If element is a Blob, append the bytes it represents to bytes.
                    collected.extend(serialized.parts);
                }
            }
        }
        // Step 3: Return bytes.
        Self {
            data: Rc::new(BlobData {
                media_type,
                parts: collected,
            }),
        }
    }

    pub(crate) fn serialized(&self) -> SerializedBlob {
        SerializedBlob {
            media_type: self.data.media_type.clone(),
            parts: self.data.parts.clone(),
        }
    }

    /// <https://w3c.github.io/FileAPI/#dfn-size>
    pub(crate) fn size(&self) -> u64 {
        // Returns the size of the byte sequence in number of bytes. On getting,
        // conforming user agents must return the total number of bytes that can
        // be read by a FileReader or FileReaderSync object, or 0 if the Blob
        // has no bytes to be read.
        self.data
            .parts
            .iter()
            .map(|part| match part {
                SerializedBlobPart::Bytes(bytes) => bytes.len() as u64,
                SerializedBlobPart::File { length, .. } => *length,
            })
            .sum()
    }

    /// <https://w3c.github.io/FileAPI/#dfn-type>
    pub(crate) fn media_type(&self) -> String {
        // The ASCII-encoded string in lower case representing the media type
        // of the Blob. On getting, user agents must return the type of a Blob
        // as an ASCII-encoded string in lower case, such that when it is
        // converted to a byte sequence, it is a parsable MIME type, or the
        // empty string – 0 bytes – if the type cannot be determined.
        self.data.media_type.clone()
    }

    pub(crate) fn memory_bytes(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        for part in &self.data.parts {
            match part {
                SerializedBlobPart::Bytes(data) => bytes.extend_from_slice(data),
                SerializedBlobPart::File { .. } => return None,
            }
        }
        Some(bytes)
    }

    /// <https://w3c.github.io/FileAPI/#slice-blob>
    pub(crate) fn slice(
        &self,
        start: Option<i64>,
        end: Option<i64>,
        content_type: Option<String>,
    ) -> Blob {
        // Step 1: Let originalSize be blob’s size.
        let original_size = self.size();
        // Step 2: The start parameter, if non-null, is a value for the start point of a slice blob call, and must be treated as a byte-order position, with the zeroth position representing the first byte. User agents must normalize start according to the following:
        let relative_start = match start {
            // Step 2.1: If start is null, let relativeStart be 0.
            None => 0,
            // Step 2.2: If start is negative, let relativeStart be max((originalSize + start), 0).
            Some(value) if value < 0 => (original_size as i64 + value).max(0) as u64,
            // Step 2.3: Otherwise, let relativeStart be min(start, originalSize).
            Some(value) => (value as u64).min(original_size),
        };
        // Step 3: The end parameter, if non-null. is a value for the end point of a slice blob call. User agents must normalize end according to the following:
        let relative_end = match end {
            // Step 3.1: If end is null, let relativeEnd be originalSize.
            None => original_size,
            // Step 3.2: If end is negative, let relativeEnd be max((originalSize + end), 0).
            Some(value) if value < 0 => (original_size as i64 + value).max(0) as u64,
            // Step 3.3: Otherwise, let relativeEnd be min(end, originalSize).
            Some(value) => (value as u64).min(original_size),
        };
        // Step 4: The contentType parameter, if non-null, is used to set the ASCII-encoded string in lower case representing the media type of the Blob. User agents must normalize contentType according to the following:
        let relative_content_type = match content_type {
            // Step 4.1: If contentType is null, let relativeContentType be set to the empty string.
            None => String::new(),
            // Step 4.2: Otherwise, let relativeContentType be set to contentType and run the substeps below:
            Some(mut relative_content_type) => {
                // Step 4.2.1: If relativeContentType contains any characters outside the range of U+0020 to U+007E, then set relativeContentType to the empty string and return from these substeps.
                if relative_content_type
                    .chars()
                    .any(|ch| !(('\u{0020}'..='\u{007e}').contains(&ch)))
                {
                    String::new()
                } else {
                    // Step 4.2.2: Convert every character in relativeContentType to ASCII lowercase.
                    relative_content_type.make_ascii_lowercase();
                    relative_content_type
                }
            }
        };
        // Step 5: Let span be max((relativeEnd - relativeStart), 0).
        let span = relative_end.saturating_sub(relative_start);
        // Step 6: Return a new Blob object S with the following characteristics:
        let mut parts = Vec::new();
        if span > 0 {
            // Step 6.1: S refers to span consecutive bytes from blob’s associated byte sequence, beginning with the byte at byte-order position relativeStart.
            let slice_end = relative_start + span;
            let mut position = 0u64;
            for part in &self.data.parts {
                let part_len = match part {
                    SerializedBlobPart::Bytes(bytes) => bytes.len() as u64,
                    SerializedBlobPart::File { length, .. } => *length,
                };
                let part_start = position;
                let part_end = position + part_len;
                position = part_end;
                if part_end <= relative_start || part_start >= slice_end {
                    continue;
                }
                let overlap_start = relative_start.max(part_start) - part_start;
                let overlap_end = slice_end.min(part_end) - part_start;
                let overlap_len = overlap_end - overlap_start;
                match part {
                    SerializedBlobPart::Bytes(bytes) => {
                        parts.push(SerializedBlobPart::Bytes(
                            bytes[overlap_start as usize..overlap_end as usize].to_vec(),
                        ));
                    }
                    SerializedBlobPart::File {
                        reference, offset, ..
                    } => {
                        parts.push(SerializedBlobPart::File {
                            reference: reference.clone(),
                            offset: offset + overlap_start,
                            length: overlap_len,
                        });
                    }
                }
            }
        }
        // Step 6.2: S.size = span.
        // Step 6.3: S.type = relativeContentType.
        Self {
            data: Rc::new(BlobData {
                media_type: relative_content_type,
                parts,
            }),
        }
    }

    /// <https://w3c.github.io/FileAPI/#blob-get-stream>
    pub(crate) fn get_stream(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        let memory_bytes = self.memory_bytes();
        let file_stream = if memory_bytes.is_none() {
            let (stream_id, realm) =
                with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
            Some((stream_id, realm))
        } else {
            None
        };
        // Step 1: Let stream be a new ReadableStream created in blob’s relevant Realm.
        // Step 2: Set up stream with byte reading support.
        let (stream, stream_object) = match &file_stream {
            Some((stream_id, _)) => create_readable_byte_stream(
                StartAlgorithm::ReturnUndefined,
                PullAlgorithm::FileSystemBlob {
                    stream_id: *stream_id,
                },
                CancelAlgorithm::FileSystemBlob {
                    stream_id: *stream_id,
                },
                ec,
            )?,
            None => create_readable_byte_stream(
                StartAlgorithm::ReturnUndefined,
                PullAlgorithm::ReturnUndefined,
                CancelAlgorithm::ReturnUndefined,
                ec,
            )?,
        };
        if let Some((stream_id, realm)) = &file_stream {
            realm.register_stream(*stream_id, stream.clone(), ec);
        }
        // Step 3: Run the following steps in parallel:
        // Note: For a Blob whose parts are all bytes, the bytes are enqueued
        // inline below without a file reading task.  For a file reference, this
        // sends the get-stream request to the network process, which runs the
        // reading loop and queues each file reading task (steps 3.1.2.1 to
        // 3.1.2.3 run in content/src/filesystem/tasks.rs::deliver_readable_stream_chunk).
        if let Some(bytes) = memory_bytes {
            if !bytes.is_empty() {
                // Step 3.1.2.2: Let chunk be a new Uint8Array wrapping an ArrayBuffer containing bytes. If creating the ArrayBuffer throws an exception, then error stream with that exception and abort these steps.
                let view = create_uint8_array_from_bytes(&bytes, ec)?;
                // Step 3.1.2.3: Enqueue chunk in stream.
                enqueue_chunk_into_readable_stream(&stream, Types::value_from_object(view), ec)?;
            }
            // Note: The spec's reading loop closes the stream once all bytes
            // are read; memory-only blobs close it here after enqueueing.
            close_readable_stream_from_native(&stream, ec)?;
        } else if let Some((stream_id, _)) = file_stream {
            let serialized = self.serialized();
            if let Some(reference) = first_file_reference(&serialized) {
                log_tla_event_with_environment(
                    ec,
                    "FileSystem",
                    "BlobGetStream",
                    vec![
                        reference.entry.to_string(),
                        reference.version.to_string(),
                        stream_id.to_string(),
                    ],
                );
            }
            match start_get_stream(stream_id, &serialized, ec)? {
                Ok(()) => {}
                Err(error) => {
                    with_file_system_realm(ec, |realm, ec| Ok(realm.remove_stream(stream_id, ec)))?;
                    let reason = error_value(&error, ec);
                    crate::streams::error_readable_stream_from_native(&stream, reason, ec)?;
                }
            }
        }
        // Step 4: Return stream.
        Ok(stream_object)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-text>
    pub(crate) fn text(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsObject, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        // Step 2: Let reader be the result of getting a reader from stream. If that threw an exception, return a new promise rejected with that exception.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Return the result of transforming promise by a fulfillment handler that returns the result of running UTF-8 decode on its first argument.
        // Note: read_as_bytes runs the read for a memory Blob directly and, for a
        // file reference, consumes the get-stream chunks as BlobBytes.
        self.read_as_bytes(PromiseKind::Text, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-arraybuffer>
    pub(crate) fn array_buffer(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        // Step 2: Let reader be the result of getting a reader from stream. If that threw an exception, return a new promise rejected with that exception.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Return the result of transforming promise by a fulfillment handler that returns a new ArrayBuffer whose contents are its first argument.
        // Note: read_as_bytes runs the read for a memory Blob directly and, for a
        // file reference, consumes the get-stream chunks as BlobBytes.
        self.read_as_bytes(PromiseKind::ArrayBuffer, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-bytes>
    pub(crate) fn bytes(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        // Step 2: Let reader be the result of getting a reader from stream. If that threw an exception, return a new promise rejected with that exception.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Return the result of transforming promise by a fulfillment handler that returns a new Uint8Array wrapping an ArrayBuffer containing its first argument.
        // Note: read_as_bytes runs the read for a memory Blob directly and, for a
        // file reference, consumes the get-stream chunks as BlobBytes.
        self.read_as_bytes(PromiseKind::Uint8Array, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-textstream>
    pub(crate) fn text_stream(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        let stream_object = self.get_stream(ec)?;
        let mut stream =
            crate::streams::with_readable_stream_ref(&stream_object, ec, |stream, _ec| {
                stream.clone()
            })?;
        // Step 2: Let decoder be a new TextDecoderStream in this’s relevant realm.
        let constructor = crate::webidl::bindings::get_registry_constructor::<
            Types,
            crate::encoding::TextDecoderStream,
        >(ec)
        .ok_or_else(|| ec.new_type_error("TextDecoderStream is not registered"))?;
        let constructor = Types::object_as_constructor(&constructor)
            .ok_or_else(|| ec.new_type_error("TextDecoderStream is not a constructor"))?;
        let transform = ec.construct(constructor, &[], None)?;
        let transform = Types::value_from_object(transform);
        // Step 3: Set up decoder with UTF-8.
        // Note: TextDecoderStream's constructor sets up its decoder with the
        // default encoding, UTF-8.
        // Step 4: Return the result of calling stream, piped through decoder.
        let undefined = ec.value_undefined();
        stream.pipe_through(&transform, &undefined, ec)
    }

    pub(crate) fn read_as_bytes(
        &self,
        kind: PromiseKind,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        if let Some(bytes) = self.memory_bytes() {
            let (promise_value, resolvers) = ec.new_promise_pending()?;
            let promise_object = Types::value_as_object(&promise_value)
                .ok_or_else(|| ec.new_type_error("new_promise_pending did not return an object"))?;
            let value = bytes_to_js_value(&bytes, kind, ec)?;
            let undefined = ec.value_undefined();
            ec.call(&resolvers.resolve, &undefined, &[value])?;
            return Ok(promise_object);
        }
        let (promise_value, resolvers) = ec.new_promise_pending()?;
        let promise_object = Types::value_as_object(&promise_value)
            .ok_or_else(|| ec.new_type_error("new_promise_pending did not return an object"))?;
        let (stream_id, realm) =
            with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
        realm.register_blob_bytes_stream(stream_id, kind, resolvers.clone(), ec);
        let serialized = self.serialized();
        if let Some(reference) = first_file_reference(&serialized) {
            log_tla_event_with_environment(
                ec,
                "FileSystem",
                "BlobGetStream",
                vec![
                    reference.entry.to_string(),
                    reference.version.to_string(),
                    stream_id.to_string(),
                ],
            );
        }
        match start_get_stream(stream_id, &serialized, ec)? {
            Ok(()) => {}
            Err(error) => {
                with_file_system_realm(ec, |realm, ec| Ok(realm.remove_stream(stream_id, ec)))?;
                let reason = error_value(&error, ec);
                let undefined = ec.value_undefined();
                ec.call(&resolvers.reject, &undefined, &[reason])?;
            }
        }
        Ok(promise_object)
    }
}

pub(crate) fn first_file_reference(blob: &SerializedBlob) -> Option<&FileReference> {
    blob.parts.iter().find_map(|part| match part {
        SerializedBlobPart::File { reference, .. } => Some(reference),
        SerializedBlobPart::Bytes(_) => None,
    })
}

/// <https://w3c.github.io/FileAPI/#blob-get-stream>
pub(crate) fn start_get_stream(
    stream_id: u64,
    blob: &SerializedBlob,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Result<(), FileSystemError>, Types> {
    // Step 3: Run the following steps in parallel:
    // Note: This sends the request that starts step 3 in the network process
    // (net/src/filesystem/manager.rs::get_stream), then requests the first
    // chunk (step 3.1.1).
    let info = match file_system_realm_info(ec)? {
        Ok(info) => info,
        Err(error) => return Ok(Err(error)),
    };
    let get_request = FileSystemRequest::GetStream {
        reply: info.reply.clone(),
        content_process: info.content_process,
        env: info.env,
        storage_key: info.storage_key.clone(),
        stream_id,
        blob: blob.clone(),
    };
    send_file_system_request(ec, get_request)?;
    let should_pull =
        with_file_system_realm(
            ec,
            |realm, ec| Ok(realm.stream_mark_awaiting(stream_id, ec)),
        )?;
    if should_pull {
        send_file_system_request(
            ec,
            FileSystemRequest::PullStream {
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key,
                stream_id,
            },
        )?;
    }
    Ok(Ok(()))
}

pub(crate) fn bytes_to_js_value(
    bytes: &[u8],
    kind: PromiseKind,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match kind {
        PromiseKind::Text => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            Ok(ec.value_from_string(ec.js_string_from_str(&text)))
        }
        PromiseKind::ArrayBuffer => {
            let buffer = create_array_buffer_from_bytes(bytes, ec)?;
            Ok(Types::value_from_object(Types::object_from_array_buffer(
                buffer,
            )))
        }
        _ => {
            let view = create_uint8_array_from_bytes(bytes, ec)?;
            Ok(Types::value_from_object(view))
        }
    }
}

fn normalize_media_type(mut media_type: String) -> String {
    if media_type.is_empty() {
        return media_type;
    }
    if media_type
        .chars()
        .any(|ch| !(('\u{0020}'..='\u{007e}').contains(&ch)))
    {
        return String::new();
    }
    media_type.make_ascii_lowercase();
    media_type
}

/// <https://w3c.github.io/FileAPI/#convert-line-endings-to-native>
fn convert_line_endings_to_native(string: &str) -> String {
    // Step 1: Let native line ending be the code point U+000A LF.
    // Step 2: If the underlying platform’s conventions are to represent newlines as a carriage return and line feed sequence, set native line ending to the code point U+000D CR followed by the code point U+000A LF.
    #[cfg(windows)]
    let newline = "\r\n";
    #[cfg(not(windows))]
    let newline = "\n";
    // Step 3: Set result to the empty string.
    let mut result = String::with_capacity(string.len());
    let mut chars = string.chars().peekable();
    // Step 4: Let position be a position variable for s, initially pointing at the start of s.
    // Step 5: Let token be the result of collecting a sequence of code points that are not equal to U+000A LF or U+000D CR from s given position.
    // Step 6: Append token to result.
    // Step 7: While position is not past the end of s:
    while let Some(ch) = chars.next() {
        // Step 7.1: If the code point at position within s equals U+000D CR:
        if ch == '\r' {
            // Step 7.1.1: Append native line ending to result.
            // Step 7.1.2: Advance position by 1.
            // Step 7.1.3: If position is not past the end of s and the code point at position within s equals U+000A LF advance position by 1.
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            result.push_str(newline);
        // Step 7.2: Otherwise if the code point at position within s equals U+000A LF, advance position by 1 and append native line ending to result.
        } else if ch == '\n' {
            result.push_str(newline);
        } else {
            // Step 7.3: Let token be the result of collecting a sequence of code points that are not equal to U+000A LF or U+000D CR from s given position.
            // Step 7.4: Append token to result.
            result.push(ch);
        }
    }
    // Step 8: Return result.
    result
}

pub(crate) fn blob_from_js_value(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<Blob> {
    let object = Types::value_as_object(value)?;
    ec.with_object_any(&object).and_then(|data| {
        data.downcast_ref::<Blob>().cloned().or_else(|| {
            data.downcast_ref::<crate::fileapi::File>()
                .map(|file| file.blob.clone())
        })
    })
}
