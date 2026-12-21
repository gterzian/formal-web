//! <https://w3c.github.io/IndexedDB/#key-construct>
//!
//! <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
//!
//! <https://w3c.github.io/IndexedDB/#convert-a-key-to-a-value>
//!
//! <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>
//!
//! <https://w3c.github.io/IndexedDB/#check-that-a-key-could-be-injected-into-a-value>

use ipc_messages::indexeddb::{IdbKey, IdbKeyPath, IdbKeyRange};
use ipc_messages::safe_passing_of_structured_data::{
    PrimitiveValue, SerializedRecord, SerializedRecordGraph,
};
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::html::structured_data::safe_passing_of_structured_data::{
    SerializeWithTransferResult, structured_deserialize_with_transfer,
    structured_serialize_for_storage,
};
use crate::js::Types;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
pub(crate) fn convert_value_to_key(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<IdbKey, Types> {
    // Note: the steps run in convert_value_to_key_inner, which passes the recursion depth standing in for the seen set.
    convert_value_to_key_inner(value, ec, 0)
}

/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
fn convert_value_to_key_inner(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    depth: usize,
) -> Completion<IdbKey, Types> {
    // Step 1: If seen was not given, then let seen be a new empty set.
    // Note: the recursion depth limit stands in for the seen set; a cycle fails as an invalid key.
    // Step 2: If seen contains input, then return "invalid value".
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
    // Step 3: Jump to the appropriate step below:
    if let Some(number) = Types::value_as_number(value) {
        // Step 3.1: If input is NaN then return "invalid value".
        if !number.is_nan() {
            // Step 3.2: Otherwise, return a new key with type number and value input.
            return Ok(IdbKey::Number(if number == 0.0 { 0.0 } else { number }));
        }
        return Err(invalid_key(ec));
    }
    if Types::value_is_null(value)
        || Types::value_is_undefined(value)
        || Types::value_as_bool(value).is_some()
    {
        // Step 3: Jump to the appropriate step below: Otherwise Return "invalid type".
        return Err(invalid_key(ec));
    }
    if let Some(string) = Types::value_as_string(value) {
        // Step 3.6: Return a new key with type string and value input.
        return Ok(IdbKey::String(ec.js_string_to_utf16(&string)));
    }
    let Some(object) = Types::value_as_object(value) else {
        return Err(invalid_key(ec));
    };
    if Types::object_is_date(&object) {
        // Step 3.3: Let ms be the value of input’s [[DateValue]] internal slot.
        let time = ec.get_date_value(&object).map_err(|_| invalid_key(ec))?;
        // Step 3.4: If ms is NaN then return "invalid value".
        if !time.is_nan() {
            // Step 3.5: Otherwise, return a new key with type date and value ms.
            return Ok(IdbKey::Date(time));
        }
        return Err(invalid_key(ec));
    }
    if let Some(buffer) = Types::object_as_array_buffer(&object) {
        // Step 3.7: If IsSharedArrayBuffer(input’s underlying buffer) is true, then return "invalid type".
        // Step 3.8: If input is detached then return "invalid value".
        // Step 3.9: Let bytes be the result of getting a copy of the bytes held by the buffer source input.
        let bytes = ec
            .array_buffer_data(&buffer)
            .ok_or_else(|| invalid_key(ec))?;
        // Step 3.10: Return a new key with type binary and value bytes.
        return Ok(IdbKey::Binary(bytes));
    }
    if let Some(typed_array) = Types::object_as_typed_array(&object) {
        // Step 3.7: If IsSharedArrayBuffer(input’s underlying buffer) is true, then return "invalid type".
        // Step 3.8: If input is detached then return "invalid value".
        let buffer = ec
            .typed_array_buffer(&typed_array)
            .map_err(|_| invalid_key(ec))?;
        let offset = ec
            .typed_array_byte_offset(&typed_array)
            .map_err(|_| invalid_key(ec))? as usize;
        let length = ec
            .typed_array_byte_length(&typed_array)
            .map_err(|_| invalid_key(ec))? as usize;
        // Step 3.9: Let bytes be the result of getting a copy of the bytes held by the buffer source input.
        let data = ec
            .array_buffer_data(&buffer)
            .ok_or_else(|| invalid_key(ec))?;
        let end = offset.checked_add(length).ok_or_else(|| invalid_key(ec))?;
        let slice = data.get(offset..end).ok_or_else(|| invalid_key(ec))?;
        // Step 3.10: Return a new key with type binary and value bytes.
        return Ok(IdbKey::Binary(slice.to_vec()));
    }
    if let Some(data_view) = Types::object_as_data_view(&object) {
        // Step 3.7: If IsSharedArrayBuffer(input’s underlying buffer) is true, then return "invalid type".
        // Step 3.8: If input is detached then return "invalid value".
        let buffer = ec
            .data_view_buffer(&data_view)
            .map_err(|_| invalid_key(ec))?;
        let offset = ec
            .data_view_byte_offset(&data_view)
            .map_err(|_| invalid_key(ec))? as usize;
        let length = ec
            .data_view_byte_length(&data_view)
            .map_err(|_| invalid_key(ec))? as usize;
        // Step 3.9: Let bytes be the result of getting a copy of the bytes held by the buffer source input.
        let data = ec
            .array_buffer_data(&buffer)
            .ok_or_else(|| invalid_key(ec))?;
        let end = offset.checked_add(length).ok_or_else(|| invalid_key(ec))?;
        let slice = data.get(offset..end).ok_or_else(|| invalid_key(ec))?;
        // Step 3.10: Return a new key with type binary and value bytes.
        return Ok(IdbKey::Binary(slice.to_vec()));
    }
    if ec.is_array(value)? {
        // Step 3.11: Let len be ? ToLength( ? Get(input, "length")).
        let length_value = EcmascriptHost::get(ec, &object, "length")?;
        let length = Types::value_as_number(&length_value).unwrap_or(0.0);
        if !(0.0..=u32::MAX as f64).contains(&length) {
            return Err(invalid_key(ec));
        }
        // Step 3.12: Append input to seen.
        // Step 3.13: Let keys be a new empty list.
        let mut items = Vec::new();
        // Step 3.14: Let index be 0.
        // Step 3.15: While index is less than len:
        let mut index = 0u32;
        while u64::from(index) < length as u64 {
            // Step 3.15.1: Let hop be ? HasOwnProperty(input, index).
            let property_key = ec.property_key_from_index(index);
            let hop = ec.has_own_property(object.clone(), property_key.clone())?;
            // Step 3.15.2: If hop is false, return "invalid value".
            if !hop {
                return Err(invalid_key(ec));
            }
            // Step 3.15.3: Let entry be ? Get(input, index).
            let item = ExecutionContext::get(ec, object.clone(), property_key)?;
            // Step 3.15.4: Let key be the result of converting a value to a key with arguments entry and seen.
            // Step 3.15.5: ReturnIfAbrupt(key).
            // Step 3.15.6: If key is "invalid value" or "invalid type" abort these steps and return "invalid value".
            // Step 3.15.7: Append key to keys.
            items.push(convert_value_to_key_inner(&item, ec, depth + 1)?);
            // Step 3.15.8: Increase index by 1.
            index += 1;
        }
        // Step 3.16: Return a new array key with value keys.
        return Ok(IdbKey::Array(items));
    }
    Err(invalid_key(ec))
}

/// <https://w3c.github.io/IndexedDB/#compare-two-keys>
pub(crate) fn compare_two_keys(first: &IdbKey, second: &IdbKey) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    // Step 1: Let ta be the type of a.
    // Step 2: Let tb be the type of b.
    fn rank(key: &IdbKey) -> u8 {
        match key {
            IdbKey::Number(_) => 0,
            IdbKey::Date(_) => 1,
            IdbKey::String(_) => 2,
            IdbKey::Binary(_) => 3,
            IdbKey::Array(_) => 4,
        }
    }
    let (first_rank, second_rank) = (rank(first), rank(second));
    // Step 3: If ta does not equal tb, then run these steps:
    // Step 3.1: If ta is array, then return 1.
    // Step 3.2: If tb is array, then return -1.
    // Step 3.3: If ta is binary, then return 1.
    // Step 3.4: If tb is binary, then return -1.
    // Step 3.5: If ta is string, then return 1.
    // Step 3.6: If tb is string, then return -1.
    // Step 3.7: If ta is date, then return 1.
    // Step 3.8: Assert: tb is date.
    // Step 3.9: Return -1.
    if first_rank != second_rank {
        return first_rank.cmp(&second_rank);
    }
    // Step 4: Let va be the value of a.
    // Step 5: Let vb be the value of b.
    // Step 6: Switch on ta:
    match (first, second) {
        // Step 6.1: If va is greater than vb, then return 1.
        // Step 6.2: If va is less than vb, then return -1.
        // Step 6.3: Return 0.
        (IdbKey::Number(first), IdbKey::Number(second)) => {
            first.partial_cmp(second).unwrap_or(Ordering::Equal)
        }
        (IdbKey::Date(first), IdbKey::Date(second)) => {
            first.partial_cmp(second).unwrap_or(Ordering::Equal)
        }
        // Step 6.4: If va is code unit less than vb, then return -1.
        // Step 6.5: If vb is code unit less than va, then return 1.
        // Step 6.6: Return 0.
        (IdbKey::String(first), IdbKey::String(second)) => first.cmp(second),
        // Step 6.7: If va is byte less than vb, then return -1.
        // Step 6.8: If vb is byte less than va, then return 1.
        // Step 6.9: Return 0.
        (IdbKey::Binary(first), IdbKey::Binary(second)) => first.cmp(second),
        (IdbKey::Array(first), IdbKey::Array(second)) => {
            // Step 6.10: Let length be the lesser of va’s size and vb’s size.
            let length = first.len().min(second.len());
            // Step 6.11: Let i be 0.
            let mut index = 0;
            // Step 6.12: While i is less than length, then:
            while index < length {
                // Step 6.12.1: Let c be the result of recursively comparing two keys with va[i] and vb[i].
                let outcome = compare_two_keys(&first[index], &second[index]);
                // Step 6.12.2: If c is not 0, return c.
                if outcome != Ordering::Equal {
                    return outcome;
                }
                // Step 6.12.3: Increase i by 1.
                index += 1;
            }
            // Step 6.13: If va’s size is greater than vb’s size, then return 1.
            // Step 6.14: If va’s size is less than vb’s size, then return -1.
            // Step 6.15: Return 0.
            first.len().cmp(&second.len())
        }
        _ => Ordering::Equal,
    }
}

