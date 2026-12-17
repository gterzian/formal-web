use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbCursorDirection, IdbKey, IdbKeyPath, IdbOperation, IdbSource, IdbTransactionMode,
};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::key::{
    KeyPathExtraction, compare_two_keys, convert_key_to_value, convert_value_to_key,
    extract_a_key_from_a_value_using_a_key_path, js_value_to_serialized_record,
};
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::with_idb_factory;
use crate::indexeddb::request::{
    IdbRequestBase, RequestSource, asynchronously_execute_request, request_value,
};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

pub(crate) enum CursorSourceObject {
    ObjectStore(IdbObjectStore),
    Index(IdbIndex),
}

/// <https://w3c.github.io/IndexedDB/#idbcursor>
#[gc_struct]
pub(crate) struct IdbCursor {
    /// The `IDBCursor` platform object's JS wrapper (<https://w3c.github.io/IndexedDB/#idbcursor>).
    pub(crate) reflector: Option<JsObject>,

    /// The request used to open the cursor (<https://w3c.github.io/IndexedDB/#cursor-request>).
    #[ignore_trace]
    pub(crate) request: u64,

    /// <https://w3c.github.io/IndexedDB/#cursor-transaction>
    #[ignore_trace]
    pub(crate) transaction: u64,

    /// The IDBTransaction script object this cursor belongs to.
    pub(crate) transaction_object: GcCell<IdbTransaction>,

    /// The IDBRequest script object that opened this cursor (<https://w3c.github.io/IndexedDB/#cursor-request>).
    pub(crate) request_base: GcCell<IdbRequestBase>,

    /// <https://w3c.github.io/IndexedDB/#cursor-source-handle>
    #[ignore_trace]
    pub(crate) source: IdbSource,

    /// <https://w3c.github.io/IndexedDB/#cursor-direction>
    #[ignore_trace]
    pub(crate) direction: IdbCursorDirection,

    /// <https://w3c.github.io/IndexedDB/#cursor-position>
    #[ignore_trace]
    pub(crate) key: Rc<RefCell<Option<IdbKey>>>,

    /// <https://w3c.github.io/IndexedDB/#cursor-object-store-position>
    #[ignore_trace]
    pub(crate) primary_key: Rc<RefCell<Option<IdbKey>>>,

    /// <https://w3c.github.io/IndexedDB/#cursor-value>
    pub(crate) value: GcCell<JsValue>,

    /// Cached value of the `key` getter (<https://w3c.github.io/IndexedDB/#dom-idbcursor-key>).
    pub(crate) key_value: GcCell<Option<JsValue>>,

    /// Cached value of the `primaryKey` getter (<https://w3c.github.io/IndexedDB/#dom-idbcursor-primarykey>).
    pub(crate) primary_key_value: GcCell<Option<JsValue>>,

    /// <https://w3c.github.io/IndexedDB/#cursor-got-value-flag>
    #[ignore_trace]
    pub(crate) got_value: Rc<Cell<bool>>,

    /// <https://w3c.github.io/IndexedDB/#cursor-key-only-flag>
    #[ignore_trace]
    pub(crate) key_only: bool,
}

