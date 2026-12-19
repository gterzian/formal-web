use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbDatabaseDescription, IdbError, IdbName, IdbTransactionDurability, IdbTransactionMode,
    IndexedDbRequest,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::dom::event::{EventTarget, EventTargetAccess};
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::factory::{IdbFactory, IdbScriptObject};
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::key::js_value_to_serialized_record;
use crate::indexeddb::name_list::create_a_sorted_name_list;
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::{
    realm_idb_info, send_indexeddb_request, trace_state_id, with_existing_idb_factory,
    with_idb_factory,
};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://w3c.github.io/IndexedDB/#transaction-state>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransactionState {
    /// <https://w3c.github.io/IndexedDB/#transaction-state> active
    Active,

    /// <https://w3c.github.io/IndexedDB/#transaction-state> inactive
    Inactive,

    /// <https://w3c.github.io/IndexedDB/#transaction-state> committing
    Committing,

    /// <https://w3c.github.io/IndexedDB/#transaction-state> finished
    Finished,
}

/// <https://w3c.github.io/IndexedDB/#idbtransaction>
#[gc_struct]
pub(crate) struct IdbTransaction {
    /// <https://dom.spec.whatwg.org/#interface-eventtarget>
    pub(crate) event_target: EventTarget,

    /// The transaction's identifier in the parallel state.
    #[ignore_trace]
    pub(crate) id: u64,

    /// <https://w3c.github.io/IndexedDB/#transaction-connection>
    #[ignore_trace]
    pub(crate) connection: u64,

    /// <https://w3c.github.io/IndexedDB/#transaction-mode>
    #[ignore_trace]
    pub(crate) mode: IdbTransactionMode,

    /// <https://w3c.github.io/IndexedDB/#transaction-scope>
    #[ignore_trace]
    pub(crate) scope: Rc<RefCell<Vec<IdbName>>>,

    /// <https://w3c.github.io/IndexedDB/#transaction-state>
    #[ignore_trace]
    pub(crate) state: Rc<Cell<TransactionState>>,

    /// <https://w3c.github.io/IndexedDB/#transaction-request-list>
    #[ignore_trace]
    pub(crate) request_list: Rc<RefCell<Vec<u64>>>,

    /// Whether this transaction still has a cleanup event loop (<https://w3c.github.io/IndexedDB/#transaction-cleanup-event-loop>).
    #[ignore_trace]
    pub(crate) cleanup_pending: Rc<Cell<bool>>,

    /// <https://w3c.github.io/IndexedDB/#transaction-durability-hint>
    #[ignore_trace]
    pub(crate) durability: IdbTransactionDurability,

    /// <https://w3c.github.io/IndexedDB/#transaction-error>
    #[ignore_trace]
    pub(crate) error: Rc<RefCell<Option<IdbError>>>,

    /// Cached object store handles for this transaction (<https://w3c.github.io/IndexedDB/#object-store-handle>).
    pub(crate) object_stores: GcCell<Vec<IdbObjectStore>>,

    /// Cached index handles for this transaction (<https://w3c.github.io/IndexedDB/#index-handle>).
    pub(crate) indexes: GcCell<Vec<IdbIndex>>,

    /// Model-local copy of the database's state before an upgrade transaction, restored when the transaction aborts (<https://w3c.github.io/IndexedDB/#abort-a-transaction>).
    #[ignore_trace]
    pub(crate) old_description: Rc<RefCell<Option<IdbDatabaseDescription>>>,
}

