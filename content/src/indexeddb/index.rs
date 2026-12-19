use std::cell::RefCell;
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbCursorDirection, IdbGetAllKind, IdbKeyPath, IdbName, IdbOperation, IdbSource,
    IdbTransactionMode, IndexedDbRequest,
};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::key_path::key_path_to_js_value;
use crate::indexeddb::key_range::convert_a_value_to_a_key_range;
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::{
    realm_idb_info, send_indexeddb_request, trace_state_id, with_idb_factory,
};
use crate::indexeddb::request::{
    RequestSourceObject, RetrieveMultipleItemsSource, asynchronously_execute_request,
    create_a_request_to_retrieve_multiple_items,
    create_a_request_to_retrieve_multiple_items_with_options, request_value,
};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#idbindex>
#[gc_struct]
pub(crate) struct IdbIndex {
    /// The `IDBIndex` platform object's JS wrapper (<https://w3c.github.io/IndexedDB/#idbindex>).
    pub(crate) reflector: Option<JsObject>,

    /// <https://w3c.github.io/IndexedDB/#index-handle-transaction>
    #[ignore_trace]
    pub(crate) transaction: u64,

    /// The IDBTransaction script object this handle belongs to.
    pub(crate) transaction_object: GcCell<IdbTransaction>,

    /// <https://w3c.github.io/IndexedDB/#index-handle-object-store-handle>
    pub(crate) object_store_handle: GcCell<IdbObjectStore>,

    /// The associated object store handle's object store name.
    #[ignore_trace]
    pub(crate) store: Rc<RefCell<IdbName>>,

    /// <https://w3c.github.io/IndexedDB/#index-handle-name>
    #[ignore_trace]
    pub(crate) name: Rc<RefCell<IdbName>>,

    /// The index's name before this upgrade transaction, for aborts.
    #[ignore_trace]
    pub(crate) original_name: Option<IdbName>,

    /// <https://w3c.github.io/IndexedDB/#index-key-path>
    #[ignore_trace]
    pub(crate) key_path: IdbKeyPath,

    /// <https://w3c.github.io/IndexedDB/#index-unique-flag>
    #[ignore_trace]
    pub(crate) unique: bool,

    /// <https://w3c.github.io/IndexedDB/#index-multientry-flag>
    #[ignore_trace]
    pub(crate) multi_entry: bool,

    /// Cached value of the `keyPath` getter (<https://w3c.github.io/IndexedDB/#dom-idbindex-keypath>).
    pub(crate) key_path_cache: GcCell<Option<JsValue>>,
}

