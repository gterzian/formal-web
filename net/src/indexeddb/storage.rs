//! <https://w3c.github.io/IndexedDB/#constructs>

use std::path::{Path, PathBuf};

use ipc_messages::indexeddb::{
    IdbCursorDirection, IdbDatabaseDescription, IdbIndexSchema, IdbKey, IdbKeyPath, IdbKeyRange,
    IdbName, IdbObjectStoreSchema, IdbTransactionDurability, IdbTransactionMode,
};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::cmp::Ordering;

use super::key::{
    compare_keys, decode_key, encode_key, index_keys_for_record, key_path_from_sql, key_path_to_sql,
};

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS database_info (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    name    BLOB    NOT NULL,
    version INTEGER NOT NULL DEFAULT 0 CHECK (version BETWEEN 0 AND 9007199254740991)
);

CREATE TABLE IF NOT EXISTS object_store (
    id                    INTEGER PRIMARY KEY,
    name                  BLOB    NOT NULL UNIQUE,
    key_path              TEXT,
    auto_increment        INTEGER NOT NULL DEFAULT 0 CHECK (auto_increment IN (0, 1)),
    key_generator_current INTEGER NOT NULL DEFAULT 1
        CHECK (key_generator_current BETWEEN 1 AND 9007199254740993)
);

CREATE TABLE IF NOT EXISTS record (
    id              INTEGER PRIMARY KEY,
    object_store_id INTEGER NOT NULL REFERENCES object_store(id) ON DELETE CASCADE,
    key             BLOB    NOT NULL,
    value           BLOB    NOT NULL,
    UNIQUE (object_store_id, key)
);

CREATE TABLE IF NOT EXISTS idb_index (
    id              INTEGER PRIMARY KEY,
    object_store_id INTEGER NOT NULL REFERENCES object_store(id) ON DELETE CASCADE,
    name            BLOB    NOT NULL,
    key_path        TEXT    NOT NULL,
    is_unique       INTEGER NOT NULL CHECK (is_unique IN (0, 1)),
    multi_entry     INTEGER NOT NULL CHECK (multi_entry IN (0, 1)),
    UNIQUE (object_store_id, name)
);

CREATE TABLE IF NOT EXISTS index_record (
    index_id    INTEGER NOT NULL REFERENCES idb_index(id) ON DELETE CASCADE,
    key         BLOB    NOT NULL,
    primary_key BLOB    NOT NULL,
    record_id   INTEGER NOT NULL REFERENCES record(id) ON DELETE CASCADE,
    is_unique   INTEGER NOT NULL CHECK (is_unique IN (0, 1)),
    PRIMARY KEY (index_id, key, primary_key)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS index_record_by_record ON index_record (record_id);
CREATE UNIQUE INDEX IF NOT EXISTS index_record_unique_keys
    ON index_record (index_id, key) WHERE is_unique = 1;
"#;

pub(crate) fn name_blob(name: &IdbName) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(name.0.len() * 2);
    for unit in &name.0 {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    bytes
}

pub(crate) fn name_from_blob(bytes: &[u8]) -> IdbName {
    IdbName(
        bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
            .collect(),
    )
}

pub(crate) fn encode_value(record: &SerializedRecord) -> Result<Vec<u8>, String> {
    postcard::to_allocvec(record).map_err(|error| format!("failed to serialize record: {error}"))
}

pub(crate) fn decode_value(bytes: &[u8]) -> Result<SerializedRecord, String> {
    match postcard::from_bytes(bytes) {
        Ok(record) => Ok(record),
        Err(error) => {
            log::error!("failed to deserialize IndexedDB record: {error}");
            Err(String::from(
                "NotReadableError: the stored value could not be read",
            ))
        }
    }
}

const STORAGE_PATH_NAMESPACE: uuid::Uuid =
    uuid::Uuid::from_u128(0x1db5_7a9e_3f60_4c2d_9a11_6c7e_8d0f_2b31);

fn storage_key_hash(bytes: &[u8]) -> String {
    uuid::Uuid::new_v5(&STORAGE_PATH_NAMESPACE, bytes)
        .simple()
        .to_string()
}

pub(crate) fn database_path(root: &Path, storage_key: &str, name: &IdbName) -> PathBuf {
    let key_bytes: Vec<u8> = storage_key
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    let key_name = storage_key_hash(&key_bytes);
    let mut name_bytes = Vec::with_capacity(name.0.len() * 2 + 1);
    name_bytes.push(0x01);
    for unit in &name.0 {
        name_bytes.extend_from_slice(&unit.to_be_bytes());
    }
    let db_name = storage_key_hash(&name_bytes);
    root.join(key_name).join(format!("{db_name}.sqlite"))
}

pub(crate) fn storage_key_directory(root: &Path, storage_key: &str) -> PathBuf {
    let key_bytes: Vec<u8> = storage_key
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    root.join(storage_key_hash(&key_bytes))
}

pub(crate) fn create_database_file(path: &Path, name: &IdbName) -> Result<Connection, String> {
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return Err(format!("failed to create IndexedDB directory: {error}"));
    }
    let connection =
        Connection::open(path).map_err(|error| format!("failed to open database: {error}"))?;
    connection
        .execute_batch(SCHEMA_SQL)
        .map_err(|error| format!("failed to initialize database schema: {error}"))?;
    connection
        .execute(
            "INSERT OR IGNORE INTO database_info (id, name, version) VALUES (1, ?1, 0)",
            params![name_blob(name)],
        )
        .map_err(|error| format!("failed to insert database info: {error}"))?;
    Ok(connection)
}