/// <https://w3c.github.io/IndexedDB/#convert-a-key-to-a-value>
pub(crate) fn convert_key_to_value(
    key: &IdbKey,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: Let type be key’s type.
    // Step 2: Let value be key’s value.
    // Step 3: Switch on type:
    match key {
        IdbKey::Number(value) => {
            // Step 3: Switch on type: number — Return an ECMAScript Number value equal to value
            Ok(ec.value_from_number(*value))
        }
        IdbKey::String(units) => {
            // Step 3: Switch on type: string — Return an ECMAScript String value equal to value
            Ok(ec.value_from_string(ec.js_string_from_utf16(units)))
        }
        IdbKey::Date(value) => {
            // Step 3.1: Let date be the result of executing the ECMAScript Date constructor with the single argument value.
            let realm = ec.current_realm();
            let intrinsics = ec.realm_intrinsics(&realm);
            let argument = ec.value_from_number(*value);
            let date = ec.construct(intrinsics.date.clone(), &[argument], None)?;
            // Step 3.2: Assert: date is not an abrupt completion.
            // Step 3.3: Return date.
            Ok(Types::value_from_object(date))
        }
        IdbKey::Binary(bytes) => {
            // Step 3.4: Let len be value’s length.
            // Step 3.5: Let buffer be the result of executing the ECMAScript ArrayBuffer constructor with len.
            let realm = ec.current_realm();
            let intrinsics = ec.realm_intrinsics(&realm);
            let buffer = ec
                .allocate_array_buffer(intrinsics.array_buffer.clone(), bytes.len() as u64, None)
                .map_err(|_| ec.new_type_error("failed to allocate key buffer"))?;
            // Step 3.6: Assert: buffer is not an abrupt completion.
            // Step 3.7: Set the entries in buffer’s [[ArrayBufferData]] internal slot to the entries in value.
            ec.set_buffer_bytes(&buffer, 0, bytes)?;
            // Step 3.8: Return buffer.
            Ok(Types::value_from_object(Types::object_from_array_buffer(
                buffer,
            )))
        }
        IdbKey::Array(items) => {
            // Step 3.9: Let array be the result of executing the ECMAScript Array constructor with no arguments.
            let array = ec.create_empty_array();
            // Step 3.10: Assert: array is not an abrupt completion.
            // Step 3.11: Let len be value’s size.
            let length_key = ec.property_key_from_str("length");
            let length = ec.value_from_number(items.len() as f64);
            ec.create_data_property(array.clone(), length_key, length)?;
            // Step 3.12: Let index be 0.
            // Step 3.13: While index is less than len:
            for (index, item) in items.iter().enumerate() {
                // Step 3.13.1: Let entry be the result of converting a key to a value with value[index].
                let value = convert_key_to_value(item, ec)?;
                // Step 3.13.2: Let status be CreateDataProperty(array, index, entry).
                let property_key = ec.property_key_from_index(index as u32);
                ec.create_data_property(array.clone(), property_key, value)?;
                // Step 3.13.3: Assert: status is true.
                // Step 3.13.4: Increase index by 1.
            }
            // Step 3.14: Return array.
            Ok(Types::value_from_object(array))
        }
    }
}

