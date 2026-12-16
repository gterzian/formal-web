//! Wire types for the Indexed Database API
//! (<https://w3c.github.io/IndexedDB/>).
//!
//! Script objects (`IDBDatabase`, `IDBTransaction`, `IDBRequest`, …) live in
//! the content process.  The parallel state of the standard — open requests,
//! connection queues, databases, connections, transactions and requests — and
//! every database operation live in the network process.  The two sides
//! exchange the messages defined here; tasks queued by the parallel steps are
//! delivered to the content process as [`IdbTask`] values.

use crate::content::{Command, DocumentId, EventLoopId};
use crate::safe_passing_of_structured_data::SerializedRecord;
use ipc::IpcSender;
use serde::{Deserialize, Serialize};

/// A database, object store or index name: a sequence of 16-bit code units.
///
/// <https://w3c.github.io/IndexedDB/#dfn-name>
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct IdbName(pub Vec<u16>);

impl IdbName {
    pub fn from_rust_str(value: &str) -> Self {
        Self(value.encode_utf16().collect())
    }

    pub fn to_rust_string(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }
}

/// <https://w3c.github.io/IndexedDB/#key-construct>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IdbKey {
    Number(f64),
    Date(f64),
    String(Vec<u16>),
    Binary(Vec<u8>),
    Array(Vec<IdbKey>),
}

/// <https://w3c.github.io/IndexedDB/#key-path-construct>
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbKeyPath {
    Null,
    String(String),
    Array(Vec<String>),
}

/// <https://w3c.github.io/IndexedDB/#key-range>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbKeyRange {
    pub lower: Option<IdbKey>,
    pub upper: Option<IdbKey>,
    pub lower_open: bool,
    pub upper_open: bool,
}

/// <https://w3c.github.io/IndexedDB/#cursor-direction>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbCursorDirection {
    Next,
    NextUnique,
    Prev,
    PrevUnique,
}

impl IdbCursorDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::NextUnique => "nextunique",
            Self::Prev => "prev",
            Self::PrevUnique => "prevunique",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "next" => Some(Self::Next),
            "nextunique" => Some(Self::NextUnique),
            "prev" => Some(Self::Prev),
            "prevunique" => Some(Self::PrevUnique),
            _ => None,
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#transaction-mode>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbTransactionMode {
    Readonly,
    Readwrite,
    Versionchange,
}

impl IdbTransactionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Readonly => "readonly",
            Self::Readwrite => "readwrite",
            Self::Versionchange => "versionchange",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "readonly" => Some(Self::Readonly),
            "readwrite" => Some(Self::Readwrite),
            "versionchange" => Some(Self::Versionchange),
            _ => None,
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#transaction-durability>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbTransactionDurability {
    Default,
    Strict,
    Relaxed,
}

impl IdbTransactionDurability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Strict => "strict",
            Self::Relaxed => "relaxed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "strict" => Some(Self::Strict),
            "relaxed" => Some(Self::Relaxed),
            "default" => Some(Self::Default),
            _ => None,
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#index-construct>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbIndexSchema {
    pub name: IdbName,
    pub key_path: IdbKeyPath,
    pub unique: bool,
    pub multi_entry: bool,
}

/// <https://w3c.github.io/IndexedDB/#object-store-construct>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbObjectStoreSchema {
    pub name: IdbName,
    pub key_path: IdbKeyPath,
    pub auto_increment: bool,
    pub indexes: Vec<IdbIndexSchema>,
}

/// The database as script observes it after an open or upgrade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbDatabaseDescription {
    pub version: u64,
    pub stores: Vec<IdbObjectStoreSchema>,
}

/// <https://w3c.github.io/IndexedDB/#request-construct>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IdbRequestResult {
    Undefined,
    Value(Option<SerializedRecord>),
    Key(Option<IdbKey>),
    KeyList(Vec<IdbKey>),
    ValueList(Vec<IdbValue>),
    Count(u64),
    Cursor(Option<IdbCursorData>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbValue {
    pub key: IdbKey,
    pub value: Option<SerializedRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbCursorData {
    pub key: IdbKey,
    pub primary_key: IdbKey,
    pub value: Option<SerializedRecord>,
    pub direction: IdbCursorDirection,
}

/// <https://w3c.github.io/IndexedDB/#request-construct>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbError {
    pub name: String,
    pub message: String,
}

impl IdbError {
    pub fn new(name: &str, message: &str) -> Self {
        Self {
            name: name.to_owned(),
            message: message.to_owned(),
        }
    }
}

/// Which object store or index a request or cursor operates on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IdbSource {
    ObjectStore { store: IdbName },
    Index { store: IdbName, index: IdbName },
}

