use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbDatabaseDescription, IdbKeyPath, IdbName, IdbObjectStoreSchema, IdbTransactionDurability,
    IdbTransactionMode, IndexedDbRequest,
};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::dom::event::{EventTarget, EventTargetAccess};
use crate::indexeddb::factory::{IdbFactory, IdbScriptObject};
use crate::indexeddb::key::is_valid_key_path;
use crate::indexeddb::key_path::parse_key_path_option;
use crate::indexeddb::name_list::create_a_sorted_name_list;
use crate::indexeddb::object_store::IdbObjectStore;
use crate::indexeddb::realm::{
    realm_idb_info, send_indexeddb_request, trace_state_id, with_idb_factory,
};
use crate::indexeddb::transaction::{IdbTransaction, TransactionState};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://w3c.github.io/IndexedDB/#idbdatabase>
#[gc_struct]
pub(crate) struct IdbDatabase {
    /// <https://dom.spec.whatwg.org/#interface-eventtarget>
    pub(crate) event_target: EventTarget,

    /// The associated connection's identifier (<https://w3c.github.io/IndexedDB/#database-connection>).
    #[ignore_trace]
    pub(crate) connection: u64,

    /// <https://w3c.github.io/IndexedDB/#database-name>
    #[ignore_trace]
    pub(crate) name: IdbName,

    /// Model-local mirror of the database's version and object store set (<https://w3c.github.io/IndexedDB/#database-construct>).
    #[ignore_trace]
    pub(crate) description: Rc<RefCell<IdbDatabaseDescription>>,

    /// <https://w3c.github.io/IndexedDB/#connection-close-pending-flag>
    #[ignore_trace]
    pub(crate) close_pending: Rc<Cell<bool>>,

    /// <https://w3c.github.io/IndexedDB/#database-upgrade-transaction>
    #[ignore_trace]
    pub(crate) upgrade_transaction: Rc<Cell<Option<u64>>>,
}

