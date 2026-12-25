//! <https://fs.spec.whatwg.org/#api-filesystemhandle>

use ipc_messages::filesystem::{FileSystemRequest, SignedLocator};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::filesystem::realm::{PromiseKind, start_file_system_call, trace_file_system_event};
use crate::js::Types;

type JsObject = <Types as JsTypes>::JsObject;

/// <https://fs.spec.whatwg.org/#filesystemhandle>
#[gc_struct]
pub(crate) struct FileSystemHandle {
    /// <https://fs.spec.whatwg.org/#filesystemhandle-locator>
    #[ignore_trace]
    pub(crate) locator: SignedLocator,
}

/// <https://fs.spec.whatwg.org/#filesystemfilehandle>
#[gc_struct]
pub(crate) struct FileSystemFileHandle {
    pub(crate) handle: FileSystemHandle,
}

/// <https://fs.spec.whatwg.org/#filesystemdirectoryhandle>
#[gc_struct]
pub(crate) struct FileSystemDirectoryHandle {
    pub(crate) handle: FileSystemHandle,
}

impl FileSystemHandle {
    /// <https://fs.spec.whatwg.org/#dom-filesystemhandle-kind>
    pub(crate) fn kind(&self) -> String {
        // The kind getter steps are to return this’s locator’s kind.
        self.locator.kind().as_str().to_owned()
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemhandle-name>
    pub(crate) fn name(&self) -> String {
        // The name getter steps are to return the last item (a string) of
        // this’s locator’s path.
        self.locator.name()
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemhandle-issameentry>
    pub(crate) fn is_same_entry(
        &self,
        other: SignedLocator,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let realm be this’s relevant Realm.
        // Step 2: Let p be a new promise in realm.
        // Step 3: Enqueue the following steps to the file system queue:
        // Step 3.1: If this’s locator is the same locator as other’s locator, resolve p with true.
        // Step 3.2: Otherwise resolve p with false.
        // Step 4: Return p.
        let first = self.locator.clone();
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::IsSameEntry {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                first,
                second: other,
            }
        })
    }
}

impl FileSystemFileHandle {
    /// <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile>
    pub(crate) fn get_file(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let result be a new promise.
        // Step 2: Let locator be this’s locator.
        // Step 3: Let global be this’s relevant global object.
        // Step 4: Enqueue the following steps to the file system queue.
        // Step 5: Return result.
        let locator = self.handle.locator.clone();
        trace_file_system_event(ec, "FileSystemFileHandleGetFile", vec![locator.name()]);
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::GetFile {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                locator,
            }
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createwritable>
    pub(crate) fn create_writable(
        &self,
        keep_existing_data: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let result be a new promise.
        // Step 2: Let locator be this’s locator.
        // Step 3: Let realm be this’s relevant Realm.
        // Step 4: Let global be this’s relevant global object.
        // Step 5: Enqueue the following steps to the file system queue:
        // Step 6: Return result.
        let locator = self.handle.locator.clone();
        trace_file_system_event(
            ec,
            "FileSystemFileHandleCreateWritable",
            vec![locator.name(), keep_existing_data.to_string()],
        );
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::CreateWritable {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                locator,
                keep_existing_data,
            }
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createsyncaccesshandle>
    pub(crate) fn create_sync_access_handle(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let result be a new promise.
        // Step 2: Let locator be this’s locator.
        // Step 3: Let realm be this’s relevant Realm.
        // Step 4: Let global be this’s relevant global object.
        // Step 5: Let isInABucketFileSystem be true if this is in a bucket file system; otherwise false.
        // Step 6: Enqueue the following steps to the file system queue.
        // Step 7: Return result.
        let locator = self.handle.locator.clone();
        trace_file_system_event(
            ec,
            "FileSystemFileHandleCreateSyncAccessHandle",
            vec![locator.name()],
        );
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::CreateSyncAccessHandle {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                locator,
            }
        })
    }
}