pub(crate) fn open_connection(path: &Path) -> Result<Connection, String> {
    Connection::open(path).map_err(|error| format!("failed to open database: {error}"))
}

pub(crate) fn prepare_connection(
    connection: &Connection,
    mode: IdbTransactionMode,
    durability: IdbTransactionDurability,
) -> Result<(), String> {
    let synchronous = match durability {
        IdbTransactionDurability::Strict => "FULL",
        IdbTransactionDurability::Default | IdbTransactionDurability::Relaxed => "NORMAL",
    };
    connection
        .execute_batch(&format!(
            "PRAGMA foreign_keys = ON; PRAGMA synchronous = {synchronous};"
        ))
        .map_err(|error| format!("failed to configure database connection: {error}"))?;
    let begin = match mode {
        IdbTransactionMode::Readonly => "BEGIN",
        IdbTransactionMode::Readwrite | IdbTransactionMode::Versionchange => "BEGIN IMMEDIATE",
    };
    connection
        .execute_batch(begin)
        .map_err(|error| format!("failed to begin transaction: {error}"))?;
    Ok(())
}

pub(crate) fn set_database_version(connection: &Connection, version: u64) -> Result<(), String> {
    connection
        .execute(
            "UPDATE database_info SET version = ?1 WHERE id = 1",
            params![version as i64],
        )
        .map_err(|error| format!("failed to set database version: {error}"))
        .map(|_| ())
}

pub(crate) fn load_database_description(
    connection: &Connection,
) -> Result<IdbDatabaseDescription, String> {
    let version: i64 = connection
        .query_row(
            "SELECT version FROM database_info WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .map_err(|error| format!("failed to read database version: {error}"))?;
    let mut statement = connection
        .prepare("SELECT id, name, key_path, auto_increment FROM object_store ORDER BY name")
        .map_err(|error| format!("failed to read object stores: {error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|error| format!("failed to query object stores: {error}"))?;
    let mut stores = Vec::new();
    for row in rows {
        let (store_id, name, key_path, auto_increment) =
            row.map_err(|error| format!("failed to read object store row: {error}"))?;
        let indexes = load_indexes(connection, store_id)?;
        stores.push(IdbObjectStoreSchema {
            name: name_from_blob(&name),
            key_path: key_path_from_sql(key_path),
            auto_increment: auto_increment != 0,
            indexes,
        });
    }
    stores.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(IdbDatabaseDescription {
        version: version.max(0) as u64,
        stores,
    })
}

pub(crate) fn load_indexes(
    connection: &Connection,
    store_id: i64,
) -> Result<Vec<IdbIndexSchema>, String> {
    let mut statement = connection
        .prepare(
            "SELECT name, key_path, is_unique, multi_entry FROM idb_index
             WHERE object_store_id = ?1 ORDER BY name",
        )
        .map_err(|error| format!("failed to read indexes: {error}"))?;
    let rows = statement
        .query_map(params![store_id], |row| {
            Ok(IdbIndexSchema {
                name: name_from_blob(&row.get::<_, Vec<u8>>(0)?),
                key_path: key_path_from_sql(row.get::<_, Option<String>>(1)?),
                unique: row.get::<_, i64>(2)? != 0,
                multi_entry: row.get::<_, i64>(3)? != 0,
            })
        })
        .map_err(|error| format!("failed to query indexes: {error}"))?;
    let mut indexes = Vec::new();
    for row in rows {
        indexes.push(row.map_err(|error| format!("failed to read index row: {error}"))?);
    }
    indexes.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(indexes)
}

pub(crate) fn describe_database_file(
    path: &Path,
) -> Result<Option<IdbDatabaseDescription>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let connection = Connection::open(path).map_err(|error| {
        log::error!(
            "failed to open IndexedDB database file {}: {error}",
            path.display()
        );
        format!("failed to open IndexedDB database file: {error}")
    })?;
    load_database_description(&connection)
        .map(Some)
        .map_err(|error| {
            log::error!(
                "failed to read IndexedDB database file {}: {error}",
                path.display()
            );
            error
        })
}

pub(crate) fn list_databases(
    root: &Path,
    storage_key: &str,
) -> Result<Vec<(IdbName, u64)>, String> {
    let directory = storage_key_directory(root, storage_key);
    let mut databases = Vec::new();
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(databases),
        Err(error) => return Err(format!("failed to list IndexedDB directory: {error}")),
    };
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read directory entry: {error}"))?;
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("sqlite") {
            continue;
        }
        let connection = match Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) {
            Ok(connection) => connection,
            Err(_) => continue,
        };
        let Ok(description) = load_database_description(&connection) else {
            continue;
        };
        if description.version == 0 {
            continue;
        }
        let Ok(name) =
            connection.query_row("SELECT name FROM database_info WHERE id = 1", [], |row| {
                row.get::<_, Vec<u8>>(0)
            })
        else {
            continue;
        };
        databases.push((name_from_blob(&name), description.version));
    }
    databases.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(databases)
}