/// Deserializes a stored record for the retrieval operations (<https://html.spec.whatwg.org/multipage/structured-data.html#structureddeserialize>).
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

/// Serializes a value for storage (<https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeforstorage>).
pub(crate) fn js_value_to_serialized_record(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<SerializedRecord, Types> {
    structured_serialize_for_storage(value, ec)
}

/// Builds the key range containing only key (<https://w3c.github.io/IndexedDB/#key-range>).
pub(crate) fn exact_key_range(key: IdbKey) -> IdbKeyRange {
    IdbKeyRange {
        lower: Some(key.clone()),
        upper: Some(key),
        lower_open: false,
        upper_open: false,
    }
}

/// The result of extracting a key from a value using a key path (<https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum KeyPathExtraction {
    Failure,

    Invalid,

    Key(IdbKey),
}

fn record_identity(record: &SerializedRecord) -> usize {
    std::ptr::from_ref(record) as usize
}

fn serialized_array_index(name: &[u16]) -> Option<u64> {
    if name.is_empty() {
        return None;
    }
    if name.len() == 1 && name[0] == u16::from(b'0') {
        return Some(0);
    }
    if name[0] == u16::from(b'0') {
        return None;
    }
    let mut value: u64 = 0;
    for &unit in name {
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
            return None;
        }
        value = value.checked_mul(10)?;
        value = value.checked_add(u64::from(unit - u16::from(b'0')))?;
        if value >= u64::from(u32::MAX) {
            return None;
        }
    }
    Some(value)
}

