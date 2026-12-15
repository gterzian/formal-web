//! JS bindings glue for the Indexed Database API.
//!
//! <https://w3c.github.io/IndexedDB/>

use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::indexeddb::{
    IdbCursor, IdbCursorWithValue, IdbDatabase, IdbFactory, IdbIndex, IdbKeyRange, IdbObjectStore,
    IdbOpenDBRequest, IdbRequest, IdbRequestBase, IdbTransaction, IdbVersionChangeEvent,
    IndexQueryKind, convert_dictionary, cursor_request_object, cursor_source_object,
    database_object_store_names, dictionary_get, idb_cursor_advance, idb_cursor_continue,
    idb_cursor_delete, idb_cursor_update, idb_database_close, idb_database_create_object_store,
    idb_database_delete_object_store, idb_database_transaction, idb_factory_cmp,
    idb_factory_databases, idb_factory_delete_database, idb_factory_open, idb_index_query,
    idb_key_range_bounds, idb_key_range_only, idb_object_store_clear, idb_object_store_count,
    idb_object_store_create_index, idb_object_store_delete, idb_object_store_delete_index,
    idb_object_store_get, idb_object_store_get_all, idb_object_store_get_key,
    idb_object_store_open_cursor, idb_object_store_store_value, idb_transaction_abort,
    idb_transaction_commit, idb_transaction_object_store, index_key_path_value, indexed_db_value,
    key_range_includes, key_range_lower_value, key_range_upper_value, object_store_index_names,
    object_store_key_path_value, object_store_transaction_object, request_base_from_object,
    source_object_for_request, transaction_db_object, transaction_object_store_names,
};
use crate::js::Types;
use crate::js::bindings::html::global_event_handlers::{get_event_handler, set_event_handler};
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface};
use crate::webidl::dom_exception::dom_exception_named_value;
use crate::webidl::enforce_range_unsigned_long;
use crate::webidl::enforce_range_unsigned_long_long;

type JsValue = <Types as JsTypes>::JsValue;

fn downcast_from<T: Clone + 'static>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    message: &str,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not an object"))?;
    ec.with_object_any(&object)
        .and_then(|data| data.downcast_ref::<T>().cloned())
        .ok_or_else(|| ec.new_type_error(message))
}

fn js_value_to_idb_name(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<ipc_messages::indexeddb::IdbName, Types> {
    let string = ec.to_js_string(value)?;
    Ok(ipc_messages::indexeddb::IdbName(
        ec.js_string_to_utf16(&string),
    ))
}

fn parse_string_or_sequence(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<ipc_messages::indexeddb::IdbName>, Types> {
    let mut values = Vec::new();
    if Types::value_as_string(value).is_some() {
        values.push(js_value_to_idb_name(value.clone(), ec)?);
        return Ok(values);
    }
    let Some(object) = Types::value_as_object(value) else {
        return Err(ec.new_type_error("expected a string or a sequence of strings"));
    };
    if !ec.is_array(value)? {
        return Err(ec.new_type_error("expected a string or a sequence of strings"));
    }
    let length_value = EcmascriptHost::get(ec, &object, "length")?;
    let length = Types::value_as_number(&length_value).unwrap_or(0.0) as u32;
    for index in 0..length {
        let key = ec.property_key_from_index(index);
        let item = ExecutionContext::get(ec, object.clone(), key)?;
        values.push(js_value_to_idb_name(item, ec)?);
    }
    Ok(values)
}

fn request_base(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbRequestBase, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not an object"))?;
    request_base_from_object(&object, ec)
        .ok_or_else(|| ec.new_type_error("receiver is not an IDBRequest"))
}

fn with_request_base<R>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&IdbRequestBase, &mut dyn ExecutionContext<Types>) -> Completion<R, Types>,
) -> Completion<R, Types> {
    let base = request_base(this, ec)?;
    f(&base, ec)
}

