use std::cell::Cell;
use std::rc::Rc;

use ipc_messages::indexeddb::{IdbKey, IdbName, IndexedDbRequest};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, PromiseResolvers, gc_struct};
use uuid::Uuid;

use crate::indexeddb::cursor::{IdbCursor, IdbCursorWithValue};
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::key::{compare_two_keys, convert_value_to_key};
use crate::indexeddb::realm::{
    realm_idb_info, realm_storage_key, send_indexeddb_request, trace_environment_id, trace_state_id,
};
use crate::indexeddb::request::{IdbOpenDBRequest, IdbRequest};
use crate::indexeddb::transaction::IdbTransaction;
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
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

    /// Identity attached to the captured state in the parallel steps in the
    /// network process.  For an algorithm such as
    /// <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>, the local script
    /// object is created in `objects`, its id is allocated from the factory's
    /// counter, and `(factory_id, id)` is sent with the message to net; net
    /// creates the matching parallel state under that pair and queues the
    /// continuation task back with the local id, which content looks up in
    /// `objects`.
    #[ignore_trace]
    pub(crate) factory_id: Uuid,

    /// Counter allocating captured open request, request, promise and
    /// transaction ids (<https://w3c.github.io/IndexedDB/#idbfactory>).
    #[ignore_trace]
    pub(crate) next_id: Rc<Cell<u64>>,
}

