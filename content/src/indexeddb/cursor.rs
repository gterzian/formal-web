use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{IdbCursorDirection, IdbKey, IdbOperation, IdbSource};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::key::{
    compare_two_keys, convert_key_to_value, convert_value_to_key, js_value_to_serialized_record,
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
    pub(crate) reflector: Option<JsObject>,
    #[ignore_trace]
    pub(crate) request: u64,
    #[ignore_trace]
    pub(crate) transaction: u64,
    #[ignore_trace]
    pub(crate) source: IdbSource,
    #[ignore_trace]
    pub(crate) direction: IdbCursorDirection,
    #[ignore_trace]
    pub(crate) key: Rc<RefCell<Option<IdbKey>>>,
    #[ignore_trace]
    pub(crate) primary_key: Rc<RefCell<Option<IdbKey>>>,
    pub(crate) value: GcCell<JsValue>,
    pub(crate) key_value: GcCell<Option<JsValue>>,
    pub(crate) primary_key_value: GcCell<Option<JsValue>>,
    #[ignore_trace]
    pub(crate) got_value: Rc<Cell<bool>>,
}

impl IdbCursor {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        request: u64,
        transaction: u64,
        source: IdbSource,
        direction: IdbCursorDirection,
        key: Option<IdbKey>,
        primary_key: Option<IdbKey>,
        value: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            reflector: None,
            request,
            transaction,
            source,
            direction,
            key: Rc::new(RefCell::new(key)),
            primary_key: Rc::new(RefCell::new(primary_key)),
            value: gc_cell_new(value, ec),
            key_value: gc_cell_new(None, ec),
            primary_key_value: gc_cell_new(None, ec),
            got_value: Rc::new(Cell::new(true)),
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
            let Some(transaction) = factory.find_transaction(self.transaction, ec) else {
                return Ok(None);
            };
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
        with_idb_factory(ec, |factory, ec| {
            Ok(factory.find_request_base(self.request, ec))
        })
    }

    fn validate_access(
        &self,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbTransaction, Types> {
        let transaction = factory
            .find_transaction(self.transaction, ec)
            .ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "missing transaction", ec)
            })?;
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
        if !self.got_value.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the cursor is currently being iterated",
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
            let transaction = self.validate_access(factory, ec)?;
            // Step 6: Set this’s got value flag to false.
            self.got_value.set(false);
            // Step 7: Let request be this’s request.
            let base = factory.find_request_base(self.request, ec).ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "missing cursor request", ec)
            })?;
            // Step 8: Set request’s processed flag to false.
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
        primary_key: Option<&JsValue>,
        continue_primary_key: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 3: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            if continue_primary_key {
                let source = &self.source;
                if !matches!(source, IdbSource::Index { .. }) {
                    return Err(dom_exception_named_value(
                        "InvalidAccessError",
                        "continuePrimaryKey requires an index source",
                        ec,
                    ));
                }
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
            }
            let transaction = self.validate_access(factory, ec)?;
            // Step 5: If key is given, then:
            if let Some(key_value) = key {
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
                    // Step 5.5: If key is greater than or equal to this’s position and this’s direction is "prev" or "prevunique", then throw a "DataError" DOMException.
                    let bad_order = if primary_key.is_some() {
                        (!descending && order == std::cmp::Ordering::Less)
                            || (descending && order == std::cmp::Ordering::Greater)
                    } else {
                        (!descending && order != std::cmp::Ordering::Greater)
                            || (descending && order != std::cmp::Ordering::Less)
                    };
                    if bad_order {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the given key is not after the cursor",
                            ec,
                        ));
                    }
                    if let (Some(primary), std::cmp::Ordering::Equal) = (primary_key, order) {
                        let primary = convert_value_to_key(primary, ec)?;
                        let current_primary =
                            self.primary_key.borrow().clone().ok_or_else(|| {
                                dom_exception_named_value(
                                    "InvalidStateError",
                                    "cursor has no value",
                                    ec,
                                )
                            })?;
                        let primary_order = compare_two_keys(&primary, &current_primary);
                        if (!descending && primary_order != std::cmp::Ordering::Greater)
                            || (descending && primary_order != std::cmp::Ordering::Less)
                        {
                            return Err(dom_exception_named_value(
                                "DataError",
                                "the given key is not after the cursor",
                                ec,
                            ));
                        }
                    }
                }
            }
            let key = key
                .map(|value| convert_value_to_key(value, ec))
                .transpose()?;
            let primary_key = primary_key
                .map(|value| convert_value_to_key(value, ec))
                .transpose()?;
            // Step 6: Set this’s got value flag to false.
            self.got_value.set(false);
            // Step 7: Let request be this’s request.
            let base = factory.find_request_base(self.request, ec).ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "missing cursor request", ec)
            })?;
            // Step 8: Set request’s processed flag to false.
            // Step 9: Set request’s done flag to false.
            base.done.set(false);
            // Step 10: Let operation be an algorithm to run iterate a cursor with the current Realm record, this, and key (if given).
            let operation = IdbOperation::Continue {
                count: None,
                key,
                primary_key,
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

    /// <https://w3c.github.io/IndexedDB/#dom-idbcursor-update>
    pub(crate) fn update(
        &self,
        value: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let serialized = js_value_to_serialized_record(value, ec)?;
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.validate_access(factory, ec)?;
            // Step 1: Let transaction be this’s transaction.
            // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            // Step 3: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
            if transaction.mode == ipc_messages::indexeddb::IdbTransactionMode::Readonly {
                return Err(dom_exception_named_value(
                    "ReadOnlyError",
                    "the transaction is read-only",
                    ec,
                ));
            }
            // Step 4: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
            // Step 5: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
            // Step 6: If this’s key only flag is true, throw an "InvalidStateError" DOMException.
            // Note: Key-only cursor updates are rejected by the network operation when the cursor carries no value.
            // Step 7: Let targetRealm be a user-agent defined Realm.
            // Step 8: Let clone be a clone of value in targetRealm during transaction. Rethrow any exceptions.
            // Step 9: If this’s effective object store uses in-line keys, then:
            // Note: The key-path check runs against the stored record in the database operation; a mismatch returns a DataError request error.
            // Step 10: Let operation be an algorithm to run store a record into an object store with this’s effective object store, clone, this’s effective key, and false.
            let operation = IdbOperation::UpdateCursorRecord { value: serialized };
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
            let transaction = self.validate_access(factory, ec)?;
            // Step 1: Let transaction be this’s transaction.
            // Step 2: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            // Step 3: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
            if transaction.mode == ipc_messages::indexeddb::IdbTransactionMode::Readonly {
                return Err(dom_exception_named_value(
                    "ReadOnlyError",
                    "the transaction is read-only",
                    ec,
                ));
            }
            // Step 4: If this’s source or effective object store has been deleted, throw an "InvalidStateError" DOMException.
            // Step 5: If this’s got value flag is false, indicating that the cursor is being iterated or has iterated past its end, throw an "InvalidStateError" DOMException.
            // Step 6: If this’s key only flag is true, throw an "InvalidStateError" DOMException.
            // Step 7: Let operation be an algorithm to run delete records from an object store with this’s effective object store and this’s effective key.
            let operation = IdbOperation::DeleteCursorRecord;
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