fn get_boolean_member(
    dict: &crate::webidl::dictionary::DictionaryAccess<Types>,
    name: &str,
    default: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<bool, Types> {
    Ok(match dictionary_get(dict, name, ec)? {
        Some(value) => ec.to_boolean(&value),
        None => default,
    })
}

fn get_optional_string(
    dict: &crate::webidl::dictionary::DictionaryAccess<Types>,
    name: &str,
    default: Option<&str>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<String>, Types> {
    Ok(match dictionary_get(dict, name, ec)? {
        Some(value) => Some(ec.to_rust_string(value)?),
        None => default.map(ToOwned::to_owned),
    })
}

fn optional_enforce_range_unsigned_long(
    value: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<u32>, Types> {
    match value {
        Some(value) if !Types::value_is_undefined(value) => {
            Ok(Some(enforce_range_unsigned_long(value, ec)?))
        }
        _ => Ok(None),
    }
}

macro_rules! define_handler_attrs {
    ($def:ident, $(($attr:ident, $event:ident)),+ $(,)?) => {
        $(
            {
                fn get(
                    this: &JsValue,
                    _args: &[JsValue],
                    ec: &mut dyn ExecutionContext<Types>,
                ) -> Completion<JsValue, Types> {
                    get_event_handler(this, ec, stringify!($event))
                }
                fn set(
                    this: &JsValue,
                    args: &[JsValue],
                    ec: &mut dyn ExecutionContext<Types>,
                ) -> Completion<JsValue, Types> {
                    set_event_handler(this, args, ec, stringify!($event))
                }
                $def.add_attribute(AttributeDef {
                    id: stringify!($attr),
                    getter: get,
                    setter: Some(set),
                    static_: false,
                    unforgeable: false,
                    promise_type: false,
                    legacy_lenient_this: false,
                    replaceable: false,
                    put_forwards: None,
                    legacy_lenient_setter: false,
                    exposed: None,
                });
            }
        )+
    };
}

macro_rules! attribute {
    ($def:ident, $id:literal, $getter:ident) => {
        $def.add_attribute(AttributeDef {
            id: $id,
            getter: $getter,
            setter: None,
            static_: false,
            unforgeable: false,
            promise_type: false,
            legacy_lenient_this: false,
            replaceable: false,
            put_forwards: None,
            legacy_lenient_setter: false,
            exposed: None,
        });
    };
}

macro_rules! operation {
    ($def:ident, $id:literal, $length:expr, $method:ident) => {
        $def.add_operation(OperationDef {
            id: $id,
            length: $length,
            method: $method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    };
    ($def:ident, $id:literal, $length:expr, $method:ident, promise) => {
        $def.add_operation(OperationDef {
            id: $id,
            length: $length,
            method: $method,
            static_: false,
            unforgeable: false,
            promise_type: true,
            exposed: None,
        });
    };
    ($def:ident, $id:literal, $length:expr, $method:ident, static) => {
        $def.add_operation(OperationDef {
            id: $id,
            length: $length,
            method: $method,
            static_: true,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    };
}

pub(crate) fn define_indexed_db_attribute(def: &mut InterfaceDefinition<Types>) {
    def.add_attribute(AttributeDef {
        id: "indexedDB",
        getter: get_indexed_db,
        setter: None,
        static_: false,
        unforgeable: false,
        promise_type: false,
        legacy_lenient_this: false,
        replaceable: false,
        put_forwards: None,
        legacy_lenient_setter: false,
        exposed: None,
    });
}

fn get_indexed_db(
    _this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    indexed_db_value(ec)
}

impl WebIdlInterface<Types> for IdbFactory {
    const NAME: &'static str = "IDBFactory";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        operation!(def, "open", 1, open);
        operation!(def, "deleteDatabase", 1, delete_database);
        operation!(def, "cmp", 2, cmp);
        operation!(def, "databases", 0, databases, promise);
    }
}

fn open(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(
        args.first().cloned().unwrap_or_else(|| undefined.clone()),
        ec,
    )?;
    let version = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => {
            Some(enforce_range_unsigned_long_long(value, ec)?)
        }
        _ => None,
    };
    idb_factory_open(name, version, ec)
}

fn delete_database(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(args.first().cloned().unwrap_or(undefined), ec)?;
    idb_factory_delete_database(name, ec)
}

fn cmp(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    if args.len() < 2 {
        return Err(ec.new_type_error("IDBFactory.cmp requires two arguments"));
    }
    let result = idb_factory_cmp(&args[0], &args[1], ec)?;
    Ok(ec.value_from_number(f64::from(result)))
}

fn databases(
    _this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    idb_factory_databases(ec)
}

impl WebIdlInterface<Types> for IdbRequest {
    const NAME: &'static str = "IDBRequest";

    fn parent_name() -> Option<&'static str> {
        Some("EventTarget")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "result", get_result);
        attribute!(def, "error", get_error);
        attribute!(def, "source", get_source);
        attribute!(def, "transaction", get_transaction);
        attribute!(def, "readyState", get_ready_state);
        define_handler_attrs!(def, (onsuccess, success), (onerror, error));
    }
}

impl WebIdlInterface<Types> for IdbOpenDBRequest {
    const NAME: &'static str = "IDBOpenDBRequest";

    fn parent_name() -> Option<&'static str> {
        Some("IDBRequest")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        define_handler_attrs!(def, (onblocked, blocked), (onupgradeneeded, upgradeneeded));
    }
}

fn get_result(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_request_base(this, ec, |base, ec| {
        if !base.done.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the request has not finished",
                ec,
            ));
        }
        Ok(base.result.get(ec))
    })
}

