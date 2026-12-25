//! JS bindings glue for the FileList interface.
//!
//! <https://w3c.github.io/FileAPI/#filelist-section>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::fileapi::FileList;
use crate::js::Types;
use crate::webidl::bindings::{
    AttributeDef, InterfaceDefinition, OperationDef, WebIdlInterface, create_interface_instance,
};

type JsValue = <Types as JsTypes>::JsValue;

impl WebIdlInterface<Types> for FileList {
    const NAME: &'static str = "FileList";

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
            method: item_method,
            static_: false,
            unforgeable: false,
            promise_type: false,
            exposed: None,
        });
    }
}

fn with_file_list<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&FileList, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a FileList"))?;
    let list = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<FileList>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a FileList"))?;
    f(&list, ec)
}

fn get_length(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_file_list(this, ec, |list, ec| {
        let length = list.length(ec);
        Ok(ec.value_from_number(length as f64))
    })
}

fn item_method(
    this: &JsValue,
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let undefined = ec.value_undefined();
    let value = args.first().cloned().unwrap_or(undefined);
    let index = ec.to_uint32(value)?;
    with_file_list(this, ec, |list, ec| {
        let Some(file) = list.item(index, ec)? else {
            return Ok(ec.value_null());
        };
        let object = create_interface_instance::<Types, crate::fileapi::File>(file, ec)?;
        Ok(Types::value_from_object(object))
    })
}
