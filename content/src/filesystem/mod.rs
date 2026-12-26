//! <https://fs.spec.whatwg.org/>

pub(crate) mod handle;
pub(crate) mod realm;
pub(crate) mod sync_access_handle;
pub(crate) mod tasks;
pub(crate) mod writable;

pub(crate) use handle::FileSystemHandle;
pub(crate) use handle::{FileSystemDirectoryHandle, FileSystemFileHandle};
pub(crate) use sync_access_handle::FileSystemSyncAccessHandle;
pub(crate) use tasks::handle_file_system_task;
pub(crate) use writable::FileSystemWritableFileStream;
