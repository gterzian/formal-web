//! <https://w3c.github.io/IndexedDB/#key-construct>
//!
//! <https://w3c.github.io/IndexedDB/#compare-two-keys>
//!
//! <https://w3c.github.io/IndexedDB/#key-path-construct>
//!
//! <https://w3c.github.io/IndexedDB/#evaluate-a-key-path-on-a-value>

use ipc_messages::indexeddb::{IdbIndexSchema, IdbKey, IdbKeyPath};
use ipc_messages::safe_passing_of_structured_data::{
    PrimitiveValue, SerializedRecord, SerializedRecordGraph,
};

/// <https://w3c.github.io/IndexedDB/#compare-two-keys>
pub(crate) fn compare_keys(first: &IdbKey, second: &IdbKey) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    fn type_rank(key: &IdbKey) -> u8 {
        match key {
            IdbKey::Number(_) => 0,
            IdbKey::Date(_) => 1,
            IdbKey::String(_) => 2,
            IdbKey::Binary(_) => 3,
            IdbKey::Array(_) => 4,
        }
    }

    fn compare_numbers(first: f64, second: f64) -> Ordering {
        first.partial_cmp(&second).unwrap_or(Ordering::Equal)
    }

    // Step 1: Let ta be the type of a.
    // Step 2: Let tb be the type of b.
    let first_rank = type_rank(first);
    let second_rank = type_rank(second);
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
        (IdbKey::Number(a), IdbKey::Number(b)) => {
            // Step 6.1: If va is greater than vb, then return 1.
            // Step 6.2: If va is less than vb, then return -1.
            // Step 6.3: Return 0.
            compare_numbers(*a, *b)
        }
        (IdbKey::Date(a), IdbKey::Date(b)) => {
            // Step 6.1: If va is greater than vb, then return 1.
            // Step 6.2: If va is less than vb, then return -1.
            // Step 6.3: Return 0.
            compare_numbers(*a, *b)
        }
        (IdbKey::String(a), IdbKey::String(b)) => {
            // Step 6.4: If va is code unit less than vb, then return -1.
            // Step 6.5: If vb is code unit less than va, then return 1.
            // Step 6.6: Return 0.
            compare_utf16(a, b)
        }
        (IdbKey::Binary(a), IdbKey::Binary(b)) => {
            // Step 6.7: If va is byte less than vb, then return -1.
            // Step 6.8: If vb is byte less than va, then return 1.
            // Step 6.9: Return 0.
            compare_bytes(a, b)
        }
        (IdbKey::Array(a), IdbKey::Array(b)) => {
            // Step 6.10: Let length be the lesser of va’s size and vb’s size.
            // Step 6.11: Let i be 0.
            let length = a.len().min(b.len());
            let mut index = 0;
            // Step 6.12: While i is less than length, then:
            while index < length {
                // Step 6.12.1: Let c be the result of recursively comparing two keys with va[i] and vb[i].
                let order = compare_keys(&a[index], &b[index]);
                // Step 6.12.2: If c is not 0, return c.
                if order != Ordering::Equal {
                    return order;
                }
                // Step 6.12.3: Increase i by 1.
                index += 1;
            }
            // Step 6.13: If va’s size is greater than vb’s size, then return 1.
            // Step 6.14: If va’s size is less than vb’s size, then return -1.
            // Step 6.15: Return 0.
            a.len().cmp(&b.len())
        }
        _ => Ordering::Equal,
    }
}

fn compare_utf16(first: &[u16], second: &[u16]) -> std::cmp::Ordering {
    for (a, b) in first.iter().zip(second.iter()) {
        let order = a.cmp(b);
        if order != std::cmp::Ordering::Equal {
            return order;
        }
    }
    first.len().cmp(&second.len())
}

fn compare_bytes(first: &[u8], second: &[u8]) -> std::cmp::Ordering {
    first.cmp(second)
}

/// The order-preserving key encoding of the storage section of the design
/// document: each key is a BLOB that sorts byte-wise in key order.
pub(crate) fn encode_key(key: &IdbKey) -> Vec<u8> {
    let mut out = Vec::new();
    encode_key_into(key, &mut out);
    out
}

fn encode_number_body(value: f64, out: &mut Vec<u8>) {
    let normalized = if value == 0.0 { 0.0 } else { value };
    let bits = normalized.to_bits();
    let ordered = if normalized.is_sign_negative() {
        !bits
    } else {
        bits | (1u64 << 63)
    };
    out.extend_from_slice(&ordered.to_be_bytes());
}

fn encode_escaped_byte(byte: u8, out: &mut Vec<u8>) {
    if byte == 0 {
        out.push(0);
        out.push(0xFF);
    } else {
        out.push(byte);
    }
}

