use std::any::TypeId;
use std::collections::HashSet;
use std::{cell::RefCell, rc::Rc};

use blitz_dom::{BaseDocument, Node as BlitzNode};
use blitz_traits::NodeId;
use html5ever::{local_name, ns};

use crate::dom::{Document, Element, EventPathItem, Node};
use crate::html::{
    ActivationBehavior, DedicatedWorkerGlobalScope, GlobalScope, HTMLAnchorElement,
    HTMLCanvasElement, HTMLElement, HTMLIFrameElement, HTMLImageElement, HTMLInputElement,
    HTMLMediaElement, HTMLVideoElement, Window, WorkerGlobalScope,
};
use crate::js::downcast::event_target_from_js_object;
use crate::webidl::bindings::create_interface_instance;
use js_engine::gc::store_host_any_traced;
use js_engine::{Completion, ExecutionContext, JsTypes};
use log::error;

use crate::js::Types;

type JsObject = <Types as JsTypes>::JsObject;

/// <https://html.spec.whatwg.org/#global-object>
pub(crate) struct GlobalObjectSlot;

/// <https://html.spec.whatwg.org/#global-object>
pub(crate) fn init_global_object_slot(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
    global_object: <crate::js::Types as JsTypes>::JsObject,
) {
    store_host_any_traced(ec, TypeId::of::<GlobalObjectSlot>(), global_object);
}

/// <https://html.spec.whatwg.org/#global-object>
fn global_scope_or_error(
    ec: &dyn ExecutionContext<crate::js::Types>,
    global_object: &JsObject,
) -> Option<GlobalScope> {
    ec.with_object_any(global_object).and_then(|data| {
        if let Some(window) = data.downcast_ref::<Window>() {
            Some(window.global_scope.clone())
        } else {
            worker_global_scope_from(&*data).map(|scope| scope.global_scope.clone())
        }
    })
}

/// The worker global scope (its common interface) stored on a platform
/// object: a dedicated worker realm's global object is a
/// DedicatedWorkerGlobalScope (run-a-worker step 5), which embeds its
/// WorkerGlobalScope common interface.
/// <https://html.spec.whatwg.org/#global-object>
fn worker_global_scope_from(data: &dyn std::any::Any) -> Option<&WorkerGlobalScope> {
    data.downcast_ref::<DedicatedWorkerGlobalScope>()
        .map(|scope| &scope.worker_global_scope)
        .or_else(|| data.downcast_ref::<WorkerGlobalScope>())
}

/// <https://html.spec.whatwg.org/#global-object>
fn worker_global_scope_or_error(
    ec: &dyn ExecutionContext<crate::js::Types>,
    global_object: &JsObject,
) -> Option<WorkerGlobalScope> {
    ec.with_object_any(global_object)
        .and_then(|data| worker_global_scope_from(&*data).cloned())
}

/// Access the realm's worker global scope, when the global object is a
/// worker global scope.
/// <https://html.spec.whatwg.org/#global-object>
pub(crate) fn with_worker_global_scope<R>(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
    f: impl FnOnce(
        &WorkerGlobalScope,
        &mut dyn ExecutionContext<crate::js::Types>,
    ) -> Completion<R, crate::js::Types>,
) -> Completion<R, crate::js::Types> {
    let global_object = ec.realm_global_object();
    let Some(worker_global_scope) = worker_global_scope_or_error(ec, &global_object) else {
        return Err(ec.new_type_error("global object is not a WorkerGlobalScope"));
    };
    let worker_global_scope = worker_global_scope.clone();
    f(&worker_global_scope, ec)
}

/// Access the realm's dedicated worker global scope (the global object of a
/// dedicated worker realm, run-a-worker step 5), for its dedicated members
/// (its associated inside port and the port message queue that gates the
/// messages the owner posts).
/// <https://html.spec.whatwg.org/#global-object>
pub(crate) fn with_dedicated_worker_global_scope<R>(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
    f: impl FnOnce(
        &DedicatedWorkerGlobalScope,
        &mut dyn ExecutionContext<crate::js::Types>,
    ) -> Completion<R, crate::js::Types>,
) -> Completion<R, crate::js::Types> {
    let Some(dedicated_scope) = ec
        .with_object_any(&ec.realm_global_object())
        .and_then(|data| data.downcast_ref::<DedicatedWorkerGlobalScope>().cloned())
    else {
        return Err(ec.new_type_error("global object is not a DedicatedWorkerGlobalScope"));
    };
    f(&dedicated_scope, ec)
}

