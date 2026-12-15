//! Indexed Database API domain layer.
//!
//! <https://w3c.github.io/IndexedDB/>
//!
//! Script objects live here in the content process; every database operation
//! and the standard's parallel state live in the network process.  The
//! content process sends requests over the network extension channel and
//! handles the tasks the parallel steps queue.

pub(crate) mod key;
pub(crate) mod platform;

pub(crate) use key::{
    KeyPathExtraction, can_inject_key_path, convert_key_to_value, convert_value_to_key,
    exact_key_range, extract_key_from_record, is_valid_key_path, js_value_to_serialized_record,
    serialized_record_to_js_value,
};
pub(crate) use platform::{
    HandlerCompletion, IdbCursor, IdbCursorWithValue, IdbDatabase, IdbFactory, IdbIndex,
    IdbKeyRange, IdbObjectStore, IdbOpenDBRequest, IdbRequest, IdbRequestBase, IdbTransaction,
    IdbVersionChangeEvent, IndexedDbState, PendingPromise, RequestSource, TransactionState,
};

use ipc_messages::indexeddb::{
    IdbError, IdbIndexSchema, IdbKey, IdbKeyPath, IdbKeyRange as WireKeyRange, IdbName,
    IdbOperation, IdbReplyTarget, IdbRequestResult, IdbSource, IdbTask, IdbTransactionDurability,
    IdbTransactionMode, Request as NetworkIndexedDbRequest,
};
use ipc_messages::network::Request as NetworkRequest;
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};
use verification::TLATracer;

use crate::dom::event::{Event, EventTarget};
use crate::dom::{EventPathItem, dispatch_with_path};
use crate::js::Types;
use crate::js::platform_objects::with_global_scope;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dictionary::{DictionaryAccess, convert_js_to_dictionary};
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

struct RealmIdbInfo {
    reply: IdbReplyTarget,
    env: ipc_messages::content::EventLoopId,
    storage_key: Option<String>,
}

fn realm_idb_info(ec: &mut dyn ExecutionContext<Types>) -> Completion<RealmIdbInfo, Types> {
    let outcome = with_global_scope(ec, |global_scope, _ec| {
        let Some(command_sender) = global_scope.content_command_sender() else {
            return Ok(None);
        };
        let Some(document_id) = global_scope.document_id() else {
            return Ok(None);
        };
        let Some(env) = global_scope.event_loop_id() else {
            return Ok(None);
        };
        Ok(Some(RealmIdbInfo {
            reply: IdbReplyTarget {
                content_command_sender: command_sender,
                document_id,
            },
            env,
            storage_key: global_scope.indexed_db_storage_key(),
        }))
    })?;
    outcome.ok_or_else(|| {
        dom_exception_named_value("UnknownError", "IndexedDB is unavailable in this realm", ec)
    })
}

fn log_trace(ec: &mut dyn ExecutionContext<Types>, event: &str, args: Vec<String>) {
    let sender = with_global_scope(ec, |global_scope, _ec| Ok(global_scope.trace_sender()))
        .ok()
        .flatten();
    if let Some(sender) = sender {
        let mut tracer = TLATracer::new("IndexedDB", "formal-web:content", Some(sender));
        tracer.log_with_location(Some("IndexedDB"), event, args, file!(), line!());
    }
}

fn with_idb_state<R>(
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(IndexedDbState, &mut dyn ExecutionContext<Types>) -> Completion<R, Types>,
) -> Completion<R, Types> {
    with_global_scope(ec, |global_scope, ec| {
        let state = global_scope.indexed_db_state(ec);
        f(state, ec)
    })
}

fn send_indexeddb_request(
    ec: &mut dyn ExecutionContext<Types>,
    request: NetworkIndexedDbRequest,
) -> Completion<(), Types> {
    let sender = with_global_scope(ec, |global_scope, _ec| {
        Ok(global_scope.network_extension_sender())
    })?;
    let Some(sender) = sender else {
        return Err(dom_exception_named_value(
            "UnknownError",
            "the network process is unavailable",
            ec,
        ));
    };
    sender
        .send(NetworkRequest::IndexedDb(request))
        .map_err(|error| dom_exception_named_value("UnknownError", &error.to_string(), ec))
}

fn dom_error_value(error: &IdbError, ec: &mut dyn ExecutionContext<Types>) -> JsValue {
    dom_exception_named_value(&error.name, &error.message, ec)
}

