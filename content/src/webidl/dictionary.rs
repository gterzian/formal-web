use js_engine::{Completion, ExecutionContext, JsTypes, JsTypesWithRealm};

use crate::dom::AbortSignal;
use crate::js::Types;
use crate::url::UrlSearchParamsInit;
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

/// <https://webidl.spec.whatwg.org/#js-union>
///
/// Convert a JavaScript value to the URLSearchParams constructor's
/// `(sequence<sequence<USVString>> or record<USVString, USVString> or USVString)`
/// union type.
pub(crate) fn convert_js_to_url_search_params_init(
    value: &<Types as JsTypes>::JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlSearchParamsInit, Types> {
    let is_object = Types::value_as_object(value).is_some();
    // Step 11: If V is an Object, then:
    if is_object {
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
        // Step 11.5: If types includes a record type, then return the result of converting V to that record type.
        let pairs = convert_js_to_record(
            value.clone(),
            ec,
            |key, ec| convert_js_to_usv_string(key, ec),
            |member, ec| convert_js_to_usv_string(member, ec),
        )?;
        return Ok(UrlSearchParamsInit::Record(pairs));
    }
    // Step 15: If types includes a string type, then return the result of converting V to that type.
    Ok(UrlSearchParamsInit::String(convert_js_to_usv_string(
        value.clone(),
        ec,
    )?))
}
