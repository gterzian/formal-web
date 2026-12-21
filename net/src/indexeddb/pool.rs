//! Blocking SQLite jobs for the parallel side of <https://w3c.github.io/IndexedDB/>.

use std::path::PathBuf;
use std::thread::JoinHandle;

use crossbeam_channel::{Sender, unbounded};
use ipc_messages::indexeddb::{
    IdbDatabaseDescription, IdbError, IdbName, IdbOperation, IdbReplyTarget, IdbSource, IdbStateId,
    IdbTransactionDurability, IdbTransactionMode,
};
use rusqlite::Connection;

use super::operations::{self, CursorState, OperationOutcome, SchemaChange};
use super::sqlite;

/// One blocking SQLite job dispatched to a worker thread.
pub(crate) enum DatabaseJob {
    /// Reads the database description for step 4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> and step 4 of <https://w3c.github.io/IndexedDB/#delete-a-database>, and creates the database for step 6 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> when an open request finds none.
    DescribeDatabase {
        open_request: IdbStateId,

        path: PathBuf,

        name: IdbName,

        create_if_absent: bool,
    },

    /// Lists the databases in storageKey for steps 4.1-4.3 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>.
    ListDatabases {
        reply: IdbReplyTarget,

        promise: u64,

        root: PathBuf,

        storage_key: String,
    },

    /// Deletes the database file for step 11 of <https://w3c.github.io/IndexedDB/#delete-a-database>.
    DeleteDatabaseFile {
        open_request: IdbStateId,

        path: PathBuf,
    },

    /// Opens the existing database and starts the upgrade transaction (steps 2, 6, 7, 8 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>).
    BeginUpgrade {
        open_request: IdbStateId,

        path: PathBuf,

        target_version: u64,
    },

    /// Opens and begins the SQLite transaction for <https://w3c.github.io/IndexedDB/#transaction-start>.
    StartTransaction {
        transaction: IdbStateId,

        path: PathBuf,

        name: IdbName,

        mode: IdbTransactionMode,

        durability: IdbTransactionDurability,
    },

    /// Performs the operation of step 5.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request> inside a savepoint.
    ExecuteRequest {
        transaction: IdbStateId,

        request: IdbStateId,

        connection: Box<Connection>,

        source: IdbSource,

        operation: Box<IdbOperation>,

        cursor: Option<Box<CursorState>>,
    },

    /// Persists one schema change made by an upgrade transaction method.
    ApplySchemaChange {
        transaction: IdbStateId,

        connection: Box<Connection>,

        change: Box<SchemaChange>,
    },

    /// Writes the transaction’s outstanding changes for step 2.3 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>.
    CommitTransaction {
        transaction: IdbStateId,

        connection: Option<Box<Connection>>,

        upgrade_path: Option<PathBuf>,
    },

    /// Reverts the transaction’s changes for step 2 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>.
    AbortTransaction {
        transaction: IdbStateId,

        connection: Option<Box<Connection>>,

        upgrade_path: Option<PathBuf>,
    },
}

/// The manager's outcome of one SQLite job.
pub(crate) enum JobCompletion {
    DatabaseDescribed {
        open_request: IdbStateId,

        result: Result<Option<IdbDatabaseDescription>, IdbError>,
    },

    DatabasesListed {
        reply: IdbReplyTarget,

        promise: u64,

        result: Result<Vec<(IdbName, u64)>, IdbError>,
    },

    DatabaseDeleted {
        open_request: IdbStateId,

        result: Result<(), IdbError>,
    },

    UpgradeStarted {
        open_request: IdbStateId,

        result: Result<(Box<Connection>, IdbDatabaseDescription), IdbError>,
    },

    TransactionStarted {
        transaction: IdbStateId,

        result: Result<Box<Connection>, IdbError>,
    },

    RequestExecuted {
        transaction: IdbStateId,

        request: IdbStateId,

        connection: Option<Box<Connection>>,

        result: Box<Result<OperationOutcome, IdbError>>,
    },

    SchemaChanged {
        transaction: IdbStateId,

        connection: Option<Box<Connection>>,

        result: Result<(), IdbError>,
    },

    TransactionCommitted {
        transaction: IdbStateId,

        connection: Option<Box<Connection>>,

        result: Result<Option<IdbDatabaseDescription>, String>,
    },

    TransactionAborted {
        transaction: IdbStateId,

        description: Option<IdbDatabaseDescription>,

        error: Option<String>,
    },
}

/// The worker pool executing blocking SQLite database jobs.
///
/// Dropping the pool closes the job channel, which ends every worker's receive
/// loop, then joins every worker.
pub(crate) struct DbThreadPool {
    /// Channel to the worker threads, or `None` if no worker spawned; taking it
    /// on drop closes the channel and ends the worker loops.
    sender: Option<Sender<DatabaseJob>>,

