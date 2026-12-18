//! <https://w3c.github.io/IndexedDB/>

pub(crate) mod cursor;
pub(crate) mod database;
pub(crate) mod events;
pub(crate) mod factory;
pub(crate) mod index;
pub(crate) mod key;
pub(crate) mod key_path;
pub(crate) mod key_range;
pub(crate) mod name_list;
pub(crate) mod object_store;
pub(crate) mod realm;
pub(crate) mod record;
pub(crate) mod request;
pub(crate) mod tasks;
pub(crate) mod transaction;
pub(crate) mod version_change_event;

pub(crate) use cursor::{IdbCursor, IdbCursorWithValue};
pub(crate) use database::IdbDatabase;
pub(crate) use factory::IdbFactory;
pub(crate) use index::IdbIndex;
pub(crate) use key_range::IdbKeyRange;
pub(crate) use object_store::IdbObjectStore;
pub(crate) use record::IdbRecord;
pub(crate) use request::{IdbOpenDBRequest, IdbRequest};
pub(crate) use tasks::{
    cleanup_indexed_db_transactions, handle_indexed_db_task, queue_a_database_task,
};
pub(crate) use transaction::IdbTransaction;
pub(crate) use version_change_event::IdbVersionChangeEvent;