impl FileSystemDirectoryHandle {
    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle>
    pub(crate) fn get_file_handle(
        &self,
        name: String,
        create: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let result be a new promise.
        // Step 2: Let realm be this’s relevant Realm.
        // Step 3: Let locator be this’s locator.
        // Step 4: Let global be this’s relevant global object.
        // Step 5: Enqueue the following steps to the file system queue.
        // Step 6: Return result.
        let locator = self.handle.locator.clone();
        trace_file_system_event(
            ec,
            "FileSystemDirectoryHandleGetFileHandle",
            vec![name.clone(), create.to_string()],
        );
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::GetFileHandle {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                locator,
                name,
                create,
            }
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getdirectoryhandle>
    pub(crate) fn get_directory_handle(
        &self,
        name: String,
        create: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let result be a new promise.
        // Step 2: Let realm be this’s relevant Realm.
        // Step 3: Let locator be this’s locator.
        // Step 4: Let global be this’s relevant global object.
        // Step 5: Enqueue the following steps to the file system queue.
        // Step 6: Return result.
        let locator = self.handle.locator.clone();
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::GetDirectoryHandle {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                locator,
                name,
                create,
            }
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry>
    pub(crate) fn remove_entry(
        &self,
        name: String,
        recursive: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: Let result be a new promise.
        // Step 2: Let locator be this’s locator.
        // Step 3: Let global be this’s relevant global object.
        // Step 4: Enqueue the following steps to the file system queue.
        // Step 5: Return result.
        let locator = self.handle.locator.clone();
        trace_file_system_event(
            ec,
            "FileSystemDirectoryHandleRemoveEntry",
            vec![name.clone()],
        );
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::RemoveEntry {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                locator,
                name,
                recursive,
            }
        })
    }

    /// <https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-resolve>
    pub(crate) fn resolve(
        &self,
        possible_descendant: SignedLocator,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // The resolve(possibleDescendant) method steps are to return the result
        // of resolving possibleDescendant’s locator relative to this’s locator.
        let root = self.handle.locator.clone();
        start_file_system_call(ec, PromiseKind::Value, |info, call| {
            FileSystemRequest::ResolveEntry {
                reply: info.reply.clone(),
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key.clone(),
                root,
                child: possible_descendant,
            }
        })
    }

    pub(crate) fn next_iteration_entry(
        &self,
        past_results: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
        kind: PromiseKind,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        let locator = self.handle.locator.clone();
        crate::filesystem::realm::start_iteration_call(ec, kind, past_results, locator)
    }
}

#[gc_struct]
pub(crate) struct DirectoryIteratorState {
    #[ignore_trace]
    kind: PromiseKind,
    #[ignore_trace]
    past_results: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
}

impl crate::webidl::AsyncValueIterable for FileSystemDirectoryHandle {
    type State = DirectoryIteratorState;

    fn create_async_iterator_state(
        &self,
        args: &[<Types as JsTypes>::JsValue],
        _ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self::State, Types> {
        let kind = args
            .first()
            .and_then(Types::value_as_number)
            .map(|value| match value as u32 {
                1 => PromiseKind::IterationKeys,
                2 => PromiseKind::IterationValues,
                _ => PromiseKind::IterationEntries,
            })
            .unwrap_or(PromiseKind::IterationEntries);
        Ok(DirectoryIteratorState {
            kind,
            past_results: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
        })
    }

    fn get_next_iteration_result(
        &self,
        state: &Self::State,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        self.next_iteration_entry(state.past_results.clone(), state.kind, ec)
    }
}

/// <https://fs.spec.whatwg.org/#api-filesystemdirectoryhandle-asynciterable>
pub(crate) fn directory_iterator_value(
    this: &<Types as JsTypes>::JsValue,
    kind: f64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    let handle = handle_from_js_value(this, ec)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemDirectoryHandle"))?;
    let directory = match handle {
        DirectoryOrFile::Directory(directory) => directory,
        DirectoryOrFile::File(_) => {
            return Err(ec.new_type_error("receiver is not a FileSystemDirectoryHandle"));
        }
    };
    let kind_value = ec.value_from_number(kind);
    crate::webidl::create_value_async_iterator(directory, &[kind_value], ec)
}

pub(crate) enum DirectoryOrFile {
    File(FileSystemFileHandle),
    Directory(FileSystemDirectoryHandle),
}

pub(crate) fn handle_from_js_value(
    this: &<Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<DirectoryOrFile> {
    let object = Types::value_as_object(this)?;
    ec.with_object_any(&object).and_then(|data| {
        data.downcast_ref::<FileSystemFileHandle>()
            .cloned()
            .map(DirectoryOrFile::File)
            .or_else(|| {
                data.downcast_ref::<FileSystemDirectoryHandle>()
                    .cloned()
                    .map(DirectoryOrFile::Directory)
            })
            .or_else(|| {
                data.downcast_ref::<FileSystemHandle>().map(|handle| {
                    DirectoryOrFile::File(FileSystemFileHandle {
                        handle: handle.clone(),
                    })
                })
            })
    })
}

pub(crate) fn locator_from_js_value(
    this: &<Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<SignedLocator> {
    match handle_from_js_value(this, ec)? {
        DirectoryOrFile::File(handle) => Some(handle.handle.locator),
        DirectoryOrFile::Directory(handle) => Some(handle.handle.locator),
    }
}
