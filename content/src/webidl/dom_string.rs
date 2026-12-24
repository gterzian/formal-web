//! <https://webidl.spec.whatwg.org/#js-DOMString>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::infra::{CodeUnit, InfraString};
use crate::js::Types;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://webidl.spec.whatwg.org/#idl-DOMString>
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DOMString(InfraString);

impl DOMString {
    pub(crate) fn new(code_units: Vec<CodeUnit>) -> Self {
        Self(InfraString::new(code_units))
    }

    pub(crate) fn code_units(&self) -> &[CodeUnit] {
        self.0.code_units()
    }

    pub(crate) fn into_code_units(self) -> Vec<CodeUnit> {
        self.0.into_code_units()
    }
}

/// <https://webidl.spec.whatwg.org/#js-to-DOMString>
pub(crate) fn convert_js_to_dom_string(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<DOMString, Types> {
    // Step 1: If V is null and the conversion is to an IDL type associated with the [LegacyNullToEmptyString] extended attribute, then return the DOMString value that represents the empty string.
    // Note: This conversion is not to a [LegacyNullToEmptyString] type.
    // Step 2: Let x be ? ToString(V).
    let string = ec.to_js_string(value)?;
    // Step 3: Return the IDL DOMString value that represents the same sequence of code units as the one the JavaScript String value x represents.
    Ok(DOMString::new(ec.js_string_to_utf16(&string)))
}

/// <https://webidl.spec.whatwg.org/#DOMString-to-js>
pub(crate) fn convert_dom_string_to_js(
    value: &DOMString,
    ec: &mut dyn ExecutionContext<Types>,
) -> JsValue {
    // The result of converting an IDL DOMString value to a JavaScript value is the String value that represents the same sequence of code units that the IDL DOMString represents.
    ec.value_from_string(ec.js_string_from_utf16(value.code_units()))
}

/// <https://webidl.spec.whatwg.org/#idl-USVString>
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct USVString {
    scalar_values: Vec<char>,
}

impl USVString {
    pub(crate) fn empty() -> Self {
        Self {
            scalar_values: Vec::new(),
        }
    }

    pub(crate) fn scalar_values(&self) -> &[char] {
        &self.scalar_values
    }

    fn from_dom_string(value: &DOMString) -> Self {
        let scalar_values = char::decode_utf16(value.code_units().iter().copied())
            .map(|scalar| scalar.unwrap_or('\u{FFFD}'))
            .collect();
        Self { scalar_values }
    }
}

/// <https://webidl.spec.whatwg.org/#js-USVString>
pub(crate) fn convert_js_to_usv_string(
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<USVString, Types> {
    // Step 1: Let string be the result of converting V to a DOMString.
    let string = convert_js_to_dom_string(value, ec)?;
    // Step 2: Return an IDL USVString value that is the result of converting string to a sequence of scalar values.
    Ok(USVString::from_dom_string(&string))
}

impl USVString {
    pub(crate) fn from_str(value: &str) -> Self {
        Self {
            scalar_values: value.chars().collect(),
        }
    }

    pub(crate) fn to_rust_string(&self) -> String {
        self.scalar_values.iter().collect()
    }
}
