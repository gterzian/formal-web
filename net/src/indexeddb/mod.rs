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

/// The default storage root: a temporary folder (on macOS as elsewhere).
pub(crate) fn default_storage_root() -> PathBuf {
    std::env::temp_dir().join(format!("formal-web-indexeddb-{}", std::process::id()))
}
