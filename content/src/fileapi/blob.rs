//! <https://w3c.github.io/FileAPI/#blob-section>

use std::mem::take;

use ipc_messages::filesystem::{
    FileReference, FileSystemError, FileSystemRequest, SerializedBlob, SerializedBlobPart,
};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::encoding::TextDecoderStream;
use crate::fileapi::file::File;
use crate::filesystem::realm::{
    PromiseKind, error_value, file_system_realm_info, send_file_system_request,
    with_file_system_realm,
};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event_with_environment;
use crate::streams::{
    CancelAlgorithm, PullAlgorithm, StartAlgorithm, close_readable_stream_from_native,
    create_readable_byte_stream, enqueue_chunk_into_readable_stream,
    error_readable_stream_from_native, with_readable_stream_ref,
};
use crate::webidl::bindings::get_registry_constructor;
use crate::webidl::{create_array_buffer_from_bytes, create_uint8_array_from_bytes};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// One part of a Blob's associated byte sequence.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ByteSequencePart {
    Bytes(Vec<u8>),
    File {
        /// <https://w3c.github.io/FileAPI/#snapshot-state>
        snapshot_state: FileReference,
        offset: u64,
        length: u64,
    },
}

impl ByteSequencePart {
    fn length(&self) -> u64 {
        match self {
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::File { length, .. } => *length,
        }
    }

    fn serialized(&self) -> SerializedBlobPart {
        match self {
            Self::Bytes(bytes) => SerializedBlobPart::Bytes(bytes.clone()),
            Self::File {
                snapshot_state,
                offset,
                length,
            } => SerializedBlobPart::File {
                snapshot_state: snapshot_state.clone(),
                offset: *offset,
                length: *length,
            },
        }
    }

    fn from_serialized(part: SerializedBlobPart) -> Self {
        match part {
            SerializedBlobPart::Bytes(bytes) => Self::Bytes(bytes),
            SerializedBlobPart::File {
                snapshot_state,
                offset,
                length,
            } => Self::File {
                snapshot_state,
                offset,
                length,
            },
        }
    }
}

/// <https://w3c.github.io/FileAPI/#dfn-Blob>
#[derive(Clone)]
pub(crate) struct BlobData {
    /// <https://w3c.github.io/FileAPI/#dfn-type>
    pub(crate) type_: String,

    /// The Blob's associated byte sequence. A file-backed part carries the
    /// snapshot state captured from its source entry.
    /// <https://w3c.github.io/FileAPI/#dfn-Blob>
    pub(crate) byte_sequence: Vec<ByteSequencePart>,
}

/// <https://w3c.github.io/FileAPI/#dfn-Blob>
#[gc_struct]
pub(crate) struct Blob {
    #[ignore_trace]
    pub(crate) data: BlobData,
}

/// <https://w3c.github.io/FileAPI/#typedefdef-blobpart>
pub(crate) enum BlobPart {
    Bytes(Vec<u8>),
    Blob(Blob),
    String(String),
}

/// <https://w3c.github.io/FileAPI/#enumdef-endingtype>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum EndingType {
    /// <https://w3c.github.io/FileAPI/#dom-endingtype-transparent>
    #[default]
    Transparent,
    /// <https://w3c.github.io/FileAPI/#dom-endingtype-native>
    Native,
}

/// <https://w3c.github.io/FileAPI/#dfn-BlobPropertyBag>
#[derive(Debug, Clone, Default)]
pub(crate) struct BlobPropertyBag {
    /// The `type` member of BlobPropertyBag.
    pub(crate) type_: String,
    /// <https://w3c.github.io/FileAPI/#dom-blobpropertybag-endings>
    pub(crate) endings: EndingType,
}

impl BlobData {
    pub(crate) fn from_serialized(serialized: SerializedBlob) -> Self {
        Self {
            type_: serialized.type_,
            byte_sequence: serialized
                .byte_sequence
                .into_iter()
                .map(ByteSequencePart::from_serialized)
                .collect(),
        }
    }

    pub(crate) fn serialized(&self) -> SerializedBlob {
        SerializedBlob {
            type_: self.type_.clone(),
            byte_sequence: self
                .byte_sequence
                .iter()
                .map(ByteSequencePart::serialized)
                .collect(),
        }
    }
}

