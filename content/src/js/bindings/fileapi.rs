//! JS bindings glue for the File API.
//!
//! <https://w3c.github.io/FileAPI/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::blob::{Blob, BlobPart, BlobPropertyBag, EndingType, blob_from_js_value};
use crate::fileapi::file::{File, FilePropertyBag};
use crate::fileapi::filereader::{
    FileReader, FileReaderOperation, FileReaderSync, reader_blob_from_value,
};
use crate::infra::CodeUnit;
use crate::js::Types;
use crate::js::bindings::html::global_event_handlers::{get_event_handler, set_event_handler};
use crate::webidl::bindings::{
    AttributeDef, ConstantDef, InterfaceDefinition, OperationDef, WebIdlInterface,
    create_interface_instance,
};
use crate::webidl::buffer_source::convert_js_to_buffer_source;
use crate::webidl::dictionary::{DictionaryAccess, convert_js_to_dictionary};
use crate::webidl::{convert_js_to_dom_string, convert_js_to_sequence, convert_js_to_usv_string};

type JsValue = <Types as JsTypes>::JsValue;
type JsMethod =
    fn(&JsValue, &[JsValue], &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types>;

fn blob_from_receiver(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Blob, Types> {
    blob_from_js_value(this, ec).ok_or_else(|| ec.new_type_error("receiver is not a Blob"))
}

fn file_from_receiver(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<File, Types> {
    let object =
        Types::value_as_object(this).ok_or_else(|| ec.new_type_error("receiver is not a File"))?;
    ec.with_object_any(&object)
        .and_then(|data| data.downcast_ref::<File>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a File"))
}

fn is_buffer_source(value: &JsValue) -> bool {
    let Some(object) = Types::value_as_object(value) else {
        return false;
    };
    Types::object_as_array_buffer(&object).is_some()
        || Types::object_as_shared_array_buffer(&object).is_some()
        || Types::object_as_typed_array(&object).is_some()
        || Types::object_as_data_view(&object).is_some()
}

fn convert_blob_part(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<BlobPart, Types> {
    if let Some(blob) = blob_from_js_value(&value, ec) {
        return Ok(BlobPart::Blob(blob));
    }
    if is_buffer_source(&value) {
        let source = convert_js_to_buffer_source(&value, ec)?;
        let bytes = source.get_a_copy_of_the_buffer_source(ec)?;
        return Ok(BlobPart::Bytes(bytes));
    }
    let string = convert_js_to_usv_string(value, ec)?.to_rust_string();
    Ok(BlobPart::String(string))
}

fn convert_blob_parts(
    value: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<BlobPart>, Types> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if Types::value_is_undefined(value) {
        return Ok(Vec::new());
    }
    convert_js_to_sequence(value.clone(), ec, convert_blob_part)
}

// DOMString uses the code units directly; preserve them for Blob type.
fn code_units_to_string(units: Vec<CodeUnit>) -> String {
    String::from_utf16_lossy(&units)
}

fn options_endings(
    dictionary: &DictionaryAccess<Types>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<EndingType, Types> {
    match dictionary.get_member("endings", ec)? {
        Some(value) if !Types::value_is_undefined(&value) => {
            let endings = convert_js_to_usv_string(value, ec)?.to_rust_string();
            match endings.as_str() {
                "transparent" => Ok(EndingType::Transparent),
                "native" => Ok(EndingType::Native),
                _ => Err(ec.new_type_error("invalid EndingType")),
            }
        }
        _ => Ok(EndingType::Transparent),
    }
}

fn options_dictionary(
    value: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<DictionaryAccess<Types>, Types> {
    match value {
        Some(value) if !Types::value_is_undefined(value) => convert_js_to_dictionary(value, ec),
        _ => Ok(DictionaryAccess::Empty),
    }
}

fn type_from_options(
    dictionary: &DictionaryAccess<Types>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    match dictionary.get_member("type", ec)? {
        Some(value) if !Types::value_is_undefined(&value) => {
            let string = convert_js_to_dom_string(value, ec)?;
            Ok(code_units_to_string(string.into_code_units()))
        }
        _ => Ok(String::new()),
    }
}

impl WebIdlInterface<Types> for Blob {
    const NAME: &'static str = "Blob";

    fn constructor_length() -> usize {
        0
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let parts = if args.is_empty() {
            None
        } else {
            Some(convert_blob_parts(args.first(), ec)?)
        };
        let dictionary = options_dictionary(args.get(1), ec)?;
        // Web IDL dictionary conversion reads members in lexicographical order.
        let endings = options_endings(&dictionary, ec)?;
        let type_ = type_from_options(&dictionary, ec)?;
        Ok(Blob::constructor(parts, BlobPropertyBag { type_, endings }))
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute(def, "size", get_size);
        attribute(def, "type", get_type);
        operation(def, "slice", 0, slice_method, false);
        operation(def, "stream", 0, stream_method, false);
        operation(def, "text", 0, text_method, false);
        operation(def, "arrayBuffer", 0, array_buffer_method, false);
        operation(def, "textStream", 0, text_stream_method, false);
        operation(def, "bytes", 0, bytes_method, false);
    }
}

impl WebIdlInterface<Types> for File {
    const NAME: &'static str = "File";

    fn parent_name() -> Option<&'static str> {
        Some("Blob")
    }

    fn constructor_length() -> usize {
        2
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let parts = convert_blob_parts(args.first(), ec)?;
        let name_value = args
            .get(1)
            .cloned()
            .ok_or_else(|| ec.new_type_error("File constructor requires a file name"))?;
        let name = convert_js_to_usv_string(name_value, ec)?.to_rust_string();
        let dictionary = options_dictionary(args.get(2), ec)?;
        // Web IDL dictionary conversion reads members in lexicographical order.
        let endings = options_endings(&dictionary, ec)?;
        let last_modified = match dictionary.get_member("lastModified", ec)? {
            Some(value) if !Types::value_is_undefined(&value) => {
                let number = ec.to_number(value)?;
                Some(number as i64)
            }
            _ => None,
        };
        let type_ = type_from_options(&dictionary, ec)?;
        Ok(File::constructor(
            parts,
            name,
            FilePropertyBag {
                type_,
                endings,
                last_modified,
            },
        ))
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        attribute(def, "name", get_file_name);
        attribute(def, "lastModified", get_file_last_modified);
    }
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
    static_: bool,
) {
    def.add_operation(OperationDef {
        id,
        length,
        method,
        static_,
        unforgeable: false,
        promise_type: false,
        exposed: None,
    });
}

macro_rules! define_reader_handlers {
    ($def:ident $(, ($attr:ident, $event:ident))+) => {
        $(
            {
                fn get_handler(
                    this: &JsValue,
                    _args: &[JsValue],
                    ec: &mut dyn ExecutionContext<Types>,
                ) -> Completion<JsValue, Types> {
                    get_event_handler(this, ec, stringify!($event))
                }
                fn set_handler(
                    this: &JsValue,
                    args: &[JsValue],
                    ec: &mut dyn ExecutionContext<Types>,
                ) -> Completion<JsValue, Types> {
                    set_event_handler(this, args, ec, stringify!($event))
                }
                $def.add_attribute(AttributeDef {
                    id: stringify!($attr),
                    getter: get_handler,
                    setter: Some(set_handler),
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
        )+
    };
}

fn get_size(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    Ok(ec.value_from_number(blob.size() as f64))
}

fn get_type(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    Ok(ec.value_from_string(ec.js_string_from_str(&blob.type_())))
}

fn slice_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    let start = match args.first() {
        Some(value) if !Types::value_is_undefined(value) && !Types::value_is_null(value) => {
            Some(clamped_long_long(value, ec)?)
        }
        _ => None,
    };
    let end = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) && !Types::value_is_null(value) => {
            Some(clamped_long_long(value, ec)?)
        }
        _ => None,
    };
    let content_type = match args.get(2) {
        Some(value) if !Types::value_is_undefined(value) => Some(code_units_to_string(
            convert_js_to_dom_string(value.clone(), ec)?.into_code_units(),
        )),
        _ => None,
    };
    let sliced = blob.slice(start, end, content_type);
    let object = create_interface_instance::<Types, Blob>(sliced, ec)?;
    Ok(Types::value_from_object(object))
}

fn clamped_long_long(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<i64, Types> {
    let number = ec.to_number(value.clone())?;
    if number.is_nan() {
        return Ok(0);
    }
    // Note: Blob.slice's [Clamp] long long parameters round to the nearest
    // integer, ties to even (the WPT Blob-slice expectations).
    let rounded = number.round_ties_even();
    let clamped = rounded.max(i64::MIN as f64).min(i64::MAX as f64);
    Ok(clamped as i64)
}

fn stream_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    let stream = blob.get_stream(ec)?;
    Ok(Types::value_from_object(stream))
}

fn text_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    let promise = blob.text(ec)?;
    Ok(Types::value_from_object(promise))
}

fn array_buffer_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    let promise = blob.array_buffer(ec)?;
    Ok(Types::value_from_object(promise))
}

fn bytes_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    let promise = blob.bytes(ec)?;
    Ok(Types::value_from_object(promise))
}

fn text_stream_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = blob_from_receiver(this, ec)?;
    blob.text_stream(ec)
}

fn get_file_name(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let file = file_from_receiver(this, ec)?;
    Ok(ec.value_from_string(ec.js_string_from_str(&file.name())))
}

fn get_file_last_modified(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let file = file_from_receiver(this, ec)?;
    Ok(ec.value_from_number(file.last_modified() as f64))
}

impl WebIdlInterface<Types> for FileReader {
    const NAME: &'static str = "FileReader";

    fn parent_name() -> Option<&'static str> {
        Some("EventTarget")
    }

    fn create_platform_object(
        _new_target: &JsValue,
        _args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        Ok(FileReader::new(ec))
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_constant(ConstantDef::number("EMPTY", 0.0));
        def.add_constant(ConstantDef::number("LOADING", 1.0));
        def.add_constant(ConstantDef::number("DONE", 2.0));
        attribute(def, "readyState", reader_ready_state);
        attribute(def, "result", reader_result);
        attribute(def, "error", reader_error);
        operation(def, "readAsArrayBuffer", 1, read_as_array_buffer, false);
        operation(def, "readAsBinaryString", 1, read_as_binary_string, false);
        operation(def, "readAsText", 1, read_as_text, false);
        operation(def, "readAsDataURL", 1, read_as_data_url, false);
        operation(def, "abort", 0, abort, false);
        define_reader_handlers!(
            def,
            (onloadstart, loadstart),
            (onprogress, progress),
            (onload, load),
            (onabort, abort),
            (onerror, error),
            (onloadend, loadend)
        );
    }
}

fn with_file_reader<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&FileReader, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let reader = FileReader::reader_from_event_target_object(this, ec)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileReader"))?;
    f(&reader, ec)
}

