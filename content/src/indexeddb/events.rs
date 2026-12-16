use ipc_messages::indexeddb::IdbError;
use js_engine::{Completion, ExecutionContext};
use uuid::Uuid;

use crate::dom::event::{Event, EventTarget};
use crate::dom::{EventPathItem, dispatch_with_path};
use crate::indexeddb::factory::IdbFactory;
use crate::indexeddb::request::IdbRequestBase;
use crate::indexeddb::transaction::IdbTransaction;
use crate::indexeddb::version_change_event::IdbVersionChangeEvent;
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;

/// The post-event steps of an Indexed Database event, run after the
/// microtask checkpoint that follows the event dispatch.
#[derive(Debug, Clone)]
pub(crate) enum HandlerCompletion {
    /// Post-event steps 8.1-8.3 of <https://w3c.github.io/IndexedDB/#fire-a-success-event>.
    RequestSuccess { transaction: u64, threw: bool },

    /// Post-event steps 8.1-8.4 of <https://w3c.github.io/IndexedDB/#fire-an-error-event>.
    RequestError {
        transaction: u64,

        error: IdbError,

        canceled: bool,

        threw: bool,
    },

    /// Post-event step 10.6 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>.
    UpgradeNeeded { transaction: u64, threw: bool },

    /// Notification of step 10.3 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> or step 7 of <https://w3c.github.io/IndexedDB/#delete-a-database>.
    VersionChange {
        open_request: u64,

        open_request_factory: Uuid,
        connection: u64,
    },

    /// Continuation after step 2.5.3 of <https://w3c.github.io/IndexedDB/#commit-a-transaction> for the connection queue.
    TransactionComplete { transaction: u64 },

    /// An event with no post-event work.
    Other,
}

/// The result of dispatching an Indexed Database event.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EventDispatchOutcome {
    /// Whether the event's canceled flag was set (<https://dom.spec.whatwg.org/#concept-event-dispatch>).
    pub(crate) canceled: bool,

    /// The value of the dispatch algorithm's legacyOutputDidListenersThrowFlag (<https://dom.spec.whatwg.org/#concept-event-dispatch>).
    pub(crate) threw: bool,
}

/// <https://w3c.github.io/IndexedDB/#fire-a-version-change-event>
pub(crate) fn fire_a_version_change_event(
    event_type: &str,
    target: &EventTarget,
    parents: &[EventTarget],
    old_version: u64,
    new_version: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<EventDispatchOutcome, Types> {
    // Step 1: Let event be the result of creating an event using IDBVersionChangeEvent.
    let time_millis = 0.0;
    // Step 2: Set event’s type attribute to e.
    // Step 3: Set event’s bubbles and cancelable attributes to false.
    let event_domain = Event::new(
        event_type.to_owned(),
        false,
        false,
        false,
        true,
        time_millis,
        ec,
    );
    // Step 4: Set event’s oldVersion attribute to oldVersion.
    // Step 5: Set event’s newVersion attribute to newVersion.
    let version_event = IdbVersionChangeEvent {
        event: event_domain,
        old_version,
        new_version,
    };
    let object = create_interface_instance::<Types, IdbVersionChangeEvent>(version_event, ec)?;
    let domain = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<IdbVersionChangeEvent>().cloned())
        .ok_or_else(|| ec.new_type_error("IdbVersionChangeEvent creation failed"))?;
    let event = domain.event;
    // Step 6: Let legacyOutputDidListenersThrowFlag be false.
    // Step 7: Dispatch event at target with legacyOutputDidListenersThrowFlag.
    let path = event_path(target, parents);
    let not_canceled = dispatch_with_path(ec, &path, &event)?;
    let threw = *event.legacy_output_did_listeners_throw_flag.borrow(ec);
    // Step 8: Return legacyOutputDidListenersThrowFlag.
    Ok(EventDispatchOutcome {
        canceled: !not_canceled,
        threw,
    })
}

/// Creates an Event and dispatches it at target without bubbling parents.
pub(crate) fn dispatch_event_at_target(
    ec: &mut dyn ExecutionContext<Types>,
    target: &EventTarget,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    ec_extra: &[EventTarget],
) -> Completion<EventDispatchOutcome, Types> {
    dispatch_event_at_target_with_parents(ec, target, ec_extra, event_type, bubbles, cancelable)
}

/// Creates an Event and dispatches it at target with the given event path parents.
pub(crate) fn dispatch_event_at_target_with_parents(
    ec: &mut dyn ExecutionContext<Types>,
    target: &EventTarget,
    parents: &[EventTarget],
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
) -> Completion<EventDispatchOutcome, Types> {
    let time_millis = 0.0;
    let event_domain = Event::new(
        event_type.to_owned(),
        bubbles,
        cancelable,
        false,
        true,
        time_millis,
        ec,
    );
    let object = create_interface_instance::<Types, Event>(event_domain, ec)?;
    let event = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<Event>().cloned())
        .ok_or_else(|| ec.new_type_error("Event creation failed"))?;
    let path = event_path(target, parents);
    let not_canceled = dispatch_with_path(ec, &path, &event)?;
    let threw = *event.legacy_output_did_listeners_throw_flag.borrow(ec);
    Ok(EventDispatchOutcome {
        canceled: !not_canceled,
        threw,
    })
}

/// Builds the event path from target through its captured parents.
fn event_path(target: &EventTarget, parents: &[EventTarget]) -> Vec<EventPathItem> {
    let mut path = vec![EventPathItem {
        invocation_target: target.clone(),
        shadow_adjusted_target: Some(target.clone()),
        has_activation_behavior: false,
    }];
    for parent in parents {
        path.push(EventPathItem {
            invocation_target: parent.clone(),
            shadow_adjusted_target: None,
            has_activation_behavior: false,
        });
    }
    path
}

/// Returns the `get the parent` chain of a transaction event (<https://w3c.github.io/IndexedDB/#transaction-construct>).
pub(crate) fn event_parents_for_transaction(
    factory: &IdbFactory,
    transaction: &IdbTransaction,
    ec: &mut dyn ExecutionContext<Types>,
) -> Vec<EventTarget> {
    factory
        .find_database(transaction.connection, ec)
        .map(|database| vec![database.event_target])
        .unwrap_or_default()
}

/// Returns the `get the parent` chain of a request event (<https://w3c.github.io/IndexedDB/#request-construct>).
pub(crate) fn event_parents_for_request(
    factory: &IdbFactory,
    base: &IdbRequestBase,
    ec: &mut dyn ExecutionContext<Types>,
) -> Vec<EventTarget> {
    let transaction_id = base.transaction.get();
    if transaction_id == 0 {
        return Vec::new();
    }
    let Some(transaction) = factory.find_transaction(transaction_id, ec) else {
        return Vec::new();
    };
    let mut parents = vec![transaction.event_target.clone()];
    parents.extend(event_parents_for_transaction(factory, &transaction, ec));
    parents
}