impl IdbIndex {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        transaction: IdbTransaction,
        object_store_handle: IdbObjectStore,
        store: IdbName,
        name: IdbName,
        original_name: Option<IdbName>,
        key_path: IdbKeyPath,
        unique: bool,
        multi_entry: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let transaction_id = transaction.id;
        Self {
            reflector: None,
            transaction: transaction_id,
            transaction_object: gc_cell_new(transaction, ec),
            object_store_handle: gc_cell_new(object_store_handle, ec),
            store: Rc::new(RefCell::new(store)),
            name: Rc::new(RefCell::new(name)),
            original_name,
            key_path,
            unique,
            multi_entry,
            key_path_cache: gc_cell_new(None, ec),
        }
    }

    pub(crate) fn name_value(&self) -> IdbName {
        self.name.borrow().clone()
    }

    pub(crate) fn store_value(&self) -> IdbName {
        self.store.borrow().clone()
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
    pub(crate) fn name(&self) -> IdbName {
        // The name getter steps are to return this’s name.
        self.name_value()
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-name>
    pub(crate) fn set_name(
        &self,
        name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        let info = realm_idb_info(ec)?;
        with_idb_factory(ec, |factory, ec| {
            // Step 2: Let transaction be this’s transaction.
            let transaction = self.transaction_object.get(ec);
            // Step 3: Let index be this’s index.
            let old_name = self.name_value();
            let store_name = self.store_value();
            let database = factory
                .find_database(transaction.connection, ec)
                .ok_or_else(|| {
                    dom_exception_named_value("InvalidStateError", "missing database", ec)
                })?;
            // Step 4: If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
            if transaction.mode != IdbTransactionMode::Versionchange {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "not an upgrade transaction",
                    ec,
                ));
            }
            // Step 5: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if transaction.state.get() != TransactionState::Active {
                return Err(dom_exception_named_value(
                    "TransactionInactiveError",
                    "the transaction is not active",
                    ec,
                ));
            }
            // Step 6: If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
            let description = database.description.borrow();
            let store_schema = description
                .stores
                .iter()
                .find(|candidate| candidate.name == store_name);
            let deleted = store_schema.is_none_or(|store_schema| {
                !store_schema
                    .indexes
                    .iter()
                    .any(|candidate| candidate.name == old_name)
            });
            if deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the index has been deleted",
                    ec,
                ));
            }
            // Step 7: If index’s name is equal to name, terminate these steps.
            if old_name == name {
                return Ok(());
            }
            // Step 8: If an index named name already exists in index’s object store, throw a "ConstraintError" DOMException.
            let exists = store_schema.is_some_and(|store_schema| {
                store_schema
                    .indexes
                    .iter()
                    .any(|candidate| candidate.name == name)
            });
            if exists {
                return Err(dom_exception_named_value(
                    "ConstraintError",
                    "an index with that name already exists",
                    ec,
                ));
            }
            // Step 9: Set index’s name to name.
            drop(description);
            *self.name.borrow_mut() = name.clone();
            {
                let mut description = database.description.borrow_mut();
                if let Some(store_schema) = description
                    .stores
                    .iter_mut()
                    .find(|candidate| candidate.name == store_name)
                {
                    if let Some(index_schema) = store_schema
                        .indexes
                        .iter_mut()
                        .find(|candidate| candidate.name == old_name)
                    {
                        index_schema.name = name.clone();
                    }
                    store_schema
                        .indexes
                        .sort_by(|left, right| left.name.cmp(&right.name));
                }
            }
            let transaction_trace_id = trace_state_id(ec, transaction.id);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBIndexRename",
                vec![
                    transaction_trace_id,
                    store_name.to_rust_string(),
                    old_name.to_rust_string(),
                    name.to_rust_string(),
                ],
            );
            // Step 10: Set this’s name to name.
            send_indexeddb_request(
                ec,
                IndexedDbRequest::RenameIndex {
                    reply: info.reply,
                    transaction: transaction.id,
                    store: store_name,
                    old_name,
                    new_name: name,
                },
            )
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-objectstore>
    pub(crate) fn object_store(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The objectStore getter steps are to return this’s object store handle.
        self.object_store_handle.get(ec).object_value(ec)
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

    /// Runs the index-deleted and transaction-active checks shared by the index methods.
    fn validate_access(
        &self,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbTransaction, Types> {
        let transaction = self.transaction_object.get(ec);
        let store_name = self.store_value();
        let index_name = self.name_value();
        let deleted = match factory.find_database(transaction.connection, ec) {
            Some(database) => !database
                .description
                .borrow()
                .stores
                .iter()
                .find(|candidate| candidate.name == store_name)
                .is_some_and(|store_schema| {
                    store_schema
                        .indexes
                        .iter()
                        .any(|candidate| candidate.name == index_name)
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
        let range = convert_a_value_to_a_key_range(query, true, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 6: Let operation be an algorithm to run retrieve a referenced value from an index with the current Realm record, index, and range.
        let source = IdbSource::Index {
            store: self.store_value(),
            index: self.name_value(),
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
        let range = convert_a_value_to_a_key_range(query, true, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 6: Let operation be an algorithm to run retrieve a value from an index with index and range.
        let source = IdbSource::Index {
            store: self.store_value(),
            index: self.name_value(),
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
        query_or_options: Option<&JsValue>,
        count: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "value", queryOrOptions, and count if given. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items(
            RetrieveMultipleItemsSource::Index(self),
            "value",
            query_or_options,
            count,
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-getallkeys>
    pub(crate) fn get_all_keys(
        &self,
        query_or_options: Option<&JsValue>,
        count: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "key", queryOrOptions, and count if given. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items(
            RetrieveMultipleItemsSource::Index(self),
            "key",
            query_or_options,
            count,
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-getallrecords>
    pub(crate) fn get_all_records(
        &self,
        query: Option<&JsValue>,
        count: Option<u64>,
        direction: IdbCursorDirection,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "record", and options. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items_with_options(
            RetrieveMultipleItemsSource::Index(self),
            IdbGetAllKind::Record,
            query,
            count,
            direction,
            ec,
        )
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
            Some(value) => convert_a_value_to_a_key_range(value, false, ec)?,
            None => None,
        };
        let source = IdbSource::Index {
            store: self.store_value(),
            index: self.name_value(),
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
            Some(value) => convert_a_value_to_a_key_range(value, false, ec)?,
            None => None,
        };
        let direction = match direction {
            Some(value) => IdbCursorDirection::parse(value)
                .ok_or_else(|| ec.new_type_error("the cursor direction is not valid"))?,
            None => IdbCursorDirection::Next,
        };
        // Step 6: Let cursor be a new cursor with its source handle set to this, undefined position, direction set to direction, got value flag set to false, undefined key and value, range set to range, and key only flag set to false.
        // Step 7: Let operation be an algorithm to run iterate a cursor with the current Realm record and cursor.
        let source = IdbSource::Index {
            store: self.store_value(),
            index: self.name_value(),
        };
        let operation = IdbOperation::OpenCursor {
            source: source.clone(),
            range,
            direction,
            key_only: false,
        };
        // Step 8: Let request be the result of running asynchronously execute a request with this and operation.
        // Step 9: Set cursor’s request to request.
        // Step 10: Return request.
        self.query_operation(operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbindex-openkeycursor>
    pub(crate) fn open_key_cursor(
        &self,
        query: Option<&JsValue>,
        direction: Option<&str>,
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
            Some(value) => convert_a_value_to_a_key_range(value, false, ec)?,
            None => None,
        };
        let direction = match direction {
            Some(value) => IdbCursorDirection::parse(value)
                .ok_or_else(|| ec.new_type_error("the cursor direction is not valid"))?,
            None => IdbCursorDirection::Next,
        };
        // Step 6: Let cursor be a new cursor with its source handle set to this, undefined position, direction set to direction, got value flag set to false, undefined key and value, range set to range, and key only flag set to true.
        // Step 7: Let operation be an algorithm to run iterate a cursor with the current Realm record and cursor.
        let source = IdbSource::Index {
            store: self.store_value(),
            index: self.name_value(),
        };
        let operation = IdbOperation::OpenCursor {
            source: source.clone(),
            range,
            direction,
            key_only: true,
        };
        // Step 8: Let request be the result of running asynchronously execute a request with this and operation.
        // Step 9: Set cursor’s request to request.
        // Step 10: Return request.
        self.query_operation(operation, ec)
    }

    /// Validates the shared transaction checks and runs asynchronously execute a request for an operation.
    fn query_operation(
        &self,
        operation: IdbOperation,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.validate_access(factory, ec)?;
            let source = IdbSource::Index {
                store: self.store_value(),
                index: self.name_value(),
            };
            let request = asynchronously_execute_request(
                &transaction,
                source,
                Some(RequestSourceObject::Index(self.clone())),
                operation,
                None,
                ec,
            )?;
            request_value(&request, ec)
        })
    }
}
