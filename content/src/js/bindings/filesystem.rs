//! JS bindings glue for the File System Standard.
//!
//! <https://fs.spec.whatwg.org/>

use crate::filesystem::handle::directory_iterator_value;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::filesystem::FileSystemWritableFileStream as WritableMarker;
use crate::filesystem::handle::{
    DirectoryOrFile, FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemHandle,
    handle_from_js_value, locator_from_js_value,
};
use crate::filesystem::sync_access_handle::FileSystemSyncAccessHandle;
use crate::filesystem::writable::{seek_method, truncate_method, with_stream_ref, write_method};
use crate::js::Types;
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface};
use crate::webidl::buffer_source::convert_js_to_allow_shared_buffer_source;
use crate::webidl::dictionary::{DictionaryAccess, convert_js_to_dictionary};
use crate::webidl::{convert_js_to_usv_string, enforce_range_unsigned_long_long};

type JsValue = <Types as JsTypes>::JsValue;
type JsMethod =
    fn(&JsValue, &[JsValue], &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types>;

fn with_handle<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&FileSystemHandle, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let handle = match handle_from_js_value(this, ec) {
        Some(DirectoryOrFile::File(handle)) => handle.handle.clone(),
        Some(DirectoryOrFile::Directory(handle)) => handle.handle.clone(),
        None => return Err(ec.new_type_error("receiver is not a FileSystemHandle")),
    };
    f(&handle, ec)
}

fn with_file_handle<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&FileSystemFileHandle, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemFileHandle"))?;
    let handle = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<FileSystemFileHandle>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemFileHandle"))?;
    f(&handle, ec)
}

fn with_directory_handle<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&FileSystemDirectoryHandle, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemDirectoryHandle"))?;
    let handle = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<FileSystemDirectoryHandle>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemDirectoryHandle"))?;
    f(&handle, ec)
}

fn attribute(def: &mut InterfaceDefinition<Types>, id: &'static str, getter: JsMethod) {
    def.add_attribute(AttributeDef {
        id,
        getter,
        setter: None,
        static_: false,
        unforgeable: false,
        promise_type: false,
        legacy_lenient_this: false,
        replaceable: false,
        put_forwards: None,
        legacy_lenient_setter: false,
        exposed: None,
    });
}

fn operation(
    def: &mut InterfaceDefinition<Types>,
    id: &'static str,
    length: usize,
    method: JsMethod,
    promise: bool,
    exposed: Option<&'static str>,
) {
    def.add_operation(OperationDef {
        id,
        length,
        method,
        static_: false,
        unforgeable: false,
        promise_type: promise,
        exposed,
    });
}

impl WebIdlInterface<Types> for FileSystemHandle {
    fn secure_context() -> bool {
        true
    }

    const NAME: &'static str = "FileSystemHandle";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute(def, "kind", get_kind);
        attribute(def, "name", get_name);
        operation(def, "isSameEntry", 1, is_same_entry, true, None);
    }
}

impl WebIdlInterface<Types> for FileSystemFileHandle {
    fn secure_context() -> bool {
        true
    }

    const NAME: &'static str = "FileSystemFileHandle";

    fn parent_name() -> Option<&'static str> {
        Some("FileSystemHandle")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        operation(def, "getFile", 0, get_file, true, None);
        operation(def, "createWritable", 0, create_writable, true, None);
        operation(
            def,
            "createSyncAccessHandle",
            0,
            create_sync_access_handle,
            true,
            Some("DedicatedWorker"),
        );
    }
}

impl WebIdlInterface<Types> for FileSystemDirectoryHandle {
    fn secure_context() -> bool {
        true
    }

    const NAME: &'static str = "FileSystemDirectoryHandle";

    fn parent_name() -> Option<&'static str> {
        Some("FileSystemHandle")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        operation(def, "getFileHandle", 1, get_file_handle, true, None);
        operation(
            def,
            "getDirectoryHandle",
            1,
            get_directory_handle,
            true,
            None,
        );
        operation(def, "removeEntry", 1, remove_entry, true, None);
        operation(def, "resolve", 1, resolve, true, None);
    }
}