fn encode_escaped_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    for byte in bytes {
        encode_escaped_byte(*byte, out);
    }
    out.push(0);
    out.push(0);
}

fn encode_key_into(key: &IdbKey, out: &mut Vec<u8>) {
    match key {
        IdbKey::Number(value) => {
            out.push(0x10);
            encode_number_body(*value, out);
        }
        IdbKey::Date(value) => {
            out.push(0x20);
            encode_number_body(*value, out);
        }
        IdbKey::String(units) => {
            out.push(0x30);
            for unit in units {
                for byte in unit.to_be_bytes() {
                    encode_escaped_byte(byte, out);
                }
            }
            out.push(0);
            out.push(0);
        }
        IdbKey::Binary(bytes) => {
            out.push(0x40);
            encode_escaped_bytes(bytes, out);
        }
        IdbKey::Array(items) => {
            out.push(0x50);
            for item in items {
                encode_key_into(item, out);
            }
            out.push(0);
        }
    }
}

/// Decode a key previously encoded with [`encode_key`].
pub(crate) fn decode_key(bytes: &[u8]) -> Result<IdbKey, String> {
    let mut position = 0usize;
    decode_key_at(bytes, &mut position, false).ok_or_else(|| {
        log::error!("failed to decode IndexedDB key");
        String::from("NotReadableError: the stored key could not be read")
    })
}

fn decode_number_body(bytes: &[u8], position: &mut usize) -> Option<f64> {
    let slice = bytes.get(*position..*position + 8)?;
    *position += 8;
    let mut array = [0u8; 8];
    array.copy_from_slice(slice);
    let ordered = u64::from_be_bytes(array);
    let bits = if ordered & (1u64 << 63) != 0 {
        ordered & !(1u64 << 63)
    } else {
        !ordered
    };
    Some(f64::from_bits(bits))
}

fn decode_escaped_bytes(bytes: &[u8], position: &mut usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let byte = *bytes.get(*position)?;
        *position += 1;
        if byte != 0 {
            out.push(byte);
            continue;
        }
        let next = *bytes.get(*position)?;
        *position += 1;
        if next == 0xFF {
            out.push(0);
        } else if next == 0 {
            return Some(out);
        } else {
            return None;
        }
    }
}