    /// Worker threads, joined on drop.
    workers: Vec<JoinHandle<()>>,
}

impl DbThreadPool {
    pub(crate) fn new(completion_sender: Sender<JobCompletion>) -> Self {
        let (sender, receiver) = unbounded::<DatabaseJob>();
        let worker_count = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .clamp(2, 8);
        let mut workers = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let receiver = receiver.clone();
            let completion_sender = completion_sender.clone();
            let worker = std::thread::Builder::new()
                .name(format!("idb-db-worker-{index}"))
                .spawn(move || {
                    // Every worker's loop exits when the channel closes: DbThreadPool::drop
                    // takes the sender, so receiver.recv() returns Err and the join completes.
                    while let Ok(job) = receiver.recv() {
                        let completion = execute_job(job);
                        if let Err(error) = completion_sender.send(completion) {
                            log::error!("failed to send IndexedDB job completion: {error}");
                            break;
                        }
                    }
                });
            match worker {
                Ok(handle) => workers.push(handle),
                Err(error) => {
                    log::error!("failed to spawn IndexedDB worker thread: {error}");
                }
            }
        }
        Self {
            sender: Some(sender),
            workers,
        }
    }

    pub(crate) fn submit(&self, job: DatabaseJob) {
        let Some(sender) = &self.sender else {
            return;
        };
        if let Err(error) = sender.send(job) {
            log::error!("failed to submit IndexedDB database job: {error}");
        }
    }
}

impl Drop for DbThreadPool {
    fn drop(&mut self) {
        // Taking the sender drops the last job-channel sender, so every worker's
        // receive loop exits before the joins below.
        self.sender.take();
        for worker in self.workers.drain(..) {
            if let Err(error) = worker.join() {
                log::error!("IndexedDB worker thread panicked: {error:?}");
            }
        }
    }
}

fn execute_job(job: DatabaseJob) -> JobCompletion {
    let fallback = panic_completion(&job);
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute_job_inner(job))) {
        Ok(completion) => completion,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|message| (*message).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| String::from("unknown panic"));
            log::error!("IndexedDB database worker job panicked: {message}");
            fallback
        }
    }
}

fn panic_completion(job: &DatabaseJob) -> JobCompletion {
    let error = || IdbError::new("UnknownError", "the database worker panicked");
    match job {
        DatabaseJob::DescribeDatabase { open_request, .. } => JobCompletion::DatabaseDescribed {
            open_request: *open_request,
            result: Err(error()),
        },
        DatabaseJob::ListDatabases { reply, promise, .. } => JobCompletion::DatabasesListed {
            reply: reply.clone(),
            promise: *promise,
            result: Err(error()),
        },
        DatabaseJob::DeleteDatabaseFile { open_request, .. } => JobCompletion::DatabaseDeleted {
            open_request: *open_request,
            result: Err(error()),
        },
        DatabaseJob::BeginUpgrade { open_request, .. } => JobCompletion::UpgradeStarted {
            open_request: *open_request,
            result: Err(error()),
        },
        DatabaseJob::StartTransaction { transaction, .. } => JobCompletion::TransactionStarted {
            transaction: *transaction,
            result: Err(error()),
        },
        DatabaseJob::ExecuteRequest {
            transaction,
            request,
            ..
        } => JobCompletion::RequestExecuted {
            transaction: *transaction,
            request: *request,
            connection: None,
            result: Box::new(Err(error())),
        },
        DatabaseJob::ApplySchemaChange { transaction, .. } => JobCompletion::SchemaChanged {
            transaction: *transaction,
            connection: None,
            result: Err(error()),
        },
        DatabaseJob::CommitTransaction { transaction, .. } => JobCompletion::TransactionCommitted {
            transaction: *transaction,
            connection: None,
            result: Err(String::from("the database worker panicked")),
        },
        DatabaseJob::AbortTransaction { transaction, .. } => JobCompletion::TransactionAborted {
            transaction: *transaction,
            description: None,
            error: Some(String::from("the database worker panicked")),
        },
    }
}

