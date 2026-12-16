use ipc_messages::indexeddb::{IdbKeyPath, IdbName, IdbOperation, IdbSource};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::key_path::key_path_to_js_value;
use crate::indexeddb::key_range::key_range_from_js_value;
use crate::indexeddb::realm::with_idb_factory;
use crate::indexeddb::request::{RequestSource, asynchronously_execute_request, request_value};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#idbindex>
#[gc_struct]
pub(crate) struct IdbIndex {
    pub(crate) reflector: Option<JsObject>,
    #[ignore_trace]
    pub(crate) transaction: u64,
    #[ignore_trace]
    pub(crate) store: IdbName,
    #[ignore_trace]
    pub(crate) name: IdbName,
    #[ignore_trace]
    pub(crate) key_path: IdbKeyPath,
    #[ignore_trace]
    pub(crate) unique: bool,
    #[ignore_trace]
    pub(crate) multi_entry: bool,
    pub(crate) key_path_cache: GcCell<Option<JsValue>>,
}

impl IdbIndex {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        transaction: u64,
        store: IdbName,
        name: IdbName,
        key_path: IdbKeyPath,
        unique: bool,
        multi_entry: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            reflector: None,
            transaction,
            store,
            name,
            key_path,
            unique,
            multi_entry,
            key_path_cache: gc_cell_new(None, ec),
        }
    }

    pub(crate) fn create(
        index: IdbIndex,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbIndex>(index, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbIndex>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbIndex creation failed"))
    }

    pub(crate) fn object_value(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let object = self
            .reflector
            .clone()
            .ok_or_else(|| ec.new_type_error("index has no reflector"))?;
        Ok(Types::value_from_object(object))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-name>
    pub(crate) fn name(&self) -> &IdbName {
        // The name getter steps are to return this’s name.
        &self.name
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-objectstore>
    pub(crate) fn object_store(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The objectStore getter steps are to return this’s object store handle.
        with_idb_factory(ec, |factory, ec| {
            let Some(transaction) = factory.find_transaction(self.transaction, ec) else {
                return Ok(ec.value_null());
            };
            let store = transaction.object_store_handle(&self.store, factory, ec)?;
            store.object_value(ec)
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-keypath>
    pub(crate) fn key_path(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The keyPath getter steps are to return this’s index’s key path.
        if let Some(cached) = self.key_path_cache.get(ec) {
            return Ok(cached);
        }
        let value = key_path_to_js_value(&self.key_path, ec)?;
        self.key_path_cache.set(Some(value.clone()), ec);
        Ok(value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-multientry>
    pub(crate) fn multi_entry(&self) -> bool {
        // The multiEntry getter steps are to return this’s index’s multiEntry flag.
        self.multi_entry
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-unique>
    pub(crate) fn unique(&self) -> bool {
        // The unique getter steps are to return this’s index’s unique flag.
        self.unique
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
        let deleted = match factory.find_database(transaction.connection, ec) {
            Some(database) => !database
                .description
                .borrow()
                .stores
                .iter()
                .find(|candidate| candidate.name == self.store)
                .is_some_and(|store_schema| {
                    store_schema
                        .indexes
                        .iter()
                        .any(|candidate| candidate.name == self.name)
                }),
            None => true,
        };
        if deleted {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the index or its object store has been deleted",
                ec,
            ));
        }
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        Ok(transaction)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-get>
    pub(crate) fn get(
        &self,
        query: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let index be this’s index.
        // Step 3: If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
        let range = key_range_from_js_value(query, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 6: Let operation be an algorithm to run retrieve a referenced value from an index with the current Realm record, index, and range.
        let source = IdbSource::Index {
            store: self.store.clone(),
            index: self.name.clone(),
        };
        let operation = IdbOperation::Get {
            source: source.clone(),
            key: range,
            key_only: false,
        };
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.query_operation(operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-getkey>
    pub(crate) fn get_key(
        &self,
        query: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let index be this’s index.
        // Step 3: If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
        let range = key_range_from_js_value(query, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 6: Let operation be an algorithm to run retrieve a value from an index with index and range.
        let source = IdbSource::Index {
            store: self.store.clone(),
            index: self.name.clone(),
        };
        let operation = IdbOperation::Get {
            source: source.clone(),
            key: range,
            key_only: true,
        };
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.query_operation(operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-getall>
    pub(crate) fn get_all(
        &self,
        query: Option<&JsValue>,
        count: Option<u64>,
        key_only: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "value", queryOrOptions, and count if given. Rethrow any exceptions.
        // Note: Only the query-and-count overload is implemented; IDBGetAllOptions is not modeled.
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let index be this’s index.
        // Step 3: If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with queryOrOptions. Rethrow any exceptions.
        let range = match query {
            Some(value) => key_range_from_js_value(value, ec)?,
            None => None,
        };
        if count.is_some_and(|count| count == 0) {
            return Err(ec.new_type_error("The count provided is 0"));
        }
        let source = IdbSource::Index {
            store: self.store.clone(),
            index: self.name.clone(),
        };
        let operation = IdbOperation::GetAll {
            source: source.clone(),
            range,
            count,
            key_only,
        };
        self.query_operation(operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-count>
    pub(crate) fn count(
        &self,
        query: Option<&JsValue>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let index be this’s index.
        // Step 3: If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
        let range = match query {
            Some(value) => key_range_from_js_value(value, ec)?,
            None => None,
        };
        let source = IdbSource::Index {
            store: self.store.clone(),
            index: self.name.clone(),
        };
        let operation = IdbOperation::Count {
            source: source.clone(),
            range,
        };
        // Step 6: Let operation be an algorithm to run count the records in a range with index and range.
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.query_operation(operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-opencursor>
    pub(crate) fn open_cursor(
        &self,
        query: Option<&JsValue>,
        direction: Option<&str>,
        key_only: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let index be this’s index.
        // Step 3: If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
        let range = match query {
            Some(value) => key_range_from_js_value(value, ec)?,
            None => None,
        };
        let direction = match direction {
            Some(value) => ipc_messages::indexeddb::IdbCursorDirection::parse(value)
                .ok_or_else(|| ec.new_type_error("the cursor direction is not valid"))?,
            None => ipc_messages::indexeddb::IdbCursorDirection::Next,
        };
        // Step 6: Let cursor be a new cursor with its source handle set to this, undefined position, direction set to direction, got value flag set to false, undefined key and value, range set to range, and key only flag set to key_only.
        // Step 7: Let operation be an algorithm to run iterate a cursor with the current Realm record and cursor.
        let source = IdbSource::Index {
            store: self.store.clone(),
            index: self.name.clone(),
        };
        let operation = IdbOperation::OpenCursor {
            source: source.clone(),
            range,
            direction,
            key_only,
        };
        // Step 8: Let request be the result of running asynchronously execute a request with this and operation.
        // Step 9: Set cursor's request to request.
        // Step 10: Return request.
        self.query_operation(operation, ec)
    }

    fn query_operation(
        &self,
        operation: IdbOperation,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.validate_access(factory, ec)?;
            let source = IdbSource::Index {
                store: self.store.clone(),
                index: self.name.clone(),
            };
            let request = asynchronously_execute_request(
                &transaction,
                source,
                RequestSource::Index(self.store.clone(), self.name.clone()),
                operation,
                None,
                ec,
            )?;
            request_value(&request.base, ec)
        })
    }
}
