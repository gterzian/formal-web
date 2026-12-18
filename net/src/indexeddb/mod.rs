//! Indexed Database operations in the network process.
//!
//! <https://w3c.github.io/IndexedDB/>

mod key;
mod manager;
mod operations;
mod pool;
mod storage;

pub(crate) use manager::IndexedDbHandle;

use std::path::PathBuf;

/// The storage root fallback when the net process is not given
/// `--storage-dir`: a temporary folder.
pub(crate) fn default_storage_root() -> PathBuf {
    std::env::temp_dir().join(format!("formal-web-indexeddb-{}", std::process::id()))
}