/// Log one trace event through the realm's trace sender. General for every
/// spec a content realm records; the caller names the spec and action.
#[track_caller]
pub(crate) fn log_tla_event(
    ec: &mut dyn ExecutionContext<Types>,
    spec: &str,
    event: &str,
    args: Vec<String>,
) {
    match with_global_scope(ec, |global_scope, _ec| Ok(global_scope.trace_sender())) {
        Ok(Some(sender)) => {
            verification::log_event(&sender, spec, "formal-web:content", event, args);
        }
        Ok(None) => {}
        Err(error) => {
            error!(
                "failed to read realm trace sender for {event}: {}",
                error.display()
            );
        }
    }
}

/// Log one trace event with the realm's trace environment id as the first
/// argument, through an already-resolved global scope. General for every
/// spec whose trace events start with the realm's environment id.
#[track_caller]
pub(crate) fn log_tla_event_with_environment_for_scope(
    global_scope: &GlobalScope,
    spec: &str,
    event: &str,
    mut args: Vec<String>,
) {
    if let (Some(sender), Some(environment)) = (
        global_scope.trace_sender(),
        global_scope.file_system_environment_id(),
    ) {
        args.insert(0, environment.to_string());
        verification::log_event(&sender, spec, "formal-web:content", event, args);
    }
}

/// Log one trace event with the realm's trace environment id as the first
/// argument. General for every spec whose trace events start with the realm's
/// environment id.
#[track_caller]
pub(crate) fn log_tla_event_with_environment(
    ec: &mut dyn ExecutionContext<Types>,
    spec: &str,
    event: &str,
    args: Vec<String>,
) {
    match with_global_scope(ec, |global_scope, _ec| Ok(global_scope.clone())) {
        Ok(global_scope) => {
            log_tla_event_with_environment_for_scope(&global_scope, spec, event, args)
        }
        Err(error) => {
            error!(
                "failed to read realm for trace event {event}: {}",
                error.display()
            );
        }
    }
}

/// Whether the realm has a trace sender, so callers can skip building trace
/// tokens when tracing is off. General for every spec.
pub(crate) fn tla_trace_enabled(ec: &mut dyn ExecutionContext<Types>) -> bool {
    with_global_scope(ec, |global_scope, _ec| {
        Ok(global_scope.trace_sender().is_some())
    })
    .unwrap_or(false)
}

/// A trace token for a chunk's bytes; specs that compare chunk values and
/// track their count use a stable hash in place of the bytes.
pub(crate) fn tla_value_token(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("v{hash:016x}")
}

/// <https://html.spec.whatwg.org/#global-object>
pub(crate) fn with_global_scope<R>(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
    f: impl FnOnce(
        &GlobalScope,
        &mut dyn ExecutionContext<crate::js::Types>,
    ) -> Completion<R, crate::js::Types>,
) -> Completion<R, crate::js::Types> {
    // Clone the handle out of the object registry so `f` can borrow `ec`
    // mutably; the clone shares all GC-managed state with the registered
    // platform object.
    let global_object = ec.realm_global_object();
    let Some(gs) = global_scope_or_error(ec, &global_object) else {
        return Err(ec.new_type_error("global object is not a Window or WorkerGlobalScope"));
    };
    let gs = gs.clone();
    f(&gs, ec)
}

