//! <https://storage.spec.whatwg.org/#storagemanager> and
//! <https://fs.spec.whatwg.org/#dom-storagemanager-getdirectory>

use ipc_messages::filesystem::FileSystemRequest;
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::filesystem::realm::{PromiseKind, start_file_system_call};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event_with_environment;

type JsObject = <Types as JsTypes>::JsObject;

/// <https://storage.spec.whatwg.org/#storagemanager>
#[gc_struct]
pub(crate) struct StorageManager {}

impl StorageManager {
    pub(crate) fn new() -> Self {
        Self {}
    }

    /// <https://fs.spec.whatwg.org/#dom-storagemanager-getdirectory>
    pub(crate) fn get_directory(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let environment be the current settings object.
        // Step 2: Let map be the result of running obtain a local storage bottle map with environment and "fileSystem". If this returns failure, return a promise rejected with a "SecurityError" DOMException.
        // Step 3: If map["root"] does not exist:
        // Step 3.1: Let dir be a new directory entry whose query access and request access algorithms always return a file system access result with a permission state of "granted" and with an error name of the empty string.
        // Step 3.2: Set dir’s name to the empty string.
        // Step 3.3: Set dir’s children to an empty set.
        // Step 3.4: Set map["root"] to dir.
        // Step 4: Let root be an implementation-defined opaque string.
        // Step 5: Let path be « the empty string ».
        // Step 6: Let handle be the result of creating a new FileSystemDirectoryHandle given root and path in the current realm.
        // Step 7: Assert: locating an entry given handle’s locator returns a directory entry that is the same entry as map["root"].
        // Step 8: Return a promise resolved with handle.
        // Note: formal-web lacks bottle maps, so the storage key alone identifies the directory; the root entry and locator are created in the network process on the file system queue, and the storage task resolves the promise with the handle.
        log_tla_event_with_environment(ec, "FileSystem", "StorageManagerGetDirectory", Vec::new());
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::GetDirectory {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
            }
        })
    }
}