fn reader_ready_state(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_reader(this, ec, |reader, ec| {
        Ok(ec.value_from_number(reader.ready_state() as f64))
    })
}

fn reader_result(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_reader(this, ec, |reader, ec| Ok(reader.result_value(ec)))
}

fn reader_error(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_reader(this, ec, |reader, ec| Ok(reader.error_value(ec)))
}

fn read_blob_argument(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Blob, Types> {
    let value = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("missing blob argument"))?;
    reader_blob_from_value(value, ec)
}

fn read_as_array_buffer(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = read_blob_argument(args, ec)?;
    with_file_reader(this, ec, |reader, ec| {
        reader.read_operation(blob, FileReaderOperation::ArrayBuffer, ec)?;
        Ok(ec.value_undefined())
    })
}

fn read_as_binary_string(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = read_blob_argument(args, ec)?;
    with_file_reader(this, ec, |reader, ec| {
        reader.read_operation(blob, FileReaderOperation::BinaryString, ec)?;
        Ok(ec.value_undefined())
    })
}

fn read_as_text(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = read_blob_argument(args, ec)?;
    let encoding = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(code_units_to_string(
            convert_js_to_dom_string(value.clone(), ec)?.into_code_units(),
        )),
        _ => None,
    };
    with_file_reader(this, ec, |reader, ec| {
        reader.read_operation(blob, FileReaderOperation::Text(encoding), ec)?;
        Ok(ec.value_undefined())
    })
}

