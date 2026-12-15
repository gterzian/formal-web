//! The parallel state of the Indexed Database standard and its database
//! operations in the network process.
//!
//! <https://w3c.github.io/IndexedDB/#constructs>
//! <https://w3c.github.io/IndexedDB/#database-operations>

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use ipc_messages::content::{Command, EventLoopId};
use ipc_messages::indexeddb::{
    IdbCursorData, IdbCursorDirection, IdbDatabaseDescription, IdbError, IdbKey, IdbKeyPath,
    IdbKeyRange, IdbName, IdbOperation, IdbReplyTarget, IdbRequestResult, IdbSource, IdbTask,
    IdbTransactionDurability, IdbTransactionMode, IdbValue, Request,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use rusqlite::Connection;
use verification::TLATracer;

use super::key::{
    ExtractKeyPathResult, compare_keys, extract_key_for_key_path, extract_key_path_result,
    inject_key_into_record,
};
use super::storage::{self as store, IndexCursorPosition};

const MAX_VERSION: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenKind {
    Open,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenStep {
    Queued,
    AwaitingEvents,
    AwaitingClose,
    Upgrading,
    Done,
}

struct OpenRequest {
    kind: OpenKind,
    env: EventLoopId,
    storage_key: String,
    name: IdbName,
    version: Option<u64>,
    reply: IdbReplyTarget,
    step: OpenStep,
    awaiting_events_from: HashSet<u64>,
    upgrade_transaction: Option<u64>,
    processed: bool,
    target_version: u64,
    old_version: u64,
}

struct ConnectionState {
    used: bool,
    storage_key: String,
    name: IdbName,
    close_pending: bool,
    closed: bool,
    forced: bool,
    reply: IdbReplyTarget,
}

struct TransactionState {
    id: u64,
    order: u64,
    connection: u64,
    mode: IdbTransactionMode,
    scope: Vec<IdbName>,
    durability: IdbTransactionDurability,
    started: bool,
    commit_requested: bool,
    finished: bool,
    aborted: bool,
    changes_written: bool,
    pending_requests: VecDeque<u64>,
    reply: IdbReplyTarget,
    database_key: (String, IdbName),
    sqlite: Option<Connection>,
    savepoint_counter: u64,
}

#[derive(Clone)]
enum CursorSearch {
    KeyInclusive(IdbKey),
    PairInclusive(IdbKey, IdbKey),
}

#[derive(Clone)]
struct CursorState {
    source: IdbSource,
    range: Option<IdbKeyRange>,
    direction: IdbCursorDirection,
    key_only: bool,
    current: Option<IdbCursorData>,
}

struct RequestState {
    source: IdbSource,
    reply: IdbReplyTarget,
    cursor: Option<CursorState>,
}

pub(crate) struct IndexedDbManager {
    root: PathBuf,
    open_requests: HashMap<u64, OpenRequest>,
    connection_queues: HashMap<(String, IdbName), VecDeque<u64>>,
    connections: HashMap<u64, ConnectionState>,
    transactions: HashMap<u64, TransactionState>,
    requests: HashMap<u64, RequestState>,
    pending_operations: HashMap<u64, IdbOperation>,
    next_transaction_order: u64,
    tracer: TLATracer,
}

impl IndexedDbManager {
    pub(crate) fn new(root: PathBuf, tracer: TLATracer) -> Self {
        Self {
            root,
            open_requests: HashMap::new(),
            connection_queues: HashMap::new(),
            connections: HashMap::new(),
            transactions: HashMap::new(),
            requests: HashMap::new(),
            pending_operations: HashMap::new(),
            next_transaction_order: 0,
            tracer,
        }
    }

    pub(crate) fn set_tracer(&mut self, tracer: TLATracer) {
        self.tracer = tracer;
    }

    fn trace_event(&mut self, event: &str, args: Vec<String>) {
        self.tracer
            .log_with_location(Some("IndexedDB"), event, args, file!(), line!());
    }

    fn database_path(&self, storage_key: &str, name: &IdbName) -> PathBuf {
        store::database_path(&self.root, storage_key, name)
    }

    fn send_task(&self, reply: &IdbReplyTarget, task: IdbTask) {
        if let Err(error) = reply.content_command_sender.send(Command::IndexedDbTask {
            document_id: reply.document_id,
            task,
        }) {
            log::error!("failed to send IndexedDB task to content: {error}");
        }
    }

    pub(crate) fn handle_request(&mut self, request: Request) {
        self.trace_event("ProcessParallelQueue", Vec::new());
        match request {
            Request::Open {
                reply,
                open_request,
                env,
                storage_key,
                name,
                version,
            } => {
                let request = OpenRequest {
                    kind: OpenKind::Open,
                    env,
                    storage_key: storage_key.clone(),
                    name: name.clone(),
                    version,
                    reply,
                    step: OpenStep::Queued,
                    awaiting_events_from: HashSet::new(),
                    upgrade_transaction: None,
                    processed: false,
                    target_version: 0,
                    old_version: 0,
                };
                self.open_requests.insert(open_request, request);
                self.connection_queues
                    .entry((storage_key, name))
                    .or_default()
                    .push_back(open_request);
                self.drive();
            }
            Request::DeleteDatabase {
                reply,
                open_request,
                env,
                storage_key,
                name,
            } => {
                let request = OpenRequest {
                    kind: OpenKind::Delete,
                    env,
                    storage_key: storage_key.clone(),
                    name: name.clone(),
                    version: None,
                    reply,
                    step: OpenStep::Queued,
                    awaiting_events_from: HashSet::new(),
                    upgrade_transaction: None,
                    processed: false,
                    target_version: 0,
                    old_version: 0,
                };
                self.open_requests.insert(open_request, request);
                self.connection_queues
                    .entry((storage_key, name))
                    .or_default()
                    .push_back(open_request);
                self.drive();
            }
            Request::Databases {
                reply,
                promise,
                env,
                storage_key,
            } => {
                let _ = (promise, env);
                let result = store::list_databases(&self.root, &storage_key).map_err(|error| {
                    log::error!("failed to list IndexedDB databases: {error}");
                    IdbError::new("UnknownError", &error)
                });
                self.send_task(&reply, IdbTask::SettleDatabases { promise, result });
            }
            Request::CloseDatabase { reply, connection } => {
                let _ = reply;
                if let Some(state) = self.connections.get_mut(&connection)
                    && state.used
                    && !state.closed
                {
                    state.close_pending = true;
                }
                self.drive();
            }
            Request::CreateTransaction {
                reply,
                transaction,
                connection,
                mode,
                scope,
                durability,
            } => {
                let Some(connection_state) = self.connections.get(&connection) else {
                    return;
                };
                let database_key = (
                    connection_state.storage_key.clone(),
                    connection_state.name.clone(),
                );
                let order = self.next_transaction_order;
                self.next_transaction_order += 1;
                let state = TransactionState {
                    id: transaction,
                    order,
                    connection,
                    mode,
                    scope,
                    durability,
                    started: false,
                    commit_requested: false,
                    finished: false,
                    aborted: false,
                    changes_written: false,
                    pending_requests: VecDeque::new(),
                    reply,
                    database_key,
                    sqlite: None,
                    savepoint_counter: 0,
                };
                self.transactions.insert(transaction, state);
                self.drive();
            }
            Request::CreateObjectStore {
                reply,
                transaction,
                name,
                key_path,
                auto_increment,
            } => {
                let _ = reply;
                let result = self.apply_schema_change(transaction, |connection, description| {
                    store::create_object_store(connection, &name, &key_path, auto_increment)?;
                    description
                        .stores
                        .push(ipc_messages::indexeddb::IdbObjectStoreSchema {
                            name: name.clone(),
                            key_path: key_path.clone(),
                            auto_increment,
                            indexes: Vec::new(),
                        });
                    description
                        .stores
                        .sort_by(|left, right| left.name.cmp(&right.name));
                    Ok(())
                });
                if let Err(error) = result {
                    log::error!("failed to create object store: {error}");
                    self.abort_transaction(
                        transaction,
                        Some(IdbError::new("UnknownError", &error)),
                    );
                }
                if let Some(tx) = self.transactions.get_mut(&transaction)
                    && !tx.scope.contains(&name)
                {
                    tx.scope.push(name.clone());
                }
                self.drive();
            }
            Request::DeleteObjectStore {
                reply,
                transaction,
                name,
            } => {
                let _ = reply;
                let result = self.apply_schema_change(transaction, |connection, description| {
                    store::delete_object_store(connection, &name)?;
                    description.stores.retain(|store| store.name != name);
                    Ok(())
                });
                if let Err(error) = result {
                    log::error!("failed to delete object store: {error}");
                    self.abort_transaction(
                        transaction,
                        Some(IdbError::new("UnknownError", &error)),
                    );
                }
                if let Some(tx) = self.transactions.get_mut(&transaction) {
                    tx.scope.retain(|store| store != &name);
                }
                self.drive();
            }
            Request::CreateIndex {
                reply,
                transaction,
                store: store_name,
                name,
                key_path,
                unique,
                multi_entry,
            } => {
                let _ = reply;
                let build_result =
                    self.apply_schema_change(transaction, |connection, description| {
                        store::create_index(
                            connection,
                            &store_name,
                            &name,
                            &key_path,
                            unique,
                            multi_entry,
                        )?;
                        if let Some(store_schema) = description
                            .stores
                            .iter_mut()
                            .find(|schema| schema.name == store_name)
                        {
                            store_schema
                                .indexes
                                .push(ipc_messages::indexeddb::IdbIndexSchema {
                                    name: name.clone(),
                                    key_path: key_path.clone(),
                                    unique,
                                    multi_entry,
                                });
                            store_schema
                                .indexes
                                .sort_by(|left, right| left.name.cmp(&right.name));
                        }
                        Ok(())
                    });
                if let Err(error) = build_result {
                    log::error!("failed to create index: {error}");
                    self.abort_transaction(
                        transaction,
                        Some(IdbError::new(
                            "ConstraintError",
                            "the index could not be created",
                        )),
                    );
                }
                self.drive();
            }
            Request::DeleteIndex {
                reply,
                transaction,
                store: store_name,
                index: index_name,
            } => {
                let _ = reply;
                let result = self.apply_schema_change(transaction, |connection, description| {
                    store::delete_index(connection, &store_name, &index_name)?;
                    if let Some(store_schema) = description
                        .stores
                        .iter_mut()
                        .find(|schema| schema.name == store_name)
                    {
                        store_schema
                            .indexes
                            .retain(|index| index.name != index_name);
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    log::error!("failed to delete index: {error}");
                    self.abort_transaction(
                        transaction,
                        Some(IdbError::new("UnknownError", &error)),
                    );
                }
                self.drive();
            }
            Request::ExecuteRequest {
                reply,
                request,
                transaction,
                source,
                operation,
            } => {
                self.requests.entry(request).or_insert(RequestState {
                    source: source.clone(),
                    reply: reply.clone(),
                    cursor: None,
                });
                if let Some(request_state) = self.requests.get_mut(&request) {
                    request_state.source = source;
                    request_state.reply = reply;
                }
                if let Some(tx) = self.transactions.get_mut(&transaction)
                    && !tx.finished
                    && !tx.pending_requests.contains(&request)
                {
                    tx.pending_requests.push_back(request);
                }
                self.pending_operations.insert(request, operation);
                self.drive();
            }
            Request::CommitTransaction { reply, transaction } => {
                let _ = reply;
                if let Some(tx) = self.transactions.get_mut(&transaction)
                    && !tx.finished
                {
                    tx.commit_requested = true;
                }
                self.drive();
            }
            Request::AbortTransaction { reply, transaction } => {
                let _ = reply;
                self.abort_transaction(
                    transaction,
                    Some(IdbError::new(
                        "ConstraintError",
                        "the index could not be created",
                    )),
                );
                self.drive();
            }
            Request::VersionChangeDispatched {
                reply,
                open_request,
                connection,
            } => {
                let _ = reply;
                if let Some(request) = self.open_requests.get_mut(&open_request) {
                    request.awaiting_events_from.remove(&connection);
                }
                self.drive();
            }
        }
    }

    fn apply_schema_change(
        &mut self,
        transaction: u64,
        apply: impl FnOnce(&Connection, &mut IdbDatabaseDescription) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(tx) = self.transactions.get_mut(&transaction) else {
            return Ok(());
        };
        if tx.finished || tx.aborted {
            return Ok(());
        }
        let Some(connection) = tx.sqlite.as_ref() else {
            return Ok(());
        };
        // The description includes the uncommitted schema changes on this
        // transaction's connection, so load it from there.
        let mut description = store::load_database_description(connection)?;
        apply(connection, &mut description)?;
        Ok(())
    }

    fn open_connections_to(
        &self,
        storage_key: &str,
        name: &IdbName,
        except: Option<u64>,
    ) -> Vec<u64> {
        let mut connections: Vec<u64> = self
            .connections
            .iter()
            .filter(|(id, state)| {
                state.used
                    && !state.closed
                    && Some(**id) != except
                    && state.storage_key == storage_key
                    && &state.name == name
            })
            .map(|(id, _)| *id)
            .collect();
        connections.sort_unstable();
        connections
    }

    fn live_transactions_on_connection(&self, connection: u64) -> bool {
        self.transactions
            .values()
            .any(|tx| tx.connection == connection && !tx.finished)
    }

    fn drive(&mut self) {
        self.advance_connection_queues();
        self.close_ready_connections();
        self.start_and_run_transactions();
        self.advance_connection_queues();
    }

    fn advance_connection_queues(&mut self) {
        loop {
            let mut progressed = false;
            let keys: Vec<(String, IdbName)> = self.connection_queues.keys().cloned().collect();
            for key in keys {
                let Some(queue) = self.connection_queues.get(&key) else {
                    continue;
                };
                let Some(&head) = queue.front() else {
                    continue;
                };
                let Some(request) = self.open_requests.get(&head) else {
                    continue;
                };
                match request.step {
                    OpenStep::Queued => {
                        progressed |= self.begin_connection_queue_head(head);
                    }
                    OpenStep::AwaitingEvents => {
                        if self
                            .open_requests
                            .get(&head)
                            .is_some_and(|request| request.awaiting_events_from.is_empty())
                        {
                            progressed |= self.events_to_be_fired_finished(head);
                        }
                    }
                    OpenStep::AwaitingClose => {
                        progressed |= self.advance_awaiting_close(head);
                    }
                    OpenStep::Upgrading | OpenStep::Done => {}
                }
            }
            if !progressed {
                break;
            }
        }
    }

    fn begin_connection_queue_head(&mut self, id: u64) -> bool {
        let Some(kind) = self.open_requests.get(&id).map(|request| request.kind) else {
            return false;
        };
        if kind == OpenKind::Open {
            self.trace_event("OpenADatabaseConnection", vec![id.to_string()]);
        } else {
            self.trace_event("DeleteADatabase", vec![id.to_string()]);
        }
        let Some(request) = self.open_requests.get(&id) else {
            return false;
        };
        let storage_key = request.storage_key.clone();
        let name = request.name.clone();
        let path = self.database_path(&storage_key, &name);
        let current_version = if path.exists() {
            store::read_database_version(&path).unwrap_or(0)
        } else {
            0
        };
        let reply = request.reply.clone();
        match kind {
            OpenKind::Open => {
                let requested_version = request.version;
                let target_version = requested_version.unwrap_or(if current_version > 0 {
                    current_version
                } else {
                    1
                });
                if target_version == 0 || target_version > MAX_VERSION {
                    self.finish_open_with_error(id, IdbError::new("TypeError", "invalid version"));
                    return true;
                }
                if current_version > target_version {
                    self.finish_open_with_error(
                        id,
                        IdbError::new(
                            "VersionError",
                            "the requested version is lower than the existing version",
                        ),
                    );
                    return true;
                }
                if let Some(request) = self.open_requests.get_mut(&id) {
                    request.target_version = target_version;
                    request.old_version = current_version;
                }
                // Create the connection.
                self.connections.insert(
                    id,
                    ConnectionState {
                        used: true,
                        storage_key: storage_key.clone(),
                        name: name.clone(),
                        close_pending: false,
                        closed: false,
                        forced: false,
                        reply: reply.clone(),
                    },
                );
                if current_version == target_version {
                    self.finish_open_success(id);
                    return true;
                }
                // Version change: notify other open connections.
                let others = self.open_connections_to(&storage_key, &name, Some(id));
                let mut targets = HashSet::new();
                for connection in others {
                    let close_pending = self
                        .connections
                        .get(&connection)
                        .is_some_and(|state| state.close_pending);
                    if close_pending {
                        continue;
                    }
                    targets.insert(connection);
                    if let Some(state) = self.connections.get(&connection) {
                        self.send_task(
                            &state.reply.clone(),
                            IdbTask::VersionChange {
                                open_request: id,
                                connection,
                                old_version: current_version,
                                new_version: target_version,
                            },
                        );
                    }
                }
                if let Some(request) = self.open_requests.get_mut(&id) {
                    request.awaiting_events_from = targets.clone();
                    request.step = OpenStep::AwaitingEvents;
                }
                true
            }
            OpenKind::Delete => {
                if let Some(request) = self.open_requests.get_mut(&id) {
                    request.old_version = current_version;
                    request.target_version = current_version;
                }
                if current_version == 0 {
                    self.finish_delete_success(id, 0);
                    return true;
                }
                let others = self.open_connections_to(&storage_key, &name, None);
                let mut targets = HashSet::new();
                for connection in others {
                    let close_pending = self
                        .connections
                        .get(&connection)
                        .is_some_and(|state| state.close_pending);
                    if close_pending {
                        continue;
                    }
                    targets.insert(connection);
                    if let Some(state) = self.connections.get(&connection) {
                        self.send_task(
                            &state.reply.clone(),
                            IdbTask::VersionChange {
                                open_request: id,
                                connection,
                                old_version: current_version,
                                new_version: 0,
                            },
                        );
                    }
                }
                if let Some(request) = self.open_requests.get_mut(&id) {
                    request.awaiting_events_from = targets.clone();
                    request.step = OpenStep::AwaitingEvents;
                }
                true
            }
        }
    }

    fn events_to_be_fired_finished(&mut self, id: u64) -> bool {
        self.trace_event("WaitForAllEventsToBeFired", vec![id.to_string()]);
        let Some(request) = self.open_requests.get_mut(&id) else {
            return false;
        };
        request.step = OpenStep::AwaitingClose;
        let storage_key = request.storage_key.clone();
        let name = request.name.clone();
        let kind = request.kind;
        let old_version = request.old_version;
        let target_version = request.target_version;
        let reply = request.reply.clone();
        let open_env = request.env;
        let others = self.open_connections_to(&storage_key, &name, None);
        if kind == OpenKind::Open {
            let others_for_request: Vec<u64> = others
                .into_iter()
                .filter(|connection| *connection != id)
                .collect();
            if !others_for_request.is_empty() {
                // Queue blocked at the open request.
                self.send_task(
                    &reply,
                    IdbTask::Blocked {
                        open_request: id,
                        old_version,
                        new_version: target_version,
                    },
                );
            }
        } else if !others.is_empty() {
            self.send_task(
                &reply,
                IdbTask::Blocked {
                    open_request: id,
                    old_version,
                    new_version: 0,
                },
            );
        }
        let _ = open_env;
        true
    }

    fn advance_awaiting_close(&mut self, id: u64) -> bool {
        let Some(request) = self.open_requests.get(&id) else {
            return false;
        };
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
                let old_version = request.old_version;
                let path = self.database_path(&storage_key, &name);
                if let Err(error) = store::delete_database_file(&path) {
                    log::error!("failed to delete IndexedDB database: {error}");
                    self.finish_open_with_error(id, IdbError::new("UnknownError", &error));
                } else {
                    self.finish_delete_success(id, old_version);
                }
                true
            }
            OpenKind::Open => {
                let close_pending = self
                    .connections
                    .get(&id)
                    .is_some_and(|state| state.close_pending);
                if close_pending {
                    self.finish_open_with_error(
                        id,
                        IdbError::new("AbortError", "connection closed"),
                    );
                    return true;
                }
                self.upgrade_database(id)
            }
        }
    }

    fn upgrade_database(&mut self, id: u64) -> bool {
        if !self.open_requests.contains_key(&id) {
            return false;
        }
        self.trace_event("UpgradeADatabase", vec![id.to_string(), id.to_string()]);
        let Some(request) = self.open_requests.get(&id) else {
            return false;
        };
        let storage_key = request.storage_key.clone();
        let name = request.name.clone();
        let target_version = request.target_version;
        let path = self.database_path(&storage_key, &name);
        if !path.exists() {
            match store::create_database_file(&path, &name) {
                Ok(_) => {}
                Err(error) => {
                    log::error!("failed to create IndexedDB database: {error}");
                    self.finish_open_with_error(id, IdbError::new("UnknownError", &error));
                    return true;
                }
            }
        }
        let connection = match store::open_connection(&path) {
            Ok(connection) => connection,
            Err(error) => {
                log::error!("failed to open IndexedDB database: {error}");
                self.finish_open_with_error(id, IdbError::new("UnknownError", &error));
                return true;
            }
        };
        let old_description = match store::load_database_description(&connection) {
            Ok(description) => description,
            Err(error) => {
                log::error!("failed to read IndexedDB database: {error}");
                self.finish_open_with_error(id, IdbError::new("UnknownError", &error));
                return true;
            }
        };
        if let Err(error) = store::prepare_connection(
            &connection,
            IdbTransactionMode::Versionchange,
            IdbTransactionDurability::Default,
        ) {
            log::error!("failed to begin upgrade transaction: {error}");
            self.finish_open_with_error(id, IdbError::new("UnknownError", &error));
            return true;
        }
        if let Err(error) = store::set_database_version(&connection, target_version) {
            log::error!("failed to set upgrade version: {error}");
            self.finish_open_with_error(id, IdbError::new("UnknownError", &error));
            return true;
        }
        let transaction_id = id;
        let order = self.next_transaction_order;
        self.next_transaction_order += 1;
        let reply = request.reply.clone();
        let old_version = old_description.version;
        let scope: Vec<IdbName> = old_description
            .stores
            .iter()
            .map(|store| store.name.clone())
            .collect();
        let mut description = old_description.clone();
        description.version = target_version;
        self.transactions.insert(
            transaction_id,
            TransactionState {
                id: transaction_id,
                order,
                connection: id,
                mode: IdbTransactionMode::Versionchange,
                scope,
                durability: IdbTransactionDurability::Default,
                started: true,
                commit_requested: false,
                finished: false,
                aborted: false,
                changes_written: false,
                pending_requests: VecDeque::new(),
                reply: reply.clone(),
                database_key: (storage_key, name),
                sqlite: Some(connection),
                savepoint_counter: 0,
            },
        );
        if let Some(request) = self.open_requests.get_mut(&id) {
            request.step = OpenStep::Upgrading;
            request.upgrade_transaction = Some(transaction_id);
            request.processed = true;
        }
        self.send_task(
            &reply,
            IdbTask::UpgradeNeeded {
                open_request: id,
                connection: id,
                transaction: transaction_id,
                old_version,
                description,
            },
        );
        true
    }

    fn finish_open_with_error(&mut self, id: u64, error: IdbError) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            return;
        };
        let reply = request.reply.clone();
        request.step = OpenStep::Done;
        request.processed = true;
        self.remove_from_queue(id);
        if let Some(connection) = self.connections.get_mut(&id)
            && connection.used
        {
            connection.close_pending = true;
            connection.closed = true;
        }
        self.send_task(
            &reply,
            IdbTask::OpenError {
                open_request: id,
                error,
            },
        );
    }

    fn finish_open_success(&mut self, id: u64) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            return;
        };
        let reply = request.reply.clone();
        let storage_key = request.storage_key.clone();
        let name = request.name.clone();
        let version = request.target_version;
        request.step = OpenStep::Done;
        request.processed = true;
        self.remove_from_queue(id);
        let path = self.database_path(&storage_key, &name);
        let description = store::describe_database_file(&path).unwrap_or(IdbDatabaseDescription {
            version,
            stores: Vec::new(),
        });
        self.send_task(
            &reply,
            IdbTask::OpenSuccess {
                open_request: id,
                connection: id,
                description,
            },
        );
    }

    fn finish_delete_success(&mut self, id: u64, old_version: u64) {
        let Some(request) = self.open_requests.get_mut(&id) else {
            return;
        };
        let reply = request.reply.clone();
        request.step = OpenStep::Done;
        request.processed = true;
        self.remove_from_queue(id);
        self.send_task(
            &reply,
            IdbTask::DeleteSuccess {
                open_request: id,
                old_version,
            },
        );
    }

    fn remove_from_queue(&mut self, id: u64) {
        let Some(request) = self.open_requests.get(&id) else {
            return;
        };
        let key = (request.storage_key.clone(), request.name.clone());
        if let Some(queue) = self.connection_queues.get_mut(&key)
            && let Some(position) = queue.iter().position(|candidate| *candidate == id)
        {
            queue.remove(position);
        }
    }

    fn close_ready_connections(&mut self) {
        let ids: Vec<u64> = self
            .connections
            .iter()
            .filter(|(_, state)| state.used && !state.closed && state.close_pending)
            .map(|(id, _)| *id)
            .collect();
        for connection in ids {
            if self.live_transactions_on_connection(connection) {
                continue;
            }
            let Some(state) = self.connections.get_mut(&connection) else {
                continue;
            };
            state.closed = true;
            let reply = state.reply.clone();
            let forced = state.forced;
            if forced {
                self.send_task(&reply, IdbTask::Close { connection });
            }
        }
    }

    fn can_start(&self, transaction: &TransactionState) -> bool {
        for other in self.transactions.values() {
            if other.id == transaction.id
                || other.finished
                || other.order >= transaction.order
                || other.database_key != transaction.database_key
            {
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

    fn start_and_run_transactions(&mut self) {
        loop {
            let mut progressed = false;
            let mut ids: Vec<u64> = self
                .transactions
                .values()
                .filter(|tx| !tx.finished && !tx.started)
                .map(|tx| tx.id)
                .collect();
            ids.sort_by_key(|id| self.transactions.get(id).map(|tx| tx.order).unwrap_or(0));
            for id in ids {
                let can_start = self
                    .transactions
                    .get(&id)
                    .is_some_and(|tx| self.can_start(tx));
                if !can_start {
                    continue;
                }
                if self.start_transaction(id) {
                    progressed = true;
                }
            }
            let mut live_ids: Vec<u64> = self
                .transactions
                .values()
                .filter(|tx| !tx.finished && tx.started)
                .map(|tx| tx.id)
                .collect();
            live_ids.sort_by_key(|id| self.transactions.get(id).map(|tx| tx.order).unwrap_or(0));
            for id in live_ids {
                progressed |= self.run_transaction_requests(id);
            }
            if !progressed {
                break;
            }
        }
    }

    fn start_transaction(&mut self, id: u64) -> bool {
        let Some(tx) = self.transactions.get_mut(&id) else {
            return false;
        };
        if tx.started || tx.finished {
            return false;
        }
        let database_key = tx.database_key.clone();
        let path = store::database_path(&self.root, &database_key.0, &database_key.1);
        if !path.exists()
            && let Err(error) = store::create_database_file(&path, &database_key.1)
        {
            log::error!("failed to create database for transaction: {error}");
            return false;
        }
        let connection = match store::open_connection(&path) {
            Ok(connection) => connection,
            Err(error) => {
                log::error!("failed to open database for transaction: {error}");
                return false;
            }
        };
        if let Err(error) = store::prepare_connection(&connection, tx.mode, tx.durability) {
            log::error!("failed to begin transaction: {error}");
            return false;
        }
        tx.sqlite = Some(connection);
        tx.started = true;
        self.trace_event("StartATransaction", vec![id.to_string()]);
        true
    }

    fn run_transaction_requests(&mut self, id: u64) -> bool {
        let mut progressed = false;
        loop {
            let next = {
                let Some(tx) = self.transactions.get(&id) else {
                    return progressed;
                };
                if tx.finished || !tx.started {
                    return progressed;
                }
                if let Some(request) = tx.pending_requests.front().copied() {
                    request
                } else {
                    if tx.commit_requested && !tx.changes_written {
                        self.commit_transaction(id);
                        return true;
                    }
                    return progressed;
                }
            };
            let Some(operation) = self.pending_operations.remove(&next) else {
                if let Some(tx) = self.transactions.get_mut(&id) {
                    tx.pending_requests.pop_front();
                }
                continue;
            };
            let Some(request_state) = self.requests.get(&next) else {
                continue;
            };
            let source = request_state.source.clone();
            let reply = request_state.reply.clone();
            let Some(connection) = self
                .transactions
                .get_mut(&id)
                .and_then(|tx| tx.sqlite.take())
            else {
                return progressed;
            };
            let savepoint = {
                let Some(tx) = self.transactions.get_mut(&id) else {
                    return progressed;
                };
                tx.pending_requests.pop_front();
                tx.savepoint_counter += 1;
                format!("idb_request_{}", tx.savepoint_counter)
            };
            if let Err(error) = connection.execute_batch(&format!("SAVEPOINT {savepoint}")) {
                log::error!("failed to create savepoint: {error}");
            }
            let outcome = self.execute_operation(&connection, id, next, &source, &operation);
            match outcome {
                Ok(result) => {
                    self.trace_event("ExecuteRequest", vec![id.to_string()]);
                    if let Err(error) = connection.execute_batch(&format!("RELEASE {savepoint}")) {
                        log::error!("failed to release savepoint: {error}");
                    }
                    if matches!(
                        operation,
                        IdbOperation::OpenCursor { .. } | IdbOperation::Continue { .. }
                    ) && let Some(state) = self.requests.get_mut(&next)
                    {
                        state.source = source.clone();
                    }
                    if let Some(tx) = self.transactions.get_mut(&id) {
                        tx.sqlite = Some(connection);
                    }
                    self.send_task(
                        &reply,
                        IdbTask::RequestSuccess {
                            request: next,
                            result,
                        },
                    );
                    progressed = true;
                }
                Err(error) => {
                    self.trace_event("ExecuteRequest", vec![id.to_string()]);
                    let rollback = connection
                        .execute_batch(&format!("ROLLBACK TO {savepoint}; RELEASE {savepoint}"));
                    if let Err(rollback_error) = rollback {
                        log::error!("failed to roll back savepoint: {rollback_error}");
                    }
                    if let Some(tx) = self.transactions.get_mut(&id) {
                        tx.sqlite = Some(connection);
                    }
                    let committing = self
                        .transactions
                        .get(&id)
                        .is_some_and(|tx| tx.commit_requested);
                    if committing {
                        self.abort_transaction(id, None);
                        return true;
                    }
                    self.send_task(
                        &reply,
                        IdbTask::RequestError {
                            request: next,
                            error,
                        },
                    );
                    progressed = true;
                }
            }
        }
    }

    fn execute_operation(
        &mut self,
        connection: &Connection,
        transaction_id: u64,
        request_id: u64,
        source: &IdbSource,
        operation: &IdbOperation,
    ) -> Result<IdbRequestResult, IdbError> {
        let _ = transaction_id;
        match operation {
            IdbOperation::Add {
                store: store_name,
                value,
                key,
            } => self.store_value(connection, store_name, value, key.as_ref(), true),
            IdbOperation::Put {
                store: store_name,
                value,
                key,
            } => self.store_value(connection, store_name, value, key.as_ref(), false),
            IdbOperation::Get {
                source,
                key,
                key_only,
            } => self.get_value(connection, source, key, *key_only),
            IdbOperation::GetAll {
                source,
                range,
                count,
                key_only,
            } => self.get_all_values(connection, source, range.as_ref(), *count, *key_only),
            IdbOperation::Delete {
                store: store_name,
                key,
            } => {
                let store_row = store::load_store_row(connection, store_name)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                store::delete_records_in_range(connection, &store_row, key)
                    .map_err(operation_error)?;
                Ok(IdbRequestResult::Undefined)
            }
            IdbOperation::Clear { store: store_name } => {
                let store_row = store::load_store_row(connection, store_name)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                store::clear_records(connection, &store_row).map_err(operation_error)?;
                Ok(IdbRequestResult::Undefined)
            }
            IdbOperation::Count { source, range } => {
                self.count_values(connection, source, range.as_ref())
            }
            IdbOperation::OpenCursor {
                source,
                range,
                direction,
                key_only,
            } => self.open_cursor(
                connection,
                request_id,
                source,
                range.clone(),
                *direction,
                *key_only,
            ),
            IdbOperation::Continue {
                count,
                key,
                primary_key,
            } => self.continue_cursor(
                connection,
                request_id,
                *count,
                key.as_ref(),
                primary_key.as_ref(),
            ),
            IdbOperation::DeleteCursorRecord => {
                let current = self
                    .requests
                    .get(&request_id)
                    .and_then(|state| state.cursor.as_ref())
                    .and_then(|cursor| cursor.current.clone())
                    .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
                let store_row = match source {
                    IdbSource::ObjectStore { store } => store::load_store_row(connection, store),
                    IdbSource::Index { store, .. } => store::load_store_row(connection, store),
                }
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                store::delete_record(connection, &store_row, &current.primary_key)
                    .map_err(operation_error)?;
                Ok(IdbRequestResult::Undefined)
            }
            IdbOperation::UpdateCursorRecord { value } => {
                let current = self
                    .requests
                    .get(&request_id)
                    .and_then(|state| state.cursor.as_ref())
                    .and_then(|cursor| cursor.current.clone())
                    .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
                let store_row = match source {
                    IdbSource::ObjectStore { store } => store::load_store_row(connection, store),
                    IdbSource::Index { store, .. } => store::load_store_row(connection, store),
                }
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                if store_row.key_path != IdbKeyPath::Null
                    && let Some(key) = extract_key_for_key_path(&store_row.key_path, value)
                    && compare_keys(&key, &current.primary_key) != std::cmp::Ordering::Equal
                {
                    return Err(IdbError::new(
                        "DataError",
                        "the key path yields a different key",
                    ));
                }
                store::store_record(connection, &store_row, &current.primary_key, value, false)
                    .map_err(operation_error)?;
                Ok(IdbRequestResult::Key(Some(current.primary_key.clone())))
            }
        }
    }

    fn store_value(
        &self,
        connection: &Connection,
        store_name: &IdbName,
        value: &SerializedRecord,
        explicit_key: Option<&IdbKey>,
        no_overwrite: bool,
    ) -> Result<IdbRequestResult, IdbError> {
        let store_row = store::load_store_row(connection, store_name)
            .map_err(internal_error)?
            .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
        let mut stored_value = value.clone();
        let key = if store_row.key_path != IdbKeyPath::Null {
            if explicit_key.is_some() {
                return Err(IdbError::new(
                    "DataError",
                    "an explicit key was given for a store with a key path",
                ));
            }
            match extract_key_path_result(&store_row.key_path, value) {
                ExtractKeyPathResult::Key(key) => {
                    if store_row.auto_increment {
                        store::update_key_generator_for_explicit_key(connection, &store_row, &key)
                            .map_err(internal_error)?;
                    }
                    key
                }
                ExtractKeyPathResult::Invalid => {
                    return Err(IdbError::new(
                        "DataError",
                        "the value does not yield a valid key",
                    ));
                }
                ExtractKeyPathResult::Failure => {
                    if !store_row.auto_increment {
                        return Err(IdbError::new("DataError", "the value does not yield a key"));
                    }
                    let generated = store::generate_key(connection, &store_row)
                        .map_err(operation_error)?
                        .key;
                    if !inject_key_into_record(&mut stored_value, &store_row.key_path, &generated) {
                        return Err(IdbError::new(
                            "DataError",
                            "the key could not be injected into the value",
                        ));
                    }
                    generated
                }
            }
        } else if let Some(key) = explicit_key {
            if store_row.auto_increment {
                store::update_key_generator_for_explicit_key(connection, &store_row, key)
                    .map_err(internal_error)?;
            }
            key.clone()
        } else if store_row.auto_increment {
            store::generate_key(connection, &store_row)
                .map_err(operation_error)?
                .key
        } else {
            return Err(IdbError::new(
                "DataError",
                "the object store has no key path and no key was given",
            ));
        };
        store::store_record(connection, &store_row, &key, &stored_value, no_overwrite)
            .map_err(operation_error)?;
        Ok(IdbRequestResult::Key(Some(key)))
    }

    fn get_value(
        &self,
        connection: &Connection,
        source: &IdbSource,
        range: &IdbKeyRange,
        key_only: bool,
    ) -> Result<IdbRequestResult, IdbError> {
        match source {
            IdbSource::ObjectStore { store } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let record =
                    store::get_record(connection, &store_row, range).map_err(operation_error)?;
                if key_only {
                    Ok(IdbRequestResult::Key(record.map(|record| record.key)))
                } else {
                    Ok(IdbRequestResult::Value(record.map(|record| record.value)))
                }
            }
            IdbSource::Index { store, index } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let index_id = store::load_index_id(connection, store_row.id, index)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
                let record = store::index_first(connection, index_id, range, false)
                    .map_err(operation_error)?;
                match (key_only, record) {
                    (true, Some(row)) => Ok(IdbRequestResult::Key(Some(row.primary_key))),
                    (true, None) => Ok(IdbRequestResult::Key(None)),
                    (false, Some(row)) => Ok(IdbRequestResult::Value(Some(row.value))),
                    (false, None) => Ok(IdbRequestResult::Value(None)),
                }
            }
        }
    }

    fn get_all_values(
        &self,
        connection: &Connection,
        source: &IdbSource,
        range: Option<&IdbKeyRange>,
        count: Option<u64>,
        key_only: bool,
    ) -> Result<IdbRequestResult, IdbError> {
        match source {
            IdbSource::ObjectStore { store } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let records = store::get_store_records(connection, &store_row, range, count)
                    .map_err(operation_error)?;
                if key_only {
                    Ok(IdbRequestResult::KeyList(
                        records.into_iter().map(|record| record.key).collect(),
                    ))
                } else {
                    Ok(IdbRequestResult::ValueList(
                        records
                            .into_iter()
                            .map(|record| IdbValue {
                                key: record.key,
                                value: Some(record.value),
                            })
                            .collect(),
                    ))
                }
            }
            IdbSource::Index { store, index } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let index_id = store::load_index_id(connection, store_row.id, index)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
                let rows = store::index_records(connection, index_id, range, count)
                    .map_err(operation_error)?;
                if key_only {
                    Ok(IdbRequestResult::KeyList(
                        rows.into_iter().map(|row| row.primary_key).collect(),
                    ))
                } else {
                    Ok(IdbRequestResult::ValueList(
                        rows.into_iter()
                            .map(|row| IdbValue {
                                key: row.primary_key,
                                value: Some(row.value),
                            })
                            .collect(),
                    ))
                }
            }
        }
    }

    fn count_values(
        &self,
        connection: &Connection,
        source: &IdbSource,
        range: Option<&IdbKeyRange>,
    ) -> Result<IdbRequestResult, IdbError> {
        match source {
            IdbSource::ObjectStore { store } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let count =
                    store::count_records(connection, &store_row, range).map_err(operation_error)?;
                Ok(IdbRequestResult::Count(count))
            }
            IdbSource::Index { store, index } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let index_id = store::load_index_id(connection, store_row.id, index)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
                let count =
                    store::index_count(connection, index_id, range).map_err(operation_error)?;
                Ok(IdbRequestResult::Count(count))
            }
        }
    }

    fn open_cursor(
        &mut self,
        connection: &Connection,
        request_id: u64,
        source: &IdbSource,
        range: Option<IdbKeyRange>,
        direction: IdbCursorDirection,
        key_only: bool,
    ) -> Result<IdbRequestResult, IdbError> {
        let state = CursorState {
            source: source.clone(),
            range: range.clone(),
            direction,
            key_only,
            current: None,
        };
        let data = self.fetch_cursor(connection, &state, 0, None)?;
        let mut state = state;
        state.current = data.clone();
        if let Some(request) = self.requests.get_mut(&request_id) {
            request.cursor = Some(state);
            request.source = source.clone();
        }
        Ok(IdbRequestResult::Cursor(data))
    }

    fn fetch_cursor(
        &self,
        connection: &Connection,
        cursor: &CursorState,
        skip: u64,
        search: Option<CursorSearch>,
    ) -> Result<Option<IdbCursorData>, IdbError> {
        let position = cursor
            .current
            .as_ref()
            .map(|current| (current.key.clone(), current.primary_key.clone()));
        match &cursor.source {
            IdbSource::ObjectStore { store } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let store_position = match &search {
                    Some(CursorSearch::KeyInclusive(key)) => Some((key, true)),
                    Some(CursorSearch::PairInclusive(key, _)) => Some((key, true)),
                    None => position.as_ref().map(|(key, _)| (key, false)),
                };
                let record = store::store_cursor_next(
                    connection,
                    &store_row,
                    cursor.range.as_ref(),
                    cursor.direction,
                    store_position,
                    skip,
                )
                .map_err(operation_error)?;
                Ok(record.map(|record| IdbCursorData {
                    key: record.key.clone(),
                    primary_key: record.key,
                    value: if cursor.key_only {
                        None
                    } else {
                        Some(record.value)
                    },
                    direction: cursor.direction,
                }))
            }
            IdbSource::Index { store, index } => {
                let store_row = store::load_store_row(connection, store)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
                let index_id = store::load_index_id(connection, store_row.id, index)
                    .map_err(internal_error)?
                    .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
                let index_position = match &search {
                    Some(CursorSearch::KeyInclusive(key)) => {
                        Some(IndexCursorPosition::KeyInclusive(key))
                    }
                    Some(CursorSearch::PairInclusive(key, primary)) => {
                        Some(IndexCursorPosition::PairInclusive(key, primary))
                    }
                    None => position
                        .as_ref()
                        .map(|(key, primary)| IndexCursorPosition::After(key, primary)),
                };
                let row = store::index_cursor_next(
                    connection,
                    index_id,
                    cursor.range.as_ref(),
                    cursor.direction,
                    index_position,
                    skip,
                )
                .map_err(operation_error)?;
                Ok(row.map(|row| IdbCursorData {
                    key: row.key,
                    primary_key: row.primary_key,
                    value: if cursor.key_only {
                        None
                    } else {
                        Some(row.value)
                    },
                    direction: cursor.direction,
                }))
            }
        }
    }

    fn continue_cursor(
        &mut self,
        connection: &Connection,
        request_id: u64,
        count: Option<u64>,
        key: Option<&IdbKey>,
        primary_key: Option<&IdbKey>,
    ) -> Result<IdbRequestResult, IdbError> {
        let Some(mut cursor) = self
            .requests
            .get(&request_id)
            .and_then(|state| state.cursor.clone())
        else {
            return Err(IdbError::new("InvalidStateError", "missing cursor"));
        };
        let skip = count.map(|value| value.saturating_sub(1)).unwrap_or(0);
        let search = if let Some(key) = key {
            let (current_key, current_primary) = cursor
                .current
                .as_ref()
                .map(|current| (current.key.clone(), current.primary_key.clone()))
                .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
            let order = compare_keys(key, &current_key);
            let descending = matches!(
                cursor.direction,
                IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
            );
            if ((!descending && order != std::cmp::Ordering::Greater)
                || (descending && order != std::cmp::Ordering::Less))
                && (primary_key.is_none() || order != std::cmp::Ordering::Equal)
            {
                return Err(IdbError::new(
                    "DataError",
                    "the given key is not after the cursor",
                ));
            }
            if let Some(primary) = primary_key {
                if order == std::cmp::Ordering::Equal {
                    let primary_order = compare_keys(primary, &current_primary);
                    if (!descending && primary_order != std::cmp::Ordering::Greater)
                        || (descending && primary_order != std::cmp::Ordering::Less)
                    {
                        return Err(IdbError::new(
                            "DataError",
                            "the given key is not after the cursor",
                        ));
                    }
                }
                Some(CursorSearch::PairInclusive(key.clone(), primary.clone()))
            } else {
                Some(CursorSearch::KeyInclusive(key.clone()))
            }
        } else if let Some(primary) = primary_key {
            let current = cursor
                .current
                .as_ref()
                .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
            Some(CursorSearch::PairInclusive(
                current.key.clone(),
                primary.clone(),
            ))
        } else {
            None
        };
        let data = self.fetch_cursor(connection, &cursor, skip, search)?;
        cursor.current = data.clone();
        if let Some(request) = self.requests.get_mut(&request_id) {
            request.cursor = Some(cursor);
        }
        Ok(IdbRequestResult::Cursor(data))
    }

    fn commit_transaction(&mut self, id: u64) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            return;
        };
        if tx.finished || !tx.commit_requested {
            return;
        }
        if !tx.pending_requests.is_empty() {
            return;
        }
        tx.changes_written = true;
        let reply = tx.reply.clone();
        let connection = tx.sqlite.take();
        let mut commit_error = None;
        if let Some(connection) = connection.as_ref()
            && let Err(error) = connection.execute_batch("COMMIT")
        {
            commit_error = Some(error.to_string());
        }
        if let Some(error) = commit_error {
            log::error!("failed to commit IndexedDB transaction: {error}");
            // Roll back the failed transaction by aborting its parallel state.
            if let Some(tx) = self.transactions.get_mut(&id) {
                tx.sqlite = connection;
            }
            self.abort_transaction(
                id,
                Some(IdbError::new(
                    "UnknownError",
                    "the transaction could not be committed",
                )),
            );
            return;
        }
        drop(connection);
        self.trace_event("WriteOutstandingChanges", vec![id.to_string()]);
        self.finish_transaction(id, true, reply);
    }

    fn abort_transaction(&mut self, id: u64, error: Option<IdbError>) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            return;
        };
        if tx.finished || tx.aborted {
            return;
        }
        tx.aborted = true;
        let was_upgrade = tx.mode == IdbTransactionMode::Versionchange;
        let reply = tx.reply.clone();
        let pending: Vec<u64> = tx.pending_requests.drain(..).collect();
        if let Some(connection) = tx.sqlite.take()
            && let Err(error) = connection.execute_batch("ROLLBACK")
        {
            log::error!("failed to roll back IndexedDB transaction: {error}");
        }
        let database_key = tx.database_key.clone();
        let path = self.database_path(&database_key.0, &database_key.1);
        let description = if was_upgrade {
            store::describe_database_file(&path)
        } else {
            None
        };
        let _ = pending;
        self.send_task(
            &reply,
            IdbTask::TransactionAborted {
                transaction: id,
                description,
                error: error.clone(),
            },
        );
        self.finish_transaction(id, false, reply);
    }

    fn finish_transaction(&mut self, id: u64, committed: bool, reply: IdbReplyTarget) {
        let Some(tx) = self.transactions.get_mut(&id) else {
            return;
        };
        if tx.finished {
            return;
        }
        tx.finished = true;
        let connection_id = tx.connection;
        let is_upgrade = tx.mode == IdbTransactionMode::Versionchange;
        let database_key = tx.database_key.clone();
        if committed {
            self.send_task(&reply, IdbTask::TransactionComplete { transaction: id });
        }
        if is_upgrade {
            // Find the open request waiting for this upgrade transaction.
            let open_id = self
                .open_requests
                .iter()
                .find(|(_, request)| request.upgrade_transaction == Some(id))
                .map(|(open_id, _)| *open_id);
            if let Some(open_id) = open_id {
                if committed {
                    let path = self.database_path(&database_key.0, &database_key.1);
                    let description =
                        store::describe_database_file(&path).unwrap_or(IdbDatabaseDescription {
                            version: 0,
                            stores: Vec::new(),
                        });
                    if let Some(request) = self.open_requests.get_mut(&open_id) {
                        request.step = OpenStep::Done;
                        request.processed = true;
                        let request_reply = request.reply.clone();
                        self.remove_from_queue(open_id);
                        self.send_task(
                            &request_reply,
                            IdbTask::OpenSuccess {
                                open_request: open_id,
                                connection: open_id,
                                description,
                            },
                        );
                    }
                } else {
                    if let Some(connection) = self.connections.get_mut(&connection_id) {
                        connection.close_pending = true;
                        connection.closed = true;
                    }
                    self.finish_open_with_error(
                        open_id,
                        IdbError::new("AbortError", "the upgrade transaction was aborted"),
                    );
                }
            }
        }
        // A finished transaction may let its connection close and may let
        // queued transactions start.
        self.drive();
    }
}

fn internal_error(message: String) -> IdbError {
    log::error!("IndexedDB internal error: {message}");
    IdbError::new("UnknownError", &message)
}

fn operation_error(message: String) -> IdbError {
    if message == "ConstraintError" {
        return IdbError::new(
            "ConstraintError",
            "the operation failed because of a constraint",
        );
    }
    log::error!("IndexedDB operation error: {message}");
    IdbError::new("UnknownError", &message)
}