fn decode_key_at(bytes: &[u8], position: &mut usize, in_array: bool) -> Option<IdbKey> {
    let tag = *bytes.get(*position)?;
    if in_array && tag == 0 {
        *position += 1;
        return None;
    }
    *position += 1;
    match tag {
        0x10 => Some(IdbKey::Number(decode_number_body(bytes, position)?)),
        0x20 => Some(IdbKey::Date(decode_number_body(bytes, position)?)),
        0x30 => {
            let raw = decode_escaped_bytes(bytes, position)?;
            if raw.len() % 2 != 0 {
                return None;
            }
            let units = raw
                .chunks_exact(2)
                .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
                .collect();
            Some(IdbKey::String(units))
        }
        0x40 => Some(IdbKey::Binary(decode_escaped_bytes(bytes, position)?)),
        0x50 => {
            let mut items = Vec::new();
            loop {
                let next = *bytes.get(*position)?;
                if next == 0 {
                    *position += 1;
                    break;
                }
                items.push(decode_key_at(bytes, position, true)?);
            }
            Some(IdbKey::Array(items))
        }
        _ => None,
    }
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
                    .all(|existing| compare_keys(existing, &key) != std::cmp::Ordering::Equal)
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

fn lookup_property(record: &SerializedRecord, name: &str) -> Option<SerializedRecord> {
    let key: Vec<u16> = name.encode_utf16().collect();
    let properties = match record {
        SerializedRecord::Array { properties, .. } => properties,
        SerializedRecord::Object(properties) => properties,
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
) -> Option<SerializedRecord> {
    // Step 1: If keyPath is a list of strings, then:
    if let IdbKeyPath::Array(parts) = key_path {
        // Step 1.1: Let result be a new Array object created as if by the expression [].
        let mut properties = Vec::with_capacity(parts.len());
        // Step 1.2: Let i be 0.
        // Step 1.3: For each item of keyPath:
        for (index, part) in parts.iter().enumerate() {
            // Step 1.3.1: Let key be the result of recursively evaluating a key path on a value with item and value.
            let value =
                evaluate_a_key_path_on_a_value(graph, &IdbKeyPath::String(part.clone()), record)?;
            // Step 1.3.2: Assert: key is not an abrupt completion.
            // Step 1.3.4: Let p be ! ToString(i).
            let property: Vec<u16> = index.to_string().encode_utf16().collect();
            // Step 1.3.5: Let status be CreateDataProperty(result, p, key).
            properties.push((property, value));
            // Step 1.3.6: Assert: status is true.
            // Step 1.3.7: Increase i by 1.
        }
        // Step 1.4: Return result.
        return Some(SerializedRecord::Array {
            length: parts.len() as u64,
            properties,
        });
    }
    let IdbKeyPath::String(path) = key_path else {
        return None;
    };
    // Step 2: If keyPath is the empty string, return value and skip the remaining steps.
    if path.is_empty() {
        return Some(record.clone());
    }
    // Step 3: Let identifiers be the result of strictly splitting keyPath on U+002E FULL STOP characters (.).
    let identifiers: Vec<&str> = path.split('.').collect();
    let mut current = record.clone();
    // Step 4: For each identifier of identifiers, jump to the appropriate step below:
    for identifier in identifiers {
        let resolved = graph.resolve(&current)?;
        // Step 4.1: If Type(value) is not Object, return failure.
        // Step 4.2: Let hop be ! HasOwnProperty(value, identifier).
        // Step 4.3: If hop is false, return failure.
        // Step 4.4: Let value be ! Get(value, identifier).
        // Step 4.5: If value is undefined, return failure.
        // Note: Blob and File type-specific properties are not available on a serialized record.
        let value = if identifier == "length" && !matches!(resolved, SerializedRecord::Object(_)) {
            let length = match resolved {
                SerializedRecord::Primitive(PrimitiveValue::String(units)) => units.len() as f64,
                SerializedRecord::Array { length, .. } => *length as f64,
                SerializedRecord::ArrayBuffer {
                    data, byte_length, ..
                } => data.len().min(*byte_length as usize) as f64,
                _ => return None,
            };
            SerializedRecord::Primitive(PrimitiveValue::Number(length))
        } else {
            let value = lookup_property(resolved, identifier)?;
            if matches!(
                value,
                SerializedRecord::Primitive(PrimitiveValue::Undefined)
            ) {
                return None;
            }
            value
        };
        current = value;
    }
    // Step 5: Assert: value is not an abrupt completion.
    // Step 6: Return value.
    Some(current)
}

pub(crate) fn key_to_record(key: &IdbKey) -> SerializedRecord {
    match key {
        IdbKey::Number(value) => SerializedRecord::Primitive(PrimitiveValue::Number(*value)),
        IdbKey::Date(value) => SerializedRecord::Date(*value),
        IdbKey::String(units) => SerializedRecord::Primitive(PrimitiveValue::String(units.clone())),
        IdbKey::Binary(bytes) => SerializedRecord::ArrayBuffer {
            data: bytes.clone(),
            byte_length: bytes.len() as u64,
            max_byte_length: None,
        },
        IdbKey::Array(items) => SerializedRecord::Array {
            length: items.len() as u64,
            properties: items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    (
                        index.to_string().encode_utf16().collect(),
                        key_to_record(item),
                    )
                })
                .collect(),
        },
    }
}

/// Extracts the keys an index contributes for a stored record, including the
/// multiEntry expansion (<https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store> steps 5.1-5.6).
pub(crate) fn index_keys_for_record(
    index: &IdbIndexSchema,
    value: &SerializedRecord,
) -> Vec<IdbKey> {
    let key = match extract_a_key_from_a_value_using_a_key_path(
        &index.key_path,
        value,
        index.multi_entry,
    ) {
        ExtractKeyPathResult::Key(key) => key,
        _ => return Vec::new(),
    };
    if !index.multi_entry {
        return vec![key];
    }
    match key {
        IdbKey::Array(items) => items,
        other => vec![other],
    }
}

/// The result of <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExtractKeyPathResult {
    Failure,

    Invalid,

    Key(IdbKey),
}

/// <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>
pub(crate) fn extract_a_key_from_a_value_using_a_key_path(
    key_path: &IdbKeyPath,
    value: &SerializedRecord,
    multi_entry: bool,
) -> ExtractKeyPathResult {
    let graph = SerializedRecordGraph::new(value);
    // Step 1: Let r be the result of evaluating a key path on a value with value and keyPath. Rethrow any exceptions.
    let evaluated = evaluate_a_key_path_on_a_value(&graph, key_path, value);
    // Step 2: If r is failure, return failure.
    let Some(evaluated) = evaluated else {
        return ExtractKeyPathResult::Failure;
    };
    // Step 3: Let key be the result of converting a value to a key with r if the multiEntry flag is false, and the result of converting a value to a multiEntry key with r otherwise. Rethrow any exceptions.
    let mut active = Vec::new();
    let key = if multi_entry {
        serialized_record_to_multientry_key(&graph, &evaluated, &mut active)
    } else {
        serialized_record_to_key_in_graph(&graph, &evaluated, &mut active)
    };
    // Step 4: If key is "invalid value" or "invalid type", return invalid.
    let Some(key) = key else {
        return ExtractKeyPathResult::Invalid;
    };
    // Step 5: Return key.
    ExtractKeyPathResult::Key(key)
}

