use std::path::PathBuf;
use std::thread::JoinHandle;

use crossbeam_channel::{Sender, unbounded};
use ipc_messages::indexeddb::{
    IdbDatabaseDescription, IdbError, IdbName, IdbOperation, IdbReplyTarget, IdbSource, IdbStateId,
    IdbTransactionDurability, IdbTransactionMode,
};
use rusqlite::Connection;

use super::operations::{self, CursorState, OperationOutcome, SchemaChange};
use super::storage as store;

/// One blocking SQLite job dispatched to a worker thread.
pub(crate) enum DatabaseJob {
    DescribeDatabase {
        open_request: IdbStateId,

        path: PathBuf,
    },

    ListDatabases {
        reply: IdbReplyTarget,

        promise: u64,

        root: PathBuf,

        storage_key: String,
    },

    DeleteDatabaseFile {
        open_request: IdbStateId,

        path: PathBuf,
    },

    BeginUpgrade {
        open_request: IdbStateId,

        path: PathBuf,

        name: IdbName,

        target_version: u64,
    },

    StartTransaction {
        transaction: IdbStateId,

        path: PathBuf,

        name: IdbName,

        mode: IdbTransactionMode,

        durability: IdbTransactionDurability,
    },

    ExecuteRequest {
        transaction: IdbStateId,

        request: IdbStateId,

        connection: Box<Connection>,

        source: IdbSource,

        operation: Box<IdbOperation>,

        cursor: Option<Box<CursorState>>,
    },

    ApplySchemaChange {
        transaction: IdbStateId,

        connection: Box<Connection>,

        change: Box<SchemaChange>,
    },

    CommitTransaction {
        transaction: IdbStateId,

        connection: Option<Box<Connection>>,

        upgrade_path: Option<PathBuf>,
    },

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
pub(crate) struct DbThreadPool {
    /// Channel to the worker threads, or `None` if no worker spawned.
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
        DatabaseJob::DescribeDatabase { open_request, path } => {
            let result = store::describe_database_file(&path)
                .map_err(|error| IdbError::new("UnknownError", &error));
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
            let result = store::list_databases(&root, &storage_key).map_err(|error| {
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
            let result = store::delete_database_file(&path).map_err(|error| {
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
            name,
            target_version,
        } => {
            let result = begin_upgrade(&path, &name, target_version)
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
                Some(path) => match store::describe_database_file(path) {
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
            if let Some(connection) = connection.as_deref()
                && let Err(rollback_error) = connection.execute_batch("ROLLBACK")
            {
                error = Some(rollback_error.to_string());
                log::error!("failed to roll back IndexedDB transaction: {rollback_error}");
            }
            let description = match upgrade_path.as_ref() {
                Some(path) => match store::describe_database_file(path) {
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
                && let Err(delete_error) = store::delete_database_file(path)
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

fn begin_upgrade(
    path: &std::path::Path,
    name: &IdbName,
    target_version: u64,
) -> Result<(Connection, IdbDatabaseDescription), IdbError> {
    let created = !path.exists();
    if created {
        store::create_database_file(path, name).map_err(|error| {
            log::error!("failed to create IndexedDB database: {error}");
            IdbError::new("UnknownError", &error)
        })?;
    }
    let cleanup = |path: &std::path::Path| {
        if created && let Err(error) = store::delete_database_file(path) {
            log::error!("failed to clean up created IndexedDB database: {error}");
        }
    };
    let connection = match store::open_connection(path) {
        Ok(connection) => connection,
        Err(error) => {
            log::error!("failed to open IndexedDB database: {error}");
            cleanup(path);
            return Err(IdbError::new("UnknownError", &error));
        }
    };
    let old_description = match store::load_database_description(&connection) {
        Ok(description) => description,
        Err(error) => {
            log::error!("failed to read IndexedDB database: {error}");
            drop(connection);
            cleanup(path);
            return Err(IdbError::new("UnknownError", &error));
        }
    };
    if let Err(error) = store::prepare_connection(
        &connection,
        IdbTransactionMode::Versionchange,
        IdbTransactionDurability::Default,
    ) {
        log::error!("failed to begin upgrade transaction: {error}");
        drop(connection);
        cleanup(path);
        return Err(IdbError::new("UnknownError", &error));
    }
    if let Err(error) = store::set_database_version(&connection, target_version) {
        log::error!("failed to set upgrade version: {error}");
        drop(connection);
        cleanup(path);
        return Err(IdbError::new("UnknownError", &error));
    }
    Ok((connection, old_description))
}

fn start_transaction(
    path: &std::path::Path,
    name: &IdbName,
    mode: IdbTransactionMode,
    durability: IdbTransactionDurability,
) -> Result<Connection, IdbError> {
    if !path.exists() {
        store::create_database_file(path, name).map_err(|error| {
            log::error!("failed to create database for transaction: {error}");
            IdbError::new("UnknownError", &error)
        })?;
    }
    let connection = store::open_connection(path).map_err(|error| {
        log::error!("failed to open database for transaction: {error}");
        IdbError::new("UnknownError", &error)
    })?;
    if let Err(error) = store::prepare_connection(&connection, mode, durability) {
        log::error!("failed to begin transaction: {error}");
        return Err(IdbError::new("UnknownError", &error));
    }
    Ok(connection)
}
