//! The parallel state of the Indexed Database standard in the network
//! process.
//!
//! <https://w3c.github.io/IndexedDB/#constructs>

use std::collections::{HashMap, HashSet, VecDeque};
use std::mem::replace;
use std::path::PathBuf;
use std::thread::JoinHandle;

use crate::filesystem::{CopyCompletion, FileSystemCopyHandle};
use crossbeam_channel::{Receiver, Sender, select, unbounded};
use ipc_messages::content::{Command, EventLoopId};
use ipc_messages::filesystem::FileSystemError;
use ipc_messages::indexeddb::{
    IdbDatabaseDescription, IdbError, IdbName, IdbOperation, IdbReplyTarget, IdbSource, IdbStateId,
    IdbTask, IdbTransactionDurability, IdbTransactionMode, IndexedDbRequest,
};
use ipc_messages::safe_passing_of_structured_data::{PrimitiveValue, SerializedRecord};
use rusqlite::Connection;
use uuid::Uuid;
use verification::TLATracer;

use super::operations::{CursorState, OperationOutcome, SchemaChange};
use super::pool::{DatabaseJob, DbThreadPool, JobCompletion};
use super::sqlite;

const MAX_VERSION: u64 = 9_007_199_254_740_991;

fn trace_state_id(id: IdbStateId) -> String {
    format!("{}:{}", id.factory, id.local)
}

/// Whether an open request opens a database or deletes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenKind {
    Open,

    Delete,
}

/// Model-local progress of an open request through <https://w3c.github.io/IndexedDB/#open-a-database-connection> or <https://w3c.github.io/IndexedDB/#delete-a-database>.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenStep {
    Queued,

    Describing,

    AwaitingEvents,

    AwaitingClose,

    BeginningUpgrade,

    Upgrading,

    Deleting,

    Done,
}

/// The parallel side of an open request (<https://w3c.github.io/IndexedDB/#request-open-request>).
#[derive(Clone)]
struct OpenRequest {
    /// The content process token that made the request.
    content_process: Uuid,

    /// Whether this request opens or deletes a database.
    kind: OpenKind,

    /// <https://storage.spec.whatwg.org/#storage-key>
    storage_key: String,

    /// <https://w3c.github.io/IndexedDB/#database-name>
    name: IdbName,

    /// <https://w3c.github.io/IndexedDB/#database-version>
    version: Option<u64>,

    /// The event loop of the document that created this request.
    env: EventLoopId,

    /// Where the tasks this request queues are delivered; `None` after the
    /// owning document is destroyed.
    reply: Option<IdbReplyTarget>,

    /// Model-local progress through the open or delete algorithm.
    step: OpenStep,

    /// The connections the request waits on for versionchange events (<https://w3c.github.io/IndexedDB/#open-a-database-connection> step 10.3).
    awaiting_events_from: HashSet<IdbStateId>,

    /// <https://w3c.github.io/IndexedDB/#database-upgrade-transaction>
    upgrade_transaction: Option<IdbStateId>,

    /// <https://w3c.github.io/IndexedDB/#request-processed-flag>
    processed: bool,

    /// The version the open request resolves to (<https://w3c.github.io/IndexedDB/#open-a-database-connection> step 5).
    target_version: u64,

    /// The database's version before the request (<https://w3c.github.io/IndexedDB/#open-a-database-connection> step 7).
    old_version: u64,
}

/// A database connection (<https://w3c.github.io/IndexedDB/#database-connection>).
#[derive(Clone)]
struct ConnectionState {
    /// The content process token that opened this connection.
    content_process: Uuid,

    /// The event loop of the document that opened this connection.
    env: EventLoopId,

    /// <https://storage.spec.whatwg.org/#storage-key>
    storage_key: String,

    /// <https://w3c.github.io/IndexedDB/#database-name>
    name: IdbName,

    /// <https://w3c.github.io/IndexedDB/#connection-close-pending-flag>
    close_pending: bool,

    /// The forced flag of <https://w3c.github.io/IndexedDB/#close-a-database-connection>.
    forced: bool,

    /// Where the tasks this connection queues are delivered.
    reply: IdbReplyTarget,
}

/// One queued step of a transaction.
#[derive(Clone)]
enum TransactionWork {
    Request(IdbStateId),

    SchemaChange(SchemaChange),
}

/// A transaction (<https://w3c.github.io/IndexedDB/#transaction-construct>).
struct TransactionState {
    /// The transaction's identifier in the parallel state.
    id: IdbStateId,

    /// The content process token owning the connection.
    content_process: Uuid,

    /// Creation order used for transaction scheduling (<https://w3c.github.io/IndexedDB/#transaction-scheduling>).
    order: u64,

    /// <https://w3c.github.io/IndexedDB/#transaction-connection>
    connection: IdbStateId,

    /// <https://w3c.github.io/IndexedDB/#transaction-mode>
    mode: IdbTransactionMode,

    /// <https://w3c.github.io/IndexedDB/#transaction-scope>
    scope: Vec<IdbName>,

    /// <https://w3c.github.io/IndexedDB/#transaction-durability-hint>
    durability: IdbTransactionDurability,

    /// Whether the start job has been dispatched.
    starting: bool,

    /// Whether the transaction has been started (<https://w3c.github.io/IndexedDB/#transaction-start>).
    started: bool,

    /// Whether commit was requested (<https://w3c.github.io/IndexedDB/#commit-a-transaction>).
    commit_requested: bool,

    /// Whether script has reported the transaction inactive.
    script_inactive: bool,

    /// <https://w3c.github.io/IndexedDB/#transaction-state> finished
    finished: bool,

    /// Whether abort was initiated (<https://w3c.github.io/IndexedDB/#abort-a-transaction>).
    aborted: bool,

    /// Whether content already ran steps 3-5 of <https://w3c.github.io/IndexedDB/#abort-a-transaction> before sending the abort message.
    finalized_on_content: bool,

    /// The error passed to abort, if any, once the abort job is pending.
    abort_requested: Option<Option<IdbError>>,

    /// Whether a database job currently owns the connection.
    job_in_flight: bool,

    /// Whether the commit wrote the changes (<https://w3c.github.io/IndexedDB/#commit-a-transaction> step 2.3).
    changes_written: bool,

    /// The database description after a committed upgrade transaction.
    committed_description: Option<IdbDatabaseDescription>,

    /// <https://w3c.github.io/IndexedDB/#transaction-request-list>
    pending_requests: VecDeque<IdbStateId>,

    /// Requests whose success or error event has not finished, with one entry per queued execution.
    request_list: Vec<IdbStateId>,

    /// Every request id ever created for this transaction, kept until the transaction finishes so all request state is released.
    owned_requests: Vec<IdbStateId>,

    /// The queued requests and schema changes of this transaction.
    work_queue: VecDeque<TransactionWork>,

    /// Where the tasks this transaction queues are delivered.
    reply: IdbReplyTarget,

    /// The storage key and database name this transaction belongs to.
    database_key: (String, IdbName),

    /// The SQLite connection while this transaction's job is executing.
    sqlite: Option<Connection>,
}

/// The parallel side of a request (<https://w3c.github.io/IndexedDB/#request-construct>).
struct RequestState {
    /// <https://w3c.github.io/IndexedDB/#request-source>
    source: IdbSource,

    /// Where the tasks this request queues are delivered.
    reply: IdbReplyTarget,

    /// The cursor state a cursor request iterates (<https://w3c.github.io/IndexedDB/#cursor-construct>).
    cursor: Option<CursorState>,
}

/// Commands the net main loop sends to the IndexedDB manager thread.
pub(crate) enum ManagerCommand {
    /// One content-to-net Indexed Database message, with the net main loop's
    /// file system ordering sequence.
    Request {
        request: IndexedDbRequest,
        sequence: u64,
    },

    /// Replace the TLA tracer as configured by the user agent.
    SetTracer(TLATracer),

    /// Register a content process token before it authorizes storage keys.
    RegisterContentProcess(Uuid),

    /// Authorize one storage key for a content process token.
    AuthorizeStorageKey {
        content_process: Uuid,
        storage_key: String,
    },

    /// Stop the manager thread.
    Shutdown,
}

/// The net process's handle to the IndexedDB manager thread.
pub(crate) struct IndexedDbHandle {
    /// Channel to the manager thread, or `None` if it failed to spawn.
    sender: Option<Sender<ManagerCommand>>,

    /// The manager thread, joined on shutdown.
    join: Option<JoinHandle<()>>,
}

impl IndexedDbHandle {
    pub(crate) fn spawn(
        root: PathBuf,
        tracer: TLATracer,
        file_system: Option<FileSystemCopyHandle>,
        copy_completions: Receiver<CopyCompletion>,
    ) -> Self {
        let (sender, receiver) = unbounded::<ManagerCommand>();
        let join = std::thread::Builder::new()
            .name(String::from("idb-manager"))
            .spawn(move || run_manager(root, tracer, receiver, file_system, copy_completions));
        match join {
            Ok(join) => Self {
                sender: Some(sender),
                join: Some(join),
            },
            Err(error) => {
                log::error!("failed to spawn IndexedDB manager thread: {error}");
                Self {
                    sender: None,
                    join: None,
                }
            }
        }
    }

    pub(crate) fn handle_request(&self, request: IndexedDbRequest, sequence: u64) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::Request { request, sequence }) {
            log::error!("failed to send IndexedDB request to manager thread: {error}");
        }
    }

    pub(crate) fn set_tracer(&self, tracer: TLATracer) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::SetTracer(tracer)) {
            log::error!("failed to send IndexedDB tracer update to manager thread: {error}");
        }
    }

    pub(crate) fn register_content_process(&self, content_process: Uuid) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::RegisterContentProcess(content_process)) {
            log::error!("failed to register IndexedDB content process: {error}");
        }
    }

    pub(crate) fn authorize_storage_key(&self, content_process: Uuid, storage_key: String) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(ManagerCommand::AuthorizeStorageKey {
            content_process,
            storage_key,
        }) {
            log::error!("failed to authorize IndexedDB storage key: {error}");
        }
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(sender) = self.sender.take()
            && let Err(error) = sender.send(ManagerCommand::Shutdown)
        {
            log::error!("failed to send IndexedDB manager shutdown: {error}");
        }
        if let Some(join) = self.join.take()
            && let Err(error) = join.join()
        {
            log::error!("IndexedDB manager thread panicked: {error:?}");
        }
    }
}

impl Drop for IndexedDbHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_manager(
    root: PathBuf,
    tracer: TLATracer,
    receiver: Receiver<ManagerCommand>,
    file_system: Option<FileSystemCopyHandle>,
    copy_completions: Receiver<CopyCompletion>,
) {
    let (completion_sender, completion_receiver) = unbounded::<JobCompletion>();
    let mut manager = IndexedDbManager::new(root, tracer, completion_sender, file_system);
    loop {
        select! {
            recv(copy_completions) -> completion => {
                match completion {
                    Ok((copy_id, result)) => manager.handle_copy_completion(copy_id, result),
                    Err(_) => break,
                }
            }
            recv(receiver) -> command => {
                match command {
                    Ok(ManagerCommand::Request { request, sequence }) => {
                        manager.handle_request(request, sequence)
                    }
                    Ok(ManagerCommand::SetTracer(tracer)) => manager.set_tracer(tracer),
                    Ok(ManagerCommand::RegisterContentProcess(content_process)) => {
                        manager.register_content_process(content_process)
                    }
                    Ok(ManagerCommand::AuthorizeStorageKey {
                        content_process,
                        storage_key,
                    }) => manager.authorize_storage_key(content_process, storage_key),
                    Ok(ManagerCommand::Shutdown) => break,
                    Err(_) => break,
                }
            }
            recv(completion_receiver) -> completion => {
                match completion {
                    Ok(completion) => manager.handle_completion(completion),
                    Err(_) => break,
                }
            }
        }
    }
    drop(manager);
}

/// The parallel state of <https://w3c.github.io/IndexedDB/#constructs> and its database jobs.
pub(crate) struct IndexedDbManager {
    /// Storage root holding the SQLite database files.
    root: PathBuf,

    /// Open requests by id (<https://w3c.github.io/IndexedDB/#request-open-request>).
    open_requests: HashMap<IdbStateId, OpenRequest>,

    /// Connection queues keyed by storage key and database name (<https://w3c.github.io/IndexedDB/#connection-queue>).
    connection_queues: HashMap<(String, IdbName), VecDeque<IdbStateId>>,

    /// Database connections by id (<https://w3c.github.io/IndexedDB/#database-connection>).
    connections: HashMap<IdbStateId, ConnectionState>,

    /// Transactions by id (<https://w3c.github.io/IndexedDB/#transaction-construct>).
    transactions: HashMap<IdbStateId, TransactionState>,

    /// Requests by id (<https://w3c.github.io/IndexedDB/#request-construct>).
    requests: HashMap<IdbStateId, RequestState>,

    /// Operations awaiting execution in step 5.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>.
    pending_operations: HashMap<IdbStateId, IdbOperation>,

    /// Storage keys the user agent authorized for each content process token.
    authorized_storage_keys: HashMap<Uuid, HashSet<String>>,

    /// Next transaction creation order for <https://w3c.github.io/IndexedDB/#transaction-scheduling>.
    next_transaction_order: u64,

    /// TLA+ tracer for the IndexedDB model.
    tracer: TLATracer,

    /// Worker threads executing blocking SQLite work.
    pool: DbThreadPool,

    /// The file system queue, for copying file references on put.
    file_system: Option<FileSystemCopyHandle>,

    /// Copy requests in flight, by copy id, and the request each belongs to.
    pending_copies: HashMap<u64, IdbStateId>,

    /// Requests whose operation waits for a file-reference copy.
    pending_copy_requests: HashSet<IdbStateId>,

    /// Next copy id sent to the file system queue.
    next_copy_id: u64,
}

