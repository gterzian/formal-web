use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::html::DOMStringList;
use crate::js::Types;
use crate::webidl::bindings::{
    AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface, create_interface_instance,
};
use crate::webidl::{convert_dom_string_to_js, convert_js_to_dom_string};

type JsValue = <Types as JsTypes>::JsValue;

impl WebIdlInterface<Types> for DOMStringList {
    const NAME: &'static str = "DOMStringList";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_attribute(AttributeDef {
            id: "length",
            getter: get_length,
            setter: None,
            static_: false,
            unforgeable: false,
            promise_type: false,
            legacy_lenient_this: false,
            replaceable: false,
            put_forwards: None,
            legacy_lenient_setter: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "item",
            length: 1,
            method: item,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
        def.add_operation(OperationDef {
            id: "contains",
            length: 1,
            method: contains,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

pub(crate) fn dom_string_list_value(
    list: DOMStringList,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let values = list.values().to_vec();
    let object = create_interface_instance::<Types, DOMStringList>(list, ec)?;
    // Note: Step 13 of <https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface> is not implemented in create_interface_instance, so the supported indexed property own properties are defined here.
    for (index, value) in values.iter().enumerate() {
        let key = ec.property_key_from_index(index as u32);
        let value = convert_dom_string_to_js(value, ec);
        ec.create_data_property(object.clone(), key, value)?;
    }
    Ok(Types::value_from_object(object))
}

fn downcast_dom_string_list(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<DOMStringList, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("DOMStringList receiver is not an object"))?;
    ec.with_object_any(&object)
        .and_then(|data| data.downcast_ref::<DOMStringList>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a DOMStringList"))
}

fn get_length(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let list = downcast_dom_string_list(this, ec)?;
    Ok(ec.value_from_number(f64::from(list.length())))
}

fn item(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let list = downcast_dom_string_list(this, ec)?;
    let Some(index_value) = args.first() else {
        return Err(ec.new_type_error("item() requires an index argument"));
    };
    let index = ec.to_uint32(index_value.clone())?;
    match list.item(index) {
        Some(value) => Ok(convert_dom_string_to_js(value, ec)),
        None => Ok(ec.value_null()),
    }
}

fn contains(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let list = downcast_dom_string_list(this, ec)?;
    let Some(value) = args.first() else {
        return Err(ec.new_type_error("contains() requires a string argument"));
    };
    let value = convert_js_to_dom_string(value.clone(), ec)?;
    Ok(ec.value_from_bool(list.contains(&value)))
}
