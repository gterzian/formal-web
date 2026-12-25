//! Script-object state and IPC for the File System Standard and File API.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::content::EventLoopId;
use ipc_messages::filesystem::{
    FileSystemError, FileSystemReplyTarget, FileSystemRequest, SignedLocator,
};
use ipc_messages::network::Request as NetworkRequest;
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, PromiseResolvers, gc_struct};
use uuid::Uuid;

use crate::filesystem::handle::{
    FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemHandle,
};
use crate::html::GlobalScope;
use crate::js::Types;
use crate::js::platform_objects::with_global_scope;
use crate::storage::obtain_a_storage_key;
use crate::streams::ReadableStream;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// How a settled bytes value is converted into a JavaScript value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromiseKind {
    Value,
    ArrayBuffer,
    Uint8Array,
    Text,
    IterationEntries,
    IterationKeys,
    IterationValues,
}

#[gc_struct]
pub(crate) enum FileSystemScriptObject {
    PendingPromise {
        id: u64,
        #[ignore_trace]
        kind: PromiseKind,
        resolvers: PromiseResolvers<Types>,
        #[ignore_trace]
        past_results: Option<Rc<RefCell<Vec<String>>>>,
    },
    Stream {
        id: u64,
        stream: ReadableStream,
    },
    FileReaderRead {
        call: u64,
        reader: crate::fileapi::FileReader,
        #[ignore_trace]
        generation: u64,
        #[ignore_trace]
        operation: crate::fileapi::filereader::FileReaderOperation,
        #[ignore_trace]
        media_type: String,
    },
}

pub(crate) enum PendingOperation {
    Promise {
        kind: PromiseKind,
        resolvers: PromiseResolvers<Types>,
        past_results: Option<Rc<RefCell<Vec<String>>>>,
    },
    FileReader {
        reader: crate::fileapi::FileReader,
        generation: u64,
        operation: crate::fileapi::filereader::FileReaderOperation,
        media_type: String,
    },
}

#[gc_struct]
pub(crate) struct FileSystemRealm {
    objects: GcCell<Vec<FileSystemScriptObject>>,
    #[ignore_trace]
    next_id: Rc<Cell<u64>>,
}

