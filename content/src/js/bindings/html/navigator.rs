//! <https://html.spec.whatwg.org/#the-navigator-object>

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::html::Navigator;
use crate::js::Types;
use crate::js::platform_objects::with_global_scope;
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, WebIdlInterface};

type JsValue = <Types as JsTypes>::JsValue;
type JsMethod =
    fn(&JsValue, &[JsValue], &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types>;

fn with_navigator<T>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&Navigator, &mut dyn ExecutionContext<Types>) -> Completion<T, Types>,
) -> Completion<T, Types> {
    let object = Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("Navigator receiver is not an object"))?;
    let navigator = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<Navigator>().cloned())
        .ok_or_else(|| ec.new_type_error("receiver is not a Navigator"))?;
    f(&navigator, ec)
}

impl WebIdlInterface<Types> for Navigator {
    const NAME: &'static str = "Navigator";

    fn define_members(def: &mut InterfaceDefinition<Types>) {
        Self::define_members_in_realm(def, true);
    }

    fn define_members_in_realm(def: &mut InterfaceDefinition<Types>, secure_context: bool) {
        define_getter(def, "userAgent", get_user_agent);
        define_getter(def, "platform", get_platform);
        define_getter(def, "language", get_language);
        define_getter(def, "onLine", get_on_line);
        define_getter(def, "hardwareConcurrency", get_hardware_concurrency);
        if secure_context {
            define_getter(def, "storage", get_storage);
        }
    }
}

pub(crate) fn define_getter(
    def: &mut InterfaceDefinition<Types>,
    id: &'static str,
    getter: JsMethod,
) {
    def.add_attribute(AttributeDef {
        id,
        getter,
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
}

fn get_user_agent(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_navigator(this, ec, |navigator, ec| {
        Ok(ec.value_from_string(ec.js_string_from_str(&navigator.user_agent())))
    })
}

fn get_platform(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_navigator(this, ec, |navigator, ec| {
        Ok(ec.value_from_string(ec.js_string_from_str(&navigator.platform())))
    })
}

fn get_language(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_navigator(this, ec, |navigator, ec| {
        Ok(ec.value_from_string(ec.js_string_from_str(&navigator.language())))
    })
}

fn get_on_line(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_navigator(this, ec, |navigator, ec| {
        Ok(ec.value_from_bool(navigator.on_line()))
    })
}

fn get_hardware_concurrency(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    with_navigator(this, ec, |navigator, ec| {
        Ok(ec.value_from_number(navigator.hardware_concurrency() as f64))
    })
}

pub(crate) fn get_storage(
    _this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    let object = with_global_scope(ec, |global_scope, ec| {
        global_scope.storage_manager_object(ec)
    })?;
    Ok(Types::value_from_object(object))
}
