use js_engine::{Completion, ExecutionContext, JsTypes, JsTypesWithRealm};

use crate::dom::AbortSignal;
use crate::js::Types;
use crate::url::UrlSearchParamsInit;
use crate::url_pattern::{UrlPatternInit, UrlPatternInput, UrlPatternOptions};
use crate::webidl::{
    convert_js_to_record, convert_js_to_sequence, convert_js_to_usv_string,
    create_sequence_from_iterable,
};

/// <https://webidl.spec.whatwg.org/#js-dictionary>
pub(crate) enum DictionaryAccess<T: JsTypes> {
    Object(T::JsObject),
    Empty,
}

/// <https://webidl.spec.whatwg.org/#js-dictionary>
// Note: Steps 2-3 (creating the empty dict and iterating inherited dictionaries)
// are implicit — the caller creates the dictionary struct and iterates members.
pub(crate) fn convert_js_to_dictionary<T: JsTypes + JsTypesWithRealm>(
    js_value: &T::JsValue,
    ec: &mut dyn ExecutionContext<T>,
) -> Completion<DictionaryAccess<T>, T> {
    // Step 1: If jsDict is not an Object and jsDict is neither undefined nor
    //         null, then throw a TypeError.
    if T::value_is_undefined(js_value) || T::value_is_null(js_value) {
        return Ok(DictionaryAccess::Empty);
    }
    if let Some(object) = T::value_as_object(js_value) {
        return Ok(DictionaryAccess::Object(object.clone()));
    }
    Err(ec.new_type_error("value is not an object, undefined, or null"))
}

impl<T: JsTypes + JsTypesWithRealm> DictionaryAccess<T> {
    /// <https://webidl.spec.whatwg.org/#js-dictionary>
    pub(crate) fn get_member(
        &self,
        key: &str,
        ec: &mut dyn ExecutionContext<T>,
    ) -> Completion<Option<T::JsValue>, T> {
        let Self::Object(object) = self else {
            // Step 4.1.2: If jsDict is either undefined or null, let
            //             jsMemberValue be undefined.
            return Ok(None);
        };
        // Step 4.1.3.1: Let jsMemberValue be ? Get(jsDict, key).
        let js_member_value =
            ExecutionContext::get(ec, object.clone(), ec.property_key_from_str(key))?;
        // Step 4.1.4: If jsMemberValue is not undefined, then …
        if T::value_is_undefined(&js_member_value) {
            return Ok(None);
        }
        Ok(Some(js_member_value))
    }
}

/// <https://webidl.spec.whatwg.org/#js-union>
///
/// Convert a JS value to the union type `(boolean or AddEventListenerOptions)`,
/// used by the DOM's addEventListener options parameter.
pub(crate) fn convert_boolean_or_add_event_listener_options<T: JsTypes + JsTypesWithRealm>(
    value: &T::JsValue,
    ec: &mut dyn ExecutionContext<T>,
) -> Completion<crate::dom::BooleanOrAddEventListenerOptions, T> {
    // Step 12: If V is a Boolean, then: if types includes boolean, convert.
    if let Some(b) = T::value_as_bool(value) {
        return Ok(crate::dom::BooleanOrAddEventListenerOptions::Boolean(b));
    }

    // Step 4.1: If types includes a dictionary type, then return the result of converting V to that dictionary type.
    // Step 11.4: If types includes a dictionary type, then return the result of converting V to that dictionary type.
    let access = convert_js_to_dictionary::<T>(value, ec)?;

    let mut dict = crate::dom::AddEventListenerOptions::default();

    // Member: capture (boolean, default false) — inherited from EventListenerOptions
    if let Some(val) = access.get_member("capture", ec)? {
        dict.capture = ec.to_boolean(&val);
    }

    // Member: once (boolean, default false)
    if let Some(val) = access.get_member("once", ec)? {
        dict.once = ec.to_boolean(&val);
    }

    // Member: passive (boolean, no default — stays None if absent)
    if let Some(val) = access.get_member("passive", ec)? {
        dict.passive = Some(ec.to_boolean(&val));
    }

    // Member: signal (AbortSignal, no default — stays None if absent)
    if let Some(val) = access.get_member("signal", ec)? {
        let signal_obj = T::value_as_object(&val)
            .ok_or_else(|| ec.new_type_error("addEventListener signal must be an AbortSignal"))?;
        dict.signal = Some(
            ec.with_object_any(&signal_obj)
                .and_then(|d| d.downcast_ref::<AbortSignal>().cloned())
                .ok_or_else(|| {
                    ec.new_type_error("addEventListener signal must be an AbortSignal")
                })?,
        );
    }

    Ok(crate::dom::BooleanOrAddEventListenerOptions::Dict(dict))
}