pub(crate) fn delete_database_file(path: &Path) -> Result<(), String> {
    let mut paths = vec![path.to_path_buf()];
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    paths.push(PathBuf::from(wal));
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    paths.push(PathBuf::from(shm));
    for candidate in paths {
        match std::fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("failed to delete database file: {error}"));
            }
        }
    }
    Ok(())
}

/// One row of the `object_store` table (<https://w3c.github.io/IndexedDB/#object-store-construct>).
pub(crate) struct StoreRow {
    /// SQLite row identifier.
    pub id: i64,

    /// <https://w3c.github.io/IndexedDB/#object-store-key-path>
    pub key_path: IdbKeyPath,

    /// Whether the object store has a key generator (<https://w3c.github.io/IndexedDB/#key-generator>).
    pub auto_increment: bool,

    /// <https://w3c.github.io/IndexedDB/#key-generator-current-number>
    pub key_generator_current: i64,
}

pub(crate) fn load_store_row(
    connection: &Connection,
    name: &IdbName,
) -> Result<Option<StoreRow>, String> {
    let blob = name_blob(name);
    connection
        .query_row(
            "SELECT id, key_path, auto_increment, key_generator_current
             FROM object_store WHERE name = ?1",
            params![blob],
            |row| {
                Ok(StoreRow {
                    id: row.get(0)?,
                    key_path: key_path_from_sql(row.get(1)?),
                    auto_increment: row.get::<_, i64>(2)? != 0,
                    key_generator_current: row.get(3)?,
                })
            },
        )
        .optional()
        .map_err(|error| format!("failed to read object store: {error}"))
}

pub(crate) fn rename_object_store(
    connection: &Connection,
    old_name: &IdbName,
    new_name: &IdbName,
) -> Result<(), String> {
    if old_name == new_name {
        return Ok(());
    }
    let changed = connection
        .execute(
            "UPDATE object_store SET name = ?1 WHERE name = ?2",
            params![name_blob(new_name), name_blob(old_name)],
        )
        .map_err(|error| format!("failed to rename object store: {error}"))?;
    if changed == 0 {
        return Err(String::from("object store not found"));
    }
    Ok(())
}

pub(crate) fn rename_index(
    connection: &Connection,
    store: &IdbName,
    old_name: &IdbName,
    new_name: &IdbName,
) -> Result<(), String> {
    if old_name == new_name {
        return Ok(());
    }
    let Some(store_row) = load_store_row(connection, store)? else {
        return Err(String::from("object store not found"));
    };
    let changed = connection
        .execute(
            "UPDATE idb_index SET name = ?1 WHERE object_store_id = ?2 AND name = ?3",
            params![name_blob(new_name), store_row.id, name_blob(old_name)],
        )
        .map_err(|error| format!("failed to rename index: {error}"))?;
    if changed == 0 {
        return Err(String::from("index not found"));
    }
    Ok(())
}

pub(crate) fn create_object_store(
    connection: &Connection,
    name: &IdbName,
    key_path: &IdbKeyPath,
    auto_increment: bool,
) -> Result<(), String> {
    connection
        .execute(
            "INSERT INTO object_store (name, key_path, auto_increment, key_generator_current)
             VALUES (?1, ?2, ?3, 1)",
            params![
                name_blob(name),
                key_path_to_sql(key_path),
                i64::from(auto_increment)
            ],
        )
        .map_err(|error| format!("failed to create object store: {error}"))?;
    Ok(())
}

pub(crate) fn delete_object_store(connection: &Connection, name: &IdbName) -> Result<(), String> {
    connection
        .execute(
            "DELETE FROM object_store WHERE name = ?1",
            params![name_blob(name)],
        )
        .map_err(|error| format!("failed to delete object store: {error}"))?;
    Ok(())
}

