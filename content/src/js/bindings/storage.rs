//! JS bindings glue for the Storage Standard.
//!
//! <https://storage.spec.whatwg.org/>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;
use crate::storage::StorageManager;
use crate::webidl::bindings::{InterfaceDefinition, OperationDef, WebIdlInterface};

type JsValue = <Types as JsTypes>::JsValue;

impl WebIdlInterface<Types> for StorageManager {
    fn secure_context() -> bool {
        true
    }

    const NAME: &'static str = "StorageManager";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        def.add_operation(OperationDef {
            id: "getDirectory",
            length: 0,
            method: get_directory,
            static_: false,
            unforgeable: false,
            promise_type: true,
            exposed: None,
        });
    }
}

fn get_directory(
    this: &JsValue,
    _args: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("receiver is not a StorageManager"))?;
    let manager = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<StorageManager>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a StorageManager"))?;
    let promise = manager.get_directory(ec)?;
    Ok(Types::value_from_object(promise))
}
