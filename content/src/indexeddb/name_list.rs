use ipc_messages::indexeddb::IdbName;
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::js::Types;
use crate::js::create_builtin_fn_static;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://w3c.github.io/IndexedDB/#create-a-sorted-name-list>
pub(crate) fn create_a_sorted_name_list(
    names: &[IdbName],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: Let sorted be names sorted in ascending order with the code unit less than algorithm.
    let mut sorted = names.to_vec();
    sorted.sort();
    // Step 2: Return a new DOMStringList associated with sorted.
    create_dom_string_list(&sorted, ec)
}

fn create_dom_string_list(
    sorted: &[IdbName],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let array = ec.create_empty_array();
    let length_key = ec.property_key_from_str("length");
    let length_value = ec.value_from_number(sorted.len() as f64);
    ec.set(array.clone(), length_key, length_value, true)?;
    for (index, name) in sorted.iter().enumerate() {
        let value = ec.value_from_string(ec.js_string_from_utf16(&name.0));
        let key = ec.property_key_from_index(index as u32);
        ec.set(array.clone(), key, value, true)?;
    }
    let contains_key = ec.property_key_from_str("contains");
    let contains_fn =
        create_builtin_fn_static(ec, dom_string_list_contains_impl, 1, contains_key.clone());
    ec.set(
        array.clone(),
        contains_key,
        Types::value_from_object(Types::object_from_function(contains_fn)),
        true,
    )?;
    let item_key = ec.property_key_from_str("item");
    let item_fn = create_builtin_fn_static(ec, dom_string_list_item_impl, 1, item_key.clone());
    ec.set(
        array.clone(),
        item_key,
        Types::value_from_object(Types::object_from_function(item_fn)),
        true,
    )?;
    Ok(Types::value_from_object(array))
}

/// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-contains>
fn dom_string_list_contains_impl(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // The contains(string) method steps are to return true if this's associated list contains string, and false otherwise.
    let Some(object) = Types::value_as_object(&this) else {
        return Ok(ec.value_from_bool(false));
    };
    let undefined = ec.value_undefined();
    let needle = ec.to_js_string(args.first().cloned().unwrap_or(undefined))?;
    let needle = ec.js_string_to_utf16(&needle);
    let length_value = EcmascriptHost::get(ec, &object, "length")?;
    let length = Types::value_as_number(&length_value).unwrap_or(0.0) as u32;
    for index in 0..length {
        let key = ec.property_key_from_index(index);
        let item = ExecutionContext::get(ec, object.clone(), key)?;
        if Types::value_as_string(&item)
            .map(|string| ec.js_string_to_utf16(&string))
            .as_deref()
            == Some(needle.as_slice())
        {
            return Ok(ec.value_from_bool(true));
        }
    }
    Ok(ec.value_from_bool(false))
}

fn dom_string_list_item_impl(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let Some(object) = Types::value_as_object(&this) else {
        return Ok(ec.value_null());
    };
    let undefined = ec.value_undefined();
    let index_value = args.first().cloned().unwrap_or(undefined);
    let index = ec.to_number(index_value)?;
    if !index.is_finite() || index < 0.0 {
        return Ok(ec.value_null());
    }
    let property_key = ec.property_key_from_index(index as u32);
    let value = ExecutionContext::get(ec, object, property_key);
    match value {
        Ok(value) if !Types::value_is_undefined(&value) => Ok(value),
        _ => Ok(ec.value_null()),
    }
}