fn find_request_base(
    state: &IndexedDbState,
    id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<IdbRequestBase> {
    state
        .requests
        .get(ec)
        .into_iter()
        .find(|request| request.base.id == id)
        .map(|request| request.base)
}

fn find_open_request_base(
    state: &IndexedDbState,
    id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<IdbRequestBase> {
    state
        .open_requests
        .get(ec)
        .into_iter()
        .find(|request| request.base.id == id)
        .map(|request| request.base)
}

fn find_transaction(
    state: &IndexedDbState,
    id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<IdbTransaction> {
    state
        .transactions
        .get(ec)
        .into_iter()
        .find(|transaction| transaction.id == id)
}

fn find_database(
    state: &IndexedDbState,
    connection: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<IdbDatabase> {
    state
        .databases
        .get(ec)
        .into_iter()
        .find(|database| database.connection == connection)
}

fn upsert_request(
    state: &IndexedDbState,
    request: IdbRequest,
    ec: &mut dyn ExecutionContext<Types>,
) {
    let id = request.base.id;
    let mut requests = state.requests.borrow_mut(ec);
    if let Some(existing) = requests.iter_mut().find(|entry| entry.base.id == id) {
        *existing = request;
    } else {
        requests.push(request);
    }
}

fn upsert_open_request(
    state: &IndexedDbState,
    request: IdbOpenDBRequest,
    ec: &mut dyn ExecutionContext<Types>,
) {
    let id = request.base.id;
    let mut requests = state.open_requests.borrow_mut(ec);
    if let Some(existing) = requests.iter_mut().find(|entry| entry.base.id == id) {
        *existing = request;
    } else {
        requests.push(request);
    }
}

fn upsert_database(
    state: &IndexedDbState,
    database: IdbDatabase,
    ec: &mut dyn ExecutionContext<Types>,
) {
    let connection = database.connection;
    let mut databases = state.databases.borrow_mut(ec);
    if let Some(existing) = databases
        .iter_mut()
        .find(|entry| entry.connection == connection)
    {
        *existing = database;
    } else {
        databases.push(database);
    }
}

fn upsert_transaction(
    state: &IndexedDbState,
    transaction: IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) {
    let id = transaction.id;
    let mut transactions = state.transactions.borrow_mut(ec);
    if let Some(existing) = transactions.iter_mut().find(|entry| entry.id == id) {
        *existing = transaction;
    } else {
        transactions.push(transaction);
    }
}

fn create_request_object(
    state: &IndexedDbState,
    id: u64,
    transaction: u64,
    source: RequestSource,
    is_open: bool,
    database_name: Option<IdbName>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    let base = IdbRequestBase::new(id, transaction, source, ec);
    *base.database_name.borrow_mut() = database_name;
    if is_open {
        let object =
            create_interface_instance::<Types, IdbOpenDBRequest>(IdbOpenDBRequest { base }, ec)?;
        let domain = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbOpenDBRequest>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbOpenDBRequest creation failed"))?;
        upsert_open_request(state, domain, ec);
        Ok(object)
    } else {
        let object = create_interface_instance::<Types, IdbRequest>(IdbRequest { base }, ec)?;
        let domain = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbRequest>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbRequest creation failed"))?;
        upsert_request(state, domain, ec);
        Ok(object)
    }
}

fn create_database_object(
    state: &IndexedDbState,
    connection: u64,
    name: IdbName,
    description: ipc_messages::indexeddb::IdbDatabaseDescription,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbDatabase, Types> {
    let database = IdbDatabase::new(connection, name, description, ec);
    let object = create_interface_instance::<Types, IdbDatabase>(database, ec)?;
    let domain = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<IdbDatabase>().cloned())
        .ok_or_else(|| ec.new_type_error("IdbDatabase creation failed"))?;
    upsert_database(state, domain.clone(), ec);
    Ok(domain)
}

fn create_transaction_object(
    state: &IndexedDbState,
    transaction: IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbTransaction, Types> {
    let object = create_interface_instance::<Types, IdbTransaction>(transaction, ec)?;
    let domain = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<IdbTransaction>().cloned())
        .ok_or_else(|| ec.new_type_error("IdbTransaction creation failed"))?;
    upsert_transaction(state, domain.clone(), ec);
    Ok(domain)
}

fn alloc_open_id(state: &IndexedDbState) -> u64 {
    let id = state.next_open.get();
    state.next_open.set(id + 1);
    id
}

fn alloc_request_id(state: &IndexedDbState) -> u64 {
    let id = state.next_request.get();
    state.next_request.set(id + 1);
    id
}

fn alloc_promise_id(state: &IndexedDbState) -> u64 {
    let id = state.next_promise.get();
    state.next_promise.set(id + 1);
    id
}

fn alloc_transaction_id(state: &IndexedDbState) -> u64 {
    let id = state.next_transaction.get();
    state.next_transaction.set(id + 1);
    id
}

fn dom_string_list_contains_impl(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let Some(object) = Types::value_as_object(&this) else {
        return Ok(ec.value_from_bool(false));
    };
    let undefined = ec.value_undefined();
    let needle = ec.to_rust_string(args.first().cloned().unwrap_or(undefined))?;
    let length_value = EcmascriptHost::get(ec, &object, "length")?;
    let length = Types::value_as_number(&length_value).unwrap_or(0.0) as u32;
    for index in 0..length {
        let key = ec.property_key_from_index(index);
        let item = ExecutionContext::get(ec, object.clone(), key)?;
        if Types::value_as_string(&item)
            .map(|string| ec.js_string_to_rust_string(&string))
            .as_deref()
            == Some(needle.as_str())
        {
            return Ok(ec.value_from_bool(true));
        }
    }
    Ok(ec.value_from_bool(false))
}

fn dom_string_list_item_impl(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let Some(object) = Types::value_as_object(&this) else {
        return Ok(ec.value_null());
    };
    let undefined = ec.value_undefined();
    let index_value = args.first().cloned().unwrap_or(undefined);
    let index = ec.to_number(index_value)?;
    if !index.is_finite() || index < 0.0 {
        return Ok(ec.value_null());
    }
    let property_key = ec.property_key_from_index(index as u32);
    let value = ExecutionContext::get(ec, object, property_key);
    match value {
        Ok(value) if !Types::value_is_undefined(&value) => Ok(value),
        _ => Ok(ec.value_null()),
    }
}

fn object_store_deleted(
    state: &IndexedDbState,
    store: &IdbObjectStore,
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> bool {
    let Some(database) = find_database(state, transaction.connection, ec) else {
        return true;
    };
    !database
        .description
        .borrow()
        .stores
        .iter()
        .any(|candidate| candidate.name == store.name)
}

fn index_deleted(
    state: &IndexedDbState,
    index: &IdbIndex,
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> bool {
    let Some(database) = find_database(state, transaction.connection, ec) else {
        return true;
    };
    !database
        .description
        .borrow()
        .stores
        .iter()
        .find(|candidate| candidate.name == index.store)
        .is_some_and(|store_schema| {
            store_schema
                .indexes
                .iter()
                .any(|candidate| candidate.name == index.name)
        })
}

fn validate_index_access(
    state: &IndexedDbState,
    index: &IdbIndex,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbTransaction, Types> {
    let transaction = find_transaction(state, index.transaction, ec)
        .ok_or_else(|| dom_exception_named_value("InvalidStateError", "missing transaction", ec))?;
    if index_deleted(state, index, &transaction, ec) {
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

fn cursor_source_deleted(
    state: &IndexedDbState,
    cursor: &IdbCursor,
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> bool {
    let Some(database) = find_database(state, transaction.connection, ec) else {
        return true;
    };
    let description = database.description.borrow();
    match &cursor.source {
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

fn validate_cursor_access(
    state: &IndexedDbState,
    cursor: &IdbCursor,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbTransaction, Types> {
    let transaction = find_transaction(state, cursor.transaction, ec)
        .ok_or_else(|| dom_exception_named_value("InvalidStateError", "missing transaction", ec))?;
    if transaction.state.get() != TransactionState::Active {
        return Err(dom_exception_named_value(
            "TransactionInactiveError",
            "the transaction is not active",
            ec,
        ));
    }
    if cursor_source_deleted(state, cursor, &transaction, ec) {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "the cursor's source has been deleted",
            ec,
        ));
    }
    if !cursor.got_value.get() {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "the cursor is currently being iterated",
            ec,
        ));
    }
    Ok(transaction)
}

fn validate_object_store_access(
    state: &IndexedDbState,
    store: &IdbObjectStore,
    write: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbTransaction, Types> {
    let transaction = find_transaction(state, store.transaction, ec)
        .ok_or_else(|| dom_exception_named_value("InvalidStateError", "missing transaction", ec))?;
    if object_store_deleted(state, store, &transaction, ec) {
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

fn create_dom_string_list(
    names: &[IdbName],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let mut sorted = names.to_vec();
    sorted.sort();
    let array = ec.create_empty_array();
    let length_key = ec.property_key_from_str("length");
    let length_value = ec.value_from_number(sorted.len() as f64);
    ec.set(array.clone(), length_key, length_value, true)?;
    for (index, name) in sorted.iter().enumerate() {
        let value = ec.value_from_string(ec.js_string_from_utf16(&name.0));
        let key = ec.property_key_from_index(index as u32);
        ec.set(array.clone(), key, value, true)?;
    }
    let contains_key = ec.property_key_from_str("contains");
    let contains_fn = crate::js::create_builtin_fn_static(
        ec,
        dom_string_list_contains_impl,
        1,
        contains_key.clone(),
    );
    ec.set(
        array.clone(),
        contains_key,
        Types::value_from_object(Types::object_from_function(contains_fn)),
        true,
    )?;
    let item_key = ec.property_key_from_str("item");
    let item_fn =
        crate::js::create_builtin_fn_static(ec, dom_string_list_item_impl, 1, item_key.clone());
    ec.set(
        array.clone(),
        item_key,
        Types::value_from_object(Types::object_from_function(item_fn)),
        true,
    )?;
    Ok(Types::value_from_object(array))
}

/// <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>
pub(crate) fn idb_factory_open(
    name: IdbName,
    version: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let Some(storage_key) = info.storage_key else {
        return Err(dom_exception_named_value(
            "SecurityError",
            "the origin is opaque",
            ec,
        ));
    };
    if version.is_some_and(|version| version == 0) {
        return Err(ec.new_type_error("The version provided is 0"));
    }
    with_idb_state(ec, |state, ec| {
        let id = alloc_open_id(&state);
        let object = create_request_object(
            &state,
            id,
            0,
            RequestSource::None,
            true,
            Some(name.clone()),
            ec,
        )?;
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
                name: name.clone(),
                version,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>
pub(crate) fn idb_factory_delete_database(
    name: IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let Some(storage_key) = info.storage_key else {
        return Err(dom_exception_named_value(
            "SecurityError",
            "the origin is opaque",
            ec,
        ));
    };
    with_idb_state(ec, |state, ec| {
        let id = alloc_open_id(&state);
        let object = create_request_object(
            &state,
            id,
            0,
            RequestSource::None,
            true,
            Some(name.clone()),
            ec,
        )?;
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
                name: name.clone(),
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>
pub(crate) fn idb_factory_databases(
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let Some(storage_key) = info.storage_key else {
        return Err(dom_exception_named_value(
            "SecurityError",
            "the origin is opaque",
            ec,
        ));
    };
    let (promise_value, resolvers) = ec.new_promise_pending()?;
    with_idb_state(ec, |state, ec| {
        let id = alloc_promise_id(&state);
        state
            .promises
            .borrow_mut(ec)
            .push(PendingPromise { id, resolvers });
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::Databases {
                reply: info.reply,
                promise: id,
                env: info.env,
                storage_key,
            },
        )?;
        Ok(())
    })?;
    Ok(promise_value)
}

/// <https://w3c.github.io/IndexedDB/#dom-idbfactory-cmp>
pub(crate) fn idb_factory_cmp(
    first: &JsValue,
    second: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<i16, Types> {
    let first_key = convert_value_to_key(first, ec)?;
    let second_key = convert_value_to_key(second, ec)?;
    let ordering = compare_keys_content(&first_key, &second_key);
    Ok(match ordering {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}

fn compare_keys_content(first: &IdbKey, second: &IdbKey) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn rank(key: &IdbKey) -> u8 {
        match key {
            IdbKey::Number(_) => 0,
            IdbKey::Date(_) => 1,
            IdbKey::String(_) => 2,
            IdbKey::Binary(_) => 3,
            IdbKey::Array(_) => 4,
        }
    }
    let (a, b) = (rank(first), rank(second));
    if a != b {
        return a.cmp(&b);
    }
    match (first, second) {
        (IdbKey::Number(x), IdbKey::Number(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (IdbKey::Date(x), IdbKey::Date(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (IdbKey::String(x), IdbKey::String(y)) => x.cmp(y),
        (IdbKey::Binary(x), IdbKey::Binary(y)) => x.cmp(y),
        (IdbKey::Array(x), IdbKey::Array(y)) => {
            for (left, right) in x.iter().zip(y.iter()) {
                let order = compare_keys_content(left, right);
                if order != Ordering::Equal {
                    return order;
                }
            }
            x.len().cmp(&y.len())
        }
        _ => Ordering::Equal,
    }
}

/// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-transaction>
pub(crate) fn idb_database_transaction(
    database: &IdbDatabase,
    scope_names: Vec<IdbName>,
    mode: &str,
    durability: Option<&str>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let mode = IdbTransactionMode::parse(mode)
        .ok_or_else(|| ec.new_type_error("the transaction mode is not valid"))?;
    if mode == IdbTransactionMode::Versionchange {
        return Err(ec.new_type_error("versionchange transactions cannot be created by script"));
    }
    let durability = match durability {
        Some(value) => IdbTransactionDurability::parse(value)
            .ok_or_else(|| ec.new_type_error("the durability hint is not valid"))?,
        None => IdbTransactionDurability::Default,
    };
    let description = database.description.borrow().clone();
    let store_names: Vec<IdbName> = description
        .stores
        .iter()
        .map(|store| store.name.clone())
        .collect();
    let scope: Vec<IdbName> = if scope_names.is_empty() {
        store_names.clone()
    } else {
        let mut scope = Vec::new();
        for idb_name in scope_names {
            if !store_names.contains(&idb_name) {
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
        scope
    };
    if scope.is_empty() && !store_names.is_empty() {
        return Err(dom_exception_named_value(
            "InvalidAccessError",
            "the transaction scope is empty",
            ec,
        ));
    }
    if database.upgrade_transaction.get().is_some() {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "a version change transaction is running",
            ec,
        ));
    }
    if database.close_pending.get() {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "the database is closed",
            ec,
        ));
    }
    with_idb_state(ec, |state, ec| {
        let tx_id = alloc_transaction_id(&state);
        let transaction = IdbTransaction::new(
            tx_id,
            database.connection,
            mode,
            scope.clone(),
            durability,
            TransactionState::Active,
            true,
            None,
            ec,
        );
        let transaction = create_transaction_object(&state, transaction, ec)?;
        log_trace(
            ec,
            "IDBDatabaseTransaction",
            vec![
                tx_id.to_string(),
                database.connection.to_string(),
                mode.as_str().to_owned(),
                scope_to_comma(&scope),
            ],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::CreateTransaction {
                reply: info.reply,
                transaction: tx_id,
                connection: database.connection,
                mode,
                scope,
                durability,
            },
        )?;
        Ok(Types::value_from_object(
            transaction
                .event_target
                .reflector
                .clone()
                .ok_or_else(|| ec.new_type_error("transaction has no reflector"))?,
        ))
    })
}

fn scope_to_comma(scope: &[IdbName]) -> String {
    let mut names: Vec<String> = scope.iter().map(|name| name.to_rust_string()).collect();
    names.sort();
    names.join(",")
}

/// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-close>
pub(crate) fn idb_database_close(
    database: &IdbDatabase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let info = realm_idb_info(ec)?;
    database.close_pending.set(true);
    send_indexeddb_request(
        ec,
        NetworkIndexedDbRequest::CloseDatabase {
            reply: info.reply,
            connection: database.connection,
        },
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-createobjectstore>
pub(crate) fn idb_database_create_object_store(
    database: &IdbDatabase,
    name: IdbName,
    key_path_value: Option<&JsValue>,
    auto_increment: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let tx_id = database.upgrade_transaction.get().ok_or_else(|| {
        dom_exception_named_value("InvalidStateError", "no upgrade transaction", ec)
    })?;
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, tx_id, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing upgrade transaction", ec)
        })?;
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        let key_path = parse_key_path_option(key_path_value, ec)?;
        if key_path != IdbKeyPath::Null && !is_valid_key_path(&key_path) {
            return Err(dom_exception_named_value(
                "SyntaxError",
                "the key path is not valid",
                ec,
            ));
        }
        let name_idb = name;
        {
            let mut description = database.description.borrow_mut();
            if description
                .stores
                .iter()
                .any(|store| store.name == name_idb)
            {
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
            description
                .stores
                .push(ipc_messages::indexeddb::IdbObjectStoreSchema {
                    name: name_idb.clone(),
                    key_path: key_path.clone(),
                    auto_increment,
                    indexes: Vec::new(),
                });
            description
                .stores
                .sort_by(|left, right| left.name.cmp(&right.name));
        }
        transaction.scope.borrow_mut().push(name_idb.clone());
        let object_store = IdbObjectStore {
            transaction: tx_id,
            name: name_idb.clone(),
            key_path: key_path.clone(),
            auto_increment,
            key_path_cache: js_engine::gc::gc_cell_new(None, ec),
        };
        let object = create_interface_instance::<Types, IdbObjectStore>(object_store.clone(), ec)?;
        transaction
            .object_stores
            .borrow_mut(ec)
            .push((object_store, object.clone()));
        log_trace(
            ec,
            "IDBDatabaseCreateObjectStore",
            vec![tx_id.to_string(), name_idb.to_rust_string()],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::CreateObjectStore {
                reply: info.reply,
                transaction: tx_id,
                name: name_idb,
                key_path,
                auto_increment,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbdatabase-deleteobjectstore>
pub(crate) fn idb_database_delete_object_store(
    database: &IdbDatabase,
    name: IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let tx_id = database.upgrade_transaction.get().ok_or_else(|| {
        dom_exception_named_value("InvalidStateError", "no upgrade transaction", ec)
    })?;
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, tx_id, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing upgrade transaction", ec)
        })?;
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        let name_idb = name;
        {
            let mut description = database.description.borrow_mut();
            let before = description.stores.len();
            description.stores.retain(|store| store.name != name_idb);
            if description.stores.len() == before {
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the object store was not found",
                    ec,
                ));
            }
        }
        transaction
            .scope
            .borrow_mut()
            .retain(|store| store != &name_idb);
        transaction
            .object_stores
            .borrow_mut(ec)
            .retain(|(store, _)| store.name != name_idb);
        log_trace(
            ec,
            "IDBDatabaseDeleteObjectStore",
            vec![tx_id.to_string(), name_idb.to_rust_string()],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::DeleteObjectStore {
                reply: info.reply,
                transaction: tx_id,
                name: name_idb,
            },
        )
    })
}

fn parse_key_path_option(
    value: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbKeyPath, Types> {
    let Some(value) = value else {
        return Ok(IdbKeyPath::Null);
    };
    if Types::value_is_undefined(value) || Types::value_is_null(value) {
        return Ok(IdbKeyPath::Null);
    }
    if let Some(object) = Types::value_as_object(value) {
        if ec.is_array(value)? {
            let length_value = EcmascriptHost::get(ec, &object, "length")?;
            let length = Types::value_as_number(&length_value).unwrap_or(0.0) as u32;
            let mut parts = Vec::new();
            for index in 0..length {
                let key = ec.property_key_from_index(index);
                let item = ExecutionContext::get(ec, object.clone(), key)?;
                parts.push(ec.to_rust_string(item)?);
            }
            return Ok(IdbKeyPath::Array(parts));
        }
        let string = ec.to_rust_string(value.clone())?;
        return Ok(IdbKeyPath::String(string));
    }
    let string = ec.to_rust_string(value.clone())?;
    Ok(IdbKeyPath::String(string))
}

fn key_path_to_js_value(
    key_path: &IdbKeyPath,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match key_path {
        IdbKeyPath::Null => Ok(ec.value_null()),
        IdbKeyPath::String(path) => Ok(ec.value_from_string(ec.js_string_from_str(path))),
        IdbKeyPath::Array(parts) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(parts.len() as f64);
            ec.set(array.clone(), length_key, length_value, true)?;
            for (index, part) in parts.iter().enumerate() {
                let value = ec.value_from_string(ec.js_string_from_str(part));
                let key = ec.property_key_from_index(index as u32);
                ec.set(array.clone(), key, value, true)?;
            }
            Ok(Types::value_from_object(array))
        }
    }
}

fn key_range_from_js_value(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<WireKeyRange>, Types> {
    if Types::value_is_undefined(value) || Types::value_is_null(value) {
        return Ok(None);
    }
    if let Some(object) = Types::value_as_object(value) {
        let range = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbKeyRange>().cloned());
        if let Some(range) = range {
            return Ok(Some(range.range.clone()));
        }
    }
    let key = convert_value_to_key(value, ec)?;
    Ok(Some(exact_key_range(key)))
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-put>
pub(crate) fn idb_object_store_store_value(
    store: &IdbObjectStore,
    value: &JsValue,
    key_value: Option<&JsValue>,
    no_overwrite: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        // Step 3: If store has been deleted, throw an "InvalidStateError" DOMException.
        // Step 4: If transaction's state is not active, then throw a "TransactionInactiveError" DOMException.
        // Step 5: If transaction is a read-only transaction, throw a "ReadOnlyError" DOMException.
        let transaction = validate_object_store_access(&state, store, true, ec)?;
        let key_given = key_value.is_some_and(|value| !Types::value_is_undefined(value));
        // Step 6: If store uses in-line keys and key was given, throw a "DataError" DOMException.
        let uses_inline_keys = store.key_path != IdbKeyPath::Null;
        if uses_inline_keys && key_given {
            return Err(dom_exception_named_value(
                "DataError",
                "an explicit key was given for a store with a key path",
                ec,
            ));
        }
        // Step 7: If store uses out-of-line keys and has no key generator and key was not given, throw a "DataError" DOMException.
        if !uses_inline_keys && !store.auto_increment && !key_given {
            return Err(dom_exception_named_value(
                "DataError",
                "no key was given",
                ec,
            ));
        }
        // Step 8: If key was given, then: convert a value to a key; rethrow; invalid -> DataError.
        let explicit_key = if key_given {
            Some(convert_value_to_key(key_value.expect("key was given"), ec)?)
        } else {
            None
        };
        // Step 10: Let clone be a clone of value in targetRealm during transaction.
        let serialized = js_value_to_serialized_record(value, ec)?;
        // Step 11: If store uses in-line keys, then extract a key from clone using the store's key path.
        if uses_inline_keys {
            match extract_key_from_record(&store.key_path, &serialized) {
                KeyPathExtraction::Invalid => {
                    return Err(dom_exception_named_value(
                        "DataError",
                        "the key path yields an invalid key",
                        ec,
                    ));
                }
                KeyPathExtraction::Failure => {
                    if !store.auto_increment {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "the key path does not yield a key",
                            ec,
                        ));
                    }
                    if !can_inject_key_path(&store.key_path, &serialized) {
                        return Err(dom_exception_named_value(
                            "DataError",
                            "a key cannot be injected into the value",
                            ec,
                        ));
                    }
                }
                KeyPathExtraction::Key(_) => {}
            }
        }
        let request_id = alloc_request_id(&state);
        let source = RequestSource::ObjectStore(store.name.clone());
        let object = create_request_object(
            &state,
            request_id,
            store.transaction,
            source,
            false,
            None,
            ec,
        )?;
        transaction.request_list.borrow_mut().push(request_id);
        log_trace(
            ec,
            "AsynchronouslyExecuteRequest",
            vec![request_id.to_string(), store.transaction.to_string()],
        );
        let operation = if no_overwrite {
            IdbOperation::Add {
                store: store.name.clone(),
                value: serialized,
                key: explicit_key,
            }
        } else {
            IdbOperation::Put {
                store: store.name.clone(),
                value: serialized,
                key: explicit_key,
            }
        };
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: store.transaction,
                source: IdbSource::ObjectStore {
                    store: store.name.clone(),
                },
                operation,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

fn source_for_store(store: &IdbObjectStore) -> IdbSource {
    IdbSource::ObjectStore {
        store: store.name.clone(),
    }
}

fn add_request_operation(
    store: &IdbObjectStore,
    source: IdbSource,
    make_operation: impl FnOnce() -> Completion<IdbOperation, Types>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let operation = make_operation()?;
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, store.transaction, ec).ok_or_else(|| {
            dom_exception_named_value("TransactionInactiveError", "no transaction", ec)
        })?;
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        let request_id = alloc_request_id(&state);
        let source_descriptor = match &source {
            IdbSource::ObjectStore { store } => RequestSource::ObjectStore(store.clone()),
            IdbSource::Index { store, index } => RequestSource::Index(store.clone(), index.clone()),
        };
        let object = create_request_object(
            &state,
            request_id,
            store.transaction,
            source_descriptor,
            false,
            None,
            ec,
        )?;
        transaction.request_list.borrow_mut().push(request_id);
        log_trace(
            ec,
            "AsynchronouslyExecuteRequest",
            vec![request_id.to_string(), store.transaction.to_string()],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: store.transaction,
                source: source.clone(),
                operation,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-get>
pub(crate) fn idb_object_store_get(
    store: &IdbObjectStore,
    query: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, false, ec)
    })?;
    let range = key_range_from_js_value(query, ec)?.ok_or_else(|| {
        dom_exception_named_value("DataError", "the query is not a valid key", ec)
    })?;
    let source = source_for_store(store);
    add_request_operation(
        store,
        source.clone(),
        || {
            Ok(IdbOperation::Get {
                source,
                key: range,
                key_only: false,
            })
        },
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getkey>
pub(crate) fn idb_object_store_get_key(
    store: &IdbObjectStore,
    query: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, false, ec)
    })?;
    let range = key_range_from_js_value(query, ec)?.ok_or_else(|| {
        dom_exception_named_value("DataError", "the query is not a valid key", ec)
    })?;
    let source = source_for_store(store);
    add_request_operation(
        store,
        source.clone(),
        || {
            Ok(IdbOperation::Get {
                source,
                key: range,
                key_only: true,
            })
        },
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getall>
pub(crate) fn idb_object_store_get_all(
    store: &IdbObjectStore,
    query: Option<&JsValue>,
    count: Option<u64>,
    key_only: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, false, ec)
    })?;
    let range = match query {
        Some(value) => key_range_from_js_value(value, ec)?,
        None => None,
    };
    if count.is_some_and(|count| count == 0) {
        return Err(ec.new_type_error("The count provided is 0"));
    }
    let source = source_for_store(store);
    add_request_operation(
        store,
        source.clone(),
        || {
            Ok(IdbOperation::GetAll {
                source,
                range,
                count,
                key_only,
            })
        },
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-delete>
pub(crate) fn idb_object_store_delete(
    store: &IdbObjectStore,
    query: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, true, ec)
    })?;
    let range = key_range_from_js_value(query, ec)?.ok_or_else(|| {
        dom_exception_named_value("DataError", "the query is not a valid key", ec)
    })?;
    let source = source_for_store(store);
    add_request_operation(
        store,
        source,
        || {
            Ok(IdbOperation::Delete {
                store: store.name.clone(),
                key: range,
            })
        },
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-clear>
pub(crate) fn idb_object_store_clear(
    store: &IdbObjectStore,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, true, ec)
    })?;
    let source = source_for_store(store);
    add_request_operation(
        store,
        source,
        || {
            Ok(IdbOperation::Clear {
                store: store.name.clone(),
            })
        },
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-count>
pub(crate) fn idb_object_store_count(
    store: &IdbObjectStore,
    query: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, false, ec)
    })?;
    let range = match query {
        Some(value) => key_range_from_js_value(value, ec)?,
        None => None,
    };
    let source = source_for_store(store);
    add_request_operation(
        store,
        source.clone(),
        || Ok(IdbOperation::Count { source, range }),
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-opencursor>
pub(crate) fn idb_object_store_open_cursor(
    store: &IdbObjectStore,
    query: Option<&JsValue>,
    direction: Option<&str>,
    key_only: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        validate_object_store_access(&state, store, false, ec)
    })?;
    let range = match query {
        Some(value) => key_range_from_js_value(value, ec)?,
        None => None,
    };
    let direction = match direction {
        Some(value) => ipc_messages::indexeddb::IdbCursorDirection::parse(value)
            .ok_or_else(|| ec.new_type_error("the cursor direction is not valid"))?,
        None => ipc_messages::indexeddb::IdbCursorDirection::Next,
    };
    let source = source_for_store(store);
    add_request_operation(
        store,
        source.clone(),
        || {
            Ok(IdbOperation::OpenCursor {
                source,
                range,
                direction,
                key_only,
            })
        },
        ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-createindex>
pub(crate) fn idb_object_store_create_index(
    store: &IdbObjectStore,
    name: IdbName,
    key_path_value: &JsValue,
    unique: bool,
    multi_entry: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, store.transaction, ec).ok_or_else(|| {
            dom_exception_named_value("TransactionInactiveError", "no transaction", ec)
        })?;
        // Step 3: If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
        if transaction.mode != IdbTransactionMode::Versionchange {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "not an upgrade transaction",
                ec,
            ));
        }
        // Step 4: If store has been deleted, throw an "InvalidStateError" DOMException.
        if object_store_deleted(&state, store, &transaction, ec) {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the object store has been deleted",
                ec,
            ));
        }
        // Step 5: If transaction's state is not active, then throw a "TransactionInactiveError" DOMException.
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        let database = find_database(&state, transaction.connection, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing database", ec)
        })?;
        let name_idb = name;
        // Step 6: If an index named name already exists in store, throw a "ConstraintError" DOMException.
        {
            let description = database.description.borrow();
            if description
                .stores
                .iter()
                .find(|candidate| candidate.name == store.name)
                .is_some_and(|store_schema| {
                    store_schema
                        .indexes
                        .iter()
                        .any(|index| index.name == name_idb)
                })
            {
                return Err(dom_exception_named_value(
                    "ConstraintError",
                    "an index with that name already exists",
                    ec,
                ));
            }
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
        // Step 10: If keyPath is a sequence and multiEntry is true, throw an "InvalidAccessError" DOMException.
        if multi_entry && matches!(key_path, IdbKeyPath::Array(_)) {
            return Err(dom_exception_named_value(
                "InvalidAccessError",
                "a multiEntry index cannot have a sequence key path",
                ec,
            ));
        }
        {
            let mut description = database.description.borrow_mut();
            let Some(store_schema) = description
                .stores
                .iter_mut()
                .find(|candidate| candidate.name == store.name)
            else {
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the object store was not found",
                    ec,
                ));
            };
            store_schema.indexes.push(IdbIndexSchema {
                name: name_idb.clone(),
                key_path: key_path.clone(),
                unique,
                multi_entry,
            });
            store_schema
                .indexes
                .sort_by(|left, right| left.name.cmp(&right.name));
        }
        let index = IdbIndex {
            transaction: store.transaction,
            store: store.name.clone(),
            name: name_idb.clone(),
            key_path: key_path.clone(),
            unique,
            multi_entry,
            key_path_cache: js_engine::gc::gc_cell_new(None, ec),
        };
        let object = create_interface_instance::<Types, IdbIndex>(index.clone(), ec)?;
        transaction
            .indexes
            .borrow_mut(ec)
            .push((index, object.clone()));
        log_trace(
            ec,
            "IDBObjectStoreCreateIndex",
            vec![
                store.transaction.to_string(),
                store.name.to_rust_string(),
                name_idb.to_rust_string(),
            ],
        );
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::CreateIndex {
                reply: info.reply,
                transaction: store.transaction,
                store: store.name.clone(),
                name: name_idb,
                key_path,
                unique,
                multi_entry,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-deleteindex>
pub(crate) fn idb_object_store_delete_index(
    store: &IdbObjectStore,
    name: IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, store.transaction, ec).ok_or_else(|| {
            dom_exception_named_value("TransactionInactiveError", "no transaction", ec)
        })?;
        // Step 3: If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
        if transaction.mode != IdbTransactionMode::Versionchange {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "not an upgrade transaction",
                ec,
            ));
        }
        // Step 4: If store has been deleted, throw an "InvalidStateError" DOMException.
        if object_store_deleted(&state, store, &transaction, ec) {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the object store has been deleted",
                ec,
            ));
        }
        // Step 5: If transaction's state is not active, then throw a "TransactionInactiveError" DOMException.
        if transaction.state.get() != TransactionState::Active {
            return Err(dom_exception_named_value(
                "TransactionInactiveError",
                "the transaction is not active",
                ec,
            ));
        }
        let database = find_database(&state, transaction.connection, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing database", ec)
        })?;
        let name_idb = name;
        {
            let mut description = database.description.borrow_mut();
            let Some(store_schema) = description
                .stores
                .iter_mut()
                .find(|candidate| candidate.name == store.name)
            else {
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the object store was not found",
                    ec,
                ));
            };
            let before = store_schema.indexes.len();
            store_schema.indexes.retain(|index| index.name != name_idb);
            if store_schema.indexes.len() == before {
                return Err(dom_exception_named_value(
                    "NotFoundError",
                    "the index was not found",
                    ec,
                ));
            }
        }
        transaction
            .indexes
            .borrow_mut(ec)
            .retain(|(index, _)| !(index.store == store.name && index.name == name_idb));
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::DeleteIndex {
                reply: info.reply,
                transaction: store.transaction,
                store: store.name.clone(),
                index: name_idb,
            },
        )
    })
}