impl Blob {
    /// <https://w3c.github.io/FileAPI/#dom-blob-blob>
    pub(crate) fn constructor(parts: Option<Vec<BlobPart>>, options: BlobPropertyBag) -> Self {
        // Step 1: If invoked with zero parameters, return a new Blob object consisting of 0 bytes, with size set to 0, and with type set to the empty string.
        let Some(parts) = parts else {
            return Self::from_byte_sequence(String::new(), Vec::new());
        };
        // Step 2: Let bytes be the result of processing blob parts given blobParts and options.
        let byte_sequence = process_blob_parts(parts, &options);
        // Step 3: If the type member of the options argument is not the empty string, run the following sub-steps:
        let mut type_ = options.type_;
        if !type_.is_empty() {
            // Step 3.1: Let t be the type dictionary member. If t contains any characters outside the range U+0020 to U+007E, then set t to the empty string and return from these substeps.
            if type_
                .chars()
                .any(|ch| !(('\u{0020}'..='\u{007e}').contains(&ch)))
            {
                type_.clear();
            } else {
                // Step 3.2: Convert every character in t to ASCII lowercase.
                type_.make_ascii_lowercase();
            }
        }
        // Step 4: Return a Blob object referring to bytes as its associated byte sequence, with its size set to the length of bytes, and its type set to the value of t from the substeps above.
        Self::from_byte_sequence(type_, byte_sequence)
    }

    pub(crate) fn from_byte_sequence(type_: String, byte_sequence: Vec<ByteSequencePart>) -> Self {
        Self {
            data: BlobData {
                type_,
                byte_sequence,
            },
        }
    }

    pub(crate) fn from_serialized(serialized: SerializedBlob) -> Self {
        Self {
            data: BlobData::from_serialized(serialized),
        }
    }

    pub(crate) fn serialized(&self) -> SerializedBlob {
        self.data.serialized()
    }

    /// <https://w3c.github.io/FileAPI/#dfn-size>
    pub(crate) fn size(&self) -> u64 {
        // Returns the size of the byte sequence in number of bytes. On getting,
        // conforming user agents must return the total number of bytes that can
        // be read by a FileReader or FileReaderSync object, or 0 if the Blob
        // has no bytes to be read.
        self.data
            .byte_sequence
            .iter()
            .map(ByteSequencePart::length)
            .sum()
    }

    /// <https://w3c.github.io/FileAPI/#dfn-type>
    pub(crate) fn type_(&self) -> String {
        // The ASCII-encoded string in lower case representing the media type
        // of the Blob. On getting, user agents must return the type of a Blob
        // as an ASCII-encoded string in lower case, such that when it is
        // converted to a byte sequence, it is a parsable MIME type, or the
        // empty string – 0 bytes – if the type cannot be determined.
        self.data.type_.clone()
    }

    pub(crate) fn memory_bytes(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        for part in &self.data.byte_sequence {
            match part {
                ByteSequencePart::Bytes(data) => bytes.extend_from_slice(data),
                ByteSequencePart::File { .. } => return None,
            }
        }
        Some(bytes)
    }