/// <https://w3c.github.io/IndexedDB/#inject-a-key-into-a-value-using-a-key-path>
fn inject_at_path(
    record: &mut SerializedRecord,
    steps: &[&str],
    key_record: &SerializedRecord,
) -> bool {
    // Step 4.1: Assert: value is an Object or an Array.
    let properties = match record {
        SerializedRecord::Object(properties) => properties,
        SerializedRecord::Array { properties, .. } => properties,
        _ => return false,
    };
    let Some((first, rest)) = steps.split_first() else {
        return false;
    };
    let property_name: Vec<u16> = first.encode_utf16().collect();
    if rest.is_empty() {
        // Step 7: Let status be CreateDataProperty(value, last, keyValue).
        // Step 8: Assert: status is true.
        if let Some((_, value)) = properties
            .iter_mut()
            .find(|(name, _)| *name == property_name)
        {
            *value = key_record.clone();
        } else {
            properties.push((property_name, key_record.clone()));
        }
        return true;
    }
    // Step 4.2: Let hop be ! HasOwnProperty(value, identifier).
    let position = properties
        .iter()
        .position(|(name, _)| *name == property_name);
    let child = match position {
        Some(index) => {
            if !matches!(
                properties[index].1,
                SerializedRecord::Object(_) | SerializedRecord::Array { .. }
            ) {
                return false;
            }
            &mut properties[index].1
        }
        None => {
            // Step 4.3.1: Let o be a new Object created as if by the expression ({}).
            // Step 4.3.2: Let status be CreateDataProperty(value, identifier, o).
            // Step 4.3.3: Assert: status is true.
            let index = properties.len();
            properties.push((property_name, SerializedRecord::Object(Vec::new())));
            &mut properties[index].1
        }
    };
    // Step 4.4: Let value be ! Get(value, identifier).
    inject_at_path(child, rest, key_record)
}

/// <https://w3c.github.io/IndexedDB/#inject-a-key-into-a-value-using-a-key-path>
pub(crate) fn inject_a_key_into_a_value_using_a_key_path(
    record: &mut SerializedRecord,
    key_path: &IdbKeyPath,
    key: &IdbKey,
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
    // Step 3: Let last be the last item of identifiers and remove it from the list.
    let Some(last) = identifiers.pop() else {
        return false;
    };
    // Step 4: For each remaining identifier of identifiers:
    let mut steps = identifiers;
    steps.push(last);
    // Step 5: Assert: value is an Object or an Array.
    if !matches!(
        record,
        SerializedRecord::Object(_) | SerializedRecord::Array { .. }
    ) {
        return false;
    }
    // Step 6: Let keyValue be the result of converting a key to a value with key.
    let key_record = key_to_record(key);
    inject_at_path(record, &steps, &key_record)
}

/// Serialize a key path for the `key_path` TEXT column.
pub(crate) fn key_path_to_sql(key_path: &IdbKeyPath) -> Option<String> {
    let serialize = |result: Result<String, serde_json::Error>| match result {
        Ok(text) => Some(text),
        Err(error) => {
            log::error!("failed to serialize IndexedDB key path: {error}");
            None
        }
    };
    match key_path {
        IdbKeyPath::Null => None,
        IdbKeyPath::String(path) => serialize(serde_json::to_string(path)),
        IdbKeyPath::Array(parts) => serialize(serde_json::to_string(parts)),
    }
}

/// Parse a key path from the `key_path` TEXT column.
pub(crate) fn key_path_from_sql(text: Option<String>) -> IdbKeyPath {
    let Some(text) = text else {
        return IdbKeyPath::Null;
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(serde_json::Value::String(path)) => IdbKeyPath::String(path),
        Ok(serde_json::Value::Array(items)) => {
            let parts = items
                .into_iter()
                .filter_map(|item| match item.as_str() {
                    Some(part) => Some(part.to_owned()),
                    None => {
                        log::error!("IndexedDB key path entry is not a string: {item}");
                        None
                    }
                })
                .collect();
            IdbKeyPath::Array(parts)
        }
        Ok(other) => {
            log::error!("IndexedDB key path is not a string or array: {other}");
            IdbKeyPath::Null
        }
        Err(error) => {
            log::error!("failed to parse IndexedDB key path: {error}");
            IdbKeyPath::Null
        }
    }
}
