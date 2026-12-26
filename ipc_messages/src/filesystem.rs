//! Wire types for the File System Standard (<https://fs.spec.whatwg.org/>)
//! and the File API (<https://w3c.github.io/FileAPI/>).
//!
//! Script objects — handles, blobs, files, writable streams and sync access
//! handles — live in the content process.  The parallel state of the standard —
//! entries, locks, swap files and running reads — lives in the network
//! process.  Signed locators and file references cross the boundary so content
//! can hold a handle or a File without keeping the entry itself.

use crate::content::{Command, DocumentId};
use ipc::IpcSender;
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

/// One part of a Blob: bytes held by content, or a range of a file reference
/// whose bytes stay in net.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SerializedBlobPart {
    Bytes(Vec<u8>),
    File {
        reference: FileReference,
        offset: u64,
        length: u64,
    },
}

/// <https://w3c.github.io/FileAPI/#dfn-Blob>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializedBlob {
    pub media_type: String,
    pub parts: Vec<SerializedBlobPart>,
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
    Bytes(Vec<u8>),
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
        media_type: String,
    },
    WritableStream {
        stream_id: u64,
    },
    SyncAccessHandle {
        access_id: u64,
    },
    Resolve(Option<Vec<String>>),
    Bytes(Vec<u8>),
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

    /// One chunk of a Blob's byte stream.  `done` means the last chunk was
    /// delivered and the stream is closed.
    StreamChunk {
        stream_id: u64,
        result: Result<Vec<u8>, FileSystemError>,
        done: bool,
    },
}

/// The result handed to a paused worker's synchronous call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileSystemSyncReply {
    Read(Result<Vec<u8>, FileSystemError>),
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
    GetDirectory {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
    },
    GetFileHandle {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        name: String,
        create: bool,
    },
    GetDirectoryHandle {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        name: String,
        create: bool,
    },
    RemoveEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        name: String,
        recursive: bool,
    },
    ResolveEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        root: SignedLocator,
        child: SignedLocator,
    },
    IsSameEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        first: SignedLocator,
        second: SignedLocator,
    },
    IterateEntry {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        iterator_id: u64,
    },
    GetFile {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
    },
    CreateWritable {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
        keep_existing_data: bool,
    },
    WriteChunk {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        stream_id: u64,
        chunk: FileSystemWriteChunk,
    },
    CloseWritable {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        stream_id: u64,
    },
    AbortWritable {
        content_process: Uuid,
        env: crate::content::EventLoopId,
        stream_id: u64,
    },
    CreateSyncAccessHandle {
        reply: FileSystemReplyTarget,
        call: u64,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        locator: SignedLocator,
    },
    SyncAccessRead {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        access_id: u64,
        size: u64,
        at: Option<u64>,
    },
    SyncAccessWrite {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        access_id: u64,
        data: Vec<u8>,
        at: Option<u64>,
    },
    SyncAccessTruncate {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        access_id: u64,
        new_size: u64,
    },
    SyncAccessGetSize {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        access_id: u64,
    },
    SyncAccessFlush {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        access_id: u64,
    },
    SyncAccessClose {
        reply: ipc::IpcSender<FileSystemSyncReply>,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        access_id: u64,
    },
    ReadBlobSync {
        reply: ipc::IpcSender<Result<Vec<u8>, FileSystemError>>,
        content_process: Uuid,
        storage_key: String,
        blob: SerializedBlob,
    },
    GetStream {
        reply: FileSystemReplyTarget,
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        stream_id: u64,
        blob: SerializedBlob,
    },
    PullStream {
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        stream_id: u64,
    },
    CancelStream {
        content_process: Uuid,
        env: crate::content::EventLoopId,
        storage_key: String,
        stream_id: u64,
    },
    ReleaseEnvironment {
        content_process: Uuid,
        env: crate::content::EventLoopId,
    },
    ReleaseContentProcess {
        content_process: Uuid,
    },
}
