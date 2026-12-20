use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbCursorDirection, IdbError, IdbGetAllKind, IdbKeyRange, IdbName, IdbOperation, IdbSource,
    IndexedDbRequest,
};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::dom::event::EventTarget;
use crate::indexeddb::cursor::IdbCursor;
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::factory::{IdbFactory, IdbScriptObject};
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::key_range::{
    convert_a_value_to_a_key_range, is_a_potentially_valid_key_range,
};
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::{
    realm_idb_info, send_indexeddb_request, trace_state_id, with_idb_factory,
};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;
use crate::webidl::enforce_range_unsigned_long;

type JsValue = <Types as JsTypes>::JsValue;

/// The source object of an IDBRequest.
#[gc_struct]
pub(crate) enum RequestSourceObject {
    ObjectStore(IdbObjectStore),
    Index(IdbIndex),
    Cursor(IdbCursor),
}

/// <https://w3c.github.io/IndexedDB/#idbrequest>
#[gc_struct]
pub(crate) struct IdbRequest {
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

    /// The IDBTransaction script object this request belongs to.
    pub(crate) transaction_object: GcCell<Option<IdbTransaction>>,

    /// <https://w3c.github.io/IndexedDB/#request-source>
    pub(crate) source: GcCell<Option<RequestSourceObject>>,

    /// <https://w3c.github.io/IndexedDB/#request-done-flag>
    #[ignore_trace]
    pub(crate) done: Rc<Cell<bool>>,

    /// <https://w3c.github.io/IndexedDB/#request-error>
    #[ignore_trace]
    pub(crate) error: Rc<RefCell<Option<IdbError>>>,

    /// Whether the open request fired `upgradeneeded` (<https://w3c.github.io/IndexedDB/#request-open-request>).
    #[ignore_trace]
    pub(crate) upgraded: Rc<Cell<bool>>,
}

impl IdbRequest {
    pub(crate) fn new(
        id: u64,
        transaction: u64,
        source: Option<RequestSourceObject>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let undefined = ec.value_undefined();
        Self {
            event_target: EventTarget::new(ec),
            result: gc_cell_new(undefined, ec),
            id,
            transaction: Rc::new(Cell::new(transaction)),
            transaction_object: gc_cell_new(None, ec),
            source: gc_cell_new(source, ec),
            done: Rc::new(Cell::new(false)),
            error: Rc::new(RefCell::new(None)),
            upgraded: Rc::new(Cell::new(false)),
        }
    }