/// Apply the document's pending style and layout updates before a member that
/// reads geometry answers. A worker global scope has no layout to flush.
pub(crate) fn flush_style_and_layout(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<(), crate::js::Types> {
    with_global_scope(ec, |global_scope, _ec| {
        global_scope.flush_style_and_layout();
        Ok(())
    })
}

pub(crate) fn document_object(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<<crate::js::Types as JsTypes>::JsObject, crate::js::Types> {
    let missing_err = ec.new_type_error("missing document object");
    with_global_scope(ec, |global_scope, ec| {
        global_scope.document_object(ec).ok_or(missing_err)
    })
}

pub(crate) fn queue_detached_candidates(
    node_ids: &[NodeId],
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<(), crate::js::Types> {
    if node_ids.is_empty() {
        return Ok(());
    }
    with_global_scope(ec, |global_scope, _ec| {
        global_scope.queue_detached_candidates(node_ids);
        Ok(())
    })
}

pub(crate) fn take_animation_frame_callbacks(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<Vec<crate::webidl::Callback>, crate::js::Types> {
    with_global_scope(ec, |global_scope, ec| {
        Ok(global_scope.take_animation_frame_callbacks(ec))
    })
}

pub(crate) fn has_pending_animation_frame_callbacks(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<bool, crate::js::Types> {
    with_global_scope(ec, |global_scope, ec| {
        Ok(global_scope.has_pending_animation_frame_callbacks(ec))
    })
}

pub(crate) fn resolve_element_object(
    node_id: NodeId,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<<crate::js::Types as JsTypes>::JsObject, crate::js::Types> {
    // Read cache + document via immutable GlobalScope access.
    let global_object = ec.realm_global_object();
    let (cached, document) = match global_scope_or_error(ec, &global_object) {
        Some(gs) => (gs.cached_node_object(node_id, ec), gs.document()),
        None => return Err(ec.new_type_error("global object is not a Window")),
    };
    if let Some(object) = cached {
        return Ok(object);
    }

    // Create platform object (mutable ec, no GlobalScope borrow active).
    let object = element_object_from_document(document.clone(), node_id, ec)?;

    // Compile and activate the element's `on*` content attributes (e.g.
    // `onload="..."`) now that the platform object exists, so the handlers
    // fire on the element's events.  Parser-set attributes are covered
    // because element platform objects are created through this resolver
    // (and the iframe load event steps resolve the element here before
    // firing the load event); attributes set later via setAttribute are not
    // synced yet.
    sync_event_handler_content_attributes(&document, node_id, &object, ec)?;

    // Cache the result (immutable GlobalScope access).
    if let Some(gs) = global_scope_or_error(ec, &global_object) {
        gs.cache_node_object(node_id, object.clone(), ec);
    }

    Ok(object)
}

pub(crate) fn object_for_existing_node(
    document: Rc<RefCell<BaseDocument>>,
    node_id: NodeId,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<<crate::js::Types as JsTypes>::JsObject, crate::js::Types> {
    let global_object = ec.realm_global_object();
    let cached = match global_scope_or_error(ec, &global_object) {
        Some(gs) => gs.cached_node_object(node_id, ec),
        None => return Err(ec.new_type_error("global object is not a Window")),
    };
    if let Some(object) = cached {
        return Ok(object);
    }

    let is_element = document
        .borrow()
        .get_node(node_id)
        .is_some_and(BlitzNode::is_element);
    if is_element {
        resolve_element_object(node_id, ec)
    } else {
        resolve_or_create_text_node_object(document, node_id, ec)
    }
}

pub(crate) fn resolve_or_create_text_node_object(
    document: Rc<RefCell<BaseDocument>>,
    node_id: NodeId,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<<crate::js::Types as JsTypes>::JsObject, crate::js::Types> {
    let global_object = ec.realm_global_object();
    let cached = match global_scope_or_error(ec, &global_object) {
        Some(gs) => gs.cached_node_object(node_id, ec),
        None => return Err(ec.new_type_error("global object is not a Window")),
    };
    if let Some(object) = cached {
        return Ok(object);
    }

    let object =
        create_interface_instance::<crate::js::Types, Node>(Node::new(document, node_id, ec), ec)?;

    if let Some(gs) = global_scope_or_error(ec, &global_object) {
        gs.cache_node_object(node_id, object.clone(), ec);
    }

    Ok(object)
}

/// Filter an element's `on*` content attributes and sync each one to its
/// event handler: the namespace/name filter and the event handler target
/// resolution of the sync run here; the remaining steps run in
/// html::event_handler::sync_event_handler_content_attribute.
fn sync_event_handler_content_attributes(
    document: &Rc<RefCell<BaseDocument>>,
    node_id: NodeId,
    object: &JsObject,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<(), crate::js::Types> {
    // Note: The sandboxed scripts browsing context flag blocks script
    // execution, so an event handler content attribute is never compiled.
    // <https://html.spec.whatwg.org/#sandboxed-scripts-browsing-context-flag>
    let scripts_allowed = with_global_scope(ec, |global_scope, _ec| {
        Ok(global_scope.active_sandboxing_flag_set().allows_scripts())
    })?;
    if !scripts_allowed {
        return Ok(());
    }
    let Some(event_target) = event_target_from_js_object(ec, object) else {
        return Ok(());
    };
    // Clone the attributes out of the document borrow before compiling the
    // handlers (compilation allocates and must not run under the borrow).
    let attributes: Vec<(String, String)> = document
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .map(|element| {
            element
                .attrs
                .iter()
                .filter(|attribute| attribute.name.ns.is_empty())
                .filter_map(|attribute| {
                    let event_type = (*attribute.name.local).strip_prefix("on")?;
                    Some((event_type.to_owned(), attribute.value.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    for (event_type, source) in attributes {
        crate::html::event_handler::sync_event_handler_content_attribute(
            &event_target,
            &event_type,
            Some(&source),
            ec,
        )?;
    }
    Ok(())
}

/// Use `try_with_event_target_mut` to set the reflector on the EventTarget
/// embedded in a platform object JsObject.
fn element_object_from_document(
    document: Rc<RefCell<BaseDocument>>,
    node_id: NodeId,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<<crate::js::Types as JsTypes>::JsObject, crate::js::Types> {
    let kind = document
        .borrow()
        .get_node(node_id)
        .and_then(|node| node.element_data())
        .map(|element| {
            if element.name.ns == ns!(html) {
                if element.name.local == local_name!("video") {
                    4_u8
                } else if element.name.local == local_name!("a") {
                    2_u8
                } else if element.name.local == local_name!("iframe") {
                    3_u8
                } else if element.name.local == local_name!("input") {
                    5_u8
                } else if element.name.local == local_name!("canvas") {
                    6_u8
                } else if element.name.local == local_name!("img") {
                    7_u8
                } else {
                    1_u8
                }
            } else {
                0_u8
            }
        })
        .unwrap_or(0);

    let object = match kind {
        5 => create_interface_instance::<crate::js::Types, HTMLInputElement>(
            HTMLInputElement::new(document, node_id, ec),
            ec,
        ),
        6 => create_interface_instance::<crate::js::Types, HTMLCanvasElement>(
            HTMLCanvasElement::new(document, node_id, ec),
            ec,
        ),
        7 => create_interface_instance::<crate::js::Types, HTMLImageElement>(
            HTMLImageElement::new(document, node_id, ec),
            ec,
        ),
        4 => create_interface_instance::<crate::js::Types, HTMLVideoElement>(
            HTMLVideoElement::new(document, node_id, ec),
            ec,
        ),
        3 => create_interface_instance::<crate::js::Types, HTMLIFrameElement>(
            HTMLIFrameElement::new(document, node_id, ec),
            ec,
        ),
        2 => create_interface_instance::<crate::js::Types, HTMLAnchorElement>(
            HTMLAnchorElement::new(document, node_id, ec),
            ec,
        ),
        1 => create_interface_instance::<crate::js::Types, HTMLElement>(
            HTMLElement::new(document, node_id, ec),
            ec,
        ),
        _ => create_interface_instance::<crate::js::Types, Element>(
            Element::new(document, node_id, ec),
            ec,
        ),
    }?;
    Ok(object)
}

/// <https://dom.spec.whatwg.org/#concept-event-dispatch>
// Note: The dispatch algorithm's Step 2 builds the event path by walking the
// DOM parent chain. This function implements only that parent-chain traversal
// for click events from the UI event system, without shadow-tree or slot steps.
pub(crate) fn build_path_from_target_js_object(
    target_object: &JsObject,
    ec: &mut dyn ExecutionContext<Types>,
) -> Vec<EventPathItem> {
    let mut path: Vec<EventPathItem> = Vec::new();
    let node_info = ec.with_object_any(target_object).and_then(|data| {
        if let Some(element) = data.downcast_ref::<Element>() {
            Some((element.node.node_id, element.node.document.clone()))
        } else if let Some(html_element) = data.downcast_ref::<HTMLElement>() {
            Some((
                html_element.element.node.node_id,
                html_element.element.node.document.clone(),
            ))
        } else if let Some(anchor) = data.downcast_ref::<HTMLAnchorElement>() {
            Some((
                anchor.html_element.element.node.node_id,
                anchor.html_element.element.node.document.clone(),
            ))
        } else if let Some(iframe) = data.downcast_ref::<HTMLIFrameElement>() {
            Some((
                iframe.html_element.element.node.node_id,
                iframe.html_element.element.node.document.clone(),
            ))
        } else if let Some(input) = data.downcast_ref::<HTMLInputElement>() {
            Some((
                input.html_element.element.node.node_id,
                input.html_element.element.node.document.clone(),
            ))
        } else if let Some(image) = data.downcast_ref::<HTMLImageElement>() {
            Some((
                image.html_element.element.node.node_id,
                image.html_element.element.node.document.clone(),
            ))
        } else if let Some(media) = data.downcast_ref::<HTMLMediaElement>() {
            Some((
                media.html_element.element.node.node_id,
                media.html_element.element.node.document.clone(),
            ))
        } else if let Some(video) = data.downcast_ref::<HTMLVideoElement>() {
            Some((
                video.media_element.html_element.element.node.node_id,
                video
                    .media_element
                    .html_element
                    .element
                    .node
                    .document
                    .clone(),
            ))
        } else if let Some(node) = data.downcast_ref::<Node>() {
            Some((node.node_id, node.document.clone()))
        } else {
            data.downcast_ref::<Document>()
                .map(|document| (document.node.node_id, document.node.document.clone()))
        }
    });

    if let Some((node_id, document)) = node_info {
        if let Some(event_target) = event_target_from_js_object(ec, target_object) {
            path.push(EventPathItem {
                invocation_target: event_target.clone(),
                shadow_adjusted_target: Some(event_target),
                has_activation_behavior: target_is_anchor_with_href(ec, target_object),
            });
        }
        let mut current_node_id = node_id;
        let mut visited = HashSet::new();
        visited.insert(node_id);
        loop {
            let parent_id = {
                let doc = document.borrow();
                doc.get_node(current_node_id).and_then(|n| n.parent)
            };
            match parent_id {
                Some(pid) if !visited.contains(&pid) => {
                    visited.insert(pid);
                    if let Ok(parent_object) = resolve_element_object(pid, ec) {
                        if let Some(parent_event_target) =
                            event_target_from_js_object(ec, &parent_object)
                        {
                            path.push(EventPathItem {
                                invocation_target: parent_event_target,
                                shadow_adjusted_target: None,
                                has_activation_behavior: target_is_anchor_with_href(
                                    ec,
                                    &parent_object,
                                ),
                            });
                        }
                        current_node_id = pid;
                    } else {
                        current_node_id = pid;
                    }
                }
                _ => break,
            }
        }
    } else {
        if let Some(event_target) = event_target_from_js_object(ec, target_object) {
            path.push(EventPathItem {
                invocation_target: event_target.clone(),
                shadow_adjusted_target: Some(event_target),
                has_activation_behavior: target_is_anchor_with_href(ec, target_object),
            });
        }
    }
    path
}

/// <https://html.spec.whatwg.org/#links-created-by-a-and-area-elements:activation-behaviour-2>
fn target_is_anchor_with_href(
    ec: &mut dyn ExecutionContext<Types>,
    target_object: &JsObject,
) -> bool {
    ec.with_object_any(target_object)
        .and_then(|data| {
            data.downcast_ref::<HTMLAnchorElement>()
                .map(|anchor| anchor.href_attribute().is_some())
        })
        .unwrap_or(false)
}

/// <https://dom.spec.whatwg.org/#concept-event-dispatch>
// Note: This is the content-process portion of the dispatch algorithm's
// Step 12.1, "run activationTarget's activation behavior with event". The
// element kind is resolved from the path item's platform object and the
// behavior is dispatched to the element's ActivationBehavior implementation.
pub(crate) fn run_activation_behavior_for_path(
    ec: &mut dyn ExecutionContext<Types>,
    path: &[EventPathItem],
) -> Completion<(), Types> {
    let Some(activation_item) = path.iter().find(|item| item.has_activation_behavior) else {
        return Ok(());
    };
    // Resolve the element from the invocation target's reflector.
    let Some(reflector) = activation_item
        .invocation_target
        .reflector
        .as_ref()
        .cloned()
    else {
        return Ok(());
    };
    // Dispatch to the element kind's activation behavior implementation: the
    // platform object is downcast to the concrete element struct (e.g.
    // HTMLAnchorElement), which implements ActivationBehavior.
    let Some(anchor) = ec
        .with_object_any(&reflector)
        .and_then(|data| data.downcast_ref::<HTMLAnchorElement>().cloned())
    else {
        // TODO: HTMLAreaElement, HTMLInputElement, HTMLButtonElement, and
        // other element kinds with activation behavior are not yet modeled.
        return Ok(());
    };

    // Gather the navigation context from the realm's global scope. The scope
    // is cloned out of the object registry so its lifetime does not borrow `ec`
    // (the activation behavior also needs the engine for local realm setup).
    let global_scope = with_global_scope(ec, |global_scope, _ec| Ok(global_scope.clone()))?;
    let source_navigable_id = global_scope.source_navigable_id();
    let parent_traversable_id = global_scope.parent_traversable_id();
    let top_level_traversable_id = global_scope.top_level_traversable_id();
    let creation_url = global_scope.creation_url();
    let event_sender = global_scope.event_sender();
    let (Some(source_navigable_id), Some(creation_url), Some(event_sender)) =
        (source_navigable_id, creation_url, event_sender)
    else {
        return Ok(());
    };
    let top_level_traversable_id = top_level_traversable_id.unwrap_or(source_navigable_id);
    let window_global = ec.global_object();
    let parent_engine = ec.as_any_mut().downcast_mut::<crate::js::Engine>();

    anchor
        .activation_behavior(
            source_navigable_id,
            parent_traversable_id,
            top_level_traversable_id,
            &creation_url,
            &reflector,
            &event_sender,
            Some(&global_scope),
            Some(window_global),
            parent_engine,
        )
        .map_err(|error| ec.new_type_error(&error))?;
    Ok(())
}
