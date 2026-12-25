//! <https://fetch.spec.whatwg.org/#response-class>

use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::Blob;
use crate::fileapi::blob::BlobInputPart;
use crate::js::Types;

type JsObject = <Types as JsTypes>::JsObject;

/// <https://fetch.spec.whatwg.org/#response-class>
#[gc_struct]
pub(crate) struct Response {
    /// <https://fetch.spec.whatwg.org/#concept-body>
    pub(crate) blob: Blob,
}

impl Response {
    pub(crate) fn from_blob(blob: Blob) -> Self {
        Self { blob }
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-text>
    pub(crate) fn text(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsObject, Types> {
        self.blob.text(ec)
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-arraybuffer>
    pub(crate) fn array_buffer(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        self.blob.array_buffer(ec)
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-bytes>
    pub(crate) fn bytes(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        self.blob.bytes(ec)
    }

    /// <https://fetch.spec.whatwg.org/#dom-body-blob>
    pub(crate) fn blob(&self) -> Blob {
        self.blob.clone()
    }
}

pub(crate) fn blob_from_response_body(
    parts: Vec<BlobInputPart>,
    media_type: String,
    ec: &mut dyn ExecutionContext<Types>,
) -> Blob {
    Blob::from_parts(parts, media_type, "transparent", ec)
}
