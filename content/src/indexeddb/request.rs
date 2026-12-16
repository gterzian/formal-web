use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{IdbError, IdbName, IdbSource};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::dom::event::EventTarget;
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::{
    log_trace, realm_idb_info, send_indexeddb_request, with_idb_factory,
};
use crate::indexeddb::transaction::IdbTransaction;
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
    pub(crate) event_target: EventTarget,
    pub(crate) result: GcCell<JsValue>,
    #[ignore_trace]
    pub(crate) id: u64,
    #[ignore_trace]
    pub(crate) transaction: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) source: Rc<RefCell<RequestSource>>,
    #[ignore_trace]
    pub(crate) done: Rc<Cell<bool>>,
    #[ignore_trace]
    pub(crate) error: Rc<RefCell<Option<IdbError>>>,
    #[ignore_trace]
    pub(crate) database_name: Rc<RefCell<Option<IdbName>>>,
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
    factory.upsert_request(request.clone(), ec);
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

/// <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>
pub(crate) fn asynchronously_execute_request(
    transaction: &IdbTransaction,
    source: IdbSource,
    request_source: RequestSource,
    operation: ipc_messages::indexeddb::IdbOperation,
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
            let request_id = factory.alloc_request_id();
            create_request(factory, request_id, transaction.id, request_source, ec)?
        };
        let request_id = request.base.id;
        // Step 4: Add request to the end of transaction’s request list.
        transaction.request_list.borrow_mut().push(request_id);
        // Step 5: Run these steps in parallel:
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
            ipc_messages::indexeddb::Request::ExecuteRequest {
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
