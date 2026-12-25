//! <https://w3c.github.io/FileAPI/#file-section>

use std::time::{SystemTime, UNIX_EPOCH};

use ipc_messages::filesystem::{FileReference, SerializedBlob, SerializedBlobPart};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::blob::{Blob, BlobInputPart};
use crate::js::Types;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://w3c.github.io/FileAPI/#dfn-File>
#[gc_struct]
pub(crate) struct File {
    /// The underlying Blob.
    pub(crate) blob: Blob,

    /// <https://w3c.github.io/FileAPI/#dfn-name>
    #[ignore_trace]
    pub(crate) name: String,

    /// <https://w3c.github.io/FileAPI/#dfn-lastModified>
    #[ignore_trace]
    pub(crate) last_modified: i64,
}

impl File {
    pub(crate) fn from_parts(
        parts: Vec<BlobInputPart>,
        name: String,
        media_type: String,
        endings: &str,
        last_modified: Option<i64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let blob = Blob::from_parts(parts, media_type, endings, ec);
        let last_modified = last_modified.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0)
        });
        Self {
            blob,
            name,
            last_modified,
        }
    }

    pub(crate) fn from_serialized(
        blob: SerializedBlob,
        name: String,
        last_modified: i64,
        _ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            blob: Blob::from_serialized(blob),
            name,
            last_modified,
        }
    }

    pub(crate) fn name(&self) -> String {
        self.name.clone()
    }

    pub(crate) fn last_modified(&self) -> i64 {
        self.last_modified
    }
}

/// Builds the File returned by getFile() from the parallel file reference.
pub(crate) fn create_file_from_reference(
    reference: FileReference,
    name: String,
    last_modified: i64,
    size: u64,
    media_type: String,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = Blob::from_serialized(SerializedBlob {
        media_type,
        parts: vec![SerializedBlobPart::File {
            reference,
            offset: 0,
            length: size,
        }],
    });
    let file = File {
        blob,
        name,
        last_modified,
    };
    let object = crate::webidl::bindings::create_interface_instance::<Types, File>(file, ec)?;
    Ok(Types::value_from_object(object))
}