fn get_error(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_request_base(this, ec, |base, ec| {
        if !base.done.get() {
            return Err(dom_exception_named_value(
                "InvalidStateError",
                "the request has not finished",
                ec,
            ));
        }
        match base.error.borrow().clone() {
            Some(error) => Ok(dom_exception_named_value(&error.name, &error.message, ec)),
            None => Ok(ec.value_null()),
        }
    })
}

fn get_source(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_request_base(this, ec, |base, ec| source_object_for_request(base, ec))
}

fn get_transaction(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_request_base(this, ec, |base, ec| {
        let transaction_id = base.transaction.get();
        if transaction_id == 0 {
            return Ok(ec.value_null());
        }
        crate::indexeddb::transaction_object_by_id(transaction_id, ec)
    })
}

fn get_ready_state(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_request_base(this, ec, |base, ec| {
        let state = if base.done.get() { "done" } else { "pending" };
        Ok(ec.value_from_string(ec.js_string_from_str(state)))
    })
}

impl WebIdlInterface<Types> for IdbVersionChangeEvent {
    const NAME: &'static str = "IDBVersionChangeEvent";

    fn parent_name() -> Option<&'static str> {
        Some("Event")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "oldVersion", get_old_version);
        attribute!(def, "newVersion", get_new_version);
    }
}

fn get_old_version(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let event = downcast_from::<IdbVersionChangeEvent>(
        this,
        ec,
        "receiver is not an IDBVersionChangeEvent",
    )?;
    Ok(ec.value_from_number(event.old_version as f64))
}

fn get_new_version(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let event = downcast_from::<IdbVersionChangeEvent>(
        this,
        ec,
        "receiver is not an IDBVersionChangeEvent",
    )?;
    Ok(match event.new_version {
        Some(version) => ec.value_from_number(version as f64),
        None => ec.value_null(),
    })
}

impl WebIdlInterface<Types> for IdbDatabase {
    const NAME: &'static str = "IDBDatabase";