    pub(crate) fn first_file_reference(&self) -> Option<&FileReference> {
        self.data.byte_sequence.iter().find_map(|part| match part {
            ByteSequencePart::File { snapshot_state, .. } => Some(snapshot_state),
            ByteSequencePart::Bytes(_) => None,
        })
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
        let mut byte_sequence = Vec::new();
        if span > 0 {
            // Step 6.1: S refers to span consecutive bytes from blob’s associated byte sequence, beginning with the byte at byte-order position relativeStart.
            let slice_end = relative_start + span;
            let mut position = 0u64;
            for part in &self.data.byte_sequence {
                let part_len = part.length();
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
                    ByteSequencePart::Bytes(bytes) => {
                        byte_sequence.push(ByteSequencePart::Bytes(
                            bytes[overlap_start as usize..overlap_end as usize].to_vec(),
                        ));
                    }
                    ByteSequencePart::File {
                        snapshot_state,
                        offset,
                        ..
                    } => {
                        byte_sequence.push(ByteSequencePart::File {
                            snapshot_state: snapshot_state.clone(),
                            offset: offset + overlap_start,
                            length: overlap_len,
                        });
                    }
                }
            }
        }
        // Step 6.2: S.size = span.
        // Step 6.3: S.type = relativeContentType.
        Self::from_byte_sequence(relative_content_type, byte_sequence)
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
                PullAlgorithm::ReturnUndefined,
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
        // inline below without a file reading task. For a file reference, the
        // network process reads the whole blob in one go and sends one
        // FileSystemTask::StreamChunk, which content runs as the queued task.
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
            if let Some(snapshot_state) = self.first_file_reference() {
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
            match start_get_stream(stream_id, &serialized, ec)? {
                Ok(()) => {}
                Err(error) => {
                    with_file_system_realm(ec, |realm, ec| Ok(realm.remove_stream(stream_id, ec)))?;
                    let reason = error_value(&error, ec);
                    error_readable_stream_from_native(&stream, reason, ec)?;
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
        // Note: This implementation skips the stream and reader steps (steps
        // 1-3): an all-in-memory blob resolves directly from its bytes, and a
        // file-backed blob reads its bytes from net through one IPC request
        // rather than through a stream reader.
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
        // Note: This implementation skips the stream and reader steps (steps
        // 1-3): an all-in-memory blob resolves directly from its bytes, and a
        // file-backed blob reads its bytes from net through one IPC request
        // rather than through a stream reader.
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
        // Note: This implementation skips the stream and reader steps (steps
        // 1-3): an all-in-memory blob resolves directly from its bytes, and a
        // file-backed blob reads its bytes from net through one IPC request
        // rather than through a stream reader.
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
            with_readable_stream_ref(&stream_object, ec, |stream, _ec| stream.clone())?;
        // Step 2: Let decoder be a new TextDecoderStream in this’s relevant realm.
        let constructor = get_registry_constructor::<Types, TextDecoderStream>(ec)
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
        if let Some(snapshot_state) = self.first_file_reference() {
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

/// <https://w3c.github.io/FileAPI/#process-blob-parts>
pub(crate) fn process_blob_parts(
    parts: Vec<BlobPart>,
    options: &BlobPropertyBag,
) -> Vec<ByteSequencePart> {
    // Step 1: Let bytes be an empty sequence of bytes.
    let mut bytes = Vec::new();
    // Step 2: For each element in parts:
    for part in parts {
        match part {
            // Step 2.1: If element is a USVString, run the following substeps:
            BlobPart::String(string) => {
                // Step 2.1.1: Let s be element.
                let string = if options.endings == EndingType::Native {
                    // Step 2.1.2: If the endings member of options is "native",
                    // set s to the result of converting line endings to native of element.
                    convert_line_endings_to_native(&string)
                } else {
                    string
                };
                // Step 2.1.3: Append the result of UTF-8 encoding s to bytes.
                bytes.push(ByteSequencePart::Bytes(string.into_bytes()));
            }
            // Step 2.2: If element is a BufferSource, get a copy of the bytes held by the buffer source, and append those bytes to bytes.
            BlobPart::Bytes(data) => {
                bytes.push(ByteSequencePart::Bytes(data));
            }
            // Step 2.3: If element is a Blob, append the bytes it represents to bytes.
            BlobPart::Blob(mut blob) => {
                bytes.extend(take(&mut blob.data.byte_sequence));
            }
        }
    }
    // Step 3: Return bytes.
    bytes
}

/// <https://w3c.github.io/FileAPI/#blob-get-stream>
pub(crate) fn start_get_stream(
    stream_id: u64,
    blob: &SerializedBlob,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Result<(), FileSystemError>, Types> {
    // Step 3: Run the following steps in parallel:
    // Note: This sends the request that starts step 3 in the network process
    // (net/src/filesystem/manager.rs::get_stream); net reads the whole blob
    // and sends the resulting bytes back as one queued task.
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
        data.downcast_ref::<Blob>()
            .cloned()
            .or_else(|| data.downcast_ref::<File>().map(|file| file.blob.clone()))
    })
}