impl FileSystemRealm {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>) -> Self {
        Self {
            objects: gc_cell_new(Vec::new(), ec),
            next_id: Rc::new(Cell::new(1)),
        }
    }

    pub(crate) fn allocate_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    pub(crate) fn register_promise(
        &self,
        id: u64,
        kind: PromiseKind,
        resolvers: PromiseResolvers<Types>,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.objects
            .borrow_mut(ec)
            .push(FileSystemScriptObject::PendingPromise {
                id,
                kind,
                resolvers,
                past_results: None,
            });
    }

    pub(crate) fn register_iteration_promise(
        &self,
        id: u64,
        kind: PromiseKind,
        resolvers: PromiseResolvers<Types>,
        past_results: Rc<RefCell<Vec<String>>>,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.objects
            .borrow_mut(ec)
            .push(FileSystemScriptObject::PendingPromise {
                id,
                kind,
                resolvers,
                past_results: Some(past_results),
            });
    }

    pub(crate) fn take_promise(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<(PromiseKind, PromiseResolvers<Types>)> {
        let position = {
            let objects = self.objects.borrow(ec);
            objects.iter().position(|entry| {
                matches!(entry, FileSystemScriptObject::PendingPromise { id: entry_id, .. } if *entry_id == id)
            })?
        };
        let removed = self.objects.remove(position, ec);
        match removed {
            FileSystemScriptObject::PendingPromise {
                kind, resolvers, ..
            } => Some((kind, resolvers)),
            _ => None,
        }
    }

    pub(crate) fn register_stream(
        &self,
        id: u64,
        stream: ReadableStream,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.objects
            .borrow_mut(ec)
            .push(FileSystemScriptObject::Stream { id, stream });
    }

    pub(crate) fn find_stream(
        &self,
        id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<ReadableStream> {
        self.objects
            .get(ec)
            .into_iter()
            .find_map(|entry| match entry {
                FileSystemScriptObject::Stream {
                    id: entry_id,
                    stream,
                } if entry_id == id => Some(stream),
                _ => None,
            })
    }

    pub(crate) fn register_file_reader_read(
        &self,
        call: u64,
        reader: crate::fileapi::FileReader,
        generation: u64,
        operation: crate::fileapi::filereader::FileReaderOperation,
        media_type: String,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.objects
            .borrow_mut(ec)
            .push(FileSystemScriptObject::FileReaderRead {
                call,
                reader,
                generation,
                operation,
                media_type,
            });
    }

    pub(crate) fn take_pending(
        &self,
        call: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<PendingOperation> {
        let position = {
            let objects = self.objects.borrow(ec);
            objects.iter().position(|entry| match entry {
                FileSystemScriptObject::PendingPromise { id, .. } => *id == call,
                FileSystemScriptObject::FileReaderRead {
                    call: entry_call, ..
                } => *entry_call == call,
                _ => false,
            })?
        };
        let removed = self.objects.remove(position, ec);
        match removed {
            FileSystemScriptObject::PendingPromise {
                kind,
                resolvers,
                past_results,
                ..
            } => Some(PendingOperation::Promise {
                kind,
                resolvers,
                past_results,
            }),
            FileSystemScriptObject::FileReaderRead {
                reader,
                generation,
                operation,
                media_type,
                ..
            } => Some(PendingOperation::FileReader {
                reader,
                generation,
                operation,
                media_type,
            }),
            _ => None,
        }
    }
}

/// Emit a File System trace event for the environment of `global_scope`.
#[track_caller]
pub(crate) fn trace_file_system_environment_event(global_scope: &GlobalScope, event: &str) {
    if let (Some(sender), Some(environment)) = (
        global_scope.trace_sender(),
        global_scope.file_system_environment_id(),
    ) {
        verification::log_event(
            &sender,
            "FileSystem",
            "formal-web:content",
            event,
            vec![environment.to_string()],
        );
    }
}

/// Emit a File System trace event for `ec`'s realm, with the environment id
/// as the first event argument.
#[track_caller]
pub(crate) fn trace_file_system_event(
    ec: &mut dyn ExecutionContext<Types>,
    event: &str,
    args: Vec<String>,
) {
    let context = with_global_scope(ec, |global_scope, _ec| {
        Ok((
            global_scope.trace_sender(),
            global_scope.file_system_environment_id(),
        ))
    });
    let (sender, environment) = match context {
        Ok((Some(sender), Some(environment))) => (sender, environment),
        Ok(_) => return,
        Err(error) => {
            log::error!(
                "failed to read the realm for the file system trace event {event}: {}",
                error.display()
            );
            return;
        }
    };
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(environment.to_string());
    full_args.extend(args);
    verification::log_event(
        &sender,
        "FileSystem",
        "formal-web:content",
        event,
        full_args,
    );
}

/// A trace token for a chunk's bytes; the model only compares chunk values and
/// tracks their count, so a stable hash stands for the bytes.
pub(crate) fn file_system_value_token(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("v{hash:016x}")
}

pub(crate) struct FileSystemRealmInfo {
    pub(crate) reply: FileSystemReplyTarget,
    pub(crate) env: EventLoopId,
    pub(crate) content_process: Uuid,
    pub(crate) storage_key: String,
}

pub(crate) fn realm_storage_key(
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<String>, Types> {
    with_global_scope(ec, |global_scope, _ec| {
        Ok(obtain_a_storage_key(global_scope))
    })
}

pub(crate) fn file_system_realm_info(
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Result<FileSystemRealmInfo, FileSystemError>, Types> {
    let Some(storage_key) = realm_storage_key(ec)? else {
        return Ok(Err(FileSystemError::new(
            "SecurityError",
            "the origin is opaque",
        )));
    };
    let outcome = with_global_scope(ec, |global_scope, _ec| {
        let Some(command_sender) = global_scope.content_command_sender() else {
            return Ok(None);
        };
        let Some(document_id) = global_scope.document_id() else {
            return Ok(None);
        };
        let Some(env) = global_scope.file_system_environment_id() else {
            return Ok(None);
        };
        let Some(content_process) = global_scope.network_process_token() else {
            return Ok(None);
        };
        Ok(Some(FileSystemRealmInfo {
            reply: FileSystemReplyTarget {
                content_command_sender: command_sender,
                document_id,
            },
            env,
            content_process,
            storage_key: storage_key.clone(),
        }))
    })?;
    Ok(outcome
        .ok_or_else(|| FileSystemError::new("UnknownError", "the file system is unavailable")))
}

pub(crate) fn send_file_system_request(
    ec: &mut dyn ExecutionContext<Types>,
    request: FileSystemRequest,
) -> Completion<(), Types> {
    let sender = with_global_scope(ec, |global_scope, _ec| {
        Ok(global_scope.network_extension_sender())
    })?;
    let Some(sender) = sender else {
        return Err(dom_exception_named_value(
            "UnknownError",
            "the network process is unavailable",
            ec,
        ));
    };
    sender
        .send(NetworkRequest::FileSystem(request))
        .map_err(|error| dom_exception_named_value("UnknownError", &error.to_string(), ec))
}

pub(crate) fn with_file_system_realm<R>(
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&FileSystemRealm, &mut dyn ExecutionContext<Types>) -> Completion<R, Types>,
) -> Completion<R, Types> {
    with_global_scope(ec, |global_scope, ec| {
        let realm = global_scope.file_system_realm(ec);
        f(&realm, ec)
    })
}

pub(crate) fn error_value(
    error: &FileSystemError,
    ec: &mut dyn ExecutionContext<Types>,
) -> JsValue {
    if error.name == "TypeError" {
        ec.new_type_error(&error.message)
    } else {
        dom_exception_named_value(&error.name, &error.message, ec)
    }
}

pub(crate) fn make_handle_object(
    locator: SignedLocator,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    use crate::webidl::bindings::create_interface_instance;
    use ipc_messages::filesystem::FileSystemHandleKind;
    match locator.kind() {
        FileSystemHandleKind::File => {
            let handle = FileSystemFileHandle {
                handle: FileSystemHandle { locator },
            };
            let object = create_interface_instance::<Types, FileSystemFileHandle>(handle, ec)?;
            Ok(Types::value_from_object(object))
        }
        FileSystemHandleKind::Directory => {
            let handle = FileSystemDirectoryHandle {
                handle: FileSystemHandle { locator },
            };
            let object = create_interface_instance::<Types, FileSystemDirectoryHandle>(handle, ec)?;
            Ok(Types::value_from_object(object))
        }
    }
}

pub(crate) fn start_file_system_call(
    ec: &mut dyn ExecutionContext<Types>,
    kind: PromiseKind,
    build_request: impl FnOnce(&FileSystemRealmInfo, u64) -> FileSystemRequest,
) -> Completion<JsObject, Types> {
    let (promise_value, resolvers) = ec.new_promise_pending()?;
    let promise_object = Types::value_as_object(&promise_value)
        .ok_or_else(|| ec.new_type_error("new_promise_pending did not return an object"))?;
    let (call, realm) =
        with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
    realm.register_promise(call, kind, resolvers.clone(), ec);
    match file_system_realm_info(ec)? {
        Err(error) => {
            drop(realm.take_promise(call, ec));
            let reason = error_value(&error, ec);
            let undefined = ec.value_undefined();
            ec.call(&resolvers.reject, &undefined, &[reason])?;
        }
        Ok(info) => {
            let request = build_request(&info, call);
            if let Err(error) = send_file_system_request(ec, request) {
                drop(realm.take_promise(call, ec));
                let undefined = ec.value_undefined();
                ec.call(&resolvers.reject, &undefined, &[error])?;
            }
        }
    }
    Ok(promise_object)
}

pub(crate) fn start_iteration_call(
    ec: &mut dyn ExecutionContext<Types>,
    kind: PromiseKind,
    past_results: Rc<RefCell<Vec<String>>>,
    locator: SignedLocator,
) -> Completion<JsObject, Types> {
    let (promise_value, resolvers) = ec.new_promise_pending()?;
    let promise_object = Types::value_as_object(&promise_value)
        .ok_or_else(|| ec.new_type_error("new_promise_pending did not return an object"))?;
    let (call, realm) =
        with_file_system_realm(ec, |realm, _ec| Ok((realm.allocate_id(), realm.clone())))?;
    realm.register_iteration_promise(call, kind, resolvers.clone(), past_results.clone(), ec);
    match file_system_realm_info(ec)? {
        Err(error) => {
            drop(realm.take_promise(call, ec));
            let reason = error_value(&error, ec);
            let undefined = ec.value_undefined();
            ec.call(&resolvers.reject, &undefined, &[reason])?;
        }
        Ok(info) => {
            let request = FileSystemRequest::IterateEntry {
                reply: info.reply,
                call,
                content_process: info.content_process,
                env: info.env,
                storage_key: info.storage_key,
                locator,
                past_results: past_results.borrow().clone(),
            };
            if let Err(error) = send_file_system_request(ec, request) {
                drop(realm.take_promise(call, ec));
                let undefined = ec.value_undefined();
                ec.call(&resolvers.reject, &undefined, &[error])?;
            }
        }
    }
    Ok(promise_object)
}