pub(crate) fn find_or_create_object_store(
    state: &IndexedDbState,
    transaction: &IdbTransaction,
    store_name: &IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbObjectStore, Types> {
    if let Some((store, _)) = transaction
        .object_stores
        .get(ec)
        .into_iter()
        .find(|(store, _)| &store.name == store_name)
    {
        return Ok(store);
    }
    let database = find_database(state, transaction.connection, ec)
        .ok_or_else(|| dom_exception_named_value("InvalidStateError", "missing database", ec))?;
    let schema = database
        .description
        .borrow()
        .stores
        .iter()
        .find(|store| &store.name == store_name)
        .cloned()
        .ok_or_else(|| {
            dom_exception_named_value("NotFoundError", "the object store was not found", ec)
        })?;
    let store = IdbObjectStore {
        transaction: transaction.id,
        name: schema.name,
        key_path: schema.key_path,
        auto_increment: schema.auto_increment,
        key_path_cache: js_engine::gc::gc_cell_new(None, ec),
    };
    Ok(store)
}

pub(crate) fn find_or_create_object_store_object(
    state: &IndexedDbState,
    transaction: &IdbTransaction,
    store_name: &IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(IdbObjectStore, JsObject), Types> {
    if let Some(found) = transaction
        .object_stores
        .get(ec)
        .into_iter()
        .find(|(store, _)| &store.name == store_name)
    {
        return Ok(found);
    }
    let store = find_or_create_object_store(state, transaction, store_name, ec)?;
    let object = create_interface_instance::<Types, IdbObjectStore>(store.clone(), ec)?;
    transaction
        .object_stores
        .borrow_mut(ec)
        .push((store.clone(), object.clone()));
    Ok((store, object))
}

pub(crate) fn find_or_create_index_object(
    state: &IndexedDbState,
    index: &IdbIndex,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(IdbIndex, JsObject), Types> {
    let transaction = find_transaction(state, index.transaction, ec).ok_or_else(|| {
        dom_exception_named_value("TransactionInactiveError", "no transaction", ec)
    })?;
    if let Some(found) = transaction
        .indexes
        .get(ec)
        .into_iter()
        .find(|(candidate, _)| candidate.store == index.store && candidate.name == index.name)
    {
        return Ok(found);
    }
    let object = create_interface_instance::<Types, IdbIndex>(index.clone(), ec)?;
    transaction
        .indexes
        .borrow_mut(ec)
        .push((index.clone(), object.clone()));
    Ok((index.clone(), object))
}

/// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-objectstore>
pub(crate) fn idb_transaction_object_store(
    transaction: &IdbTransaction,
    name: IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    if transaction.state.get() == TransactionState::Finished {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "the transaction is finished",
            ec,
        ));
    }
    let name_idb = name;
    if !transaction.scope.borrow().contains(&name_idb) {
        return Err(dom_exception_named_value(
            "NotFoundError",
            "the object store is not in the transaction scope",
            ec,
        ));
    }
    with_idb_state(ec, |state, ec| {
        let (_, object) = find_or_create_object_store_object(&state, transaction, &name_idb, ec)?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-commit>
pub(crate) fn idb_transaction_commit(
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if transaction.state.get() != TransactionState::Active {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "the transaction is not active",
            ec,
        ));
    }
    let info = realm_idb_info(ec)?;
    transaction.state.set(TransactionState::Committing);
    log_trace(ec, "IDBTransactionCommit", vec![transaction.id.to_string()]);
    send_indexeddb_request(
        ec,
        NetworkIndexedDbRequest::CommitTransaction {
            reply: info.reply,
            transaction: transaction.id,
        },
    )
}

/// <https://w3c.github.io/IndexedDB/#dom-idbtransaction-abort>
pub(crate) fn idb_transaction_abort(
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if matches!(
        transaction.state.get(),
        TransactionState::Committing | TransactionState::Finished
    ) {
        return Err(dom_exception_named_value(
            "InvalidStateError",
            "the transaction is committing or finished",
            ec,
        ));
    }
    let info = realm_idb_info(ec)?;
    abort_transaction_from_event_loop(transaction, &info.reply, ec)
}

fn abort_transaction_from_event_loop(
    transaction: &IdbTransaction,
    _reply: &IdbReplyTarget,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if transaction.state.get() == TransactionState::Finished {
        return Ok(());
    }
    transaction.state.set(TransactionState::Finished);
    set_transaction_error(
        transaction,
        IdbError::new("AbortError", "the transaction was aborted"),
    );
    if let Some(old_description) = transaction.old_description.borrow().clone() {
        with_idb_state(ec, |state, ec| {
            if let Some(database) = find_database(&state, transaction.connection, ec) {
                *database.description.borrow_mut() = old_description;
                database.upgrade_transaction.set(None);
            }
            Ok(())
        })?;
    }
    let info = realm_idb_info(ec)?;
    send_indexeddb_request(
        ec,
        NetworkIndexedDbRequest::AbortTransaction {
            reply: info.reply,
            transaction: transaction.id,
        },
    )
}

fn set_transaction_error(transaction: &IdbTransaction, error: IdbError) {
    if transaction.error.borrow().is_none() {
        *transaction.error.borrow_mut() = Some(error);
    }
}

/// <https://w3c.github.io/IndexedDB/#dom-idbindex-get>
pub(crate) fn idb_index_query(
    index: &IdbIndex,
    kind: IndexQueryKind,
    query: Option<&JsValue>,
    count: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let source = IdbSource::Index {
        store: index.store.clone(),
        index: index.name.clone(),
    };
    let operation = match kind {
        IndexQueryKind::Get => {
            let range = query
                .map(|value| key_range_from_js_value(value, ec))
                .transpose()?
                .flatten()
                .ok_or_else(|| {
                    dom_exception_named_value("DataError", "the query is not a valid key", ec)
                })?;
            IdbOperation::Get {
                source: source.clone(),
                key: range,
                key_only: false,
            }
        }
        IndexQueryKind::GetKey => {
            let range = query
                .map(|value| key_range_from_js_value(value, ec))
                .transpose()?
                .flatten()
                .ok_or_else(|| {
                    dom_exception_named_value("DataError", "the query is not a valid key", ec)
                })?;
            IdbOperation::Get {
                source: source.clone(),
                key: range,
                key_only: true,
            }
        }
        IndexQueryKind::GetAll => {
            let range = match query {
                Some(value) => key_range_from_js_value(value, ec)?,
                None => None,
            };
            if count.is_some_and(|count| count == 0) {
                return Err(ec.new_type_error("The count provided is 0"));
            }
            IdbOperation::GetAll {
                source: source.clone(),
                range,
                count,
                key_only: false,
            }
        }
        IndexQueryKind::GetAllKeys => {
            let range = match query {
                Some(value) => key_range_from_js_value(value, ec)?,
                None => None,
            };
            if count.is_some_and(|count| count == 0) {
                return Err(ec.new_type_error("The count provided is 0"));
            }
            IdbOperation::GetAll {
                source: source.clone(),
                range,
                count,
                key_only: true,
            }
        }
        IndexQueryKind::Count => {
            let range = match query {
                Some(value) => key_range_from_js_value(value, ec)?,
                None => None,
            };
            IdbOperation::Count {
                source: source.clone(),
                range,
            }
        }
    };
    with_idb_state(ec, |state, ec| {
        let transaction = validate_index_access(&state, index, ec)?;
        let request_id = alloc_request_id(&state);
        let source_descriptor = RequestSource::Index(index.store.clone(), index.name.clone());
        let object = create_request_object(
            &state,
            request_id,
            index.transaction,
            source_descriptor,
            false,
            None,
            ec,
        )?;
        transaction.request_list.borrow_mut().push(request_id);
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: index.transaction,
                source,
                operation,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

pub(crate) enum IndexQueryKind {
    Get,
    GetKey,
    GetAll,
    GetAllKeys,
    Count,
}

/// <https://w3c.github.io/IndexedDB/#dom-idbcursor-continue>
pub(crate) fn idb_cursor_continue(
    cursor: &IdbCursor,
    key: Option<&JsValue>,
    primary_key: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let info = realm_idb_info(ec)?;
    let key = key
        .map(|value| convert_value_to_key(value, ec))
        .transpose()?;
    let primary_key = primary_key
        .map(|value| convert_value_to_key(value, ec))
        .transpose()?;
    if let Some(key) = key.as_ref() {
        let current_key = cursor.key.borrow().clone().ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "cursor has no value", ec)
        })?;
        let descending = matches!(
            cursor.direction,
            ipc_messages::indexeddb::IdbCursorDirection::Prev
                | ipc_messages::indexeddb::IdbCursorDirection::PrevUnique
        );
        let order = compare_keys_content(key, &current_key);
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
        if let (Some(primary), std::cmp::Ordering::Equal) = (primary_key.as_ref(), order) {
            let current_primary = cursor.primary_key.borrow().clone().ok_or_else(|| {
                dom_exception_named_value("InvalidStateError", "cursor has no value", ec)
            })?;
            let primary_order = compare_keys_content(primary, &current_primary);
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
    with_idb_state(ec, |state, ec| {
        let transaction = validate_cursor_access(&state, cursor, ec)?;
        cursor.got_value.set(false);
        let request_id = cursor.request;
        let base = find_request_base(&state, request_id, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing cursor request", ec)
        })?;
        base.done.set(false);
        transaction.request_list.borrow_mut().push(request_id);
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: cursor.transaction,
                source: cursor.source.clone(),
                operation: IdbOperation::Continue {
                    count: None,
                    key,
                    primary_key,
                },
            },
        )
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbcursor-advance>
pub(crate) fn idb_cursor_advance(
    cursor: &IdbCursor,
    count: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if count == 0 {
        return Err(ec.new_type_error("The count provided is 0"));
    }
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = validate_cursor_access(&state, cursor, ec)?;
        cursor.got_value.set(false);
        if let Some(base) = find_request_base(&state, cursor.request, ec) {
            base.done.set(false);
        }
        transaction.request_list.borrow_mut().push(cursor.request);
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: cursor.request,
                transaction: cursor.transaction,
                source: cursor.source.clone(),
                operation: IdbOperation::Continue {
                    count: Some(count),
                    key: None,
                    primary_key: None,
                },
            },
        )
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbcursor-delete>
pub(crate) fn idb_cursor_delete(
    cursor: &IdbCursor,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = validate_cursor_access(&state, cursor, ec)?;
        if transaction.mode == IdbTransactionMode::Readonly {
            return Err(dom_exception_named_value(
                "ReadOnlyError",
                "the transaction is read-only",
                ec,
            ));
        }
        let request_id = alloc_request_id(&state);
        let source_descriptor = match &cursor.source {
            IdbSource::ObjectStore { store } => RequestSource::ObjectStore(store.clone()),
            IdbSource::Index { store, index } => RequestSource::Index(store.clone(), index.clone()),
        };
        let object = create_request_object(
            &state,
            request_id,
            cursor.transaction,
            source_descriptor,
            false,
            None,
            ec,
        )?;
        transaction.request_list.borrow_mut().push(request_id);
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: cursor.transaction,
                source: cursor.source.clone(),
                operation: IdbOperation::DeleteCursorRecord,
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbcursor-update>
pub(crate) fn idb_cursor_update(
    cursor: &IdbCursor,
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let info = realm_idb_info(ec)?;
    let serialized = js_value_to_serialized_record(value, ec)?;
    with_idb_state(ec, |state, ec| {
        let transaction = validate_cursor_access(&state, cursor, ec)?;
        if transaction.mode == IdbTransactionMode::Readonly {
            return Err(dom_exception_named_value(
                "ReadOnlyError",
                "the transaction is read-only",
                ec,
            ));
        }
        let request_id = alloc_request_id(&state);
        let source_descriptor = match &cursor.source {
            IdbSource::ObjectStore { store } => RequestSource::ObjectStore(store.clone()),
            IdbSource::Index { store, index } => RequestSource::Index(store.clone(), index.clone()),
        };
        let object = create_request_object(
            &state,
            request_id,
            cursor.transaction,
            source_descriptor,
            false,
            None,
            ec,
        )?;
        transaction.request_list.borrow_mut().push(request_id);
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: cursor.transaction,
                source: cursor.source.clone(),
                operation: IdbOperation::UpdateCursorRecord { value: serialized },
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-only>
pub(crate) fn idb_key_range_only(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbKeyRange, Types> {
    let key = convert_value_to_key(value, ec)?;
    Ok(IdbKeyRange {
        range: exact_key_range(key),
    })
}

/// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-lowerbound>
pub(crate) fn idb_key_range_bounds(
    lower: Option<&JsValue>,
    upper: Option<&JsValue>,
    lower_open: bool,
    upper_open: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbKeyRange, Types> {
    let lower_key = match lower {
        Some(value) => Some(convert_value_to_key(value, ec)?),
        None => None,
    };
    let upper_key = match upper {
        Some(value) => Some(convert_value_to_key(value, ec)?),
        None => None,
    };
    if let (Some(low), Some(high)) = (&lower_key, &upper_key) {
        let ordering = compare_keys_content(low, high);
        if ordering == std::cmp::Ordering::Greater
            || (ordering == std::cmp::Ordering::Equal && (lower_open || upper_open))
        {
            return Err(dom_exception_named_value(
                "DataError",
                "the lower bound is greater than the upper bound",
                ec,
            ));
        }
    }
    Ok(IdbKeyRange {
        range: WireKeyRange {
            lower: lower_key,
            upper: upper_key,
            lower_open: lower.is_none() || lower_open,
            upper_open: upper.is_none() || upper_open,
        },
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct EventDispatchOutcome {
    pub(crate) canceled: bool,
    pub(crate) threw: bool,
}

/// Dispatch an event at an indexed database event target.
pub(crate) fn dispatch_event_at_target(
    ec: &mut dyn ExecutionContext<Types>,
    target: &EventTarget,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    version_change: Option<(u64, Option<u64>)>,
) -> Completion<EventDispatchOutcome, Types> {
    dispatch_event_at_target_with_parents(
        ec,
        target,
        &[],
        event_type,
        bubbles,
        cancelable,
        version_change,
    )
}

pub(crate) fn dispatch_event_at_target_with_parents(
    ec: &mut dyn ExecutionContext<Types>,
    target: &EventTarget,
    parents: &[EventTarget],
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    version_change: Option<(u64, Option<u64>)>,
) -> Completion<EventDispatchOutcome, Types> {
    let mut path = vec![EventPathItem {
        invocation_target: target.clone(),
        shadow_adjusted_target: Some(target.clone()),
        has_activation_behavior: false,
    }];
    for parent in parents {
        path.push(EventPathItem {
            invocation_target: parent.clone(),
            shadow_adjusted_target: None,
            has_activation_behavior: false,
        });
    }
    let time_millis = 0.0;
    let event_domain = Event::new(
        event_type.to_owned(),
        bubbles,
        cancelable,
        false,
        true,
        time_millis,
        ec,
    );
    if let Some((old_version, new_version)) = version_change {
        let version_event = IdbVersionChangeEvent {
            event: event_domain,
            old_version,
            new_version,
        };
        let object = create_interface_instance::<Types, IdbVersionChangeEvent>(version_event, ec)?;
        let domain = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbVersionChangeEvent>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbVersionChangeEvent creation failed"))?;
        let event = domain.event;
        let not_canceled = dispatch_with_path(ec, &path, &event)?;
        let threw = *event.legacy_output_did_listeners_throw_flag.borrow(ec);
        Ok(EventDispatchOutcome {
            canceled: !not_canceled,
            threw,
        })
    } else {
        let object = create_interface_instance::<Types, Event>(event_domain, ec)?;
        let event = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<Event>().cloned())
            .ok_or_else(|| ec.new_type_error("Event creation failed"))?;
        let not_canceled = dispatch_with_path(ec, &path, &event)?;
        let threw = *event.legacy_output_did_listeners_throw_flag.borrow(ec);
        Ok(EventDispatchOutcome {
            canceled: !not_canceled,
            threw,
        })
    }
}

fn event_parents_for_transaction(
    state: &IndexedDbState,
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Vec<EventTarget> {
    find_database(state, transaction.connection, ec)
        .map(|database| vec![database.event_target])
        .unwrap_or_default()
}

fn event_parents_for_request(
    state: &IndexedDbState,
    base: &IdbRequestBase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Vec<EventTarget> {
    let transaction_id = base.transaction.get();
    if transaction_id == 0 {
        return Vec::new();
    }
    let Some(transaction) = find_transaction(state, transaction_id, ec) else {
        return Vec::new();
    };
    let mut parents = vec![transaction.event_target.clone()];
    parents.extend(event_parents_for_transaction(state, &transaction, ec));
    parents
}

/// <https://w3c.github.io/IndexedDB/#cleanup-indexed-database-transactions>
pub(crate) fn cleanup_indexed_db_transactions(ec: &mut dyn ExecutionContext<Types>) {
    let transactions = match with_idb_state(ec, |state, ec| {
        let mut transactions = Vec::new();
        for transaction in state.transactions.get(ec) {
            transactions.push(transaction);
        }
        Ok(transactions)
    }) {
        Ok(transactions) => transactions,
        Err(_) => return,
    };
    for transaction in transactions {
        if !transaction.cleanup_pending.get() {
            continue;
        }
        log_trace(ec, "CleanupATransaction", vec![transaction.id.to_string()]);
        transaction.cleanup_pending.set(false);
        if transaction.state.get() == TransactionState::Active {
            transaction.state.set(TransactionState::Inactive);
        }
    }
    let transactions = match with_idb_state(ec, |state, ec| {
        let mut result = Vec::new();
        for transaction in state.transactions.get(ec) {
            result.push(transaction);
        }
        Ok(result)
    }) {
        Ok(transactions) => transactions,
        Err(_) => return,
    };
    for transaction in transactions {
        if transaction.state.get() == TransactionState::Inactive
            && transaction.request_list.borrow().is_empty()
            && !transaction.cleanup_pending.get()
            && matches!(
                transaction.mode,
                IdbTransactionMode::Versionchange
                    | IdbTransactionMode::Readwrite
                    | IdbTransactionMode::Readonly
            )
            && let Ok(info) = realm_idb_info(ec)
        {
            log_trace(
                ec,
                "AutomaticallyCommitATransaction",
                vec![transaction.id.to_string()],
            );
            transaction.state.set(TransactionState::Committing);
            let _ = send_indexeddb_request(
                ec,
                NetworkIndexedDbRequest::CommitTransaction {
                    reply: info.reply,
                    transaction: transaction.id,
                },
            );
        }
    }
}

/// Handle a task queued by the network process's parallel steps.
pub(crate) fn handle_indexed_db_task(
    task: IdbTask,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if let IdbTask::OpenSuccess { open_request, .. } = &task {
        let upgraded = with_idb_state(ec, |state, ec| {
            Ok(find_open_request_base(&state, *open_request, ec)
                .is_some_and(|base| base.upgraded.get()))
        })?;
        if upgraded {
            log_trace(
                ec,
                "WaitForUpgradeTransactionToFinish",
                vec![open_request.to_string()],
            );
        }
    }
    log_trace(ec, "RunNextTask", vec!["e1".to_owned()]);
    if matches!(task, IdbTask::TransactionComplete { .. }) {
        log_trace(ec, "ProcessParallelQueue", Vec::new());
    }
    match task {
        IdbTask::OpenError {
            open_request,
            error,
        } => handle_open_error(open_request, error, ec),
        IdbTask::OpenSuccess {
            open_request,
            connection,
            description,
        } => handle_open_success(open_request, connection, description, ec),
        IdbTask::UpgradeNeeded {
            open_request,
            connection,
            transaction,
            old_version,
            description,
        } => handle_upgrade_needed(
            open_request,
            connection,
            transaction,
            old_version,
            description,
            ec,
        ),
        IdbTask::VersionChange {
            open_request,
            connection,
            old_version,
            new_version,
        } => handle_version_change(open_request, connection, old_version, new_version, ec),
        IdbTask::Blocked {
            open_request,
            old_version,
            new_version,
        } => {
            if let Some(base) = with_idb_state(ec, |state, ec| {
                Ok(find_open_request_base(&state, open_request, ec))
            })? {
                dispatch_event_at_target(
                    ec,
                    &base.event_target,
                    "blocked",
                    false,
                    false,
                    Some((old_version, Some(new_version))),
                )?;
                mark_pending_handler_other(ec);
            }
            Ok(())
        }
        IdbTask::DeleteSuccess {
            open_request,
            old_version,
        } => {
            if let Some(base) = with_idb_state(ec, |state, ec| {
                Ok(find_open_request_base(&state, open_request, ec))
            })? {
                base.done.set(true);
                let undefined = ec.value_undefined();
                base.result.set(undefined, ec);
                dispatch_event_at_target(
                    ec,
                    &base.event_target,
                    "success",
                    false,
                    false,
                    Some((old_version, None)),
                )?;
                mark_pending_handler_other(ec);
            }
            Ok(())
        }
        IdbTask::RequestSuccess { request, result } => handle_request_success(request, result, ec),
        IdbTask::RequestError { request, error } => handle_request_error(request, error, ec),
        IdbTask::AbortRequest { request } => handle_abort_request(request, ec),
        IdbTask::TransactionAborted {
            transaction,
            description,
            error,
        } => handle_transaction_aborted(transaction, description, error, ec),
        IdbTask::TransactionComplete { transaction } => {
            handle_transaction_complete(transaction, ec)
        }
        IdbTask::Close { connection } => handle_close_event(connection, ec),
        IdbTask::SettleDatabases { promise, result } => {
            handle_settle_databases(promise, result, ec)
        }
    }
}

fn mark_pending_handler_other(ec: &mut dyn ExecutionContext<Types>) {
    let _ = with_idb_state(ec, |state, _ec| {
        *state.pending_handler_completion.borrow_mut() = Some(HandlerCompletion::Other);
        Ok(())
    });
}

fn handle_open_error(
    open_request: u64,
    error: IdbError,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let base = with_idb_state(ec, |state, ec| {
        find_open_request_base(&state, open_request, ec)
            .ok_or_else(|| ec.new_type_error("missing open request"))
    })?;
    base.done.set(true);
    let undefined = ec.value_undefined();
    base.result.set(undefined, ec);
    *base.error.borrow_mut() = Some(error);
    dispatch_event_at_target(ec, &base.event_target, "error", false, false, None)?;
    mark_pending_handler_other(ec);
    Ok(())
}

fn handle_open_success(
    open_request: u64,
    connection: u64,
    description: ipc_messages::indexeddb::IdbDatabaseDescription,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let base = with_idb_state(ec, |state, ec| {
        find_open_request_base(&state, open_request, ec)
            .ok_or_else(|| ec.new_type_error("missing open request"))
    })?;
    let database = with_idb_state(ec, |state, ec| {
        if let Some(existing) = find_database(&state, connection, ec) {
            *existing.description.borrow_mut() = description.clone();
            existing.close_pending.set(false);
            Ok(existing)
        } else {
            let name = base
                .database_name
                .borrow()
                .clone()
                .unwrap_or_else(|| IdbName::from_rust_str(""));
            create_database_object(&state, connection, name, description.clone(), ec)
        }
    })?;
    let database_object = database
        .event_target
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("database has no reflector"))?;
    base.done.set(true);
    base.result
        .set(Types::value_from_object(database_object), ec);
    base.transaction.set(0);
    let _outcome = dispatch_event_at_target(ec, &base.event_target, "success", false, false, None)?;
    mark_pending_handler_other(ec);
    Ok(())
}

fn handle_upgrade_needed(
    open_request: u64,
    connection: u64,
    transaction_id: u64,
    old_version: u64,
    description: ipc_messages::indexeddb::IdbDatabaseDescription,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let base = with_idb_state(ec, |state, ec| {
        find_open_request_base(&state, open_request, ec)
            .ok_or_else(|| ec.new_type_error("missing open request"))
    })?;
    let database = with_idb_state(ec, |state, ec| {
        let name = base
            .database_name
            .borrow()
            .clone()
            .or_else(|| find_database_name_from_state(&state, connection, ec))
            .unwrap_or_else(|| IdbName::from_rust_str(""));
        let old_description = ipc_messages::indexeddb::IdbDatabaseDescription {
            version: old_version,
            stores: description.stores.clone(),
        };
        let database = if let Some(existing) = find_database(&state, connection, ec) {
            *existing.description.borrow_mut() = description.clone();
            existing
        } else {
            create_database_object(&state, connection, name, description.clone(), ec)?
        };
        database.upgrade_transaction.set(Some(transaction_id));
        let transaction = IdbTransaction::new(
            transaction_id,
            connection,
            IdbTransactionMode::Versionchange,
            description
                .stores
                .iter()
                .map(|store| store.name.clone())
                .collect(),
            IdbTransactionDurability::Default,
            TransactionState::Active,
            false,
            Some(old_description),
            ec,
        );
        let transaction = create_transaction_object(&state, transaction, ec)?;
        let _ = transaction;
        Ok(database)
    })?;
    base.upgraded.set(true);
    let transaction = with_idb_state(ec, |state, ec| {
        find_transaction(&state, transaction_id, ec)
            .ok_or_else(|| ec.new_type_error("missing upgrade transaction"))
    })?;
    let database_object = database
        .event_target
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("database has no reflector"))?;
    let transaction_object = transaction
        .event_target
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("transaction has no reflector"))?;
    base.done.set(true);
    base.transaction.set(transaction_id);
    base.result
        .set(Types::value_from_object(database_object), ec);
    let _ = transaction_object;
    let outcome = dispatch_event_at_target(
        ec,
        &base.event_target,
        "upgradeneeded",
        false,
        false,
        Some((old_version, Some(description.version))),
    )?;
    with_idb_state(ec, |state, _ec| {
        *state.pending_handler_completion.borrow_mut() = Some(HandlerCompletion::UpgradeNeeded {
            transaction: transaction_id,
            threw: outcome.threw,
        });
        Ok(())
    })?;
    Ok(())
}

fn find_database_name_from_state(
    state: &IndexedDbState,
    connection: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<IdbName> {
    find_database(state, connection, ec).map(|database| database.name)
}

fn handle_version_change(
    open_request: u64,
    connection: u64,
    old_version: u64,
    new_version: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let database = with_idb_state(ec, |state, ec| {
        find_database(&state, connection, ec).ok_or_else(|| ec.new_type_error("missing database"))
    });
    let database = match database {
        Ok(database) => database,
        Err(_) => return Ok(()),
    };
    let closed = database.close_pending.get();
    if !closed {
        dispatch_event_at_target(
            ec,
            &database.event_target,
            "versionchange",
            false,
            false,
            Some((old_version, Some(new_version))),
        )?;
    }
    with_idb_state(ec, |state, _ec| {
        *state.pending_handler_completion.borrow_mut() = Some(HandlerCompletion::VersionChange {
            open_request,
            connection,
        });
        Ok(())
    })
}

fn handle_request_success(
    request: u64,
    result: IdbRequestResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let (base, transaction_id) = with_idb_state(ec, |state, ec| {
        let base = find_request_base(&state, request, ec)
            .ok_or_else(|| ec.new_type_error("missing request"))?;
        let transaction_id = base.transaction.get();
        Ok((base, transaction_id))
    })?;
    if base.done.get() {
        return Ok(());
    }
    let transaction = if transaction_id == 0 {
        None
    } else {
        with_idb_state(ec, |state, ec| {
            Ok(find_transaction(&state, transaction_id, ec))
        })?
    };
    if let Some(transaction) = transaction.as_ref() {
        if transaction.state.get() == TransactionState::Finished {
            return Ok(());
        }
        let list = transaction.request_list.borrow().clone();
        if list.contains(&request) {
            transaction
                .request_list
                .borrow_mut()
                .retain(|id| *id != request);
        }
        if transaction.state.get() == TransactionState::Inactive {
            transaction.state.set(TransactionState::Active);
        }
    }
    let value = request_result_to_js(request, result, ec)?;
    base.done.set(true);
    base.result.set(value, ec);
    *base.error.borrow_mut() = None;
    let parents = with_idb_state(ec, |state, ec| {
        Ok(event_parents_for_request(&state, &base, ec))
    })?;
    let outcome = dispatch_event_at_target_with_parents(
        ec,
        &base.event_target,
        &parents,
        "success",
        false,
        false,
        None,
    )?;
    if let Some(transaction) = transaction {
        with_idb_state(ec, |state, _ec| {
            *state.pending_handler_completion.borrow_mut() =
                Some(HandlerCompletion::RequestSuccess {
                    transaction: transaction.id,
                    threw: outcome.threw,
                });
            Ok(())
        })?;
    }
    Ok(())
}

fn request_result_to_js(
    request: u64,
    result: IdbRequestResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match result {
        IdbRequestResult::Undefined => Ok(ec.value_undefined()),
        IdbRequestResult::Value(record) => match record {
            Some(record) => serialized_record_to_js_value(&record, ec),
            None => Ok(ec.value_undefined()),
        },
        IdbRequestResult::Key(key) => match key {
            Some(key) => convert_key_to_value(&key, ec),
            None => Ok(ec.value_undefined()),
        },
        IdbRequestResult::KeyList(keys) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(keys.len() as f64);
            ec.set(array.clone(), length_key, length_value, true)?;
            for (index, key) in keys.iter().enumerate() {
                let value = convert_key_to_value(key, ec)?;
                let property_key = ec.property_key_from_index(index as u32);
                ec.set(array.clone(), property_key, value, true)?;
            }
            Ok(Types::value_from_object(array))
        }
        IdbRequestResult::ValueList(values) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(values.len() as f64);
            ec.set(array.clone(), length_key, length_value, true)?;
            for (index, item) in values.iter().enumerate() {
                let value = match &item.value {
                    Some(record) => serialized_record_to_js_value(record, ec)?,
                    None => ec.value_undefined(),
                };
                let property_key = ec.property_key_from_index(index as u32);
                ec.set(array.clone(), property_key, value, true)?;
            }
            Ok(Types::value_from_object(array))
        }
        IdbRequestResult::Count(count) => Ok(ec.value_from_number(count as f64)),
        IdbRequestResult::Cursor(data) => {
            let (base, transaction_id, source) = with_idb_state(ec, |state, ec| {
                let base = find_request_base(&state, request, ec)
                    .ok_or_else(|| ec.new_type_error("missing cursor request"))?;
                let source = base.source.borrow().clone();
                let transaction_id = base.transaction.get();
                Ok((base, transaction_id, source))
            })?;
            let Some(data) = data else {
                return Ok(ec.value_null());
            };
            let source_idb = source.to_idb_source().unwrap_or(IdbSource::ObjectStore {
                store: IdbName::from_rust_str(""),
            });
            let key = Some(data.key.clone());
            let primary_key = Some(data.primary_key.clone());
            let value = match &data.value {
                Some(record) => serialized_record_to_js_value(record, ec)?,
                None => ec.value_undefined(),
            };
            let has_value = data.value.is_some();
            let cursor = IdbCursor::new(
                request,
                transaction_id,
                source_idb,
                data.direction,
                key,
                primary_key,
                value.clone(),
                ec,
            );
            if has_value {
                let with_value = IdbCursorWithValue {
                    cursor: cursor.clone(),
                };
                let object =
                    create_interface_instance::<Types, IdbCursorWithValue>(with_value.clone(), ec)?;
                with_idb_state(ec, |state, ec| {
                    state
                        .cursors_with_value
                        .borrow_mut(ec)
                        .push((with_value, object.clone()));
                    Ok(())
                })?;
                let _ = base;
                Ok(Types::value_from_object(object))
            } else {
                let object = create_interface_instance::<Types, IdbCursor>(cursor.clone(), ec)?;
                with_idb_state(ec, |state, ec| {
                    state.cursors.borrow_mut(ec).push((cursor, object.clone()));
                    Ok(())
                })?;
                Ok(Types::value_from_object(object))
            }
        }
    }
}

fn finish_request_success_handler(
    transaction: &IdbTransaction,
    threw: bool,
    log_automatic_commit: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if transaction.state.get() == TransactionState::Active {
        transaction.state.set(TransactionState::Inactive);
        if threw {
            let info = realm_idb_info(ec)?;
            abort_transaction_from_event_loop(transaction, &info.reply, ec)?;
            return Ok(());
        }
        if transaction.request_list.borrow().is_empty() {
            let info = realm_idb_info(ec)?;
            if log_automatic_commit {
                log_trace(
                    ec,
                    "AutomaticallyCommitATransaction",
                    vec![transaction.id.to_string()],
                );
            }
            transaction.state.set(TransactionState::Committing);
            send_indexeddb_request(
                ec,
                NetworkIndexedDbRequest::CommitTransaction {
                    reply: info.reply,
                    transaction: transaction.id,
                },
            )?;
        }
    }
    Ok(())
}

/// Run the post-event steps of an Indexed Database event after the task's
/// microtask checkpoint has completed.
pub(crate) fn finish_indexed_db_event_handler(ec: &mut dyn ExecutionContext<Types>) {
    let completion = match with_idb_state(ec, |state, _ec| {
        let completion = state.pending_handler_completion.borrow_mut().take();
        Ok(completion)
    }) {
        Ok(completion) => completion,
        Err(_) => return,
    };
    let Some(completion) = completion else {
        return;
    };
    log_trace(ec, "ReturnFromHandler", vec!["e1".to_owned()]);
    let result = match completion {
        HandlerCompletion::RequestSuccess { transaction, threw } => {
            with_idb_state(ec, |state, ec| {
                let Some(transaction) = find_transaction(&state, transaction, ec) else {
                    return Ok(());
                };
                finish_request_success_handler(&transaction, threw, false, ec)
            })
        }
        HandlerCompletion::RequestError {
            transaction,
            error,
            canceled,
            threw,
        } => with_idb_state(ec, |state, ec| {
            let Some(transaction) = find_transaction(&state, transaction, ec) else {
                return Ok(());
            };
            if transaction.state.get() == TransactionState::Active {
                transaction.state.set(TransactionState::Inactive);
                if threw || !canceled {
                    let info = realm_idb_info(ec)?;
                    *transaction.error.borrow_mut() = Some(error);
                    abort_transaction_from_event_loop(&transaction, &info.reply, ec)?;
                } else if transaction.request_list.borrow().is_empty() {
                    let info = realm_idb_info(ec)?;
                    transaction.state.set(TransactionState::Committing);
                    send_indexeddb_request(
                        ec,
                        NetworkIndexedDbRequest::CommitTransaction {
                            reply: info.reply,
                            transaction: transaction.id,
                        },
                    )?;
                }
            }
            Ok(())
        }),
        HandlerCompletion::UpgradeNeeded { transaction, threw } => {
            with_idb_state(ec, |state, ec| {
                let Some(transaction) = find_transaction(&state, transaction, ec) else {
                    return Ok(());
                };
                finish_request_success_handler(&transaction, threw, true, ec)
            })
        }
        HandlerCompletion::VersionChange {
            open_request,
            connection,
        } => (|| {
            let info = realm_idb_info(ec)?;
            send_indexeddb_request(
                ec,
                NetworkIndexedDbRequest::VersionChangeDispatched {
                    reply: info.reply,
                    open_request,
                    connection,
                },
            )
        })(),
        HandlerCompletion::Other => Ok(()),
    };
    if let Err(error) = result {
        ec.report_exception(error);
    }
}

fn handle_request_error(
    request: u64,
    error: IdbError,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let (base, transaction_id) = with_idb_state(ec, |state, ec| {
        let base = find_request_base(&state, request, ec)
            .ok_or_else(|| ec.new_type_error("missing request"))?;
        let transaction_id = base.transaction.get();
        Ok((base, transaction_id))
    })?;
    let transaction = if transaction_id == 0 {
        None
    } else {
        with_idb_state(ec, |state, ec| {
            Ok(find_transaction(&state, transaction_id, ec))
        })?
    };
    if let Some(transaction) = transaction.as_ref() {
        if transaction.state.get() == TransactionState::Finished {
            return Ok(());
        }
        transaction
            .request_list
            .borrow_mut()
            .retain(|id| *id != request);
        if transaction.state.get() == TransactionState::Inactive {
            transaction.state.set(TransactionState::Active);
        }
    }
    base.done.set(true);
    let undefined = ec.value_undefined();
    base.result.set(undefined, ec);
    *base.error.borrow_mut() = Some(error.clone());
    let parents = with_idb_state(ec, |state, ec| {
        Ok(event_parents_for_request(&state, &base, ec))
    })?;
    let outcome = dispatch_event_at_target_with_parents(
        ec,
        &base.event_target,
        &parents,
        "error",
        true,
        true,
        None,
    )?;
    if let Some(transaction) = transaction {
        with_idb_state(ec, |state, _ec| {
            *state.pending_handler_completion.borrow_mut() =
                Some(HandlerCompletion::RequestError {
                    transaction: transaction.id,
                    error,
                    canceled: outcome.canceled,
                    threw: outcome.threw,
                });
            Ok(())
        })?;
    }
    Ok(())
}

fn handle_abort_request(
    request: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let base = with_idb_state(ec, |state, ec| {
        find_request_base(&state, request, ec).ok_or_else(|| ec.new_type_error("missing request"))
    })?;
    base.done.set(true);
    let undefined = ec.value_undefined();
    base.result.set(undefined, ec);
    *base.error.borrow_mut() = Some(IdbError::new("AbortError", "the transaction was aborted"));
    let parents = with_idb_state(ec, |state, ec| {
        Ok(event_parents_for_request(&state, &base, ec))
    })?;
    dispatch_event_at_target_with_parents(
        ec,
        &base.event_target,
        &parents,
        "error",
        true,
        true,
        None,
    )?;
    Ok(())
}

fn handle_transaction_aborted(
    transaction_id: u64,
    description: Option<ipc_messages::indexeddb::IdbDatabaseDescription>,
    error: Option<IdbError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let transaction = with_idb_state(ec, |state, ec| {
        find_transaction(&state, transaction_id, ec)
            .ok_or_else(|| ec.new_type_error("missing transaction"))
    });
    let transaction = match transaction {
        Ok(transaction) => transaction,
        Err(_) => return Ok(()),
    };
    if let Some(description) = description {
        with_idb_state(ec, |state, ec| {
            if let Some(database) = find_database(&state, transaction.connection, ec) {
                database.description.borrow_mut().clone_from(&description);
                database.upgrade_transaction.set(None);
            }
            Ok(())
        })?;
    }
    transaction.state.set(TransactionState::Finished);
    match error {
        Some(error) => {
            *transaction.error.borrow_mut() = Some(error);
        }
        None => set_transaction_error(
            &transaction,
            IdbError::new("AbortError", "the transaction was aborted"),
        ),
    }
    let pending: Vec<u64> = transaction.request_list.borrow().clone();
    transaction.request_list.borrow_mut().clear();
    for request in pending {
        let base = with_idb_state(ec, |state, ec| Ok(find_request_base(&state, request, ec)))?;
        if let Some(base) = base {
            if base.done.get() {
                continue;
            }
            base.done.set(true);
            let undefined = ec.value_undefined();
            base.result.set(undefined, ec);
            *base.error.borrow_mut() =
                Some(IdbError::new("AbortError", "the transaction was aborted"));
            let parents = with_idb_state(ec, |state, ec| {
                Ok(event_parents_for_request(&state, &base, ec))
            })?;
            dispatch_event_at_target_with_parents(
                ec,
                &base.event_target,
                &parents,
                "error",
                true,
                true,
                None,
            )?;
        }
    }
    let parents = with_idb_state(ec, |state, ec| {
        Ok(event_parents_for_transaction(&state, &transaction, ec))
    })?;
    dispatch_event_at_target_with_parents(
        ec,
        &transaction.event_target,
        &parents,
        "abort",
        true,
        false,
        None,
    )?;
    Ok(())
}

fn handle_transaction_complete(
    transaction_id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let transaction = with_idb_state(ec, |state, ec| {
        find_transaction(&state, transaction_id, ec)
            .ok_or_else(|| ec.new_type_error("missing transaction"))
    });
    let transaction = match transaction {
        Ok(transaction) => transaction,
        Err(_) => return Ok(()),
    };
    transaction.state.set(TransactionState::Finished);
    transaction.request_list.borrow_mut().clear();
    if transaction.mode == IdbTransactionMode::Versionchange {
        with_idb_state(ec, |state, ec| {
            if let Some(database) = find_database(&state, transaction.connection, ec) {
                database.upgrade_transaction.set(None);
            }
            Ok(())
        })?;
    }
    // Clear the transaction associated with an upgrade open request.
    with_idb_state(ec, |state, ec| {
        let open_requests = state.open_requests.get(ec);
        for request in open_requests {
            if request.base.transaction.get() == transaction_id {
                request.base.transaction.set(0);
            }
        }
        Ok(())
    })?;
    let parents = with_idb_state(ec, |state, ec| {
        Ok(event_parents_for_transaction(&state, &transaction, ec))
    })?;
    dispatch_event_at_target_with_parents(
        ec,
        &transaction.event_target,
        &parents,
        "complete",
        false,
        false,
        None,
    )?;
    mark_pending_handler_other(ec);
    Ok(())
}

fn handle_close_event(
    connection: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let database = with_idb_state(ec, |state, ec| Ok(find_database(&state, connection, ec)))?;
    if let Some(database) = database {
        dispatch_event_at_target(ec, &database.event_target, "close", false, false, None)?;
    }
    Ok(())
}

fn handle_settle_databases(
    promise: u64,
    result: Result<Vec<(IdbName, u64)>, IdbError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let resolvers = with_idb_state(ec, |state, ec| {
        let mut promises = state.promises.get(ec);
        if let Some(position) = promises.iter().position(|entry| entry.id == promise) {
            let entry = promises.remove(position);
            state
                .promises
                .borrow_mut(ec)
                .retain(|entry| entry.id != promise);
            Ok(Some(entry.resolvers))
        } else {
            Ok(None)
        }
    })?;
    let Some(resolvers) = resolvers else {
        return Ok(());
    };
    match result {
        Ok(databases) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(databases.len() as f64);
            ec.set(array.clone(), length_key, length_value, true)?;
            for (index, (name, version)) in databases.iter().enumerate() {
                let info = ec.create_plain_object(None);
                let name_key = ec.property_key_from_str("name");
                let name_value = ec.value_from_string(ec.js_string_from_utf16(&name.0));
                ec.set(info.clone(), name_key, name_value, true)?;
                let version_key = ec.property_key_from_str("version");
                let version_value = ec.value_from_number(*version as f64);
                ec.set(info.clone(), version_key, version_value, true)?;
                let key = ec.property_key_from_index(index as u32);
                ec.set(array.clone(), key, Types::value_from_object(info), true)?;
            }
            resolvers.resolve(Types::value_from_object(array), ec)?;
        }
        Err(error) => {
            let value = dom_error_value(&error, ec);
            resolvers.reject(value, ec)?;
        }
    }
    Ok(())
}

/// The `indexedDB` attribute value of a global scope.
pub(crate) fn indexed_db_value(ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        if let Some(factory) = state.factory.get(ec) {
            return Ok(Types::value_from_object(factory));
        }
        let factory = IdbFactory {};
        let object = create_interface_instance::<Types, IdbFactory>(factory, ec)?;
        state.factory.set(Some(object.clone()), ec);
        Ok(Types::value_from_object(object))
    })
}

pub(crate) fn request_base_from_object(
    object: &JsObject,
    ec: &dyn ExecutionContext<Types>,
) -> Option<IdbRequestBase> {
    ec.with_object_any(object).and_then(|data| {
        data.downcast_ref::<IdbRequest>()
            .map(|request| request.base.clone())
            .or_else(|| {
                data.downcast_ref::<IdbOpenDBRequest>()
                    .map(|request| request.base.clone())
            })
    })
}

pub(crate) fn source_object_for_request(
    base: &IdbRequestBase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction_id = base.transaction.get();
    if transaction_id == 0 {
        return Ok(ec.value_null());
    }
    let source = base.source.borrow().clone();
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, transaction_id, ec);
        let Some(transaction) = transaction else {
            return Ok(ec.value_null());
        };
        match source {
            RequestSource::None => Ok(ec.value_null()),
            RequestSource::ObjectStore(name) => {
                let (_, object) =
                    find_or_create_object_store_object(&state, &transaction, &name, ec)?;
                Ok(Types::value_from_object(object))
            }
            RequestSource::Index(store, index_name) => {
                let (store_object, _) =
                    find_or_create_object_store_object(&state, &transaction, &store, ec)?;
                let database = find_database(&state, transaction.connection, ec);
                let schema = database.and_then(|database| {
                    database
                        .description
                        .borrow()
                        .stores
                        .iter()
                        .find(|candidate| candidate.name == store)
                        .and_then(|candidate| {
                            candidate
                                .indexes
                                .iter()
                                .find(|index| index.name == index_name)
                                .cloned()
                        })
                });
                let Some(schema) = schema else {
                    return Ok(ec.value_null());
                };
                let index = IdbIndex {
                    transaction: transaction_id,
                    store: store_object.name.clone(),
                    name: schema.name,
                    key_path: schema.key_path,
                    unique: schema.unique,
                    multi_entry: schema.multi_entry,
                    key_path_cache: js_engine::gc::gc_cell_new(None, ec),
                };
                let (_, object) = find_or_create_index_object(&state, &index, ec)?;
                Ok(Types::value_from_object(object))
            }
        }
    })
}

pub(crate) fn transaction_db_object(
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let database = find_database(&state, transaction.connection, ec);
        match database.and_then(|database| database.event_target.reflector) {
            Some(object) => Ok(Types::value_from_object(object)),
            None => Ok(ec.value_null()),
        }
    })
}

pub(crate) fn transaction_object_store_names(
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    create_dom_string_list(&transaction.scope.borrow(), ec)
}

pub(crate) fn database_object_store_names(
    database: &IdbDatabase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let names: Vec<IdbName> = database
        .description
        .borrow()
        .stores
        .iter()
        .map(|store| store.name.clone())
        .collect();
    create_dom_string_list(&names, ec)
}

pub(crate) fn object_store_index_names(
    store: &IdbObjectStore,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, store.transaction, ec);
        let Some(transaction) = transaction else {
            return create_dom_string_list(&[], ec);
        };
        let database = find_database(&state, transaction.connection, ec);
        let names: Vec<IdbName> = database
            .and_then(|database| {
                database
                    .description
                    .borrow()
                    .stores
                    .iter()
                    .find(|candidate| candidate.name == store.name)
                    .map(|candidate| {
                        candidate
                            .indexes
                            .iter()
                            .map(|index| index.name.clone())
                            .collect()
                    })
            })
            .unwrap_or_default();
        create_dom_string_list(&names, ec)
    })
}

