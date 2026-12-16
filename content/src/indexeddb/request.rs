use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbError, IdbName, IdbOperation, IdbSource, Request as NetworkIndexedDbRequest,
};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::dom::event::EventTarget;
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::factory::{IdbFactory, IdbScriptObject};
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::key_range::{
    convert_a_value_to_a_key_range, is_a_potentially_valid_key_range,
};
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::{
    log_trace, realm_idb_info, send_indexeddb_request, with_idb_factory,
};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;

/// The source of a request or cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RequestSource {
    None,
    ObjectStore(IdbName),
    Index(IdbName, IdbName),
}

impl RequestSource {
    pub(crate) fn to_idb_source(&self) -> Option<IdbSource> {
        match self {
            Self::None => None,
            Self::ObjectStore(store) => Some(IdbSource::ObjectStore {
                store: store.clone(),
            }),
            Self::Index(store, index) => Some(IdbSource::Index {
                store: store.clone(),
                index: index.clone(),
            }),
        }
    }
}

/// The platform object an IDBRequest's source resolves to.
pub(crate) enum RequestSourceObject {
    ObjectStore(IdbObjectStore),
    Index(IdbIndex),
}

/// <https://w3c.github.io/IndexedDB/#request-construct>
#[gc_struct]
pub(crate) struct IdbRequestBase {
    /// <https://dom.spec.whatwg.org/#interface-eventtarget>
    pub(crate) event_target: EventTarget,

    /// <https://w3c.github.io/IndexedDB/#request-result>
    pub(crate) result: GcCell<JsValue>,

    /// The request's identifier in the parallel state.
    #[ignore_trace]
    pub(crate) id: u64,

    /// <https://w3c.github.io/IndexedDB/#request-transaction>
    #[ignore_trace]
    pub(crate) transaction: Rc<Cell<u64>>,

    /// <https://w3c.github.io/IndexedDB/#request-source>
    #[ignore_trace]
    pub(crate) source: Rc<RefCell<RequestSource>>,

    /// <https://w3c.github.io/IndexedDB/#request-done-flag>
    #[ignore_trace]
    pub(crate) done: Rc<Cell<bool>>,

    /// <https://w3c.github.io/IndexedDB/#request-error>
    #[ignore_trace]
    pub(crate) error: Rc<RefCell<Option<IdbError>>>,

    /// The database name an open request was created with (<https://w3c.github.io/IndexedDB/#dom-idbfactory-open>).
    #[ignore_trace]
    pub(crate) database_name: Rc<RefCell<Option<IdbName>>>,

    /// Whether the open request fired `upgradeneeded` (<https://w3c.github.io/IndexedDB/#request-open-request>).
    #[ignore_trace]
    pub(crate) upgraded: Rc<Cell<bool>>,
}