pub(crate) fn create_index(
    connection: &Connection,
    store: &IdbName,
    name: &IdbName,
    key_path: &IdbKeyPath,
    unique: bool,
    multi_entry: bool,
) -> Result<(), String> {
    let Some(store_row) = load_store_row(connection, store)? else {
        return Err(String::from("object store not found"));
    };
    connection
        .execute(
            "INSERT INTO idb_index
                (object_store_id, name, key_path, is_unique, multi_entry)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                store_row.id,
                name_blob(name),
                key_path_to_sql(key_path),
                i64::from(unique),
                i64::from(multi_entry)
            ],
        )
        .map_err(|error| format!("failed to create index: {error}"))?;
    let index_id: i64 = connection
        .query_row(
            "SELECT id FROM idb_index WHERE object_store_id = ?1 AND name = ?2",
            params![store_row.id, name_blob(name)],
            |row| row.get(0),
        )
        .map_err(|error| format!("failed to read created index: {error}"))?;
    let index_schema = IdbIndexSchema {
        name: name.clone(),
        key_path: key_path.clone(),
        unique,
        multi_entry,
    };
    let mut statement = connection
        .prepare("SELECT id, key, value FROM record WHERE object_store_id = ?1")
        .map_err(|error| format!("failed to query records for index build: {error}"))?;
    let rows = statement
        .query_map(params![store_row.id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(|error| format!("failed to query records for index build: {error}"))?;
    for row in rows {
        let (record_id, primary_key, value) =
            row.map_err(|error| format!("failed to read record row: {error}"))?;
        let value_record = decode_value(&value)?;
        for index_key in index_keys_for_record(&index_schema, &value_record) {
            connection
                .execute(
                    "INSERT INTO index_record
                        (index_id, key, primary_key, record_id, is_unique)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        index_id,
                        encode_key(&index_key),
                        primary_key,
                        record_id,
                        i64::from(unique)
                    ],
                )
                .map_err(|error| format!("failed to build index record: {error}"))?;
        }
    }
    Ok(())
}

pub(crate) fn delete_index(
    connection: &Connection,
    store: &IdbName,
    index: &IdbName,
) -> Result<(), String> {
    let Some(store_row) = load_store_row(connection, store)? else {
        return Ok(());
    };
    connection
        .execute(
            "DELETE FROM idb_index WHERE object_store_id = ?1 AND name = ?2",
            params![store_row.id, name_blob(index)],
        )
        .map_err(|error| format!("failed to delete index: {error}"))?;
    Ok(())
}

/// A key produced by <https://w3c.github.io/IndexedDB/#generate-a-key>.
pub(crate) struct GeneratedKey {
    /// The generated key.
    pub key: IdbKey,
}

pub(crate) fn generate_key(
    connection: &Connection,
    store_row: &StoreRow,
) -> Result<GeneratedKey, String> {
    let current = store_row.key_generator_current;
    if current > 9_007_199_254_740_992 {
        return Err(String::from("ConstraintError"));
    }
    connection
        .execute(
            "UPDATE object_store SET key_generator_current = key_generator_current + 1
             WHERE id = ?1 AND key_generator_current <= 9007199254740992",
            params![store_row.id],
        )
        .map_err(|error| format!("failed to generate key: {error}"))?;
    Ok(GeneratedKey {
        key: IdbKey::Number(current as f64),
    })
}

pub(crate) fn update_key_generator_for_explicit_key(
    connection: &Connection,
    store_row: &StoreRow,
    key: &IdbKey,
) -> Result<(), String> {
    if let IdbKey::Number(value) = key {
        let floored = value.floor().min(9_007_199_254_740_992.0);
        if floored >= 0.0 {
            let candidate = if floored >= 9_007_199_254_740_992.0 {
                9_007_199_254_740_993_i64
            } else {
                floored as i64 + 1
            };
            connection
                .execute(
                    "UPDATE object_store SET key_generator_current =
                        max(key_generator_current, ?1)
                     WHERE id = ?2",
                    params![candidate, store_row.id],
                )
                .map_err(|error| format!("failed to update key generator: {error}"))?;
        }
    }
    Ok(())
}

pub(crate) fn insert_index_records(
    connection: &Connection,
    store_row_id: i64,
    record_id: i64,
    primary_key: &[u8],
    value: &SerializedRecord,
) -> Result<(), String> {
    let mut statement = connection
        .prepare(
            "SELECT id, name, key_path, is_unique, multi_entry FROM idb_index
             WHERE object_store_id = ?1",
        )
        .map_err(|error| format!("failed to read indexes: {error}"))?;
    let rows = statement
        .query_map(params![store_row_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                IdbIndexSchema {
                    name: name_from_blob(&row.get::<_, Vec<u8>>(1)?),
                    key_path: key_path_from_sql(row.get::<_, Option<String>>(2)?),
                    unique: row.get::<_, i64>(3)? != 0,
                    multi_entry: row.get::<_, i64>(4)? != 0,
                },
            ))
        })
        .map_err(|error| format!("failed to query indexes: {error}"))?;
    let indexes = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("failed to read index rows: {error}"))?;
    for (index_id, index) in indexes {
        for index_key in index_keys_for_record(&index, value) {
            if let Err(error) = connection.execute(
                "INSERT INTO index_record
                    (index_id, key, primary_key, record_id, is_unique)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    index_id,
                    encode_key(&index_key),
                    primary_key,
                    record_id,
                    i64::from(index.unique)
                ],
            ) {
                return if index.unique {
                    Err(String::from("ConstraintError"))
                } else {
                    Err(format!("failed to insert index record: {error}"))
                };
            }
        }
    }
    Ok(())
}