    fn parent_name() -> Option<&'static str> {
        Some("EventTarget")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "name", get_database_name);
        attribute!(def, "version", get_database_version);
        attribute!(def, "objectStoreNames", get_database_object_store_names);
        operation!(def, "transaction", 1, database_transaction);
        operation!(def, "close", 0, database_close);
        operation!(def, "createObjectStore", 1, database_create_object_store);
        operation!(def, "deleteObjectStore", 1, database_delete_object_store);
        define_handler_attrs!(
            def,
            (onabort, abort),
            (onclose, close),
            (onerror, error),
            (onversionchange, versionchange)
        );
    }
}

fn get_database_name(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    Ok(ec.value_from_string(ec.js_string_from_utf16(&database.name.0)))
}

fn get_database_version(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    let version = database.description.borrow().version;
    Ok(ec.value_from_number(version as f64))
}

fn get_database_object_store_names(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    database_object_store_names(&database, ec)
}

fn database_transaction(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    let undefined = ec.value_undefined();
    let first = args.first().cloned().unwrap_or_else(|| undefined.clone());
    let scope_names = parse_string_or_sequence(&first, ec)?;
    let mode = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(ec.to_rust_string(value.clone())?),
        _ => None,
    };
    let dict = convert_dictionary(args.get(2), ec)?;
    let durability = get_optional_string(&dict, "durability", None, ec)?;
    idb_database_transaction(
        &database,
        scope_names,
        mode.as_deref().unwrap_or("readonly"),
        durability.as_deref(),
        ec,
    )
}

fn database_close(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    idb_database_close(&database, ec)?;
    Ok(ec.value_undefined())
}

fn database_create_object_store(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(
        args.first().cloned().unwrap_or_else(|| undefined.clone()),
        ec,
    )?;
    let dict = convert_dictionary(args.get(1), ec)?;
    let key_path = dictionary_get(&dict, "keyPath", ec)?;
    let auto_increment = get_boolean_member(&dict, "autoIncrement", false, ec)?;
    idb_database_create_object_store(&database, name, key_path.as_ref(), auto_increment, ec)
}

fn database_delete_object_store(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let database = downcast_from::<IdbDatabase>(this, ec, "receiver is not an IDBDatabase")?;
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(args.first().cloned().unwrap_or(undefined), ec)?;
    idb_database_delete_object_store(&database, name, ec)?;
    Ok(ec.value_undefined())
}

impl WebIdlInterface<Types> for IdbObjectStore {
    const NAME: &'static str = "IDBObjectStore";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "name", get_object_store_name);
        attribute!(def, "keyPath", get_object_store_key_path);
        attribute!(def, "indexNames", get_object_store_index_names);
        attribute!(def, "transaction", get_object_store_transaction);
        attribute!(def, "autoIncrement", get_object_store_auto_increment);
        operation!(def, "put", 1, object_store_put);
        operation!(def, "add", 1, object_store_add);
        operation!(def, "delete", 1, object_store_delete);
        operation!(def, "clear", 0, object_store_clear);
        operation!(def, "get", 1, object_store_get);
        operation!(def, "getKey", 1, object_store_get_key);
        operation!(def, "getAll", 1, object_store_get_all);
        operation!(def, "getAllKeys", 1, object_store_get_all_keys);
        operation!(def, "count", 1, object_store_count);
        operation!(def, "openCursor", 1, object_store_open_cursor);
        operation!(def, "openKeyCursor", 1, object_store_open_key_cursor);
        operation!(def, "deleteIndex", 1, object_store_delete_index);
        operation!(def, "createIndex", 2, object_store_create_index);
        operation!(def, "index", 1, object_store_index);
    }
}

fn get_object_store_name(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    Ok(ec.value_from_string(ec.js_string_from_utf16(&store.name.0)))
}

fn get_object_store_key_path(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    object_store_key_path_value(&store, ec)
}

fn get_object_store_index_names(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    object_store_index_names(&store, ec)
}

fn get_object_store_transaction(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    object_store_transaction_object(&store, ec)
}

fn get_object_store_auto_increment(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    Ok(ec.value_from_bool(store.auto_increment))
}