    /// The associated transaction script object, if the request has one.
    pub(crate) fn transaction_object(
        &self,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbTransaction> {
        if let Some(transaction) = self.transaction_object.get(ec) {
            return Some(transaction);
        }
        let transaction_id = self.transaction.get();
        if transaction_id == 0 {
            return None;
        }
        factory.find_transaction(transaction_id, ec)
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
        Ok(self.source.get(ec))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-transaction>
    pub(crate) fn transaction(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<IdbTransaction>, Types> {
        // The transaction getter steps are to return this’s transaction.
        if self.transaction.get() == 0 {
            return Ok(None);
        }
        with_idb_factory(ec, |factory, ec| Ok(self.transaction_object(factory, ec)))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrequest-readystate>
    pub(crate) fn ready_state(&self) -> &'static str {
        // The readyState getter steps are to return "pending" if this’s done flag is false, and "done" otherwise.
        if self.done.get() { "done" } else { "pending" }
    }

    pub(crate) fn create(
        request: Self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbRequest>(request, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbRequest>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbRequest creation failed"))
    }
}

/// <https://w3c.github.io/IndexedDB/#idbopendbrequest>
#[gc_struct]
pub(crate) struct IdbOpenDBRequest {
    /// <https://w3c.github.io/IndexedDB/#idbrequest>
    pub(crate) request: IdbRequest,

    /// The database name the open request was created with (<https://w3c.github.io/IndexedDB/#dom-idbfactory-open>).
    #[ignore_trace]
    pub(crate) database_name: IdbName,
}

impl IdbOpenDBRequest {
    pub(crate) fn new(
        id: u64,
        database_name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            request: IdbRequest::new(id, 0, None, ec),
            database_name,
        }
    }

    pub(crate) fn create(
        id: u64,
        database_name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbOpenDBRequest>(
            Self::new(id, database_name, ec),
            ec,
        )?;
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
    transaction: Option<&IdbTransaction>,
    source: Option<RequestSourceObject>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbRequest, Types> {
    let transaction_id = transaction.map(|transaction| transaction.id).unwrap_or(0);
    let request = IdbRequest::new(id, transaction_id, source, ec);
    request.transaction_object.set(transaction.cloned(), ec);
    let request = IdbRequest::create(request, ec)?;
    factory.upsert_script_object(IdbScriptObject::Request(request.clone()), ec);
    Ok(request)
}

pub(crate) fn request_value(
    request: &IdbRequest,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = request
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

fn resolve_retrieve_multiple_items_source(
    source_handle: RetrieveMultipleItemsSource<'_>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(IdbTransaction, IdbSource, RequestSourceObject), Types> {
    with_idb_factory(ec, |factory, ec| {
        // Step 1: Let source be an index or an object store from sourceHandle.
        let (transaction_id, source) = match &source_handle {
            RetrieveMultipleItemsSource::ObjectStore(store) => (
                store.transaction,
                IdbSource::ObjectStore {
                    store: store.name_value(),
                },
            ),
            RetrieveMultipleItemsSource::Index(index) => (
                index.transaction,
                IdbSource::Index {
                    store: index.store_value(),
                    index: index.name_value(),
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
                    .any(|candidate| candidate.name == store.name_value()),
                None => true,
            },
            RetrieveMultipleItemsSource::Index(index) => match &database {
                Some(database) => database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .find(|candidate| candidate.name == index.store_value())
                    .is_some_and(|store_schema| {
                        !store_schema
                            .indexes
                            .iter()
                            .any(|candidate| candidate.name == index.name_value())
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
                    .any(|candidate| candidate.name == index.store_value()),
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
        let source_object = match &source_handle {
            RetrieveMultipleItemsSource::ObjectStore(store) => {
                RequestSourceObject::ObjectStore((*store).clone())
            }
            RetrieveMultipleItemsSource::Index(index) => {
                RequestSourceObject::Index((*index).clone())
            }
        };
        Ok((transaction, source, source_object))
    })
}

#[allow(clippy::too_many_arguments)]
fn create_retrieve_multiple_items_request(
    transaction: &IdbTransaction,
    source: IdbSource,
    source_object: RequestSourceObject,
    kind: IdbGetAllKind,
    range: Option<IdbKeyRange>,
    count: Option<u64>,
    direction: IdbCursorDirection,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 10: Let operation be an algorithm to run.
    // Step 11: If source is an index, set operation to retrieve multiple items from an index with targetRealm, source, range, kind, direction, and count if given.
    // Step 12: Else set operation to retrieve multiple items from an object store with targetRealm, source, range, kind, direction, and count if given.
    let operation = IdbOperation::GetAll {
        source: source.clone(),
        range,
        count,
        direction,
        kind,
    };
    // Step 13: Return the result (an IDBRequest) of running asynchronously execute a request with sourceHandle and operation.
    let request = asynchronously_execute_request(
        transaction,
        source,
        Some(source_object),
        operation,
        None,
        ec,
    )?;
    request_value(&request, ec)
}

/// <https://w3c.github.io/IndexedDB/#create-a-request-to-retrieve-multiple-items>
pub(crate) fn create_a_request_to_retrieve_multiple_items(
    source_handle: RetrieveMultipleItemsSource<'_>,
    kind: &str,
    query_or_options: Option<&JsValue>,
    count: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let (transaction, source, source_object) =
        resolve_retrieve_multiple_items_source(source_handle, ec)?;
    // Step 6: Let range be a key range.
    let mut range = None;
    // Step 7: Let direction be a cursor direction.
    let mut direction = IdbCursorDirection::Next;
    let mut count = count;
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
        let query_value = ExecutionContext::get(ec, options.clone(), query_key)?;
        range = if Types::value_is_undefined(&query_value) || Types::value_is_null(&query_value) {
            None
        } else {
            convert_a_value_to_a_key_range(&query_value, false, ec)?
        };
        // Step 9.2: Set count to queryOrOptions["count"].
        let count_key = ec.property_key_from_str("count");
        let count_value = ExecutionContext::get(ec, options.clone(), count_key)?;
        count = if Types::value_is_undefined(&count_value) {
            None
        } else {
            Some(u64::from(enforce_range_unsigned_long(&count_value, ec)?))
                .filter(|count| *count != 0)
        };
        // Step 9.3: Set direction to queryOrOptions["direction"].
        let direction_key = ec.property_key_from_str("direction");
        let direction_value = ExecutionContext::get(ec, options, direction_key)?;
        direction = if Types::value_is_undefined(&direction_value) {
            IdbCursorDirection::Next
        } else {
            let direction_string = ec.to_rust_string(direction_value)?;
            IdbCursorDirection::parse(&direction_string)
                .ok_or_else(|| ec.new_type_error("the cursor direction is not valid"))?
        };
    }
    let kind = match kind {
        "key" => IdbGetAllKind::Key,
        "record" => IdbGetAllKind::Record,
        _ => IdbGetAllKind::Value,
    };
    create_retrieve_multiple_items_request(
        &transaction,
        source,
        source_object,
        kind,
        range,
        count,
        direction,
        ec,
    )
}

pub(crate) fn create_a_request_to_retrieve_multiple_items_with_options(
    source_handle: RetrieveMultipleItemsSource<'_>,
    kind: IdbGetAllKind,
    query: Option<&JsValue>,
    count: Option<u64>,
    direction: IdbCursorDirection,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let (transaction, source, source_object) =
        resolve_retrieve_multiple_items_source(source_handle, ec)?;
    let range = match query {
        Some(value) => convert_a_value_to_a_key_range(value, false, ec)?,
        None => None,
    };
    create_retrieve_multiple_items_request(
        &transaction,
        source,
        source_object,
        kind,
        range,
        count,
        direction,
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>
pub(crate) fn asynchronously_execute_request(
    transaction: &IdbTransaction,
    source: IdbSource,
    source_object: Option<RequestSourceObject>,
    operation: IdbOperation,
    existing_request: Option<IdbRequest>,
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
        let request = if let Some(request) = existing_request {
            request
        } else {
            let request_id = factory.allocate_id();
            create_request(factory, request_id, Some(transaction), source_object, ec)?
        };
        let request_id = request.id;
        // Step 4: Add request to the end of transaction’s request list.
        // Note: the request list is parallel state; the ExecuteRequest message adds the request to it in net.
        // Step 5: Run these steps in parallel:
        // Note: Steps 5.1-5.6 run in the network process's IndexedDbManager; the queued task of step 5.6 runs in content in handle_request_success/handle_request_error.
        let request_trace_id = trace_state_id(ec, request_id);
        if existing {
            log_tla_event(
                ec,
                "IndexedDB",
                "AsynchronouslyExecuteRequestAgain",
                vec![request_trace_id],
            );
        } else {
            let transaction_trace_id = trace_state_id(ec, transaction.id);
            log_tla_event(
                ec,
                "IndexedDB",
                "AsynchronouslyExecuteRequest",
                vec![request_trace_id, transaction_trace_id],
            );
        }
        send_indexeddb_request(
            ec,
            IndexedDbRequest::ExecuteRequest {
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