fn execute_job_inner(job: DatabaseJob) -> JobCompletion {
    match job {
        DatabaseJob::DescribeDatabase {
            open_request,
            path,
            name,
            create_if_absent,
        } => {
            // Step 4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: Let db be the database named name in storageKey, or null otherwise.
            // Step 4 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Let db be the database named name in storageKey, if one exists. Otherwise, return 0 (zero).
            // Step 6 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: If db is null, let db be a new database with name name, version 0 (zero), and with no object stores. If this fails for any reason, return an appropriate error (e.g. a QuotaExceededError, or an "UnknownError" DOMException).
            let result = sqlite::describe_database_file(&path)
                .and_then(|description| match description {
                    Some(description) => Ok(Some(description)),
                    None if create_if_absent => {
                        sqlite::create_database_file(&path, &name)?;
                        // The description stays null: db was null in step 4, and `db` now exists with version 0 and no object stores for the later upgrade.
                        Ok(None)
                    }
                    None => Ok(None),
                })
                .map_err(|error| {
                    log::error!("failed to describe or create IndexedDB database: {error}");
                    IdbError::new("UnknownError", &error)
                });
            JobCompletion::DatabaseDescribed {
                open_request,
                result,
            }
        }
        DatabaseJob::ListDatabases {
            reply,
            promise,
            root,
            storage_key,
        } => {
            let result = sqlite::list_databases(&root, &storage_key).map_err(|error| {
                log::error!("failed to list IndexedDB databases: {error}");
                IdbError::new("UnknownError", &error)
            });
            JobCompletion::DatabasesListed {
                reply,
                promise,
                result,
            }
        }
        DatabaseJob::DeleteDatabaseFile { open_request, path } => {
            // Step 11 of <https://w3c.github.io/IndexedDB/#delete-a-database>: Delete db. If this fails for any reason, return an appropriate error (e.g. a QuotaExceededError, or an "UnknownError" DOMException).
            let result = sqlite::delete_database_file(&path).map_err(|error| {
                log::error!("failed to delete IndexedDB database: {error}");
                IdbError::new("UnknownError", &error)
            });
            JobCompletion::DatabaseDeleted {
                open_request,
                result,
            }
        }
        DatabaseJob::BeginUpgrade {
            open_request,
            path,
            target_version,
        } => {
            let result = begin_upgrade(&path, target_version)
                .map(|(connection, description)| (Box::new(connection), description));
            JobCompletion::UpgradeStarted {
                open_request,
                result,
            }
        }
        DatabaseJob::StartTransaction {
            transaction,
            path,
            name,
            mode,
            durability,
        } => {
            let result = start_transaction(&path, &name, mode, durability).map(Box::new);
            JobCompletion::TransactionStarted {
                transaction,
                result,
            }
        }
        DatabaseJob::ExecuteRequest {
            transaction,
            request,
            connection,
            source,
            operation,
            cursor,
        } => {
            let savepoint = format!("idb_request_{}", request.local);
            let result =
                if let Err(error) = connection.execute_batch(&format!("SAVEPOINT {savepoint}")) {
                    log::error!("failed to create savepoint: {error}");
                    Err(IdbError::new(
                        "UnknownError",
                        "the request could not be started",
                    ))
                } else {
                    // Step 5.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Let result be the result of performing operation.
                    let result = operations::execute_operation(
                        &connection,
                        &source,
                        &operation,
                        cursor.as_deref(),
                    );
                    match &result {
                        Ok(_) => {
                            if let Err(error) =
                                connection.execute_batch(&format!("RELEASE {savepoint}"))
                            {
                                log::error!("failed to release savepoint: {error}");
                            }
                        }
                        Err(_) => {
                            // Step 5.4 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: If result is an error, then revert all changes made by operation.
                            if let Err(error) = connection.execute_batch(&format!(
                                "ROLLBACK TO {savepoint}; RELEASE {savepoint}"
                            )) {
                                log::error!("failed to roll back savepoint: {error}");
                            }
                        }
                    }
                    result
                };
            JobCompletion::RequestExecuted {
                transaction,
                request,
                connection: Some(connection),
                result: Box::new(result),
            }
        }
        DatabaseJob::ApplySchemaChange {
            transaction,
            connection,
            change,
        } => {
            let result = operations::apply_schema_change(&connection, &change).map_err(|error| {
                log::error!("failed to apply IndexedDB schema change: {error}");
                if matches!(*change, SchemaChange::CreateIndex { .. }) {
                    IdbError::new("ConstraintError", "the index could not be created")
                } else {
                    IdbError::new("UnknownError", &error)
                }
            });
            JobCompletion::SchemaChanged {
                transaction,
                connection: Some(connection),
                result,
            }
        }
        DatabaseJob::CommitTransaction {
            transaction,
            connection,
            upgrade_path,
        } => {
            let mut commit_error = None;
            // Step 2.3 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Attempt to write any outstanding changes made by transaction to the database, considering transaction’s durability hint.
            if let Some(connection) = connection.as_deref()
                && let Err(error) = connection.execute_batch("COMMIT")
            {
                commit_error = Some(error.to_string());
            }
            if let Some(error) = commit_error {
                log::error!("failed to commit IndexedDB transaction: {error}");
                return JobCompletion::TransactionCommitted {
                    transaction,
                    connection,
                    result: Err(error),
                };
            }
            drop(connection);
            let description = match upgrade_path.as_ref() {
                Some(path) => match sqlite::describe_database_file(path) {
                    Ok(description) => description,
                    Err(error) => {
                        log::error!("failed to describe committed IndexedDB database: {error}");
                        None
                    }
                },
                None => None,
            };
            JobCompletion::TransactionCommitted {
                transaction,
                connection: None,
                result: Ok(description),
            }
        }
        DatabaseJob::AbortTransaction {
            transaction,
            connection,
            upgrade_path,
        } => {
            let mut error = None;
            // Step 2 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: All the changes made to the database by the transaction are reverted. For upgrade transactions this includes changes to the set of object stores and indexes, as well as the change to the version. Any object stores and indexes which were created during the transaction are now considered deleted for the purposes of other algorithms.
            if let Some(connection) = connection.as_deref()
                && let Err(rollback_error) = connection.execute_batch("ROLLBACK")
            {
                error = Some(rollback_error.to_string());
                log::error!("failed to roll back IndexedDB transaction: {rollback_error}");
            }
            let description = match upgrade_path.as_ref() {
                Some(path) => match sqlite::describe_database_file(path) {
                    Ok(description) => description,
                    Err(describe_error) => {
                        log::error!(
                            "failed to describe aborted IndexedDB database: {describe_error}"
                        );
                        error = error.or(Some(describe_error));
                        None
                    }
                },
                None => None,
            };
            drop(connection);
            if let Some(path) = upgrade_path.as_ref()
                && description
                    .as_ref()
                    .is_some_and(|description| description.version == 0)
                && let Err(delete_error) = sqlite::delete_database_file(path)
            {
                log::error!("failed to delete aborted first-upgrade database: {delete_error}");
                error = error.or(Some(delete_error));
            }
            JobCompletion::TransactionAborted {
                transaction,
                description,
                error,
            }
        }
    }
}