pub(crate) fn object_store_transaction_object(
    store: &IdbObjectStore,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, store.transaction, ec);
        match transaction.and_then(|transaction| transaction.event_target.reflector) {
            Some(object) => Ok(Types::value_from_object(object)),
            None => Ok(ec.value_null()),
        }
    })
}

pub(crate) fn cursor_request_object(
    request: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let base = find_request_base(&state, request, ec);
        match base.and_then(|base| base.event_target.reflector) {
            Some(object) => Ok(Types::value_from_object(object)),
            None => Ok(ec.value_null()),
        }
    })
}

pub(crate) fn cursor_source_object(
    cursor: &IdbCursor,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, cursor.transaction, ec);
        let Some(transaction) = transaction else {
            return Ok(ec.value_null());
        };
        match &cursor.source {
            IdbSource::ObjectStore { store } => {
                let (_, object) =
                    find_or_create_object_store_object(&state, &transaction, store, ec)?;
                Ok(Types::value_from_object(object))
            }
            IdbSource::Index { store, index } => {
                let (store_object, _) =
                    find_or_create_object_store_object(&state, &transaction, store, ec)?;
                let database = find_database(&state, transaction.connection, ec);
                let schema = database.and_then(|database| {
                    database
                        .description
                        .borrow()
                        .stores
                        .iter()
                        .find(|candidate| candidate.name == *store)
                        .and_then(|candidate| {
                            candidate
                                .indexes
                                .iter()
                                .find(|candidate_index| candidate_index.name == *index)
                                .cloned()
                        })
                });
                let Some(schema) = schema else {
                    return Ok(ec.value_null());
                };
                let index_object = IdbIndex {
                    transaction: cursor.transaction,
                    store: store_object.name.clone(),
                    name: schema.name,
                    key_path: schema.key_path,
                    unique: schema.unique,
                    multi_entry: schema.multi_entry,
                    key_path_cache: js_engine::gc::gc_cell_new(None, ec),
                };
                let (_, object) = find_or_create_index_object(&state, &index_object, ec)?;
                Ok(Types::value_from_object(object))
            }
        }
    })
}

