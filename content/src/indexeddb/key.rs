//! Conversion between JavaScript values and IndexedDB keys, and between keys
//! and the values script observes.
//!
//! <https://w3c.github.io/IndexedDB/#key-construct>
//! <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
//! <https://w3c.github.io/IndexedDB/#convert-a-key-to-a-value>

use ipc_messages::indexeddb::{IdbKey, IdbKeyPath, IdbKeyRange};
use ipc_messages::safe_passing_of_structured_data::SerializedRecord;
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::html::structured_data::safe_passing_of_structured_data::{
    SerializeWithTransferResult, structured_deserialize_with_transfer,
};
use crate::js::Types;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
pub(crate) fn convert_value_to_key(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbKey, Types> {
    convert_value_to_key_inner(value, ec, 0)
}

fn convert_value_to_key_inner(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    depth: usize,
) -> Completion<IdbKey, Types> {
    if depth > 64 {
        return Err(dom_exception_named_value(
            "DataError",
            "the given key is not a valid key",
            ec,
        ));
    }
    if ec.value_is_proxy(value) {
        return Err(dom_exception_named_value(
            "DataError",
            "the given key is not a valid key",
            ec,
        ));
    }
    fn invalid_key(ec: &mut dyn ExecutionContext<Types>) -> JsValue {
        dom_exception_named_value("DataError", "the given key is not a valid key", ec)
    }
    if let Some(number) = Types::value_as_number(value) {
        if !number.is_nan() {
            return Ok(IdbKey::Number(if number == 0.0 { 0.0 } else { number }));
        }
        return Err(invalid_key(ec));
    }
    if Types::value_is_null(value)
        || Types::value_is_undefined(value)
        || Types::value_as_bool(value).is_some()
    {
        return Err(invalid_key(ec));
    }
    if let Some(string) = Types::value_as_string(value) {
        return Ok(IdbKey::String(ec.js_string_to_utf16(&string)));
    }
    let Some(object) = Types::value_as_object(value) else {
        return Err(invalid_key(ec));
    };
    if Types::object_is_date(&object) {
        let time = ec.get_date_value(&object).map_err(|_| invalid_key(ec))?;
        if !time.is_nan() {
            return Ok(IdbKey::Date(time));
        }
        return Err(invalid_key(ec));
    }
    if let Some(buffer) = Types::object_as_array_buffer(&object) {
        let bytes = ec
            .array_buffer_data(&buffer)
            .ok_or_else(|| invalid_key(ec))?;
        return Ok(IdbKey::Binary(bytes));
    }
    if let Some(typed_array) = Types::object_as_typed_array(&object) {
        let buffer = ec
            .typed_array_buffer(&typed_array)
            .map_err(|_| invalid_key(ec))?;
        let offset = ec
            .typed_array_byte_offset(&typed_array)
            .map_err(|_| invalid_key(ec))? as usize;
        let length = ec
            .typed_array_byte_length(&typed_array)
            .map_err(|_| invalid_key(ec))? as usize;
        let data = ec
            .array_buffer_data(&buffer)
            .ok_or_else(|| invalid_key(ec))?;
        let end = offset.checked_add(length).ok_or_else(|| invalid_key(ec))?;
        let slice = data.get(offset..end).ok_or_else(|| invalid_key(ec))?;
        return Ok(IdbKey::Binary(slice.to_vec()));
    }
    if let Some(data_view) = Types::object_as_data_view(&object) {
        let buffer = ec
            .data_view_buffer(&data_view)
            .map_err(|_| invalid_key(ec))?;
        let offset = ec
            .data_view_byte_offset(&data_view)
            .map_err(|_| invalid_key(ec))? as usize;
        let length = ec
            .data_view_byte_length(&data_view)
            .map_err(|_| invalid_key(ec))? as usize;
        let data = ec
            .array_buffer_data(&buffer)
            .ok_or_else(|| invalid_key(ec))?;
        let end = offset.checked_add(length).ok_or_else(|| invalid_key(ec))?;
        let slice = data.get(offset..end).ok_or_else(|| invalid_key(ec))?;
        return Ok(IdbKey::Binary(slice.to_vec()));
    }
    if ec.is_array(value)? {
        let length_value =
            EcmascriptHost::get(ec, &object, "length").map_err(|_| invalid_key(ec))?;
        let length = Types::value_as_number(&length_value).unwrap_or(0.0);
        if !(0.0..=9_007_199_254_740_991.0).contains(&length) {
            return Err(invalid_key(ec));
        }
        let mut items = Vec::with_capacity(length as usize);
        for index in 0..length as u32 {
            let property_key = ec.property_key_from_index(index);
            let item = ExecutionContext::get(ec, object.clone(), property_key)
                .map_err(|_| invalid_key(ec))?;
            items.push(convert_value_to_key_inner(&item, ec, depth + 1)?);
        }
        return Ok(IdbKey::Array(items));
    }
    Err(invalid_key(ec))
}

/// <https://w3c.github.io/IndexedDB/#convert-a-key-to-a-value>
pub(crate) fn convert_key_to_value(
    key: &IdbKey,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match key {
        IdbKey::Number(value) => Ok(ec.value_from_number(*value)),
        IdbKey::Date(value) => {
            let realm = ec.current_realm();
            let intrinsics = ec.realm_intrinsics(&realm);
            let argument = ec.value_from_number(*value);
            let date = ec.construct(intrinsics.date.clone(), &[argument], None)?;
            Ok(Types::value_from_object(date))
        }
        IdbKey::String(units) => Ok(ec.value_from_string(ec.js_string_from_utf16(units))),
        IdbKey::Binary(bytes) => {
            let realm = ec.current_realm();
            let intrinsics = ec.realm_intrinsics(&realm);
            let buffer = ec
                .allocate_array_buffer(intrinsics.array_buffer.clone(), bytes.len() as u64, None)
                .map_err(|_| ec.new_type_error("failed to allocate key buffer"))?;
            ec.set_buffer_bytes(&buffer, 0, bytes)?;
            Ok(Types::value_from_object(Types::object_from_array_buffer(
                buffer,
            )))
        }
        IdbKey::Array(items) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length = ec.value_from_number(items.len() as f64);
            ec.set(array.clone(), length_key, length, true)?;
            for (index, item) in items.iter().enumerate() {
                let value = convert_key_to_value(item, ec)?;
                let property_key = ec.property_key_from_index(index as u32);
                ec.set(array.clone(), property_key, value, true)?;
            }
            Ok(Types::value_from_object(array))
        }
    }
}

