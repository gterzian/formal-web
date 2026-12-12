use crate::html::page_transition_event::PageTransitionEvent;
use crate::js::bindings::initialization::init_flag;
use crate::webidl::bindings::{AttributeDef, InterfaceDefinition, WebIdlInterface};
use js_engine::{Completion, ExecutionContext, JsTypes};

type JsValue = <crate::js::Types as JsTypes>::JsValue;

fn with_page_transition_event_ref<R>(
    this: &JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
    f: impl FnOnce(&PageTransitionEvent) -> R,
) -> Completion<R, crate::js::Types> {
    let obj = crate::js::Types::value_as_object(this)
        .ok_or_else(|| ec.new_type_error("PageTransitionEvent receiver is not an object"))?;
    let page_transition_event = ec
        .with_object_any(&obj)
        .and_then(|data| data.downcast_ref::<PageTransitionEvent>().cloned());
    let Some(page_transition_event) = page_transition_event else {
        return Err(ec.new_type_error("receiver is not a PageTransitionEvent"));
    };
    Ok(f(&page_transition_event))
}

impl WebIdlInterface<crate::js::Types> for PageTransitionEvent {
    const NAME: &'static str = "PageTransitionEvent";

    fn parent_name() -> Option<&'static str> {
        Some("Event")
    }

    fn create_platform_object(
        _new_target: &JsValue,
        args: &[JsValue],
        ec: &mut dyn ExecutionContext<crate::js::Types>,
    ) -> Completion<Self, crate::js::Types> {
        let undefined = ec.value_undefined();
        let type_ = ec.to_rust_string(args.first().cloned().unwrap_or(undefined.clone()))?;
        let init = args.get(1).cloned().unwrap_or(undefined);
        Ok(PageTransitionEvent::new(
            type_,
            init_flag(&init, "bubbles", ec)?,
            init_flag(&init, "cancelable", ec)?,
            init_flag(&init, "persisted", ec)?,
            false,
            0.0,
            ec,
        ))
    }

    fn define_members(def: &mut InterfaceDefinition<crate::js::Types>) {
        def.add_attribute(AttributeDef {
            id: "persisted",
            getter: get_persisted,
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
}

fn get_persisted(
    this: &JsValue,
    _: &[JsValue],
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let persisted = with_page_transition_event_ref(this, ec, |page_transition_event| {
        page_transition_event.persisted()
    })?;
    Ok(ec.value_from_bool(persisted))
}