fn serialized_indexed_array_properties<'r>(
    properties: &'r [(Vec<u16>, SerializedRecord)],
    length: u64,
) -> Vec<(u64, &'r SerializedRecord)> {
    let mut indexed: Vec<(u64, &'r SerializedRecord)> = properties
        .iter()
        .filter_map(|(name, value)| {
            let index = serialized_array_index(name)?;
            (index < length).then_some((index, value))
        })
        .collect();
    indexed.sort_by_key(|(index, _)| *index);
    indexed
}

fn serialized_record_to_key_in_graph<'a, 'r>(
    graph: &SerializedRecordGraph<'a>,
    record: &'r SerializedRecord,
    active: &mut Vec<usize>,
) -> Option<IdbKey>
where
    'a: 'r,
{
    let record = graph.resolve(record)?;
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
            let SerializedRecord::ArrayBuffer { data, .. } = graph.resolve(buffer_serialized)?
            else {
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
            let identity = record_identity(record);
            if active.contains(&identity) {
                return None;
            }
            active.push(identity);
            let indexed = serialized_indexed_array_properties(properties, *length);
            let outcome = (|| {
                if indexed.len() as u64 != *length {
                    return None;
                }
                let mut items = Vec::with_capacity(indexed.len());
                for (position, (index, property)) in indexed.into_iter().enumerate() {
                    if index != position as u64 {
                        return None;
                    }
                    items.push(serialized_record_to_key_in_graph(graph, property, active)?);
                }
                Some(IdbKey::Array(items))
            })();
            active.pop();
            outcome
        }
        _ => None,
    }
}