pub(crate) fn object_store_key_path_value(
    store: &IdbObjectStore,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    if let Some(cached) = store.key_path_cache.get(ec) {
        return Ok(cached);
    }
    let value = key_path_to_js_value(&store.key_path, ec)?;
    store.key_path_cache.set(Some(value.clone()), ec);
    Ok(value)
}

pub(crate) fn index_key_path_value(
    index: &IdbIndex,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    if let Some(cached) = index.key_path_cache.get(ec) {
        return Ok(cached);
    }
    let value = key_path_to_js_value(&index.key_path, ec)?;
    index.key_path_cache.set(Some(value.clone()), ec);
    Ok(value)
}

pub(crate) fn key_range_includes(
    range: &IdbKeyRange,
    key_value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<bool, Types> {
    let key = convert_value_to_key(key_value, ec)?;
    let above_lower = match &range.range.lower {
        None => true,
        Some(lower) => {
            let ordering = compare_keys_content(&key, lower);
            if range.range.lower_open {
                ordering == std::cmp::Ordering::Greater
            } else {
                ordering != std::cmp::Ordering::Less
            }
        }
    };
    let below_upper = match &range.range.upper {
        None => true,
        Some(upper) => {
            let ordering = compare_keys_content(&key, upper);
            if range.range.upper_open {
                ordering == std::cmp::Ordering::Less
            } else {
                ordering != std::cmp::Ordering::Greater
            }
        }
    };
    Ok(above_lower && below_upper)
}

pub(crate) fn key_range_lower_value(
    range: &IdbKeyRange,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match &range.range.lower {
        Some(key) => convert_key_to_value(key, ec),
        None => Ok(ec.value_undefined()),
    }
}

pub(crate) fn key_range_upper_value(
    range: &IdbKeyRange,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match &range.range.upper {
        Some(key) => convert_key_to_value(key, ec),
        None => Ok(ec.value_undefined()),
    }
}

pub(crate) fn dictionary_get(
    dict: &DictionaryAccess<Types>,
    key: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<JsValue>, Types> {
    dict.get_member(key, ec)
}

pub(crate) fn convert_dictionary(
    value: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<DictionaryAccess<Types>, Types> {
    match value {
        Some(value) => convert_js_to_dictionary(value, ec),
        None => Ok(DictionaryAccess::Empty),
    }
}

pub(crate) fn transaction_object_by_id(
    id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let Some(transaction) = find_transaction(&state, id, ec) else {
            return Ok(ec.value_null());
        };
        match transaction.event_target.reflector {
            Some(object) => Ok(Types::value_from_object(object)),
            None => Ok(ec.value_null()),
        }
    })
}

pub(crate) fn index_object_store_object(
    index: &IdbIndex,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let Some(transaction) = find_transaction(&state, index.transaction, ec) else {
            return Ok(ec.value_null());
        };
        let (_, object) =
            find_or_create_object_store_object(&state, &transaction, &index.store, ec)?;
        Ok(Types::value_from_object(object))
    })
}