impl IdbFactory {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>, next_id: Rc<Cell<u64>>) -> Self {
        Self {
            reflector: None,
            objects: gc_cell_new(Vec::new(), ec),
            factory_id: Uuid::new_v4(),
            next_id,
        }
    }

    pub(crate) fn create(
        ec: &mut dyn ExecutionContext<Types>,
        next_id: Rc<Cell<u64>>,
    ) -> Completion<Self, Types> {
        let factory = Self::new(ec, next_id);
        let object = create_interface_instance::<Types, IdbFactory>(factory, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbFactory>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbFactory creation failed"))
    }

    /// Allocates a new captured id.
    pub(crate) fn allocate_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    /// Inserts or replaces a captured script object in the factory's state.
    pub(crate) fn upsert_script_object(
        &self,
        object: IdbScriptObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let mut objects = self.objects.borrow_mut(ec);
        let position = objects.iter().position(|entry| match (entry, &object) {
            (IdbScriptObject::Request(existing), IdbScriptObject::Request(incoming)) => {
                existing.id == incoming.id
            }
            (IdbScriptObject::OpenRequest(existing), IdbScriptObject::OpenRequest(incoming)) => {
                existing.request.id == incoming.request.id
            }
            (IdbScriptObject::Database(existing), IdbScriptObject::Database(incoming)) => {
                existing.connection == incoming.connection
            }
            (IdbScriptObject::Transaction(existing), IdbScriptObject::Transaction(incoming)) => {
                existing.id == incoming.id
            }
            (IdbScriptObject::Promise(existing), IdbScriptObject::Promise(incoming)) => {
                existing.id == incoming.id
            }
            _ => false,
        });
        match position {
            Some(position) => objects[position] = object,
            None => objects.push(object),
        }
    }

    pub(crate) fn take_pending_promise(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<PromiseResolvers<Types>> {
        let position = {
            let objects = self.objects.borrow(ec);
            objects.iter().position(
                |entry| matches!(entry, IdbScriptObject::Promise(promise) if promise.id == id),
            )?
        };
        let removed = self.objects.remove(position, ec);
        match &removed {
            IdbScriptObject::Promise(promise) => Some(promise.resolvers.clone()),
            _ => None,
        }
    }

    pub(crate) fn all_open_requests(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<IdbOpenDBRequest> {
        self.objects
            .get(ec)
            .into_iter()
            .filter_map(|entry| match &entry {
                IdbScriptObject::OpenRequest(request) => Some(request.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn expect_request(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> IdbRequest {
        let request = self.find_request(id, ec);
        assert!(
            request.is_some(),
            "IndexedDB script object invariant: request {id} has no script object"
        );
        match request {
            Some(request) => request,
            None => unreachable!("checked by the assertion above"),
        }
    }

    pub(crate) fn find_request(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbRequest> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match &entry {
                IdbScriptObject::Request(request) if request.id == id => Some(request.clone()),
                _ => None,
            })
    }

    pub(crate) fn expect_open_request(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> IdbOpenDBRequest {
        let open_request = self.find_open_request(id, ec);
        assert!(
            open_request.is_some(),
            "IndexedDB script object invariant: open request {id} has no script object"
        );
        match open_request {
            Some(open_request) => open_request,
            None => unreachable!("checked by the assertion above"),
        }
    }

    pub(crate) fn find_open_request(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbOpenDBRequest> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match &entry {
                IdbScriptObject::OpenRequest(request) if request.request.id == id => {
                    Some(request.clone())
                }
                _ => None,
            })
    }

    pub(crate) fn expect_transaction(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> IdbTransaction {
        let transaction = self.find_transaction(id, ec);
        assert!(
            transaction.is_some(),
            "IndexedDB script object invariant: transaction {id} has no script object"
        );
        match transaction {
            Some(transaction) => transaction,
            None => unreachable!("checked by the assertion above"),
        }
    }

    pub(crate) fn find_transaction(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbTransaction> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match &entry {
                IdbScriptObject::Transaction(transaction) if transaction.id == id => {
                    Some(transaction.clone())
                }
                _ => None,
            })
    }

    pub(crate) fn expect_database(
        &self,
        connection: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> IdbDatabase {
        let database = self.find_database(connection, ec);
        assert!(
            database.is_some(),
            "IndexedDB script object invariant: connection {connection} has no IDBDatabase script object"
        );
        match database {
            Some(database) => database,
            None => unreachable!("checked by the assertion above"),
        }
    }

    pub(crate) fn find_database(
        &self,
        connection: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbDatabase> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match &entry {
                IdbScriptObject::Database(database) if database.connection == connection => {
                    Some(database.clone())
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
            .filter_map(|entry| match &entry {
                IdbScriptObject::Transaction(transaction) => Some(transaction.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn find_cursor(
        &self,
        request: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbCursor> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match &entry {
                IdbScriptObject::Cursor(cursor) if cursor.request.get(ec).id == request => {
                    Some(cursor.clone())
                }
                IdbScriptObject::CursorWithValue(cursor)
                    if cursor.cursor.request.get(ec).id == request =>
                {
                    Some(cursor.cursor.clone())
                }
                _ => None,
            })
    }

    pub(crate) fn remove_open_request(&self, id: u64, ec: &mut dyn ExecutionContext<Types>) {
        self.objects.borrow_mut(ec).retain(|entry| {
            !matches!(
                entry,
                IdbScriptObject::OpenRequest(request) if request.request.id == id
            )
        });
    }

    pub(crate) fn prune_transaction(&self, id: u64, ec: &mut dyn ExecutionContext<Types>) {
        self.objects.borrow_mut(ec).retain(|entry| match entry {
            IdbScriptObject::Transaction(transaction) => transaction.id != id,
            IdbScriptObject::Request(request) => request.transaction.get() != id,
            IdbScriptObject::Cursor(cursor) => cursor.transaction != id,
            IdbScriptObject::CursorWithValue(cursor) => cursor.cursor.transaction != id,
            _ => true,
        });
    }

    pub(crate) fn connection_ids_for_force_close(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<u64> {
        let mut ids = Vec::new();
        for entry in self.objects.get(ec) {
            match &entry {
                IdbScriptObject::Database(database) if !ids.contains(&database.connection) => {
                    ids.push(database.connection);
                }
                IdbScriptObject::OpenRequest(request) if !ids.contains(&request.request.id) => {
                    ids.push(request.request.id);
                }
                _ => {}
            }
        }
        ids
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
        // Step 3: Let storageKey be the result of running obtain a storage key given environment. If failure is returned, then throw a "SecurityError" DOMException and abort these steps.
        let Some(storage_key) = realm_storage_key(ec)? else {
            return Err(dom_exception_named_value(
                "SecurityError",
                "the origin is opaque",
                ec,
            ));
        };
        let info = realm_idb_info(ec)?;
        // Step 4: Let request be a new open request.
        // Note: The spec's open request is split across processes: content creates the IDBOpenDBRequest script object with a captured id here; the network process creates the request-open-request parallel state under (factory_id, id) and queues the task that resumes this request on the event loop.
        let id = self.allocate_id();
        let request = IdbOpenDBRequest::create(id, name.clone(), ec)?;
        self.upsert_script_object(IdbScriptObject::OpenRequest(request.clone()), ec);
        // Step 5: Run these steps in parallel:
        // Note: Steps 5.1-5.3 run in the network process; the step 5.3 tasks run in content in handle_open_error and handle_open_success.
        let environment = trace_environment_id(ec);
        let open_trace_id = trace_state_id(ec, id);
        log_tla_event(
            ec,
            "IndexedDB",
            "IDBFactoryOpen",
            vec![
                open_trace_id,
                environment,
                name.to_rust_string(),
                version.unwrap_or(0).to_string(),
            ],
        );
        send_indexeddb_request(
            ec,
            IndexedDbRequest::Open {
                reply: info.reply,
                open_request: id,
                content_process: info.content_process,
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
        // Step 2: Let storageKey be the result of running obtain a storage key given environment. If failure is returned, then throw a "SecurityError" DOMException and abort these steps.
        let Some(storage_key) = realm_storage_key(ec)? else {
            return Err(dom_exception_named_value(
                "SecurityError",
                "the origin is opaque",
                ec,
            ));
        };
        let info = realm_idb_info(ec)?;
        // Step 3: Let request be a new open request.
        // Note: The spec's open request is split across processes: content creates the IDBOpenDBRequest script object with a captured id here; the network process creates the request-open-request parallel state under (factory_id, id) and queues the task that resumes this request on the event loop.
        let id = self.allocate_id();
        let request = IdbOpenDBRequest::create(id, name.clone(), ec)?;
        self.upsert_script_object(IdbScriptObject::OpenRequest(request.clone()), ec);
        // Step 4: Run these steps in parallel:
        // Note: Steps 4.1-4.3 run in the network process; the step 4.3 tasks run in content in handle_open_error and handle_delete_success.
        let environment = trace_environment_id(ec);
        let open_trace_id = trace_state_id(ec, id);
        log_tla_event(
            ec,
            "IndexedDB",
            "IDBFactoryDeleteDatabase",
            vec![open_trace_id, environment, name.to_rust_string()],
        );
        send_indexeddb_request(
            ec,
            IndexedDbRequest::DeleteDatabase {
                reply: info.reply,
                open_request: id,
                content_process: info.content_process,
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
        // Step 2: Let storageKey be the result of running obtain a storage key given environment. If failure is returned, then return a promise rejected with a "SecurityError" DOMException.
        let Some(storage_key) = realm_storage_key(ec)? else {
            let error = dom_exception_named_value("SecurityError", "the origin is opaque", ec);
            let promise = rejected_promise(error, ec)?;
            return Ok(Types::value_from_object(promise));
        };
        let info = realm_idb_info(ec)?;
        // Step 3: Let p be a new promise.
        let (promise_value, resolvers) = ec.new_promise_pending()?;
        // Step 4: Run these steps in parallel:
        // Note: Steps 4.1-4.4 run in the network process; the step 4.4 task runs in content in handle_settle_databases.
        let id = self.allocate_id();
        self.upsert_script_object(
            IdbScriptObject::Promise(PendingPromise { id, resolvers }),
            ec,
        );
        let environment = trace_environment_id(ec);
        let promise_trace_id = trace_state_id(ec, id);
        log_tla_event(
            ec,
            "IndexedDB",
            "IDBFactoryDatabases",
            vec![promise_trace_id, environment],
        );
        send_indexeddb_request(
            ec,
            IndexedDbRequest::Databases {
                reply: info.reply,
                promise: id,
                content_process: info.content_process,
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