pub(crate) fn store_record(
    connection: &Connection,
    store_row: &StoreRow,
    key: &IdbKey,
    value: &SerializedRecord,
    no_overwrite: bool,
) -> Result<(), String> {
    let key_blob = encode_key(key);
    if no_overwrite {
        let exists: Option<i64> = connection
            .query_row(
                "SELECT 1 FROM record WHERE object_store_id = ?1 AND key = ?2",
                params![store_row.id, key_blob],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| format!("failed to check existing record: {error}"))?;
        if exists.is_some() {
            return Err(String::from("ConstraintError"));
        }
    }
    connection
        .execute(
            "DELETE FROM record WHERE object_store_id = ?1 AND key = ?2",
            params![store_row.id, key_blob],
        )
        .map_err(|error| format!("failed to delete existing record: {error}"))?;
    let value_blob = encode_value(value)?;
    connection
        .execute(
            "INSERT INTO record (object_store_id, key, value) VALUES (?1, ?2, ?3)",
            params![store_row.id, key_blob, value_blob],
        )
        .map_err(|error| format!("failed to insert record: {error}"))?;
    let record_id: i64 = connection
        .query_row(
            "SELECT id FROM record WHERE object_store_id = ?1 AND key = ?2",
            params![store_row.id, key_blob],
            |row| row.get(0),
        )
        .map_err(|error| format!("failed to read inserted record: {error}"))?;
    insert_index_records(connection, store_row.id, record_id, &key_blob, value)
}

pub(crate) fn delete_record(
    connection: &Connection,
    store_row: &StoreRow,
    key: &IdbKey,
) -> Result<(), String> {
    connection
        .execute(
            "DELETE FROM record WHERE object_store_id = ?1 AND key = ?2",
            params![store_row.id, encode_key(key)],
        )
        .map_err(|error| format!("failed to delete record: {error}"))?;
    Ok(())
}

/// One record of an object store (<https://w3c.github.io/IndexedDB/#object-store-construct>).
pub(crate) struct RecordRow {
    /// The record's key.
    pub key: IdbKey,

    /// The record's serialized value.
    pub value: SerializedRecord,
}

fn encode_optional_key(key: &Option<IdbKey>) -> Option<Vec<u8>> {
    key.as_ref().map(encode_key)
}

