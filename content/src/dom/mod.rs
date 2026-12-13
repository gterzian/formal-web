mod abort;
mod dispatch;
pub mod document;
mod dom_exception;
pub mod element;
pub mod event;
pub mod node;

pub(crate) use abort::{
    AbortAlgorithm, create_abort_signal, initialize_dependent_abort_signal, signal_abort,
};
pub use abort::{AbortController, AbortSignal};
pub(crate) use dispatch::{
    EventPathItem, dispatch_event, dispatch_with_path, dispatch_with_target_override, fire_event,
    simple_path,
};
pub use document::Document;
pub use dom_exception::DOMException;
pub use element::Element;
pub(crate) use event::EventTargetAccess;
pub use event::{AT_TARGET, BUBBLING_PHASE, CAPTURING_PHASE, Event, EventTarget};
pub(crate) use event::{
    AddEventListenerOptions, BooleanOrAddEventListenerOptions, HasEvent, flatten, flatten_more,
};
pub use node::Node;

use blitz_dom::BaseDocument;
use blitz_traits::NodeId;

/// The blitz node id of a document's document node.
pub(crate) fn document_node_id(document: &BaseDocument) -> NodeId {
    document.root_node().id
}
