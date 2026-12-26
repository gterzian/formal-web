//! <https://w3c.github.io/FileAPI/#blob-section>

use std::rc::Rc;

use ipc_messages::filesystem::{SerializedBlob, SerializedBlobPart};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::filesystem::realm::{
    PromiseKind, error_value, start_get_stream, trace_file_system_event, with_file_system_realm,
};
use crate::js::Types;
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

    pub(crate) fn from_parts(parts: Vec<BlobInputPart>, media_type: String, endings: &str) -> Self {
        let media_type = normalize_media_type(media_type);
        let mut collected = Vec::new();
        for part in parts {
            match part {
                BlobInputPart::String(string) => {
                    let string = if endings == "native" {
                        convert_line_endings_to_native(&string)
                    } else {
                        string
                    };
                    collected.push(SerializedBlobPart::Bytes(string.into_bytes()));
                }
                BlobInputPart::Bytes(bytes) => {
                    collected.push(SerializedBlobPart::Bytes(bytes));
                }
                BlobInputPart::Blob(serialized) => {
                    collected.extend(serialized.parts);
                }
            }
        }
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
        let original_size = self.size();
        let relative_start = match start {
            None => 0,
            Some(value) if value < 0 => (original_size as i64 + value).max(0) as u64,
            Some(value) => (value as u64).min(original_size),
        };
        let relative_end = match end {
            None => original_size,
            Some(value) if value < 0 => (original_size as i64 + value).max(0) as u64,
            Some(value) => (value as u64).min(original_size),
        };
        let span = relative_end.saturating_sub(relative_start);
        let relative_content_type = content_type.map(normalize_media_type).unwrap_or_default();
        let mut parts = Vec::new();
        if span > 0 {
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
        // Step 1: Let stream be a new ReadableStream created in blob’s relevant Realm.
        // Step 2: Set up stream with byte reading support.
        // Step 4: Return stream.
        if let Some(bytes) = self.memory_bytes() {
            let (stream, stream_object) = create_readable_byte_stream(
                StartAlgorithm::ReturnUndefined,
                PullAlgorithm::ReturnUndefined,
                CancelAlgorithm::ReturnUndefined,
                ec,
            )?;
            if !bytes.is_empty() {
                let view = create_uint8_array_from_bytes(&bytes, ec)?;
                enqueue_chunk_into_readable_stream(&stream, Types::value_from_object(view), ec)?;
            }
            close_readable_stream_from_native(&stream, ec)?;
            return Ok(stream_object);
        }
        let (stream_id, realm) =
            with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
        let (stream, stream_object) = create_readable_byte_stream(
            StartAlgorithm::ReturnUndefined,
            PullAlgorithm::FileSystemBlob { stream_id },
            CancelAlgorithm::FileSystemBlob { stream_id },
            ec,
        )?;
        realm.register_stream(stream_id, stream.clone(), ec);
        // Step 3: Run the following steps in parallel:
        // Step 3.1: While not all bytes of blob have been read:
        // Step 3.1.1: Let bytes be the byte sequence that results from reading a chunk from blob, or failure if a chunk cannot be read.
        // Step 3.1.2: Queue a global task on the file reading task source.
        let serialized = self.serialized();
        trace_blob_get_stream(ec, &serialized, stream_id);
        match start_get_stream(stream_id, &serialized, ec)? {
            Ok(()) => {}
            Err(error) => {
                with_file_system_realm(ec, |realm, ec| Ok(realm.remove_stream(stream_id, ec)))?;
                let reason = error_value(&error, ec);
                crate::streams::error_readable_stream_from_native(&stream, reason, ec)?;
            }
        }
        Ok(stream_object)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-text>
    pub(crate) fn text(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsObject, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Return the result of transforming promise by a fulfillment handler that returns the result of running UTF-8 decode on its first argument.
        self.read_as_bytes(PromiseKind::Text, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-arraybuffer>
    pub(crate) fn array_buffer(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Return the result of transforming promise by a fulfillment handler that returns a new ArrayBuffer whose contents are its first argument.
        self.read_as_bytes(PromiseKind::ArrayBuffer, ec)
    }

    /// <https://w3c.github.io/FileAPI/#dom-blob-bytes>
    pub(crate) fn bytes(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let stream be the result of calling get stream on this.
        // Step 2: Let reader be the result of getting a reader from stream.
        // Step 3: Let promise be the result of reading all bytes from stream with reader.
        // Step 4: Return the result of transforming promise by a fulfillment handler that returns a new Uint8Array wrapping an ArrayBuffer containing its first argument.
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
        trace_blob_get_stream(ec, &serialized, stream_id);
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

fn trace_blob_get_stream(
    ec: &mut dyn ExecutionContext<Types>,
    blob: &SerializedBlob,
    stream_id: u64,
) {
    if let Some(reference) = blob.parts.iter().find_map(|part| match part {
        SerializedBlobPart::File { reference, .. } => Some(reference),
        SerializedBlobPart::Bytes(_) => None,
    }) {
        trace_file_system_event(
            ec,
            "BlobGetStream",
            vec![
                reference.entry.to_string(),
                reference.version.to_string(),
                stream_id.to_string(),
            ],
        );
    }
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

fn convert_line_endings_to_native(string: &str) -> String {
    #[cfg(windows)]
    let newline = "\r\n";
    #[cfg(not(windows))]
    let newline = "\n";
    let mut result = String::with_capacity(string.len());
    let mut chars = string.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            result.push_str(newline);
        } else if ch == '\n' {
            result.push_str(newline);
        } else {
            result.push(ch);
        }
    }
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