/// Runs steps 1 to 8 of <https://w3c.github.io/IndexedDB/#upgrade-a-database> on the database pool.
fn begin_upgrade(
    path: &std::path::Path,
    target_version: u64,
) -> Result<(Connection, IdbDatabaseDescription), IdbError> {
    // Step 1 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Let db be connection’s database.
    let connection = match sqlite::open_connection(path) {
        Ok(connection) => connection,
        Err(error) => {
            log::error!("failed to open IndexedDB database: {error}");
            return Err(IdbError::new("UnknownError", &error));
        }
    };
    // Step 2 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Let transaction be a new upgrade transaction with connection used as connection.
    // Step 3 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set transaction’s scope to connection’s object store set.
    // Step 4 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set db’s upgrade transaction to transaction.
    // Step 5 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set transaction’s state to inactive.
    // Step 6 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Start transaction.
    // Step 7 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Let old version be db’s version.
    // Step 8 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set db’s version to version. This change is considered part of the transaction, and so if the transaction is aborted, this change is reverted.
    // Note: the old version is read from the committed database before prepare_connection starts the SQLite transaction; the transaction is started before the version is updated so ROLLBACK reverts it.
    let old_description = match sqlite::load_database_description(&connection) {
        Ok(description) => description,
        Err(error) => {
            log::error!("failed to read IndexedDB database: {error}");
            drop(connection);
            return Err(IdbError::new("UnknownError", &error));
        }
    };
    if let Err(error) = sqlite::prepare_connection(
        &connection,
        IdbTransactionMode::Versionchange,
        IdbTransactionDurability::Default,
    ) {
        log::error!("failed to begin upgrade transaction: {error}");
        drop(connection);
        return Err(IdbError::new("UnknownError", &error));
    }
    if let Err(error) = sqlite::set_database_version(&connection, target_version) {
        log::error!("failed to set upgrade version: {error}");
        drop(connection);
        return Err(IdbError::new("UnknownError", &error));
    }
    Ok((connection, old_description))
}

/// Opens the database file and begins the SQLite transaction for the transaction's mode and durability hint.
fn start_transaction(
    path: &std::path::Path,
    name: &IdbName,
    mode: IdbTransactionMode,
    durability: IdbTransactionDurability,
) -> Result<Connection, IdbError> {
    if !path.exists() {
        sqlite::create_database_file(path, name).map_err(|error| {
            log::error!("failed to create database for transaction: {error}");
            IdbError::new("UnknownError", &error)
        })?;
    }
    let connection = sqlite::open_connection(path).map_err(|error| {
        log::error!("failed to open database for transaction: {error}");
        IdbError::new("UnknownError", &error)
    })?;
    if let Err(error) = sqlite::prepare_connection(&connection, mode, durability) {
        log::error!("failed to begin transaction: {error}");
        return Err(IdbError::new("UnknownError", &error));
    }
    Ok(connection)
}