fn read_as_data_url(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let blob = read_blob_argument(args, ec)?;
    with_file_reader(this, ec, |reader, ec| {
        reader.read_operation(blob, FileReaderOperation::DataUrl, ec)?;
        Ok(ec.value_undefined())
    })
}

fn abort(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_reader(this, ec, |reader, ec| {
        reader.abort(ec)?;
        Ok(ec.value_undefined())
    })
}

impl WebIdlInterface<Types> for FileReaderSync {
    const NAME: &'static str = "FileReaderSync";

    fn create_platform_object(
        _new_target: &JsValue,
        _args: &[JsValue],
        _ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        Ok(FileReaderSync {})
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        operation(
            def,
            "readAsArrayBuffer",
            1,
            sync_read_as_array_buffer,
            false,
        );
        operation(
            def,
            "readAsBinaryString",
            1,
            sync_read_as_binary_string,
            false,
        );
        operation(def, "readAsText", 1, sync_read_as_text, false);
        operation(def, "readAsDataURL", 1, sync_read_as_data_url, false);
    }
}

fn sync_reader_from_receiver(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<FileReaderSync, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileReaderSync"))?;
    ec.with_object_any(&object)
        .and_then(|data| data.downcast_ref::<FileReaderSync>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a FileReaderSync"))
}

fn sync_read_as_array_buffer(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let reader = sync_reader_from_receiver(this, ec)?;
    let blob = read_blob_argument(args, ec)?;
    reader.read_as_array_buffer(blob, ec)
}

fn sync_read_as_binary_string(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let reader = sync_reader_from_receiver(this, ec)?;
    let blob = read_blob_argument(args, ec)?;
    reader.read_as_binary_string(blob, ec)
}

fn sync_read_as_text(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let reader = sync_reader_from_receiver(this, ec)?;
    let blob = read_blob_argument(args, ec)?;
    let encoding = match args.get(1) {
        Some(value) if !Types::value_is_undefined(value) => Some(code_units_to_string(
            convert_js_to_dom_string(value.clone(), ec)?.into_code_units(),
        )),
        _ => None,
    };
    reader.read_as_text(blob, encoding, ec)
}

fn sync_read_as_data_url(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let reader = sync_reader_from_receiver(this, ec)?;
    let blob = read_blob_argument(args, ec)?;
    reader.read_as_data_url(blob, ec)
}
