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
use uuid::Uuid;

/// Identity of one piece of parallel state in the network process.
/// The content process allocates subordinate ids from its factory-local counter;
/// combining them with the factory's UUID keeps state from different realms
/// distinct in the network process's maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdbStateId {
    /// The owning factory's UUID.
    pub factory: Uuid,

    /// The factory-local id allocated for this open request, request, connection,
    /// transaction or promise.
    pub local: u64,
}

impl IdbStateId {
    pub fn new(factory: Uuid, local: u64) -> Self {
        Self { factory, local }
    }
}

/// <https://w3c.github.io/IndexedDB/#name>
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
    /// <https://w3c.github.io/IndexedDB/#key-type> number
    Number(f64),

    /// <https://w3c.github.io/IndexedDB/#key-type> date
    Date(f64),

    /// <https://w3c.github.io/IndexedDB/#key-type> string
    String(Vec<u16>),

    /// <https://w3c.github.io/IndexedDB/#key-type> binary
    Binary(Vec<u8>),

    /// <https://w3c.github.io/IndexedDB/#key-type> array
    Array(Vec<IdbKey>),
}

/// <https://w3c.github.io/IndexedDB/#key-path-construct>
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbKeyPath {
    /// <https://w3c.github.io/IndexedDB/#null-key-path>
    Null,

    /// <https://w3c.github.io/IndexedDB/#key-path-construct>
    String(String),

    /// <https://w3c.github.io/IndexedDB/#key-path-construct>
    Array(Vec<String>),
}

/// <https://w3c.github.io/IndexedDB/#key-range>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbKeyRange {
    /// <https://w3c.github.io/IndexedDB/#key-range-lower-bound>
    pub lower: Option<IdbKey>,

    /// <https://w3c.github.io/IndexedDB/#key-range-upper-bound>
    pub upper: Option<IdbKey>,

    /// <https://w3c.github.io/IndexedDB/#key-range-lower-open-flag>
    pub lower_open: bool,

    /// <https://w3c.github.io/IndexedDB/#key-range-upper-open-flag>
    pub upper_open: bool,
}

/// <https://w3c.github.io/IndexedDB/#enumdef-idbcursordirection>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbCursorDirection {
    /// <https://w3c.github.io/IndexedDB/#dom-idbcursordirection-next>
    Next,

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursordirection-nextunique>
    NextUnique,

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursordirection-prev>
    Prev,

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursordirection-prevunique>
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

/// <https://w3c.github.io/IndexedDB/#enumdef-idbtransactionmode>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbTransactionMode {
    /// <https://w3c.github.io/IndexedDB/#dom-idbtransactionmode-readonly>
    Readonly,

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransactionmode-readwrite>
    Readwrite,

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransactionmode-versionchange>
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

/// <https://w3c.github.io/IndexedDB/#enumdef-idbtransactiondurability>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbTransactionDurability {
    /// <https://w3c.github.io/IndexedDB/#dom-idbtransactiondurability-default>
    Default,

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransactiondurability-strict>
    Strict,

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransactiondurability-relaxed>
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
    /// <https://w3c.github.io/IndexedDB/#index-name>
    pub name: IdbName,

    /// <https://w3c.github.io/IndexedDB/#index-key-path>
    pub key_path: IdbKeyPath,

    /// <https://w3c.github.io/IndexedDB/#index-unique-flag>
    pub unique: bool,

    /// <https://w3c.github.io/IndexedDB/#index-multientry-flag>
    pub multi_entry: bool,
}

/// <https://w3c.github.io/IndexedDB/#object-store-construct>
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbObjectStoreSchema {
    /// <https://w3c.github.io/IndexedDB/#object-store-name>
    pub name: IdbName,

    /// <https://w3c.github.io/IndexedDB/#object-store-key-path>
    pub key_path: IdbKeyPath,

    /// Whether the object store has a key generator (<https://w3c.github.io/IndexedDB/#key-generator>).
    pub auto_increment: bool,

    /// The object store's indexes (<https://w3c.github.io/IndexedDB/#index-construct>).
    pub indexes: Vec<IdbIndexSchema>,
}

/// Model-local snapshot of a database as script observes it after an open or upgrade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbDatabaseDescription {
    /// <https://w3c.github.io/IndexedDB/#database-version>
    pub version: u64,

    /// <https://w3c.github.io/IndexedDB/#object-store-construct>
    pub stores: Vec<IdbObjectStoreSchema>,
}

