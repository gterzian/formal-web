//! JS bindings glue for the URL Pattern Standard.
//!
//! <https://urlpattern.spec.whatwg.org/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;
use crate::url::{
    UrlPattern, UrlPatternComponentResult, UrlPatternInit, UrlPatternInput, UrlPatternMatchInput,
    UrlPatternMatchResult, UrlPatternOptions,
};
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface};
use crate::webidl::convert_js_to_usv_string;
use crate::webidl::dictionary::convert_js_to_dictionary;

type JsValue = <Types as JsTypes>::JsValue;

fn downcast(this: &JsValue, ec: &mut dyn ExecutionContext<Types>) -> Completion<UrlPattern, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a URLPattern"))?;
    ec.with_object_any(&object)
        .and_then(|data| data.downcast_ref::<UrlPattern>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a URLPattern"))
}

fn js_string(value: &str, ec: &mut dyn ExecutionContext<Types>) -> JsValue {
    ec.value_from_string(ec.js_string_from_str(value))
}

fn string_member(
    name: &str,
    access: &crate::webidl::dictionary::DictionaryAccess<Types>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<String>, Types> {
    let Some(value) = access.get_member(name, ec)? else {
        return Ok(None);
    };
    let string = convert_js_to_usv_string(value, ec)?;
    Ok(Some(string.to_rust_string()))
}

fn convert_js_to_url_pattern_init(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInit, Types> {
    let access = convert_js_to_dictionary::<Types>(value, ec)?;
    Ok(UrlPatternInit {
        protocol: string_member("protocol", &access, ec)?,
        username: string_member("username", &access, ec)?,
        password: string_member("password", &access, ec)?,
        hostname: string_member("hostname", &access, ec)?,
        port: string_member("port", &access, ec)?,
        pathname: string_member("pathname", &access, ec)?,
        search: string_member("search", &access, ec)?,
        hash: string_member("hash", &access, ec)?,
        base_url: string_member("baseURL", &access, ec)?,
    })
}

fn convert_js_to_url_pattern_input(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInput, Types> {
    if Types::value_as_object(&value).is_some()
        || Types::value_is_undefined(&value)
        || Types::value_is_null(&value)
    {
        return Ok(UrlPatternInput::Init(convert_js_to_url_pattern_init(
            &value, ec,
        )?));
    }
    let string = convert_js_to_usv_string(value, ec)?;
    Ok(UrlPatternInput::String(string.to_rust_string()))
}

fn convert_url_pattern_options(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternOptions, Types> {
    let access = convert_js_to_dictionary::<Types>(&value, ec)?;
    let mut options = UrlPatternOptions::default();
    if let Some(ignore_case) = access.get_member("ignoreCase", ec)? {
        options.ignore_case = ec.to_boolean(&ignore_case);
    }
    Ok(options)
}

fn optional_base_url(
    args: &[JsValue],
    index: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<String>, Types> {
    let Some(value) = args.get(index) else {
        return Ok(None);
    };
    if Types::value_is_undefined(value) {
        return Ok(None);
    }
    let string = convert_js_to_usv_string(value.clone(), ec)?;
    Ok(Some(string.to_rust_string()))
}

fn match_input_argument(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInput, Types> {
    let value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    convert_js_to_url_pattern_input(value, ec)
}

fn init_to_js_value(
    init: &UrlPatternInit,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = ec.create_plain_object(None);
    let members = [
        ("protocol", &init.protocol),
        ("username", &init.username),
        ("password", &init.password),
        ("hostname", &init.hostname),
        ("port", &init.port),
        ("pathname", &init.pathname),
        ("search", &init.search),
        ("hash", &init.hash),
        ("baseURL", &init.base_url),
    ];
    for (name, value) in members {
        if let Some(value) = value {
            let value = js_string(value, ec);
            ec.object_set_property(object.clone(), name, value)?;
        }
    }
    Ok(Types::value_from_object(object))
}

fn component_result_to_js_value(
    component: &UrlPatternComponentResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = ec.create_plain_object(None);
    let input_value = js_string(&component.input, ec);
    ec.object_set_property(object.clone(), "input", input_value)?;
    let groups = ec.create_plain_object(None);
    for (name, value) in &component.groups {
        let value = match value {
            Some(value) => js_string(value, ec),
            None => ec.value_undefined(),
        };
        ec.object_set_property(groups.clone(), name, value)?;
    }
    ec.object_set_property(object.clone(), "groups", Types::value_from_object(groups))?;
    Ok(Types::value_from_object(object))
}

fn match_result_to_js_value(
    result: &UrlPatternMatchResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = ec.create_plain_object(None);
    let inputs = ec.create_empty_array();
    for input in &result.inputs {
        let value = match input {
            UrlPatternMatchInput::String(value) => js_string(value, ec),
            UrlPatternMatchInput::Init(init) => init_to_js_value(init, ec)?,
        };
        ec.array_push(&inputs, value)?;
    }
    ec.object_set_property(object.clone(), "inputs", Types::value_from_object(inputs))?;
    let components = [
        ("protocol", &result.protocol),
        ("username", &result.username),
        ("password", &result.password),
        ("hostname", &result.hostname),
        ("port", &result.port),
        ("pathname", &result.pathname),
        ("search", &result.search),
        ("hash", &result.hash),
    ];
    for (name, component) in components {
        let value = component_result_to_js_value(component, ec)?;
        ec.object_set_property(object.clone(), name, value)?;
    }
    Ok(Types::value_from_object(object))
}

fn constructor_arguments(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(UrlPatternInput, Option<String>, UrlPatternOptions), Types> {
    let input_value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    let input = convert_js_to_url_pattern_input(input_value, ec)?;
    let has_base_url = match args.len() {
        0 | 1 => false,
        2 => args
            .get(1)
            .is_some_and(|value| Types::value_as_string(value).is_some()),
        _ => true,
    };
    if has_base_url {
        let base_value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
        let base_url = convert_js_to_usv_string(base_value, ec)?.to_rust_string();
        let options_value = args.get(2).cloned().unwrap_or_else(|| ec.value_undefined());
        let options = convert_url_pattern_options(options_value, ec)?;
        Ok((input, Some(base_url), options))
    } else {
        let options_value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
        let options = convert_url_pattern_options(options_value, ec)?;
        Ok((input, None, options))
    }
}

impl WebIdlInterface<Types> for UrlPattern {
    const NAME: &'static str = "URLPattern";

    fn constructor_length() -> usize {
        0
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let (input, base_url, options) = constructor_arguments(args, ec)?;
        UrlPattern::constructor(input, base_url, options, ec)
    }

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "protocol",
            getter: get_protocol,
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
            id: "username",
            getter: get_username,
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
            id: "password",
            getter: get_password,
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
            id: "hostname",
            getter: get_hostname,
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
            id: "port",
            getter: get_port,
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
            id: "pathname",
            getter: get_pathname,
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
            id: "search",
            getter: get_search,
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
            id: "hasRegExpGroups",
            getter: get_has_regexp_groups,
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
            id: "test",
            length: 0,
            method: test_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "exec",
            length: 0,
            method: exec_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

fn get_protocol(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.protocol(), ec))
}

fn get_username(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.username(), ec))
}

fn get_password(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.password(), ec))
}

fn get_hostname(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.hostname(), ec))
}

fn get_port(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.port(), ec))
}

fn get_pathname(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.pathname(), ec))
}

fn get_search(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.search(), ec))
}

fn get_hash(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(js_string(&pattern.hash(), ec))
}

fn get_has_regexp_groups(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    Ok(ec.value_from_bool(pattern.has_regexp_groups()))
}

fn test_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    let input = match_input_argument(args, ec)?;
    let base_url = optional_base_url(args, 1, ec)?;
    let matched = pattern.test(input, base_url, ec)?;
    Ok(ec.value_from_bool(matched))
}

fn exec_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let pattern = downcast(this, ec)?;
    let input = match_input_argument(args, ec)?;
    let base_url = optional_base_url(args, 1, ec)?;
    match pattern.exec(input, base_url, ec)? {
        Some(result) => match_result_to_js_value(&result, ec),
        None => Ok(ec.value_null()),
    }
}