impl WebIdlInterface<Types> for WritableMarker {
    fn secure_context() -> bool {
        true
    }

    const NAME: &'static str = "FileSystemWritableFileStream";

    fn parent_name() -> Option<&'static str> {
        Some("WritableStream")
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        operation(def, "write", 1, writable_write, true, None);
        operation(def, "seek", 1, writable_seek, true, None);
        operation(def, "truncate", 1, writable_truncate, true, None);
    }
}

impl WebIdlInterface<Types> for FileSystemSyncAccessHandle {
    fn secure_context() -> bool {
        true
    }

    const NAME: &'static str = "FileSystemSyncAccessHandle";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        operation(def, "read", 1, sync_read, false, None);
        operation(def, "write", 1, sync_write, false, None);
        operation(def, "truncate", 1, sync_truncate, false, None);
        operation(def, "getSize", 0, sync_get_size, false, None);
        operation(def, "flush", 0, sync_flush, false, None);
        operation(def, "close", 0, sync_close, false, None);
    }
}

fn get_kind(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_handle(this, ec, |handle, ec| {
        Ok(ec.value_from_string(ec.js_string_from_str(&handle.kind())))
    })
}

fn get_name(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_handle(this, ec, |handle, ec| {
        Ok(ec.value_from_string(ec.js_string_from_str(&handle.name())))
    })
}