/// The value an operation assigns to a request's result (<https://w3c.github.io/IndexedDB/#request-result>).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IdbRequestResult {
    Undefined,

    /// <https://w3c.github.io/IndexedDB/#retrieve-a-value-from-an-object-store>
    Value(Option<SerializedRecord>),

    /// <https://w3c.github.io/IndexedDB/#retrieve-a-key-from-an-object-store>
    Key(Option<IdbKey>),

    /// <https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store>
    KeyList(Vec<IdbKey>),

    /// <https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store>
    ValueList(Vec<IdbValue>),

    /// <https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store>
    RecordList(Vec<IdbRecordValue>),

    /// <https://w3c.github.io/IndexedDB/#count-the-records-in-a-range>
    Count(u64),

    /// <https://w3c.github.io/IndexedDB/#iterate-a-cursor>
    Cursor(Option<IdbCursorData>),
}

/// One record of a retrieval result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbValue {
    /// <https://w3c.github.io/IndexedDB/#key-construct>
    pub key: IdbKey,

    /// The record's serialized value.
    pub value: Option<SerializedRecord>,
}

/// One record snapshot of a multiple-item retrieval result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbRecordValue {
    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-key>
    pub key: IdbKey,

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-primarykey>
    pub primary_key: IdbKey,

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-value>
    pub value: SerializedRecord,
}

/// Model-local snapshot of the cursor state produced by a cursor operation (<https://w3c.github.io/IndexedDB/#iterate-a-cursor>).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbCursorData {
    /// <https://w3c.github.io/IndexedDB/#cursor-key>
    pub key: IdbKey,

    /// <https://w3c.github.io/IndexedDB/#cursor-effective-key>
    pub primary_key: IdbKey,

    /// <https://w3c.github.io/IndexedDB/#cursor-value>
    pub value: Option<SerializedRecord>,

    /// <https://w3c.github.io/IndexedDB/#cursor-direction>
    pub direction: IdbCursorDirection,
}

/// Model-local representation of a DOMException thrown by a database operation (<https://webidl.spec.whatwg.org/#dfn-DOMException>).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdbError {
    /// <https://webidl.spec.whatwg.org/#dom-domexception-name>
    pub name: String,

    /// <https://webidl.spec.whatwg.org/#dom-domexception-message>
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

/// What kind of item a multiple-item retrieval returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdbGetAllKind {
    Value,

    Key,

    Record,
}

/// The database operation performed by step 5.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>.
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
        direction: IdbCursorDirection,
        kind: IdbGetAllKind,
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
    DeleteCursorRecord {
        cursor_request: u64,
    },
    UpdateCursorRecord {
        cursor_request: u64,
        value: SerializedRecord,
    },
    /// A put whose referenced file bytes could not be copied on the file
    /// system queue.
    Fail {
        error: IdbError,
    },
}

/// Messages from the content process to the network process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IndexedDbRequest {
    Open {
        reply: IdbReplyTarget,
        open_request: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        name: IdbName,
        version: Option<u64>,
    },
    DeleteDatabase {
        reply: IdbReplyTarget,
        open_request: u64,
        content_process: Uuid,
        env: EventLoopId,
        storage_key: String,
        name: IdbName,
    },
    Databases {
        reply: IdbReplyTarget,
        promise: u64,
        content_process: Uuid,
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
    RenameObjectStore {
        reply: IdbReplyTarget,
        transaction: u64,
        old_name: IdbName,
        new_name: IdbName,
    },
    RenameIndex {
        reply: IdbReplyTarget,
        transaction: u64,
        store: IdbName,
        old_name: IdbName,
        new_name: IdbName,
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
        reply: IdbReplyTarget,
        transaction: u64,
    },
    AbortTransaction {
        reply: IdbReplyTarget,
        transaction: u64,
        error: Option<IdbError>,
    },
    TransactionInactive {
        reply: IdbReplyTarget,
        transaction: u64,
        request: Option<u64>,
    },
    ForceCloseDatabaseConnection {
        factory: Uuid,
        connection: u64,
    },
    ForceCloseEventLoop {
        env: EventLoopId,
    },
    VersionChangeDispatched {
        reply: IdbReplyTarget,
        open_request: u64,

        /// The factory that owns the open request; the reply target's factory
        /// is the connection's factory, which can differ when two realms share a database.
        open_request_factory: Uuid,
        connection: u64,
    },
}

/// Where the net process sends the tasks a request produces.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdbReplyTarget {
    /// The UUID of the factory whose captured variables this operation belongs to.
    pub factory: Uuid,

    /// Channel to the content process's command queue.
    pub content_command_sender: IpcSender<Command>,

    /// The document whose event loop runs the queued tasks.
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

        open_request_factory: Uuid,
        connection: u64,
        old_version: u64,
        new_version: Option<u64>,
    },
    Blocked {
        open_request: u64,
        old_version: u64,
        new_version: Option<u64>,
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
    TransactionAbortFinalize {
        transaction: u64,
        description: Option<IdbDatabaseDescription>,
        error: Option<IdbError>,
    },
    TransactionAborted {
        transaction: u64,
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