pub(crate) fn serialized_record_to_js_value(
    record: &SerializedRecord,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let serialized = SerializeWithTransferResult {
        serialized: record.clone(),
        transfer_data_holders: Vec::new(),
    };
    let target_realm = ec.value_undefined();
    let result = structured_deserialize_with_transfer(&serialized, &target_realm, ec)?;
    Ok(result.deserialized)
}

pub(crate) fn js_value_to_serialized_record(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<SerializedRecord, Types> {
    crate::html::structured_data::safe_passing_of_structured_data::structured_serialize_for_storage(
        value, ec,
    )
}

/// <https://w3c.github.io/IndexedDB/#key-range>
pub(crate) fn exact_key_range(key: IdbKey) -> IdbKeyRange {
    IdbKeyRange {
        lower: Some(key.clone()),
        upper: Some(key),
        lower_open: false,
        upper_open: false,
    }
}

#[allow(dead_code)]
pub(crate) fn js_object_identity_is_absent(_object: &JsObject) {}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum KeyPathExtraction {
    Failure,
    Invalid,
    Key(IdbKey),
}

fn serialized_record_to_key(record: &SerializedRecord) -> Option<IdbKey> {
    use ipc_messages::safe_passing_of_structured_data::PrimitiveValue;
    match record {
        SerializedRecord::Primitive(PrimitiveValue::Number(value)) => {
            if !value.is_nan() {
                Some(IdbKey::Number(if *value == 0.0 { 0.0 } else { *value }))
            } else {
                None
            }
        }
        SerializedRecord::Primitive(PrimitiveValue::String(units)) => {
            Some(IdbKey::String(units.clone()))
        }
        SerializedRecord::Number(value) => {
            if !value.is_nan() {
                Some(IdbKey::Number(*value))
            } else {
                None
            }
        }
        SerializedRecord::String(units) => Some(IdbKey::String(units.clone())),
        SerializedRecord::Date(value) => {
            if !value.is_nan() {
                Some(IdbKey::Date(*value))
            } else {
                None
            }
        }
        SerializedRecord::ArrayBuffer {
            data, byte_length, ..
        } => Some(IdbKey::Binary(
            data.iter().take(*byte_length as usize).copied().collect(),
        )),
        SerializedRecord::ArrayBufferView {
            constructor,
            buffer_serialized,
            byte_offset,
            byte_length,
            ..
        } => {
            let SerializedRecord::ArrayBuffer { data, .. } = buffer_serialized.as_ref() else {
                return None;
            };
            if constructor == "DataView" || constructor.ends_with("Array") {
                let start = *byte_offset as usize;
                let end = start.checked_add(*byte_length as usize)?;
                Some(IdbKey::Binary(data.get(start..end)?.to_vec()))
            } else {
                None
            }
        }
        SerializedRecord::Array {
            length, properties, ..
        } => {
            let mut items = Vec::with_capacity(*length as usize);
            for index in 0..*length {
                let key: Vec<u16> = index.to_string().encode_utf16().collect();
                let property = properties
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value)?;
                items.push(serialized_record_to_key(property)?);
            }
            Some(IdbKey::Array(items))
        }
        _ => None,
    }
}

