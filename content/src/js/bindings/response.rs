//! <https://fetch.spec.whatwg.org/#response-class>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fetch::response::{Response, blob_from_response_body};
use crate::fileapi::blob::{BlobInputPart, blob_from_js_value};
use crate::js::Types;
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface};
use crate::webidl::buffer_source::convert_js_to_buffer_source;
use crate::webidl::convert_js_to_usv_string;
use crate::webidl::dictionary::{DictionaryAccess, convert_js_to_dictionary};

type JsValue = <Types as JsTypes>::JsValue;

fn with_response<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&Response, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a Response"))?;
    let response = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<Response>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a Response"))?;
    f(&response, ec)
}

impl WebIdlInterface<Types> for Response {
    const NAME: &'static str = "Response";

    fn constructor_length() -> usize {
        0
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let body = args
            .first()
            .cloned()
            .unwrap_or_else(|| ec.value_undefined());
        let dictionary = match args.get(1) {
            Some(value) if !Types::value_is_undefined(value) && !Types::value_is_null(value) => {
                convert_js_to_dictionary(value, ec)?
            }
            _ => DictionaryAccess::Empty,
        };
        let mut media_type = String::new();
        if let Some(value) = dictionary.get_member("headers", ec)?
            && let Some(object) = Types::value_as_object(&value)
        {
            let key = ec.property_key_from_str("Content-Type");
            if ec.has_property(object.clone(), key.clone())? {
                let value = ExecutionContext::get(ec, object, key)?;
                media_type = convert_js_to_usv_string(value, ec)?.to_rust_string();
            }
        }
        let part = if body.is_undefined() || body.is_null() {
            Some(BlobInputPart::Bytes(Vec::new()))
        } else if let Some(blob) = blob_from_js_value(&body, ec) {
            if media_type.is_empty() {
                media_type = blob.media_type();
            }
            Some(BlobInputPart::Blob(blob.serialized()))
        } else if let Some(object) = Types::value_as_object(&body)
            && (Types::object_as_array_buffer(&object).is_some()
                || Types::object_as_shared_array_buffer(&object).is_some()
                || Types::object_as_typed_array(&object).is_some()
                || Types::object_as_data_view(&object).is_some())
        {
            let source = convert_js_to_buffer_source(&body, ec)?;
            Some(BlobInputPart::Bytes(
                source.get_a_copy_of_the_buffer_source(ec)?,
            ))
        } else {
            Some(BlobInputPart::String(
                convert_js_to_usv_string(body, ec)?.to_rust_string(),
            ))
        };
        let blob = blob_from_response_body(part.into_iter().collect(), media_type, ec);
        Ok(Response::from_blob(blob))
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "bodyUsed",
            getter: get_body_used,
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
            id: "text",
            length: 0,
            method: text_method,
            static_: false,
            unforgeable: false,
            promise_type: true,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "arrayBuffer",
            length: 0,
            method: array_buffer_method,
            static_: false,
            unforgeable: false,
            promise_type: true,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "bytes",
            length: 0,
            method: bytes_method,
            static_: false,
            unforgeable: false,
            promise_type: true,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "blob",
            length: 0,
            method: blob_method,
            static_: false,
            unforgeable: false,
            promise_type: true,
            exposed: None,
        });
    }
}

fn get_body_used(
    _this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    Ok(ec.value_from_bool(false))
}

fn text_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_response(this, ec, |response, ec| {
        let promise = response.text(ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn array_buffer_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_response(this, ec, |response, ec| {
        let promise = response.array_buffer(ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn bytes_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_response(this, ec, |response, ec| {
        let promise = response.bytes(ec)?;
        Ok(Types::value_from_object(promise))
    })
}

fn blob_method(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_response(this, ec, |response, ec| {
        let promise = crate::webidl::resolved_promise(
            <Types as JsTypes>::value_from_object(
                crate::webidl::bindings::create_interface_instance::<Types, crate::fileapi::Blob>(
                    response.blob(),
                    ec,
                )?,
            ),
            ec,
        )?;
        Ok(Types::value_from_object(promise))
    })
}