impl IdbCursor {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        request: u64,
        transaction: IdbTransaction,
        request_base: IdbRequestBase,
        source: IdbSource,
        direction: IdbCursorDirection,
        key: Option<IdbKey>,
        primary_key: Option<IdbKey>,
        value: JsValue,
        key_only: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let transaction_id = transaction.id;
        Self {
            reflector: None,
            request,
            transaction: transaction_id,
            transaction_object: gc_cell_new(transaction, ec),
            request_base: gc_cell_new(request_base, ec),
            source,
            direction,
            key: Rc::new(RefCell::new(key)),
            primary_key: Rc::new(RefCell::new(primary_key)),
            value: gc_cell_new(value, ec),
            key_value: gc_cell_new(None, ec),
            primary_key_value: gc_cell_new(None, ec),
            got_value: Rc::new(Cell::new(true)),
            key_only,
        }
    }

    pub(crate) fn create(
        cursor: IdbCursor,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbCursor>(cursor, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbCursor>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbCursor creation failed"))
    }

    pub(crate) fn object_value(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let object = self
            .reflector
            .clone()
            .ok_or_else(|| ec.new_type_error("cursor has no reflector"))?;
        Ok(Types::value_from_object(object))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-source>
    pub(crate) fn source(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<CursorSourceObject>, Types> {
        // The source getter steps are to return this’s source handle.
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.transaction_object.get(ec);
            match &self.source {
                IdbSource::ObjectStore { store } => {
                    let store = transaction.object_store_handle(store, factory, ec)?;
                    Ok(Some(CursorSourceObject::ObjectStore(store)))
                }
                IdbSource::Index { store, index } => {
                    let index = transaction.index_handle(store, index, factory, ec)?;
                    Ok(index.map(CursorSourceObject::Index))
                }
            }
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-direction>
    pub(crate) fn direction(&self) -> IdbCursorDirection {
        // The direction getter steps are to return this’s direction.
        self.direction
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-key>
    pub(crate) fn key(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
        // The key getter steps are to return the result of converting a key to a value with the cursor’s current key.
        if let Some(value) = self.key_value.get(ec) {
            return Ok(value);
        }
        let value = match self.key.borrow().clone() {
            Some(key) => convert_key_to_value(&key, ec)?,
            None => ec.value_undefined(),
        };
        self.key_value.set(Some(value.clone()), ec);
        Ok(value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-primarykey>
    pub(crate) fn primary_key(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The primaryKey getter steps are to return the result of converting a key to a value with the cursor’s current effective key.
        if let Some(value) = self.primary_key_value.get(ec) {
            return Ok(value);
        }
        let value = match self.primary_key.borrow().clone() {
            Some(key) => convert_key_to_value(&key, ec)?,
            None => ec.value_undefined(),
        };
        self.primary_key_value.set(Some(value.clone()), ec);
        Ok(value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-request>
    pub(crate) fn request(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<IdbRequestBase>, Types> {
        // The request getter steps are to return this’s request.
        Ok(Some(self.request_base.get(ec)))
    }

    /// Runs the transaction-active, read-only, source-deleted, got-value and key-only checks shared by the cursor methods.
    fn validate_access(
        &self,
        factory: &IdbFactory,
        write: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbTransaction, Types> {
        let transaction = self.transaction_object.get(ec);
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        if write && transaction.mode == IdbTransactionMode::Readonly {
            return Err(dom_exception_named_value(
                "ReadOnlyError",
                "the transaction is read-only",
                ec,
            ));
        }
        let source_deleted = match factory.find_database(transaction.connection, ec) {
            Some(database) => {
                let description = database.description.borrow();
                match &self.source {
                    IdbSource::ObjectStore { store } => !description
                        .stores
                        .iter()
                        .any(|candidate| candidate.name == *store),
                    IdbSource::Index { store, index } => !description
                        .stores
                        .iter()
                        .find(|candidate| candidate.name == *store)
                        .is_some_and(|store_schema| {
                            store_schema
                                .indexes
                                .iter()
                                .any(|candidate| candidate.name == *index)
                        }),
                }
            }
            None => true,
        };
        if source_deleted {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the cursor's source has been deleted",
                ec,
            ));
        }
        if !self.got_value.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the cursor is currently being iterated",
                ec,
            ));
        }
        if write && self.key_only {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "a key-only cursor cannot update or delete",
                ec,
            ));
        }
        Ok(transaction)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-advance>
    pub(crate) fn advance(
        &self,
        count: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: If count is 0 (zero), throw a TypeError.
        if count == 0 {
            return Err(ec.new_type_error("The count provided is 0"));
        }
        // Step 2: Let transaction be this’s transaction.
        // Step 3: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 4: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 5: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.validate_access(factory, false, ec)?;
            // Step 6: Set this’s got value flag to false.
            self.got_value.set(false);
            // Step 7: Let request be this’s request.
            let base = self.request_base.get(ec);
            // Step 8: Set request’s processed flag to false.
            // Note: the processed flag lives in the network process's pending request list; resending ExecuteRequest requeues the request as unprocessed.
            // Step 9: Set request’s done flag to false.
            base.done.set(false);
            // Step 10: Let operation be an algorithm to run iterate a cursor with the current Realm record, this, and count.
            let operation = IdbOperation::Continue {
                count: Some(count),
                key: None,
                primary_key: None,
            };
            // Step 11: Run asynchronously execute a request with this’s source handle, operation, and request.
            asynchronously_execute_request(
                &transaction,
                self.source.clone(),
                RequestSource::None,
                operation,
                Some(base),
                ec,
            )?;
            Ok(())
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-continue>
    pub(crate) fn continue_(
        &self,
        key: Option<&JsValue>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 3: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.validate_access(factory, false, ec)?;
            // Step 5: If key is given, then:
            let key = if let Some(key_value) = key {
                // Step 5.1: Let r be the result of converting a value to a key with key. Rethrow any exceptions.
                let key = convert_value_to_key(key_value, ec)?;
                // Step 5.2: If r is "invalid value" or "invalid type", throw a "DataError" DOMException.
                // Step 5.3: Let key be r.
                if let Some(current_key) = self.key.borrow().clone() {
                    let descending = matches!(
                        self.direction,
                        IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
                    );
                    let order = compare_two_keys(&key, &current_key);
                    // Step 5.4: If key is less than or equal to this’s position and this’s direction is "next" or "nextunique", then throw a "DataError" DOMException.
                    if !descending && order != std::cmp::Ordering::Greater {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the given key is not after the cursor",
                            ec,
                        ));
                    }
                    // Step 5.5: If key is greater than or equal to this’s position and this’s direction is "prev" or "prevunique", then throw a "DataError" DOMException.
                    if descending && order != std::cmp::Ordering::Less {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the given key is not after the cursor",
                            ec,
                        ));
                    }
                }
                Some(key)
            } else {
                None
            };
            // Step 6: Set this’s got value flag to false.
            self.got_value.set(false);
            // Step 7: Let request be this’s request.
            let base = self.request_base.get(ec);
            // Step 8: Set request’s processed flag to false.
            // Note: the processed flag lives in the network process's pending request list; resending ExecuteRequest requeues the request as unprocessed.
            // Step 9: Set request’s done flag to false.
            base.done.set(false);
            // Step 10: Let operation be an algorithm to run iterate a cursor with the current Realm record, this, and key (if given).
            let operation = IdbOperation::Continue {
                count: None,
                key,
                primary_key: None,
            };
            // Step 11: Run asynchronously execute a request with this’s source handle, operation, and request.
            asynchronously_execute_request(
                &transaction,
                self.source.clone(),
                RequestSource::None,
                operation,
                Some(base),
                ec,
            )?;
            Ok(())
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-continueprimarykey>
    pub(crate) fn continue_primary_key(
        &self,
        key: &JsValue,
        primary_key: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 3: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.transaction_object.get(ec);
            if transaction.state.get() != TransactionState::Active {
                return Err(dom_exception_named_value(
                    "TransactionInactiveError",
                    "the transaction is not active",
                    ec,
                ));
            }
            let source_deleted = match factory.find_database(transaction.connection, ec) {
                Some(database) => {
                    let description = database.description.borrow();
                    match &self.source {
                        IdbSource::ObjectStore { store } => !description
                            .stores
                            .iter()
                            .any(|candidate| candidate.name == *store),
                        IdbSource::Index { store, index } => !description
                            .stores
                            .iter()
                            .find(|candidate| candidate.name == *store)
                            .is_some_and(|store_schema| {
                                store_schema
                                    .indexes
                                    .iter()
                                    .any(|candidate| candidate.name == *index)
                            }),
                    }
                }
                None => true,
            };
            if source_deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the cursor's source has been deleted",
                    ec,
                ));
            }
            // Step 4: If this’s source is not an index throw an "InvalidAccessError" DOMException.
            if !matches!(self.source, IdbSource::Index { .. }) {
                return Err(dom_exception_named_value(
                    "InvalidAccessError",
                    "continuePrimaryKey requires an index source",
                    ec,
                ));
            }
            // Step 5: If this’s direction is not "next" or "prev", throw an "InvalidAccessError" DOMException.
            if !matches!(
                self.direction,
                IdbCursorDirection::Next | IdbCursorDirection::Prev
            ) {
                return Err(dom_exception_named_value(
                    "InvalidAccessError",
                    "continuePrimaryKey requires next or prev direction",
                    ec,
                ));
            }
            // Step 6: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
            if !self.got_value.get() {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the cursor is currently being iterated",
                    ec,
                ));
            }
            // Step 7: Let r be the result of converting a value to a key with key. Rethrow any exceptions.
            let key = convert_value_to_key(key, ec)?;
            // Step 8: If r is "invalid value" or "invalid type", throw a "DataError" DOMException.
            // Step 9: Let key be r.
            // Step 10: Let r be the result of converting a value to a key with primaryKey. Rethrow any exceptions.
            let primary_key = convert_value_to_key(primary_key, ec)?;
            // Step 11: If r is "invalid value" or "invalid type", throw a "DataError" DOMException.
            // Step 12: Let primaryKey be r.
            let descending = matches!(self.direction, IdbCursorDirection::Prev);
            if let Some(current_key) = self.key.borrow().clone() {
                let order = compare_two_keys(&key, &current_key);
                // Step 13: If key is less than this’s position and this’s direction is "next", throw a "DataError" DOMException.
                if !descending && order == std::cmp::Ordering::Less {
                    return Err(dom_exception_named_value(
                        "DataError",
                        "the given key is before the cursor",
                        ec,
                    ));
                }
                // Step 14: If key is greater than this’s position and this’s direction is "prev", throw a "DataError" DOMException.
                if descending && order == std::cmp::Ordering::Greater {
                    return Err(dom_exception_named_value(
                        "DataError",
                        "the given key is after the cursor",
                        ec,
                    ));
                }
                if order == std::cmp::Ordering::Equal {
                    let current_primary = self.primary_key.borrow().clone().ok_or_else(|| {
                        dom_exception_named_value("InvalidStateError", "cursor has no value", ec)
                    })?;
                    let primary_order = compare_two_keys(&primary_key, &current_primary);
                    // Step 15: If key is equal to this’s position and primaryKey is less than or equal to this’s object store position and this’s direction is "next", throw a "DataError" DOMException.
                    if !descending && primary_order != std::cmp::Ordering::Greater {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the given primary key is before the cursor",
                            ec,
                        ));
                    }
                    // Step 16: If key is equal to this’s position and primaryKey is greater than or equal to this’s object store position and this’s direction is "prev", throw a "DataError" DOMException.
                    if descending && primary_order != std::cmp::Ordering::Less {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the given primary key is after the cursor",
                            ec,
                        ));
                    }
                }
            }
            // Step 17: Set this’s got value flag to false.
            self.got_value.set(false);
            // Step 18: Let request be this’s request.
            let base = self.request_base.get(ec);
            // Step 19: Set request’s processed flag to false.
            // Note: the processed flag lives in the network process's pending request list; resending ExecuteRequest requeues the request as unprocessed.
            // Step 20: Set request’s done flag to false.
            base.done.set(false);
            // Step 21: Let operation be an algorithm to run iterate a cursor with the current Realm record, this, key, and primaryKey.
            let operation = IdbOperation::Continue {
                count: None,
                key: Some(key),
                primary_key: Some(primary_key),
            };
            // Step 22: Run asynchronously execute a request with this’s source handle, operation, and request.
            asynchronously_execute_request(
                &transaction,
                self.source.clone(),
                RequestSource::None,
                operation,
                Some(base),
                ec,
            )?;
            Ok(())
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-update>
    pub(crate) fn update(
        &self,
        value: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        with_idb_factory(ec, |factory, ec| {
            // Step 1: Let transaction be this’s transaction.
            // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            // Step 3: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
            // Step 4: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
            // Step 5: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
            // Step 6: If this’s key only flag is true, throw an "InvalidStateError" DOMException.
            let transaction = self.validate_access(factory, true, ec)?;
            // Step 7: Let targetRealm be a user-agent defined Realm.
            // Step 8: Let clone be a clone of value in targetRealm during transaction. Rethrow any exceptions.
            let serialized = js_value_to_serialized_record(value, ec)?;
            // Step 9: If this’s effective object store uses in-line keys, then:
            // Step 9.1: Let kpk be the result of extracting a key from a value using a key path with clone and the key path of this’s effective object store. Rethrow any exceptions.
            // Step 9.2: If kpk is failure, invalid, or not equal to this’s effective key, throw a "DataError" DOMException.
            let store_name = match &self.source {
                IdbSource::ObjectStore { store } => store,
                IdbSource::Index { store, .. } => store,
            };
            let key_path = factory
                .find_database(transaction.connection, ec)
                .and_then(|database| database.find_store_schema(store_name))
                .map(|schema| schema.key_path)
                .unwrap_or(IdbKeyPath::Null);
            if key_path != IdbKeyPath::Null {
                let extracted =
                    match extract_a_key_from_a_value_using_a_key_path(&key_path, &serialized) {
                        KeyPathExtraction::Key(key) => key,
                        KeyPathExtraction::Failure | KeyPathExtraction::Invalid => {
                            return Err(dom_exception_named_value(
                                "DataError",
                                "the key path does not yield a key",
                                ec,
                            ));
                        }
                    };
                let effective_key = self.primary_key.borrow().clone();
                let Some(effective_key) = effective_key else {
                    return Err(dom_exception_named_value(
                        "DataError",
                        "the cursor has no effective key",
                        ec,
                    ));
                };
                if compare_two_keys(&extracted, &effective_key) != std::cmp::Ordering::Equal {
                    return Err(dom_exception_named_value(
                        "DataError",
                        "the key path yields a different key",
                        ec,
                    ));
                }
            }
            // Step 10: Let operation be an algorithm to run store a record into an object store with this’s effective object store, clone, this’s effective key, and false.
            let operation = IdbOperation::UpdateCursorRecord {
                cursor_request: self.request,
                value: serialized,
            };
            // Step 11: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
            let request = asynchronously_execute_request(
                &transaction,
                self.source.clone(),
                RequestSource::None,
                operation,
                None,
                ec,
            )?;
            request_value(&request.base, ec)
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-delete>
    pub(crate) fn delete(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        with_idb_factory(ec, |factory, ec| {
            // Step 1: Let transaction be this’s transaction.
            // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            // Step 3: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
            // Step 4: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
            // Step 5: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
            // Step 6: If this’s key only flag is true, throw an "InvalidStateError" DOMException.
            let transaction = self.validate_access(factory, true, ec)?;
            // Step 7: Let operation be an algorithm to run delete records from an object store with this’s effective object store and this’s effective key.
            let operation = IdbOperation::DeleteCursorRecord {
                cursor_request: self.request,
            };
            // Step 8: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
            let request = asynchronously_execute_request(
                &transaction,
                self.source.clone(),
                RequestSource::None,
                operation,
                None,
                ec,
            )?;
            request_value(&request.base, ec)
        })
    }
}

/// <https://w3c.github.io/IndexedDB/#idbcursorwithvalue>
#[gc_struct]
pub(crate) struct IdbCursorWithValue {
    /// <https://w3c.github.io/IndexedDB/#idbcursor>
    pub(crate) cursor: IdbCursor,
}

impl IdbCursorWithValue {
    pub(crate) fn create(
        cursor: IdbCursor,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbCursorWithValue>(
            IdbCursorWithValue { cursor },
            ec,
        )?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbCursorWithValue>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbCursorWithValue creation failed"))
    }

    pub(crate) fn object_value(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        self.cursor.object_value(ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursorwithvalue-value>
    pub(crate) fn value(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
        // The value getter steps are to return this’s current value.
        Ok(self.cursor.value.get(ec))
    }
}