impl IdbRequestBase {
    pub(crate) fn new(
        id: u64,
        transaction: u64,
        source: RequestSource,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let undefined = ec.value_undefined();
        Self {
            event_target: EventTarget::new(ec),
            result: gc_cell_new(undefined, ec),
            id,
            transaction: Rc::new(Cell::new(transaction)),
            source: Rc::new(RefCell::new(source)),
            done: Rc::new(Cell::new(false)),
            error: Rc::new(RefCell::new(None)),
            database_name: Rc::new(RefCell::new(None)),
            upgraded: Rc::new(Cell::new(false)),
        }
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-result>
    pub(crate) fn result(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // If this’s done flag is false, then throw an "InvalidStateError" DOMException.
        if !self.done.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the request has not finished",
                ec,
            ));
        }
        // Return this’s result, or undefined if the request resulted in an error.
        Ok(self.result.get(ec))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-error>
    pub(crate) fn error(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<IdbError>, Types> {
        // If this’s done flag is false, then throw an "InvalidStateError" DOMException.
        if !self.done.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the request has not finished",
                ec,
            ));
        }
        // Return this’s error, or null if no error occurred.
        Ok(self.error.borrow().clone())
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-source>
    pub(crate) fn source(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<RequestSourceObject>, Types> {
        // The source getter steps are to return this’s source, or null if no source is set.
        let transaction_id = self.transaction.get();
        if transaction_id == 0 {
            return Ok(None);
        }
        let source = self.source.borrow().clone();
        with_idb_factory(ec, |factory, ec| {
            let Some(transaction) = factory.find_transaction(transaction_id, ec) else {
                return Ok(None);
            };
            match source {
                RequestSource::None => Ok(None),
                RequestSource::ObjectStore(name) => {
                    let store = transaction.object_store_handle(&name, factory, ec)?;
                    Ok(Some(RequestSourceObject::ObjectStore(store)))
                }
                RequestSource::Index(store_name, index_name) => {
                    let index = transaction.index_handle(&store_name, &index_name, factory, ec)?;
                    match index {
                        Some(index) => Ok(Some(RequestSourceObject::Index(index))),
                        None => Ok(None),
                    }
                }
            }
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-transaction>
    pub(crate) fn transaction(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<IdbTransaction>, Types> {
        // The transaction getter steps are to return this’s transaction.
        let transaction_id = self.transaction.get();
        if transaction_id == 0 {
            return Ok(None);
        }
        with_idb_factory(ec, |factory, ec| {
            Ok(factory.find_transaction(transaction_id, ec))
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-readystate>
    pub(crate) fn ready_state(&self) -> &'static str {
        // The readyState getter steps are to return "pending" if this’s done flag is false, and "done" otherwise.
        if self.done.get() { "done" } else { "pending" }
    }
}

/// <https://w3c.github.io/IndexedDB/#idbrequest>
#[gc_struct]
pub(crate) struct IdbRequest {
    /// <https://w3c.github.io/IndexedDB/#request-construct>
    pub(crate) base: IdbRequestBase,
}

impl IdbRequest {
    pub(crate) fn create(
        base: IdbRequestBase,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbRequest>(IdbRequest { base }, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbRequest>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbRequest creation failed"))
    }
}

/// <https://w3c.github.io/IndexedDB/#request-open-request>
#[gc_struct]
pub(crate) struct IdbOpenDBRequest {
    /// <https://w3c.github.io/IndexedDB/#request-open-request>
    pub(crate) base: IdbRequestBase,
}

impl IdbOpenDBRequest {
    pub(crate) fn create(
        base: IdbRequestBase,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object =
            create_interface_instance::<Types, IdbOpenDBRequest>(IdbOpenDBRequest { base }, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbOpenDBRequest>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbOpenDBRequest creation failed"))
    }
}

/// Create a new request object for `source`, store it in the realm's factory
/// state, and return it.
pub(crate) fn create_request(
    factory: &IdbFactory,
    id: u64,
    transaction: u64,
    source: RequestSource,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbRequest, Types> {
    let base = IdbRequestBase::new(id, transaction, source, ec);
    let request = IdbRequest::create(base, ec)?;
    factory.upsert_script_object(IdbScriptObject::Request(request.clone()), ec);
    Ok(request)
}

pub(crate) fn request_value(
    base: &IdbRequestBase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = base
        .event_target
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("request has no reflector"))?;
    Ok(Types::value_from_object(object))
}

pub(crate) fn database_value(
    database: &IdbDatabase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = database
        .event_target
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("database has no reflector"))?;
    Ok(Types::value_from_object(object))
}

pub(crate) fn transaction_value(
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = transaction
        .event_target
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("transaction has no reflector"))?;
    Ok(Types::value_from_object(object))
}

/// The source handle of <https://w3c.github.io/IndexedDB/#create-a-request-to-retrieve-multiple-items>.
pub(crate) enum RetrieveMultipleItemsSource<'a> {
    ObjectStore(&'a IdbObjectStore),

    Index(&'a IdbIndex),
}

/// <https://w3c.github.io/IndexedDB/#create-a-request-to-retrieve-multiple-items>
pub(crate) fn create_a_request_to_retrieve_multiple_items(
    source_handle: RetrieveMultipleItemsSource<'_>,
    kind: &str,
    query_or_options: Option<&JsValue>,
    count: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let (transaction, source) = with_idb_factory(ec, |factory, ec| {
        // Step 1: Let source be an index or an object store from sourceHandle.
        let (transaction_id, source) = match &source_handle {
            RetrieveMultipleItemsSource::ObjectStore(store) => (
                store.transaction,
                IdbSource::ObjectStore {
                    store: store.name.clone(),
                },
            ),
            RetrieveMultipleItemsSource::Index(index) => (
                index.transaction,
                IdbSource::Index {
                    store: index.store.clone(),
                    index: index.name.clone(),
                },
            ),
        };
        let transaction = factory
            .find_transaction(transaction_id, ec)
            .ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "missing transaction", ec)
            })?;
        let database = factory.find_database(transaction.connection, ec);
        // Step 2: If source has been deleted, throw an "InvalidStateError" DOMException.
        let deleted = match &source_handle {
            RetrieveMultipleItemsSource::ObjectStore(store) => match &database {
                Some(database) => !database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .any(|candidate| candidate.name == store.name),
                None => true,
            },
            RetrieveMultipleItemsSource::Index(index) => match &database {
                Some(database) => database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .find(|candidate| candidate.name == index.store)
                    .is_some_and(|store_schema| {
                        !store_schema
                            .indexes
                            .iter()
                            .any(|candidate| candidate.name == index.name)
                    }),
                None => false,
            },
        };
        if deleted {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the source has been deleted",
                ec,
            ));
        }
        // Step 3: If source is an index and source’s object store has been deleted, throw an "InvalidStateError" DOMException.
        if let RetrieveMultipleItemsSource::Index(index) = &source_handle {
            let store_deleted = match &database {
                Some(database) => !database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .any(|candidate| candidate.name == index.store),
                None => true,
            };
            if store_deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the object store has been deleted",
                    ec,
                ));
            }
        }
        // Step 4: Let transaction be sourceHandle’s transaction.
        // Note: The transaction is resolved before steps 2 and 3 because deletion is checked against its connection’s database.
        // Step 5: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        Ok((transaction, source))
    })?;
    // Step 6: Let range be a key range.
    let mut range = None;
    // Step 7: Let direction be a cursor direction.
    let is_key_range = match query_or_options {
        None => true,
        Some(value) if Types::value_is_undefined(value) || Types::value_is_null(value) => true,
        Some(value) => is_a_potentially_valid_key_range(value, ec)?,
    };
    if is_key_range {
        // Step 8: If running is a potentially valid key range with queryOrOptions is true, then:
        // Step 8.1: Set range to the result of converting a value to a key range with queryOrOptions.  Rethrow any exceptions.
        if let Some(value) = query_or_options {
            range = convert_a_value_to_a_key_range(value, false, ec)?;
        }
        // Step 8.2: Set direction to "next".
    } else {
        // Step 9: Else:
        // Step 9.1: Set range to the result of converting a value to a key range with queryOrOptions["query"].  Rethrow any exceptions.
        let options = query_or_options
            .and_then(Types::value_as_object)
            .ok_or_else(|| ec.new_type_error("queryOrOptions must be an object"))?;
        let query_key = ec.property_key_from_str("query");
        let query_value = ExecutionContext::get(ec, options, query_key)?;
        range = if Types::value_is_undefined(&query_value) || Types::value_is_null(&query_value) {
            None
        } else {
            convert_a_value_to_a_key_range(&query_value, false, ec)?
        };
        // Step 9.2: Set count to queryOrOptions["count"].
        // TODO: The IDBGetAllOptions count member is not read by the bindings.
        // Step 9.3: Set direction to queryOrOptions["direction"].
        // TODO: The IDBGetAllOptions direction member is not modeled by IdbOperation::GetAll.
    }
    // Step 10: Let operation be an algorithm to run.
    // Step 11: If source is an index, set operation to retrieve multiple items from an index with targetRealm, source, range, kind, direction, and count if given.
    // Step 12: Else set operation to retrieve multiple items from an object store with targetRealm, source, range, kind, direction, and count if given.
    let operation = IdbOperation::GetAll {
        source: source.clone(),
        range: range.clone(),
        count,
        key_only: kind == "key",
    };
    let request_source = match &source {
        IdbSource::ObjectStore { store } => RequestSource::ObjectStore(store.clone()),
        IdbSource::Index { store, index } => RequestSource::Index(store.clone(), index.clone()),
    };
    // Step 13: Return the result (an IDBRequest) of running asynchronously execute a request with sourceHandle and operation.
    let request =
        asynchronously_execute_request(&transaction, source, request_source, operation, None, ec)?;
    request_value(&request.base, ec)
}

