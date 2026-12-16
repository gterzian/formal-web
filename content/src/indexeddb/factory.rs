use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{IdbKey, IdbName, Request as NetworkIndexedDbRequest};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, PromiseResolvers, gc_struct};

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

#[gc_struct]
pub(crate) struct PendingPromise {
    #[ignore_trace]
    pub(crate) id: u64,
    pub(crate) resolvers: PromiseResolvers<Types>,
}

/// <https://w3c.github.io/IndexedDB/#idbfactory>
#[gc_struct]
pub(crate) struct IdbFactory {
    pub(crate) reflector: Option<JsObject>,
    pub(crate) requests: GcCell<Vec<IdbRequest>>,
    pub(crate) open_requests: GcCell<Vec<IdbOpenDBRequest>>,
    pub(crate) databases: GcCell<Vec<IdbDatabase>>,
    pub(crate) transactions: GcCell<Vec<IdbTransaction>>,
    pub(crate) promises: GcCell<Vec<PendingPromise>>,
    pub(crate) cursors: GcCell<Vec<IdbCursor>>,
    pub(crate) cursors_with_value: GcCell<Vec<IdbCursorWithValue>>,
    #[ignore_trace]
    pub(crate) next_open: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) next_request: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) next_promise: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) next_transaction: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) pending_handler_completion: Rc<RefCell<Option<HandlerCompletion>>>,
}

impl IdbFactory {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>) -> Self {
        Self {
            reflector: None,
            requests: gc_cell_new(Vec::new(), ec),
            open_requests: gc_cell_new(Vec::new(), ec),
            databases: gc_cell_new(Vec::new(), ec),
            transactions: gc_cell_new(Vec::new(), ec),
            promises: gc_cell_new(Vec::new(), ec),
            cursors: gc_cell_new(Vec::new(), ec),
            cursors_with_value: gc_cell_new(Vec::new(), ec),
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

    pub(crate) fn alloc_open_id(&self) -> u64 {
        let id = self.next_open.get();
        self.next_open.set(id + 1);
        id
    }

    pub(crate) fn alloc_request_id(&self) -> u64 {
        let id = self.next_request.get();
        self.next_request.set(id + 1);
        id
    }

    pub(crate) fn alloc_promise_id(&self) -> u64 {
        let id = self.next_promise.get();
        self.next_promise.set(id + 1);
        id
    }

    pub(crate) fn alloc_transaction_id(&self) -> u64 {
        let id = self.next_transaction.get();
        self.next_transaction.set(id + 1);
        id
    }

    pub(crate) fn upsert_request(&self, request: IdbRequest, ec: &mut dyn ExecutionContext<Types>) {
        let id = request.base.id;
        let mut requests = self.requests.borrow_mut(ec);
        if let Some(existing) = requests.iter_mut().find(|entry| entry.base.id == id) {
            *existing = request;
        } else {
            requests.push(request);
        }
    }

    pub(crate) fn upsert_open_request(
        &self,
        request: IdbOpenDBRequest,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let id = request.base.id;
        let mut requests = self.open_requests.borrow_mut(ec);
        if let Some(existing) = requests.iter_mut().find(|entry| entry.base.id == id) {
            *existing = request;
        } else {
            requests.push(request);
        }
    }

    pub(crate) fn upsert_database(
        &self,
        database: IdbDatabase,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let connection = database.connection;
        let mut databases = self.databases.borrow_mut(ec);
        if let Some(existing) = databases
            .iter_mut()
            .find(|entry| entry.connection == connection)
        {
            *existing = database;
        } else {
            databases.push(database);
        }
    }

    pub(crate) fn upsert_transaction(
        &self,
        transaction: IdbTransaction,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let id = transaction.id;
        let mut transactions = self.transactions.borrow_mut(ec);
        if let Some(existing) = transactions.iter_mut().find(|entry| entry.id == id) {
            *existing = transaction;
        } else {
            transactions.push(transaction);
        }
    }

    pub(crate) fn find_request_base(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbRequestBase> {
        self.requests
            .get(ec)
            .into_iter()
            .find(|request| request.base.id == id)
            .map(|request| request.base)
    }

    pub(crate) fn find_open_request_base(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbRequestBase> {
        self.open_requests
            .get(ec)
            .into_iter()
            .find(|request| request.base.id == id)
            .map(|request| request.base)
    }

    pub(crate) fn find_transaction(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbTransaction> {
        self.transactions
            .get(ec)
            .into_iter()
            .find(|transaction| transaction.id == id)
    }

    pub(crate) fn find_database(
        &self,
        connection: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbDatabase> {
        self.databases
            .get(ec)
            .into_iter()
            .find(|database| database.connection == connection)
    }

    pub(crate) fn all_transactions(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<IdbTransaction> {
        self.transactions.get(ec)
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
        let id = self.alloc_open_id();
        let base = IdbRequestBase::new(id, 0, RequestSource::None, ec);
        *base.database_name.borrow_mut() = Some(name.clone());
        let request = IdbOpenDBRequest::create(base, ec)?;
        self.upsert_open_request(request.clone(), ec);
        // Step 5: Run these steps in parallel:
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
        let id = self.alloc_open_id();
        let base = IdbRequestBase::new(id, 0, RequestSource::None, ec);
        *base.database_name.borrow_mut() = Some(name.clone());
        let request = IdbOpenDBRequest::create(base, ec)?;
        self.upsert_open_request(request.clone(), ec);
        // Step 4: Run these steps in parallel:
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
        let id = self.alloc_promise_id();
        self.promises
            .borrow_mut(ec)
            .push(PendingPromise { id, resolvers });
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