fn object_store_put(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let undefined = ec.value_undefined();
    let value = args.first().cloned().unwrap_or(undefined);
    idb_object_store_store_value(&store, &value, args.get(1), false, ec)
}

fn object_store_add(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let undefined = ec.value_undefined();
    let value = args.first().cloned().unwrap_or(undefined);
    idb_object_store_store_value(&store, &value, args.get(1), true, ec)
}

fn object_store_delete(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let Some(query) = args.first() else {
        return Err(ec.new_type_error("delete() requires a query argument"));
    };
    idb_object_store_delete(&store, query, ec)
}

fn object_store_clear(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    idb_object_store_clear(&store, ec)
}

fn object_store_get(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let Some(query) = args.first() else {
        return Err(ec.new_type_error("get() requires a query argument"));
    };
    idb_object_store_get(&store, query, ec)
}

fn object_store_get_key(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let Some(query) = args.first() else {
        return Err(ec.new_type_error("getKey() requires a query argument"));
    };
    idb_object_store_get_key(&store, query, ec)
}

fn object_store_get_all(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let count = optional_enforce_range_unsigned_long(args.get(1), ec)?.map(u64::from);
    idb_object_store_get_all(&store, args.first(), count, false, ec)
}

fn object_store_get_all_keys(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let count = optional_enforce_range_unsigned_long(args.get(1), ec)?.map(u64::from);
    idb_object_store_get_all(&store, args.first(), count, true, ec)
}

fn object_store_count(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    idb_object_store_count(&store, args.first(), ec)
}

fn object_store_open_cursor(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let direction = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(ec.to_rust_string(value.clone())?),
        _ => None,
    };
    idb_object_store_open_cursor(&store, args.first(), direction.as_deref(), false, ec)
}

fn object_store_open_key_cursor(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let direction = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(ec.to_rust_string(value.clone())?),
        _ => None,
    };
    idb_object_store_open_cursor(&store, args.first(), direction.as_deref(), true, ec)
}

fn object_store_create_index(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(
        args.first().cloned().unwrap_or_else(|| undefined.clone()),
        ec,
    )?;
    let key_path = args.get(1).cloned().unwrap_or(undefined);
    let dict = convert_dictionary(args.get(2), ec)?;
    let unique = get_boolean_member(&dict, "unique", false, ec)?;
    let multi_entry = get_boolean_member(&dict, "multiEntry", false, ec)?;
    idb_object_store_create_index(&store, name, &key_path, unique, multi_entry, ec)
}

fn object_store_delete_index(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(args.first().cloned().unwrap_or(undefined), ec)?;
    idb_object_store_delete_index(&store, name, ec)?;
    Ok(ec.value_undefined())
}

fn object_store_index(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let store = downcast_from::<IdbObjectStore>(this, ec, "receiver is not an IDBObjectStore")?;
    let undefined = ec.value_undefined();
    let name_idb = js_value_to_idb_name(args.first().cloned().unwrap_or(undefined), ec)?;
    crate::indexeddb::object_store_index(&store, name_idb, ec)
}

impl WebIdlInterface<Types> for IdbIndex {
    const NAME: &'static str = "IDBIndex";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "name", get_index_name);
        attribute!(def, "objectStore", get_index_object_store);
        attribute!(def, "keyPath", get_index_key_path);
        attribute!(def, "multiEntry", get_index_multi_entry);
        attribute!(def, "unique", get_index_unique);
        operation!(def, "get", 1, index_get);
        operation!(def, "getKey", 1, index_get_key);
        operation!(def, "getAll", 1, index_get_all);
        operation!(def, "getAllKeys", 1, index_get_all_keys);
        operation!(def, "count", 1, index_count);
        operation!(def, "openCursor", 1, index_open_cursor);
        operation!(def, "openKeyCursor", 1, index_open_key_cursor);
    }
}

fn get_index_name(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    Ok(ec.value_from_string(ec.js_string_from_utf16(&index.name.0)))
}

fn get_index_object_store(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    crate::indexeddb::index_object_store_object(&index, ec)
}