/// <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>
pub(crate) fn asynchronously_execute_request(
    transaction: &IdbTransaction,
    source: IdbSource,
    request_source: RequestSource,
    operation: IdbOperation,
    existing_request: Option<IdbRequestBase>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbRequest, Types> {
    let info = realm_idb_info(ec)?;
    with_idb_factory(ec, |factory, ec| {
        // Step 1: Let transaction be the transaction associated with source.
        // Note: The caller passes the transaction associated with the source handle.
        // Step 2: Assert: transaction’s state is active.
        // Note: Callers validate the transaction state before invoking this algorithm.
        // Step 3: If request was not given, let request be a new request with source as source.
        let existing = existing_request.is_some();
        let request = if let Some(base) = existing_request {
            IdbRequest { base }
        } else {
            let request_id = factory.allocate_id();
            create_request(factory, request_id, transaction.id, request_source, ec)?
        };
        let request_id = request.base.id;
        // Step 4: Add request to the end of transaction’s request list.
        transaction.request_list.borrow_mut().push(request_id);
        // Step 5: Run these steps in parallel:
        // Step 5.1: Wait until request is the first item in transaction’s request list that is not processed.
        // Step 5.2: Let result be the result of performing operation.
        // Step 5.3: If result is an error and transaction’s state is committing, then run abort a transaction with transaction and result, and terminate these steps.
        // Step 5.4: If result is an error, then revert all changes made by operation.
        // Step 5.5: Set request’s processed flag to true.
        // Step 5.6: Queue a database task to run these steps:
        // Step 5.6.1: Remove request from transaction’s request list.
        // Step 5.6.2: Set request’s done flag to true.
        // Step 5.6.3: If result is an error, then:
        // Step 5.6.3.1: Set request’s result to undefined.
        // Step 5.6.3.2: Set request’s error to result.
        // Step 5.6.3.3: Fire an error event at request.
        // Step 5.6.4: Otherwise:
        // Step 5.6.4.1: Set request’s result to result.
        // Step 5.6.4.2: Set request’s error to undefined.
        // Step 5.6.4.3: Fire a success event at request.
        // Note: Steps 5.1-5.6 run in the network process's IndexedDbManager; the queued task of step 5.6 runs in content in handle_request_success/handle_request_error.
        if existing {
            log_trace(
                ec,
                "AsynchronouslyExecuteRequestAgain",
                vec![request_id.to_string()],
            );
        } else {
            log_trace(
                ec,
                "AsynchronouslyExecuteRequest",
                vec![request_id.to_string(), transaction.id.to_string()],
            );
        }
        // Note: The parallel steps 5.1-5.6 run in the network process's IndexedDbManager; this message adds the request to the transaction's request list and starts operation execution.
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: transaction.id,
                source,
                operation,
            },
        )?;
        // Step 6: Return request.
        Ok(request)
    })
}