fn serialized_record_to_multientry_key<'a, 'r>(
    graph: &SerializedRecordGraph<'a>,
    record: &'r SerializedRecord,
    active: &mut Vec<usize>,
) -> Option<IdbKey>
where
    'a: 'r,
{
    let record = graph.resolve(record)?;
    // Step 1: If input is an Array exotic object, then:
    if let SerializedRecord::Array {
        length, properties, ..
    } = record
    {
        let identity = record_identity(record);
        if active.contains(&identity) {
            return None;
        }
        active.push(identity);
        // Step 1.2: Let seen be a new set containing only input.
        // Step 1.3: Let keys be a new empty list.
        let mut keys = Vec::new();
        // Step 1.4: Let index be 0.
        // Step 1.5: While index is less than len:
        // Note: reading an absent array index yields undefined, which converts to invalid type, so only present index properties are iterated.
        for (_, entry) in serialized_indexed_array_properties(properties, *length) {
            // Step 1.5.1: Let entry be Get(input, index).
            // Step 1.5.2: If entry is not an abrupt completion, then:
            // Step 1.5.2.1: Let key be the result of converting a value to a key with arguments entry and seen.
            let key = serialized_record_to_key_in_graph(graph, entry, active);
            // Step 1.5.2.2: If key is not "invalid value" or "invalid type" or an abrupt completion, and there is no item in keys equal to key, then append key to keys.
            if let Some(key) = key
                && keys
                    .iter()
                    .all(|existing| compare_two_keys(existing, &key) != std::cmp::Ordering::Equal)
            {
                keys.push(key);
            }
        }
        active.pop();
        // Step 1.6: Return a new array key with value set to keys.
        return Some(IdbKey::Array(keys));
    }
    // Step 2: Otherwise, return the result of converting a value to a key with argument input.
    serialized_record_to_key_in_graph(graph, record, active)
}

