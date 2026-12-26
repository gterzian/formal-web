//! <https://w3c.github.io/FileAPI/#file-section>

use std::time::{SystemTime, UNIX_EPOCH};

use ipc_messages::filesystem::{FileReference, SerializedBlob};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::blob::{
    Blob, BlobPart, BlobPropertyBag, ByteSequencePart, EndingType, process_blob_parts,
};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://w3c.github.io/FileAPI/#dfn-file>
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

/// <https://w3c.github.io/FileAPI/#dfn-FilePropertyBag>
#[derive(Debug, Clone, Default)]
pub(crate) struct FilePropertyBag {
    /// The `type` member of FilePropertyBag.
    pub(crate) type_: String,
    /// <https://w3c.github.io/FileAPI/#dom-blobpropertybag-endings>
    pub(crate) endings: EndingType,
    /// <https://w3c.github.io/FileAPI/#dfn-lastModified>
    pub(crate) last_modified: Option<i64>,
}

impl File {
    /// <https://w3c.github.io/FileAPI/#file-constructor>
    pub(crate) fn constructor(
        parts: Vec<BlobPart>,
        name: String,
        options: FilePropertyBag,
    ) -> Self {
        // Step 1: Let bytes be the result of processing blob parts given fileBits and options.
        let blob_options = BlobPropertyBag {
            type_: String::new(),
            endings: options.endings,
        };
        let byte_sequence = process_blob_parts(parts, &blob_options);
        // Step 2: Let n be the fileName argument to the constructor.
        // Step 3: Process FilePropertyBag dictionary argument by running the following substeps:
        let mut type_ = options.type_;
        // Step 3.1: If the type member is provided and is not the empty string, let t be set to the type dictionary member. If t contains any characters outside the range U+0020 to U+007E, then set t to the empty string and return from these substeps.
        if !type_.is_empty()
            && type_
                .chars()
                .any(|ch| !(('\u{0020}'..='\u{007e}').contains(&ch)))
        {
            type_.clear();
        } else if !type_.is_empty() {
            // Step 3.2: Convert every character in t to ASCII lowercase.
            type_.make_ascii_lowercase();
        }
        // Step 3.3: If the lastModified member is provided, let d be set to the  lastModified dictionary member. If it is not provided, set d to the current date and time represented as the number of milliseconds since the Unix Epoch (which is the equivalent of Date.now() [ECMA-262]).
        let last_modified = options.last_modified.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0)
        });
        // Step 4: Return a new File object F such that:
        // Step 4.1: F refers to the bytes byte sequence.
        let blob = Blob::from_byte_sequence(type_, byte_sequence);
        // Step 4.2: F.size is set to the number of total bytes in bytes.
        // Step 4.3: F.name is set to n.
        // Step 4.4: F.type is set to t.
        // Step 4.5: F.lastModified is set to d.
        Self {
            blob,
            name,
            last_modified,
        }
    }

    pub(crate) fn from_serialized(blob: SerializedBlob, name: String, last_modified: i64) -> Self {
        Self {
            blob: Blob::from_serialized(blob),
            name,
            last_modified,
        }
    }

    /// <https://w3c.github.io/FileAPI/#dfn-name>
    pub(crate) fn name(&self) -> String {
        // The name of the file. On getting, this must return the name of the
        // file as a string. There are numerous file name variations and
        // conventions used by different underlying OS file systems; this is
        // merely the name of the file, without path information. On getting, if
        // user agents cannot make this information available, they must return
        // the empty string. If a File object is created using a constructor,
        // further normative conditions for this attribute are found in § 4.1
        // Constructor.
        self.name.clone()
    }

    /// <https://w3c.github.io/FileAPI/#dfn-lastModified>
    pub(crate) fn last_modified(&self) -> i64 {
        // The last modified date of the file. On getting, if user agents can
        // make this information available, this must return a long long set to
        // the time the file was last modified as the number of milliseconds
        // since the Unix Epoch. If the last modification date and time are not
        // known, the attribute must return the current date and time as a long
        // long representing the number of milliseconds since the Unix Epoch;
        // this is equivalent to Date.now() [ECMA-262]. If a File object is
        // created using a constructor, further normative conditions for this
        // attribute are found in § 4.1 Constructor.
        self.last_modified
    }
}

/// Creates the File for <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile> steps 4.3.4 to 4.3.9.
pub(crate) fn create_file_from_reference(
    reference: FileReference,
    name: String,
    last_modified: i64,
    size: u64,
    type_: String,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 4.3.4: Let f be a new File.
    // Step 4.3.5: Set f’s snapshot state to the current state of entry.
    // Step 4.3.6: Set f’s underlying byte sequence to entry’s binary data.
    let blob = Blob::from_byte_sequence(
        type_,
        vec![ByteSequencePart::File {
            snapshot_state: reference,
            offset: 0,
            length: size,
        }],
    );
    // Step 4.3.7: Set f’s name to entry’s name.
    // Step 4.3.8: Set f’s lastModified to entry’s modification timestamp.
    // Step 4.3.9: Set f’s type to an implementation-defined value, based on for example entry’s name or its file extension.
    let file = File {
        blob,
        name,
        last_modified,
    };
    // Note: Step 4.3.10, resolving result with f, runs in the storage task
    // (content/src/filesystem/tasks.rs::handle_settle).
    let object = create_interface_instance::<Types, File>(file, ec)?;
    Ok(Types::value_from_object(object))
}
