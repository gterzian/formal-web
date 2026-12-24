//! JS bindings glue for the URL Pattern Standard.
//!
//! <https://urlpattern.spec.whatwg.org/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;
use crate::url_pattern::{
    UrlPattern, UrlPatternComponentResult, UrlPatternInit, UrlPatternInput, UrlPatternOptions,
    UrlPatternResult,
};
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface};
use crate::webidl::dictionary::convert_dictionary_to_js;
use crate::webidl::{
    convert_js_to_url_pattern_input, convert_js_to_url_pattern_options, convert_js_to_usv_string,
    convert_record_to_js,
};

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
    let mut members: Vec<(&str, JsValue)> = Vec::new();
    let fields = [
        ("baseURL", &init.base_url),
        ("hash", &init.hash),
        ("hostname", &init.hostname),
        ("password", &init.password),
        ("pathname", &init.pathname),
        ("port", &init.port),
        ("protocol", &init.protocol),
        ("search", &init.search),
        ("username", &init.username),
    ];
    for (name, value) in fields {
        if let Some(value) = value {
            members.push((name, js_string(value, ec)));
        }
    }
    let object = convert_dictionary_to_js(&members, ec)?;
    Ok(Types::value_from_object(object))
}

fn component_result_to_js_value(
    component: &UrlPatternComponentResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let mut groups = Vec::with_capacity(component.groups.len());
    for (name, value) in &component.groups {
        let value = match value {
            Some(value) => js_string(value, ec),
            None => ec.value_undefined(),
        };
        groups.push((name.clone(), value));
    }
    let groups = convert_record_to_js(&groups, ec)?;
    let input = js_string(&component.input, ec);
    let object = convert_dictionary_to_js(
        &[
            ("groups", Types::value_from_object(groups)),
            ("input", input),
        ],
        ec,
    )?;
    Ok(Types::value_from_object(object))
}

fn match_result_to_js_value(
    result: &UrlPatternResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let inputs = ec.create_empty_array();
    for input in &result.inputs {
        let value = match input {
            UrlPatternInput::String(value) => js_string(value, ec),
            UrlPatternInput::Init(init) => init_to_js_value(init, ec)?,
        };
        ec.array_push(&inputs, value)?;
    }
    let mut members: Vec<(&str, JsValue)> = Vec::new();
    let hash = component_result_to_js_value(&result.hash, ec)?;
    let hostname = component_result_to_js_value(&result.hostname, ec)?;
    let inputs_value = Types::value_from_object(inputs);
    let password = component_result_to_js_value(&result.password, ec)?;
    let pathname = component_result_to_js_value(&result.pathname, ec)?;
    let port = component_result_to_js_value(&result.port, ec)?;
    let protocol = component_result_to_js_value(&result.protocol, ec)?;
    let search = component_result_to_js_value(&result.search, ec)?;
    let username = component_result_to_js_value(&result.username, ec)?;
    members.extend([
        ("hash", hash),
        ("hostname", hostname),
        ("inputs", inputs_value),
        ("password", password),
        ("pathname", pathname),
        ("port", port),
        ("protocol", protocol),
        ("search", search),
        ("username", username),
    ]);
    let object = convert_dictionary_to_js(&members, ec)?;
    Ok(Types::value_from_object(object))
}

enum UrlPatternConstructorArguments {
    WithBaseUrl {
        input: UrlPatternInput,
        base_url: String,
        options: UrlPatternOptions,
    },
    WithOptions {
        input: UrlPatternInput,
        options: UrlPatternOptions,
    },
}

fn constructor_arguments(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternConstructorArguments, Types> {
    let input_value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    let input = convert_js_to_url_pattern_input(input_value, ec)?;
    let has_base_url = match args.len() {
        0 | 1 => false,
        2 => args.get(1).is_some_and(|value| {
            !Types::value_is_undefined(value)
                && !Types::value_is_null(value)
                && Types::value_as_object(value).is_none()
        }),
        _ => true,
    };
    if has_base_url {
        let base_value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
        let base_url = convert_js_to_usv_string(base_value, ec)?.to_rust_string();
        let options_value = args.get(2).cloned().unwrap_or_else(|| ec.value_undefined());
        let options = convert_js_to_url_pattern_options(&options_value, ec)?;
        Ok(UrlPatternConstructorArguments::WithBaseUrl {
            input,
            base_url,
            options,
        })
    } else {
        let options_value = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
        let options = convert_js_to_url_pattern_options(&options_value, ec)?;
        Ok(UrlPatternConstructorArguments::WithOptions { input, options })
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
        match constructor_arguments(args, ec)? {
            UrlPatternConstructorArguments::WithBaseUrl {
                input,
                base_url,
                options,
            } => UrlPattern::constructor(input, base_url, options, ec),
            UrlPatternConstructorArguments::WithOptions { input, options } => {
                UrlPattern::constructor_with_options(input, options, ec)
            }
        }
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