pub(crate) fn get_record(
    connection: &Connection,
    store_row: &StoreRow,
    range: &IdbKeyRange,
) -> Result<Option<RecordRow>, String> {
    let lower = encode_optional_key(&range.lower);
    let upper = encode_optional_key(&range.upper);
    let lower_operator = if range.lower_open { ">" } else { ">=" };
    let upper_operator = if range.upper_open { "<" } else { "<=" };
    let mut sql = String::from("SELECT key, value FROM record WHERE object_store_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(store_row.id)];
    if let Some(lower) = lower {
        sql.push_str(&format!(" AND key {lower_operator} ?"));
        values.push(Box::new(lower));
    }
    if let Some(upper) = upper {
        sql.push_str(&format!(" AND key {upper_operator} ?"));
        values.push(Box::new(upper));
    }
    sql.push_str(" ORDER BY key LIMIT 1");
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let row = connection
        .query_row(&sql, params.as_slice(), |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .optional()
        .map_err(|error| format!("failed to read record: {error}"))?;
    match row {
        Some((key, value)) => Ok(Some(RecordRow {
            key: decode_key(&key)?,
            value: decode_value(&value)?,
        })),
        None => Ok(None),
    }
}

pub(crate) fn get_store_records(
    connection: &Connection,
    store_row: &StoreRow,
    range: Option<&IdbKeyRange>,
    count: Option<u64>,
    direction: IdbCursorDirection,
) -> Result<Vec<RecordRow>, String> {
    let descending = matches!(
        direction,
        IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
    );
    let count = count.filter(|count| *count != 0);
    let mut sql = String::from("SELECT key, value FROM record WHERE object_store_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(store_row.id)];
    if let Some(range) = range {
        if let Some(lower) = encode_optional_key(&range.lower) {
            let operator = if range.lower_open { ">" } else { ">=" };
            sql.push_str(&format!(" AND key {operator} ?"));
            values.push(Box::new(lower));
        }
        if let Some(upper) = encode_optional_key(&range.upper) {
            let operator = if range.upper_open { "<" } else { "<=" };
            sql.push_str(&format!(" AND key {operator} ?"));
            values.push(Box::new(upper));
        }
    }
    if descending {
        sql.push_str(" ORDER BY key DESC");
    } else {
        sql.push_str(" ORDER BY key");
    }
    if let Some(count) = count {
        sql.push_str(&format!(" LIMIT {}", count));
    }
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("failed to prepare record query: {error}"))?;
    let rows = statement
        .query_map(params.as_slice(), |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .map_err(|error| format!("failed to query records: {error}"))?;
    let mut records = Vec::new();
    for row in rows {
        let (key, value) = row.map_err(|error| format!("failed to read record: {error}"))?;
        records.push(RecordRow {
            key: decode_key(&key)?,
            value: decode_value(&value)?,
        });
    }
    Ok(records)
}

pub(crate) fn delete_records_in_range(
    connection: &Connection,
    store_row: &StoreRow,
    range: &IdbKeyRange,
) -> Result<(), String> {
    let lower = encode_optional_key(&range.lower);
    let upper = encode_optional_key(&range.upper);
    let mut sql = String::from("DELETE FROM record WHERE object_store_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(store_row.id)];
    if let Some(lower) = lower {
        let operator = if range.lower_open { ">" } else { ">=" };
        sql.push_str(&format!(" AND key {operator} ?"));
        values.push(Box::new(lower));
    }
    if let Some(upper) = upper {
        let operator = if range.upper_open { "<" } else { "<=" };
        sql.push_str(&format!(" AND key {operator} ?"));
        values.push(Box::new(upper));
    }
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    connection
        .execute(&sql, params.as_slice())
        .map_err(|error| format!("failed to delete records: {error}"))?;
    Ok(())
}

pub(crate) fn clear_records(connection: &Connection, store_row: &StoreRow) -> Result<(), String> {
    connection
        .execute(
            "DELETE FROM record WHERE object_store_id = ?1",
            params![store_row.id],
        )
        .map_err(|error| format!("failed to clear object store: {error}"))?;
    Ok(())
}

pub(crate) fn count_records(
    connection: &Connection,
    store_row: &StoreRow,
    range: Option<&IdbKeyRange>,
) -> Result<u64, String> {
    let mut sql = String::from("SELECT count(*) FROM record WHERE object_store_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(store_row.id)];
    if let Some(range) = range {
        if let Some(lower) = encode_optional_key(&range.lower) {
            let operator = if range.lower_open { ">" } else { ">=" };
            sql.push_str(&format!(" AND key {operator} ?"));
            values.push(Box::new(lower));
        }
        if let Some(upper) = encode_optional_key(&range.upper) {
            let operator = if range.upper_open { "<" } else { "<=" };
            sql.push_str(&format!(" AND key {operator} ?"));
            values.push(Box::new(upper));
        }
    }
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let count: i64 = connection
        .query_row(&sql, params.as_slice(), |row| row.get(0))
        .map_err(|error| format!("failed to count records: {error}"))?;
    Ok(count.max(0) as u64)
}

/// One record of an index and its referenced object store record (<https://w3c.github.io/IndexedDB/#index-construct>).
pub(crate) struct IndexRow {
    /// The index's key.
    pub key: IdbKey,

    /// The referenced object store record's key.
    pub primary_key: IdbKey,

    /// The referenced object store record's serialized value.
    pub value: SerializedRecord,
}

pub(crate) fn load_index_id(
    connection: &Connection,
    store_row_id: i64,
    index_name: &IdbName,
) -> Result<Option<i64>, String> {
    connection
        .query_row(
            "SELECT id FROM idb_index WHERE object_store_id = ?1 AND name = ?2",
            params![store_row_id, name_blob(index_name)],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| format!("failed to read index: {error}"))
}

pub(crate) fn index_first(
    connection: &Connection,
    index_id: i64,
    range: &IdbKeyRange,
    descending: bool,
) -> Result<Option<IndexRow>, String> {
    let lower = encode_optional_key(&range.lower);
    let upper = encode_optional_key(&range.upper);
    let lower_operator = if range.lower_open { ">" } else { ">=" };
    let upper_operator = if range.upper_open { "<" } else { "<=" };
    let mut sql = String::from(
        "SELECT ir.key, ir.primary_key, r.value
         FROM index_record ir JOIN record r ON r.id = ir.record_id
         WHERE ir.index_id = ?1",
    );
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(index_id)];
    if let Some(lower) = lower {
        sql.push_str(&format!(" AND ir.key {lower_operator} ?"));
        values.push(Box::new(lower));
    }
    if let Some(upper) = upper {
        sql.push_str(&format!(" AND ir.key {upper_operator} ?"));
        values.push(Box::new(upper));
    }
    if descending {
        sql.push_str(" ORDER BY ir.key DESC, ir.primary_key DESC LIMIT 1");
    } else {
        sql.push_str(" ORDER BY ir.key, ir.primary_key LIMIT 1");
    }
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let row = connection
        .query_row(&sql, params.as_slice(), |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .optional()
        .map_err(|error| format!("failed to read index record: {error}"))?;
    match row {
        Some((key, primary, value)) => Ok(Some(IndexRow {
            key: decode_key(&key)?,
            primary_key: decode_key(&primary)?,
            value: decode_value(&value)?,
        })),
        None => Ok(None),
    }
}

pub(crate) fn index_records(
    connection: &Connection,
    index_id: i64,
    range: Option<&IdbKeyRange>,
    count: Option<u64>,
    direction: IdbCursorDirection,
) -> Result<Vec<IndexRow>, String> {
    let unique = matches!(
        direction,
        IdbCursorDirection::NextUnique | IdbCursorDirection::PrevUnique
    );
    let descending = matches!(
        direction,
        IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
    );
    let count = count.filter(|count| *count != 0);
    let mut sql = String::from(
        "SELECT ir.key, ir.primary_key, r.value
         FROM index_record ir JOIN record r ON r.id = ir.record_id
         WHERE ir.index_id = ?1",
    );
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(index_id)];
    if let Some(range) = range {
        if let Some(lower) = encode_optional_key(&range.lower) {
            let operator = if range.lower_open { ">" } else { ">=" };
            sql.push_str(&format!(" AND ir.key {operator} ?"));
            values.push(Box::new(lower));
        }
        if let Some(upper) = encode_optional_key(&range.upper) {
            let operator = if range.upper_open { "<" } else { "<=" };
            sql.push_str(&format!(" AND ir.key {operator} ?"));
            values.push(Box::new(upper));
        }
    }
    sql.push_str(" ORDER BY ir.key, ir.primary_key");
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("failed to prepare index query: {error}"))?;
    let rows = statement
        .query_map(params.as_slice(), |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(|error| format!("failed to query index records: {error}"))?;
    let mut records = Vec::new();
    let mut last_index_key: Option<IdbKey> = None;
    for row in rows {
        let (key, primary, value) =
            row.map_err(|error| format!("failed to read index record: {error}"))?;
        let key = decode_key(&key)?;
        if unique
            && last_index_key
                .as_ref()
                .is_some_and(|last| compare_keys(last, &key) == Ordering::Equal)
        {
            continue;
        }
        let primary_key = decode_key(&primary)?;
        let value = decode_value(&value)?;
        if unique {
            last_index_key = Some(key.clone());
        }
        records.push(IndexRow {
            key,
            primary_key,
            value,
        });
    }
    if descending {
        records.reverse();
    }
    if let Some(count) = count {
        records.truncate(count as usize);
    }
    Ok(records)
}

pub(crate) fn index_count(
    connection: &Connection,
    index_id: i64,
    range: Option<&IdbKeyRange>,
) -> Result<u64, String> {
    let mut sql = String::from("SELECT count(*) FROM index_record ir WHERE ir.index_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(index_id)];
    if let Some(range) = range {
        if let Some(lower) = encode_optional_key(&range.lower) {
            let operator = if range.lower_open { ">" } else { ">=" };
            sql.push_str(&format!(" AND ir.key {operator} ?"));
            values.push(Box::new(lower));
        }
        if let Some(upper) = encode_optional_key(&range.upper) {
            let operator = if range.upper_open { "<" } else { "<=" };
            sql.push_str(&format!(" AND ir.key {operator} ?"));
            values.push(Box::new(upper));
        }
    }
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let count: i64 = connection
        .query_row(&sql, params.as_slice(), |row| row.get(0))
        .map_err(|error| format!("failed to count index records: {error}"))?;
    Ok(count.max(0) as u64)
}

/// The cursor position an index lookup resumes from (<https://w3c.github.io/IndexedDB/#cursor-position>).
pub(crate) enum IndexCursorPosition<'a> {
    After(&'a IdbKey, &'a IdbKey),

    KeyExclusive(&'a IdbKey),

    KeyInclusive(&'a IdbKey),

    PairInclusive(&'a IdbKey, &'a IdbKey),
}

pub(crate) fn index_cursor_next(
    connection: &Connection,
    index_id: i64,
    range: Option<&IdbKeyRange>,
    direction: IdbCursorDirection,
    position: Option<IndexCursorPosition<'_>>,
    skip: u64,
) -> Result<Option<IndexRow>, String> {
    let descending = matches!(
        direction,
        IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
    );
    let unique = matches!(
        direction,
        IdbCursorDirection::NextUnique | IdbCursorDirection::PrevUnique
    );
    let mut conditions = String::from(" WHERE ir.index_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(index_id)];
    if let Some(range) = range {
        if let Some(lower) = encode_optional_key(&range.lower) {
            let operator = if range.lower_open { ">" } else { ">=" };
            conditions.push_str(&format!(" AND ir.key {operator} ?"));
            values.push(Box::new(lower));
        }
        if let Some(upper) = encode_optional_key(&range.upper) {
            let operator = if range.upper_open { "<" } else { "<=" };
            conditions.push_str(&format!(" AND ir.key {operator} ?"));
            values.push(Box::new(upper));
        }
    }
    if let Some(position) = position {
        match position {
            IndexCursorPosition::KeyExclusive(key) => {
                let key_blob = encode_key(key);
                if descending {
                    conditions.push_str(" AND ir.key < ?");
                } else {
                    conditions.push_str(" AND ir.key > ?");
                }
                values.push(Box::new(key_blob));
            }
            IndexCursorPosition::KeyInclusive(key) => {
                let key_blob = encode_key(key);
                if descending {
                    conditions.push_str(" AND ir.key <= ?");
                } else {
                    conditions.push_str(" AND ir.key >= ?");
                }
                values.push(Box::new(key_blob));
            }
            IndexCursorPosition::After(key, primary) => {
                let key_blob = encode_key(key);
                let primary_blob = encode_key(primary);
                if descending {
                    conditions.push_str(" AND (ir.key < ? OR (ir.key = ? AND ir.primary_key < ?))");
                } else {
                    conditions.push_str(" AND (ir.key > ? OR (ir.key = ? AND ir.primary_key > ?))");
                }
                values.push(Box::new(key_blob.clone()));
                values.push(Box::new(key_blob));
                values.push(Box::new(primary_blob));
            }
            IndexCursorPosition::PairInclusive(key, primary) => {
                let key_blob = encode_key(key);
                let primary_blob = encode_key(primary);
                if descending {
                    conditions
                        .push_str(" AND (ir.key < ? OR (ir.key = ? AND ir.primary_key <= ?))");
                } else {
                    conditions
                        .push_str(" AND (ir.key > ? OR (ir.key = ? AND ir.primary_key >= ?))");
                }
                values.push(Box::new(key_blob.clone()));
                values.push(Box::new(key_blob));
                values.push(Box::new(primary_blob));
            }
        }
    }
    let sql = if unique {
        let order = if descending {
            "key DESC, primary_key"
        } else {
            "key, primary_key"
        };
        format!(
            "SELECT key, primary_key, value FROM (
                 SELECT ir.key AS key, ir.primary_key AS primary_key, r.value AS value,
                        ROW_NUMBER() OVER (
                            PARTITION BY ir.key ORDER BY ir.primary_key
                        ) AS duplicate_rank
                 FROM index_record ir JOIN record r ON r.id = ir.record_id
                 {conditions}
             ) WHERE duplicate_rank = 1 ORDER BY {order} LIMIT 1 OFFSET {skip}"
        )
    } else {
        let order = if descending {
            "ir.key DESC, ir.primary_key DESC"
        } else {
            "ir.key, ir.primary_key"
        };
        format!(
            "SELECT ir.key, ir.primary_key, r.value
             FROM index_record ir JOIN record r ON r.id = ir.record_id
             {conditions} ORDER BY {order} LIMIT 1 OFFSET {skip}"
        )
    };
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("failed to prepare index cursor query: {error}"))?;
    let mut rows = statement
        .query_map(params.as_slice(), |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
            ))
        })
        .map_err(|error| format!("failed to query index cursor: {error}"))?;
    if let Some(row) = rows.next() {
        let (key, primary, value) =
            row.map_err(|error| format!("failed to read index cursor row: {error}"))?;
        return Ok(Some(IndexRow {
            key: decode_key(&key)?,
            primary_key: decode_key(&primary)?,
            value: decode_value(&value)?,
        }));
    }
    Ok(None)
}

pub(crate) fn store_cursor_next(
    connection: &Connection,
    store_row: &StoreRow,
    range: Option<&IdbKeyRange>,
    direction: IdbCursorDirection,
    position: Option<(&IdbKey, bool)>,
    skip: u64,
) -> Result<Option<RecordRow>, String> {
    let descending = matches!(
        direction,
        IdbCursorDirection::Prev | IdbCursorDirection::PrevUnique
    );
    let mut sql = String::from("SELECT key, value FROM record WHERE object_store_id = ?1");
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(store_row.id)];
    if let Some(range) = range {
        if let Some(lower) = encode_optional_key(&range.lower) {
            let operator = if range.lower_open { ">" } else { ">=" };
            sql.push_str(&format!(" AND key {operator} ?"));
            values.push(Box::new(lower));
        }
        if let Some(upper) = encode_optional_key(&range.upper) {
            let operator = if range.upper_open { "<" } else { "<=" };
            sql.push_str(&format!(" AND key {operator} ?"));
            values.push(Box::new(upper));
        }
    }
    if let Some((position, inclusive)) = position {
        let operator = match (descending, inclusive) {
            (false, false) => ">",
            (false, true) => ">=",
            (true, false) => "<",
            (true, true) => "<=",
        };
        sql.push_str(&format!(" AND key {operator} ?"));
        values.push(Box::new(encode_key(position)));
    }
    if descending {
        sql.push_str(" ORDER BY key DESC");
    } else {
        sql.push_str(" ORDER BY key");
    }
    sql.push_str(&format!(" LIMIT 1 OFFSET {skip}"));
    let params: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| format!("failed to prepare cursor query: {error}"))?;
    let mut rows = statement
        .query_map(params.as_slice(), |row| {
            Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
        })
        .map_err(|error| format!("failed to query cursor: {error}"))?;
    if let Some(row) = rows.next() {
        let (key, value) = row.map_err(|error| format!("failed to read cursor row: {error}"))?;
        return Ok(Some(RecordRow {
            key: decode_key(&key)?,
            value: decode_value(&value)?,
        }));
    }
    Ok(None)
}
