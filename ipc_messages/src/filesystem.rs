//! Wire types for the File System Standard (<https://fs.spec.whatwg.org/>)
//! and the File API (<https://w3c.github.io/FileAPI/>).
//!
//! Script objects — handles, blobs, files, writable streams and sync access
//! handles — live in the content process.  The parallel state of the standard —
//! entries, locks, swap files and running reads — lives in the network
//! process.  Signed locators and file references cross the boundary so content
//! can hold a handle or a File without keeping the entry itself.

use crate::content::EventLoopId;
use crate::content::{Command, DocumentId};
use ipc::{IpcSender, SharedBytes};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// <https://fs.spec.whatwg.org/#enumdef-filesystemhandlekind>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileSystemHandleKind {
    /// <https://fs.spec.whatwg.org/#dom-filesystemhandlekind-file>
    File,

    /// <https://fs.spec.whatwg.org/#dom-filesystemhandlekind-directory>
    Directory,
}

impl FileSystemHandleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
        }
    }
}

/// <https://fs.spec.whatwg.org/#file-system-locator>
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Locator {
    /// <https://fs.spec.whatwg.org/#locator-kind>
    pub kind: FileSystemHandleKind,

    /// <https://fs.spec.whatwg.org/#locator-root>
    pub root: String,

    /// <https://fs.spec.whatwg.org/#locator-path>
    pub path: Vec<String>,
}

/// A locator net has signed and sent to content.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SignedLocator {
    pub locator: Locator,

    /// The signature net computes over the serialized locator with its
    /// persistent key.
    pub signature: Vec<u8>,
}

impl SignedLocator {
    /// <https://fs.spec.whatwg.org/#dom-filesystemhandle-kind>
    pub fn kind(&self) -> FileSystemHandleKind {
        // The kind getter steps are to return this’s locator’s kind.
        self.locator.kind
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemhandle-name>
    pub fn name(&self) -> String {
        // The name getter steps are to return the last item (a string) of
        // this’s locator’s path.
        self.locator.path.last().cloned().unwrap_or_default()
    }
}

/// <https://w3c.github.io/FileAPI/#snapshot-state>
///
/// A signed reference to one version of a file entry.  Content keeps the
/// reference in a File's parts; net checks the signature and the version
/// before reading or copying the referenced bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReference {
    pub entry: u64,
    pub version: u64,
    pub signature: Vec<u8>,
}

/// One part of a Blob's byte sequence: bytes held by content, or a range of a
/// file reference whose bytes stay in net.  The `Bytes` payload stays inline
/// because a `SerializedBlob` can be part of a `SerializedRecord` that net
/// persists to SQLite with postcard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SerializedBlobPart {
    Bytes(Vec<u8>),
    File {
        /// <https://w3c.github.io/FileAPI/#snapshot-state>
        snapshot_state: FileReference,
        offset: u64,
        length: u64,
    },
}

/// <https://w3c.github.io/FileAPI/#dfn-Blob>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializedBlob {
    /// <https://w3c.github.io/FileAPI/#dfn-type>
    pub type_: String,
    pub byte_sequence: Vec<SerializedBlobPart>,
}

/// <https://webidl.spec.whatwg.org/#idl-DOMException>
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSystemError {
    pub name: String,
    pub message: String,
}

impl FileSystemError {
    pub fn new(name: &str, message: &str) -> Self {
        Self {
            name: name.to_owned(),
            message: message.to_owned(),
        }
    }
}

/// <https://fs.spec.whatwg.org/#typedefdef-filesystemwritechunktype>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FileSystemWriteData {
    Bytes(SharedBytes),
    Blob(SerializedBlob),
    Text(String),
}

/// One converted FileSystemWriteChunkType command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FileSystemWriteChunk {
    Write {
        data: FileSystemWriteData,
        position: Option<u64>,
    },
    Seek {
        position: u64,
    },
    Truncate {
        size: u64,
    },
}

/// Where net delivers the tasks a content process's requests produce.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSystemReplyTarget {
    pub content_command_sender: IpcSender<Command>,
    pub document_id: DocumentId,
}

/// A completed value delivered by a File System task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FileSystemTaskValue {
    Undefined,
    Boolean(bool),
    Handle(SignedLocator),
    File {
        reference: FileReference,
        name: String,
        last_modified: i64,
        size: u64,
        type_: String,
    },
    WritableStream {
        stream_id: u64,
    },
    SyncAccessHandle {
        access_id: u64,
    },
    Resolve(Option<Vec<String>>),
    Bytes(SharedBytes),
    IterationEntry {
        name: String,
        locator: SignedLocator,
    },
}

