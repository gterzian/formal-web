//! <https://webidl.spec.whatwg.org/#idl-sequences>
//! <https://webidl.spec.whatwg.org/#idl-records>

use js_engine::{Completion, ExecutionContext, IteratorKind, JsTypes, JsTypesWithRealm};

/// <https://webidl.spec.whatwg.org/#es-to-sequence>
pub(crate) fn convert_js_to_sequence<T, Ty>(
    value: Ty::JsValue,
    ec: &mut dyn ExecutionContext<Ty>,
    convert_item: impl FnMut(Ty::JsValue, &mut dyn ExecutionContext<Ty>) -> Completion<T, Ty>,
) -> Completion<Vec<T>, Ty>
where
    Ty: JsTypes + JsTypesWithRealm,
{
    // Step 1: If V is not an Object, throw a TypeError.
    if Ty::value_as_object(&value).is_none() {
        return Err(ec.new_type_error("sequence value is not an object"));
    }
    // Step 2: Let method be ? GetMethod(V, %Symbol.iterator%).
    let key = ec.property_key_from_well_known_symbol("iterator");
    let method = ec.get_method(value.clone(), key)?;
    // Step 3: If method is undefined, throw a TypeError.
    let Some(method) = method else {
        return Err(ec.new_type_error("sequence value is not iterable"));
    };
    // Step 4: Return the result of creating a sequence from V and method.
    create_sequence_from_iterable(value, method, ec, convert_item)
}

/// <https://webidl.spec.whatwg.org/#create-sequence-from-iterable>
pub(crate) fn create_sequence_from_iterable<T, Ty>(
    iterable: Ty::JsValue,
    method: Ty::Function,
    ec: &mut dyn ExecutionContext<Ty>,
    mut convert_item: impl FnMut(Ty::JsValue, &mut dyn ExecutionContext<Ty>) -> Completion<T, Ty>,
) -> Completion<Vec<T>, Ty>
where
    Ty: JsTypes + JsTypesWithRealm,
{
    // Step 1: Let iteratorRecord be ? GetIteratorFromMethod(iterable, method).
    let mut iterator_record = ec.get_iterator(iterable, IteratorKind::Sync, Some(method))?;
    // Step 2: Initialize i to be 0.
    let mut values: Vec<T> = Vec::new();
    // Step 3: Repeat
    loop {
        // Step 3.1: Let next be ? IteratorStepValue(iteratorRecord).
        let next = ec.iterator_step_value(&mut iterator_record)?;
        // Step 3.2: If next is done, then return an IDL sequence value of type sequence<T> of length i, where the value of the element at index j is Sj.
        let Some(next) = next else {
            return Ok(values);
        };
        // Step 3.3: Initialize Si to the result of converting next to an IDL value of type T.
        let value = convert_item(next, ec)?;
        values.push(value);
        // Step 3.4: Set i to i + 1.
    }
}

/// <https://webidl.spec.whatwg.org/#es-to-record>
pub(crate) fn convert_js_to_record<K, V, Ty>(
    value: Ty::JsValue,
    ec: &mut dyn ExecutionContext<Ty>,
    mut convert_key: impl FnMut(Ty::JsValue, &mut dyn ExecutionContext<Ty>) -> Completion<K, Ty>,
    mut convert_value: impl FnMut(Ty::JsValue, &mut dyn ExecutionContext<Ty>) -> Completion<V, Ty>,
) -> Completion<Vec<(K, V)>, Ty>
where
    Ty: JsTypes + JsTypesWithRealm,
    K: PartialEq,
{
    // Step 1: If O is not an Object, throw a TypeError.
    let object = Ty::value_as_object(&value)
        .ok_or_else(|| ec.new_type_error("record value is not an object"))?;
    // Step 2: Let result be a new empty instance of record<K, V>.
    let mut result: Vec<(K, V)> = Vec::new();
    // Step 3: Let keys be ? O.[[OwnPropertyKeys]]().
    let keys = ec.own_property_keys(object.clone())?;
    // Step 4: For each key of keys:
    for key in keys {
        // Step 4.1: Let desc be ? O.[[GetOwnProperty]](key).
        let Some(descriptor) = ec.get_own_property(object.clone(), key.clone())? else {
            continue;
        };
        // Step 4.2: If desc is not undefined and desc.[[Enumerable]] is true:
        if !descriptor.enumerable.unwrap_or(false) {
            continue;
        }
        // Step 4.2.1: Let typedKey be key converted to an IDL value of type K.
        let key_value = ec.value_from_property_key(key.clone());
        let typed_key = convert_key(key_value, ec)?;
        // Step 4.2.2: Let value be ? Get(O, key).
        let member_value = ExecutionContext::get(ec, object.clone(), key)?;
        // Step 4.2.3: Let typedValue be value converted to an IDL value of type V.
        let typed_value = convert_value(member_value, ec)?;
        // Step 4.2.4: Set result[typedKey] to typedValue.
        if let Some((_, existing_value)) = result
            .iter_mut()
            .find(|(existing_key, _)| *existing_key == typed_key)
        {
            *existing_value = typed_value;
        } else {
            result.push((typed_key, typed_value));
        }
    }
    // Step 5: Return result.
    Ok(result)
}

/// <https://webidl.spec.whatwg.org/#record-to-es>
pub(crate) fn convert_record_to_js<T: JsTypes + JsTypesWithRealm>(
    members: &[(String, T::JsValue)],
    ec: &mut dyn ExecutionContext<T>,
) -> Completion<T::JsObject, T> {
    // Step 1: Let result be OrdinaryObjectCreate(%Object.prototype%).
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let result = ec.create_plain_object(Some(&intrinsics.object_prototype));
    // Step 2: For each key → value of D:
    for (key, value) in members {
        // Step 2.1: Let jsKey be key converted to a JavaScript value.
        let property_key = ec.property_key_from_str(key);
        // Step 2.2: Let jsValue be value converted to a JavaScript value.
        // Step 2.3: Let created be ! CreateDataProperty(result, jsKey, jsValue).
        ec.create_data_property(result.clone(), property_key, value.clone())?;
        // Step 2.4: Assert: created is true.
    }
    // Step 3: Return result.
    Ok(result)
}
