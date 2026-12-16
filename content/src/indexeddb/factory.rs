use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{IdbKey, IdbName, Request as NetworkIndexedDbRequest};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, PromiseResolvers, gc_struct};
use uuid::Uuid;

use crate::indexeddb::cursor::{IdbCursor, IdbCursorWithValue};
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::events::HandlerCompletion;
use crate::indexeddb::key::{compare_two_keys, convert_value_to_key};
use crate::indexeddb::realm::{log_trace, realm_idb_info, send_indexeddb_request};
use crate::indexeddb::request::{IdbOpenDBRequest, IdbRequest, IdbRequestBase, RequestSource};
use crate::indexeddb::transaction::IdbTransaction;
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;
use crate::webidl::rejected_promise;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// Promise resolvers captured for <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>.
#[gc_struct]
pub(crate) struct PendingPromise {
    /// Captured promise id returned by the parallel step and queued task (<https://w3c.github.io/IndexedDB/#dom-idbfactory-databases> step 4).
    #[ignore_trace]
    pub(crate) id: u64,

    /// Resolvers for the promise created in step 3 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>.
    pub(crate) resolvers: PromiseResolvers<Types>,
}

/// Script objects and captured algorithm variables held by an `IDBFactory`.
/// The spec's `IDBFactory` interface has no internal slots: every variant is a
/// script object created at the start of an algorithm, captured across the
/// parallel steps in the network process, and looked up again by its captured
/// id when the network process queues the continuation task back on the event
/// loop (for example <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>).
#[gc_struct]
pub(crate) enum IdbScriptObject {
    /// <https://w3c.github.io/IndexedDB/#idbrequest>
    Request(IdbRequest),

    /// <https://w3c.github.io/IndexedDB/#idbopendbrequest>
    OpenRequest(IdbOpenDBRequest),

    /// <https://w3c.github.io/IndexedDB/#idbdatabase>
    Database(IdbDatabase),

    /// <https://w3c.github.io/IndexedDB/#idbtransaction>
    Transaction(IdbTransaction),

    /// Captured <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases> promise.
    Promise(PendingPromise),

    /// <https://w3c.github.io/IndexedDB/#idbcursor>
    Cursor(IdbCursor),

    /// <https://w3c.github.io/IndexedDB/#idbcursorwithvalue>
    CursorWithValue(IdbCursorWithValue),
}

/// <https://w3c.github.io/IndexedDB/#idbfactory>
#[gc_struct]
pub(crate) struct IdbFactory {
    /// The `IDBFactory` platform object's JS wrapper (<https://w3c.github.io/IndexedDB/#idbfactory>).
    pub(crate) reflector: Option<JsObject>,

    /// Captured variables of the factory's algorithms: the script objects created
    /// at the start of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>,
    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>,
    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases> and the
    /// handle-returning algorithms, held while the parallel steps and the queued
    /// task that resumes on the event loop refer back to their captured ids.
    pub(crate) objects: GcCell<Vec<IdbScriptObject>>,

    /// Identity this factory's captured state carries into the parallel steps in
    /// the network process.  An algorithm such as
    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-open> creates its local
    /// script object in `objects`, allocates its id from the kind's counter,
    /// and sends `(factory_id, id)` with the message to net; net creates the
    /// matching parallel state under that pair and queues the continuation task
    /// back with the local id, which content looks up in `objects`.
    #[ignore_trace]
    pub(crate) factory_id: Uuid,

    /// Counter allocating captured open request ids (<https://w3c.github.io/IndexedDB/#dom-idbfactory-open> and <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>).
    #[ignore_trace]
    pub(crate) next_open: Rc<Cell<u64>>,

    /// Counter allocating captured request ids (<https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>).
    #[ignore_trace]
    pub(crate) next_request: Rc<Cell<u64>>,

    /// Counter allocating captured promise ids (<https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>).
    #[ignore_trace]
    pub(crate) next_promise: Rc<Cell<u64>>,

    /// Counter allocating captured transaction ids, offset from open request ids so an upgrade transaction can reuse its open request id (<https://w3c.github.io/IndexedDB/#transaction-construct>).
    #[ignore_trace]
    pub(crate) next_transaction: Rc<Cell<u64>>,

    /// Captured post-event steps of the Indexed Database event awaiting the
    /// microtask checkpoint (<https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>).
    #[ignore_trace]
    pub(crate) pending_handler_completion: Rc<RefCell<Option<HandlerCompletion>>>,
}

