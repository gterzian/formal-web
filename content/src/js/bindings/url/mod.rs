//! JS bindings glue for the URL Standard.
//!
//! <https://url.spec.whatwg.org/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::blob::blob_from_js_value;
use crate::js::Types;
use crate::js::platform_objects::with_global_scope;
use crate::url::{Url, UrlSearchParams, UrlSearchParamsInit};
use crate::webidl::bindings::{
    AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface, create_interface_instance,
};
use crate::webidl::{USVString, convert_js_to_url_search_params_init, convert_js_to_usv_string};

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

fn undefined_value(
    args: &[JsValue],
    index: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> JsValue {
    args.get(index)
        .cloned()
        .unwrap_or_else(|| ec.value_undefined())
}

fn required_usv_string(
    args: &[JsValue],
    index: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<USVString, Types> {
    let Some(value) = args.get(index).cloned() else {
        return Err(ec.new_type_error("missing required argument"));
    };
    convert_js_to_usv_string(value, ec)
}

fn optional_usv_string(
    args: &[JsValue],
    index: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<USVString>, Types> {
    let value = undefined_value(args, index, ec);
    if Types::value_is_undefined(&value) {
        Ok(None)
    } else {
        convert_js_to_usv_string(value, ec).map(Some)
    }
}

fn js_string(value: &str, ec: &mut dyn ExecutionContext<Types>) -> JsValue {
    ec.value_from_string(ec.js_string_from_str(value))
}

impl WebIdlInterface<Types> for Url {
    const NAME: &'static str = "URL";

    fn constructor_length() -> usize {
        1
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let url = required_usv_string(args, 0, ec)?;
        let base = optional_usv_string(args, 1, ec)?;
        Url::constructor(url, base, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "href",
            getter: get_href,
            setter: Some(set_href),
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
            id: "origin",
            getter: get_origin,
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
            id: "protocol",
            getter: get_protocol,
            setter: Some(set_protocol),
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
            id: "username",
            getter: get_username,
            setter: Some(set_username),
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
            id: "password",
            getter: get_password,
            setter: Some(set_password),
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
            id: "host",
            getter: get_host,
            setter: Some(set_host),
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
            id: "hostname",
            getter: get_hostname,
            setter: Some(set_hostname),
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
            id: "port",
            getter: get_port,
            setter: Some(set_port),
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
            id: "pathname",
            getter: get_pathname,
            setter: Some(set_pathname),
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
            id: "search",
            getter: get_search,
            setter: Some(set_search),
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
            id: "searchParams",
            getter: get_search_params,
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
            id: "hash",
            getter: get_hash,
            setter: Some(set_hash),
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
            id: "parse",
            length: 1,
            method: parse_method,
            static_: true,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "createObjectURL",
            length: 1,
            method: create_object_url_method,
            static_: true,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "revokeObjectURL",
            length: 1,
            method: revoke_object_url_method,
            static_: true,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "canParse",
            length: 1,
            method: can_parse_method,
            static_: true,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "toJSON",
            length: 0,
            method: to_json_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "toString",
            length: 0,
            method: to_string_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

impl WebIdlInterface<Types> for UrlSearchParams {
    const NAME: &'static str = "URLSearchParams";

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let value = undefined_value(args, 0, ec);
        let init = if Types::value_is_undefined(&value) {
            UrlSearchParamsInit::String(USVString::empty())
        } else {
            convert_js_to_url_search_params_init(&value, ec)?
        };
        UrlSearchParams::constructor(init, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "size",
            getter: get_size,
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
            id: "append",
            length: 2,
            method: append_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "delete",
            length: 1,
            method: delete_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "get",
            length: 1,
            method: get_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "getAll",
            length: 1,
            method: get_all_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "has",
            length: 1,
            method: has_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "set",
            length: 2,
            method: set_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "sort",
            length: 0,
            method: sort_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "toString",
            length: 0,
            method: params_to_string_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

fn get_href(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.href(), ec))
}

fn set_href(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_href(value, ec)?;
    Ok(ec.value_undefined())
}

fn get_origin(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.origin(), ec))
}

fn get_protocol(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.protocol(), ec))
}

fn set_protocol(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_protocol(value);
    Ok(ec.value_undefined())
}

fn get_username(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.username(), ec))
}

fn set_username(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_username(value);
    Ok(ec.value_undefined())
}

fn get_password(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.password(), ec))
}

fn set_password(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_password(value);
    Ok(ec.value_undefined())
}

