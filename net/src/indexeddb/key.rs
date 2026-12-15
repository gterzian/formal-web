//! IndexedDB key comparison, key-path extraction, key encoding and key-path
//! evaluation over structured-clone records.
//!
//! <https://w3c.github.io/IndexedDB/#key-construct>
//! <https://w3c.github.io/IndexedDB/#compare-two-keys>
//! <https://w3c.github.io/IndexedDB/#key-path-construct>
//! <https://w3c.github.io/IndexedDB/#evaluate-a-key-path-on-a-value>

use ipc_messages::indexeddb::{IdbKey, IdbKeyPath};
use ipc_messages::safe_passing_of_structured_data::{PrimitiveValue, SerializedRecord};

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

    let first_rank = type_rank(first);
    let second_rank = type_rank(second);
    if first_rank != second_rank {
        return first_rank.cmp(&second_rank);
    }
    match (first, second) {
        (IdbKey::Number(a), IdbKey::Number(b)) => compare_numbers(*a, *b),
        (IdbKey::Date(a), IdbKey::Date(b)) => compare_numbers(*a, *b),
        (IdbKey::String(a), IdbKey::String(b)) => compare_utf16(a, b),
        (IdbKey::Binary(a), IdbKey::Binary(b)) => compare_bytes(a, b),
        (IdbKey::Array(a), IdbKey::Array(b)) => {
            for (first_item, second_item) in a.iter().zip(b.iter()) {
                let order = compare_keys(first_item, second_item);
                if order != Ordering::Equal {
                    return order;
                }
            }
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
pub(crate) fn decode_key(bytes: &[u8]) -> Option<IdbKey> {
    let mut position = 0usize;
    decode_key_at(bytes, &mut position, false)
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

/// Convert a serialized JavaScript value to an IDB key, as the "convert a
/// value to a key" algorithm does.  Returns `None` when the value is not a
/// valid key.
pub(crate) fn serialized_record_to_key(record: &SerializedRecord) -> Option<IdbKey> {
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

fn evaluate_steps_on_record(
    record: &SerializedRecord,
    steps: &[&str],
    depth: usize,
) -> Option<SerializedRecord> {
    if depth >= 32 {
        return None;
    }
    let Some((first, rest)) = steps.split_first() else {
        return Some(record.clone());
    };
    // Back references cannot be resolved without the memory map.  A record
    // produced by structuredSerializeForStorage stores platform values inline.
    if let SerializedRecord::BackReference(_) = record {
        return None;
    }
    if *first == "length" && rest.is_empty() && !matches!(record, SerializedRecord::Object(_)) {
        let length = match record {
            SerializedRecord::Primitive(PrimitiveValue::String(units)) => units.len() as f64,
            SerializedRecord::Array { length, .. } => *length as f64,
            SerializedRecord::ArrayBuffer {
                data, byte_length, ..
            } => data.len().min(*byte_length as usize) as f64,
            _ => {
                return lookup_property(record, first);
            }
        };
        return Some(SerializedRecord::Number(length));
    }
    let value = lookup_property(record, first)?;
    if rest.is_empty() {
        Some(value)
    } else {
        evaluate_steps_on_record(&value, rest, depth + 1)
    }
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

/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
pub(crate) fn extract_key_for_key_path(
    key_path: &IdbKeyPath,
    value: &SerializedRecord,
) -> Option<IdbKey> {
    match extract_key_path_result(key_path, value) {
        ExtractKeyPathResult::Key(key) => Some(key),
        _ => None,
    }
}

/// Extract the keys contributed by a value to an index, including the
/// multiEntry array expansion.
/// <https://w3c.github.io/IndexedDB/#store-a-record-into-an-object-store>
pub(crate) fn index_keys_for_record(
    index: &ipc_messages::indexeddb::IdbIndexSchema,
    value: &SerializedRecord,
) -> Vec<IdbKey> {
    let key = match extract_key_path_result(&index.key_path, value) {
        ExtractKeyPathResult::Key(key) => key,
        _ => return Vec::new(),
    };
    if !index.multi_entry {
        return vec![key];
    }
    match key {
        IdbKey::Array(items) => {
            let mut keys = Vec::new();
            for item in items {
                if keys
                    .iter()
                    .all(|existing| compare_keys(existing, &item) != std::cmp::Ordering::Equal)
                {
                    keys.push(item);
                }
            }
            keys
        }
        other => vec![other],
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExtractKeyPathResult {
    Failure,
    Invalid,
    Key(IdbKey),
}

/// <https://w3c.github.io/IndexedDB/#extract-a-key-from-a-value-using-a-key-path>
pub(crate) fn extract_key_path_result(
    key_path: &IdbKeyPath,
    value: &SerializedRecord,
) -> ExtractKeyPathResult {
    match key_path {
        IdbKeyPath::Null => ExtractKeyPathResult::Failure,
        IdbKeyPath::String(path) => {
            if path.is_empty() {
                return match serialized_record_to_key(value) {
                    Some(key) => ExtractKeyPathResult::Key(key),
                    None => ExtractKeyPathResult::Invalid,
                };
            }
            let steps: Vec<&str> = path.split('.').collect();
            match evaluate_steps_on_record(value, &steps, 0) {
                Some(evaluated) => match serialized_record_to_key(&evaluated) {
                    Some(key) => ExtractKeyPathResult::Key(key),
                    None => ExtractKeyPathResult::Invalid,
                },
                None => ExtractKeyPathResult::Failure,
            }
        }
        IdbKeyPath::Array(parts) => {
            let mut keys = Vec::with_capacity(parts.len());
            for part in parts {
                let evaluated = if part.is_empty() {
                    value.clone()
                } else {
                    let steps: Vec<&str> = part.split('.').collect();
                    match evaluate_steps_on_record(value, &steps, 0) {
                        Some(evaluated) => evaluated,
                        None => return ExtractKeyPathResult::Failure,
                    }
                };
                match serialized_record_to_key(&evaluated) {
                    Some(key) => keys.push(key),
                    None => return ExtractKeyPathResult::Invalid,
                }
            }
            ExtractKeyPathResult::Key(IdbKey::Array(keys))
        }
    }
}

fn inject_at_path(record: &mut SerializedRecord, steps: &[&str], key: &IdbKey) -> bool {
    let Some((first, rest)) = steps.split_first() else {
        return false;
    };
    let properties = match record {
        SerializedRecord::Object(properties) => properties,
        SerializedRecord::Array { properties, .. } => properties,
        _ => return false,
    };
    let property_name: Vec<u16> = first.encode_utf16().collect();
    if rest.is_empty() {
        let key_record = key_to_record(key);
        if let Some((_, value)) = properties
            .iter_mut()
            .find(|(name, _)| *name == property_name)
        {
            *value = key_record;
        } else {
            properties.push((property_name, key_record));
        }
        return true;
    }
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
            properties.push((property_name, SerializedRecord::Object(Vec::new())));
            &mut properties.last_mut().expect("just pushed").1
        }
    };
    inject_at_path(child, rest, key)
}

/// <https://w3c.github.io/IndexedDB/#inject-a-key-into-a-value-using-a-key-path>
pub(crate) fn inject_key_into_record(
    record: &mut SerializedRecord,
    key_path: &IdbKeyPath,
    key: &IdbKey,
) -> bool {
    let IdbKeyPath::String(path) = key_path else {
        return false;
    };
    if path.is_empty() {
        return false;
    }
    let steps: Vec<&str> = path.split('.').collect();
    inject_at_path(record, &steps, key)
}

/// Serialize a key path for the `key_path` TEXT column.
pub(crate) fn key_path_to_sql(key_path: &IdbKeyPath) -> Option<String> {
    match key_path {
        IdbKeyPath::Null => None,
        IdbKeyPath::String(path) => serde_json::to_string(path).ok(),
        IdbKeyPath::Array(parts) => serde_json::to_string(parts).ok(),
    }
}

/// Parse a key path from the `key_path` TEXT column.
pub(crate) fn key_path_from_sql(text: Option<String>) -> IdbKeyPath {
    let Some(text) = text else {
        return IdbKeyPath::Null;
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(serde_json::Value::String(path)) => IdbKeyPath::String(path),
        Ok(serde_json::Value::Array(items)) => IdbKeyPath::Array(
            items
                .into_iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect(),
        ),
        _ => IdbKeyPath::Null,
    }
}
