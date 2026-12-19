use std::cell::RefCell;
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbCursorDirection, IdbGetAllKind, IdbIndexSchema, IdbKeyPath, IdbName, IdbOperation,
    IdbSource, IdbTransactionMode, IndexedDbRequest,
};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::index::IdbIndex;
use crate::indexeddb::key::{
    KeyPathExtraction, check_that_a_key_could_be_injected_into_a_value, convert_value_to_key,
    extract_a_key_from_a_value_using_a_key_path, is_valid_key_path,
};
use crate::indexeddb::key_path::{key_path_to_js_value, parse_key_path_option};
use crate::indexeddb::key_range::convert_a_value_to_a_key_range;
use crate::indexeddb::name_list::create_a_sorted_name_list;
use crate::indexeddb::realm::{
    realm_idb_info, send_indexeddb_request, trace_state_id, with_idb_factory,
};
use crate::indexeddb::request::{
    IdbRequest, RequestSourceObject, RetrieveMultipleItemsSource, asynchronously_execute_request,
    create_a_request_to_retrieve_multiple_items,
    create_a_request_to_retrieve_multiple_items_with_options, request_value, transaction_value,
};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#idbobjectstore>
#[gc_struct]
pub(crate) struct IdbObjectStore {
    /// The `IDBObjectStore` platform object's JS wrapper (<https://w3c.github.io/IndexedDB/#idbobjectstore>).
    pub(crate) reflector: Option<JsObject>,

    /// <https://w3c.github.io/IndexedDB/#object-store-handle-transaction>
    #[ignore_trace]
    pub(crate) transaction: u64,

    /// The IDBTransaction script object this handle belongs to.
    pub(crate) transaction_object: GcCell<IdbTransaction>,

    /// <https://w3c.github.io/IndexedDB/#object-store-handle-name>
    #[ignore_trace]
    pub(crate) name: Rc<RefCell<IdbName>>,

    /// The store's name before this upgrade transaction, for aborts.
    #[ignore_trace]
    pub(crate) original_name: Option<IdbName>,

    /// <https://w3c.github.io/IndexedDB/#object-store-key-path>
    #[ignore_trace]
    pub(crate) key_path: IdbKeyPath,

    /// Whether the object store has a key generator (<https://w3c.github.io/IndexedDB/#key-generator>).
    #[ignore_trace]
    pub(crate) auto_increment: bool,

    /// Cached value of the `keyPath` getter (<https://w3c.github.io/IndexedDB/#dom-idbobjectstore-keypath>).
    pub(crate) key_path_cache: GcCell<Option<JsValue>>,
}

impl IdbObjectStore {
    pub(crate) fn new(
        transaction: IdbTransaction,
        name: IdbName,
        original_name: Option<IdbName>,
        key_path: IdbKeyPath,
        auto_increment: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let transaction_id = transaction.id;
        Self {
            reflector: None,
            transaction: transaction_id,
            transaction_object: gc_cell_new(transaction, ec),
            name: Rc::new(RefCell::new(name)),
            original_name,
            key_path,
            auto_increment,
            key_path_cache: gc_cell_new(None, ec),
        }
    }

    pub(crate) fn name_value(&self) -> IdbName {
        self.name.borrow().clone()
    }