pub(crate) fn object_store_index(
    store: &IdbObjectStore,
    index_name: IdbName,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_idb_state(ec, |state, ec| {
        let transaction = find_transaction(&state, store.transaction, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing transaction", ec)
        })?;
        if object_store_deleted(&state, store, &transaction, ec) {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the object store has been deleted",
                ec,
            ));
        }
        if transaction.state.get() == TransactionState::Finished {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the transaction is finished",
                ec,
            ));
        }
        let database = find_database(&state, transaction.connection, ec).ok_or_else(|| {
            dom_exception_named_value("InvalidStateError", "missing database", ec)
        })?;
        let schema = database
            .description
            .borrow()
            .stores
            .iter()
            .find(|candidate| candidate.name == store.name)
            .and_then(|candidate| {
                candidate
                    .indexes
                    .iter()
                    .find(|index| index.name == index_name)
                    .cloned()
            });
        let Some(schema) = schema else {
            return Err(dom_exception_named_value(
                "NotFoundError",
                "the index was not found",
                ec,
            ));
        };
        let index = IdbIndex {
            transaction: store.transaction,
            store: store.name.clone(),
            name: schema.name,
            key_path: schema.key_path,
            unique: schema.unique,
            multi_entry: schema.multi_entry,
            key_path_cache: js_engine::gc::gc_cell_new(None, ec),
        };
        let (_, object) = find_or_create_index_object(&state, &index, ec)?;
        Ok(Types::value_from_object(object))
    })
}

