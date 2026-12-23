//! JS bindings glue for the Encoding Standard.
//!
//! <https://encoding.spec.whatwg.org/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::encoding::{
    TextDecodeOptions, TextDecoder, TextDecoderOptions, TextDecoderStream, TextEncoder,
    TextEncoderStream,
};
use crate::js::Types;
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface};
use crate::webidl::dictionary::convert_js_to_dictionary;
use crate::webidl::{
    DOMString, USVString, convert_dom_string_to_js, convert_js_to_allow_shared_buffer_source,
    convert_js_to_dom_string, convert_js_to_uint8_array, convert_js_to_usv_string,
};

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

fn convert_text_decoder_options(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<TextDecoderOptions, Types> {
    let access = convert_js_to_dictionary::<Types>(value, ec)?;
    let mut options = TextDecoderOptions::default();
    if let Some(fatal) = access.get_member("fatal", ec)? {
        options.fatal = ec.to_boolean(&fatal);
    }
    if let Some(ignore_bom) = access.get_member("ignoreBOM", ec)? {
        options.ignore_bom = ec.to_boolean(&ignore_bom);
    }
    Ok(options)
}

fn convert_text_decode_options(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<TextDecodeOptions, Types> {
    let access = convert_js_to_dictionary::<Types>(value, ec)?;
    let mut options = TextDecodeOptions::default();
    if let Some(stream) = access.get_member("stream", ec)? {
        options.stream = ec.to_boolean(&stream);
    }
    Ok(options)
}

fn label_argument(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<DOMString, Types> {
    let value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    if Types::value_is_undefined(&value) {
        return Ok(DOMString::new("utf-8".encode_utf16().collect()));
    }
    convert_js_to_dom_string(value, ec)
}

fn options_argument(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<TextDecoderOptions, Types> {
    let value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
    convert_text_decoder_options(&value, ec)
}

fn dom_string_from_str(value: &str) -> DOMString {
    DOMString::new(value.encode_utf16().collect())
}

impl WebIdlInterface<Types> for TextDecoder {
    const NAME: &'static str = "TextDecoder";

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let label = label_argument(args, ec)?;
        let options = options_argument(args, ec)?;
        TextDecoder::constructor(label, options, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "encoding",
            getter: get_encoding,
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
            id: "fatal",
            getter: get_fatal,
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
            id: "ignoreBOM",
            getter: get_ignore_bom,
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
        def.add_operation(OperationDef {
            id: "decode",
            length: 0,
            method: decode_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

impl WebIdlInterface<Types> for TextEncoder {
    const NAME: &'static str = "TextEncoder";

    fn create_platform_object(
        _new_target: &JsValue,
        _args: &[JsValue],
        _ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        Ok(TextEncoder::constructor())
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "encoding",
            getter: get_encoder_encoding,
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
        def.add_operation(OperationDef {
            id: "encode",
            length: 0,
            method: encode_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "encodeInto",
            length: 2,
            method: encode_into_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

impl WebIdlInterface<Types> for TextDecoderStream {
    const NAME: &'static str = "TextDecoderStream";

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let label = label_argument(args, ec)?;
        let options = options_argument(args, ec)?;
        TextDecoderStream::constructor(label, options, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "encoding",
            getter: get_decoder_stream_encoding,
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
            id: "fatal",
            getter: get_decoder_stream_fatal,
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
            id: "ignoreBOM",
            getter: get_decoder_stream_ignore_bom,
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
            id: "readable",
            getter: get_decoder_stream_readable,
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
            getter: get_decoder_stream_writable,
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

impl WebIdlInterface<Types> for TextEncoderStream {
    const NAME: &'static str = "TextEncoderStream";

    fn create_platform_object(
        _new_target: &JsValue,
        _args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        TextEncoderStream::constructor(ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "encoding",
            getter: get_encoder_stream_encoding,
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
            id: "readable",
            getter: get_encoder_stream_readable,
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
            getter: get_encoder_stream_writable,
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

fn get_encoding(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let decoder = downcast::<TextDecoder>(this, ec, "TextDecoder")?;
    let encoding = dom_string_from_str(&decoder.common().encoding());
    Ok(convert_dom_string_to_js(&encoding, ec))
}

fn get_fatal(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let decoder = downcast::<TextDecoder>(this, ec, "TextDecoder")?;
    Ok(ec.value_from_bool(decoder.common().fatal()))
}

fn get_ignore_bom(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let decoder = downcast::<TextDecoder>(this, ec, "TextDecoder")?;
    Ok(ec.value_from_bool(decoder.common().ignore_bom()))
}

fn decode_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let decoder = downcast::<TextDecoder>(this, ec, "TextDecoder")?;
    let input = match args.first() {
        Some(value) if !Types::value_is_undefined(value) => {
            Some(convert_js_to_allow_shared_buffer_source(value, ec)?)
        }
        _ => None,
    };
    let options_value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
    let options = convert_text_decode_options(&options_value, ec)?;
    let output = decoder.decode(input, options, ec)?;
    Ok(convert_dom_string_to_js(&output, ec))
}

fn get_encoder_encoding(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let encoder = downcast::<TextEncoder>(this, ec, "TextEncoder")?;
    let encoding = dom_string_from_str(&encoder.encoding());
    Ok(convert_dom_string_to_js(&encoding, ec))
}

fn encode_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let encoder = downcast::<TextEncoder>(this, ec, "TextEncoder")?;
    let value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    let input = if Types::value_is_undefined(&value) {
        USVString::empty()
    } else {
        convert_js_to_usv_string(value, ec)?
    };
    let object = encoder.encode(input, ec)?;
    Ok(Types::value_from_object(object))
}

fn encode_into_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let encoder = downcast::<TextEncoder>(this, ec, "TextEncoder")?;
    let source_value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    let source = convert_js_to_usv_string(source_value, ec)?;
    let destination_value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
    let destination = convert_js_to_uint8_array(&destination_value, ec)?;
    let result = encoder.encode_into(source, destination, ec)?;
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let result_object = ec.create_plain_object(Some(&intrinsics.object_prototype));
    let read_key = ec.property_key_from_str("read");
    let read_value = ec.value_from_number(result.read as f64);
    ec.create_data_property(result_object.clone(), read_key, read_value)?;
    let written_key = ec.property_key_from_str("written");
    let written_value = ec.value_from_number(result.written as f64);
    ec.create_data_property(result_object.clone(), written_key, written_value)?;
    Ok(Types::value_from_object(result_object))
}

fn get_decoder_stream_encoding(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextDecoderStream>(this, ec, "TextDecoderStream")?;
    let encoding = dom_string_from_str(&stream.common().encoding());
    Ok(convert_dom_string_to_js(&encoding, ec))
}

fn get_decoder_stream_fatal(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextDecoderStream>(this, ec, "TextDecoderStream")?;
    Ok(ec.value_from_bool(stream.common().fatal()))
}

fn get_decoder_stream_ignore_bom(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextDecoderStream>(this, ec, "TextDecoderStream")?;
    Ok(ec.value_from_bool(stream.common().ignore_bom()))
}

fn get_decoder_stream_readable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextDecoderStream>(this, ec, "TextDecoderStream")?;
    let readable = stream.readable(ec)?;
    Ok(Types::value_from_object(readable))
}

fn get_decoder_stream_writable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextDecoderStream>(this, ec, "TextDecoderStream")?;
    let writable = stream.writable(ec)?;
    Ok(Types::value_from_object(writable))
}

fn get_encoder_stream_encoding(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextEncoderStream>(this, ec, "TextEncoderStream")?;
    let encoding = dom_string_from_str(&stream.encoding());
    Ok(convert_dom_string_to_js(&encoding, ec))
}

fn get_encoder_stream_readable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextEncoderStream>(this, ec, "TextEncoderStream")?;
    let readable = stream.readable(ec)?;
    Ok(Types::value_from_object(readable))
}

fn get_encoder_stream_writable(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let stream = downcast::<TextEncoderStream>(this, ec, "TextEncoderStream")?;
    let writable = stream.writable(ec)?;
    Ok(Types::value_from_object(writable))
}
