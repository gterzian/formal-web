use ipc_messages::indexeddb::{IdbKey, IdbKeyRange as WireKeyRange};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::key::{
    compare_two_keys, convert_key_to_value, convert_value_to_key, exact_key_range,
};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#key-range>
#[gc_struct]
pub(crate) struct IdbKeyRange {
    /// The `IDBKeyRange` platform object's JS wrapper (<https://w3c.github.io/IndexedDB/#idbkeyrange>).
    pub(crate) reflector: Option<JsObject>,

    /// <https://w3c.github.io/IndexedDB/#key-range>
    #[ignore_trace]
    pub(crate) range: WireKeyRange,
}

impl IdbKeyRange {
    pub(crate) fn new(range: WireKeyRange) -> Self {
        Self {
            reflector: None,
            range,
        }
    }

    fn create(
        range: WireKeyRange,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let object = create_interface_instance::<Types, IdbKeyRange>(Self::new(range), ec)?;
        ec.with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbKeyRange>().cloned())
            .ok_or_else(|| ec.new_type_error("IdbKeyRange creation failed"))
    }

    pub(crate) fn object_value(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let object = self
            .reflector
            .clone()
            .ok_or_else(|| ec.new_type_error("key range has no reflector"))?;
        Ok(Types::value_from_object(object))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-lower>
    pub(crate) fn lower(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
        // The lower getter steps are to return the result of converting a key to a value with this’s lower bound if it is not null, or undefined otherwise.
        match &self.range.lower {
            Some(key) => convert_key_to_value(key, ec),
            None => Ok(ec.value_undefined()),
        }
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-upper>
    pub(crate) fn upper(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
        // The upper getter steps are to return the result of converting a key to a value with this’s upper bound if it is not null, or undefined otherwise.
        match &self.range.upper {
            Some(key) => convert_key_to_value(key, ec),
            None => Ok(ec.value_undefined()),
        }
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-loweropen>
    pub(crate) fn lower_open(&self) -> bool {
        // The lowerOpen getter steps are to return this’s lower open flag.
        self.range.lower_open
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-upperopen>
    pub(crate) fn upper_open(&self) -> bool {
        // The upperOpen getter steps are to return this’s upper open flag.
        self.range.upper_open
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-only>
    pub(crate) fn only(
        value: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let key be the result of converting a value to a key with value. Rethrow any exceptions.
        let key = convert_value_to_key(value, ec)?;
        // Step 2: If key is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 3: Create and return a new key range containing only key.
        Self::create(exact_key_range(key), ec)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-lowerbound>
    pub(crate) fn lower_bound(
        lower: &JsValue,
        open: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let lowerKey be the result of converting a value to a key with lower. Rethrow any exceptions.
        let lower_key = convert_value_to_key(lower, ec)?;
        // Step 2: If lowerKey is invalid, throw a "DataError" DOMException.
        // Step 3: Create and return a new key range with lower bound set to lowerKey, lower open flag set to open, upper bound set to null, and upper open flag set to true.
        Self::create(
            WireKeyRange {
                lower: Some(lower_key),
                upper: None,
                lower_open: open,
                upper_open: true,
            },
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-upperbound>
    pub(crate) fn upper_bound(
        upper: &JsValue,
        open: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let upperKey be the result of converting a value to a key with upper. Rethrow any exceptions.
        let upper_key = convert_value_to_key(upper, ec)?;
        // Step 2: If upperKey is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 3: Create and return a new key range with lower bound set to null, lower open flag set to true, upper bound set to upperKey, and upper open flag set to open.
        Self::create(
            WireKeyRange {
                lower: None,
                upper: Some(upper_key),
                lower_open: true,
                upper_open: open,
            },
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-bound>
    pub(crate) fn bound(
        lower: &JsValue,
        upper: &JsValue,
        lower_open: bool,
        upper_open: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let lowerKey be the result of converting a value to a key with lower. Rethrow any exceptions.
        let lower_key = convert_value_to_key(lower, ec)?;
        // Step 2: If lowerKey is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 3: Let upperKey be the result of converting a value to a key with upper. Rethrow any exceptions.
        let upper_key = convert_value_to_key(upper, ec)?;
        // Step 4: If upperKey is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 5: If lowerKey is greater than upperKey, throw a "DataError" DOMException.
        if compare_two_keys(&lower_key, &upper_key) == std::cmp::Ordering::Greater {
            return Err(dom_exception_named_value(
                "DataError",
                "the lower bound is greater than the upper bound",
                ec,
            ));
        }
        // Step 6: Create and return a new key range with lower bound set to lowerKey, lower open flag set to lowerOpen, upper bound set to upperKey and upper open flag set to upperOpen.
        Self::create(
            WireKeyRange {
                lower: Some(lower_key),
                upper: Some(upper_key),
                lower_open,
                upper_open,
            },
            ec,
        )
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbkeyrange-includes>
    pub(crate) fn includes(
        &self,
        key: &JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<bool, Types> {
        // Step 1: Let k be the result of converting a value to a key with key. Rethrow any exceptions.
        let k: IdbKey = convert_value_to_key(key, ec)?;
        // Step 2: If k is "invalid value" or "invalid type", throw a "DataError" DOMException.
        // Step 3: Return true if k is in this range, and false otherwise.
        let above_lower = match &self.range.lower {
            None => true,
            Some(lower) => {
                let ordering = compare_two_keys(&k, lower);
                if self.range.lower_open {
                    ordering == std::cmp::Ordering::Greater
                } else {
                    ordering != std::cmp::Ordering::Less
                }
            }
        };
        let below_upper = match &self.range.upper {
            None => true,
            Some(upper) => {
                let ordering = compare_two_keys(&k, upper);
                if self.range.upper_open {
                    ordering == std::cmp::Ordering::Less
                } else {
                    ordering != std::cmp::Ordering::Greater
                }
            }
        };
        Ok(above_lower && below_upper)
    }

    /// Legacy `new IDBKeyRange(...)` constructor shape.
    pub(crate) fn constructor(
        lower: Option<&JsValue>,
        upper: Option<&JsValue>,
        lower_open: bool,
        upper_open: bool,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        let lower_key = match lower {
            Some(value) => Some(convert_value_to_key(value, ec)?),
            None => None,
        };
        let upper_key = match upper {
            Some(value) => Some(convert_value_to_key(value, ec)?),
            None => None,
        };
        if let (Some(low), Some(high)) = (&lower_key, &upper_key) {
            let ordering = compare_two_keys(low, high);
            if ordering == std::cmp::Ordering::Greater
                || (ordering == std::cmp::Ordering::Equal && (lower_open || upper_open))
            {
                return Err(dom_exception_named_value(
                    "DataError",
                    "the lower bound is greater than the upper bound",
                    ec,
                ));
            }
        }
        Ok(Self::new(WireKeyRange {
            lower: lower_key,
            upper: upper_key,
            lower_open: lower.is_none() || lower_open,
            upper_open: upper.is_none() || upper_open,
        }))
    }
}

/// <https://w3c.github.io/IndexedDB/#is-a-potentially-valid-key-range>
pub(crate) fn is_a_potentially_valid_key_range(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<bool, Types> {
    // Step 1: If value is a key range, return true.
    if let Some(object) = Types::value_as_object(value) {
        let is_key_range = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbKeyRange>().map(|_| ()))
            .is_some();
        if is_key_range {
            return Ok(true);
        }
    }
    // Step 2: Let key be the result of converting a value to a key with value.
    // Note: conversion collapses "invalid value" and "invalid type" into a DataError, so the check classifies the value's type instead of calling convert_value_to_key.
    let has_key_type =
        if Types::value_as_number(value).is_some() || Types::value_as_string(value).is_some() {
            true
        } else if let Some(object) = Types::value_as_object(value) {
            Types::object_is_date(&object)
                || Types::object_as_array_buffer(&object).is_some()
                || Types::object_as_typed_array(&object).is_some()
                || Types::object_as_data_view(&object).is_some()
                || ec.is_array(value)?
        } else {
            false
        };
    // Step 3: If key is "invalid type" return false.
    if !has_key_type {
        return Ok(false);
    }
    // Step 4: Else return true.
    Ok(true)
}

/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key-range>
pub(crate) fn convert_a_value_to_a_key_range(
    value: &JsValue,
    null_disallowed: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<WireKeyRange>, Types> {
    // Step 1: If value is a key range, return value.
    if let Some(object) = Types::value_as_object(value) {
        let range = ec
            .with_object_any(&object)
            .and_then(|data| data.downcast_ref::<IdbKeyRange>().cloned());
        if let Some(range) = range {
            return Ok(Some(range.range.clone()));
        }
    }
    // Step 2: If value is undefined or is null, then throw a "DataError" DOMException if null disallowed flag is true, or return an unbounded key range otherwise.
    if Types::value_is_undefined(value) || Types::value_is_null(value) {
        if null_disallowed {
            return Err(dom_exception_named_value(
                "DataError",
                "the query is not a valid key",
                ec,
            ));
        }
        return Ok(None);
    }
    // Step 3: Let key be the result of converting a value to a key with value. Rethrow any exceptions.
    let key = convert_value_to_key(value, ec)?;
    // Step 4: If key is "invalid value" or "invalid type", throw a "DataError" DOMException.
    // Step 5: Return a key range containing only key.
    Ok(Some(exact_key_range(key)))
}
