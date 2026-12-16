//! <https://storage.spec.whatwg.org/>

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
    if key.is_opaque()
        && !global_scope
            .creation_url()
            .map(|url| {
                url.scheme() == "file" || (url.scheme() == "about" && url.path() == "srcdoc")
            })
            .unwrap_or(false)
    {
        // Note: A file: document and its about:srcdoc children are allowed to give an opaque origin a storage key so local verification pages can use IndexedDB; other opaque origins return failure.
        return None;
    }
    // Step 3: If the user has disabled storage, then return failure.
    // Note: Storage is enabled for every realm in this implementation.
    // Step 4: Return key.
    Some(key.partition_key())
}