impl IndexedDbManager {
    fn new(
        root: PathBuf,
        tracer: TLATracer,
        completion_sender: Sender<JobCompletion>,
        file_system: Option<FileSystemCopyHandle>,
    ) -> Self {
        let pool = DbThreadPool::new(completion_sender);
        Self {
            root,
            open_requests: HashMap::new(),
            connection_queues: HashMap::new(),
            connections: HashMap::new(),
            transactions: HashMap::new(),
            requests: HashMap::new(),
            pending_operations: HashMap::new(),
            authorized_storage_keys: HashMap::new(),
            next_transaction_order: 0,
            tracer,
            pool,
            file_system,
            pending_copies: HashMap::new(),
            pending_copy_requests: HashSet::new(),
            next_copy_id: 0,
        }
    }

    fn set_tracer(&mut self, tracer: TLATracer) {
        self.tracer = tracer;
    }

    fn handle_copy_completion(
        &mut self,
        copy_id: u64,
        result: Result<SerializedRecord, FileSystemError>,
    ) {
        let Some(request_id) = self.pending_copies.remove(&copy_id) else {
            return;
        };
        self.pending_copy_requests.remove(&request_id);
        if let Some(operation) = self.pending_operations.get_mut(&request_id) {
            match result {
                Ok(copied) => match operation {
                    IdbOperation::Add { value, .. }
                    | IdbOperation::Put { value, .. }
                    | IdbOperation::UpdateCursorRecord { value, .. } => *value = copied,
                    _ => {}
                },
                Err(error) => {
                    *operation = IdbOperation::Fail {
                        error: IdbError::new(&error.name, &error.message),
                    };
                }
            }
        }
        self.drive();
        self.assert_parallel_state_invariants();
    }

    fn register_content_process(&mut self, content_process: Uuid) {
        self.authorized_storage_keys
            .entry(content_process)
            .or_default();
    }

    fn authorize_storage_key(&mut self, content_process: Uuid, storage_key: String) {
        self.authorized_storage_keys
            .entry(content_process)
            .or_default()
            .insert(storage_key);
    }

    fn storage_key_is_authorized(&self, content_process: Uuid, storage_key: &str) -> bool {
        self.authorized_storage_keys
            .get(&content_process)
            .is_some_and(|keys| keys.contains(storage_key))
    }

    /// Returns the SQLite file path for the database named name in storageKey.
    fn database_path(&self, storage_key: &str, name: &IdbName) -> PathBuf {
        sqlite::database_path(&self.root, storage_key, name)
    }

