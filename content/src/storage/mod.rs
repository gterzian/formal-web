//! <https://storage.spec.whatwg.org/>

mod manager;

pub(crate) use manager::StorageManager;

use ipc_messages::origin::Origin;

use crate::html::GlobalScope;

/// <https://storage.spec.whatwg.org/#obtain-a-storage-key-for-non-storage-purposes>
pub(crate) fn obtain_a_storage_key_for_non_storage_purposes(
    global_scope: &GlobalScope,
) -> Option<Origin> {
    // Step 1: Let origin be environment’s origin if environment is an environment settings object; otherwise environment’s creation URL’s origin.
    let origin = global_scope.origin()?;
    // Step 2: Return a tuple consisting of origin.
    Some(origin)
}

/// <https://storage.spec.whatwg.org/#obtain-a-storage-key>
pub(crate) fn obtain_a_storage_key(global_scope: &GlobalScope) -> Option<String> {
    // Step 1: Let key be the result of running obtain a storage key for non-storage purposes with environment.
    let key = obtain_a_storage_key_for_non_storage_purposes(global_scope)?;
    // Step 2: If key’s origin is an opaque origin, then return failure.
    if key.is_opaque() {
        // Note: A non-sandboxed file: document and its about:srcdoc children use a
        // stable key derived from the file URL so local pages can use IndexedDB;
        // sandboxed file: documents and all other opaque origins fail.
        return global_scope.file_storage_key();
    }
    // Step 3: If the user has disabled storage, then return failure.
    // Note: Storage is enabled for every realm in this implementation.
    // Step 4: Return key.
    Some(key.partition_key())
}
