//! JS bindings glue for the Compression Standard.
//!
//! <https://compression.spec.whatwg.org/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::compression::{CompressionFormat, CompressionStream, DecompressionStream};
use crate::js::Types;
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, WebIdlInterface};
use crate::webidl::convert_js_to_enumeration;

type JsValue = <Types as JsTypes>::JsValue;

fn downcast<T: Clone + 'static>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    name: &str,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error(&format!("receiver is not a {name}")))?;
    ec.with_object_any(&object)
        .and_then(|data| data.downcast_ref::<T>().cloned())
        .ok_or_else(|| ec.new_type_error(&format!("receiver is not a {name}")))
}

fn format_argument(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<CompressionFormat, Types> {
    let value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    let index = convert_js_to_enumeration(value, &CompressionFormat::IDL_VALUES, ec)?;
    let value = CompressionFormat::IDL_VALUES[index];
    CompressionFormat::from_idl_value(value)
        .ok_or_else(|| ec.new_type_error("format is not a valid CompressionFormat"))
}

impl WebIdlInterface<Types> for CompressionStream {
    const NAME: &'static str = "CompressionStream";

    fn constructor_length() -> usize {
        1
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let format = format_argument(args, ec)?;
        CompressionStream::constructor(format, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "readable",
            getter: get_readable,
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
        def.add_attribute(AttributeDef {
            id: "writable",
            getter: get_writable,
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
}

impl WebIdlInterface<Types> for DecompressionStream {
    const NAME: &'static str = "DecompressionStream";

    fn constructor_length() -> usize {
        1
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let format = format_argument(args, ec)?;
        DecompressionStream::constructor(format, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "readable",
            getter: get_decompression_readable,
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
        def.add_attribute(AttributeDef {
            id: "writable",
            getter: get_decompression_writable,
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
}

fn get_readable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<CompressionStream>(this, ec, "CompressionStream")?;
    let readable = stream.readable(ec)?;
    Ok(Types::value_from_object(readable))
}

fn get_writable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<CompressionStream>(this, ec, "CompressionStream")?;
    let writable = stream.writable(ec)?;
    Ok(Types::value_from_object(writable))
}

fn get_decompression_readable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<DecompressionStream>(this, ec, "DecompressionStream")?;
    let readable = stream.readable(ec)?;
    Ok(Types::value_from_object(readable))
}

fn get_decompression_writable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<DecompressionStream>(this, ec, "DecompressionStream")?;
    let writable = stream.writable(ec)?;
    Ok(Types::value_from_object(writable))
}