fn get_index_key_path(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    index_key_path_value(&index, ec)
}

fn get_index_multi_entry(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    Ok(ec.value_from_bool(index.multi_entry))
}

fn get_index_unique(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    Ok(ec.value_from_bool(index.unique))
}

fn index_get(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    let Some(query) = args.first() else {
        return Err(ec.new_type_error("get() requires a query argument"));
    };
    idb_index_query(&index, IndexQueryKind::Get, Some(query), None, ec)
}

fn index_get_key(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    let Some(query) = args.first() else {
        return Err(ec.new_type_error("getKey() requires a query argument"));
    };
    idb_index_query(&index, IndexQueryKind::GetKey, Some(query), None, ec)
}

fn index_get_all(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    let count = optional_enforce_range_unsigned_long(args.get(1), ec)?.map(u64::from);
    idb_index_query(&index, IndexQueryKind::GetAll, args.first(), count, ec)
}

fn index_get_all_keys(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    let count = optional_enforce_range_unsigned_long(args.get(1), ec)?.map(u64::from);
    idb_index_query(&index, IndexQueryKind::GetAllKeys, args.first(), count, ec)
}

fn index_count(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    idb_index_query(&index, IndexQueryKind::Count, args.first(), None, ec)
}

fn index_open_cursor(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    let direction = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(ec.to_rust_string(value.clone())?),
        _ => None,
    };
    crate::indexeddb::index_open_cursor_with_direction(
        &index,
        args.first(),
        direction.as_deref(),
        false,
        ec,
    )
}

fn index_open_key_cursor(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let index = downcast_from::<IdbIndex>(this, ec, "receiver is not an IDBIndex")?;
    let direction = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(ec.to_rust_string(value.clone())?),
        _ => None,
    };
    crate::indexeddb::index_open_cursor_with_direction(
        &index,
        args.first(),
        direction.as_deref(),
        true,
        ec,
    )
}

impl WebIdlInterface<Types> for IdbTransaction {
    const NAME: &'static str = "IDBTransaction";

    fn parent_name() -> Option<&'static str> {
        Some("EventTarget")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "objectStoreNames", get_transaction_object_store_names);
        attribute!(def, "mode", get_transaction_mode);
        attribute!(def, "durability", get_transaction_durability);
        attribute!(def, "db", get_transaction_db);
        attribute!(def, "error", get_transaction_error);
        operation!(def, "objectStore", 1, transaction_object_store);
        operation!(def, "abort", 0, transaction_abort);
        operation!(def, "commit", 0, transaction_commit);
        define_handler_attrs!(
            def,
            (onabort, abort),
            (oncomplete, complete),
            (onerror, error)
        );
    }
}

fn get_transaction_object_store_names(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    transaction_object_store_names(&transaction, ec)
}

fn get_transaction_mode(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    Ok(ec.value_from_string(ec.js_string_from_str(transaction.mode.as_str())))
}

fn get_transaction_durability(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    Ok(ec.value_from_string(ec.js_string_from_str(transaction.durability.as_str())))
}

fn get_transaction_db(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    transaction_db_object(&transaction, ec)
}

fn get_transaction_error(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    match transaction.error.borrow().clone() {
        Some(error) => Ok(dom_exception_named_value(&error.name, &error.message, ec)),
        None => Ok(ec.value_null()),
    }
}

fn transaction_object_store(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    let undefined = ec.value_undefined();
    let name = js_value_to_idb_name(args.first().cloned().unwrap_or(undefined), ec)?;
    idb_transaction_object_store(&transaction, name, ec)
}

fn transaction_abort(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    idb_transaction_abort(&transaction, ec)?;
    Ok(ec.value_undefined())
}

fn transaction_commit(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let transaction =
        downcast_from::<IdbTransaction>(this, ec, "receiver is not an IDBTransaction")?;
    idb_transaction_commit(&transaction, ec)?;
    Ok(ec.value_undefined())
}

