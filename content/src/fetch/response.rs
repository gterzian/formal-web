//! <https://fetch.spec.whatwg.org/#response-class>

use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::blob::{Blob, ByteSequencePart, bytes_to_js_value};
use crate::filesystem::realm::PromiseKind;
use crate::js::Types;

type JsObject = <Types as JsTypes>::JsObject;

/// <https://fetch.spec.whatwg.org/#concept-body>
#[gc_struct]
pub(crate) enum ResponseBody {
    Bytes {
        #[ignore_trace]
        bytes: Vec<u8>,
    },
    Blob(Blob),
}

/// <https://fetch.spec.whatwg.org/#response-class>
#[gc_struct]
pub(crate) struct Response {
    /// <https://fetch.spec.whatwg.org/#concept-body>
    pub(crate) body: ResponseBody,

    /// <https://fetch.spec.whatwg.org/#body-with-type-type>
    #[ignore_trace]
    pub(crate) type_: Option<String>,
}

/// <https://fetch.spec.whatwg.org/#bodyinit>
pub(crate) enum ResponseBodyInit {
    /// A Blob body.
    Blob(Blob),
    /// A BufferSource body.
    BufferSource(Vec<u8>),
    /// A USVString body.
    String(String),
}

impl Response {
    /// <https://fetch.spec.whatwg.org/#dom-response>
    pub(crate) fn constructor(
        body: Option<ResponseBodyInit>,
        content_type: Option<String>,
    ) -> Self {
        // Step 1: Set this’s response to a new response.
        // Step 2: Set this’s headers to a new Headers object with this’s relevant realm, whose header list is this’s response’s header list and guard is "response".
        // Note: Headers and ResponseInit (status, statusText, headers) are not
        // modeled beyond the Content-Type header passed in by the binding.
        // Step 3: Let bodyWithType be null.
        let mut body_with_type = None;
        // Step 4: If body is non-null, then set bodyWithType to the result of extracting body.
        // Note: Only Blob, BufferSource and USVString are extracted; FormData,
        // URLSearchParams and ReadableStream are not implemented.
        if let Some(body) = body {
            let (response_body, type_) = match body {
                ResponseBodyInit::Blob(blob) => {
                    let type_ = if blob.type_().is_empty() {
                        None
                    } else {
                        Some(blob.type_())
                    };
                    (ResponseBody::Blob(blob), type_)
                }
                ResponseBodyInit::BufferSource(bytes) => (ResponseBody::Bytes { bytes }, None),
                ResponseBodyInit::String(string) => (
                    ResponseBody::Bytes {
                        bytes: string.into_bytes(),
                    },
                    Some(String::from("text/plain;charset=UTF-8")),
                ),
            };
            body_with_type = Some((response_body, type_));
        }
        // Step 5: Perform initialize a response given this, init, and bodyWithType.
        // Note: Status, statusText and null-body status checks are not
        // implemented; the Content-Type header wins when the init supplies it.
        match body_with_type {
            Some((body, type_)) => Self {
                body,
                type_: content_type.or(type_),
            },
            None => Self {
                body: ResponseBody::Bytes { bytes: Vec::new() },
                type_: content_type,
            },
        }
    }

    fn bytes_promise(
        bytes: &[u8],
        kind: PromiseKind,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        let (promise_value, resolvers) = ec.new_promise_pending()?;
        let promise_object = Types::value_as_object(&promise_value)
            .ok_or_else(|| ec.new_type_error("new_promise_pending did not return an object"))?;
        let value = bytes_to_js_value(bytes, kind, ec)?;
        let undefined = ec.value_undefined();
        ec.call(&resolvers.resolve, &undefined, &[value])?;
        Ok(promise_object)
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-text>
    pub(crate) fn text(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsObject, Types> {
        // The text() method steps are to return the result of running consume body with this and UTF-8 decode.
        match &self.body {
            ResponseBody::Blob(blob) => blob.text(ec),
            ResponseBody::Bytes { bytes } => Self::bytes_promise(bytes, PromiseKind::Text, ec),
        }
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-arraybuffer>
    pub(crate) fn array_buffer(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // The arrayBuffer() method steps are to return the result of running consume body with this and the following step given bytes (a byte sequence): return the result of creating an ArrayBuffer from bytes in this’s relevant realm.
        match &self.body {
            ResponseBody::Blob(blob) => blob.array_buffer(ec),
            ResponseBody::Bytes { bytes } => {
                Self::bytes_promise(bytes, PromiseKind::ArrayBuffer, ec)
            }
        }
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-bytes>
    pub(crate) fn bytes(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // The bytes() method steps are to return the result of running consume body with this and the following step given bytes (a byte sequence): return the result of creating a Uint8Array from bytes in this’s relevant realm.
        match &self.body {
            ResponseBody::Blob(blob) => blob.bytes(ec),
            ResponseBody::Bytes { bytes } => {
                Self::bytes_promise(bytes, PromiseKind::Uint8Array, ec)
            }
        }
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-blob>
    pub(crate) fn blob(&self) -> Blob {
        // The blob() method steps are to return the result of running consume body with this and the following step given bytes (a byte sequence): return a Blob whose contents are bytes and whose type attribute is the result of get the MIME type with this.
        match &self.body {
            ResponseBody::Bytes { bytes } => Blob::from_byte_sequence(
                self.type_.clone().unwrap_or_default(),
                vec![ByteSequencePart::Bytes(bytes.clone())],
            ),
            ResponseBody::Blob(blob) => {
                let type_ = self.type_.clone().unwrap_or_else(|| blob.type_());
                if type_ == blob.type_() {
                    blob.clone()
                } else {
                    Blob::from_byte_sequence(type_, blob.data.byte_sequence.clone())
                }
            }
        }
    }
}