impl IdbFactory {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>) -> Self {
        Self {
            reflector: None,
            objects: gc_cell_new(Vec::new(), ec),
            factory_id: Uuid::new_v4(),
            next_open: Rc::new(Cell::new(1)),
            next_request: Rc::new(Cell::new(1)),
            next_promise: Rc::new(Cell::new(1)),
            next_transaction: Rc::new(Cell::new(1_000_000)),
            pending_handler_completion: Rc::new(RefCell::new(None)),
        }
    }

    pub(crate) fn create(ec: &mut dyn ExecutionContext<Types>) -> Completion<Self, Types> {
        let factory = Self::new(ec);
        let object = create_interface_instance::<Types, IdbFactory>(factory, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbFactory>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbFactory creation failed"))
    }

    /// Allocates a new open request id.
    pub(crate) fn allocate_open_id(&self) -> u64 {
        let id = self.next_open.get();
        self.next_open.set(id + 1);
        id
    }

    /// Allocates a new request id.
    pub(crate) fn allocate_request_id(&self) -> u64 {
        let id = self.next_request.get();
        self.next_request.set(id + 1);
        id
    }

    /// Allocates a new promise id.
    pub(crate) fn allocate_promise_id(&self) -> u64 {
        let id = self.next_promise.get();
        self.next_promise.set(id + 1);
        id
    }

    /// Allocates a new transaction id.
    pub(crate) fn allocate_transaction_id(&self) -> u64 {
        let id = self.next_transaction.get();
        self.next_transaction.set(id + 1);
        id
    }

    pub(crate) fn upsert_request(&self, request: IdbRequest, ec: &mut dyn ExecutionContext<Types>) {
        let id = request.base.id;
        let mut objects = self.objects.borrow_mut(ec);
        if let Some(IdbScriptObject::Request(existing)) = objects.iter_mut().find(
            |entry| matches!(entry, IdbScriptObject::Request(request) if request.base.id == id),
        ) {
            *existing = request;
        } else {
            objects.push(IdbScriptObject::Request(request));
        }
    }

    pub(crate) fn upsert_open_request(
        &self,
        request: IdbOpenDBRequest,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let id = request.base.id;
        let mut objects = self.objects.borrow_mut(ec);
        if let Some(IdbScriptObject::OpenRequest(existing)) = objects.iter_mut().find(
            |entry| matches!(entry, IdbScriptObject::OpenRequest(request) if request.base.id == id),
        ) {
            *existing = request;
        } else {
            objects.push(IdbScriptObject::OpenRequest(request));
        }
    }

    pub(crate) fn upsert_database(
        &self,
        database: IdbDatabase,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let connection = database.connection;
        let mut objects = self.objects.borrow_mut(ec);
        if let Some(IdbScriptObject::Database(existing)) = objects.iter_mut().find(|entry| {
            matches!(entry, IdbScriptObject::Database(database) if database.connection == connection)
        }) {
            *existing = database;
        } else {
            objects.push(IdbScriptObject::Database(database));
        }
    }

    pub(crate) fn upsert_transaction(
        &self,
        transaction: IdbTransaction,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let id = transaction.id;
        let mut objects = self.objects.borrow_mut(ec);
        if let Some(IdbScriptObject::Transaction(existing)) = objects.iter_mut().find(|entry| {
            matches!(entry, IdbScriptObject::Transaction(transaction) if transaction.id == id)
        }) {
            *existing = transaction;
        } else {
            objects.push(IdbScriptObject::Transaction(transaction));
        }
    }

    pub(crate) fn add_pending_promise(
        &self,
        promise: PendingPromise,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.objects
            .borrow_mut(ec)
            .push(IdbScriptObject::Promise(promise));
    }

    pub(crate) fn take_pending_promise(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<PromiseResolvers<Types>> {
        let mut objects = self.objects.get(ec);
        let position = objects.iter().position(
            |entry| matches!(entry, IdbScriptObject::Promise(promise) if promise.id == id),
        )?;
        let removed = objects.remove(position);
        self.objects.set(objects, ec);
        match removed {
            IdbScriptObject::Promise(promise) => Some(promise.resolvers),
            _ => None,
        }
    }

    pub(crate) fn add_cursor(&self, cursor: IdbCursor, ec: &mut dyn ExecutionContext<Types>) {
        self.objects
            .borrow_mut(ec)
            .push(IdbScriptObject::Cursor(cursor));
    }

    pub(crate) fn add_cursor_with_value(
        &self,
        cursor: IdbCursorWithValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.objects
            .borrow_mut(ec)
            .push(IdbScriptObject::CursorWithValue(cursor));
    }

    pub(crate) fn all_open_requests(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<IdbOpenDBRequest> {
        self.objects
            .get(ec)
            .into_iter()
            .filter_map(|entry| match entry {
                IdbScriptObject::OpenRequest(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn find_request_base(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbRequestBase> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match entry {
                IdbScriptObject::Request(request) if request.base.id == id => Some(request.base),
                _ => None,
            })
    }

    pub(crate) fn find_open_request_base(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbRequestBase> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match entry {
                IdbScriptObject::OpenRequest(request) if request.base.id == id => {
                    Some(request.base)
                }
                _ => None,
            })
    }

    pub(crate) fn find_transaction(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbTransaction> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match entry {
                IdbScriptObject::Transaction(transaction) if transaction.id == id => {
                    Some(transaction)
                }
                _ => None,
            })
    }

    pub(crate) fn find_database(
        &self,
        connection: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbDatabase> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match entry {
                IdbScriptObject::Database(database) if database.connection == connection => {
                    Some(database)
                }
                _ => None,
            })
    }

    pub(crate) fn all_transactions(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<IdbTransaction> {
        self.objects
            .get(ec)
            .into_iter()
            .filter_map(|entry| match entry {
                IdbScriptObject::Transaction(transaction) => Some(transaction),
                _ => None,
            })
            .collect()
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>
    pub(crate) fn open(
        &self,
        name: IdbName,
        version: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbOpenDBRequest, Types> {
        // Step 1: If version is 0 (zero), throw a TypeError.
        if version.is_some_and(|version| version == 0) {
            return Err(ec.new_type_error("The version provided is 0"));
        }
        // Step 2: Let environment be this’s relevant settings object.
        let info = realm_idb_info(ec)?;
        // Step 3: Let storageKey be the result of running obtain a storage key given environment. If failure is returned, then throw a "SecurityError" DOMException and abort these steps.
        let Some(storage_key) = info.storage_key else {
            return Err(dom_exception_named_value(
                "SecurityError",
                "the origin is opaque",
                ec,
            ));
        };
        // Step 4: Let request be a new open request.
        // Note: The spec's open request is split across processes: content creates the IDBOpenDBRequest script object with a captured id here; the network process creates the request-open-request parallel state under (factory_id, id) and queues the task that resumes this request on the event loop.
        let id = self.allocate_open_id();
        let base = IdbRequestBase::new(id, 0, RequestSource::None, ec);
        *base.database_name.borrow_mut() = Some(name.clone());
        let request = IdbOpenDBRequest::create(base, ec)?;
        self.upsert_open_request(request.clone(), ec);
        // Step 5: Run these steps in parallel:
        // Step 5.1: Let result be the result of opening a database connection, with storageKey, name, version if given and undefined otherwise, and request.
        // Step 5.2: Set request’s processed flag to true.
        // Step 5.3: Queue a database task to run these steps:
        // Step 5.3.1: If result is an error, then:
        // Step 5.3.1.1: Set request’s result to undefined.
        // Step 5.3.1.2: Set request’s error to result.
        // Step 5.3.1.3: Set request’s done flag to true.
        // Step 5.3.1.4: Fire an event named error at request with its bubbles and cancelable attributes initialized to true.
        // Step 5.3.2: Otherwise:
        // Step 5.3.2.1: Set request’s result to result.
        // Step 5.3.2.2: Set request’s done flag to true.
        // Step 5.3.2.3: Fire an event named success at request.
        // Note: Steps 5.1-5.3 run in the network process; the step 5.3 tasks run in content in handle_open_error and handle_open_success.
        log_trace(
            ec,
            "IDBFactoryOpen",
            vec![
                id.to_string(),
                "e1".to_owned(),
                name.to_rust_string(),
                version.unwrap_or(0).to_string(),
            ],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::Open {
                reply: info.reply,
                open_request: id,
                env: info.env,
                storage_key,
                name,
                version,
            },
        )?;
        // Step 6: Return a new IDBOpenDBRequest object for request.
        Ok(request)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>
    pub(crate) fn delete_database(
        &self,
        name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbOpenDBRequest, Types> {
        // Step 1: Let environment be this’s relevant settings object.
        let info = realm_idb_info(ec)?;
        // Step 2: Let storageKey be the result of running obtain a storage key given environment. If failure is returned, then throw a "SecurityError" DOMException and abort these steps.
        let Some(storage_key) = info.storage_key else {
            return Err(dom_exception_named_value(
                "SecurityError",
                "the origin is opaque",
                ec,
            ));
        };
        // Step 3: Let request be a new open request.
        // Note: The spec's open request is split across processes: content creates the IDBOpenDBRequest script object with a captured id here; the network process creates the request-open-request parallel state under (factory_id, id) and queues the task that resumes this request on the event loop.
        let id = self.allocate_open_id();
        let base = IdbRequestBase::new(id, 0, RequestSource::None, ec);
        *base.database_name.borrow_mut() = Some(name.clone());
        let request = IdbOpenDBRequest::create(base, ec)?;
        self.upsert_open_request(request.clone(), ec);
        // Step 4: Run these steps in parallel:
        // Step 4.1: Let result be the result of deleting a database, with storageKey, name, and request.
        // Step 4.2: Set request’s processed flag to true.
        // Step 4.3: Queue a database task to run these steps:
        // Step 4.3.1: If result is an error, set request’s error to result, set request’s done flag to true, and fire an event named error at request with its bubbles and cancelable attributes initialized to true.
        // Step 4.3.2: Otherwise, set request’s result to undefined, set request’s done flag to true, and fire a version change event named success at request with result and null.
        // Note: Steps 4.1-4.3 run in the network process; the step 4.3 tasks run in content in handle_open_error and handle_delete_success.
        log_trace(
            ec,
            "IDBFactoryDeleteDatabase",
            vec![id.to_string(), "e1".to_owned(), name.to_rust_string()],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::DeleteDatabase {
                reply: info.reply,
                open_request: id,
                env: info.env,
                storage_key,
                name,
            },
        )?;
        // Step 5: Return a new IDBOpenDBRequest object for request.
        Ok(request)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>
    pub(crate) fn databases(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let environment be this’s relevant settings object.
        let info = realm_idb_info(ec)?;
        // Step 2: Let storageKey be the result of running obtain a storage key given environment. If failure is returned, then return a promise rejected with a "SecurityError" DOMException.
        let Some(storage_key) = info.storage_key else {
            let error = dom_exception_named_value("SecurityError", "the origin is opaque", ec);
            let promise = rejected_promise(error, ec)?;
            return Ok(Types::value_from_object(promise));
        };
        // Step 3: Let p be a new promise.
        let (promise_value, resolvers) = ec.new_promise_pending()?;
        // Step 4: Run these steps in parallel:
        // Step 4.1: Let databases be the set of databases in storageKey. If this cannot be determined for any reason, then queue a database task to reject p with an appropriate error (e.g. an "UnknownError" DOMException) and terminate these steps.
        // Step 4.2: Let result be a new list.
        // Step 4.3: For each db of databases:
        // Step 4.3.1: If db’s version is 0, then continue.
        // Step 4.3.2: Let info be a new IDBDatabaseInfo dictionary.
        // Step 4.3.3: Set info’s name dictionary member to db’s name.
        // Step 4.3.4: Set info’s version dictionary member to db’s version.
        // Step 4.3.5: Append info to result.
        // Step 4.4: Queue a database task to resolve p with result.
        // Note: Steps 4.1-4.4 run in the network process; the step 4.4 task runs in content in handle_settle_databases.
        let id = self.allocate_promise_id();
        self.add_pending_promise(PendingPromise { id, resolvers }, ec);
        log_trace(
            ec,
            "IDBFactoryDatabases",
            vec![id.to_string(), "e1".to_owned()],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::Databases {
                reply: info.reply,
                promise: id,
                env: info.env,
                storage_key,
            },
        )?;
        // Step 5: Return p.
        Ok(promise_value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-cmp>
    pub(crate) fn cmp(
        &self,
        first: &JsValue,
        second: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<i16, Types> {
        // Step 1: Let a be the result of converting a value to a key with first. Rethrow any exceptions.
        let first_key: IdbKey = convert_value_to_key(first, ec)?;
        // Step 2: If a is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 3: Let b be the result of converting a value to a key with second. Rethrow any exceptions.
        let second_key = convert_value_to_key(second, ec)?;
        // Step 4: If b is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 5: Return the results of comparing two keys with a and b.
        let ordering = compare_two_keys(&first_key, &second_key);
        Ok(match ordering {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })
    }
}
