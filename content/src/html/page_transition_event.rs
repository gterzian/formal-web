use crate::dom::event::{EventTarget, HasEvent};
use crate::dom::{Event, EventTargetAccess, dispatch_with_target_override};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext};

/// <https://html.spec.whatwg.org/#pagetransitionevent>
#[gc_struct]
pub struct PageTransitionEvent {
    /// <https://dom.spec.whatwg.org/#event>
    pub event: Event,

    /// <https://html.spec.whatwg.org/#dom-pagetransitionevent-persisted>
    #[ignore_trace]
    pub persisted: bool,
}

impl HasEvent for PageTransitionEvent {
    fn event(&self) -> &Event {
        &self.event
    }

    fn event_mut(&mut self) -> &mut Event {
        &mut self.event
    }
}

impl PageTransitionEvent {
    /// <https://html.spec.whatwg.org/#pagetransitionevent>
    pub(crate) fn new(
        type_: String,
        bubbles: bool,
        cancelable: bool,
        persisted: bool,
        is_trusted: bool,
        time_stamp: f64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            event: Event::new(
                type_, bubbles, cancelable, false, is_trusted, time_stamp, ec,
            ),
            persisted,
        }
    }

    /// <https://html.spec.whatwg.org/#dom-pagetransitionevent-persisted>
    pub(crate) fn persisted(&self) -> bool {
        // The persisted attribute must return the value it was initialized to.
        self.persisted
    }
}

/// <https://html.spec.whatwg.org/#fire-a-page-transition-event>
pub(crate) fn fire_a_page_transition_event(
    ec: &mut dyn ExecutionContext<Types>,
    window: &dyn EventTargetAccess,
    event_name: &str,
    persisted: bool,
    time_millis: f64,
    target_override: EventTarget,
) -> Completion<(), Types> {
    // To fire a page transition event named eventName at a Window window with a
    // boolean persisted, fire an event named eventName at window, using
    // PageTransitionEvent, with the persisted attribute initialized to
    // persisted, the cancelable attribute initialized to true, the bubbles
    // attribute initialized to true, and legacy target override flag set.
    // Note: The override target is window's associated Document, which the
    // domain EventTarget carries no link to, so the caller supplies it.
    let event = PageTransitionEvent::new(
        event_name.to_owned(),
        true,
        true,
        persisted,
        true,
        time_millis,
        ec,
    );
    let event_object = create_interface_instance::<Types, PageTransitionEvent>(event, ec)?;
    let event: PageTransitionEvent = ec
        .with_object_any(&event_object)
        .and_then(|data| data.downcast_ref::<PageTransitionEvent>().cloned())
        .ok_or_else(|| ec.new_type_error("event_object is not a PageTransitionEvent"))?;
    dispatch_with_target_override(ec, window, &event.event, Some(target_override))?;
    Ok(())
}
