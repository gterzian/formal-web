use ipc_messages::indexeddb::{
    IdbCursorData, IdbCursorDirection, IdbError, IdbGetAllKind, IdbIndexSchema, IdbKey, IdbKeyPath,
    IdbKeyRange, IdbName, IdbObjectStoreSchema, IdbOperation, IdbRecordValue, IdbRequestResult,
    IdbSource, IdbValue,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use rusqlite::Connection;

use super::key::{
    ExtractKeyPathResult, compare_keys, extract_a_key_from_a_value_using_a_key_path,
    inject_a_key_into_a_value_using_a_key_path,
};
use super::sqlite::{self, IndexCursorPosition};

/// Which cursor record a lookup starts after or at (<https://w3c.github.io/IndexedDB/#cursor-position>).
#[derive(Clone)]
pub(crate) enum CursorSearch {
    KeyInclusive(IdbKey),

    PairInclusive(IdbKey, IdbKey),
}

/// The parallel side of a cursor (<https://w3c.github.io/IndexedDB/#cursor-construct>).
#[derive(Clone)]
pub(crate) struct CursorState {
    /// <https://w3c.github.io/IndexedDB/#cursor-source-handle>
    pub(crate) source: IdbSource,

    /// <https://w3c.github.io/IndexedDB/#cursor-range>
    pub(crate) range: Option<IdbKeyRange>,

    /// <https://w3c.github.io/IndexedDB/#cursor-direction>
    pub(crate) direction: IdbCursorDirection,

    /// <https://w3c.github.io/IndexedDB/#cursor-key-only-flag>
    pub(crate) key_only: bool,

    /// The last iterated record (<https://w3c.github.io/IndexedDB/#cursor-position>).
    pub(crate) current: Option<IdbCursorData>,
}

/// The result of one database operation and the cursor state it leaves behind.
pub(crate) struct OperationOutcome {
    /// The result assigned to the request (<https://w3c.github.io/IndexedDB/#request-result>).
    pub(crate) result: IdbRequestResult,

    /// The updated cursor state, when the operation is a cursor operation.
    pub(crate) cursor: Option<CursorState>,
}

/// A schema change performed by an upgrade transaction (<https://w3c.github.io/IndexedDB/#upgrade-a-database>).
#[derive(Clone)]
pub(crate) enum SchemaChange {
    CreateObjectStore {
        name: IdbName,

        key_path: IdbKeyPath,

        auto_increment: bool,
    },

    DeleteObjectStore {
        name: IdbName,
    },

    CreateIndex {
        store: IdbName,

        name: IdbName,

        key_path: IdbKeyPath,

        unique: bool,

        multi_entry: bool,
    },

    DeleteIndex {
        store: IdbName,

        index: IdbName,
    },

    RenameObjectStore {
        old_name: IdbName,

        new_name: IdbName,
    },

    RenameIndex {
        store: IdbName,

        old_name: IdbName,

        new_name: IdbName,
    },
}

/// Runs the database operation of step 5.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request> against one SQLite connection.
pub(crate) fn execute_operation(
    connection: &Connection,
    source: &IdbSource,
    operation: &IdbOperation,
    cursor: Option<&CursorState>,
) -> Result<OperationOutcome, IdbError> {
    let mut outcome = OperationOutcome {
        result: IdbRequestResult::Undefined,
        cursor: None,
    };
    match operation {
        IdbOperation::Fail { error } => return Err(error.clone()),
        IdbOperation::Add {
            store: store_name,
            value,
            key,
        } => {
            outcome.result = store_a_record_into_an_object_store(
                connection,
                store_name,
                value,
                key.as_ref(),
                true,
            )?;
        }
        IdbOperation::Put {
            store: store_name,
            value,
            key,
        } => {
            outcome.result = store_a_record_into_an_object_store(
                connection,
                store_name,
                value,
                key.as_ref(),
                false,
            )?;
        }
        IdbOperation::Get {
            source,
            key,
            key_only,
        } => {
            outcome.result = match (source, key_only) {
                (IdbSource::ObjectStore { store }, false) => {
                    retrieve_a_value_from_an_object_store(connection, store, key)?
                }
                (IdbSource::ObjectStore { store }, true) => {
                    retrieve_a_key_from_an_object_store(connection, store, key)?
                }
                (IdbSource::Index { store, index }, false) => {
                    retrieve_a_referenced_value_from_an_index(connection, store, index, key)?
                }
                (IdbSource::Index { store, index }, true) => {
                    retrieve_a_value_from_an_index(connection, store, index, key)?
                }
            };
        }
        IdbOperation::GetAll {
            source,
            range,
            count,
            direction,
            kind,
        } => {
            outcome.result = match source {
                IdbSource::ObjectStore { store } => retrieve_multiple_items_from_an_object_store(
                    connection,
                    store,
                    range.as_ref(),
                    *count,
                    *direction,
                    *kind,
                )?,
                IdbSource::Index { store, index } => retrieve_multiple_items_from_an_index(
                    connection,
                    store,
                    index,
                    range.as_ref(),
                    *count,
                    *direction,
                    *kind,
                )?,
            };
        }
        IdbOperation::Delete {
            store: store_name,
            key,
        } => {
            outcome.result = delete_records_from_an_object_store(connection, store_name, key)?;
        }
        IdbOperation::Clear { store: store_name } => {
            outcome.result = clear_an_object_store(connection, store_name)?;
        }
        IdbOperation::Count { source, range } => {
            outcome.result = count_the_records_in_a_range(connection, source, range.as_ref())?;
        }
        IdbOperation::OpenCursor {
            source: cursor_source,
            range,
            direction,
            key_only,
        } => {
            let state = CursorState {
                source: cursor_source.clone(),
                range: range.clone(),
                direction: *direction,
                key_only: *key_only,
                current: None,
            };
            let data = iterate_a_cursor(connection, &state, 0, None)?;
            let mut state = state;
            state.current = data.clone();
            outcome.result = IdbRequestResult::Cursor(data);
            outcome.cursor = Some(state);
        }
        IdbOperation::Continue {
            count,
            key,
            primary_key,
        } => {
            let Some(cursor) = cursor else {
                return Err(IdbError::new("InvalidStateError", "missing cursor"));
            };
            let (data, updated) = continue_cursor(
                connection,
                cursor,
                *count,
                key.as_ref(),
                primary_key.as_ref(),
            )?;
            outcome.result = IdbRequestResult::Cursor(data);
            outcome.cursor = Some(updated);
        }
        IdbOperation::DeleteCursorRecord { .. } => {
            // Step 7 of <https://w3c.github.io/IndexedDB/#dom-idbcursor-delete>: Let operation be an algorithm to run delete records from an object store with this’s effective object store and this’s effective key.
            let current = cursor
                .and_then(|cursor| cursor.current.clone())
                .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
            let store_row = match source {
                IdbSource::ObjectStore { store } => sqlite::load_store_row(connection, store),
                IdbSource::Index { store, .. } => sqlite::load_store_row(connection, store),
            }
            .map_err(internal_error)?
            .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            // Step 1 of <https://w3c.github.io/IndexedDB/#delete-records-from-an-object-store>: Remove all records, if any, from store’s list of records with key in range.
            sqlite::delete_record(connection, &store_row, &current.primary_key)
                .map_err(operation_error)?;
            // Step 3 of <https://w3c.github.io/IndexedDB/#delete-records-from-an-object-store>: Return undefined.
            outcome.result = IdbRequestResult::Undefined;
        }
        IdbOperation::UpdateCursorRecord { value, .. } => {
            let current = cursor
                .and_then(|cursor| cursor.current.clone())
                .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
            let store_row = match source {
                IdbSource::ObjectStore { store } => sqlite::load_store_row(connection, store),
                IdbSource::Index { store, .. } => sqlite::load_store_row(connection, store),
            }
            .map_err(internal_error)?
            .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            // Step 9.1 of <https://w3c.github.io/IndexedDB/#dom-idbcursor-update>: Let kpk be the result of extracting a key from a value using a key path with clone and the key path of this’s effective object store. Rethrow any exceptions.
            // Step 9.2 of <https://w3c.github.io/IndexedDB/#dom-idbcursor-update>: If kpk is failure, invalid, or not equal to this’s effective key, throw a "DataError" DOMException.
            if store_row.key_path != IdbKeyPath::Null {
                let matches_key = match extract_a_key_from_a_value_using_a_key_path(
                    &store_row.key_path,
                    value,
                    false,
                ) {
                    ExtractKeyPathResult::Key(key) => {
                        compare_keys(&key, &current.primary_key) == std::cmp::Ordering::Equal
                    }
                    ExtractKeyPathResult::Failure | ExtractKeyPathResult::Invalid => false,
                };
                if !matches_key {
                    return Err(IdbError::new(
                        "DataError",
                        "the key path yields a different key",
                    ));
                }
            }
            // Step 10 of <https://w3c.github.io/IndexedDB/#dom-idbcursor-update>: Let operation be an algorithm to run store a record into an object store with this’s effective object store, clone, this’s effective key, and false.
            // Step 2 of <https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store>: If the no-overwrite flag was given to these steps and is true, and a record already exists in store with its key equal to key, then this operation failed with a "ConstraintError" DOMException. Abort this algorithm without taking any further steps.
            // Step 4 of <https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store>: Store a record in store containing key as its key and ! StructuredSerializeForStorage(value) as its value. The record is stored in the object store’s list of records such that the list is sorted according to the key of the records in ascending order.
            sqlite::store_record(connection, &store_row, &current.primary_key, value, false)
                .map_err(operation_error)?;
            outcome.result = IdbRequestResult::Key(Some(current.primary_key));
        }
    }
    Ok(outcome)
}

/// Persists one schema change of an upgrade transaction to the SQLite metadata tables.
pub(crate) fn apply_schema_change(
    connection: &Connection,
    change: &SchemaChange,
) -> Result<(), String> {
    let mut description = sqlite::load_database_description(connection)?;
    match change {
        SchemaChange::CreateObjectStore {
            name,
            key_path,
            auto_increment,
        } => {
            // Step 9 of <https://w3c.github.io/IndexedDB/#dom-idbdatabase-createobjectstore>: Let store be a new object store in database. Set the created object store’s name to name. If autoIncrement is true, then the created object store uses a key generator. If keyPath is not null, set the created object store’s key path to keyPath.
            sqlite::create_object_store(connection, name, key_path, *auto_increment)?;
            description.stores.push(IdbObjectStoreSchema {
                name: name.clone(),
                key_path: key_path.clone(),
                auto_increment: *auto_increment,
                indexes: Vec::new(),
            });
            description
                .stores
                .sort_by(|left, right| left.name.cmp(&right.name));
        }
        SchemaChange::DeleteObjectStore { name } => {
            // Step 7 of <https://w3c.github.io/IndexedDB/#dom-idbdatabase-deleteobjectstore>: Destroy store.
            sqlite::delete_object_store(connection, name)?;
            description.stores.retain(|store| store.name != *name);
        }
        SchemaChange::CreateIndex {
            store: store_name,
            name,
            key_path,
            unique,
            multi_entry,
        } => {
            // Step 11 of <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-createindex>: Let index be a new index in store. Set index’s name to name, key path to keyPath, unique flag to unique, and multiEntry flag to multiEntry.
            sqlite::create_index(
                connection,
                store_name,
                name,
                key_path,
                *unique,
                *multi_entry,
            )?;
            if let Some(store_schema) = description
                .stores
                .iter_mut()
                .find(|schema| schema.name == *store_name)
            {
                store_schema.indexes.push(IdbIndexSchema {
                    name: name.clone(),
                    key_path: key_path.clone(),
                    unique: *unique,
                    multi_entry: *multi_entry,
                });
                store_schema
                    .indexes
                    .sort_by(|left, right| left.name.cmp(&right.name));
            }
        }
        SchemaChange::DeleteIndex {
            store: store_name,
            index: index_name,
        } => {
            // Step 8 of <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-deleteindex>: Destroy index.
            sqlite::delete_index(connection, store_name, index_name)?;
            if let Some(store_schema) = description
                .stores
                .iter_mut()
                .find(|schema| schema.name == *store_name)
            {
                store_schema
                    .indexes
                    .retain(|index| index.name != *index_name);
            }
        }
        SchemaChange::RenameObjectStore { old_name, new_name } => {
            // Step 9 of <https://w3c.github.io/IndexedDB/#dom-idbobjectstore-name>: Set store’s name to name.
            sqlite::rename_object_store(connection, old_name, new_name)?;
            if let Some(store_schema) = description
                .stores
                .iter_mut()
                .find(|schema| schema.name == *old_name)
            {
                store_schema.name = new_name.clone();
            }
            description
                .stores
                .sort_by(|left, right| left.name.cmp(&right.name));
        }
        SchemaChange::RenameIndex {
            store: store_name,
            old_name,
            new_name,
        } => {
            // Step 9 of <https://w3c.github.io/IndexedDB/#dom-idbindex-name>: Set index’s name to name.
            sqlite::rename_index(connection, store_name, old_name, new_name)?;
            if let Some(store_schema) = description
                .stores
                .iter_mut()
                .find(|schema| schema.name == *store_name)
            {
                if let Some(index_schema) = store_schema
                    .indexes
                    .iter_mut()
                    .find(|index| index.name == *old_name)
                {
                    index_schema.name = new_name.clone();
                }
                store_schema
                    .indexes
                    .sort_by(|left, right| left.name.cmp(&right.name));
            }
        }
    }
    Ok(())
}

/// <https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store>
fn store_a_record_into_an_object_store(
    connection: &Connection,
    store_name: &IdbName,
    value: &SerializedRecord,
    explicit_key: Option<&IdbKey>,
    no_overwrite: bool,
) -> Result<IdbRequestResult, IdbError> {
    // Step 1: If store uses a key generator, then:
    // Step 1.1: If key is undefined, then:
    // Step 1.1.1: Let key be the result of generating a key for store.
    // Step 1.1.2: If key is failure, then this operation failed with a "ConstraintError" DOMException. Abort this algorithm without taking any further steps.
    // Step 1.1.3: If store also uses in-line keys, then run inject a key into a value using a key path with value, key and store’s key path.
    // Step 1.2: Otherwise, run possibly update the key generator for store with key.
    // Note: the in-line key resolution of add or put steps 6-11 is repeated here because content does not send the extracted key.
    let store_row = sqlite::load_store_row(connection, store_name)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    let mut stored_value = value.clone();
    let key = if store_row.key_path != IdbKeyPath::Null {
        if explicit_key.is_some() {
            return Err(IdbError::new(
                "DataError",
                "an explicit key was given for a store with a key path",
            ));
        }
        match extract_a_key_from_a_value_using_a_key_path(&store_row.key_path, value, false) {
            ExtractKeyPathResult::Key(key) => {
                if store_row.auto_increment {
                    sqlite::possibly_update_the_key_generator(connection, &store_row, &key)
                        .map_err(internal_error)?;
                }
                key
            }
            ExtractKeyPathResult::Invalid => {
                return Err(IdbError::new(
                    "DataError",
                    "the value does not yield a valid key",
                ));
            }
            ExtractKeyPathResult::Failure => {
                if !store_row.auto_increment {
                    return Err(IdbError::new("DataError", "the value does not yield a key"));
                }
                let generated = sqlite::generate_key(connection, &store_row)
                    .map_err(operation_error)?
                    .key;
                if !inject_a_key_into_a_value_using_a_key_path(
                    &mut stored_value,
                    &store_row.key_path,
                    &generated,
                ) {
                    return Err(IdbError::new(
                        "DataError",
                        "the key could not be injected into the value",
                    ));
                }
                generated
            }
        }
    } else if let Some(key) = explicit_key {
        if store_row.auto_increment {
            sqlite::possibly_update_the_key_generator(connection, &store_row, key)
                .map_err(internal_error)?;
        }
        key.clone()
    } else if store_row.auto_increment {
        sqlite::generate_key(connection, &store_row)
            .map_err(operation_error)?
            .key
    } else {
        return Err(IdbError::new(
            "DataError",
            "the object store has no key path and no key was given",
        ));
    };
    // Step 2: If the no-overwrite flag was given to these steps and is true, and a record already exists in store with its key equal to key, then this operation failed with a "ConstraintError" DOMException. Abort this algorithm without taking any further steps.
    // Step 3: If a record already exists in store with its key equal to key, then remove the record from store using delete records from an object store.
    // Step 4: Store a record in store containing key as its key and ! StructuredSerializeForStorage(value) as its value. The record is stored in the object store’s list of records such that the list is sorted according to the key of the records in ascending order.
    // Step 5: For each index which references store:
    // Step 5.1: Let index key be the result of extracting a key from a value using a key path with value, index’s key path, and index’s multiEntry flag.
    // Step 5.2: If index key is an exception, or invalid, or failure, take no further actions for index, and continue these steps for the next index.
    // Step 5.3: If index’s multiEntry flag is false, or if index key is not an array key, and if index already contains a record with key equal to index key, and index’s unique flag is true, then this operation failed with a "ConstraintError" DOMException. Abort this algorithm without taking any further steps.
    // Step 5.4: If index’s multiEntry flag is true and index key is an array key, and if index already contains a record with key equal to any of the subkeys of index key, and index’s unique flag is true, then this operation failed with a "ConstraintError" DOMException. Abort this algorithm without taking any further steps.
    // Step 5.5: If index’s multiEntry flag is false, or if index key is not an array key then store a record in index containing index key as its key and key as its value. The record is stored in index’s list of records such that the list is sorted primarily on the records keys, and secondarily on the records values, in ascending order.
    // Step 5.6: If index’s multiEntry flag is true and index key is an array key, then for each subkey of the subkeys of index key store a record in index containing subkey as its key and key as its value. The records are stored in index’s list of records such that the list is sorted primarily on the records keys, and secondarily on the records values, in ascending order.
    // Note: steps 2-5 execute in sqlite::store_record on the same SQLite connection.
    sqlite::store_record(connection, &store_row, &key, &stored_value, no_overwrite)
        .map_err(operation_error)?;
    // Step 6: Return key.
    Ok(IdbRequestResult::Key(Some(key)))
}

/// <https://w3c.github.io/IndexedDB/#retrieve-a-value-from-an-object-store>
fn retrieve_a_value_from_an_object_store(
    connection: &Connection,
    store: &IdbName,
    range: &IdbKeyRange,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    // Step 1: Let record be the first record in store’s list of records whose key is in range, if any.
    let record = sqlite::get_record(connection, &store_row, range).map_err(operation_error)?;
    // Step 2: If record was not found, return undefined.
    // Step 3: Let serialized be record’s value. If an error occurs while reading the value from the underlying storage, return a newly created "NotReadableError" DOMException.
    // Step 4: Return ! StructuredDeserialize(serialized, targetRealm).
    // Note: step 4 runs in content in request_result_to_js; this returns the serialized record.
    Ok(IdbRequestResult::Value(record.map(|record| record.value)))
}

/// <https://w3c.github.io/IndexedDB/#retrieve-a-key-from-an-object-store>
fn retrieve_a_key_from_an_object_store(
    connection: &Connection,
    store: &IdbName,
    range: &IdbKeyRange,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    // Step 1: Let record be the first record in store’s list of records whose key is in range, if any.
    let record = sqlite::get_record(connection, &store_row, range).map_err(operation_error)?;
    // Step 2: If record was not found, return undefined.
    // Step 3: Return the result of converting a key to a value with record’s key.
    // Note: the conversion runs in content in request_result_to_js; this returns the key.
    Ok(IdbRequestResult::Key(record.map(|record| record.key)))
}

/// <https://w3c.github.io/IndexedDB/#retrieve-a-referenced-value-from-an-index>
fn retrieve_a_referenced_value_from_an_index(
    connection: &Connection,
    store: &IdbName,
    index: &IdbName,
    range: &IdbKeyRange,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    let index_id = sqlite::load_index_id(connection, store_row.id, index)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
    // Step 1: Let record be the first record in index’s list of records whose key is in range, if any.
    let record =
        sqlite::index_first(connection, index_id, range, false).map_err(operation_error)?;
    // Step 2: If record was not found, return undefined.
    // Step 3: Let serialized be record’s referenced value.
    // Step 4: Return ! StructuredDeserialize(serialized, targetRealm).
    // Note: step 4 runs in content in request_result_to_js; this returns the serialized record.
    Ok(IdbRequestResult::Value(record.map(|row| row.value)))
}

/// <https://w3c.github.io/IndexedDB/#retrieve-a-value-from-an-index>
fn retrieve_a_value_from_an_index(
    connection: &Connection,
    store: &IdbName,
    index: &IdbName,
    range: &IdbKeyRange,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    let index_id = sqlite::load_index_id(connection, store_row.id, index)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
    // Step 1: Let record be the first record in index’s list of records whose key is in range, if any.
    let record =
        sqlite::index_first(connection, index_id, range, false).map_err(operation_error)?;
    // Step 2: If record was not found, return undefined.
    // Step 3: Return the result of converting a key to a value with record’s value.
    // Note: the conversion runs in content in request_result_to_js; this returns the key.
    Ok(IdbRequestResult::Key(record.map(|row| row.primary_key)))
}

/// <https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-object-store>
fn retrieve_multiple_items_from_an_object_store(
    connection: &Connection,
    store: &IdbName,
    range: Option<&IdbKeyRange>,
    count: Option<u64>,
    direction: IdbCursorDirection,
    kind: IdbGetAllKind,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    // Step 1: If count is not given or is 0 (zero), let count be infinity.
    // Step 2: Let records be an empty list of records.
    // Step 3: If direction is "next" or "nextunique", set records to the first count of store’s list of records whose key is in range.
    // Step 4: If direction is "prev" or "prevunique", set records to the last count of store’s list of records whose key is in range.
    let records = sqlite::get_store_records(connection, &store_row, range, count, direction)
        .map_err(operation_error)?;
    // Step 5: Let list be an empty list.
    // Step 6: For each record of records, switching on kind:
    // Step 6.1: Let key be the result of converting a key to a value with record’s key.
    // Step 6.2: Append key to list.
    // Step 6.3: Let serialized be record’s value.
    // Step 6.4: Let value be ! StructuredDeserialize(serialized, targetRealm).
    // Step 6.5: Append value to list.
    // Step 6.6: Let key be the record’s key.
    // Step 6.7: Let serialized be record’s value.
    // Step 6.8: Let value be ! StructuredDeserialize(serialized, targetRealm).
    // Step 6.9: Let recordSnapshot be a new record snapshot with its key set to key, value set to value, and primary key set to key.
    // Step 6.10: Append recordSnapshot to list.
    // Step 7: Return list.
    // Note: key/value conversion and deserialization run in content; this returns the keys or serialized records.
    match kind {
        IdbGetAllKind::Key => Ok(IdbRequestResult::KeyList(
            records.into_iter().map(|record| record.key).collect(),
        )),
        IdbGetAllKind::Value => Ok(IdbRequestResult::ValueList(
            records
                .into_iter()
                .map(|record| IdbValue {
                    key: record.key,
                    value: Some(record.value),
                })
                .collect(),
        )),
        IdbGetAllKind::Record => Ok(IdbRequestResult::RecordList(
            records
                .into_iter()
                .map(|record| IdbRecordValue {
                    primary_key: record.key.clone(),
                    key: record.key,
                    value: record.value,
                })
                .collect(),
        )),
    }
}

/// <https://w3c.github.io/IndexedDB/#retrieve-multiple-items-from-an-index>
fn retrieve_multiple_items_from_an_index(
    connection: &Connection,
    store: &IdbName,
    index: &IdbName,
    range: Option<&IdbKeyRange>,
    count: Option<u64>,
    direction: IdbCursorDirection,
    kind: IdbGetAllKind,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    let index_id = sqlite::load_index_id(connection, store_row.id, index)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
    // Step 1: If count is not given or is 0 (zero), let count be infinity.
    // Step 2: Let records be an empty list of records.
    // Step 3: Switching on direction:
    // Step 3.1: Set records to the first count of index’s list of records whose key is in range.
    // Step 3.6: Set records to the last count of index’s list of records whose key is in range.
    if kind == IdbGetAllKind::Key {
        let keys = sqlite::index_primary_keys(connection, index_id, range, count, direction)
            .map_err(operation_error)?;
        return Ok(IdbRequestResult::KeyList(keys));
    }
    let rows = sqlite::index_records(connection, index_id, range, count, direction)
        .map_err(operation_error)?;
    // Step 4: Let list be an empty list.
    // Step 5: For each record of records, switching on kind:
    // Step 5.1: Let key be the result of converting a key to a value with record’s value.
    // Step 5.2: Append key to list.
    // Step 5.3: Let serialized be record’s referenced value.
    // Step 5.4: Let value be ! StructuredDeserialize(serialized, targetRealm).
    // Step 5.5: Append value to list.
    // Step 5.6: Let index key be the record’s key.
    // Step 5.7: Let key be the record’s value.
    // Step 5.8: Let serialized be record’s referenced value.
    // Step 5.9: Let value be ! StructuredDeserialize(serialized, targetRealm).
    // Step 5.10: Let recordSnapshot be a new record snapshot with its key set to index key, value set to value, and primary key set to key.
    // Step 5.11: Append recordSnapshot to list.
    // Step 6: Return list.
    // Note: key/value conversion and deserialization run in content; this returns the keys or serialized records.
    match kind {
        IdbGetAllKind::Key => Ok(IdbRequestResult::KeyList(
            rows.into_iter().map(|row| row.primary_key).collect(),
        )),
        IdbGetAllKind::Value => Ok(IdbRequestResult::ValueList(
            rows.into_iter()
                .map(|row| IdbValue {
                    key: row.primary_key,
                    value: Some(row.value),
                })
                .collect(),
        )),
        IdbGetAllKind::Record => Ok(IdbRequestResult::RecordList(
            rows.into_iter()
                .map(|row| IdbRecordValue {
                    key: row.key,
                    primary_key: row.primary_key,
                    value: row.value,
                })
                .collect(),
        )),
    }
}

/// <https://w3c.github.io/IndexedDB/#delete-records-from-an-object-store>
fn delete_records_from_an_object_store(
    connection: &Connection,
    store_name: &IdbName,
    range: &IdbKeyRange,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store_name)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    // Step 1: Remove all records, if any, from store’s list of records with key in range.
    // Step 2: For each index which references store, remove every record from index’s list of records whose value is in range, if any such records exist.
    sqlite::delete_records_in_range(connection, &store_row, range).map_err(operation_error)?;
    // Step 3: Return undefined.
    Ok(IdbRequestResult::Undefined)
}

