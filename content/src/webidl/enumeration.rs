//! <https://webidl.spec.whatwg.org/#idl-enums>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;

type JsValue = <Types as JsTypes>::JsValue;

/// <https://webidl.spec.whatwg.org/#js-to-enumeration>
pub(crate) fn convert_js_to_enumeration(
    value: JsValue,
    enumeration_values: &[&'static str],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<usize, Types> {
    // Step 1: Let S be the result of calling ? ToString(V).
    let string = ec.to_rust_string(value)?;
    // Step 2: If S is not one of E’s enumeration values, then throw a TypeError.
    let Some(index) = enumeration_values
        .iter()
        .position(|candidate| *candidate == string)
    else {
        return Err(ec.new_type_error(&format!("{string} is not a valid enumeration value")));
    };
    // Step 3: Return the enumeration value of type E that is equal to S.
    Ok(index)
}
