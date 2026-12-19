use ipc_messages::indexeddb::IdbKeyPath;
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::js::Types;

type JsValue = <Types as JsTypes>::JsValue;

/// Convert a JS value to an IDL keyPath option.
pub(crate) fn parse_key_path_option(
    value: Option<&JsValue>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbKeyPath, Types> {
    let Some(value) = value else {
        return Ok(IdbKeyPath::Null);
    };
    if Types::value_is_undefined(value) || Types::value_is_null(value) {
        return Ok(IdbKeyPath::Null);
    }
    if let Some(object) = Types::value_as_object(value) {
        if ec.is_array(value)? {
            let length_value = EcmascriptHost::get(ec, &object, "length")?;
            let length = Types::value_as_number(&length_value).unwrap_or(0.0) as u32;
            let mut parts = Vec::new();
            for index in 0..length {
                let key = ec.property_key_from_index(index);
                let item = ExecutionContext::get(ec, object.clone(), key)?;
                parts.push(ec.to_rust_string(item)?);
            }
            return Ok(IdbKeyPath::Array(parts));
        }
        let string = ec.to_rust_string(value.clone())?;
        return Ok(IdbKeyPath::String(string));
    }
    let string = ec.to_rust_string(value.clone())?;
    Ok(IdbKeyPath::String(string))
}

/// Convert a key path to the JS value the `keyPath` getters return.
pub(crate) fn key_path_to_js_value(
    key_path: &IdbKeyPath,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match key_path {
        IdbKeyPath::Null => Ok(ec.value_null()),
        IdbKeyPath::String(path) => Ok(ec.value_from_string(ec.js_string_from_str(path))),
        IdbKeyPath::Array(parts) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(parts.len() as f64);
            ec.set(array.clone(), length_key, length_value, true)?;
            for (index, part) in parts.iter().enumerate() {
                let value = ec.value_from_string(ec.js_string_from_str(part));
                let key = ec.property_key_from_index(index as u32);
                ec.set(array.clone(), key, value, true)?;
            }
            Ok(Types::value_from_object(array))
        }
    }
}