pub(crate) fn index_open_cursor_with_direction(
    index: &IdbIndex,
    query: Option<&JsValue>,
    direction: Option<&str>,
    key_only: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let range = match query {
        Some(value) => key_range_from_js_value(value, ec)?,
        None => None,
    };
    let direction = match direction {
        Some(value) => ipc_messages::indexeddb::IdbCursorDirection::parse(value)
            .ok_or_else(|| ec.new_type_error("the cursor direction is not valid"))?,
        None => ipc_messages::indexeddb::IdbCursorDirection::Next,
    };
    let info = realm_idb_info(ec)?;
    let source = IdbSource::Index {
        store: index.store.clone(),
        index: index.name.clone(),
    };
    with_idb_state(ec, |state, ec| {
        let transaction = validate_index_access(&state, index, ec)?;
        let request_id = alloc_request_id(&state);
        let source_descriptor = RequestSource::Index(index.store.clone(), index.name.clone());
        let object = create_request_object(
            &state,
            request_id,
            index.transaction,
            source_descriptor,
            false,
            None,
            ec,
        )?;
        transaction.request_list.borrow_mut().push(request_id);
        send_indexeddb_request(
            ec,
            NetworkIndexedDbRequest::ExecuteRequest {
                reply: info.reply,
                request: request_id,
                transaction: index.transaction,
                source,
                operation: IdbOperation::OpenCursor {
                    source: IdbSource::Index {
                        store: index.store.clone(),
                        index: index.name.clone(),
                    },
                    range,
                    direction,
                    key_only,
                },
            },
        )?;
        Ok(Types::value_from_object(object))
    })
}