impl WebIdlInterface<Types> for IdbCursor {
    const NAME: &'static str = "IDBCursor";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "source", get_cursor_source);
        attribute!(def, "direction", get_cursor_direction);
        attribute!(def, "key", get_cursor_key);
        attribute!(def, "primaryKey", get_cursor_primary_key);
        attribute!(def, "request", get_cursor_request);
        operation!(def, "advance", 1, cursor_advance);
        operation!(def, "continue", 0, cursor_continue);
        operation!(def, "continuePrimaryKey", 2, cursor_continue_primary_key);
        operation!(def, "update", 1, cursor_update);
        operation!(def, "delete", 0, cursor_delete);
    }
}

impl WebIdlInterface<Types> for IdbCursorWithValue {
    const NAME: &'static str = "IDBCursorWithValue";

    fn parent_name() -> Option<&'static str> {
        Some("IDBCursor")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "value", get_cursor_value);
    }
}

fn cursor_from_receiver(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbCursor, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not an object"))?;
    ec.with_object_any(&object)
        .and_then(|data| {
            data.downcast_ref::<IdbCursor>().cloned().or_else(|| {
                data.downcast_ref::<IdbCursorWithValue>()
                    .map(|cursor| cursor.cursor.clone())
            })
        })
        .ok_or_else(|| ec.new_type_error("receiver is not an IDBCursor"))
}

fn get_cursor_source(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    cursor_source_object(&cursor, ec)
}

fn get_cursor_direction(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    Ok(ec.value_from_string(ec.js_string_from_str(cursor.direction.as_str())))
}

fn get_cursor_key(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    if let Some(value) = cursor.key_value.get(ec) {
        return Ok(value);
    }
    let value = match cursor.key.borrow().clone() {
        Some(key) => crate::indexeddb::convert_key_to_value(&key, ec)?,
        None => ec.value_undefined(),
    };
    cursor.key_value.set(Some(value.clone()), ec);
    Ok(value)
}

fn get_cursor_primary_key(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    if let Some(value) = cursor.primary_key_value.get(ec) {
        return Ok(value);
    }
    let value = match cursor.primary_key.borrow().clone() {
        Some(key) => crate::indexeddb::convert_key_to_value(&key, ec)?,
        None => ec.value_undefined(),
    };
    cursor.primary_key_value.set(Some(value.clone()), ec);
    Ok(value)
}

fn get_cursor_request(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    cursor_request_object(cursor.request, ec)
}

fn get_cursor_value(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    Ok(cursor.value.get(ec))
}

fn cursor_advance(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    let undefined = ec.value_undefined();
    let count_value = args.first().cloned().unwrap_or(undefined);
    let count = u64::from(enforce_range_unsigned_long(&count_value, ec)?);
    idb_cursor_advance(&cursor, count, ec)?;
    Ok(ec.value_undefined())
}

fn cursor_continue(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    idb_cursor_continue(&cursor, args.first(), None, ec)?;
    Ok(ec.value_undefined())
}

fn cursor_continue_primary_key(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    let undefined = ec.value_undefined();
    let key = args.first().cloned().unwrap_or_else(|| undefined.clone());
    let primary = args.get(1).cloned().unwrap_or(undefined);
    idb_cursor_continue(&cursor, Some(&key), Some(&primary), ec)?;
    Ok(ec.value_undefined())
}

fn cursor_update(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    let undefined = ec.value_undefined();
    let value = args.first().cloned().unwrap_or(undefined);
    idb_cursor_update(&cursor, &value, ec)
}

fn cursor_delete(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let cursor = cursor_from_receiver(this, ec)?;
    idb_cursor_delete(&cursor, ec)
}

impl WebIdlInterface<Types> for IdbKeyRange {
    const NAME: &'static str = "IDBKeyRange";