/// <https://w3c.github.io/IndexedDB/#clear-an-object-store>
fn clear_an_object_store(
    connection: &Connection,
    store_name: &IdbName,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = sqlite::load_store_row(connection, store_name)
        .map_err(internal_error)?
        .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
    // Step 1: Remove all records from store.
    // Step 2: In all indexes which reference store, remove all records.
    sqlite::clear_records(connection, &store_row).map_err(operation_error)?;
    // Step 3: Return undefined.
    Ok(IdbRequestResult::Undefined)
}

/// <https://w3c.github.io/IndexedDB/#count-the-records-in-a-range>
fn count_the_records_in_a_range(
    connection: &Connection,
    source: &IdbSource,
    range: Option<&IdbKeyRange>,
) -> Result<IdbRequestResult, IdbError> {
    match source {
        IdbSource::ObjectStore { store } => {
            let store_row = sqlite::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            // Step 1: Let count be the number of records, if any, in source’s list of records with key in range.
            let count =
                sqlite::count_records(connection, &store_row, range).map_err(operation_error)?;
            // Step 2: Return count.
            Ok(IdbRequestResult::Count(count))
        }
        IdbSource::Index { store, index } => {
            let store_row = sqlite::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let index_id = sqlite::load_index_id(connection, store_row.id, index)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
            // Step 1: Let count be the number of records, if any, in source’s list of records with key in range.
            let count =
                sqlite::index_count(connection, index_id, range).map_err(operation_error)?;
            // Step 2: Return count.
            Ok(IdbRequestResult::Count(count))
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#iterate-a-cursor>
fn iterate_a_cursor(
    connection: &Connection,
    cursor: &CursorState,
    skip: u64,
    search: Option<CursorSearch>,
) -> Result<Option<IdbCursorData>, IdbError> {
    // Step 1: Let source be cursor’s source.
    // Step 2: Let direction be cursor’s direction.
    // Step 3: Assert: if primaryKey is given, source is an index and direction is "next" or "prev".
    // Step 4: Let records be the list of records in source.
    // Step 5: Let range be cursor’s range.
    // Step 6: Let position be cursor’s position.
    // Step 7: Let object store position be cursor’s object store position.
    // Step 8: If count is not given, let count be 1.
    // Note: continue_cursor reduces key, primaryKey and count to the CursorSearch and skip count applied by the storage query.
    let position = cursor
        .current
        .as_ref()
        .map(|current| (current.key.clone(), current.primary_key.clone()));
    match &cursor.source {
        IdbSource::ObjectStore { store } => {
            // Step 9: While count is greater than 0:
            // Step 9.1: Switch on direction:
            let store_row = sqlite::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let store_position = match &search {
                Some(CursorSearch::KeyInclusive(key)) => Some((key, true)),
                Some(CursorSearch::PairInclusive(key, _)) => Some((key, true)),
                None => position.as_ref().map(|(key, _)| (key, false)),
            };
            let record = sqlite::store_cursor_next(
                connection,
                &store_row,
                cursor.range.as_ref(),
                cursor.direction,
                store_position,
                skip,
            )
            .map_err(operation_error)?;
            Ok(record.map(|record| IdbCursorData {
                key: record.key.clone(),
                primary_key: record.key,
                value: if cursor.key_only {
                    None
                } else {
                    Some(record.value)
                },
                direction: cursor.direction,
            }))
        }
        IdbSource::Index { store, index } => {
            let store_row = sqlite::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let index_id = sqlite::load_index_id(connection, store_row.id, index)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
            let unique = matches!(
                cursor.direction,
                IdbCursorDirection::NextUnique | IdbCursorDirection::PrevUnique
            );
            let index_position = match &search {
                Some(CursorSearch::KeyInclusive(key)) => {
                    Some(IndexCursorPosition::KeyInclusive(key))
                }
                Some(CursorSearch::PairInclusive(key, primary)) => {
                    Some(IndexCursorPosition::PairInclusive(key, primary))
                }
                None => position.as_ref().map(|(key, primary)| {
                    if unique {
                        IndexCursorPosition::KeyExclusive(key)
                    } else {
                        IndexCursorPosition::After(key, primary)
                    }
                }),
            };
            let row = sqlite::index_cursor_next(
                connection,
                index_id,
                cursor.range.as_ref(),
                cursor.direction,
                index_position,
                skip,
            )
            .map_err(operation_error)?;
            // Step 10: Set cursor’s position to position.
            // Step 11: If source is an index, set cursor’s object store position to object store position.
            // Step 12: Set cursor’s key to found record’s key.
            // Step 13: If cursor’s key only flag is false, then:
            // Step 13.1: Let serialized be found record’s value if source is an object store, or found record’s referenced value otherwise.
            // Step 13.2: Set cursor’s value to ! StructuredDeserialize(serialized, targetRealm)
            // Note: step 13.2 runs in content in request_result_to_js when the queued task creates the cursor object.
            // Step 14: Set cursor’s got value flag to true.
            // Step 15: Return cursor.
            Ok(row.map(|row| IdbCursorData {
                key: row.key,
                primary_key: row.primary_key,
                value: if cursor.key_only {
                    None
                } else {
                    Some(row.value)
                },
                direction: cursor.direction,
            }))
        }
    }
}

/// Reduces the iterate-a-cursor key/primaryKey/count arguments to the search criteria applied by iterate_a_cursor.
fn continue_cursor(
    connection: &Connection,
    cursor: &CursorState,
    count: Option<u64>,
    key: Option<&IdbKey>,
    primary_key: Option<&IdbKey>,
) -> Result<(Option<IdbCursorData>, CursorState), IdbError> {
    let skip = count.map(|value| value.saturating_sub(1)).unwrap_or(0);
    let search = if let Some(key) = key {
        let (current_key, current_primary) = cursor
            .current
            .as_ref()
            .map(|current| (current.key.clone(), current.primary_key.clone()))
            .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
        let order = compare_keys(key, &current_key);
        let descending = matches!(
            cursor.direction,
            IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
        );
        if ((!descending && order != std::cmp::Ordering::Greater)
            || (descending && order != std::cmp::Ordering::Less))
            && (primary_key.is_none() || order != std::cmp::Ordering::Equal)
        {
            return Err(IdbError::new(
                "DataError",
                "the given key is not after the cursor",
            ));
        }
        if let Some(primary) = primary_key {
            if order == std::cmp::Ordering::Equal {
                let primary_order = compare_keys(primary, &current_primary);
                if (!descending && primary_order != std::cmp::Ordering::Greater)
                    || (descending && primary_order != std::cmp::Ordering::Less)
                {
                    return Err(IdbError::new(
                        "DataError",
                        "the given key is not after the cursor",
                    ));
                }
            }
            Some(CursorSearch::PairInclusive(key.clone(), primary.clone()))
        } else {
            Some(CursorSearch::KeyInclusive(key.clone()))
        }
    } else if let Some(primary) = primary_key {
        let current = cursor
            .current
            .as_ref()
            .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
        Some(CursorSearch::PairInclusive(
            current.key.clone(),
            primary.clone(),
        ))
    } else {
        None
    };
    let data = iterate_a_cursor(connection, cursor, skip, search)?;
    let mut updated = cursor.clone();
    updated.current = data.clone();
    Ok((data, updated))
}

fn internal_error(message: String) -> IdbError {
    log::error!("IndexedDB internal error: {message}");
    IdbError::new("UnknownError", &message)
}

fn operation_error(message: String) -> IdbError {
    if message == "ConstraintError" {
        return IdbError::new(
            "ConstraintError",
            "the operation failed because of a constraint",
        );
    }
    if let Some(read_message) = message.strip_prefix("NotReadableError: ") {
        return IdbError::new("NotReadableError", read_message);
    }
    log::error!("IndexedDB operation error: {message}");
    IdbError::new("UnknownError", &message)
}