/// <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IdbOperation {
    Add {
        store: IdbName,
        value: SerializedRecord,
        key: Option<IdbKey>,
    },
    Put {
        store: IdbName,
        value: SerializedRecord,
        key: Option<IdbKey>,
    },
    Get {
        source: IdbSource,
        key: IdbKeyRange,
        key_only: bool,
    },
    GetAll {
        source: IdbSource,
        range: Option<IdbKeyRange>,
        count: Option<u64>,
        key_only: bool,
    },
    Delete {
        store: IdbName,
        key: IdbKeyRange,
    },
    Clear {
        store: IdbName,
    },
    Count {
        source: IdbSource,
        range: Option<IdbKeyRange>,
    },
    OpenCursor {
        source: IdbSource,
        range: Option<IdbKeyRange>,
        direction: IdbCursorDirection,
        key_only: bool,
    },
    Continue {
        count: Option<u64>,
        key: Option<IdbKey>,
        primary_key: Option<IdbKey>,
    },
    DeleteCursorRecord,
    UpdateCursorRecord {
        value: SerializedRecord,
    },
}

/// Messages from the content process to the network process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    Open {
        reply: IdbReplyTarget,
        open_request: u64,
        env: EventLoopId,
        storage_key: String,
        name: IdbName,
        version: Option<u64>,
    },
    DeleteDatabase {
        reply: IdbReplyTarget,
        open_request: u64,
        env: EventLoopId,
        storage_key: String,
        name: IdbName,
    },
    Databases {
        reply: IdbReplyTarget,
        promise: u64,
        env: EventLoopId,
        storage_key: String,
    },
    CloseDatabase {
        reply: IdbReplyTarget,
        connection: u64,
    },
    CreateTransaction {
        reply: IdbReplyTarget,
        transaction: u64,
        connection: u64,
        mode: IdbTransactionMode,
        scope: Vec<IdbName>,
        durability: IdbTransactionDurability,
    },
    CreateObjectStore {
        reply: IdbReplyTarget,
        transaction: u64,
        name: IdbName,
        key_path: IdbKeyPath,
        auto_increment: bool,
    },
    DeleteObjectStore {
        reply: IdbReplyTarget,
        transaction: u64,
        name: IdbName,
    },
    CreateIndex {
        reply: IdbReplyTarget,
        transaction: u64,
        store: IdbName,
        name: IdbName,
        key_path: IdbKeyPath,
        unique: bool,
        multi_entry: bool,
    },
    DeleteIndex {
        reply: IdbReplyTarget,
        transaction: u64,
        store: IdbName,
        index: IdbName,
    },
    ExecuteRequest {
        reply: IdbReplyTarget,
        request: u64,
        transaction: u64,
        source: IdbSource,
        operation: IdbOperation,
    },
    CommitTransaction {
        reply: IdbReplyTarget,
        transaction: u64,
    },
    TransactionCommitted {
        transaction: u64,
    },
    AbortTransaction {
        reply: IdbReplyTarget,
        transaction: u64,
    },
    VersionChangeDispatched {
        reply: IdbReplyTarget,
        open_request: u64,
        connection: u64,
    },
}

/// Where the net process sends the tasks a request produces.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdbReplyTarget {
    pub content_command_sender: IpcSender<Command>,
    pub document_id: DocumentId,
}

/// A task queued by the parallel steps of the standard on an environment's
/// event loop.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IdbTask {
    OpenError {
        open_request: u64,
        error: IdbError,
    },
    OpenSuccess {
        open_request: u64,
        connection: u64,
        description: IdbDatabaseDescription,
    },
    UpgradeNeeded {
        open_request: u64,
        connection: u64,
        transaction: u64,
        old_version: u64,
        description: IdbDatabaseDescription,
    },
    VersionChange {
        open_request: u64,
        connection: u64,
        old_version: u64,
        new_version: u64,
    },
    Blocked {
        open_request: u64,
        old_version: u64,
        new_version: u64,
    },
    DeleteSuccess {
        open_request: u64,
        old_version: u64,
    },
    RequestSuccess {
        request: u64,
        result: IdbRequestResult,
    },
    RequestError {
        request: u64,
        error: IdbError,
    },
    AbortRequest {
        request: u64,
    },
    TransactionAborted {
        transaction: u64,
        description: Option<IdbDatabaseDescription>,
        error: Option<IdbError>,
    },
    TransactionComplete {
        transaction: u64,
    },
    Close {
        connection: u64,
    },
    SettleDatabases {
        promise: u64,
        result: Result<Vec<(IdbName, u64)>, IdbError>,
    },
}