impl IdbDatabase {
    /// Creates the platform object's backing state for a connection (<https://w3c.github.io/IndexedDB/#database-connection>).
    pub(crate) fn new(
        connection: u64,
        name: IdbName,
        description: IdbDatabaseDescription,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            event_target: EventTarget::new(ec),
            connection,
            name,
            description: Rc::new(RefCell::new(description)),
            close_pending: Rc::new(Cell::new(false)),
            upgrade_transaction: Rc::new(Cell::new(None)),
        }
    }

    /// Creates and registers the `IDBDatabase` platform object for a connection.
    pub(crate) fn create(
        connection: u64,
        name: IdbName,
        description: IdbDatabaseDescription,
        factory: &IdbFactory,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let database = Self::new(connection, name, description, ec);
        let object = create_interface_instance::<Types, IdbDatabase>(database, ec)?;
        let database = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbDatabase>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbDatabase creation failed"))?;
        factory.upsert_script_object(IdbScriptObject::Database(database.clone()), ec);
        Ok(database)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-name>
    pub(crate) fn name(&self) -> &IdbName {
        // The name getter steps are to return this’s associated database’s name.
        &self.name
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-version>
    pub(crate) fn version(&self) -> u64 {
        // The version getter steps are to return this’s version.
        self.description.borrow().version
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-objectstorenames>
    pub(crate) fn object_store_names(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // Step 1: Let names be a list of the names of the object stores in this’s object store set.
        let names: Vec<IdbName> = self
            .description
            .borrow()
            .stores
            .iter()
            .map(|store| store.name.clone())
            .collect();
        // Step 2: Return the result (a DOMStringList) of creating a sorted name list with names.
        create_a_sorted_name_list(&names, ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-transaction>
    pub(crate) fn transaction(
        &self,
        scope_names: Vec<IdbName>,
        mode: &str,
        durability: Option<&str>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbTransaction, Types> {
        let info = realm_idb_info(ec)?;
        // Step 1: If a live upgrade transaction is associated with the connection, throw an "InvalidStateError" DOMException.
        if self.upgrade_transaction.get().is_some() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "a version change transaction is running",
                ec,
            ));
        }
        // Step 2: If this’s close pending flag is true, then throw an "InvalidStateError" DOMException.
        if self.close_pending.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the database is closed",
                ec,
            ));
        }
        // Step 3: Let scope be the set of unique strings in storeNames if it is a sequence, or a set containing one string equal to storeNames otherwise.
        let description = self.description.borrow().clone();
        let store_names: Vec<IdbName> = description
            .stores
            .iter()
            .map(|store| store.name.clone())
            .collect();
        // Note: the binding converts a single string and a sequence into the same IdbName list, so deduplicating the list gives the set of step 3.
        let mut scope: Vec<IdbName> = Vec::new();
        for idb_name in scope_names {
            if !store_names.contains(&idb_name) {
                // Step 4: If any string in scope is not the name of an object store in the connected database, throw a "NotFoundError" DOMException.
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the object store was not found",
                    ec,
                ));
            }
            if !scope.contains(&idb_name) {
                scope.push(idb_name);
            }
        }
        // Step 5: If scope is empty, throw an "InvalidAccessError" DOMException.
        if scope.is_empty() {
            return Err(dom_exception_named_value(
                "InvalidAccessError",
                "the transaction scope is empty",
                ec,
            ));
        }
        // Step 6: If mode is not "readonly" or "readwrite", throw a TypeError.
        let mode = IdbTransactionMode::parse(mode)
            .filter(|mode| *mode != IdbTransactionMode::Versionchange)
            .ok_or_else(|| ec.new_type_error("the transaction mode is not valid"))?;
        let durability = match durability {
            Some(value) => IdbTransactionDurability::parse(value)
                .ok_or_else(|| ec.new_type_error("the durability hint is not valid"))?,
            None => IdbTransactionDurability::Default,
        };
        // Step 7: Let transaction be a newly created transaction with this connection, mode, options’ durability member, and the set of object stores named in scope.
        // Step 8: Set transaction’s cleanup event loop to the current event loop.
        // Step 9: Return an IDBTransaction object representing transaction.
        with_idb_factory(ec, |factory, ec| {
            let tx_id = factory.allocate_id();
            let transaction = IdbTransaction::new(
                tx_id,
                self.connection,
                mode,
                scope.clone(),
                durability,
                TransactionState::Active,
                true,
                None,
                ec,
            );
            let transaction = IdbTransaction::create(transaction, factory, ec)?;
            let transaction_trace_id = trace_state_id(ec, tx_id);
            let connection_trace_id = trace_state_id(ec, self.connection);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBDatabaseTransaction",
                vec![
                    transaction_trace_id,
                    connection_trace_id,
                    mode.as_str().to_owned(),
                    scope_to_comma(&scope),
                ],
            );
            send_indexeddb_request(
                ec,
                IndexedDbRequest::CreateTransaction {
                    reply: info.reply,
                    transaction: tx_id,
                    connection: self.connection,
                    mode,
                    scope,
                    durability,
                },
            )?;
            Ok(transaction)
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-close>
    pub(crate) fn close(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        let connection_trace_id = trace_state_id(ec, self.connection);
        log_tla_event(
            ec,
            "IndexedDB",
            "IDBDatabaseClose",
            vec![connection_trace_id],
        );
        // Step 1: Run close a database connection with this connection.
        self.close_a_database_connection(ec)
    }

    /// <https://w3c.github.io/IndexedDB/#close-a-database-connection>
    fn close_a_database_connection(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        let info = realm_idb_info(ec)?;
        // Step 1: Set connection’s close pending flag to true.
        self.close_pending.set(true);
        // Step 2: If the forced flag is true, then for each transaction created using connection run abort a transaction with transaction and a newly created "AbortError" DOMException.
        // Note: The forced flag is set by the network process when the document owning the connection is destroyed.
        // Step 3: Wait for all transactions created using connection to complete.
        // Step 4: If the forced flag is true, then fire an event named close at connection.
        // Note: Steps 2-4 run in the network process, which owns the connection state.
        send_indexeddb_request(
            ec,
            IndexedDbRequest::CloseDatabase {
                reply: info.reply,
                connection: self.connection,
            },
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-createobjectstore>
    pub(crate) fn create_object_store(
        &self,
        name: IdbName,
        key_path_value: Option<&JsValue>,
        auto_increment: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbObjectStore, Types> {
        // Step 1: Let database be this’s associated database.
        // Step 2: Let transaction be database’s upgrade transaction if it is not null, or throw an "InvalidStateError" DOMException otherwise.
        let tx_id = self.upgrade_transaction.get().ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "no upgrade transaction", ec)
        })?;
        let info = realm_idb_info(ec)?;
        with_idb_factory(ec, |factory, ec| {
            let transaction = factory.find_transaction(tx_id, ec).ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "missing upgrade transaction", ec)
            })?;
            // Step 3: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if transaction.state.get() != TransactionState::Active {
                return Err(dom_exception_named_value(
                    "TransactionInactiveError",
                    "the transaction is not active",
                    ec,
                ));
            }
            // Step 4: Let keyPath be options’s keyPath member if it is not undefined or null, or null otherwise.
            let key_path = parse_key_path_option(key_path_value, ec)?;
            // Step 5: If keyPath is not null and is not a valid key path, throw a "SyntaxError" DOMException.
            if key_path != IdbKeyPath::Null && !is_valid_key_path(&key_path) {
                return Err(dom_exception_named_value(
                    "SyntaxError",
                    "the key path is not valid",
                    ec,
                ));
            }
            // Step 6: If an object store named name already exists in database throw a "ConstraintError" DOMException.
            let already_exists = self
                .description
                .borrow()
                .stores
                .iter()
                .any(|store| store.name == name);
            if already_exists {
                return Err(dom_exception_named_value(
                    "ConstraintError",
                    "an object store with that name already exists",
                    ec,
                ));
            }
            if transaction.mode != IdbTransactionMode::Versionchange {
                return Err(dom_exception_named_value(
                    "InvalidStateError",
                    "not an upgrade transaction",
                    ec,
                ));
            }
            // Step 7: Let autoIncrement be options’s autoIncrement member.
            // Step 8: If autoIncrement is true and keyPath is an empty string or any sequence (empty or otherwise), throw an "InvalidAccessError" DOMException.
            if auto_increment
                && (key_path == IdbKeyPath::String(String::new())
                    || matches!(key_path, IdbKeyPath::Array(_)))
            {
                return Err(dom_exception_named_value(
                    "InvalidAccessError",
                    "autoIncrement cannot be used with an empty or sequence key path",
                    ec,
                ));
            }
            {
                let mut description = self.description.borrow_mut();
                // Step 9: Let store be a new object store in database. Set the created object store’s name to name. If autoIncrement is true, then the created object store uses a key generator. If keyPath is not null, set the created object store’s key path to keyPath.
                description.stores.push(IdbObjectStoreSchema {
                    name: name.clone(),
                    key_path: key_path.clone(),
                    auto_increment,
                    indexes: Vec::new(),
                });
                description
                    .stores
                    .sort_by(|left, right| left.name.cmp(&right.name));
            }
            transaction.scope.borrow_mut().push(name.clone());
            // Step 10: Return a new object store handle associated with store and transaction.
            let store = IdbObjectStore::new(
                transaction.clone(),
                name.clone(),
                None,
                key_path.clone(),
                auto_increment,
                ec,
            );
            let store = IdbObjectStore::create(store, ec)?;
            transaction.object_stores.borrow_mut(ec).push(store.clone());
            let transaction_trace_id = trace_state_id(ec, tx_id);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBDatabaseCreateObjectStore",
                vec![transaction_trace_id, name.to_rust_string()],
            );
            send_indexeddb_request(
                ec,
                IndexedDbRequest::CreateObjectStore {
                    reply: info.reply,
                    transaction: tx_id,
                    name,
                    key_path,
                    auto_increment,
                },
            )?;
            Ok(store)
        })
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-deleteobjectstore>
    pub(crate) fn delete_object_store(
        &self,
        name: IdbName,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: Let database be this’s associated database.
        // Step 2: Let transaction be database’s upgrade transaction if it is not null, or throw an "InvalidStateError" DOMException otherwise.
        let tx_id = self.upgrade_transaction.get().ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "no upgrade transaction", ec)
        })?;
        let info = realm_idb_info(ec)?;
        with_idb_factory(ec, |factory, ec| {
            let transaction = factory.find_transaction(tx_id, ec).ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "missing upgrade transaction", ec)
            })?;
            // Step 3: If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if transaction.state.get() != TransactionState::Active {
                return Err(dom_exception_named_value(
                    "TransactionInactiveError",
                    "the transaction is not active",
                    ec,
                ));
            }
            // Step 4: Let store be the object store named name in database, or throw a "NotFoundError" DOMException if none.
            let existed = {
                let mut description = self.description.borrow_mut();
                let before = description.stores.len();
                description.stores.retain(|store| store.name != name);
                description.stores.len() != before
            };
            if !existed {
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the object store was not found",
                    ec,
                ));
            }
            // Step 5: Remove store from this’s object store set.
            // Note: step 4 already removed it from the mirrored database description.
            // Step 6: If there is an object store handle associated with store and transaction, remove all entries from its index set.
            // Step 7: Destroy store.
            transaction
                .scope
                .borrow_mut()
                .retain(|store| store != &name);
            transaction
                .object_stores
                .borrow_mut(ec)
                .retain(|store| store.name_value() != name);
            transaction
                .indexes
                .borrow_mut(ec)
                .retain(|index| index.store_value() != name);
            let transaction_trace_id = trace_state_id(ec, tx_id);
            log_tla_event(
                ec,
                "IndexedDB",
                "IDBDatabaseDeleteObjectStore",
                vec![transaction_trace_id, name.to_rust_string()],
            );
            send_indexeddb_request(
                ec,
                IndexedDbRequest::DeleteObjectStore {
                    reply: info.reply,
                    transaction: tx_id,
                    name,
                },
            )
        })
    }

    /// Looks up the mirrored object store construct for `name`.
    pub(crate) fn find_store_schema(&self, name: &IdbName) -> Option<IdbObjectStoreSchema> {
        self.description
            .borrow()
            .stores
            .iter()
            .find(|store| &store.name == name)
            .cloned()
    }
}

impl EventTargetAccess for IdbDatabase {
    fn get_event_target(&self, _ec: &mut dyn ExecutionContext<Types>) -> EventTarget {
        self.event_target.clone()
    }
}

/// Formats a transaction scope for the TLA+ trace arguments.
fn scope_to_comma(scope: &[IdbName]) -> String {
    let mut names: Vec<String> = scope.iter().map(|name| name.to_rust_string()).collect();
    names.sort();
    names.join(",")
}