    fn constructor_length() -> usize {
        2
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let undefined = ec.value_undefined();
        let lower = args.first().cloned().unwrap_or_else(|| undefined.clone());
        let upper = args.get(1).cloned().unwrap_or(undefined);
        let lower_open = args.get(2).is_some_and(|value| ec.to_boolean(value));
        let upper_open = args.get(3).is_some_and(|value| ec.to_boolean(value));
        idb_key_range_bounds(Some(&lower), Some(&upper), lower_open, upper_open, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute!(def, "lower", get_key_range_lower);
        attribute!(def, "upper", get_key_range_upper);
        attribute!(def, "lowerOpen", get_key_range_lower_open);
        attribute!(def, "upperOpen", get_key_range_upper_open);
        operation!(def, "only", 1, key_range_only, static);
        operation!(def, "lowerBound", 1, key_range_lower_bound, static);
        operation!(def, "upperBound", 1, key_range_upper_bound, static);
        operation!(def, "bound", 2, key_range_bound, static);
        operation!(def, "includes", 1, key_range_includes_method);
    }
}

fn get_key_range_lower(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let range = downcast_from::<IdbKeyRange>(this, ec, "receiver is not an IDBKeyRange")?;
    key_range_lower_value(&range, ec)
}

fn get_key_range_upper(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let range = downcast_from::<IdbKeyRange>(this, ec, "receiver is not an IDBKeyRange")?;
    key_range_upper_value(&range, ec)
}

fn get_key_range_lower_open(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let range = downcast_from::<IdbKeyRange>(this, ec, "receiver is not an IDBKeyRange")?;
    Ok(ec.value_from_bool(range.range.lower_open))
}

fn get_key_range_upper_open(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let range = downcast_from::<IdbKeyRange>(this, ec, "receiver is not an IDBKeyRange")?;
    Ok(ec.value_from_bool(range.range.upper_open))
}

fn key_range_only(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let value = args.first().cloned().unwrap_or(undefined);
    let range = idb_key_range_only(&value, ec)?;
    let object =
        crate::webidl::bindings::create_interface_instance::<Types, IdbKeyRange>(range, ec)?;
    Ok(Types::value_from_object(object))
}

fn key_range_lower_bound(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let lower = args.first().cloned().unwrap_or_else(|| undefined.clone());
    let open = args.get(1).is_some_and(|value| ec.to_boolean(value));
    let range = idb_key_range_bounds(Some(&lower), None, open, true, ec)?;
    let object =
        crate::webidl::bindings::create_interface_instance::<Types, IdbKeyRange>(range, ec)?;
    Ok(Types::value_from_object(object))
}

fn key_range_upper_bound(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let upper = args.first().cloned().unwrap_or_else(|| undefined.clone());
    let open = args.get(1).is_some_and(|value| ec.to_boolean(value));
    let range = idb_key_range_bounds(None, Some(&upper), true, open, ec)?;
    let object =
        crate::webidl::bindings::create_interface_instance::<Types, IdbKeyRange>(range, ec)?;
    Ok(Types::value_from_object(object))
}

fn key_range_bound(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let lower = args.first().cloned().unwrap_or_else(|| undefined.clone());
    let upper = args.get(1).cloned().unwrap_or(undefined);
    let lower_open = args.get(2).is_some_and(|value| ec.to_boolean(value));
    let upper_open = args.get(3).is_some_and(|value| ec.to_boolean(value));
    let range = idb_key_range_bounds(Some(&lower), Some(&upper), lower_open, upper_open, ec)?;
    let object =
        crate::webidl::bindings::create_interface_instance::<Types, IdbKeyRange>(range, ec)?;
    Ok(Types::value_from_object(object))
}

fn key_range_includes_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let range = downcast_from::<IdbKeyRange>(this, ec, "receiver is not an IDBKeyRange")?;
    let Some(key) = args.first() else {
        return Err(ec.new_type_error("includes() requires a key argument"));
    };
    let included = key_range_includes(&range, key, ec)?;
    Ok(ec.value_from_bool(included))
}