impl IdbTransaction {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: u64,
        connection: u64,
        mode: IdbTransactionMode,
        scope: Vec<IdbName>,
        durability: IdbTransactionDurability,
        state: TransactionState,
        cleanup_pending: bool,
        old_description: Option<IdbDatabaseDescription>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let object_stores = gc_cell_new(Vec::new(), ec);
        let indexes = gc_cell_new(Vec::new(), ec);
        Self {
            event_target: EventTarget::new(ec),
            id,
            connection,
            mode,
            scope: Rc::new(RefCell::new(scope)),
            state: Rc::new(Cell::new(state)),
            request_list: Rc::new(RefCell::new(Vec::new())),
            cleanup_pending: Rc::new(Cell::new(cleanup_pending)),
            durability,
            error: Rc::new(RefCell::new(None)),
            object_stores,
            indexes,
            old_description: Rc::new(RefCell::new(old_description)),
        }
    }

    pub(crate) fn create(
        transaction: IdbTransaction,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbTransaction>(transaction, ec)?;
        let transaction = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbTransaction>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbTransaction creation failed"))?;
        factory.upsert_script_object(IdbScriptObject::Transaction(transaction.clone()), ec);
        Ok(transaction)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-objectstorenames>
    pub(crate) fn object_store_names(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let names be a list of the names of the object stores in this’s scope.
        let names = self.scope.borrow().clone();
        // Step 2: Return the result (a DOMStringList) of creating a sorted name list with names.
        create_a_sorted_name_list(&names, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-mode>
    pub(crate) fn mode(&self) -> IdbTransactionMode {
        // The mode getter steps are to return this’s mode.
        self.mode
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-durability>
    pub(crate) fn durability(&self) -> IdbTransactionDurability {
        // The durability getter steps are to return this’s durability hint.
        self.durability
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-db>
    pub(crate) fn db(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<IdbDatabase>, Types> {
        // The db getter steps are to return this’s connection’s associated database.
        with_idb_factory(ec, |factory, ec| {
            Ok(factory.find_database(self.connection, ec))
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-error>
    pub(crate) fn error(&self) -> Option<IdbError> {
        // The error getter steps are to return this’s error, or null if none.
        self.error.borrow().clone()
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-objectstore>
    pub(crate) fn object_store(
        &self,
        name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbObjectStore, Types> {
        // Step 1: If this’s state is finished, then throw an "InvalidStateError" DOMException.
        if self.state.get() == TransactionState::Finished {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the transaction is finished",
                ec,
            ));
        }
        // Step 2: Let store be the object store named name in this’s scope, or throw a "NotFoundError" DOMException if none.
        if !self.scope.borrow().contains(&name) {
            return Err(dom_exception_named_value(
                "NotFoundError",
                "the object store is not in the transaction scope",
                ec,
            ));
        }
        // Step 3: Return an object store handle associated with store and this.
        with_idb_factory(ec, |factory, ec| {
            self.object_store_handle(&name, factory, ec)
        })
    }

    /// Returns the object store handle associated with the named store and this transaction (<https://w3c.github.io/IndexedDB/#dom-idbtransaction-objectstore> step 3).
    pub(crate) fn object_store_handle(
        &self,
        store_name: &IdbName,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbObjectStore, Types> {
        if let Some(found) = self
            .object_stores
            .get(ec)
            .into_iter()
            .find(|store| store.name_value() == *store_name)
        {
            return Ok(found);
        }
        let database = factory.find_database(self.connection, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing database", ec)
        })?;
        let schema = database.find_store_schema(store_name).ok_or_else(|| {
            dom_exception_named_value("NotFoundError", "the object store was not found", ec)
        })?;
        let original_name = self
            .old_description
            .borrow()
            .as_ref()
            .and_then(|description| {
                description
                    .stores
                    .iter()
                    .find(|candidate| candidate.name == schema.name)
                    .map(|_| schema.name.clone())
            });
        let store = IdbObjectStore::new(
            self.clone(),
            schema.name,
            original_name,
            schema.key_path,
            schema.auto_increment,
            ec,
        );
        let store = IdbObjectStore::create(store, ec)?;
        self.object_stores.borrow_mut(ec).push(store.clone());
        Ok(store)
    }

    /// Returns the index handle associated with the named index and object store handle, if it exists (<https://w3c.github.io/IndexedDB/#dom-idbobjectstore-index> step 6).
    pub(crate) fn index_handle(
        &self,
        store_name: &IdbName,
        index_name: &IdbName,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<IdbIndex>, Types> {
        let Some(database) = factory.find_database(self.connection, ec) else {
            return Ok(None);
        };
        let Some(store_schema) = database.find_store_schema(store_name) else {
            return Ok(None);
        };
        let Some(schema) = store_schema
            .indexes
            .iter()
            .find(|index| &index.name == index_name)
            .cloned()
        else {
            return Ok(None);
        };
        if let Some(found) =
            self.indexes.get(ec).into_iter().find(|index| {
                index.store_value() == *store_name && index.name_value() == *index_name
            })
        {
            return Ok(Some(found));
        }
        let original_name = self
            .old_description
            .borrow()
            .as_ref()
            .and_then(|description| {
                description
                    .stores
                    .iter()
                    .find(|candidate| candidate.name == *store_name)
                    .and_then(|store_schema| {
                        store_schema
                            .indexes
                            .iter()
                            .find(|candidate| candidate.name == schema.name)
                    })
                    .map(|_| schema.name.clone())
            });
        let object_store_handle = self.object_store_handle(store_name, factory, ec)?;
        let index = IdbIndex::new(
            self.clone(),
            object_store_handle,
            store_name.clone(),
            schema.name,
            original_name,
            schema.key_path,
            schema.unique,
            schema.multi_entry,
            ec,
        );
        let index = IdbIndex::create(index, ec)?;
        self.indexes.borrow_mut(ec).push(index.clone());
        Ok(Some(index))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-commit>
    pub(crate) fn commit(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        // Step 1: If this’s state is not active, then throw an "InvalidStateError" DOMException.
        if self.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the transaction is not active",
                ec,
            ));
        }
        // Step 2: Run commit a transaction with this.
        let transaction_trace_id = trace_state_id(ec, self.id);
        log_tla_event(
            ec,
            "IndexedDB",
            "IDBTransactionCommit",
            vec![transaction_trace_id],
        );
        self.commit_a_transaction(ec)
    }

    /// <https://w3c.github.io/IndexedDB/#clone-value>
    pub(crate) fn clone_a_value(
        &self,
        value: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<SerializedRecord, Types> {
        // Step 1: Assert: transaction’s state is active.
        // Step 2: Set transaction’s state to inactive.
        self.state.set(TransactionState::Inactive);
        // Step 3: Let serialized be ? StructuredSerializeForStorage(value).
        let serialized_result = js_value_to_serialized_record(value, ec);
        // Step 4: Let clone be ? StructuredDeserialize(serialized, targetRealm).
        // Note: the clone is kept in serialized form; network-side key path extraction and storage read the serialized record directly.
        // Step 5: Set transaction’s state to active.
        // Note: the state is restored even when serialization throws, so a caller that catches the exception keeps an active transaction.
        self.state.set(TransactionState::Active);
        let serialized = serialized_result?;
        // Step 6: Return clone.
        Ok(serialized)
    }

    /// <https://w3c.github.io/IndexedDB/#commit-a-transaction>
    pub(crate) fn commit_a_transaction(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        let info = realm_idb_info(ec)?;
        // Step 1: Set transaction’s state to committing.
        self.state.set(TransactionState::Committing);
        // Step 2: Run the following steps in parallel:
        // Note: Steps 2.1-2.5 run in the network process's IndexedDbManager; content sends the commit message that begins step 2. The queued task of step 2.5 runs in content as handle_transaction_complete.
        send_indexeddb_request(
            ec,
            IndexedDbRequest::CommitTransaction {
                reply: info.reply,
                transaction: self.id,
            },
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-abort>
    pub(crate) fn abort(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        // Step 1: If this’s state is committing or finished, then throw an "InvalidStateError" DOMException.
        if matches!(
            self.state.get(),
            TransactionState::Committing | TransactionState::Finished
        ) {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the transaction is committing or finished",
                ec,
            ));
        }
        // Step 2: Run abort a transaction with this and null.
        let transaction_trace_id = trace_state_id(ec, self.id);
        log_tla_event(
            ec,
            "IndexedDB",
            "IDBTransactionAbort",
            vec![transaction_trace_id],
        );
        self.abort_a_transaction(None, ec)
    }

    pub(crate) fn abort_upgrade_transaction(
        &self,
        old_description: &IdbDatabaseDescription,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        with_idb_factory(ec, |factory, ec| {
            if let Some(database) = factory.find_database(self.connection, ec) {
                *database.description.borrow_mut() = old_description.clone();
            }
            Ok(())
        })?;
        *self.scope.borrow_mut() = old_description
            .stores
            .iter()
            .map(|store| store.name.clone())
            .collect();
        for store in self.object_stores.get(ec) {
            if let Some(original_name) = &store.original_name {
                *store.name.borrow_mut() = original_name.clone();
            }
        }
        for index in self.indexes.get(ec) {
            if let Some(original_name) = &index.original_name {
                *index.name.borrow_mut() = original_name.clone();
            }
        }
        Ok(())
    }

    /// <https://w3c.github.io/IndexedDB/#abort-a-transaction>
    pub(crate) fn abort_a_transaction(
        &self,
        error: Option<IdbError>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: If transaction’s state is finished, abort these steps.
        if self.state.get() == TransactionState::Finished {
            return Ok(());
        }
        // Step 2: All the changes made to the database by the transaction are reverted. For upgrade transactions this includes changes to the set of object stores and indexes, as well as the change to the version.
        // Note: Step 2 runs in the network process when it receives the abort message.
        // Step 3: If transaction is an upgrade transaction, run the steps to abort an upgrade transaction with transaction.
        if let Some(old_description) = self.old_description.borrow().clone() {
            self.abort_upgrade_transaction(&old_description, ec)?;
        }
        // Step 4: Set transaction’s state to finished.
        self.state.set(TransactionState::Finished);
        // Step 5: Set transaction’s error to error.
        *self.error.borrow_mut() = error.clone();
        // Step 6: For each request of transaction’s request list, abort the steps to asynchronously execute a request for request, set request’s processed flag to true, and queue a database task to run these steps:
        // Step 7: Queue a database task to run these steps:
        // Note: The network process queues the step 6 and 7 database tasks when it aborts the transaction; content handles the resulting tasks in handle_abort_request and handle_transaction_aborted.
        self.request_list.borrow_mut().clear();
        let info = realm_idb_info(ec)?;
        send_indexeddb_request(
            ec,
            IndexedDbRequest::AbortTransaction {
                reply: info.reply,
                transaction: self.id,
                error,
            },
        )
    }
}

impl EventTargetAccess for IdbTransaction {
    fn get_event_target(&self, _ec: &mut dyn ExecutionContext<Types>) -> EventTarget {
        self.event_target.clone()
    }
}

/// <https://w3c.github.io/IndexedDB/#cleanup-indexed-database-transactions>
pub(crate) fn cleanup_indexed_database_transactions(ec: &mut dyn ExecutionContext<Types>) -> bool {
    let transactions =
        match with_existing_idb_factory(ec, |factory, ec| Ok(factory.all_transactions(ec))) {
            Ok(Some(transactions)) => transactions,
            Ok(None) | Err(_) => return false,
        };
    // Step 1: If there are no transactions with cleanup event loop matching the current event loop, return false.
    if !transactions
        .iter()
        .any(|transaction| transaction.cleanup_pending.get())
    {
        return false;
    }
    // Step 2: For each transaction transaction with cleanup event loop matching the current event loop:
    for transaction in transactions {
        if !transaction.cleanup_pending.get() {
            continue;
        }
        let transaction_trace_id = trace_state_id(ec, transaction.id);
        log_tla_event(
            ec,
            "IndexedDB",
            "CleanupATransaction",
            vec![transaction_trace_id],
        );
        // Step 2.1: Set transaction’s state to inactive.
        if transaction.state.get() == TransactionState::Active {
            transaction.state.set(TransactionState::Inactive);
        }
        // Step 2.2: Clear transaction’s cleanup event loop.
        transaction.cleanup_pending.set(false);
    }
    // Step 3: Return true.
    true
}

/// Attempts to commit each transaction that satisfies the automatic commit condition of <https://w3c.github.io/IndexedDB/#transaction-lifecycle>.
pub(crate) fn automatically_commit_transactions(ec: &mut dyn ExecutionContext<Types>) {
    let transactions =
        match with_existing_idb_factory(ec, |factory, ec| Ok(factory.all_transactions(ec))) {
            Ok(Some(transactions)) => transactions,
            Ok(None) | Err(_) => return,
        };
    for transaction in transactions {
        // The implementation must attempt to commit an inactive transaction when all requests placed against the transaction have completed and their returned results handled, no new requests have been placed against the transaction, and the transaction has not been aborted
        if transaction.state.get() == TransactionState::Inactive
            && transaction.request_list.borrow().is_empty()
            && !transaction.cleanup_pending.get()
            && matches!(
                transaction.mode,
                IdbTransactionMode::Versionchange
                    | IdbTransactionMode::Readwrite
                    | IdbTransactionMode::Readonly
            )
            && let Ok(info) = realm_idb_info(ec)
        {
            let transaction_trace_id = trace_state_id(ec, transaction.id);
            log_tla_event(
                ec,
                "IndexedDB",
                "AutomaticallyCommitATransaction",
                vec![transaction_trace_id],
            );
            transaction.state.set(TransactionState::Committing);
            if let Err(error) = send_indexeddb_request(
                ec,
                IndexedDbRequest::CommitTransaction {
                    reply: info.reply,
                    transaction: transaction.id,
                },
            ) {
                ec.report_exception(error);
            }
        }
    }
}