    pub(crate) fn create(
        store: IdbObjectStore,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbObjectStore>(store, ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbObjectStore>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbObjectStore creation failed"))
    }

    pub(crate) fn object_value(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let object = self
            .reflector
            .clone()
            .ok_or_else(|| ec.new_type_error("object store has no reflector"))?;
        Ok(Types::value_from_object(object))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-name>
    pub(crate) fn name(&self) -> IdbName {
        // The name getter steps are to return this’s name.
        self.name_value()
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-name>
    pub(crate) fn set_name(
        &self,
        name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        let info = realm_idb_info(ec)?;
        with_idb_factory(ec, |factory, ec| {
            // Step 2: Let transaction be this’s transaction.
            let transaction = self.transaction_object.get(ec);
            // Step 3: Let store be this’s object store.
            let old_name = self.name_value();
            let database = factory
                .find_database(transaction.connection, ec)
                .ok_or_else(|| {
                    dom_exception_named_value("InvalidStateError", "missing database", ec)
                })?;
            // Step 4: If store has been deleted, throw an "InvalidStateError" DOMException.
            let deleted = !database
                .description
                .borrow()
                .stores
                .iter()
                .any(|candidate| candidate.name == old_name);
            if deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the object store has been deleted",
                    ec,
                ));
            }
            // Step 5: If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
            if transaction.mode != IdbTransactionMode::Versionchange {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "not an upgrade transaction",
                    ec,
                ));
            }
            // Step 6: If transaction’s state is not active, throw a "TransactionInactiveError" DOMException.
            if transaction.state.get() != TransactionState::Active {
                return Err(dom_exception_named_value(
                    "TransactionInactiveError",
                    "the transaction is not active",
                    ec,
                ));
            }
            // Step 7: If store’s name is equal to name, terminate these steps.
            if old_name == name {
                return Ok(());
            }
            // Step 8: If an object store named name already exists in store’s database, throw a "ConstraintError" DOMException.
            let exists = database
                .description
                .borrow()
                .stores
                .iter()
                .any(|candidate| candidate.name == name);
            if exists {
                return Err(dom_exception_named_value(
                    "ConstraintError",
                    "an object store with that name already exists",
                    ec,
                ));
            }
            // Step 9: Set store’s name to name.
            *self.name.borrow_mut() = name.clone();
            {
                let mut description = database.description.borrow_mut();
                if let Some(store_schema) = description
                    .stores
                    .iter_mut()
                    .find(|candidate| candidate.name == old_name)
                {
                    store_schema.name = name.clone();
                }
                description
                    .stores
                    .sort_by(|left, right| left.name.cmp(&right.name));
            }
            {
                let mut scope = transaction.scope.borrow_mut();
                if let Some(entry) = scope.iter_mut().find(|entry| **entry == old_name) {
                    *entry = name.clone();
                }
                scope.sort();
            }
            for index in transaction.indexes.get(ec) {
                if *index.store.borrow() == old_name {
                    *index.store.borrow_mut() = name.clone();
                }
            }
            let transaction_trace_id = trace_state_id(ec, transaction.id);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBObjectStoreRename",
                vec![
                    transaction_trace_id,
                    old_name.to_rust_string(),
                    name.to_rust_string(),
                ],
            );
            // Step 10: Set this’s name to name.
            send_indexeddb_request(
                ec,
                IndexedDbRequest::RenameObjectStore {
                    reply: info.reply,
                    transaction: transaction.id,
                    old_name,
                    new_name: name,
                },
            )
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-keypath>
    pub(crate) fn key_path(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The keyPath getter steps are to return this’s object store’s key path, or null if none.
        if let Some(cached) = self.key_path_cache.get(ec) {
            return Ok(cached);
        }
        let value = key_path_to_js_value(&self.key_path, ec)?;
        self.key_path_cache.set(Some(value.clone()), ec);
        Ok(value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-indexnames>
    pub(crate) fn index_names(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let names be a list of the names of the indexes in this’s index set.
        let names = with_idb_factory(ec, |factory, ec| {
            let transaction = self.transaction_object.get(ec);
            let Some(database) = factory.find_database(transaction.connection, ec) else {
                return Ok(Vec::new());
            };
            let names = database
                .description
                .borrow()
                .stores
                .iter()
                .find(|candidate| candidate.name == self.name_value())
                .map(|candidate| {
                    candidate
                        .indexes
                        .iter()
                        .map(|index| index.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            Ok(names)
        })?;
        // Step 2: Return the result (a DOMStringList) of creating a sorted name list with names.
        create_a_sorted_name_list(&names, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-transaction>
    pub(crate) fn transaction(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The transaction getter steps are to return this’s transaction.
        let transaction = self.transaction_object.get(ec);
        transaction_value(&transaction, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-autoincrement>
    pub(crate) fn auto_increment(&self) -> bool {
        // The autoIncrement getter steps are to return true if this’s object store has a key generator, and false otherwise.
        self.auto_increment
    }

    /// Runs the store-deleted, transaction-active and optional read-only checks shared by the object store methods.
    fn validate_access(
        &self,
        factory: &IdbFactory,
        write: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbTransaction, Types> {
        let transaction = self.transaction_object.get(ec);
        let deleted = match factory.find_database(transaction.connection, ec) {
            Some(database) => !database
                .description
                .borrow()
                .stores
                .iter()
                .any(|candidate| candidate.name == self.name_value()),
            None => true,
        };
        if deleted {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the object store has been deleted",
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
        if write && transaction.mode == IdbTransactionMode::Readonly {
            return Err(dom_exception_named_value(
                "ReadOnlyError",
                "the transaction is read-only",
                ec,
            ));
        }
        Ok(transaction)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-put>
    pub(crate) fn put(
        &self,
        value: &JsValue,
        key: Option<&JsValue>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The put(value, key) method steps are to return the result of running add or put with this, value, key and the no-overwrite flag false.
        let request = self.add_or_put(value, key, false, ec)?;
        request_value(&request, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-add>
    pub(crate) fn add(
        &self,
        value: &JsValue,
        key: Option<&JsValue>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The add(value, key) method steps are to return the result of running add or put with this, value, key and the no-overwrite flag true.
        let request = self.add_or_put(value, key, true, ec)?;
        request_value(&request, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#add-or-put>
    fn add_or_put(
        &self,
        value: &JsValue,
        key_value: Option<&JsValue>,
        no_overwrite: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbRequest, Types> {
        let key_given = key_value.is_some_and(|value| !Types::value_is_undefined(value));
        with_idb_factory(ec, |factory, ec| {
            // Step 1: Let transaction be handle’s transaction.
            // Step 2: Let store be handle’s object store.
            // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
            // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            // Step 5: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
            let transaction = self.validate_access(factory, true, ec)?;
            let uses_inline_keys = self.key_path != IdbKeyPath::Null;
            // Step 6: If store uses in-line keys and key was given, throw a "DataError" DOMException.
            if uses_inline_keys && key_given {
                return Err(dom_exception_named_value(
                    "DataError",
                    "an explicit key was given for a store with a key path",
                    ec,
                ));
            }
            // Step 7: If store uses out-of-line keys and has no key generator and key was not given, throw a "DataError" DOMException.
            if !uses_inline_keys && !self.auto_increment && !key_given {
                return Err(dom_exception_named_value(
                    "DataError",
                    "no key was given",
                    ec,
                ));
            }
            // Step 8: If key was given, then:
            // Step 8.1: Let r be the result of converting a value to a key with key. Rethrow any exceptions.
            // Step 8.2: If r is "invalid value" or "invalid type", throw a "DataError" DOMException.
            // Step 8.3: Let key be r.
            let explicit_key = match key_value.filter(|value| !Types::value_is_undefined(value)) {
                Some(value) => Some(convert_value_to_key(value, ec)?),
                None => None,
            };
            // Step 9: Let targetRealm be a user-agent defined Realm.
            // Step 10: Let clone be a clone of value in targetRealm during transaction. Rethrow any exceptions.
            let serialized = transaction.clone_a_value(value, ec)?;
            // Step 11: If store uses in-line keys, then:
            if uses_inline_keys {
                // Step 11.1: Let kpk be the result of extracting a key from a value using a key path with clone and store’s key path. Rethrow any exceptions.
                match extract_a_key_from_a_value_using_a_key_path(
                    &self.key_path,
                    &serialized,
                    false,
                ) {
                    // Step 11.2: If kpk is invalid, throw a "DataError" DOMException.
                    KeyPathExtraction::Invalid => {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the key path yields an invalid key",
                            ec,
                        ));
                    }
                    // Step 11.3: If kpk is not failure, let key be kpk.
                    // Note: the extracted key is not carried in the IdbOperation; the network side extracts it again from the serialized clone in store a record into an object store.
                    KeyPathExtraction::Key(_) => {}
                    // Step 11.4: Otherwise (kpk is failure):
                    KeyPathExtraction::Failure => {
                        // Step 11.4.1: If store does not have a key generator, throw a "DataError" DOMException.
                        if !self.auto_increment {
                            return Err(dom_exception_named_value(
                                "DataError",
                                "the key path does not yield a key",
                                ec,
                            ));
                        }
                        // Step 11.4.2: If check that a key could be injected into a value with clone and store’s key path return false, throw a "DataError" DOMException.
                        if !check_that_a_key_could_be_injected_into_a_value(
                            &self.key_path,
                            &serialized,
                        ) {
                            return Err(dom_exception_named_value(
                                "DataError",
                                "a key cannot be injected into the value",
                                ec,
                            ));
                        }
                    }
                }
            }
            // Step 12: Let operation be an algorithm to run store a record into an object store with store, clone, key, and no-overwrite flag.
            let store_name = self.name_value();
            let operation = if no_overwrite {
                IdbOperation::Add {
                    store: store_name.clone(),
                    value: serialized,
                    key: explicit_key,
                }
            } else {
                IdbOperation::Put {
                    store: store_name.clone(),
                    value: serialized,
                    key: explicit_key,
                }
            };
            // Step 13: Return the result (an IDBRequest) of running asynchronously execute a request with handle and operation.
            let req = asynchronously_execute_request(
                &transaction,
                IdbSource::ObjectStore { store: store_name },
                Some(RequestSourceObject::ObjectStore(self.clone())),
                operation,
                None,
                ec,
            )?;
            Ok(req)
        })
    }

    /// Builds the `store` field of the request's source (<https://w3c.github.io/IndexedDB/#request-source>).
    fn source_for_store(&self) -> IdbSource {
        IdbSource::ObjectStore {
            store: self.name_value(),
        }
    }

    /// Validates the shared transaction checks and runs asynchronously execute a request for an operation.
    fn add_request_operation(
        &self,
        source: IdbSource,
        operation: IdbOperation,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.validate_access(factory, false, ec)?;
            let request = asynchronously_execute_request(
                &transaction,
                source.clone(),
                Some(RequestSourceObject::ObjectStore(self.clone())),
                operation,
                None,
                ec,
            )?;
            request_value(&request, ec)
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-delete>
    pub(crate) fn delete(
        &self,
        query: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 5: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, true, ec)?;
            Ok(())
        })?;
        // Step 6: Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
        let range = convert_a_value_to_a_key_range(query, true, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 7: Let operation be an algorithm to run delete records from an object store with store and range.
        let operation = IdbOperation::Delete {
            store: self.name_value(),
            key: range,
        };
        // Step 8: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.add_request_operation(self.source_for_store(), operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-clear>
    pub(crate) fn clear(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 5: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, true, ec)?;
            Ok(())
        })?;
        // Step 6: Let operation be an algorithm to run clear an object store with store.
        let operation = IdbOperation::Clear {
            store: self.name_value(),
        };
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.add_request_operation(self.source_for_store(), operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-get>
    pub(crate) fn get(
        &self,
        query: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, false, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
        let range = convert_a_value_to_a_key_range(query, true, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 6: Let operation be an algorithm to run retrieve a value from an object store with the current Realm record, store, and range.
        let source = self.source_for_store();
        let operation = IdbOperation::Get {
            source: source.clone(),
            key: range,
            key_only: false,
        };
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.add_request_operation(source, operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getkey>
    pub(crate) fn get_key(
        &self,
        query: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, false, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
        let range = convert_a_value_to_a_key_range(query, true, ec)?.ok_or_else(|| {
            dom_exception_named_value("DataError", "the query is not a valid key", ec)
        })?;
        // Step 6: Let operation be an algorithm to run retrieve a key from an object store with store and range.
        let source = self.source_for_store();
        let operation = IdbOperation::Get {
            source: source.clone(),
            key: range,
            key_only: true,
        };
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.add_request_operation(source, operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getall>
    pub(crate) fn get_all(
        &self,
        query_or_options: Option<&JsValue>,
        count: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "value", queryOrOptions, and count if given. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items(
            RetrieveMultipleItemsSource::ObjectStore(self),
            "value",
            query_or_options,
            count,
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getallkeys>
    pub(crate) fn get_all_keys(
        &self,
        query_or_options: Option<&JsValue>,
        count: Option<u64>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "key", queryOrOptions, and count if given. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items(
            RetrieveMultipleItemsSource::ObjectStore(self),
            "key",
            query_or_options,
            count,
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getallrecords>
    pub(crate) fn get_all_records(
        &self,
        query: Option<&JsValue>,
        count: Option<u64>,
        direction: IdbCursorDirection,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Return the result of creating a request to retrieve multiple items with the current Realm record, this, "record", and options. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items_with_options(
            RetrieveMultipleItemsSource::ObjectStore(self),
            IdbGetAllKind::Record,
            query,
            count,
            direction,
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-count>
    pub(crate) fn count(
        &self,
        query: Option<&JsValue>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, false, ec)?;
            Ok(())
        })?;
        // Step 5: Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
        let range = match query {
            Some(value) => convert_a_value_to_a_key_range(value, false, ec)?,
            None => None,
        };
        // Step 6: Let operation be an algorithm to run count the records in a range with store and range.
        let source = self.source_for_store();
        let operation = IdbOperation::Count {
            source: source.clone(),
            range,
        };
        // Step 7: Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        self.add_request_operation(source, operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-opencursor>
    pub(crate) fn open_cursor(
        &self,
        query: Option<&JsValue>,
        direction: Option<&str>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, false, ec)?;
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
        // Step 8: Let request be the result of running asynchronously execute a request with this and operation.
        // Step 9: Set cursor’s request to request.
        let source = self.source_for_store();
        let operation = IdbOperation::OpenCursor {
            source: source.clone(),
            range,
            direction,
            key_only: false,
        };
        // Step 10: Return request.
        self.add_request_operation(source, operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-openkeycursor>
    pub(crate) fn open_key_cursor(
        &self,
        query: Option<&JsValue>,
        direction: Option<&str>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let transaction be this’s transaction.
        // Step 2: Let store be this’s object store.
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        with_idb_factory(ec, |factory, ec| {
            self.validate_access(factory, false, ec)?;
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
        // Step 8: Let request be the result of running asynchronously execute a request with this and operation.
        // Step 9: Set cursor’s request to request.
        let source = self.source_for_store();
        let operation = IdbOperation::OpenCursor {
            source: source.clone(),
            range,
            direction,
            key_only: true,
        };
        // Step 10: Return request.
        self.add_request_operation(source, operation, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-createindex>
    pub(crate) fn create_index(
        &self,
        name: IdbName,
        key_path_value: &JsValue,
        unique: bool,
        multi_entry: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let info = realm_idb_info(ec)?;
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.transaction_object.get(ec);
            // Step 1: Let transaction be this’s transaction.
            // Step 2: Let store be this’s object store.
            // Step 3: If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
            if transaction.mode != IdbTransactionMode::Versionchange {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "not an upgrade transaction",
                    ec,
                ));
            }
            // Step 4: If store has been deleted, throw an "InvalidStateError" DOMException.
            let store_name = self.name_value();
            let deleted = match factory.find_database(transaction.connection, ec) {
                Some(database) => !database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .any(|candidate| candidate.name == store_name),
                None => true,
            };
            if deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the object store has been deleted",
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
            let database = factory
                .find_database(transaction.connection, ec)
                .ok_or_else(|| {
                    dom_exception_named_value("InvalidStateError", "missing database", ec)
                })?;
            // Step 6: If an index named name already exists in store, throw a "ConstraintError" DOMException.
            let index_already_exists = {
                let description = database.description.borrow();
                description
                    .stores
                    .iter()
                    .find(|candidate| candidate.name == store_name)
                    .is_some_and(|store_schema| {
                        store_schema.indexes.iter().any(|index| index.name == name)
                    })
            };
            if index_already_exists {
                return Err(dom_exception_named_value(
                    "ConstraintError",
                    "an index with that name already exists",
                    ec,
                ));
            }
            let key_path = parse_key_path_option(Some(key_path_value), ec)?;
            // Step 7: If keyPath is not a valid key path, throw a "SyntaxError" DOMException.
            if !is_valid_key_path(&key_path) {
                return Err(dom_exception_named_value(
                    "SyntaxError",
                    "the key path is not valid",
                    ec,
                ));
            }
            // Step 8: Let unique be options’s unique member.
            // Step 9: Let multiEntry be options’s multiEntry member.
            // Step 10: If keyPath is a sequence and multiEntry is true, throw an "InvalidAccessError" DOMException.
            if multi_entry && matches!(key_path, IdbKeyPath::Array(_)) {
                return Err(dom_exception_named_value(
                    "InvalidAccessError",
                    "a multiEntry index cannot have a sequence key path",
                    ec,
                ));
            }
            let store_found = {
                let mut description = database.description.borrow_mut();
                match description
                    .stores
                    .iter_mut()
                    .find(|candidate| candidate.name == store_name)
                {
                    Some(store_schema) => {
                        // Step 11: Let index be a new index in store. Set index’s name to name, key path to keyPath, unique flag to unique, and multiEntry flag to multiEntry.
                        let new_index = IdbIndexSchema {
                            name: name.clone(),
                            key_path: key_path.clone(),
                            unique,
                            multi_entry,
                        };
                        // Step 12: Add index to this’s index set.
                        store_schema.indexes.push(new_index);
                        store_schema
                            .indexes
                            .sort_by(|left, right| left.name.cmp(&right.name));
                        true
                    }
                    None => false,
                }
            };
            if !store_found {
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the object store was not found",
                    ec,
                ));
            }
            // Step 13: Return a new index handle associated with index and this.
            let index = IdbIndex::new(
                transaction.clone(),
                self.clone(),
                store_name.clone(),
                name.clone(),
                None,
                key_path.clone(),
                unique,
                multi_entry,
                ec,
            );
            let index = IdbIndex::create(index, ec)?;
            transaction.indexes.borrow_mut(ec).push(index.clone());
            let transaction_trace_id = trace_state_id(ec, self.transaction);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBObjectStoreCreateIndex",
                vec![
                    transaction_trace_id,
                    store_name.to_rust_string(),
                    name.to_rust_string(),
                ],
            );
            send_indexeddb_request(
                ec,
                IndexedDbRequest::CreateIndex {
                    reply: info.reply,
                    transaction: self.transaction,
                    store: store_name,
                    name,
                    key_path,
                    unique,
                    multi_entry,
                },
            )?;
            index.object_value(ec)
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-deleteindex>
    pub(crate) fn delete_index(
        &self,
        name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        let info = realm_idb_info(ec)?;
        with_idb_factory(ec, |factory, ec| {
            let transaction = self.transaction_object.get(ec);
            // Step 1: Let transaction be this’s transaction.
            // Step 2: Let store be this’s object store.
            // Step 3: If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
            if transaction.mode != IdbTransactionMode::Versionchange {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "not an upgrade transaction",
                    ec,
                ));
            }
            // Step 4: If store has been deleted, throw an "InvalidStateError" DOMException.
            let store_name = self.name_value();
            let deleted = match factory.find_database(transaction.connection, ec) {
                Some(database) => !database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .any(|candidate| candidate.name == store_name),
                None => true,
            };
            if deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the object store has been deleted",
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
            let database = factory
                .find_database(transaction.connection, ec)
                .ok_or_else(|| {
                    dom_exception_named_value("InvalidStateError", "missing database", ec)
                })?;
            // Step 6: Let index be the index named name in store, or throw a "NotFoundError" DOMException if none.
            // Step 7: Remove index from this’s index set.
            enum RemovedIndex {
                Removed,
                StoreNotFound,
                IndexNotFound,
            }
            let removed = {
                let mut description = database.description.borrow_mut();
                match description
                    .stores
                    .iter_mut()
                    .find(|candidate| candidate.name == store_name)
                {
                    Some(store_schema) => {
                        let before = store_schema.indexes.len();
                        store_schema.indexes.retain(|index| index.name != name);
                        if store_schema.indexes.len() == before {
                            RemovedIndex::IndexNotFound
                        } else {
                            RemovedIndex::Removed
                        }
                    }
                    None => RemovedIndex::StoreNotFound,
                }
            };
            match removed {
                RemovedIndex::Removed => {}
                RemovedIndex::StoreNotFound => {
                    return Err(dom_exception_named_value(
                        "NotFoundError",
                        "the object store was not found",
                        ec,
                    ));
                }
                RemovedIndex::IndexNotFound => {
                    return Err(dom_exception_named_value(
                        "NotFoundError",
                        "the index was not found",
                        ec,
                    ));
                }
            }
            // Step 8: Destroy index.
            transaction
                .indexes
                .borrow_mut(ec)
                .retain(|index| !(index.store_value() == store_name && index.name_value() == name));
            let transaction_trace_id = trace_state_id(ec, self.transaction);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBObjectStoreDeleteIndex",
                vec![
                    transaction_trace_id,
                    store_name.to_rust_string(),
                    name.to_rust_string(),
                ],
            );
            send_indexeddb_request(
                ec,
                IndexedDbRequest::DeleteIndex {
                    reply: info.reply,
                    transaction: self.transaction,
                    store: store_name,
                    index: name,
                },
            )
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-index>
    pub(crate) fn index(
        &self,
        index_name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        with_idb_factory(ec, |factory, ec| {
            // Step 1: Let transaction be this’s transaction.
            // Step 2: Let store be this’s object store.
            let transaction = self.transaction_object.get(ec);
            // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
            let store_name = self.name_value();
            let deleted = match factory.find_database(transaction.connection, ec) {
                Some(database) => !database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .any(|candidate| candidate.name == store_name),
                None => true,
            };
            if deleted {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the object store has been deleted",
                    ec,
                ));
            }
            // Step 4: If transaction’s state is finished, then throw an "InvalidStateError" DOMException.
            if transaction.state.get() == TransactionState::Finished {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "the transaction is finished",
                    ec,
                ));
            }
            // Step 5: Let index be the index named name in this’s index set if one exists, or throw a "NotFoundError" DOMException otherwise.
            let index = transaction
                .index_handle(&store_name, &index_name, factory, ec)?
                .ok_or_else(|| {
                    dom_exception_named_value("NotFoundError", "the index was not found", ec)
                })?;
            // Step 6: Return an index handle associated with index and this.
            index.object_value(ec)
        })
    }
}