/// Looks up one identifier of a key path on a serialized record (<https://w3c.github.io/IndexedDB/#evaluate-a-key-path-on-a-value>).
fn lookup_serialized_property(record: &SerializedRecord, name: &str) -> Option<SerializedRecord> {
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
        return Some(SerializedRecord::Primitive(PrimitiveValue::Number(length)));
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

/// <https://w3c.github.io/IndexedDB/#evaluate-a-key-path-on-a-value>
fn evaluate_a_key_path_on_a_value(
    graph: &SerializedRecordGraph<'_>,
    key_path: &IdbKeyPath,
    record: &SerializedRecord,
) -> KeyPathEvaluation {
    // Step 1: If keyPath is a list of strings, then:
    if let IdbKeyPath::Array(parts) = key_path {
        // Step 1.1: Let result be a new Array object created as if by the expression [].
        let mut properties = Vec::with_capacity(parts.len());
        // Step 1.2: Let i be 0.
        // Step 1.3: For each item of keyPath:
        for (index, part) in parts.iter().enumerate() {
            // Step 1.3.1: Let key be the result of recursively evaluating a key path on a value with item and value.
            let value = match evaluate_a_key_path_on_a_value(
                graph,
                &IdbKeyPath::String(part.clone()),
                record,
            ) {
                // Step 1.3.3: If key is failure, abort the overall algorithm and return failure.
                KeyPathEvaluation::Failure => return KeyPathEvaluation::Failure,
                KeyPathEvaluation::Value(value) => value,
            };
            // Step 1.3.2: Assert: key is not an abrupt completion.
            // Step 1.3.4: Let p be ! ToString(i).
            let property: Vec<u16> = index.to_string().encode_utf16().collect();
            // Step 1.3.5: Let status be CreateDataProperty(result, p, key).
            properties.push((property, value));
            // Step 1.3.6: Assert: status is true.
            // Step 1.3.7: Increase i by 1.
        }
        // Step 1.4: Return result.
        return KeyPathEvaluation::Value(SerializedRecord::Array {
            length: parts.len() as u64,
            properties,
        });
    }
    let IdbKeyPath::String(path) = key_path else {
        return KeyPathEvaluation::Failure;
    };
    // Step 2: If keyPath is the empty string, return value and skip the remaining steps.
    if path.is_empty() {
        return KeyPathEvaluation::Value(record.clone());
    }
    // Step 3: Let identifiers be the result of strictly splitting keyPath on U+002E FULL STOP characters (.).
    let identifiers: Vec<&str> = path.split('.').collect();
    let mut current = record.clone();
    // Step 4: For each identifier of identifiers, jump to the appropriate step below:
    for identifier in identifiers {
        let Some(resolved) = graph.resolve(&current) else {
            return KeyPathEvaluation::Failure;
        };
        // Step 4.1: If Type(value) is not Object, return failure.
        // Step 4.2: Let hop be ! HasOwnProperty(value, identifier).
        // Step 4.3: If hop is false, return failure.
        // Step 4.4: Let value be ! Get(value, identifier).
        // Step 4.5: If value is undefined, return failure.
        // Note: Blob and File type-specific properties are not available on a serialized record.
        let Some(value) = lookup_serialized_property(resolved, identifier) else {
            return KeyPathEvaluation::Failure;
        };
        if matches!(
            value,
            SerializedRecord::Primitive(PrimitiveValue::Undefined)
        ) {
            return KeyPathEvaluation::Failure;
        }
        current = value;
    }
    // Step 5: Assert: value is not an abrupt completion.
    // Step 6: Return value.
    KeyPathEvaluation::Value(current)
}

/// The result of <https://w3c.github.io/IndexedDB/#evaluate-a-key-path-on-a-value> over a serialized record.
enum KeyPathEvaluation {
    Failure,

    Value(SerializedRecord),
}

/// <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>
pub(crate) fn extract_a_key_from_a_value_using_a_key_path(
    key_path: &IdbKeyPath,
    record: &SerializedRecord,
    multi_entry: bool,
) -> KeyPathExtraction {
    let graph = SerializedRecordGraph::new(record);
    // Step 1: Let r be the result of evaluating a key path on a value with value and keyPath. Rethrow any exceptions.
    let evaluated = evaluate_a_key_path_on_a_value(&graph, key_path, record);
    // Step 2: If r is failure, return failure.
    let value = match evaluated {
        KeyPathEvaluation::Failure => return KeyPathExtraction::Failure,
        KeyPathEvaluation::Value(value) => value,
    };
    // Step 3: Let key be the result of converting a value to a key with r if the multiEntry flag is false, and the result of converting a value to a multiEntry key with r otherwise. Rethrow any exceptions.
    let mut active = Vec::new();
    let key = if multi_entry {
        serialized_record_to_multientry_key(&graph, &value, &mut active)
    } else {
        serialized_record_to_key_in_graph(&graph, &value, &mut active)
    };
    // Step 4: If key is "invalid value" or "invalid type", return invalid.
    let Some(key) = key else {
        return KeyPathExtraction::Invalid;
    };
    // Step 5: Return key.
    KeyPathExtraction::Key(key)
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
pub(crate) fn check_that_a_key_could_be_injected_into_a_value(
    key_path: &IdbKeyPath,
    record: &SerializedRecord,
) -> bool {
    let IdbKeyPath::String(path) = key_path else {
        return false;
    };
    // Step 1: Let identifiers be the result of strictly splitting keyPath on U+002E FULL STOP characters (.).
    let mut identifiers: Vec<&str> = path.split('.').collect();
    // Step 2: Assert: identifiers is not empty.
    if identifiers.is_empty() {
        return false;
    }
    // Step 3: Remove the last item of identifiers.
    if identifiers.pop().is_none() {
        return false;
    }
    let mut current = record;
    // Step 4: For each remaining identifier of identifiers, if any:
    for identifier in identifiers {
        let key: Vec<u16> = identifier.encode_utf16().collect();
        // Step 4.1: If value is not an Object or an Array, return false.
        let properties = match current {
            SerializedRecord::Object(properties) => properties,
            SerializedRecord::Array { properties, .. } => properties,
            _ => return false,
        };
        // Step 4.2: Let hop be ! HasOwnProperty(value, identifier).
        let existing = properties.iter().find(|(name, _)| *name == key);
        // Step 4.3: If hop is false, return true.
        let Some((_, value)) = existing else {
            return true;
        };
        // Step 4.4: Let value be ! Get(value, identifier).
        current = value;
    }
    // Step 5: Return true if value is an Object or an Array, or false otherwise.
    matches!(
        current,
        SerializedRecord::Object(_) | SerializedRecord::Array { .. }
    )
}
