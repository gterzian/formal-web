use ipc_messages::indexeddb::{
    IdbCursorData, IdbCursorDirection, IdbError, IdbIndexSchema, IdbKey, IdbKeyPath, IdbKeyRange,
    IdbName, IdbObjectStoreSchema, IdbOperation, IdbRequestResult, IdbSource, IdbValue,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use rusqlite::Connection;

use super::key::{
    ExtractKeyPathResult, compare_keys, extract_key_for_key_path, extract_key_path_result,
    inject_key_into_record,
};
use super::storage::{self as store, IndexCursorPosition};

#[derive(Clone)]
pub(crate) enum CursorSearch {
    KeyInclusive(IdbKey),
    PairInclusive(IdbKey, IdbKey),
}

#[derive(Clone)]
pub(crate) struct CursorState {
    pub(crate) source: IdbSource,
    pub(crate) range: Option<IdbKeyRange>,
    pub(crate) direction: IdbCursorDirection,
    pub(crate) key_only: bool,
    pub(crate) current: Option<IdbCursorData>,
}

pub(crate) struct OperationOutcome {
    pub(crate) result: IdbRequestResult,
    pub(crate) cursor: Option<CursorState>,
}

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
}

/// <https://w3c.github.io/IndexedDB/#database-operations>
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
        IdbOperation::Add {
            store: store_name,
            value,
            key,
        } => {
            outcome.result = store_value(connection, store_name, value, key.as_ref(), true)?;
        }
        IdbOperation::Put {
            store: store_name,
            value,
            key,
        } => {
            outcome.result = store_value(connection, store_name, value, key.as_ref(), false)?;
        }
        IdbOperation::Get {
            source,
            key,
            key_only,
        } => outcome.result = get_value(connection, source, key, *key_only)?,
        IdbOperation::GetAll {
            source,
            range,
            count,
            key_only,
        } => {
            outcome.result = get_all_values(connection, source, range.as_ref(), *count, *key_only)?;
        }
        IdbOperation::Delete {
            store: store_name,
            key,
        } => {
            let store_row = store::load_store_row(connection, store_name)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            store::delete_records_in_range(connection, &store_row, key).map_err(operation_error)?;
            outcome.result = IdbRequestResult::Undefined;
        }
        IdbOperation::Clear { store: store_name } => {
            let store_row = store::load_store_row(connection, store_name)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            store::clear_records(connection, &store_row).map_err(operation_error)?;
            outcome.result = IdbRequestResult::Undefined;
        }
        IdbOperation::Count { source, range } => {
            outcome.result = count_values(connection, source, range.as_ref())?;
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
            let data = fetch_cursor(connection, &state, 0, None)?;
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
        IdbOperation::DeleteCursorRecord => {
            let current = cursor
                .and_then(|cursor| cursor.current.clone())
                .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
            let store_row = match source {
                IdbSource::ObjectStore { store } => store::load_store_row(connection, store),
                IdbSource::Index { store, .. } => store::load_store_row(connection, store),
            }
            .map_err(internal_error)?
            .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            store::delete_record(connection, &store_row, &current.primary_key)
                .map_err(operation_error)?;
            outcome.result = IdbRequestResult::Undefined;
        }
        IdbOperation::UpdateCursorRecord { value } => {
            let current = cursor
                .and_then(|cursor| cursor.current.clone())
                .ok_or_else(|| IdbError::new("InvalidStateError", "cursor has no value"))?;
            let store_row = match source {
                IdbSource::ObjectStore { store } => store::load_store_row(connection, store),
                IdbSource::Index { store, .. } => store::load_store_row(connection, store),
            }
            .map_err(internal_error)?
            .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            if store_row.key_path != IdbKeyPath::Null
                && let Some(key) = extract_key_for_key_path(&store_row.key_path, value)
                && compare_keys(&key, &current.primary_key) != std::cmp::Ordering::Equal
            {
                return Err(IdbError::new(
                    "DataError",
                    "the key path yields a different key",
                ));
            }
            store::store_record(connection, &store_row, &current.primary_key, value, false)
                .map_err(operation_error)?;
            outcome.result = IdbRequestResult::Key(Some(current.primary_key));
        }
    }
    Ok(outcome)
}