    fn send_task(&self, reply: &IdbReplyTarget, task: IdbTask) {
        if let Err(error) = reply.content_command_sender.send(Command::IndexedDbTask {
            document_id: reply.document_id,
            task,
        }) {
            log::error!("failed to send IndexedDB task to content: {error}");
        }
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>
    #[allow(clippy::too_many_arguments)]
    fn open(
        &mut self,
        env: EventLoopId,
        reply: IdbReplyTarget,
        open_request: u64,
        content_process: Uuid,
        storage_key: String,
        name: IdbName,
        version: Option<u64>,
    ) {
        // Step 5: Run these steps in parallel:
        // Step 5.1: Let result be the result of opening a database connection, with storageKey, name, version if given and undefined otherwise, and request.
        self.open_a_database_connection(
            env,
            reply,
            open_request,
            content_process,
            storage_key,
            name,
            version,
        );
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>
    fn delete_database(
        &mut self,
        env: EventLoopId,
        reply: IdbReplyTarget,
        open_request: u64,
        content_process: Uuid,
        storage_key: String,
        name: IdbName,
    ) {
        // Step 4: Run these steps in parallel:
        // Step 4.1: Let result be the result of deleting a database, with storageKey, name, and request.
        self.delete_a_database(env, reply, open_request, content_process, storage_key, name);
    }

    /// Routes one content-to-net Indexed Database message into the parallel state.
    pub(crate) fn handle_request(&mut self, request: IndexedDbRequest, sequence: u64) {
        match request {
            IndexedDbRequest::ForceCloseDatabaseConnection {
                factory,
                connection,
            } => {
                self.force_close_a_database_connection(IdbStateId::new(factory, connection));
            }
            IndexedDbRequest::ForceCloseEventLoop { env } => {
                self.force_close_event_loop_connections(env);
            }
            IndexedDbRequest::Open {
                env,
                reply,
                open_request,
                content_process,
                storage_key,
                name,
                version,
            } => {
                if !self.storage_key_is_authorized(content_process, &storage_key) {
                    log::error!(
                        "dropping IndexedDB open request for unauthorized storage key on content process {content_process}"
                    );
                    return;
                }
                self.open(
                    env,
                    reply,
                    open_request,
                    content_process,
                    storage_key,
                    name,
                    version,
                )
            }
            IndexedDbRequest::DeleteDatabase {
                env,
                reply,
                open_request,
                content_process,
                storage_key,
                name,
            } => {
                if !self.storage_key_is_authorized(content_process, &storage_key) {
                    log::error!(
                        "dropping IndexedDB deleteDatabase request for unauthorized storage key on content process {content_process}"
                    );
                    return;
                }
                self.delete_database(env, reply, open_request, content_process, storage_key, name)
            }
            IndexedDbRequest::Databases {
                reply,
                promise,
                content_process,
                storage_key,
                ..
            } => {
                if !self.storage_key_is_authorized(content_process, &storage_key) {
                    log::error!(
                        "dropping IndexedDB databases request for unauthorized storage key on content process {content_process}"
                    );
                    return;
                }
                self.snapshot_the_set_of_databases(reply, promise, storage_key)
            }
            IndexedDbRequest::CloseDatabase { reply, connection } => {
                self.set_close_pending_flag(reply, connection);
            }
            IndexedDbRequest::CreateTransaction {
                reply,
                transaction,
                connection,
                mode,
                scope,
                durability,
            } => self.create_transaction(reply, transaction, connection, mode, scope, durability),
            IndexedDbRequest::CreateObjectStore {
                reply,
                transaction,
                name,
                key_path,
                auto_increment,
            } => {
                let transaction_id = IdbStateId::new(reply.factory, transaction);
                let label = format!("create_object_store {}", trace_state_id(transaction_id));
                self.update_parallel_store_and_index_sets(
                    transaction_id,
                    SchemaChange::CreateObjectStore {
                        name,
                        key_path,
                        auto_increment,
                    },
                    label,
                );
            }
            IndexedDbRequest::DeleteObjectStore {
                reply,
                transaction,
                name,
            } => {
                let transaction_id = IdbStateId::new(reply.factory, transaction);
                let label = format!("delete_object_store {}", trace_state_id(transaction_id));
                self.update_parallel_store_and_index_sets(
                    transaction_id,
                    SchemaChange::DeleteObjectStore { name },
                    label,
                );
            }
            IndexedDbRequest::CreateIndex {
                reply,
                transaction,
                store,
                name,
                key_path,
                unique,
                multi_entry,
            } => {
                let transaction_id = IdbStateId::new(reply.factory, transaction);
                let label = format!("create_index {}", trace_state_id(transaction_id));
                self.update_parallel_store_and_index_sets(
                    transaction_id,
                    SchemaChange::CreateIndex {
                        store,
                        name,
                        key_path,
                        unique,
                        multi_entry,
                    },
                    label,
                );
            }
            IndexedDbRequest::DeleteIndex {
                reply,
                transaction,
                store,
                index,
            } => {
                let transaction_id = IdbStateId::new(reply.factory, transaction);
                let label = format!("delete_index {}", trace_state_id(transaction_id));
                self.update_parallel_store_and_index_sets(
                    transaction_id,
                    SchemaChange::DeleteIndex { store, index },
                    label,
                );
            }
            IndexedDbRequest::RenameObjectStore {
                reply,
                transaction,
                old_name,
                new_name,
            } => {
                let transaction_id = IdbStateId::new(reply.factory, transaction);
                let label = format!("rename_object_store {}", trace_state_id(transaction_id));
                self.update_parallel_store_and_index_sets(
                    transaction_id,
                    SchemaChange::RenameObjectStore { old_name, new_name },
                    label,
                );
            }
            IndexedDbRequest::RenameIndex {
                reply,
                transaction,
                store,
                old_name,
                new_name,
            } => {
                let transaction_id = IdbStateId::new(reply.factory, transaction);
                let label = format!("rename_index {}", trace_state_id(transaction_id));
                self.update_parallel_store_and_index_sets(
                    transaction_id,
                    SchemaChange::RenameIndex {
                        store,
                        old_name,
                        new_name,
                    },
                    label,
                );
            }
            IndexedDbRequest::ExecuteRequest {
                reply,
                request,
                transaction,
                source,
                operation,
            } => self.add_to_parallel_request_list(
                reply,
                request,
                transaction,
                source,
                operation,
                sequence,
            ),
            IndexedDbRequest::CommitTransaction {
                reply, transaction, ..
            } => self.begin_commit_a_transaction(reply, transaction),
            IndexedDbRequest::TransactionCommitted { reply, transaction } => {
                self.record_transaction_committed(reply, transaction);
            }
            IndexedDbRequest::AbortTransaction {
                reply,
                transaction,
                error,
            } => self.abort_a_transaction(reply, transaction, error),
            IndexedDbRequest::TransactionInactive {
                reply,
                transaction,
                request,
            } => self.record_transaction_inactive(reply, transaction, request),
            IndexedDbRequest::VersionChangeDispatched {
                reply,
                open_request,
                open_request_factory,
                connection,
            } => self.record_dispatched_version_change_event(
                reply,
                open_request,
                open_request_factory,
                connection,
            ),
        }
        self.drive();
        self.assert_parallel_state_invariants();
    }

    /// Adds an open or delete request to its connection queue (steps 1 and 2 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> and <https://w3c.github.io/IndexedDB/#delete-a-database>).
    fn add_to_connection_queue(&mut self, id: IdbStateId, request: OpenRequest) {
        assert!(
            !self.open_requests.contains_key(&id),
            "QueuesWellFormed: duplicate open request {}",
            trace_state_id(id)
        );
        let label = match request.kind {
            OpenKind::Open => format!("open {}", trace_state_id(id)),
            OpenKind::Delete => format!("delete {}", trace_state_id(id)),
        };
        verification::tla_log!(self.tracer, -> "IndexedDB", "AddToConnectionQueue", label);
        let key = (request.storage_key.clone(), request.name.clone());
        self.open_requests.insert(id, request);
        self.connection_queues.entry(key).or_default().push_back(id);
    }

    /// <https://w3c.github.io/IndexedDB/#open-a-database-connection>
    #[allow(clippy::too_many_arguments)]
    fn open_a_database_connection(
        &mut self,
        env: EventLoopId,
        reply: IdbReplyTarget,
        open_request: u64,
        content_process: Uuid,
        storage_key: String,
        name: IdbName,
        version: Option<u64>,
    ) {
        let id = IdbStateId::new(reply.factory, open_request);
        let request = OpenRequest {
            content_process,
            kind: OpenKind::Open,
            storage_key,
            name,
            version,
            env,
            reply: Some(reply),
            step: OpenStep::Queued,
            awaiting_events_from: HashSet::new(),
            upgrade_transaction: None,
            processed: false,
            target_version: 0,
            old_version: 0,
        };
        // Step 1: Let queue be the connection queue for storageKey and name.
        // Step 2: Add request to queue.
        self.add_to_connection_queue(id, request);
        // Step 3: Wait until all previous requests in queue have been processed.
        // Note: advance_connection_queues starts the describe job at the head of the queue (dispatch_describe_database runs step 4 and, for an open request, step 6); continue_open_a_database_connection runs steps 5 and 7-11.
    }

    /// <https://w3c.github.io/IndexedDB/#delete-a-database>
    fn delete_a_database(
        &mut self,
        env: EventLoopId,
        reply: IdbReplyTarget,
        open_request: u64,
        content_process: Uuid,
        storage_key: String,
        name: IdbName,
    ) {
        let id = IdbStateId::new(reply.factory, open_request);
        let request = OpenRequest {
            content_process,
            kind: OpenKind::Delete,
            storage_key,
            name,
            version: None,
            env,
            reply: Some(reply),
            step: OpenStep::Queued,
            awaiting_events_from: HashSet::new(),
            upgrade_transaction: None,
            processed: false,
            target_version: 0,
            old_version: 0,
        };
        // Step 1: Let queue be the connection queue for storageKey and name.
        // Step 2: Add request to queue.
        self.add_to_connection_queue(id, request);
        // Step 3: Wait until all previous requests in queue have been processed.
        // Note: advance_connection_queues starts the describe job at the head of the queue (dispatch_describe_database runs step 4); continue_delete_a_database runs step 4’s result and steps 5-12.
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>
    fn snapshot_the_set_of_databases(
        &mut self,
        reply: IdbReplyTarget,
        promise: u64,
        storage_key: String,
    ) {
        let label = format!(
            "databases {}",
            trace_state_id(IdbStateId::new(reply.factory, promise))
        );
        verification::tla_log!(self.tracer, -> "IndexedDB", "SnapshotTheSetOfDatabases", label);
        // Step 4: Run these steps in parallel:
        // Step 4.1: Let databases be the set of databases in storageKey. If this cannot be determined for any reason, then queue a database task to reject p with an appropriate error (e.g. an "UnknownError" DOMException) and terminate these steps.
        // Note: sqlite::list_databases reads the database directory for step 4.1 and filters version 0 for step 4.3.1; handle_settle_databases runs steps 4.3.2-4.4.
        self.pool.submit(DatabaseJob::ListDatabases {
            reply,
            promise,
            root: self.root.clone(),
            storage_key,
        });
    }

    /// Sets the close pending flag of step 1 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>.
    fn set_close_pending_flag(&mut self, reply: IdbReplyTarget, connection: u64) {
        let id = IdbStateId::new(reply.factory, connection);
        let label = format!("close {}", trace_state_id(id));
        verification::tla_log!(self.tracer, -> "IndexedDB", "SetClosePendingFlag", label);
        // Note: a repeated close can arrive after the connection was already
        // closed and removed; the closed connection slot remains in the model.
        if let Some(state) = self.connections.get_mut(&id) {
            state.close_pending = true;
        }
    }

    /// Creates the parallel transaction construct of step 7 of <https://w3c.github.io/IndexedDB/#dom-idbdatabase-transaction>.
    fn create_transaction(
        &mut self,
        reply: IdbReplyTarget,
        transaction: u64,
        connection: u64,
        mode: IdbTransactionMode,
        scope: Vec<IdbName>,
        durability: IdbTransactionDurability,
    ) {
        let transaction_id = IdbStateId::new(reply.factory, transaction);
        let connection_id = IdbStateId::new(reply.factory, connection);
        assert!(
            !self.transactions.contains_key(&transaction_id),
            "TypeOK: duplicate transaction {}",
            trace_state_id(transaction_id)
        );
        // Note: a forced close can remove the connection before a late
        // create_transaction message arrives; the message is dropped.
        let Some(connection_state) = self.connections.get(&connection_id) else {
            log::error!(
                "dropping IndexedDB create_transaction {}: unknown connection {}",
                trace_state_id(transaction_id),
                trace_state_id(connection_id)
            );
            return;
        };
        if connection_state.close_pending {
            // Note: a forced close sets close pending before the content
            // process's earlier create_transaction message arrives.
            log::error!(
                "dropping IndexedDB create_transaction {}: connection {} is closing",
                trace_state_id(transaction_id),
                trace_state_id(connection_id)
            );
            return;
        }
        let label = format!("create_transaction {}", trace_state_id(transaction_id));
        verification::tla_log!(self.tracer, -> "IndexedDB", "CreateTransaction", label);
        let database_key = (
            connection_state.storage_key.clone(),
            connection_state.name.clone(),
        );
        let order = self.next_transaction_order;
        self.next_transaction_order += 1;
        let state = TransactionState {
            id: transaction_id,
            content_process: connection_state.content_process,
            order,
            connection: connection_id,
            mode,
            scope,
            durability,
            starting: false,
            started: false,
            commit_requested: false,
            script_inactive: false,
            finished: false,
            aborted: false,
            finalized_on_content: false,
            abort_requested: None,
            job_in_flight: false,
            changes_written: false,
            committed_description: None,
            pending_requests: VecDeque::new(),
            request_list: Vec::new(),
            owned_requests: Vec::new(),
            work_queue: VecDeque::new(),
            reply,
            database_key,
            sqlite: None,
        };
        self.transactions.insert(transaction_id, state);
    }

    /// Records the request in the parallel request list for step 5 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request> after content sends the ExecuteRequest message.
    fn add_to_parallel_request_list(
        &mut self,
        reply: IdbReplyTarget,
        request: u64,
        transaction: u64,
        source: IdbSource,
        mut operation: IdbOperation,
        sequence: u64,
    ) {
        let request_id = IdbStateId::new(reply.factory, request);
        let transaction_id = IdbStateId::new(reply.factory, transaction);
        let mut barrier_handled = false;
        let needs_copy = match &operation {
            IdbOperation::Add { value, .. } | IdbOperation::Put { value, .. } => {
                value.contains_file_reference()
            }
            IdbOperation::UpdateCursorRecord { value, .. } => value.contains_file_reference(),
            _ => false,
        };
        if needs_copy
            && let Some(file_system) = self.file_system.clone()
            && let Some(tx) = self.transactions.get(&transaction_id)
        {
            let storage_key = tx.database_key.0.clone();
            let content_process = tx.content_process;
            let record = match &mut operation {
                IdbOperation::Add { value, .. } | IdbOperation::Put { value, .. } => replace(
                    value,
                    SerializedRecord::Primitive(PrimitiveValue::Undefined),
                ),
                IdbOperation::UpdateCursorRecord { value, .. } => replace(
                    value,
                    SerializedRecord::Primitive(PrimitiveValue::Undefined),
                ),
                _ => unreachable!("checked needs_copy"),
            };
            let copy_id = self.next_copy_id;
            self.next_copy_id += 1;
            barrier_handled = true;
            match file_system.copy_record_for_storage(
                sequence,
                content_process,
                storage_key,
                copy_id,
                record,
            ) {
                Ok(()) => {
                    self.pending_copies.insert(copy_id, request_id);
                    self.pending_copy_requests.insert(request_id);
                }
                Err(error) => {
                    operation = IdbOperation::Fail {
                        error: IdbError::new(&error.name, &error.message),
                    };
                }
            }
        }
        if !barrier_handled && let Some(file_system) = self.file_system.clone() {
            file_system.release_barrier(sequence);
        }
        let label = format!(
            "execute_request {} in {}",
            trace_state_id(request_id),
            trace_state_id(transaction_id)
        );
        if !self.transactions.contains_key(&transaction_id) {
            // Note: a forced close can remove the transaction before a late
            // execute_request message arrives; the message is dropped.
            log::error!(
                "dropping IndexedDB execute_request {}: unknown transaction {}",
                trace_state_id(request_id),
                trace_state_id(transaction_id)
            );
            return;
        }
        verification::tla_log!(self.tracer, -> "IndexedDB", "AddToParallelRequestList", label);
        let active = self
            .transactions
            .get(&transaction_id)
            .is_some_and(|tx| !tx.finished && !tx.aborted);
        let aborting = self
            .transactions
            .get(&transaction_id)
            .is_some_and(|tx| !tx.finished && tx.aborted);
        if active {
            self.requests
                .entry(request_id)
                .and_modify(|state| {
                    state.source = source.clone();
                    state.reply = reply.clone();
                })
                .or_insert(RequestState {
                    source,
                    reply,
                    cursor: None,
                });
            if let Some(tx) = self.transactions.get_mut(&transaction_id) {
                if !tx.pending_requests.contains(&request_id) {
                    tx.pending_requests.push_back(request_id);
                }
                tx.request_list.push(request_id);
                if !tx.owned_requests.contains(&request_id) {
                    tx.owned_requests.push(request_id);
                }
                tx.work_queue
                    .push_back(TransactionWork::Request(request_id));
            }
            self.pending_operations.insert(request_id, operation);
        } else if aborting {
            self.requests
                .entry(request_id)
                .and_modify(|state| {
                    state.source = source.clone();
                    state.reply = reply.clone();
                })
                .or_insert(RequestState {
                    source,
                    reply,
                    cursor: None,
                });
            if let Some(tx) = self.transactions.get_mut(&transaction_id) {
                tx.request_list.push(request_id);
                if !tx.owned_requests.contains(&request_id) {
                    tx.owned_requests.push(request_id);
                }
            }
        } else {
            self.send_task(&reply, IdbTask::AbortRequest { request });
        }
    }

    /// Records script reporting the transaction inactive after an event finishes or cleanup runs.
    fn record_transaction_inactive(
        &mut self,
        reply: IdbReplyTarget,
        transaction: u64,
        request: Option<u64>,
    ) {
        let id = IdbStateId::new(reply.factory, transaction);
        if let Some(request) = request {
            let request_id = IdbStateId::new(reply.factory, request);
            let label = format!(
                "request {} in {}",
                trace_state_id(request_id),
                trace_state_id(id)
            );
            verification::tla_log!(self.tracer, -> "IndexedDB", "RequestEventFinished", label);
            if let Some(tx) = self.transactions.get_mut(&id) {
                if let Some(position) = tx
                    .request_list
                    .iter()
                    .position(|existing| *existing == request_id)
                {
                    tx.request_list.remove(position);
                }
                tx.script_inactive = true;
            }
        } else {
            let label = trace_state_id(id);
            verification::tla_log!(self.tracer, -> "IndexedDB", "TransactionInactive", label);
            if let Some(tx) = self.transactions.get_mut(&id) {
                tx.script_inactive = true;
            }
        }
    }

    /// Records the commit request that begins step 2 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>.
    fn begin_commit_a_transaction(&mut self, reply: IdbReplyTarget, transaction: u64) {
        let id = IdbStateId::new(reply.factory, transaction);
        let label = format!("commit {}", trace_state_id(id));
        verification::tla_log!(self.tracer, -> "IndexedDB", "BeginCommitATransaction", label);
        // Note: a forced close can remove the transaction before a late commit
        // message arrives; the finished transaction slot remains in the model.
        if let Some(tx) = self.transactions.get_mut(&id)
            && !tx.finished
        {
            tx.commit_requested = true;
        }
    }

    /// Releases the transaction after content dispatches the complete event of step 2.5 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>.
    fn record_transaction_committed(&mut self, reply: IdbReplyTarget, transaction: u64) {
        let id = IdbStateId::new(reply.factory, transaction);
        let label = format!("transaction_committed {}", trace_state_id(id));
        verification::tla_log!(self.tracer, -> "IndexedDB", "RecordTransactionCommitted", label);
        self.complete_transaction_committed_message(id);
    }

    /// Runs the parallel side of <https://w3c.github.io/IndexedDB/#abort-a-transaction> after content sends the abort message.
    fn abort_a_transaction(
        &mut self,
        reply: IdbReplyTarget,
        transaction: u64,
        error: Option<IdbError>,
    ) {
        let id = IdbStateId::new(reply.factory, transaction);
        let label = format!("abort {}", trace_state_id(id));
        verification::tla_log!(self.tracer, -> "IndexedDB", "AbortATransaction", label);
        // Note: a forced close can remove the transaction before a late abort
        // message arrives; request_abort is then a no-op.
        if let Some(tx) = self.transactions.get_mut(&id) {
            tx.finalized_on_content = true;
        }
        self.request_abort(id, error);
    }

    /// Records one fired versionchange event for step 10.3 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> and step 7 of <https://w3c.github.io/IndexedDB/#delete-a-database>.
    fn record_dispatched_version_change_event(
        &mut self,
        reply: IdbReplyTarget,
        open_request: u64,
        open_request_factory: Uuid,
        connection: u64,
    ) {
        let open_id = IdbStateId::new(open_request_factory, open_request);
        let connection_id = IdbStateId::new(reply.factory, connection);
        let label = format!("versionchange_dispatched {}", trace_state_id(connection_id));
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "RecordDispatchedVersionChangeEvent",
            label
        );
        // Note: a cancelled open request (destroyed document) can be removed
        // before a late versionchange event reports; no document-destruction
        // cancellation action exists in the model.
        if let Some(request) = self.open_requests.get_mut(&open_id) {
            request.awaiting_events_from.remove(&connection_id);
        }
    }

    /// Queues one schema change of the upgrade transaction methods for SQLite.
    fn update_parallel_store_and_index_sets(
        &mut self,
        transaction: IdbStateId,
        change: SchemaChange,
        label: String,
    ) {
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "UpdateParallelStoreAndIndexSets",
            label
        );
        // Note: this matches the IsLive(tx) guard of
        // UpdateParallelStoreAndIndexSets in the model; a forced close can
        // remove the transaction before a late schema-change message.
        let Some(tx) = self.transactions.get_mut(&transaction) else {
            log::error!(
                "dropping IndexedDB schema change for unknown transaction {}",
                trace_state_id(transaction)
            );
            return;
        };
        if tx.finished || tx.aborted {
            log::debug!(
                "dropping IndexedDB schema change for finished transaction {}",
                trace_state_id(transaction)
            );
            return;
        }
        assert_eq!(
            tx.mode,
            IdbTransactionMode::Versionchange,
            "TypeOK: schema change for non-upgrade transaction {}",
            trace_state_id(transaction)
        );
        tx.work_queue
            .push_back(TransactionWork::SchemaChange(change));
    }

    /// Advances the parallel state from one worker job completion.
    fn handle_completion(&mut self, completion: JobCompletion) {
        match completion {
            JobCompletion::DatabaseDescribed {
                open_request,
                result,
            } => self.complete_database_described(open_request, result),
            JobCompletion::DatabasesListed {
                reply,
                promise,
                result,
            } => {
                self.send_task(&reply, IdbTask::SettleDatabases { promise, result });
            }
            JobCompletion::DatabaseDeleted {
                open_request,
                result,
            } => self.complete_database_deleted(open_request, result),
            JobCompletion::UpgradeStarted {
                open_request,
                result,
            } => self.upgrade_a_database(open_request, result),
            JobCompletion::TransactionStarted {
                transaction,
                result,
            } => self.complete_transaction_started(transaction, result),
            JobCompletion::RequestExecuted {
                transaction,
                request,
                connection,
                result,
            } => self.complete_request_executed(transaction, request, connection, *result),
            JobCompletion::SchemaChanged {
                transaction,
                connection,
                result,
            } => self.complete_schema_changed(transaction, connection, result),
            JobCompletion::TransactionCommitted {
                transaction,
                connection,
                result,
            } => self.complete_transaction_committed(transaction, connection, result),
            JobCompletion::TransactionAborted {
                transaction,
                description,
                error,
            } => self.complete_transaction_aborted(transaction, description, error),
        }
        self.drive();
        self.assert_parallel_state_invariants();
    }

    /// Applies the start constraints of <https://w3c.github.io/IndexedDB/#transaction-scheduling> for one transaction.
    fn can_start(&self, transaction: &TransactionState, same_database: &[IdbStateId]) -> bool {
        // Note: SQLite admits one writer per database, so a read-write or versionchange transaction also waits while another writer on the same database is starting or started; the scheduling constraints alone permit disjoint-scope writers to start together.
        if transaction.mode != IdbTransactionMode::Readonly
            && same_database.iter().any(|other_id| {
                self.transactions.get(other_id).is_some_and(|other| {
                    other.id != transaction.id
                        && other.mode != IdbTransactionMode::Readonly
                        && (other.starting || other.started)
                        && !other.finished
                })
            })
        {
            return false;
        }
        for other_id in same_database {
            let Some(other) = self.transactions.get(other_id) else {
                continue;
            };
            if other.id == transaction.id || other.finished || other.order >= transaction.order {
                continue;
            }
            let overlap = other
                .scope
                .iter()
                .any(|name| transaction.scope.contains(name))
                || other.mode == IdbTransactionMode::Versionchange
                || transaction.mode == IdbTransactionMode::Versionchange;
            if !overlap {
                continue;
            }
            if transaction.mode == IdbTransactionMode::Readonly
                && other.mode == IdbTransactionMode::Readonly
            {
                continue;
            }
            return false;
        }
        true
    }

    /// Whether the transaction can dispatch a request without overtaking an earlier live overlapping transaction's unprocessed requests.
    fn can_dispatch_request(
        &self,
        transaction: &TransactionState,
        same_database: &[IdbStateId],
    ) -> bool {
        // Note: Overlapping transactions dispatch requests in creation order while still allowing read-only transactions to run concurrently.
        !same_database.iter().any(|other_id| {
            let Some(other) = self.transactions.get(other_id) else {
                return false;
            };
            if other.id == transaction.id || other.finished || other.order >= transaction.order {
                return false;
            }
            let overlap = other
                .scope
                .iter()
                .any(|name| transaction.scope.contains(name))
                || other.mode == IdbTransactionMode::Versionchange
                || transaction.mode == IdbTransactionMode::Versionchange;
            overlap && !other.pending_requests.is_empty()
        })
    }

    /// Whether the transaction can write its changes without overtaking an earlier live overlapping transaction.
    ///
    /// Orders <https://w3c.github.io/IndexedDB/#commit-a-transaction> step 2.5 tasks by transaction creation order for overlapping scopes; disjoint-scope transactions complete independently.
    fn can_commit(&self, transaction: &TransactionState, same_database: &[IdbStateId]) -> bool {
        !same_database.iter().any(|other_id| {
            let Some(other) = self.transactions.get(other_id) else {
                return false;
            };
            if other.id == transaction.id || other.finished || other.order >= transaction.order {
                return false;
            }
            other
                .scope
                .iter()
                .any(|name| transaction.scope.contains(name))
                || other.mode == IdbTransactionMode::Versionchange
                || transaction.mode == IdbTransactionMode::Versionchange
        })
    }

    /// Asserts the parallel-state invariants of `verification/tla_specs/IndexedDB.tla`.
    ///
    /// Each check covers one invariant of the model:
    /// - `QueuesWellFormed`: connection queues name their own database, contain
    ///   only known open requests, have only their head past `Queued`, and every
    ///   open request is queued once.
    /// - `ClosedConnectionHasNoLiveTransaction`: every live transaction names a
    ///   connection still in `connections`.
    /// - `UpgradeIsExclusive` and `UpgradeTransactionIsLive`: a live upgrade
    ///   transaction is the only connection and transaction for its database,
    ///   and its open request is `Upgrading` with `upgrade_transaction` set to
    ///   it.
    /// - `OverlappingStartedTransactionsAreReadOnly`: overlapping transactions
    ///   whose start job has been dispatched are both read-only (which also
    ///   keeps SQLite to one writer start per database).
    /// - `TypeOK` (parallel-state shape): no finished transaction or done open
    ///   request remains in the manager, and the start/job flags agree with
    ///   the model's `transactions` lifecycle fields and SQLite connection
    ///   ownership.
    /// - part of `RequestObjectsAgree`: a pending operation has request state.
    ///
    /// `TransactionCreationIsSent`, `TransactionsHaveTheSameIdentity`,
    /// `CommitIsSent`, `FinishIsSent`, `ParallelAbortReachesScript`,
    /// `CloseIsSent`, `HandlerCanAlwaysReturn`, `SidesAgreeWhenSettled`,
    /// `RequestObjectsAgree` and `NoStuckWork` relate the manager to the
    /// content event loop's messages and tasks; each message handler checks
    /// its part where a message arrives.
    fn assert_parallel_state_invariants(&self) {
        // QueuesWellFormed
        let mut queued = HashSet::new();
        for ((storage_key, name), queue) in &self.connection_queues {
            assert!(
                !queue.is_empty(),
                "QueuesWellFormed: empty connection queue for {storage_key}/{name:?}"
            );
            for (index, id) in queue.iter().enumerate() {
                assert!(
                    queued.insert(*id),
                    "QueuesWellFormed: open request {} is in more than one queue",
                    trace_state_id(*id)
                );
                let Some(request) = self.open_requests.get(id) else {
                    panic!(
                        "QueuesWellFormed: queue entry {} has no open request",
                        trace_state_id(*id)
                    );
                };
                assert!(
                    &request.storage_key == storage_key && &request.name == name,
                    "QueuesWellFormed: open request {} is in the wrong connection queue",
                    trace_state_id(*id)
                );
                if index > 0 {
                    assert_eq!(
                        request.step,
                        OpenStep::Queued,
                        "QueuesWellFormed: non-head open request {} left Queued",
                        trace_state_id(*id)
                    );
                }
            }
        }

        // QueuesWellFormed, UpgradeTransactionIsLive and TypeOK for open requests.
        for (id, request) in &self.open_requests {
            assert!(
                queued.contains(id),
                "QueuesWellFormed: open request {} is not in its connection queue",
                trace_state_id(*id)
            );
            assert_ne!(
                request.step,
                OpenStep::Done,
                "TypeOK: done open request {} remains in parallel state",
                trace_state_id(*id)
            );
            if request.kind == OpenKind::Delete {
                assert!(
                    !matches!(
                        request.step,
                        OpenStep::BeginningUpgrade | OpenStep::Upgrading
                    ),
                    "TypeOK: delete request {} reached an upgrade step",
                    trace_state_id(*id)
                );
                assert!(
                    request.upgrade_transaction.is_none(),
                    "UpgradeTransactionIsLive: delete request {} has an upgrade transaction",
                    trace_state_id(*id)
                );
            } else {
                assert_ne!(
                    request.step,
                    OpenStep::Deleting,
                    "TypeOK: open request {} reached Deleting",
                    trace_state_id(*id)
                );
            }
            if request.step == OpenStep::Upgrading {
                assert!(
                    request.upgrade_transaction.is_some(),
                    "UpgradeTransactionIsLive: upgrading request {} has no upgrade transaction",
                    trace_state_id(*id)
                );
            }
            if !request.awaiting_events_from.is_empty() {
                assert_eq!(
                    request.step,
                    OpenStep::AwaitingEvents,
                    "TypeOK: open request {} waits on events outside AwaitingEvents",
                    trace_state_id(*id)
                );
            }
            if let Some(transaction_id) = request.upgrade_transaction {
                let Some(tx) = self.transactions.get(&transaction_id) else {
                    panic!(
                        "UpgradeTransactionIsLive: open request {} names missing transaction {}",
                        trace_state_id(*id),
                        trace_state_id(transaction_id)
                    );
                };
                assert_eq!(
                    tx.mode,
                    IdbTransactionMode::Versionchange,
                    "UpgradeTransactionIsLive: transaction {} is not an upgrade transaction",
                    trace_state_id(transaction_id)
                );
                assert_eq!(
                    tx.id,
                    *id,
                    "UpgradeTransactionIsLive: upgrade transaction {} belongs to request {}",
                    trace_state_id(transaction_id),
                    trace_state_id(*id)
                );
                assert_eq!(
                    tx.connection,
                    *id,
                    "UpgradeTransactionIsLive: upgrade transaction {} is on connection {}",
                    trace_state_id(transaction_id),
                    trace_state_id(*id)
                );
                assert_eq!(
                    request.step,
                    OpenStep::Upgrading,
                    "UpgradeTransactionIsLive: request {} has an upgrade transaction without Upgrading",
                    trace_state_id(*id)
                );
            }
        }

        // TypeOK, TransactionsHaveTheSameIdentity, ClosedConnectionHasNoLiveTransaction,
        // UpgradeIsExclusive and the lifecycle part of TypeOK.
        for (id, tx) in &self.transactions {
            assert!(
                !tx.finished,
                "TypeOK: finished transaction {} remains in parallel state",
                trace_state_id(*id)
            );
            assert_eq!(
                tx.id,
                *id,
                "TransactionsHaveTheSameIdentity: transaction is keyed as {} but names {}",
                trace_state_id(*id),
                trace_state_id(tx.id)
            );
            assert!(
                self.connections.contains_key(&tx.connection),
                "ClosedConnectionHasNoLiveTransaction: transaction {} references missing connection {}",
                trace_state_id(*id),
                trace_state_id(tx.connection)
            );
            if tx.starting {
                assert!(
                    !tx.started,
                    "TypeOK: transaction {} is starting and started",
                    trace_state_id(*id)
                );
                assert!(
                    !tx.job_in_flight,
                    "TypeOK: transaction {} is starting with a job in flight",
                    trace_state_id(*id)
                );
                assert!(
                    tx.sqlite.is_none(),
                    "TypeOK: transaction {} is starting with a SQLite connection",
                    trace_state_id(*id)
                );
            }
            if tx.job_in_flight {
                assert!(
                    !tx.starting,
                    "TypeOK: transaction {} is starting with a job in flight",
                    trace_state_id(*id)
                );
                assert!(
                    tx.sqlite.is_none(),
                    "TypeOK: transaction {} has a job in flight and a SQLite connection",
                    trace_state_id(*id)
                );
            }
            if tx.started && !tx.aborted && !tx.changes_written {
                assert!(
                    tx.sqlite.is_some() || tx.job_in_flight,
                    "TypeOK: started transaction {} owns neither its SQLite connection nor a job",
                    trace_state_id(*id)
                );
            }
            if tx.mode == IdbTransactionMode::Versionchange {
                assert_eq!(
                    tx.connection,
                    *id,
                    "UpgradeIsExclusive: upgrade transaction {} is on connection {}",
                    trace_state_id(*id),
                    trace_state_id(tx.connection)
                );
                for (connection_id, connection) in &self.connections {
                    if *connection_id == tx.connection {
                        continue;
                    }
                    assert!(
                        connection.storage_key != tx.database_key.0
                            || connection.name != tx.database_key.1,
                        "UpgradeIsExclusive: connection {} remains open for the database of upgrade transaction {}",
                        trace_state_id(*connection_id),
                        trace_state_id(*id)
                    );
                }
                for (other_id, other) in &self.transactions {
                    if *other_id == *id {
                        continue;
                    }
                    assert!(
                        other.database_key != tx.database_key,
                        "UpgradeIsExclusive: transaction {} is live on the database of upgrade transaction {}",
                        trace_state_id(*other_id),
                        trace_state_id(*id)
                    );
                }
            }
        }

        // OverlappingStartedTransactionsAreReadOnly.
        for (first_id, first) in &self.transactions {
            for (second_id, second) in &self.transactions {
                if first_id >= second_id || first.database_key != second.database_key {
                    continue;
                }
                if !(first.started || first.starting) || !(second.started || second.starting) {
                    continue;
                }
                let overlap = first.scope.iter().any(|name| second.scope.contains(name))
                    || first.mode == IdbTransactionMode::Versionchange
                    || second.mode == IdbTransactionMode::Versionchange;
                if overlap {
                    assert!(
                        first.mode == IdbTransactionMode::Readonly
                            && second.mode == IdbTransactionMode::Readonly,
                        "OverlappingStartedTransactionsAreReadOnly: transactions {} ({:?}) and {} ({:?}) overlap",
                        trace_state_id(*first_id),
                        first.mode,
                        trace_state_id(*second_id),
                        second.mode
                    );
                }
            }
        }

        // Part of RequestObjectsAgree.
        for request in self.pending_operations.keys() {
            assert!(
                self.requests.contains_key(request),
                "RequestObjectsAgree: pending operation {} has no request state",
                trace_state_id(*request)
            );
        }
    }

    /// Advances the connection queues, close steps, and transaction jobs until no more work is ready.
    fn drive(&mut self) {
        self.advance_connection_queues();
        self.close_a_database_connection();
        self.advance_transactions();
        self.close_a_database_connection();
        self.advance_connection_queues();
    }

    /// Runs requests that reached the head of their connection queue: step 3 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> and <https://w3c.github.io/IndexedDB/#delete-a-database>.
    fn advance_connection_queues(&mut self) {
        let keys: Vec<(String, IdbName)> = self.connection_queues.keys().cloned().collect();
        for key in keys {
            while let Some(queue) = self.connection_queues.get(&key) {
                let Some(&head) = queue.front() else {
                    panic!("QueuesWellFormed: connection queue for {key:?} is empty");
                };
                let (step, awaiting_events_from_empty) = {
                    let Some(request) = self.open_requests.get(&head) else {
                        panic!(
                            "QueuesWellFormed: queue head {} has no open request",
                            trace_state_id(head)
                        );
                    };
                    (request.step, request.awaiting_events_from.is_empty())
                };
                // Step 3 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Wait until all previous requests in queue have been processed.
                // Step 3 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Wait until all previous requests in queue have been processed.
                // Note: only the head can advance; it stays at the front of the
                // queue while Describing, AwaitingEvents, AwaitingClose,
                // BeginningUpgrade, Upgrading or Deleting, so later requests
                // are blocked until its transition completes.
                match step {
                    OpenStep::Queued => {
                        self.dispatch_describe_database(head);
                        break;
                    }
                    OpenStep::Describing
                    | OpenStep::BeginningUpgrade
                    | OpenStep::Upgrading
                    | OpenStep::Deleting => break,
                    OpenStep::AwaitingEvents => {
                        if !awaiting_events_from_empty {
                            break;
                        }
                        self.wait_for_all_events_to_be_fired(head);
                    }
                    OpenStep::AwaitingClose => {
                        if !self.advance_awaiting_close(head) {
                            break;
                        }
                    }
                    OpenStep::Done => {
                        panic!(
                            "TypeOK: done open request {} remains at the head of its connection queue",
                            trace_state_id(head)
                        );
                    }
                }
            }
        }
    }

    /// Starts the describe job for step 4 and step 6 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> or step 4 of <https://w3c.github.io/IndexedDB/#delete-a-database> once the request reaches the head of its connection queue.
    fn dispatch_describe_database(&mut self, id: IdbStateId) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: queue head {} has no open request",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::Queued,
            "QueuesWellFormed: queue head {} is not Queued",
            trace_state_id(id)
        );
        let key = (request.storage_key.clone(), request.name.clone());
        assert_eq!(
            self.connection_queues
                .get(&key)
                .and_then(|queue| queue.front().copied()),
            Some(id),
            "QueuesWellFormed: describe started for non-head open request {}",
            trace_state_id(id)
        );
        request.step = OpenStep::Describing;
        // Step 4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Let db be the database named name in storageKey, or null otherwise.
        // Step 4 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Let db be the database named name in storageKey, if one exists. Otherwise, return 0 (zero).
        // Step 6 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: If db is null, let db be a new database with name name, version 0 (zero), and with no object stores. If this fails for any reason, return an appropriate error (e.g. a QuotaExceededError, or an "UnknownError" DOMException).
        // Note: the describe job reads the database file (step 4) and creates a new database file for an absent open (step 6) on a worker thread; complete_database_described continues the algorithm with the description or null.
        let path = sqlite::database_path(&self.root, &request.storage_key, &request.name);
        let name = request.name.clone();
        let create_if_absent = request.kind == OpenKind::Open;
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "DescribeDatabase",
            trace_state_id(id)
        );
        self.pool.submit(DatabaseJob::DescribeDatabase {
            open_request: id,
            path,
            name,
            create_if_absent,
        });
    }

    /// Continues step 5 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> or step 4 of <https://w3c.github.io/IndexedDB/#delete-a-database> after the describe job returns the database description or null.
    fn complete_database_described(
        &mut self,
        id: IdbStateId,
        result: Result<Option<IdbDatabaseDescription>, IdbError>,
    ) {
        let Some(request) = self.open_requests.get(&id).cloned() else {
            panic!(
                "QueuesWellFormed: describe completion for unknown open request {}",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::Describing,
            "QueuesWellFormed: describe completion for open request {} outside Describing",
            trace_state_id(id)
        );
        let description = match result {
            Ok(description) => description,
            Err(error) => {
                self.finish_open_with_error(id, error);
                return;
            }
        };
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "CompleteDescribeDatabase",
            trace_state_id(id)
        );
        match request.kind {
            OpenKind::Open => self.continue_open_a_database_connection(id, description),
            OpenKind::Delete => self.continue_delete_a_database(id, description),
        }
    }

    /// <https://w3c.github.io/IndexedDB/#open-a-database-connection>
    fn continue_open_a_database_connection(
        &mut self,
        id: IdbStateId,
        description: Option<IdbDatabaseDescription>,
    ) {
        let Some(request) = self.open_requests.get(&id).cloned() else {
            panic!(
                "QueuesWellFormed: open continuation for unknown open request {}",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::Describing,
            "QueuesWellFormed: open continuation for request {} outside Describing",
            trace_state_id(id)
        );
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "OpenADatabaseConnection",
            trace_state_id(id)
        );
        // Note: the owning document was destroyed (force close), so the open
        // request is cancelled before step 8 creates a connection; no
        // document-destruction cancellation action exists in the model.
        let Some(reply) = request.reply.clone() else {
            self.remove_from_queue(id);
            self.open_requests.remove(&id);
            return;
        };
        let current_version = description.as_ref().map(|d| d.version).unwrap_or(0);
        // Note: step 4 and step 6 ran in the describe job; description is db or null (null when the database was absent before step 6 created it).
        // Step 5: If version is undefined, let version be 1 if db is null, or db’s version otherwise.
        let target_version = request.version.unwrap_or(if current_version > 0 {
            current_version
        } else {
            1
        });
        // Note: step 6 ran in the describe job and created a new database with version 0 and no object stores when description is null.
        // Step 7: If db’s version is greater than version, return a newly created "VersionError" DOMException and abort these steps.
        if target_version == 0 || target_version > MAX_VERSION {
            self.finish_open_with_error(id, IdbError::new("TypeError", "invalid version"));
            return;
        }
        if current_version > target_version {
            self.finish_open_with_error(
                id,
                IdbError::new(
                    "VersionError",
                    "the requested version is lower than the existing version",
                ),
            );
            return;
        }
        {
            let Some(open_request) = self.open_requests.get_mut(&id) else {
                panic!(
                    "QueuesWellFormed: open request {} disappeared during step 5",
                    trace_state_id(id)
                );
            };
            open_request.target_version = target_version;
            open_request.old_version = current_version;
        }
        // Step 8: Let connection be a new connection to db.
        // Step 9: Set connection’s version to version.
        self.connections.insert(
            id,
            ConnectionState {
                content_process: request.content_process,
                env: request.env,
                storage_key: request.storage_key.clone(),
                name: request.name.clone(),
                close_pending: false,
                forced: false,
                reply,
            },
        );
        if current_version == target_version {
            // Step 11: Return connection.
            let description = description.expect(
                "OpenADatabaseConnection: open request with matching database version has no database description",
            );
            self.finish_open_success(id, description);
            return;
        }
        // Step 10: If db’s version is less than version, then:
        // Step 10.1: Let openConnections be the set of all connections, except connection, associated with db.
        let others = self.open_connections_to(&request.storage_key, &request.name, Some(id));
        let targets: Vec<IdbStateId> = others
            .into_iter()
            .filter(|connection| {
                self.connections
                    .get(connection)
                    .is_some_and(|state| !state.close_pending)
            })
            .collect();
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: open request {} disappeared in step 10.3",
                trace_state_id(id)
            );
        };
        request.awaiting_events_from = targets.iter().copied().collect();
        // Step 10.3: Wait for all of the events to be fired.
        request.step = OpenStep::AwaitingEvents;
        for connection in targets {
            if let Some(state) = self.connections.get(&connection) {
                // Step 10.2: For each entry of openConnections that does not have its close pending flag set to true, queue a database task to fire a version change event named versionchange at entry with db’s version and version.
                self.send_task(
                    &state.reply.clone(),
                    IdbTask::VersionChange {
                        open_request: id.local,
                        open_request_factory: id.factory,
                        connection: connection.local,
                        old_version: current_version,
                        new_version: Some(target_version),
                    },
                );
            }
        }
    }

    /// <https://w3c.github.io/IndexedDB/#delete-a-database>
    fn continue_delete_a_database(
        &mut self,
        id: IdbStateId,
        description: Option<IdbDatabaseDescription>,
    ) {
        let Some(request) = self.open_requests.get(&id).cloned() else {
            panic!(
                "QueuesWellFormed: delete continuation for unknown open request {}",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::Describing,
            "QueuesWellFormed: delete continuation for request {} outside Describing",
            trace_state_id(id)
        );
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "DeleteADatabase",
            trace_state_id(id)
        );
        let current_version = description.as_ref().map(|d| d.version).unwrap_or(0);
        // Note: step 4 ran in the describe job; its "Otherwise, return 0 (zero)." branch runs here.
        {
            let Some(open_request) = self.open_requests.get_mut(&id) else {
                panic!(
                    "QueuesWellFormed: delete request {} disappeared after step 4",
                    trace_state_id(id)
                );
            };
            open_request.old_version = current_version;
            open_request.target_version = current_version;
        }
        if current_version == 0 {
            // Step 12: Return version.
            self.finish_delete_success(id, 0);
            return;
        }
        // Step 5: Let openConnections be the set of all connections associated with db.
        let others = self.open_connections_to(&request.storage_key, &request.name, None);
        let targets: Vec<IdbStateId> = others
            .into_iter()
            .filter(|connection| {
                self.connections
                    .get(connection)
                    .is_some_and(|state| !state.close_pending)
            })
            .collect();
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: delete request {} disappeared in step 7",
                trace_state_id(id)
            );
        };
        request.awaiting_events_from = targets.iter().copied().collect();
        // Step 7: Wait for all of the events to be fired.
        request.step = OpenStep::AwaitingEvents;
        for connection in targets {
            if let Some(state) = self.connections.get(&connection) {
                // Step 6: For each entry of openConnections that does not have its close pending flag set to true, queue a database task to fire a version change event named versionchange at entry with db’s version and null.
                self.send_task(
                    &state.reply.clone(),
                    IdbTask::VersionChange {
                        open_request: id.local,
                        open_request_factory: id.factory,
                        connection: connection.local,
                        old_version: current_version,
                        new_version: None,
                    },
                );
            }
        }
    }

    /// Runs steps 10.3-10.4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> or steps 7-8 of <https://w3c.github.io/IndexedDB/#delete-a-database> once all versionchange events are dispatched.
    fn wait_for_all_events_to_be_fired(&mut self, id: IdbStateId) {
        // Step 10.3 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Wait for all of the events to be fired.
        // Step 7 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Wait for all of the events to be fired.
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "WaitForAllEventsToBeFired",
            trace_state_id(id)
        );
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: open request {} disappeared in WaitForAllEventsToBeFired",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::AwaitingEvents,
            "QueuesWellFormed: open request {} left AwaitingEvents before all events fired",
            trace_state_id(id)
        );
        request.step = OpenStep::AwaitingClose;
        let storage_key = request.storage_key.clone();
        let name = request.name.clone();
        let kind = request.kind;
        let old_version = request.old_version;
        let target_version = request.target_version;
        let reply = request.reply.clone();
        let others = self.open_connections_to(&storage_key, &name, None);
        if kind == OpenKind::Open {
            let others_for_request: Vec<IdbStateId> = others
                .into_iter()
                .filter(|connection| *connection != id)
                .collect();
            if !others_for_request.is_empty()
                && let Some(reply) = &reply
            {
                // Step 10.4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: If any of the connections in openConnections are still not closed, queue a database task to fire a version change event named blocked at request with db’s version and version.
                self.send_task(
                    reply,
                    IdbTask::Blocked {
                        open_request: id.local,
                        old_version,
                        new_version: Some(target_version),
                    },
                );
            }
        } else if !others.is_empty()
            && let Some(reply) = &reply
        {
            // Step 8 of <https://w3c.github.io/IndexedDB/#delete-a-database>: If any of the connections in openConnections are still not closed, queue a database task to fire a version change event named blocked at request with db’s version and null.
            self.send_task(
                reply,
                IdbTask::Blocked {
                    open_request: id.local,
                    old_version,
                    new_version: None,
                },
            );
        }
    }

    /// Runs the wait/delete/upgrade steps of <https://w3c.github.io/IndexedDB/#open-a-database-connection> steps 10.5-10.6 or <https://w3c.github.io/IndexedDB/#delete-a-database> steps 9-11 once the connection queue reaches its head again.
    fn advance_awaiting_close(&mut self, id: IdbStateId) -> bool {
        let Some(request) = self.open_requests.get(&id) else {
            panic!(
                "QueuesWellFormed: queue head {} has no open request",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::AwaitingClose,
            "QueuesWellFormed: request {} is not AwaitingClose",
            trace_state_id(id)
        );
        let storage_key = request.storage_key.clone();
        let name = request.name.clone();
        let kind = request.kind;
        let others = self.open_connections_to(
            &storage_key,
            &name,
            if kind == OpenKind::Open {
                Some(id)
            } else {
                None
            },
        );
        if !others.is_empty() {
            return false;
        }
        match kind {
            OpenKind::Delete => {
                // Step 9 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Wait until all connections in openConnections are closed.
                let path = self.database_path(&storage_key, &name);
                let Some(request) = self.open_requests.get_mut(&id) else {
                    panic!(
                        "QueuesWellFormed: delete request {} disappeared before step 11",
                        trace_state_id(id)
                    );
                };
                request.step = OpenStep::Deleting;
                // Step 11 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Delete db. If this fails for any reason, return an appropriate error (e.g. a QuotaExceededError, or an "UnknownError" DOMException).
                self.pool.submit(DatabaseJob::DeleteDatabaseFile {
                    open_request: id,
                    path,
                });
                true
            }
            OpenKind::Open => {
                // Step 10.5 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Wait until all connections in openConnections are closed.
                // Step 10.6 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Run upgrade a database using connection, version and request.
                // Note: the BeginUpgrade job on a worker thread opens the existing database file and runs steps 2, 6, 7 and 8 of upgrade a database; upgrade_a_database then creates the parallel transaction and queues the task for step 10, and content fires the event; wait_for_upgrade_transaction_to_finish runs step 11 of upgrade a database and open a database connection step 10.7 when the transaction finishes.
                let Some(request) = self.open_requests.get_mut(&id) else {
                    panic!(
                        "QueuesWellFormed: open request {} disappeared before step 10.6",
                        trace_state_id(id)
                    );
                };
                request.step = OpenStep::BeginningUpgrade;
                let path = sqlite::database_path(&self.root, &storage_key, &name);
                self.pool.submit(DatabaseJob::BeginUpgrade {
                    open_request: id,
                    path,
                    target_version: request.target_version,
                });
                true
            }
        }
    }

    /// Continues <https://w3c.github.io/IndexedDB/#delete-a-database> steps 10 and 12 after the file deletion job completes.
    fn complete_database_deleted(&mut self, id: IdbStateId, result: Result<(), IdbError>) {
        let Some(request) = self.open_requests.get(&id) else {
            panic!(
                "QueuesWellFormed: delete completion for unknown open request {}",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::Deleting,
            "QueuesWellFormed: delete completion for request {} outside Deleting",
            trace_state_id(id)
        );
        let old_version = request.old_version;
        match result {
            Ok(()) => {
                verification::tla_log!(
                    self.tracer, -> "IndexedDB",
                    "FinishDeletingADatabase",
                    trace_state_id(id)
                );
                // Step 10 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Let version be db’s version.
                // Step 12 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Return version.
                self.finish_delete_success(id, old_version);
            }
            Err(error) => {
                // Note: step 11 failed; return the deletion error.
                self.finish_open_with_error(id, error);
            }
        }
    }

    /// <https://w3c.github.io/IndexedDB/#upgrade-a-database>
    fn upgrade_a_database(
        &mut self,
        id: IdbStateId,
        result: Result<(Box<Connection>, IdbDatabaseDescription), IdbError>,
    ) {
        let Some(request) = self.open_requests.get(&id).cloned() else {
            panic!(
                "QueuesWellFormed: upgrade completion for unknown open request {}",
                trace_state_id(id)
            );
        };
        assert_eq!(
            request.step,
            OpenStep::BeginningUpgrade,
            "QueuesWellFormed: upgrade completion for request {} outside BeginningUpgrade",
            trace_state_id(id)
        );
        let (connection, old_description) = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                self.finish_open_with_error(id, error);
                return;
            }
        };
        // Note: the owning document was destroyed during the upgrade job, so
        // the open request fails without delivering a task; no
        // document-destruction cancellation action exists in the model.
        let Some(reply) = request.reply.clone() else {
            self.finish_open_with_error(
                id,
                IdbError::new("AbortError", "the document was destroyed"),
            );
            return;
        };
        // Note: the BeginUpgrade job in pool.rs ran steps 1 to 8 of upgrade a database; step 6 of open a database connection ran in the describe job.
        let transaction_id = id;
        let order = self.next_transaction_order;
        self.next_transaction_order += 1;
        let old_version = old_description.version;
        let scope: Vec<IdbName> = old_description
            .stores
            .iter()
            .map(|store| store.name.clone())
            .collect();
        let mut description = old_description.clone();
        description.version = request.target_version;
        self.transactions.insert(
            transaction_id,
            TransactionState {
                id: transaction_id,
                content_process: request.content_process,
                order,
                connection: id,
                mode: IdbTransactionMode::Versionchange,
                scope,
                durability: IdbTransactionDurability::Default,
                starting: false,
                started: true,
                commit_requested: false,
                script_inactive: false,
                finished: false,
                aborted: false,
                finalized_on_content: false,
                abort_requested: None,
                job_in_flight: false,
                changes_written: false,
                committed_description: None,
                pending_requests: VecDeque::new(),
                request_list: Vec::new(),
                owned_requests: Vec::new(),
                work_queue: VecDeque::new(),
                reply: reply.clone(),
                database_key: (request.storage_key.clone(), request.name.clone()),
                sqlite: Some(*connection),
            },
        );
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "UpgradeADatabase",
            trace_state_id(id),
            trace_state_id(transaction_id)
        );
        // Step 9: Set request’s processed flag to true.
        let Some(open_request) = self.open_requests.get_mut(&id) else {
            panic!(
                "UpgradeTransactionIsLive: open request {} disappeared in upgrade step 9",
                trace_state_id(id)
            );
        };
        open_request.step = OpenStep::Upgrading;
        open_request.upgrade_transaction = Some(transaction_id);
        open_request.processed = true;
        // Step 10: Queue a database task to run these steps:
        // Note: Steps 10.1-10.6 run in content when the UpgradeNeeded task and its post-event continuation run.
        self.send_task(
            &reply,
            IdbTask::UpgradeNeeded {
                open_request: id.local,
                connection: id.local,
                transaction: transaction_id.local,
                old_version,
                description,
            },
        );
    }

    /// Delivers the open error task of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open> step 5.3.1 or the delete error task of <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase> step 4.3.1.
    fn finish_open_with_error(&mut self, id: IdbStateId, error: IdbError) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: error completion for unknown open request {}",
                trace_state_id(id)
            );
        };
        let reply = request.reply.clone();
        request.step = OpenStep::Done;
        request.processed = true;
        self.remove_from_queue(id);
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.close_pending = true;
        }
        if let Some(reply) = &reply {
            self.send_task(
                reply,
                IdbTask::OpenError {
                    open_request: id.local,
                    error,
                },
            );
        }
        self.open_requests.remove(&id);
    }

    /// Delivers the open success task of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open> step 5.3.2.
    fn finish_open_success(&mut self, id: IdbStateId, description: IdbDatabaseDescription) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: success completion for unknown open request {}",
                trace_state_id(id)
            );
        };
        let reply = request.reply.clone();
        request.step = OpenStep::Done;
        request.processed = true;
        self.remove_from_queue(id);
        if let Some(reply) = &reply {
            self.send_task(
                reply,
                IdbTask::OpenSuccess {
                    open_request: id.local,
                    connection: id.local,
                    description,
                },
            );
        }
        self.open_requests.remove(&id);
    }

    /// Delivers the delete success task of <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase> step 4.3.2.
    fn finish_delete_success(&mut self, id: IdbStateId, old_version: u64) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            panic!(
                "QueuesWellFormed: delete success completion for unknown open request {}",
                trace_state_id(id)
            );
        };
        let reply = request.reply.clone();
        request.step = OpenStep::Done;
        request.processed = true;
        self.remove_from_queue(id);
        if let Some(reply) = &reply {
            self.send_task(
                reply,
                IdbTask::DeleteSuccess {
                    open_request: id.local,
                    old_version,
                },
            );
        }
        self.open_requests.remove(&id);
    }

    /// Removes a completed open request from its connection queue.
    fn remove_from_queue(&mut self, id: IdbStateId) {
        let Some(request) = self.open_requests.get(&id) else {
            panic!(
                "QueuesWellFormed: removal for unknown open request {}",
                trace_state_id(id)
            );
        };
        let key = (request.storage_key.clone(), request.name.clone());
        let Some(queue) = self.connection_queues.get_mut(&key) else {
            panic!(
                "QueuesWellFormed: open request {} has no connection queue",
                trace_state_id(id)
            );
        };
        let Some(position) = queue.iter().position(|candidate| *candidate == id) else {
            panic!(
                "QueuesWellFormed: open request {} is not in its connection queue",
                trace_state_id(id)
            );
        };
        queue.remove(position);
        if queue.is_empty() {
            self.connection_queues.remove(&key);
        }
    }

    /// Returns the live connections associated with a database, optionally excluding one.
    fn open_connections_to(
        &self,
        storage_key: &str,
        name: &IdbName,
        except: Option<IdbStateId>,
    ) -> Vec<IdbStateId> {
        let mut connections: Vec<IdbStateId> = self
            .connections
            .iter()
            .filter(|(id, state)| {
                Some(**id) != except && state.storage_key == storage_key && &state.name == name
            })
            .map(|(id, _)| *id)
            .collect();
        connections.sort_unstable();
        connections
    }

    /// Whether a transaction created using this connection is still live.
    fn live_transactions_on_connection(&self, connection: IdbStateId) -> bool {
        self.transactions
            .values()
            .any(|tx| tx.connection == connection && !tx.finished)
    }

    /// <https://w3c.github.io/IndexedDB/#close-a-database-connection>
    fn close_a_database_connection(&mut self) {
        let ids: Vec<IdbStateId> = self
            .connections
            .iter()
            .filter(|(_, state)| state.close_pending)
            .map(|(id, _)| *id)
            .collect();
        for connection in ids {
            // Step 1: Set connection’s close pending flag to true.
            // Note: The close pending flag was set when the close message was processed.
            // Step 2: If the forced flag is true, then for each transaction created using connection run abort a transaction with transaction and a newly created "AbortError" DOMException.
            // Note: Forced close is run when the document owning the connection is destroyed (force_close_a_database_connection).
            // Step 3: Wait for all transactions created using connection to complete. Once they are complete, connection is closed.
            if self.live_transactions_on_connection(connection) {
                continue;
            }
            let Some(state) = self.connections.get_mut(&connection) else {
                panic!(
                    "ClosedConnectionHasNoLiveTransaction: connection {} disappeared while closing",
                    trace_state_id(connection)
                );
            };
            let reply = state.reply.clone();
            let forced = state.forced;
            // Step 4: If the forced flag is true, then fire an event named close at connection.
            verification::tla_log!(
                self.tracer, -> "IndexedDB",
                "CloseADatabaseConnection",
                trace_state_id(connection)
            );
            if forced {
                self.send_task(
                    &reply,
                    IdbTask::Close {
                        connection: connection.local,
                    },
                );
            }
            self.connections.remove(&connection);
        }
    }

    /// Drives <https://w3c.github.io/IndexedDB/#transaction-scheduling>, step 5.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>, and <https://w3c.github.io/IndexedDB/#commit-a-transaction> for transactions that can make progress.
    fn advance_transactions(&mut self) {
        let mut ids: Vec<IdbStateId> = self
            .transactions
            .values()
            .filter(|tx| !tx.finished)
            .map(|tx| tx.id)
            .collect();
        ids.sort_by_key(|id| self.transactions.get(id).map(|tx| tx.order).unwrap_or(0));
        let mut by_database: HashMap<(String, IdbName), Vec<IdbStateId>> = HashMap::new();
        for id in &ids {
            if let Some(tx) = self.transactions.get(id) {
                by_database
                    .entry(tx.database_key.clone())
                    .or_default()
                    .push(*id);
            }
        }
        for id in ids {
            let Some(tx) = self.transactions.get(&id) else {
                panic!(
                    "TypeOK: transaction {} disappeared during scheduling",
                    trace_state_id(id)
                );
            };
            assert!(
                !tx.finished,
                "TypeOK: finished transaction {} remains during scheduling",
                trace_state_id(id)
            );
            let same_database = by_database
                .get(&tx.database_key)
                .cloned()
                .unwrap_or_default();
            if tx.abort_requested.is_some() {
                if !tx.job_in_flight && !tx.starting {
                    self.dispatch_abort(id);
                }
                continue;
            }
            if !tx.started && !tx.starting && !tx.aborted && self.can_start(tx, &same_database) {
                self.dispatch_start_transaction(id);
                continue;
            }
            if !tx.started || tx.job_in_flight || tx.aborted {
                continue;
            }
            if let Some(work) = tx.work_queue.front().cloned() {
                match work {
                    TransactionWork::Request(request) => {
                        // Step 5.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Wait until request is the first item in transaction’s request list that is not processed.
                        if tx.pending_requests.front().copied() == Some(request)
                            && !self.pending_copy_requests.contains(&request)
                            && self.can_dispatch_request(tx, &same_database)
                        {
                            self.dispatch_execute_request(id, request);
                        }
                    }
                    TransactionWork::SchemaChange(_) => {
                        self.dispatch_schema_change(id);
                    }
                }
                continue;
            }
            let auto_commit = {
                let Some(tx) = self.transactions.get(&id) else {
                    panic!(
                        "TypeOK: transaction {} disappeared during scheduling",
                        trace_state_id(id)
                    );
                };
                tx.started
                    && !tx.aborted
                    && !tx.finished
                    && !tx.commit_requested
                    && !tx.changes_written
                    && !tx.job_in_flight
                    && tx.script_inactive
                    && tx.request_list.is_empty()
                    && tx.pending_requests.is_empty()
                    && self.can_commit(tx, &same_database)
            };
            if auto_commit {
                if let Some(tx) = self.transactions.get_mut(&id) {
                    tx.commit_requested = true;
                }
                let label = trace_state_id(id);
                verification::tla_log!(
                    self.tracer, -> "IndexedDB",
                    "AutomaticallyCommitATransaction",
                    label
                );
            }
            let should_dispatch_commit = {
                let Some(tx) = self.transactions.get(&id) else {
                    panic!(
                        "TypeOK: transaction {} disappeared during scheduling",
                        trace_state_id(id)
                    );
                };
                tx.commit_requested
                    && !tx.changes_written
                    && tx.pending_requests.is_empty()
                    && self.can_commit(tx, &same_database)
            };
            if should_dispatch_commit {
                self.dispatch_commit(id);
            }
        }
    }

    /// <https://w3c.github.io/IndexedDB/#transaction-start>
    fn dispatch_start_transaction(&mut self, id: IdbStateId) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: start dispatch for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            !tx.started && !tx.starting && !tx.finished && !tx.aborted,
            "TypeOK: transaction {} cannot start (started={}, starting={}, finished={}, aborted={})",
            trace_state_id(id),
            tx.started,
            tx.starting,
            tx.finished,
            tx.aborted
        );
        // When an implementation is able to enforce the constraints for the transaction’s scope and mode, defined below, the implementation must queue a database task to start the transaction asynchronously.
        tx.starting = true;
        let path = sqlite::database_path(&self.root, &tx.database_key.0, &tx.database_key.1);
        let name = tx.database_key.1.clone();
        let mode = tx.mode;
        let durability = tx.durability;
        self.pool.submit(DatabaseJob::StartTransaction {
            transaction: id,
            path,
            name,
            mode,
            durability,
        });
    }

    /// Continues transaction-start (<https://w3c.github.io/IndexedDB/#transaction-start>) after the StartTransaction job opens the SQLite connection.
    fn complete_transaction_started(
        &mut self,
        id: IdbStateId,
        result: Result<Box<Connection>, IdbError>,
    ) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: start completion for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            tx.starting,
            "TypeOK: start completion for transaction {} without a start job in flight",
            trace_state_id(id)
        );
        tx.starting = false;
        match result {
            Ok(connection) => {
                tx.sqlite = Some(*connection);
                tx.started = true;
                if !tx.aborted && tx.abort_requested.is_none() {
                    verification::tla_log!(
                        self.tracer, -> "IndexedDB",
                        "StartATransaction",
                        trace_state_id(id)
                    );
                }
            }
            Err(error) => {
                log::error!("failed to start IndexedDB transaction: {}", error.message);
                if tx.abort_requested.is_none() {
                    tx.abort_requested = Some(Some(error));
                    tx.aborted = true;
                }
            }
        }
    }

    /// Starts the worker job performing the operation of step 5.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>.
    fn dispatch_execute_request(&mut self, id: IdbStateId, request: IdbStateId) {
        let Some(operation) = self.pending_operations.remove(&request) else {
            panic!(
                "TypeOK: transaction {} queued request {} without an operation",
                trace_state_id(id),
                trace_state_id(request)
            );
        };
        let Some(request_state) = self.requests.get(&request) else {
            panic!(
                "RequestObjectsAgree: request {} has an operation but no request state",
                trace_state_id(request)
            );
        };
        let source = request_state.source.clone();
        let cursor = match &operation {
            IdbOperation::DeleteCursorRecord { cursor_request }
            | IdbOperation::UpdateCursorRecord { cursor_request, .. } => self
                .requests
                .get(&IdbStateId::new(request.factory, *cursor_request))
                .and_then(|state| state.cursor.clone()),
            _ => request_state.cursor.clone(),
        };
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: execute request dispatch for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            tx.started && !tx.job_in_flight && !tx.aborted,
            "TypeOK: transaction {} cannot execute a request (started={}, job_in_flight={}, aborted={})",
            trace_state_id(id),
            tx.started,
            tx.job_in_flight,
            tx.aborted
        );
        let Some(connection) = tx.sqlite.take() else {
            panic!(
                "TypeOK: started transaction {} has no SQLite connection to execute a request",
                trace_state_id(id)
            );
        };
        tx.job_in_flight = true;
        // Step 5.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Wait until request is the first item in transaction’s request list that is not processed.
        // Note: advance_transactions checked that request is at the front of pending_requests before dispatching it.
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "DispatchExecuteRequest",
            trace_state_id(id),
            trace_state_id(request)
        );
        self.pool.submit(DatabaseJob::ExecuteRequest {
            transaction: id,
            request,
            connection: Box::new(connection),
            source,
            operation: Box::new(operation),
            cursor: cursor.map(Box::new),
        });
    }

    /// <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>
    fn complete_request_executed(
        &mut self,
        transaction: IdbStateId,
        request: IdbStateId,
        connection: Option<Box<Connection>>,
        result: Result<OperationOutcome, IdbError>,
    ) {
        // Step 1: Let transaction be the transaction associated with source.
        // Step 2: Assert: transaction’s state is active.
        // Step 3: If request was not given, let request be a new request with source as source.
        // Step 4: Add request to the end of transaction’s request list.
        // Note: steps 1-4 ran in content in asynchronously_execute_request before the ExecuteRequest message.
        let Some(connection) = connection else {
            let error = match result {
                Err(error) => error,
                Ok(_) => IdbError::new("UnknownError", "the database connection was lost"),
            };
            let Some(tx) = self.transactions.get_mut(&transaction) else {
                panic!(
                    "TypeOK: request completion for unknown transaction {}",
                    trace_state_id(transaction)
                );
            };
            assert!(
                tx.job_in_flight,
                "TypeOK: request completion for transaction {} without a job in flight",
                trace_state_id(transaction)
            );
            tx.job_in_flight = false;
            self.request_abort(transaction, Some(error));
            return;
        };
        let Some(tx) = self.transactions.get_mut(&transaction) else {
            panic!(
                "TypeOK: request completion for unknown transaction {}",
                trace_state_id(transaction)
            );
        };
        assert!(
            tx.job_in_flight,
            "TypeOK: request completion for transaction {} without a job in flight",
            trace_state_id(transaction)
        );
        tx.sqlite = Some(*connection);
        tx.job_in_flight = false;
        if tx.abort_requested.is_some() || tx.aborted {
            return;
        }
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "ExecuteRequest",
            trace_state_id(transaction)
        );
        let Some(tx) = self.transactions.get_mut(&transaction) else {
            panic!(
                "TypeOK: transaction {} disappeared while completing a request",
                trace_state_id(transaction)
            );
        };
        // Step 5.1: Wait until request is the first item in transaction’s request list that is not processed.
        assert_eq!(
            tx.pending_requests.front().copied(),
            Some(request),
            "request {} is not the first unprocessed request of transaction {}",
            trace_state_id(request),
            trace_state_id(transaction)
        );
        tx.pending_requests.pop_front();
        assert!(
            matches!(tx.work_queue.front(), Some(TransactionWork::Request(r)) if *r == request),
            "TypeOK: transaction {} work queue does not start with request {}",
            trace_state_id(transaction),
            trace_state_id(request)
        );
        tx.work_queue.pop_front();
        let Some(request_state) = self.requests.get(&request) else {
            panic!(
                "RequestObjectsAgree: completed request {} has no request state",
                trace_state_id(request)
            );
        };
        let reply = request_state.reply.clone();
        match result {
            Ok(outcome) => {
                // Step 5.2: Let result be the result of performing operation.
                // Note: The operation ran on a database worker thread.
                // Step 5.5: Set request’s processed flag to true.
                if let Some(cursor) = outcome.cursor {
                    let Some(state) = self.requests.get_mut(&request) else {
                        panic!(
                            "RequestObjectsAgree: completed request {} disappeared",
                            trace_state_id(request)
                        );
                    };
                    state.cursor = Some(cursor);
                }
                // Step 5.6: Queue a database task to run these steps:
                // Note: Steps 5.6.1-5.6.4 run in content in handle_request_success.
                self.send_task(
                    &reply,
                    IdbTask::RequestSuccess {
                        request: request.local,
                        result: outcome.result,
                    },
                );
            }
            Err(error) => {
                // Step 5.3: If result is an error and transaction’s state is committing, then run abort a transaction with transaction and result, and terminate these steps.
                let committing = self
                    .transactions
                    .get(&transaction)
                    .is_some_and(|tx| tx.commit_requested);
                if committing {
                    self.request_abort(transaction, Some(error));
                } else {
                    // Step 5.4: If result is an error, then revert all changes made by operation.
                    // Note: The database worker rolled the request's SAVEPOINT back to revert its changes.
                    // Step 5.5: Set request’s processed flag to true.
                    // Step 5.6: Queue a database task to run these steps:
                    // Note: Steps 5.6.1-5.6.4 run in content in handle_request_error.
                    self.send_task(
                        &reply,
                        IdbTask::RequestError {
                            request: request.local,
                            error,
                        },
                    );
                }
            }
        }
    }

    /// Starts the SQLite schema-change job for the upgrade transaction methods.
    fn dispatch_schema_change(&mut self, id: IdbStateId) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: schema change dispatch for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            tx.started && !tx.job_in_flight && !tx.aborted,
            "TypeOK: transaction {} cannot apply a schema change (started={}, job_in_flight={}, aborted={})",
            trace_state_id(id),
            tx.started,
            tx.job_in_flight,
            tx.aborted
        );
        let Some(TransactionWork::SchemaChange(change)) = tx.work_queue.front().cloned() else {
            panic!(
                "TypeOK: transaction {} has no schema change at the front of its work queue",
                trace_state_id(id)
            );
        };
        let Some(connection) = tx.sqlite.take() else {
            panic!(
                "TypeOK: started transaction {} has no SQLite connection for a schema change",
                trace_state_id(id)
            );
        };
        tx.job_in_flight = true;
        self.pool.submit(DatabaseJob::ApplySchemaChange {
            transaction: id,
            connection: Box::new(connection),
            change: Box::new(change),
        });
    }

    /// Continues the upgrade transaction after the schema-change job updates SQLite and the transaction scope.
    fn complete_schema_changed(
        &mut self,
        transaction: IdbStateId,
        connection: Option<Box<Connection>>,
        result: Result<(), IdbError>,
    ) {
        let Some(connection) = connection else {
            let error = match result {
                Err(error) => error,
                Ok(_) => IdbError::new("UnknownError", "the database connection was lost"),
            };
            let Some(tx) = self.transactions.get_mut(&transaction) else {
                panic!(
                    "TypeOK: schema change completion for unknown transaction {}",
                    trace_state_id(transaction)
                );
            };
            assert!(
                tx.job_in_flight,
                "TypeOK: schema change completion for transaction {} without a job in flight",
                trace_state_id(transaction)
            );
            tx.job_in_flight = false;
            self.request_abort(transaction, Some(error));
            return;
        };
        let Some(tx) = self.transactions.get_mut(&transaction) else {
            panic!(
                "TypeOK: schema change completion for unknown transaction {}",
                trace_state_id(transaction)
            );
        };
        assert!(
            tx.job_in_flight,
            "TypeOK: schema change completion for transaction {} without a job in flight",
            trace_state_id(transaction)
        );
        tx.sqlite = Some(*connection);
        tx.job_in_flight = false;
        if tx.abort_requested.is_some() || tx.aborted {
            return;
        }
        assert!(
            matches!(
                tx.work_queue.front(),
                Some(TransactionWork::SchemaChange(_))
            ),
            "TypeOK: transaction {} has no schema change at the front of its work queue on completion",
            trace_state_id(transaction)
        );
        let work = tx.work_queue.pop_front();
        match result {
            Ok(()) => {
                if let Some(TransactionWork::SchemaChange(change)) = work {
                    match change {
                        SchemaChange::CreateObjectStore { name, .. } => {
                            if !tx.scope.contains(&name) {
                                tx.scope.push(name);
                            }
                        }
                        SchemaChange::DeleteObjectStore { name } => {
                            tx.scope.retain(|store| store != &name);
                        }
                        SchemaChange::RenameObjectStore { old_name, new_name } => {
                            if let Some(name) = tx.scope.iter_mut().find(|name| **name == old_name)
                            {
                                *name = new_name;
                            }
                            tx.scope.sort();
                        }
                        SchemaChange::CreateIndex { .. }
                        | SchemaChange::DeleteIndex { .. }
                        | SchemaChange::RenameIndex { .. } => {}
                    }
                }
            }
            Err(error) => {
                self.request_abort(transaction, Some(error));
            }
        }
    }

    /// <https://w3c.github.io/IndexedDB/#commit-a-transaction>
    fn dispatch_commit(&mut self, id: IdbStateId) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: commit dispatch for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            !tx.finished && tx.commit_requested && !tx.job_in_flight,
            "TypeOK: transaction {} cannot dispatch commit (finished={}, commit_requested={}, job_in_flight={})",
            trace_state_id(id),
            tx.finished,
            tx.commit_requested,
            tx.job_in_flight
        );
        // Step 1: Set transaction’s state to committing.
        // Note: Content already set the script-side state and sent the commit message; the parallel side records commit_requested.
        // Step 2: Run the following steps in parallel:
        // Step 2.1: Wait until every item in transaction’s request list is processed.
        // Note: dispatch_commit is called only when pending_requests and work_queue are empty.
        // Step 2.2: If transaction’s state is no longer committing, then terminate these steps.
        // Step 2.3: Attempt to write any outstanding changes made by transaction to the database, considering transaction’s durability hint.
        // Step 2.4: If an error occurs while writing the changes to the database, then run abort a transaction with transaction and an appropriate type for the error, for example a QuotaExceededError or an "UnknownError" DOMException, and terminate these steps.
        // Step 2.5: Queue a database task to run these steps:
        // Note: Steps 2.3-2.5 complete in the worker job and in complete_transaction_committed; step 2.5's task runs in content handle_transaction_complete.
        let Some(connection) = tx.sqlite.take() else {
            panic!(
                "TypeOK: started transaction {} has no SQLite connection to commit",
                trace_state_id(id)
            );
        };
        tx.job_in_flight = true;
        let upgrade_path = if tx.mode == IdbTransactionMode::Versionchange {
            Some(sqlite::database_path(
                &self.root,
                &tx.database_key.0,
                &tx.database_key.1,
            ))
        } else {
            None
        };
        self.pool.submit(DatabaseJob::CommitTransaction {
            transaction: id,
            connection: Some(Box::new(connection)),
            upgrade_path,
        });
    }

    /// Continuation of commit a transaction step 2 after the worker job writes the commit (<https://w3c.github.io/IndexedDB/#commit-a-transaction>).
    fn complete_transaction_committed(
        &mut self,
        transaction: IdbStateId,
        connection: Option<Box<Connection>>,
        result: Result<Option<IdbDatabaseDescription>, String>,
    ) {
        let Some(tx) = self.transactions.get(&transaction) else {
            panic!(
                "TypeOK: commit completion for unknown transaction {}",
                trace_state_id(transaction)
            );
        };
        assert!(
            tx.job_in_flight,
            "TypeOK: commit completion for transaction {} without a job in flight",
            trace_state_id(transaction)
        );
        match result {
            Ok(description) => {
                // Step 1 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Set transaction’s state to committing.
                // Step 2 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Run the following steps in parallel:
                // Step 2.1 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Wait until every item in transaction’s request list is processed.
                // Step 2.2 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: If transaction’s state is no longer committing, then terminate these steps.
                // Note: Steps 1-2.2 ran in content and dispatch_commit.
                // Step 2.3 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Attempt to write any outstanding changes made by transaction to the database, considering transaction’s durability hint.
                // Note: The database worker executed COMMIT.
                let aborted = self
                    .transactions
                    .get(&transaction)
                    .is_some_and(|tx| tx.aborted || tx.abort_requested.is_some());
                if !aborted {
                    verification::tla_log!(
                        self.tracer, -> "IndexedDB",
                        "WriteOutstandingChanges",
                        trace_state_id(transaction)
                    );
                }
                let reply = self
                    .transactions
                    .get(&transaction)
                    .map(|tx| tx.reply.clone());
                let forced = self
                    .transactions
                    .get(&transaction)
                    .and_then(|tx| self.connections.get(&tx.connection))
                    .is_some_and(|connection| connection.forced);
                let Some(tx) = self.transactions.get_mut(&transaction) else {
                    panic!(
                        "TypeOK: transaction {} disappeared while completing commit",
                        trace_state_id(transaction)
                    );
                };
                tx.job_in_flight = false;
                tx.changes_written = true;
                tx.committed_description = description.clone();
                tx.sqlite = None;
                if forced {
                    self.finish_transaction(transaction, false, true, description);
                    return;
                }
                // Step 2.5 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Queue a database task to run these steps:
                // Note: Steps 2.5.1-2.5.4 run in content in handle_transaction_complete.
                if let Some(reply) = reply {
                    self.send_task(
                        &reply,
                        IdbTask::TransactionComplete {
                            transaction: transaction.local,
                        },
                    );
                }
            }
            Err(error) => {
                log::error!("failed to commit IndexedDB transaction: {error}");
                // Step 2.4 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: If an error occurs while writing the changes to the database, then run abort a transaction with transaction and an appropriate type for the error, for example a QuotaExceededError or an "UnknownError" DOMException, and terminate these steps.
                let aborted = self
                    .transactions
                    .get(&transaction)
                    .is_some_and(|tx| tx.aborted || tx.abort_requested.is_some());
                if !aborted {
                    verification::tla_log!(
                        self.tracer, -> "IndexedDB",
                        "WriteOutstandingChanges",
                        trace_state_id(transaction)
                    );
                }
                let Some(tx) = self.transactions.get_mut(&transaction) else {
                    panic!(
                        "TypeOK: transaction {} disappeared while handling commit error",
                        trace_state_id(transaction)
                    );
                };
                tx.job_in_flight = false;
                if let Some(connection) = connection {
                    tx.sqlite = Some(*connection);
                }
                self.request_abort(
                    transaction,
                    Some(IdbError::new(
                        "UnknownError",
                        "the transaction could not be committed",
                    )),
                );
            }
        }
    }

    /// <https://w3c.github.io/IndexedDB/#abort-a-transaction>
    fn request_abort(&mut self, id: IdbStateId, error: Option<IdbError>) {
        // Note: a forced close or a parallel abort can finish a transaction before
        // a late abort message arrives; finished slots remain in the model, so
        // no transaction is present here in that case.
        let Some(tx) = self.transactions.get_mut(&id) else {
            return;
        };
        // Step 1: If transaction’s state is finished, abort these steps.
        if tx.finished || tx.aborted {
            return;
        }
        // Note: The abort job rolls the transaction back (step 2); steps 3-5 run in content in handle_transaction_abort_finalize when content did not already run them, and steps 6-7 run as the queued tasks of send_abort_tasks.
        tx.aborted = true;
        tx.abort_requested = Some(error);
        tx.work_queue.clear();
        tx.pending_requests.clear();
    }

    /// Queues the task of step 6 and the task of step 7 of <https://w3c.github.io/IndexedDB/#abort-a-transaction> on the transaction's event loop.
    fn send_abort_tasks(
        &mut self,
        id: IdbStateId,
        reply: &IdbReplyTarget,
        description: Option<IdbDatabaseDescription>,
        error: Option<IdbError>,
        finalize: bool,
    ) {
        if finalize {
            self.send_task(
                reply,
                IdbTask::TransactionAbortFinalize {
                    transaction: id.local,
                    description,
                    error,
                },
            );
        }
        let requests = self
            .transactions
            .get(&id)
            .map(|tx| tx.request_list.clone())
            .unwrap_or_default();
        // Step 6 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: For each request of transaction’s request list, abort the steps to asynchronously execute a request for request, set request’s processed flag to true, and queue a database task to run these steps:
        let mut seen = HashSet::new();
        let mut unique_requests: Vec<IdbStateId> = requests
            .into_iter()
            .rev()
            .filter(|request| seen.insert(*request))
            .collect();
        unique_requests.reverse();
        for request in unique_requests {
            self.send_task(
                reply,
                IdbTask::AbortRequest {
                    request: request.local,
                },
            );
        }
        // Step 7 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Queue a database task to run these steps:
        self.send_task(
            reply,
            IdbTask::TransactionAborted {
                transaction: id.local,
            },
        );
    }

    /// Dispatches the worker job that rolls back the aborted transaction (<https://w3c.github.io/IndexedDB/#abort-a-transaction> step 2).
    fn dispatch_abort(&mut self, id: IdbStateId) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: abort dispatch for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            !tx.finished && tx.aborted && !tx.job_in_flight,
            "TypeOK: transaction {} cannot dispatch abort (finished={}, aborted={}, job_in_flight={})",
            trace_state_id(id),
            tx.finished,
            tx.aborted,
            tx.job_in_flight
        );
        let Some(abort_requested) = tx.abort_requested.take() else {
            panic!(
                "TypeOK: aborted transaction {} has no requested abort",
                trace_state_id(id)
            );
        };
        if let Some(connection) = tx.sqlite.take() {
            tx.job_in_flight = true;
            tx.abort_requested = Some(abort_requested);
            let upgrade_path = if tx.mode == IdbTransactionMode::Versionchange {
                Some(sqlite::database_path(
                    &self.root,
                    &tx.database_key.0,
                    &tx.database_key.1,
                ))
            } else {
                None
            };
            self.pool.submit(DatabaseJob::AbortTransaction {
                transaction: id,
                connection: Some(Box::new(connection)),
                upgrade_path,
            });
            return;
        }
        let finalize = !tx.finalized_on_content;
        let reply = tx.reply.clone();
        tx.abort_requested = None;
        self.send_abort_tasks(id, &reply, None, abort_requested, finalize);
        self.finish_transaction(id, false, false, None);
    }

    /// Continues abort a transaction after the rollback job completes (<https://w3c.github.io/IndexedDB/#abort-a-transaction> steps 6-7).
    fn complete_transaction_aborted(
        &mut self,
        transaction: IdbStateId,
        description: Option<IdbDatabaseDescription>,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            log::error!("IndexedDB abort rollback failed: {error}");
        }
        let Some(tx) = self.transactions.get_mut(&transaction) else {
            panic!(
                "TypeOK: abort completion for unknown transaction {}",
                trace_state_id(transaction)
            );
        };
        assert!(
            tx.job_in_flight,
            "TypeOK: abort completion for transaction {} without a job in flight",
            trace_state_id(transaction)
        );
        tx.job_in_flight = false;
        tx.sqlite = None;
        let abort_error = tx.abort_requested.take().flatten();
        let finalize = !tx.finalized_on_content;
        let reply = tx.reply.clone();
        // Step 6 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: For each request of transaction’s request list, abort the steps to asynchronously execute a request for request, set request’s processed flag to true, and queue a database task to run these steps:
        // Step 7 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Queue a database task to run these steps:
        // Note: steps 6.1-6.4 run in content in handle_abort_request; steps 7.1-7.3 run in content in handle_transaction_aborted.
        self.send_abort_tasks(
            transaction,
            &reply,
            description.clone(),
            abort_error,
            finalize,
        );
        self.finish_transaction(transaction, false, false, description);
    }

    /// Releases the transaction after content reports its complete event of step 2.5.3 of <https://w3c.github.io/IndexedDB/#commit-a-transaction> was dispatched.
    fn complete_transaction_committed_message(&mut self, id: IdbStateId) {
        // Note: a forced close finishes a committed transaction before content
        // sends its complete-event message; the finished slot remains in the
        // model.
        let Some(tx) = self.transactions.get(&id) else {
            return;
        };
        assert!(
            tx.changes_written,
            "CommitIsSent: complete event reported for transaction {} before its changes were written",
            trace_state_id(id)
        );
        let description = tx.committed_description.clone();
        self.finish_transaction(id, false, true, description);
    }

    /// Completes a transaction and resumes the waiting open request of an upgrade transaction (<https://w3c.github.io/IndexedDB/#upgrade-a-database> step 11).
    fn finish_transaction(
        &mut self,
        id: IdbStateId,
        send_complete_task: bool,
        committed: bool,
        description: Option<IdbDatabaseDescription>,
    ) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            panic!(
                "TypeOK: finish for unknown transaction {}",
                trace_state_id(id)
            );
        };
        assert!(
            !tx.finished,
            "TypeOK: transaction {} finished twice",
            trace_state_id(id)
        );
        tx.finished = true;
        let connection_id = tx.connection;
        let is_upgrade = tx.mode == IdbTransactionMode::Versionchange;
        let reply = tx.reply.clone();
        let owned_requests = std::mem::take(&mut tx.owned_requests);
        if send_complete_task {
            self.send_task(
                &reply,
                IdbTask::TransactionComplete {
                    transaction: id.local,
                },
            );
        }
        if is_upgrade {
            let Some(open_id) = self
                .open_requests
                .iter()
                .find(|(_, request)| request.upgrade_transaction == Some(id))
                .map(|(open_id, _)| *open_id)
            else {
                panic!(
                    "UpgradeTransactionIsLive: upgrade transaction {} has no open request",
                    trace_state_id(id)
                );
            };
            self.wait_for_upgrade_transaction_to_finish(
                open_id,
                connection_id,
                committed,
                description,
            );
        }
        for request in owned_requests {
            self.requests.remove(&request);
            self.pending_operations.remove(&request);
            self.pending_copy_requests.remove(&request);
        }
        self.transactions.remove(&id);
    }

    /// Runs step 11 of <https://w3c.github.io/IndexedDB/#upgrade-a-database> and resumes the waiting open request with steps 10.7, 10.8 and 11 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>.
    fn wait_for_upgrade_transaction_to_finish(
        &mut self,
        open_id: IdbStateId,
        connection_id: IdbStateId,
        committed: bool,
        description: Option<IdbDatabaseDescription>,
    ) {
        // Step 11 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Wait for transaction to finish.
        verification::tla_log!(
            self.tracer, -> "IndexedDB",
            "WaitForUpgradeTransactionToFinish",
            trace_state_id(open_id)
        );
        let Some(open_request) = self.open_requests.get(&open_id) else {
            panic!(
                "UpgradeTransactionIsLive: open request {} disappeared while waiting for its upgrade transaction",
                trace_state_id(open_id)
            );
        };
        let Some(connection) = self.connections.get(&connection_id) else {
            panic!(
                "ClosedConnectionHasNoLiveTransaction: upgrade connection {} disappeared while waiting for its transaction",
                trace_state_id(connection_id)
            );
        };
        let close_pending = connection.close_pending;
        // Step 10.7 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: If connection was closed, return a newly created "AbortError" DOMException and abort these steps.
        if close_pending {
            self.finish_open_with_error(
                open_id,
                IdbError::new("AbortError", "the connection was closed"),
            );
            return;
        }
        // Step 10.8 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: If request’s error is set, run the steps to close a database connection with connection, return a newly created "AbortError" DOMException and abort these steps.
        // Note: the upgrade transaction aborted exactly when the parallel side did not commit it, which is the request error step 10.8 tests.
        if !committed {
            if let Some(connection) = self.connections.get_mut(&connection_id) {
                connection.close_pending = true;
            }
            self.finish_open_with_error(
                open_id,
                IdbError::new("AbortError", "the upgrade transaction was aborted"),
            );
            return;
        }
        // Step 11 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Return connection.
        // Note: finish_open_success queues the step 5.3.2 task that fires success at the open request; the error paths above queue the step 5.3.1 task.
        let description = description.unwrap_or(IdbDatabaseDescription {
            version: open_request.target_version,
            stores: Vec::new(),
        });
        self.finish_open_success(open_id, description);
    }

    /// Force-closes every connection and open request owned by a destroyed event loop using <https://w3c.github.io/IndexedDB/#close-a-database-connection>.
    fn force_close_event_loop_connections(&mut self, env: EventLoopId) {
        let mut ids: HashSet<IdbStateId> = self
            .connections
            .iter()
            .filter(|(_, state)| state.env == env)
            .map(|(id, _)| *id)
            .collect();
        for (id, request) in &self.open_requests {
            if request.env == env {
                ids.insert(*id);
            }
        }
        let mut ids: Vec<IdbStateId> = ids.into_iter().collect();
        ids.sort_unstable();
        for id in ids {
            self.force_close_a_database_connection(id);
        }
    }

    /// Force-closes a connection owned by a destroyed event loop using the forced flag of <https://w3c.github.io/IndexedDB/#close-a-database-connection>.
    fn force_close_a_database_connection(&mut self, id: IdbStateId) {
        let connection = self.connections.get(&id).cloned();
        let is_open = connection.as_ref().is_some_and(|state| !state.forced);
        if is_open {
            // Step 1 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>: Set connection’s close pending flag to true.
            // Step 2 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>: If the forced flag is true, then for each transaction created using connection run abort a transaction with transaction and a newly created "AbortError" DOMException.
            // Step 3 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>: Wait for all transactions created using connection to complete. Once they are complete, connection is closed.
            // Step 4 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>: If the forced flag is true, then fire an event named close at connection.
            verification::tla_log!(
                self.tracer, -> "IndexedDB",
                "ForceCloseADatabaseConnection",
                trace_state_id(id)
            );
            let Some(state) = self.connections.get_mut(&id) else {
                panic!(
                    "ClosedConnectionHasNoLiveTransaction: connection {} disappeared during forced close",
                    trace_state_id(id)
                );
            };
            state.close_pending = true;
            state.forced = true;
            if let Some(request) = self.open_requests.get_mut(&id) {
                request.reply = None;
            }
            for request in self.open_requests.values_mut() {
                request.awaiting_events_from.remove(&id);
            }
            let live_transactions: Vec<IdbStateId> = self
                .transactions
                .values()
                .filter(|tx| tx.connection == id && !tx.finished)
                .map(|tx| tx.id)
                .collect();
            for transaction in live_transactions {
                let changes_written = self
                    .transactions
                    .get(&transaction)
                    .is_some_and(|tx| tx.changes_written);
                if changes_written {
                    let description = self
                        .transactions
                        .get(&transaction)
                        .and_then(|tx| tx.committed_description.clone());
                    self.finish_transaction(transaction, false, true, description);
                } else {
                    self.request_abort(
                        transaction,
                        Some(IdbError::new("AbortError", "the connection was closed")),
                    );
                }
            }
            return;
        }
        if let Some(request) = self.open_requests.get_mut(&id) {
            request.reply = None;
        }
    }
}