fn get_host(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.host(), ec))
}

fn set_host(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_host(value);
    Ok(ec.value_undefined())
}

fn get_hostname(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.hostname(), ec))
}

fn set_hostname(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_hostname(value);
    Ok(ec.value_undefined())
}

fn get_port(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.port(), ec))
}

fn set_port(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_port(value);
    Ok(ec.value_undefined())
}

fn get_pathname(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.pathname(), ec))
}

fn set_pathname(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_pathname(value);
    Ok(ec.value_undefined())
}

fn get_search(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.search(), ec))
}

fn set_search(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_search(value);
    Ok(ec.value_undefined())
}

fn get_search_params(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let params = url.search_params(ec)?;
    let reflector = params
        .reflector
        .clone()
        .ok_or_else(|| ec.new_type_error("URL searchParams has no reflector"))?;
    Ok(Types::value_from_object(reflector))
}

fn get_hash(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.hash(), ec))
}

fn set_hash(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    let value = required_usv_string(args, 0, ec)?;
    url.set_hash(value);
    Ok(ec.value_undefined())
}

fn parse_method(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = required_usv_string(args, 0, ec)?;
    let base = optional_usv_string(args, 1, ec)?;
    let parsed = Url::parse(url, base, ec)?;
    match parsed {
        None => Ok(ec.value_null()),
        Some(domain) => {
            let object = create_interface_instance::<Types, Url>(domain, ec)?;
            Ok(Types::value_from_object(object))
        }
    }
}

fn can_parse_method(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = required_usv_string(args, 0, ec)?;
    let base = optional_usv_string(args, 1, ec)?;
    Ok(ec.value_from_bool(Url::can_parse(url, base)))
}

fn to_json_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.to_json(), ec))
}

fn to_string_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let url = downcast::<Url>(this, ec, "URL")?;
    Ok(js_string(&url.href(), ec))
}

fn get_size(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    Ok(ec.value_from_number(f64::from(params.size())))
}

fn append_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    let name = required_usv_string(args, 0, ec)?;
    let value = required_usv_string(args, 1, ec)?;
    params.append(name, value);
    Ok(ec.value_undefined())
}

fn delete_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    let name = required_usv_string(args, 0, ec)?;
    let value = optional_usv_string(args, 1, ec)?;
    params.delete(name, value);
    Ok(ec.value_undefined())
}

fn get_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    let name = required_usv_string(args, 0, ec)?;
    match params.get(name) {
        Some(value) => Ok(js_string(&value, ec)),
        None => Ok(ec.value_null()),
    }
}

fn get_all_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    let name = required_usv_string(args, 0, ec)?;
    let values = params.get_all(name);
    let array = ec.create_empty_array();
    for value in values {
        let value = js_string(&value, ec);
        ec.array_push(&array, value)?;
    }
    Ok(Types::value_from_object(array))
}

fn has_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    let name = required_usv_string(args, 0, ec)?;
    let value = optional_usv_string(args, 1, ec)?;
    Ok(ec.value_from_bool(params.has(name, value)))
}

fn set_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    let name = required_usv_string(args, 0, ec)?;
    let value = required_usv_string(args, 1, ec)?;
    params.set(name, value);
    Ok(ec.value_undefined())
}

fn sort_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    params.sort();
    Ok(ec.value_undefined())
}

fn params_to_string_method(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let params = downcast::<UrlSearchParams>(this, ec, "URLSearchParams")?;
    Ok(js_string(&params.serialize(), ec))
}

fn create_object_url_method(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let Some(value) = args.first() else {
        return Err(ec.new_type_error("createObjectURL requires an object"));
    };
    let Some(blob) = blob_from_js_value(value, ec) else {
        return Err(ec.new_type_error("argument is not a Blob or MediaSource"));
    };
    let url = with_global_scope(ec, |global_scope, _ec| {
        Ok(global_scope.add_blob_url(blob.clone()))
    })?;
    Ok(js_string(&url, ec))
}

fn revoke_object_url_method(
    _this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let value = args
        .first()
        .cloned()
        .ok_or_else(|| ec.new_type_error("revokeObjectURL requires a URL"))?;
    let url = convert_js_to_usv_string(value, ec)?.to_rust_string();
    with_global_scope(ec, |global_scope, _ec| {
        global_scope.remove_blob_url(&url);
        Ok(())
    })?;
    Ok(ec.value_undefined())
}