/// <https://webidl.spec.whatwg.org/#dictionary-to-es>
pub(crate) fn convert_dictionary_to_js<T: JsTypes + JsTypesWithRealm>(
    members: &[(&str, T::JsValue)],
    ec: &mut dyn ExecutionContext<T>,
) -> Completion<T::JsObject, T> {
    // Step 1: Let O be OrdinaryObjectCreate(%Object.prototype%).
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let object = ec.create_plain_object(Some(&intrinsics.object_prototype));
    // Step 2: Let dictionaries be a list consisting of D and all of D’s inherited dictionaries, in order from least to most derived.
    // Note: Callers pass only the members of this dictionary; it has no inherited dictionaries.
    // Step 3: For each dictionary dictionary in dictionaries, in order:
    // Step 3.1: For each dictionary member member declared on dictionary, in lexicographical order:
    let mut sorted_members: Vec<(&str, T::JsValue)> = members
        .iter()
        .map(|(key, value)| (*key, value.clone()))
        .collect();
    sorted_members.sort_by_key(|(key, _)| *key);
    for (key, value) in sorted_members {
        // Step 3.1.1: Let key be the identifier of member.
        let property_key = ec.property_key_from_str(key);
        // Step 3.1.2: If V[key] exists, then:
        // Note: Callers pass only members that exist in V.
        // Step 3.1.2.1: Let idlValue be V[key].
        // Step 3.1.2.2: Let value be the result of converting idlValue to a JavaScript value.
        // Step 3.1.2.3: Perform ! CreateDataPropertyOrThrow(O, key, value).
        ec.create_data_property(object.clone(), property_key, value)?;
    }
    // Step 4: Return O.
    Ok(object)
}