/// A task queued by the parallel steps back to the event loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FileSystemTask {
    /// Resolves or rejects the promise identified by `call`.
    Settle {
        call: u64,
        result: Result<FileSystemTaskValue, FileSystemError>,
    },

    /// The byte sequence read for a Blob stream or FileReader read.
    StreamChunk {
        stream_id: u64,
        result: Result<SharedBytes, FileSystemError>,
    },
}

/// The result handed to a paused worker's synchronous call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileSystemSyncReply {
    Read(Result<SharedBytes, FileSystemError>),
    Written(Result<u64, FileSystemError>),
    Truncated(Result<(), FileSystemError>),
    Size(Result<u64, FileSystemError>),
    Flushed(Result<(), FileSystemError>),
    Closed(Result<(), FileSystemError>),
}

/// Messages from the content process to the network process for the File
/// System Standard and File API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileSystemRequest {
    /// Carries <https://fs.spec.whatwg.org/#dom-storagemanager-getdirectory> to the file system queue.
    GetDirectory {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle> step 5 to the file system queue.
    GetFileHandle {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        name: String,
        create: bool,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getdirectoryhandle> step 5 to the file system queue.
    GetDirectoryHandle {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        name: String,
        create: bool,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry> step 4 to the file system queue.
    RemoveEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        name: String,
        recursive: bool,
    },
    /// Carries <https://fs.spec.whatwg.org/#locator-resolve> step 2 to the file system queue.
    ResolveEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        root: SignedLocator,
        child: SignedLocator,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemhandle-issameentry> steps 3.1-3.2 to the file system queue.
    IsSameEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        first: SignedLocator,
        second: SignedLocator,
    },
    /// Carries <https://fs.spec.whatwg.org/#ref-for-dfn-get-the-next-iteration-result> step 2 to the file system queue.
    IterateEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        iterator_id: u64,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile> step 4 to the file system queue.
    GetFile {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createwritable> step 5 to the file system queue.
    CreateWritable {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        keep_existing_data: bool,
    },
    /// Carries <https://fs.spec.whatwg.org/#write-a-chunk> steps 3.1-3.2 to the file system queue.
    WriteChunk {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        stream_id: u64,
        chunk: FileSystemWriteChunk,
    },
    /// Carries <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream> step 4 to the file system queue.
    CloseWritable {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        stream_id: u64,
    },
    /// Carries <https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream> step 5 to the file system queue.
    AbortWritable {
        content_process: Uuid,
        env: EventLoopId,
        stream_id: u64,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createsyncaccesshandle> step 6 to the file system queue.
    CreateSyncAccessHandle {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        locator: SignedLocator,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-read-buffer-filesystemreadwriteoptions-options> steps 3-11 to the file system queue.
    SyncAccessRead {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
        size: u64,
        at: Option<u64>,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-write-buffer-filesystemreadwriteoptions-options> steps 2-15 to the file system queue.
    SyncAccessWrite {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
        data: SharedBytes,
        at: Option<u64>,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-truncate> steps 2-7 to the file system queue.
    SyncAccessTruncate {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
        new_size: u64,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-getsize> step 2 to the file system queue.
    SyncAccessGetSize {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-flush> step 2 to the file system queue.
    SyncAccessFlush {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    },
    /// Carries <https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close> step 5 to the file system queue.
    SyncAccessClose {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: EventLoopId,
        access_id: u64,
    },
    /// Carries the four synchronous read methods of
    /// <https://w3c.github.io/FileAPI/#dfn-FileReaderSync> to net.
    ReadBlobSync {
        reply: ipc::IpcSender<Result<SharedBytes, FileSystemError>>,
        content_process: Uuid,
        storage_key: String,
        blob: SerializedBlob,
    },
    /// Starts step 3 of <https://w3c.github.io/FileAPI/#blob-get-stream> in net.
    GetStream {
        reply: FileSystemReplyTarget,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        stream_id: u64,
        blob: SerializedBlob,
    },
    /// Releases the locks and access handles of one content environment.
    ReleaseEnvironment {
        content_process: Uuid,
        env: EventLoopId,
    },
    /// Releases all locks and access handles of an exited content process.
    ReleaseContentProcess { content_process: Uuid },
}