fn lookup_serialized_property(record: &SerializedRecord, name: &str) -> Option<SerializedRecord> {
    use ipc_messages::safe_passing_of_structured_data::PrimitiveValue;
    if name == "length" && !matches!(record, SerializedRecord::Object(_)) {
        let length = match record {
            SerializedRecord::Primitive(PrimitiveValue::String(units)) => units.len() as f64,
            SerializedRecord::Array { length, .. } => *length as f64,
            SerializedRecord::ArrayBuffer {
                data, byte_length, ..
            } => data.len().min(*byte_length as usize) as f64,
            _ => {
                let key: Vec<u16> = name.encode_utf16().collect();
                let properties = match record {
                    SerializedRecord::Object(properties) => properties,
                    SerializedRecord::Array { properties, .. } => properties,
                    _ => return None,
                };
                return properties
                    .iter()
                    .find(|(property, _)| *property == key)
                    .map(|(_, value)| value.clone());
            }
        };
        return Some(SerializedRecord::Number(length));
    }
    let key: Vec<u16> = name.encode_utf16().collect();
    let properties = match record {
        SerializedRecord::Object(properties) => properties,
        SerializedRecord::Array { properties, .. } => properties,
        _ => return None,
    };
    properties
        .iter()
        .find(|(property, _)| *property == key)
        .map(|(_, value)| value.clone())
}

fn evaluate_path_on_record(
    record: &SerializedRecord,
    steps: &[&str],
    depth: usize,
) -> Result<SerializedRecord, KeyPathExtraction> {
    if depth > 32 {
        return Err(KeyPathExtraction::Failure);
    }
    let Some((first, rest)) = steps.split_first() else {
        return Ok(record.clone());
    };
    if matches!(record, SerializedRecord::BackReference(_)) {
        return Err(KeyPathExtraction::Failure);
    }
    let Some(value) = lookup_serialized_property(record, first) else {
        return Err(KeyPathExtraction::Failure);
    };
    if rest.is_empty() {
        Ok(value)
    } else {
        evaluate_path_on_record(&value, rest, depth + 1)
    }
}

/// <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>
pub(crate) fn extract_key_from_record(
    key_path: &IdbKeyPath,
    record: &SerializedRecord,
) -> KeyPathExtraction {
    match key_path {
        IdbKeyPath::Null => KeyPathExtraction::Failure,
        IdbKeyPath::String(path) => {
            if path.is_empty() {
                return match serialized_record_to_key(record) {
                    Some(key) => KeyPathExtraction::Key(key),
                    None => KeyPathExtraction::Invalid,
                };
            }
            let steps: Vec<&str> = path.split('.').collect();
            match evaluate_path_on_record(record, &steps, 0) {
                Ok(value) => match serialized_record_to_key(&value) {
                    Some(key) => KeyPathExtraction::Key(key),
                    None => KeyPathExtraction::Invalid,
                },
                Err(outcome) => outcome,
            }
        }
        IdbKeyPath::Array(parts) => {
            let mut keys = Vec::with_capacity(parts.len());
            for part in parts {
                let value = if part.is_empty() {
                    record.clone()
                } else {
                    let steps: Vec<&str> = part.split('.').collect();
                    match evaluate_path_on_record(record, &steps, 0) {
                        Ok(value) => value,
                        Err(outcome) => return outcome,
                    }
                };
                match serialized_record_to_key(&value) {
                    Some(key) => keys.push(key),
                    None => return KeyPathExtraction::Invalid,
                }
            }
            KeyPathExtraction::Key(IdbKey::Array(keys))
        }
    }
}

fn valid_identifier(identifier: &str) -> bool {
    let mut chars = identifier.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first == '$' || first == '_' || first.is_alphabetic())
        && chars.all(|ch| ch == '$' || ch == '_' || ch.is_alphanumeric())
}

/// <https://w3c.github.io/IndexedDB/#valid-key-path>
pub(crate) fn is_valid_key_path(key_path: &IdbKeyPath) -> bool {
    match key_path {
        IdbKeyPath::Null => false,
        IdbKeyPath::String(path) => path.is_empty() || path.split('.').all(valid_identifier),
        IdbKeyPath::Array(parts) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| part.is_empty() || part.split('.').all(valid_identifier))
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#check-that-a-key-could-be-injected-into-a-value>
pub(crate) fn can_inject_key_path(key_path: &IdbKeyPath, record: &SerializedRecord) -> bool {
    let IdbKeyPath::String(path) = key_path else {
        return false;
    };
    if path.is_empty() {
        return false;
    }
    let steps: Vec<&str> = path.split('.').collect();
    let mut current = record;
    for (index, step) in steps.iter().enumerate() {
        let is_last = index + 1 == steps.len();
        let key: Vec<u16> = step.encode_utf16().collect();
        let properties = match current {
            SerializedRecord::Object(properties) => properties,
            SerializedRecord::Array { properties, .. } => properties,
            _ => return false,
        };
        let existing = properties.iter().find(|(name, _)| *name == key);
        if is_last {
            return existing.is_none();
        }
        match existing {
            Some((_, value)) => {
                if !matches!(
                    value,
                    SerializedRecord::Object(_) | SerializedRecord::Array { .. }
                ) {
                    return false;
                }
                current = value;
            }
            None => return true,
        }
    }
    false
}