/// <https://webidl.spec.whatwg.org/#es-to-union>
///
/// Convert a JavaScript value to the URLSearchParams constructor's
/// `(sequence<sequence<USVString>> or record<USVString, USVString> or USVString)`
/// union type.
pub(crate) fn convert_js_to_url_search_params_init(
    value: &<Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlSearchParamsInit, Types> {
    // Step 1: If the union type includes undefined and V is undefined, then return the unique undefined value.
    // Step 2: If the union type includes a nullable type and V is null or undefined, then return the IDL value null.
    // Step 3: Let types be the flattened member types of the union type.
    // Step 4: If V is null or undefined, then:
    // Step 4.1: If types includes a dictionary type, then return the result of converting V to that dictionary type.
    // Note: This union includes neither undefined, a nullable type, nor a dictionary type.
    // Step 5: If V is a platform object, then:
    // Step 5.1: If types includes an interface type that V implements, then return the IDL value that is a reference to the object V.
    // Step 5.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Step 6: If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is false, then:
    // Step 6.1: If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
    // Step 6.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Step 7: If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is true, then:
    // Step 7.1: If types includes SharedArrayBuffer, then return the result of converting V to SharedArrayBuffer.
    // Step 7.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Step 8: If V is an Object and V has a [[DataView]] internal slot, then:
    // Step 8.1: If types includes DataView, then return the result of converting V to DataView.
    // Step 8.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Step 9: If V is an Object and V has a [[TypedArrayName]] internal slot, then:
    // Step 9.1: If types includes a typed array type whose name is the value of V’s [[TypedArrayName]] internal slot, then return the result of converting V to that type.
    // Step 9.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Step 10: If IsCallable(V) is true, then:
    // Step 10.1: If types includes a callback function type, then return the result of converting V to that callback function type.
    // Step 10.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no interface, object, buffer source, typed array, or callback types, so Steps 5–10 do not return.
    let is_object = Types::value_as_object(value).is_some();
    // Step 11: If V is an Object, then:
    if is_object {
        // Step 11.1: If types includes an async sequence type, then:
        // Step 11.1.1: If types does not include a string type or V does not have a [[StringData]] internal slot, then
        // Step 11.1.1.1: Let asyncMethod be ? GetMethod(V, %Symbol.asyncIterator%).
        // Step 11.1.1.2: If asyncMethod is not undefined, return an IDL async sequence value with object set to V, method set to asyncMethod, and type set to "async".
        // Step 11.1.1.3: Let syncMethod be ? GetMethod(V, %Symbol.iterator%).
        // Step 11.1.1.4: If syncMethod is not undefined, return an IDL async sequence value with object set to V, method set to syncMethod, and type set to "sync".
        // Note: This union has no async sequence type.
        // Step 11.2: If types includes a sequence type, then
        // Step 11.2.1: Let method be ? GetMethod(V, %Symbol.iterator%).
        let iterator_key = ec.property_key_from_well_known_symbol("iterator");
        let method = ec.get_method(value.clone(), iterator_key)?;
        // Step 11.2.2: If method is not undefined, return the result of creating a sequence of that type from V and method.
        if let Some(method) = method {
            let sequences =
                create_sequence_from_iterable(value.clone(), method, ec, |inner, ec| {
                    convert_js_to_sequence(inner, ec, |item, ec| convert_js_to_usv_string(item, ec))
                })?;
            return Ok(UrlSearchParamsInit::Sequence(sequences));
        }
        // Step 11.3: If types includes a frozen array type, then
        // Step 11.3.1: Let method be ? GetMethod(V, %Symbol.iterator%).
        // Step 11.3.2: If method is not undefined, return the result of creating a frozen array of that type from V and method.
        // Step 11.4: If types includes a dictionary type, then return the result of converting V to that dictionary type.
        // Note: This union has no frozen array type or dictionary type.
        // Step 11.5: If types includes a record type, then return the result of converting V to that record type.
        let pairs = convert_js_to_record(
            value.clone(),
            ec,
            |key, ec| convert_js_to_usv_string(key, ec),
            |member, ec| convert_js_to_usv_string(member, ec),
        )?;
        return Ok(UrlSearchParamsInit::Record(pairs));
        // Step 11.6: If types includes a callback interface type, then return the result of converting V to that callback interface type.
        // Step 11.7: If types includes object, then return the IDL value that is a reference to the object V.
        // Note: This union has no callback interface type or object type.
    }
    // Step 12: If V is a Boolean, then:
    // Step 12.1: If types includes boolean, then return the result of converting V to boolean.
    // Step 13: If V is a Number, then:
    // Step 13.1: If types includes a numeric type, then return the result of converting V to that numeric type.
    // Step 14: If V is a BigInt, then:
    // Step 14.1: If types includes bigint, then return the result of converting V to bigint
    // Note: This union includes no boolean, numeric, or bigint type.
    // Step 15: If types includes a string type, then return the result of converting V to that type.
    Ok(UrlSearchParamsInit::String(convert_js_to_usv_string(
        value.clone(),
        ec,
    )?))
    // Step 16: If types includes a numeric type and bigint, then return the result of converting V to either that numeric type or bigint.
    // Step 17: If types includes a numeric type, then return the result of converting V to that numeric type.
    // Step 18: If types includes boolean, then return the result of converting V to boolean.
    // Step 19: If types includes bigint, then return the result of converting V to bigint.
    // Step 20: Throw a TypeError.
    // Note: Step 15 always returns for this union type, so Steps 16–20 are unreachable.
}

fn url_pattern_init_string_member(
    name: &str,
    access: &DictionaryAccess<Types>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<String>, Types> {
    let Some(value) = access.get_member(name, ec)? else {
        return Ok(None);
    };
    let string = convert_js_to_usv_string(value, ec)?;
    Ok(Some(string.to_rust_string()))
}

/// <https://webidl.spec.whatwg.org/#js-dictionary>
pub(crate) fn convert_js_to_url_pattern_init(
    value: &<Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInit, Types> {
    let access = convert_js_to_dictionary::<Types>(value, ec)?;
    Ok(UrlPatternInit {
        base_url: url_pattern_init_string_member("baseURL", &access, ec)?,
        hash: url_pattern_init_string_member("hash", &access, ec)?,
        hostname: url_pattern_init_string_member("hostname", &access, ec)?,
        password: url_pattern_init_string_member("password", &access, ec)?,
        pathname: url_pattern_init_string_member("pathname", &access, ec)?,
        port: url_pattern_init_string_member("port", &access, ec)?,
        protocol: url_pattern_init_string_member("protocol", &access, ec)?,
        search: url_pattern_init_string_member("search", &access, ec)?,
        username: url_pattern_init_string_member("username", &access, ec)?,
    })
}

/// <https://webidl.spec.whatwg.org/#js-dictionary>
pub(crate) fn convert_js_to_url_pattern_options(
    value: &<Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternOptions, Types> {
    let access = convert_js_to_dictionary::<Types>(value, ec)?;
    let mut options = UrlPatternOptions::default();
    if let Some(ignore_case) = access.get_member("ignoreCase", ec)? {
        options.ignore_case = ec.to_boolean(&ignore_case);
    }
    Ok(options)
}

/// <https://webidl.spec.whatwg.org/#js-union>
pub(crate) fn convert_js_to_url_pattern_input(
    value: <Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInput, Types> {
    // Step 1: If the union type includes undefined and V is undefined, then return the unique undefined value.
    // Step 2: If the union type includes a nullable type and V is null or undefined, then return the IDL value null.
    // Step 3: Let types be the flattened member types of the union type.
    // Step 4: If V is null or undefined, then:
    // Step 4.1: If types includes a dictionary type, then return the result of converting V to that dictionary type.
    if Types::value_is_undefined(&value) || Types::value_is_null(&value) {
        return Ok(UrlPatternInput::Init(convert_js_to_url_pattern_init(
            &value, ec,
        )?));
    }
    // Step 5: If V is a platform object, then:
    // Step 5.1: If types includes an interface type that V implements, then return the IDL value that is a reference to the object V.
    // Step 5.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no interface or object type, so Steps 5.1–5.2 do not return.
    // Step 6: If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is false, then:
    // Step 6.1: If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
    // Step 6.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no ArrayBuffer or object type.
    // Step 7: If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is true, then:
    // Step 7.1: If types includes SharedArrayBuffer, then return the result of converting V to SharedArrayBuffer.
    // Step 7.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no SharedArrayBuffer or object type.
    // Step 8: If V is an Object and V has a [[DataView]] internal slot, then:
    // Step 8.1: If types includes DataView, then return the result of converting V to DataView.
    // Step 8.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no DataView or object type.
    // Step 9: If V is an Object and V has a [[TypedArrayName]] internal slot, then:
    // Step 9.1: If types includes a typed array type whose name is the value of V’s [[TypedArrayName]] internal slot, then return the result of converting V to that type.
    // Step 9.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no typed array or object type.
    // Step 10: If IsCallable(V) is true, then:
    // Step 10.1: If types includes a callback function type, then return the result of converting V to that callback function type.
    // Step 10.2: If types includes object, then return the IDL value that is a reference to the object V.
    // Note: This union has no callback function or object type.
    // Step 11: If V is an Object, then:
    if Types::value_as_object(&value).is_some() {
        // Step 11.1: If types includes an async sequence type, then:
        // Note: This union has no async sequence type.
        // Step 11.2: If types includes a sequence type, then:
        // Note: This union has no sequence type.
        // Step 11.3: If types includes a frozen array type, then:
        // Note: This union has no frozen array type.
        // Step 11.4: If types includes a dictionary type, then return the result of converting V to that dictionary type.
        return Ok(UrlPatternInput::Init(convert_js_to_url_pattern_init(
            &value, ec,
        )?));
    }
    // Step 12: If V is a Boolean, then:
    // Step 12.1: If types includes boolean, then return the result of converting V to boolean.
    // Step 13: If V is a Number, then:
    // Step 13.1: If types includes a numeric type, then return the result of converting V to that numeric type.
    // Step 14: If V is a BigInt, then:
    // Step 14.1: If types includes bigint, then return the result of converting V to a bigint.
    // Note: This union includes no boolean, numeric, or bigint type.
    // Step 15: If types includes a string type, then return the result of converting V to that type.
    Ok(UrlPatternInput::String(
        convert_js_to_usv_string(value, ec)?.to_rust_string(),
    ))
    // Step 16: If types includes a numeric type and bigint, then return the result of converting V to either that numeric type or bigint.
    // Step 17: If types includes a numeric type, then return the result of converting V to that numeric type.
    // Step 18: If types includes boolean, then return the result of converting V to boolean.
    // Step 19: If types includes bigint, then return the result of converting V to bigint.
    // Step 20: Throw a TypeError.
    // Note: Step 15 always returns for this union type, so Steps 16–20 are unreachable.
}