fn is_same_entry(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let other = args
        .first()
        .and_then(|value| locator_from_js_value(value, ec))
        .ok_or_else(|| ec.new_type_error("argument is not a FileSystemHandle"))?;
    with_handle(this, ec, |handle, ec| {
        let promise = handle.is_same_entry(other, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn get_file(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_handle(this, ec, |handle, ec| {
        let promise = handle.get_file(ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn create_writable(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let dictionary = match args.first() {
        Some(value) if !Types::value_is_undefined(value) => convert_js_to_dictionary(value, ec)?,
        _ => DictionaryAccess::Empty,
    };
    let keep_existing_data = match dictionary.get_member("keepExistingData", ec)? {
        Some(value) => ec.to_boolean(&value),
        None => false,
    };
    with_file_handle(this, ec, |handle, ec| {
        let promise = handle.create_writable(keep_existing_data, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn create_sync_access_handle(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_handle(this, ec, |handle, ec| {
        let promise = handle.create_sync_access_handle(ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn required_usv_string(
    args: &[JsValue],
    index: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    let value = args
        .get(index)
        .cloned()
        .ok_or_else(|| ec.new_type_error("missing required argument"))?;
    Ok(convert_js_to_usv_string(value, ec)?.to_rust_string())
}

fn boolean_option(
    args: &[JsValue],
    index: usize,
    name: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<bool, Types> {
    let dictionary = match args.get(index) {
        Some(value) if !Types::value_is_undefined(value) => convert_js_to_dictionary(value, ec)?,
        _ => DictionaryAccess::Empty,
    };
    Ok(match dictionary.get_member(name, ec)? {
        Some(value) => ec.to_boolean(&value),
        None => false,
    })
}

fn get_file_handle(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let name = required_usv_string(args, 0, ec)?;
    let create = boolean_option(args, 1, "create", ec)?;
    with_directory_handle(this, ec, |handle, ec| {
        let promise = handle.get_file_handle(name, create, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn get_directory_handle(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let name = required_usv_string(args, 0, ec)?;
    let create = boolean_option(args, 1, "create", ec)?;
    with_directory_handle(this, ec, |handle, ec| {
        let promise = handle.get_directory_handle(name, create, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn remove_entry(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let name = required_usv_string(args, 0, ec)?;
    let recursive = boolean_option(args, 1, "recursive", ec)?;
    with_directory_handle(this, ec, |handle, ec| {
        let promise = handle.remove_entry(name, recursive, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn resolve(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let descendant = args
        .first()
        .and_then(|value| locator_from_js_value(value, ec))
        .ok_or_else(|| ec.new_type_error("argument is not a FileSystemHandle"))?;
    with_directory_handle(this, ec, |handle, ec| {
        let promise = handle.resolve(descendant, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn writable_write(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    if args.is_empty() {
        return Err(ec.new_type_error("write requires a data argument"));
    }
    let data = args[0].clone();
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemWritableFileStream"))?;
    with_stream_ref(&object, ec, |stream, ec| {
        let promise = write_method(stream, data, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn writable_seek(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let position = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("seek requires a position argument"))?;
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemWritableFileStream"))?;
    with_stream_ref(&object, ec, |stream, ec| {
        let promise = seek_method(stream, position, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn writable_truncate(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let size = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("truncate requires a size argument"))?;
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemWritableFileStream"))?;
    with_stream_ref(&object, ec, |stream, ec| {
        let promise = truncate_method(stream, size, ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn with_sync_access_handle<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(
        &FileSystemSyncAccessHandle,
        &mut dyn ExecutionContext<Types>,
    ) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemSyncAccessHandle"))?;
    let handle = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<FileSystemSyncAccessHandle>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a FileSystemSyncAccessHandle"))?;
    f(&handle, ec)
}

fn read_write_at(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<u64>, Types> {
    let dictionary = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => convert_js_to_dictionary(value, ec)?,
        _ => DictionaryAccess::Empty,
    };
    match dictionary.get_member("at", ec)? {
        Some(value) if !Types::value_is_undefined(&value) && !Types::value_is_null(&value) => {
            Ok(Some(enforce_range_unsigned_long_long(&value, ec)?))
        }
        _ => Ok(None),
    }
}

fn sync_read(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let buffer_value = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("read requires a buffer argument"))?;
    let buffer = convert_js_to_allow_shared_buffer_source(&buffer_value, ec)?;
    let at = read_write_at(args, ec)?;
    with_sync_access_handle(this, ec, |handle, ec| {
        let count = handle.read(buffer, at, ec)?;
        Ok(ec.value_from_number(count as f64))
    })
}

fn sync_write(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let buffer_value = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("write requires a buffer argument"))?;
    let buffer = convert_js_to_allow_shared_buffer_source(&buffer_value, ec)?;
    let at = read_write_at(args, ec)?;
    with_sync_access_handle(this, ec, |handle, ec| {
        let count = handle.write(buffer, at, ec)?;
        Ok(ec.value_from_number(count as f64))
    })
}

fn sync_truncate(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let size_value = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("truncate requires a size argument"))?;
    let new_size = enforce_range_unsigned_long_long(&size_value, ec)?;
    with_sync_access_handle(this, ec, |handle, ec| {
        handle.truncate(new_size, ec)?;
        Ok(ec.value_undefined())
    })
}

fn sync_get_size(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_sync_access_handle(this, ec, |handle, ec| {
        let size = handle.get_size(ec)?;
        Ok(ec.value_from_number(size as f64))
    })
}

fn sync_flush(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_sync_access_handle(this, ec, |handle, ec| {
        handle.flush(ec)?;
        Ok(ec.value_undefined())
    })
}

fn sync_close(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_sync_access_handle(this, ec, |handle, ec| {
        handle.close(ec)?;
        Ok(ec.value_undefined())
    })
}

fn directory_iterator_binding(
    this: &JsValue,
    kind: f64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let iterator = directory_iterator_value(this, kind, ec)?;
    Ok(Types::value_from_object(iterator))
}

pub(crate) fn directory_entries_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    directory_iterator_binding(this, 0.0, ec)
}

pub(crate) fn directory_keys_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    directory_iterator_binding(this, 1.0, ec)
}

pub(crate) fn directory_values_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    directory_iterator_binding(this, 2.0, ec)
}

pub(crate) fn directory_entries_static(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    directory_entries_method(&this, args, ec)
}

pub(crate) fn directory_keys_static(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    directory_keys_method(&this, args, ec)
}

pub(crate) fn directory_values_static(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    directory_values_method(&this, args, ec)
}