pub(crate) fn apply_schema_change(
    connection: &Connection,
    change: &SchemaChange,
) -> Result<(), String> {
    let mut description = store::load_database_description(connection)?;
    match change {
        SchemaChange::CreateObjectStore {
            name,
            key_path,
            auto_increment,
        } => {
            store::create_object_store(connection, name, key_path, *auto_increment)?;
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
            store::delete_object_store(connection, name)?;
            description.stores.retain(|store| store.name != *name);
        }
        SchemaChange::CreateIndex {
            store: store_name,
            name,
            key_path,
            unique,
            multi_entry,
        } => {
            store::create_index(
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
            store::delete_index(connection, store_name, index_name)?;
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
    }
    Ok(())
}

fn store_value(
    connection: &Connection,
    store_name: &IdbName,
    value: &SerializedRecord,
    explicit_key: Option<&IdbKey>,
    no_overwrite: bool,
) -> Result<IdbRequestResult, IdbError> {
    let store_row = store::load_store_row(connection, store_name)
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
        match extract_key_path_result(&store_row.key_path, value) {
            ExtractKeyPathResult::Key(key) => {
                if store_row.auto_increment {
                    store::update_key_generator_for_explicit_key(connection, &store_row, &key)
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
                let generated = store::generate_key(connection, &store_row)
                    .map_err(operation_error)?
                    .key;
                if !inject_key_into_record(&mut stored_value, &store_row.key_path, &generated) {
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
            store::update_key_generator_for_explicit_key(connection, &store_row, key)
                .map_err(internal_error)?;
        }
        key.clone()
    } else if store_row.auto_increment {
        store::generate_key(connection, &store_row)
            .map_err(operation_error)?
            .key
    } else {
        return Err(IdbError::new(
            "DataError",
            "the object store has no key path and no key was given",
        ));
    };
    store::store_record(connection, &store_row, &key, &stored_value, no_overwrite)
        .map_err(operation_error)?;
    Ok(IdbRequestResult::Key(Some(key)))
}

fn get_value(
    connection: &Connection,
    source: &IdbSource,
    range: &IdbKeyRange,
    key_only: bool,
) -> Result<IdbRequestResult, IdbError> {
    match source {
        IdbSource::ObjectStore { store } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let record =
                store::get_record(connection, &store_row, range).map_err(operation_error)?;
            if key_only {
                Ok(IdbRequestResult::Key(record.map(|record| record.key)))
            } else {
                Ok(IdbRequestResult::Value(record.map(|record| record.value)))
            }
        }
        IdbSource::Index { store, index } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let index_id = store::load_index_id(connection, store_row.id, index)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
            let record =
                store::index_first(connection, index_id, range, false).map_err(operation_error)?;
            match (key_only, record) {
                (true, Some(row)) => Ok(IdbRequestResult::Key(Some(row.primary_key))),
                (true, None) => Ok(IdbRequestResult::Key(None)),
                (false, Some(row)) => Ok(IdbRequestResult::Value(Some(row.value))),
                (false, None) => Ok(IdbRequestResult::Value(None)),
            }
        }
    }
}

fn get_all_values(
    connection: &Connection,
    source: &IdbSource,
    range: Option<&IdbKeyRange>,
    count: Option<u64>,
    key_only: bool,
) -> Result<IdbRequestResult, IdbError> {
    match source {
        IdbSource::ObjectStore { store } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let records = store::get_store_records(connection, &store_row, range, count)
                .map_err(operation_error)?;
            if key_only {
                Ok(IdbRequestResult::KeyList(
                    records.into_iter().map(|record| record.key).collect(),
                ))
            } else {
                Ok(IdbRequestResult::ValueList(
                    records
                        .into_iter()
                        .map(|record| IdbValue {
                            key: record.key,
                            value: Some(record.value),
                        })
                        .collect(),
                ))
            }
        }
        IdbSource::Index { store, index } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let index_id = store::load_index_id(connection, store_row.id, index)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
            let rows = store::index_records(connection, index_id, range, count)
                .map_err(operation_error)?;
            if key_only {
                Ok(IdbRequestResult::KeyList(
                    rows.into_iter().map(|row| row.primary_key).collect(),
                ))
            } else {
                Ok(IdbRequestResult::ValueList(
                    rows.into_iter()
                        .map(|row| IdbValue {
                            key: row.primary_key,
                            value: Some(row.value),
                        })
                        .collect(),
                ))
            }
        }
    }
}

fn count_values(
    connection: &Connection,
    source: &IdbSource,
    range: Option<&IdbKeyRange>,
) -> Result<IdbRequestResult, IdbError> {
    match source {
        IdbSource::ObjectStore { store } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let count =
                store::count_records(connection, &store_row, range).map_err(operation_error)?;
            Ok(IdbRequestResult::Count(count))
        }
        IdbSource::Index { store, index } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let index_id = store::load_index_id(connection, store_row.id, index)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
            let count = store::index_count(connection, index_id, range).map_err(operation_error)?;
            Ok(IdbRequestResult::Count(count))
        }
    }
}

fn fetch_cursor(
    connection: &Connection,
    cursor: &CursorState,
    skip: u64,
    search: Option<CursorSearch>,
) -> Result<Option<IdbCursorData>, IdbError> {
    let position = cursor
        .current
        .as_ref()
        .map(|current| (current.key.clone(), current.primary_key.clone()));
    match &cursor.source {
        IdbSource::ObjectStore { store } => {
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let store_position = match &search {
                Some(CursorSearch::KeyInclusive(key)) => Some((key, true)),
                Some(CursorSearch::PairInclusive(key, _)) => Some((key, true)),
                None => position.as_ref().map(|(key, _)| (key, false)),
            };
            let record = store::store_cursor_next(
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
            let store_row = store::load_store_row(connection, store)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "object store not found"))?;
            let index_id = store::load_index_id(connection, store_row.id, index)
                .map_err(internal_error)?
                .ok_or_else(|| IdbError::new("NotFoundError", "index not found"))?;
            let index_position = match &search {
                Some(CursorSearch::KeyInclusive(key)) => {
                    Some(IndexCursorPosition::KeyInclusive(key))
                }
                Some(CursorSearch::PairInclusive(key, primary)) => {
                    Some(IndexCursorPosition::PairInclusive(key, primary))
                }
                None => position
                    .as_ref()
                    .map(|(key, primary)| IndexCursorPosition::After(key, primary)),
            };
            let row = store::index_cursor_next(
                connection,
                index_id,
                cursor.range.as_ref(),
                cursor.direction,
                index_position,
                skip,
            )
            .map_err(operation_error)?;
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
    let data = fetch_cursor(connection, cursor, skip, search)?;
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
    log::error!("IndexedDB operation error: {message}");
    IdbError::new("UnknownError", &message)
}
