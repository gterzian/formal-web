use js_engine::{Completion, ExecutionContext, JsTypes};
use std::{cell::RefCell, rc::Rc};
use url_crate::Url;

use crate::js::platform_objects::with_global_scope;
use crate::js::{Engine, Types};
use environment_settings_object::RealmWiring;
use event_loop::EventLoopTaskSources;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;
use log::error;
mod activation_behavior;
mod canvas;
pub(crate) mod channel_messaging;
pub(crate) use channel_messaging::ChannelMessaging;
pub(crate) mod common_microsyntaxes;
pub(crate) mod dispatch;
pub(crate) mod document_load;
pub(crate) mod document_providers;
pub(crate) mod dom_string_list;
pub(crate) mod dom_trees;
pub(crate) mod environment_settings_object;
pub(crate) mod event_handler;
pub(crate) mod event_loop;
mod global_scope;
mod html_anchor_element;
mod html_dom_tree;
mod html_element;
pub(crate) mod html_iframe_element;
pub(crate) mod html_image_element;
pub(crate) mod html_input_element;
pub(crate) mod html_media_element;
mod html_parser;
pub(crate) mod html_video_element;
mod hyperlink_element_utils;
pub(crate) mod images_processing_model;
mod location;
pub(crate) mod message_event;
pub(crate) mod messageport;
mod navigator;
pub(crate) use navigator::Navigator;
pub(crate) mod page_transition_event;
pub(crate) mod sandboxing;
pub(crate) mod spin_the_event_loop;
pub(crate) mod structured_data;
pub(crate) mod timers;
pub(crate) mod ui_events;
mod window;
mod window_or_worker_global_scope;
pub(crate) mod windowproxy;
pub(crate) mod workers;

use blitz_dom::{BaseDocument, DocumentConfig};
use ipc::IpcSender;
use ipc_messages::content::{
    BrowsingContextCreationKind, BrowsingContextCreationRequest, DocumentId, Event as ContentEvent,
    EventLoopId, FrameId, NavigableId, NavigateRequest, NavigationId, UserNavigationInvolvement,
};

pub(crate) use activation_behavior::ActivationBehavior;
pub use canvas::CanvasRenderingContext2D;
pub use canvas::HTMLCanvasElement;
pub use canvas::OffscreenCanvas;
pub use canvas::OffscreenCanvasRenderingContext2D;
pub(crate) use canvas::{OffscreenCanvasContextMode, RenderingContext2D};
pub(crate) use dom_string_list::DOMStringList;
pub use environment_settings_object::EnvironmentSettingsObject;
pub use global_scope::GlobalScope;
pub use global_scope::GlobalScopeKind;
pub(crate) use global_scope::TimerHandler;
pub(crate) use global_scope::{MediaPipelineRegistry, NewDocumentRegistry, VideoPaintRegistry};

pub use html_anchor_element::HTMLAnchorElement;
pub(crate) use html_dom_tree::{
    run_dom_post_connection_steps_for_document, run_dom_removing_steps_for_document,
};
pub use html_element::HTMLElement;
pub(crate) use html_element::{
    inline_style_properties_for_element, resolved_style_properties_for_element,
};
pub use html_iframe_element::HTMLIFrameElement;
pub(crate) use html_iframe_element::{
    fire_deferred_iframe_load_events, process_iframe_attributes,
    run_iframe_load_event_steps_for_traversable, run_iframe_post_connection_steps,
    run_iframe_removing_steps,
};
pub use html_image_element::HTMLImageElement;
pub use html_input_element::HTMLInputElement;
pub use html_media_element::{HTMLMediaElement, MediaError};
pub(crate) use html_parser::PendingParserScript;
pub use html_parser::{JsHtmlParserProvider, execute_parser_scripts, parse_html_into_document};
pub use html_video_element::HTMLVideoElement;
pub(crate) use hyperlink_element_utils::HyperlinkElementUtils;
pub(crate) use ipc_messages::sandboxing::SandboxingFlagSet;
pub use location::Location;
pub(crate) use location::LocationError;
pub(crate) use message_event::{MessageEvent, MessageEventInit};
pub(crate) use messageport::{MessageChannel, MessagePort};
pub(crate) use page_transition_event::{PageTransitionEvent, fire_a_page_transition_event};
pub use window::Window;
pub(crate) use window::window_computed_style_properties_for_element;
pub(crate) use window::{PostMessageOptions, window_post_message_steps};
pub(crate) use window_or_worker_global_scope::WindowOrWorkerGlobalScope;
pub(crate) use windowproxy::WindowProxy;
pub(crate) use workers::{
    DedicatedWorkerGlobalScope, Worker, WorkerGlobalScope, WorkerLocation, WorkerNavigator,
    WorkerType,
};

/// The realm state `creating a new browsing context and document` creates: the
/// realm's global object, its Window, its settings object, and its document.
pub(crate) type NewRealmDocument = (
    JsObject,
    Window,
    EnvironmentSettingsObject,
    Rc<RefCell<BaseDocument>>,
);

/// The document <https://html.spec.whatwg.org/#creating-a-new-browsing-context>
/// creates in this process, and the realm it runs in.
pub(crate) struct CreatedDocument {
    /// <https://html.spec.whatwg.org/#document>
    pub(crate) document_id: DocumentId,
    pub(crate) realm: NewRealmDocument,
}

/// The browsing context and document
/// <https://html.spec.whatwg.org/#creating-a-new-browsing-context> returns.
pub(crate) struct CreatedBrowsingContextAndDocument {
    /// The browsing context, identified by the navigable it runs as.
    pub(crate) navigable_id: NavigableId,
    /// The document step 15 creates.  `None` when the creation origin is a new
    /// opaque origin: its agent cluster is not this process's, so the user agent
    /// asks the agent's content process for the document with
    /// `Command::CreateBrowsingContextDocument`.
    pub(crate) document: Option<CreatedDocument>,
}

/// The `creator`, `embedder`, and `group` arguments of
/// <https://html.spec.whatwg.org/#creating-a-new-browsing-context>, and the
/// realm the new document is created in when it is this process's.
pub(crate) enum BrowsingContextCreation<'a> {
    /// `creator` is the parent document, `embedder` is the iframe element, and
    /// `group` is the creator document's top-level browsing context's group
    /// (<https://html.spec.whatwg.org/#create-a-new-child-navigable> step 3).
    Child {
        parent_traversable_id: NavigableId,
        content_frame_id: FrameId,
        target_name: Option<String>,
        /// The creator document's realm, which the child's realm derives from.
        parent_engine: Option<&'a mut Engine>,
        task_sources: EventLoopTaskSources,
    },
    /// `creator` is the opener's active document, `embedder` is null, and
    /// `group` is the opener's top-level browsing context's group
    /// (<https://html.spec.whatwg.org/#creating-a-new-auxiliary-browsing-context>
    /// step 4).
    Auxiliary {
        opener_navigable_id: NavigableId,
        target_name: Option<String>,
        /// The creator document's realm, which the popup's realm derives from.
        parent_engine: Option<&'a mut Engine>,
        task_sources: EventLoopTaskSources,
    },
    /// `creator` and `embedder` are null, and `group` is a new browsing context
    /// group
    /// (<https://html.spec.whatwg.org/#creating-a-new-top-level-browsing-context>
    /// step 1).  The new agent does not exist yet, so this process runs neither
    /// the realm- nor the document-creating steps.
    TopLevel {
        opener_navigable_id: Option<NavigableId>,
        target_name: String,
    },
}

/// <https://html.spec.whatwg.org/#queue-a-microtask>
pub fn queue_a_microtask<F>(ec: &mut dyn ExecutionContext<crate::js::Types>, callback: F)
where
    F: FnOnce(&mut dyn ExecutionContext<crate::js::Types>) -> Completion<JsValue, crate::js::Types>
        + 'static,
{
    // Note: Steps 1-7 (asserting a surrounding agent, setting eventLoop,
    // creating a new task, setting its steps/source/document/settings-object
    // set) are handled by the engine's job queue.  The realm carries
    // the agent/event-loop association.
    //
    // Step 1: Assert: there is a surrounding agent. I.e., this algorithm is
    //         not called while in parallel.
    let realm = ec.current_realm();

    // Step 9: Enqueue microtask on eventLoop's microtask queue.
    ec.enqueue_job_with_realm(
        realm,
        Box::new(move |job_ec| {
            let _ = callback(job_ec);
        }),
    );
}

/// <https://html.spec.whatwg.org/#await-a-stable-state>
pub fn await_a_stable_state<F>(
    ec: &mut dyn ExecutionContext<crate::js::Types>,
    synchronous_section: F,
) where
    F: FnOnce(&mut dyn ExecutionContext<crate::js::Types>) -> Completion<JsValue, crate::js::Types>
        + 'static,
{
    // Note: The preamble ("queue a microtask that runs the following steps, and
    // must then stop executing") is implemented by delegating to
    // queue_a_microtask.  The "stop executing" semantics are inherent: queuing
    // a microtask returns immediately and the synchronous section runs later.
    //
    // Step 1: Run the algorithm's synchronous section.
    //
    // Step 2: Resume execution of the algorithm in parallel, if appropriate, as
    //         described in the algorithm's steps.
    //         (Implicit — after the synchronous section returns, control
    //         resumes in the calling algorithm's in-parallel context.)
    queue_a_microtask(ec, synchronous_section);
}

/// <https://html.spec.whatwg.org/#creating-a-new-browsing-context>
pub(crate) fn create_a_new_browsing_context_and_document(
    navigable_id: NavigableId,
    mut creation: BrowsingContextCreation<'_>,
    creator_origin: Option<environment_settings_object::Origin>,
    sandboxing_flag_set: SandboxingFlagSet,
    event_sender: IpcSender<ContentEvent>,
    mut tracer: &mut verification::TLATracer,
) -> Result<CreatedBrowsingContextAndDocument, String> {
    // Step 1: "Let browsingContext be a new browsing context."
    // Note: Runs in the user agent, which creates the browsing context and
    // registers it in its browsing context group when it handles the creation
    // request this function sends.  The caller allocates `navigable_id` first,
    // so the request and every later message about the browsing context name
    // the same id.
    // Step 2: "Let unsafeContextCreationTime be the unsafe shared current time."
    // Note: Not implemented: document load timing info (step 14) is not created.
    // Step 3: "Let creatorOrigin be null."
    // Step 4: "Let creatorBaseURL be null."
    // Step 5: "If creator is non-null:"
    // Step 5.1: "Set creatorOrigin to creator's origin."
    // Note: The caller passes the creator document's origin as `creator_origin`.
    // Step 5.2: "Set creatorBaseURL to creator's document base URL."
    // Step 5.3: "Set browsingContext's virtual browsing context group ID to
    //           creator's browsing context's top-level browsing context's virtual
    //           browsing context group ID."
    // Note: Steps 5.2-5.3 are not implemented: the about base URL is not tracked
    // and virtual browsing context group ids do not exist.
    // Step 6: "Let sandboxFlags be the result of determining the creation
    //         sandboxing flags given browsingContext and embedder."
    // Note: The caller determines the flags from the embedder element's sandbox
    // attribute and the creator document's active sandboxing flag set
    // (<https://html.spec.whatwg.org/#determining-the-creation-sandboxing-flags>)
    // and passes them as `sandboxing_flag_set`.  CSP-derived and embedder flags
    // are not tracked.
    // Step 7: "Let origin be the result of determining the origin given
    //         about:blank, sandboxFlags, and creatorOrigin."
    let origin = ipc_messages::origin::determine_the_origin(
        "about:blank",
        sandboxing_flag_set,
        creator_origin.as_ref(),
    )?;
    // Note: The inherited origin is what lets the initial about:blank Window be
    // reused for a same-origin first navigation (step 10 of
    // `initialise-the-document-object`).
    match &creation {
        BrowsingContextCreation::Child {
            parent_traversable_id,
            ..
        } => verification::tla_log!(
            tracer,
            "ContentCreateChildNavigable",
            navigable_id,
            *parent_traversable_id,
            origin.partition_key(),
            origin.site().identity_key()
        ),
        BrowsingContextCreation::Auxiliary {
            opener_navigable_id,
            ..
        } => verification::tla_log!(
            tracer,
            "ContentCreateTopLevelNavigable",
            navigable_id,
            opener_navigable_id,
            origin.partition_key(),
            origin.site().identity_key()
        ),
        BrowsingContextCreation::TopLevel {
            opener_navigable_id,
            ..
        } => verification::tla_log!(
            tracer,
            "ContentCreateTopLevelNavigable",
            navigable_id,
            opener_navigable_id.map_or_else(|| String::from("none"), |id| id.to_string()),
            origin.partition_key(),
            origin.site().identity_key()
        ),
    }
    // Step 8: "Let permissionsPolicy be the result of creating a permissions
    //         policy given embedder and origin."
    // Note: Not implemented.
    // Step 9: "Let agent be the result of obtaining a similar-origin window agent
    //         given origin, group, and false."
    // Note: Runs in the user agent, which resolves the event loop from the
    // origin and the browsing context group: a new agent cluster and agent for a
    // top-level traversable (via
    // `UserAgent::obtain_similar_origin_window_agent`), or the group's existing
    // cluster for the origin.  Steps 10, 13, 15 and 22 then run on that agent:
    // this process runs them when the agent is its own, and the user agent asks
    // another process for them with `Command::CreateBrowsingContextDocument`
    // otherwise.
    let document_id = match &creation {
        BrowsingContextCreation::Child { .. } | BrowsingContextCreation::Auxiliary { .. } => {
            Some(DocumentId::new())
        }
        BrowsingContextCreation::TopLevel { .. } => None,
    };
    // Note: Step 9 runs in the user agent, but its answer differs from this process only when
    // the creation origin is a new opaque origin: an inherited origin's agent cluster is the
    // creator's, whose agent is this process's.  So a child or auxiliary context whose origin is
    // the creator's origin creates its document here, and one whose origin is a sandboxed opaque
    // origin leaves the document to the agent's process, which the user agent asks for it.
    let document_is_created_here = matches!(
        &creation,
        BrowsingContextCreation::Child { .. } | BrowsingContextCreation::Auxiliary { .. }
    ) && !sandboxing_flag_set.forces_opaque_origin()
        && creator_origin.is_some();
    let created_document = match &mut creation {
        BrowsingContextCreation::Child {
            parent_engine,
            task_sources,
            ..
        }
        | BrowsingContextCreation::Auxiliary {
            parent_engine,
            task_sources,
            ..
        } if document_is_created_here => {
            let parent_engine = parent_engine.as_deref_mut();
            let task_sources = task_sources.clone();
            // Step 15: "Let document be a new Document, with: type "html";
            // content type "text/html"; mode "quirks"; origin origin; browsing
            // context browsingContext; permissions policy permissionsPolicy;
            // active sandboxing flag set sandboxFlags; load timing info
            // loadTimingInfo; is initial about:blank true; about base URL
            // creatorBaseURL; allow declarative shadow roots true; custom
            // element registry a new CustomElementRegistry object."
            // Note: Run ahead of steps 10 and 13, which the spec performs before
            // creating the Document: the realm setup below needs the domain-level
            // Document to build the Document and Window platform objects.  The
            // platform Document object is created inside step 10, within the new
            // realm.  "is initial about:blank" is tracked in the user agent's
            // document state; the remaining Document properties are not
            // implemented.
            let document_id = document_id.ok_or_else(|| {
                String::from("a browsing context whose document is created here has no document id")
            })?;
            let document = Rc::new(RefCell::new(BaseDocument::new(DocumentConfig {
                viewport: None,
                base_url: None,
                shell_provider: None,
                html_parser_provider: None,
                ..DocumentConfig::default()
            })));

            // Step 10: "Let realm execution context be the result of creating a
            // new realm given agent and the following customizations: for the
            // global object, create a new Window object; for the global this
            // binding, use browsingContext's WindowProxy object."
            // Step 11: "Let topLevelCreationURL be the return value of running
            // these steps:"
            // Step 11.1: "If embedder is non-null, then return embedder's
            // relevant settings object's top-level creation URL."
            // Step 11.2: "If creator is non-null, then return creator's relevant
            // settings object's top-level creation URL."
            // Step 11.3: "Return about:blank."
            // Step 12: "Let topLevelOrigin be origin if embedder is null;
            // otherwise embedder's relevant settings object's top-level origin."
            // Step 13: "Set up a window environment settings object with
            // about:blank, realm execution context, null, topLevelCreationURL,
            // and topLevelOrigin."
            // Step 14: "Let loadTimingInfo be a new document load timing info
            // with its navigation start time set to the result of calling coarsen
            // time with unsafeContextCreationTime and the new environment
            // settings object's cross-origin isolated capability."
            // Note: Steps 10 and 13 run together in `create_a_new_realm`, which
            // returns the settings object whose realm execution context backs the
            // new realm.  Steps 11-12 and 14 are not implemented: top-level
            // creation URL/origin and load timing info are not tracked.
            let (global_object, window, settings) = create_a_new_realm(
                parent_engine,
                Rc::clone(&document),
                Some(origin.clone()),
                sandboxing_flag_set,
                RealmWiring {
                    source_navigable_id: navigable_id,
                    document_id,
                    event_sender: event_sender.clone(),
                    task_sources,
                },
            )?;

            // Step 16: "Let iframeReferrerPolicy be the result of determining the
            // iframe element referrer policy given embedder."
            // Step 17: "Set document's internal ancestor origin objects list to
            // the result of running the internal ancestor origin objects list
            // creation steps given document and iframeReferrerPolicy."
            // Step 18: "Set document's ancestor origins list to the result of
            // running the ancestor origins list creation steps given document."
            // Note: Steps 16-18 are not implemented: referrer and ancestor state
            // is not tracked.
            // Step 19: "If creator is non-null:"
            // Step 19.1: "Set document's referrer to the serialization of
            // creator's URL."
            // Step 19.2: "Set document's policy container to a clone of creator's
            // policy container."
            // Step 19.3: "If creator's origin is same origin with creator's
            // relevant settings object's top-level origin, then set document's
            // opener policy to creator's browsing context's top-level browsing
            // context's active document's opener policy."
            // Note: Not implemented: creator-based state is not tracked.
            // Step 20: "Assert: document's URL and document's relevant settings
            // object's creation URL are about:blank."
            // Note: Holds: the creation URL passed to `new_in_realm` is
            // about:blank.
            // Step 21: "Mark document as ready for post-load tasks."
            // Note: Not implemented.
            // Step 22: "Populate with html/head/body given document."
            parse_html_into_document(&mut document.borrow_mut(), crate::EMPTY_HTML_DOCUMENT);

            Some(CreatedDocument {
                document_id,
                realm: (global_object, window, settings, document),
            })
        }
        BrowsingContextCreation::TopLevel { .. }
        | BrowsingContextCreation::Child { .. }
        | BrowsingContextCreation::Auxiliary { .. } => None,
    };
    let document_id = created_document
        .as_ref()
        .map(|created_document| created_document.document_id)
        .or(document_id);
    let kind = match &creation {
        BrowsingContextCreation::Child {
            parent_traversable_id,
            content_frame_id,
            target_name,
            ..
        } => BrowsingContextCreationKind::Child {
            parent_traversable_id: *parent_traversable_id,
            content_frame_id: *content_frame_id,
            document_id: document_id.ok_or_else(|| {
                String::from("child navigable browsing context created without a document id")
            })?,
            target_name: target_name.clone(),
        },
        BrowsingContextCreation::Auxiliary {
            opener_navigable_id,
            target_name,
            ..
        } => BrowsingContextCreationKind::Auxiliary {
            opener_navigable_id: *opener_navigable_id,
            document_id: document_id.ok_or_else(|| {
                String::from("auxiliary browsing context created without a document id")
            })?,
            target_name: target_name.clone(),
        },
        BrowsingContextCreation::TopLevel {
            opener_navigable_id,
            target_name,
        } => BrowsingContextCreationKind::TopLevel {
            opener_navigable_id: *opener_navigable_id,
            target_name: target_name.clone(),
        },
    };
    let request = BrowsingContextCreationRequest {
        navigable_id,
        kind,
        origin,
        sandboxing_flags: sandboxing_flag_set,
        document_created: created_document.is_some(),
    };
    event_sender
        .send(ContentEvent::CreateBrowsingContextRequested(request))
        .map_err(|error| format!("failed to send browsing context creation request: {error}"))?;

    // Step 23: "Make active document."
    // Note: Runs in the user agent; the caller records the returned document in
    // `active_documents_by_traversable`.
    // Step 24: "Completely finish loading document."
    // Note: The document-owning half runs in a content process: this process
    // for an inline creation (the caller finishes the load) and
    // `Command::CreateBrowsingContextDocument` for an opaque-origin document.
    // Step 25: "Return browsingContext and document."
    // Note: `document` is `None` when the agent is another content process's;
    // the user agent creates the document there with
    // `Command::CreateBrowsingContextDocument`.
    // Note: The caller must keep `document.realm`'s environment settings object
    // alive — dropping it drops the realm execution context and invalidates
    // JsObject handles.
    Ok(CreatedBrowsingContextAndDocument {
        navigable_id,
        document: created_document,
    })
}

/// <https://html.spec.whatwg.org/#creating-a-new-javascript-realm>
pub(crate) fn create_a_new_realm(
    mut parent_engine: Option<&mut Engine>,
    document: Rc<RefCell<BaseDocument>>,
    creator_origin: Option<environment_settings_object::Origin>,
    active_sandboxing_flag_set: SandboxingFlagSet,
    wiring: RealmWiring,
) -> Result<(JsObject, Window, EnvironmentSettingsObject), String> {
    // Step 1: Perform InitializeHostDefinedRealm() with the provided
    // customizations for creating the global object and the global this binding.
    // Note: The customizations come from step 10 of
    // <https://html.spec.whatwg.org/#creating-a-new-browsing-context>: for the
    // global object, create a new Window object (created by the realm setup and
    // extracted below); for the global this binding, use the browsing context's
    // WindowProxy object (approximated — the global this binding is the realm's
    // global object; WindowProxy platform objects are created lazily for
    // cross-realm access).  The realm is built by
    // `EnvironmentSettingsObject::new_in_realm` via build_realm/build_context,
    // which also creates the Document platform object for `document` (step 15
    // of that algorithm).
    // Steps 2-4: Let realm execution context be the running JavaScript
    // execution context.  Remove realm execution context from the JavaScript
    // execution context stack.  Let realm be realm execution context's Realm
    // component.
    // Note: Execution-context bookkeeping is performed inside the engine; the
    // resulting realm execution context is exposed as
    // `settings.realm_execution_context`.
    // Step 5: If agent's agent cluster's cross-origin isolation mode is "none":
    // Step 5.1: Let global be realm's global object.
    // Step 5.2: Let status be ! global.[[Delete]]("SharedArrayBuffer").
    // Step 5.3: Assert: status is true.
    // Note: Not performed: the SharedArrayBuffer property is not deleted from
    // the new realm's global object, even though the cross-origin isolation
    // mode of the browsing context groups this browser creates is "none" (see
    // `CrossOriginIsolationMode` in the user agent).
    // Step 6: Return realm execution context.
    // Note: Step 13 of
    // <https://html.spec.whatwg.org/#creating-a-new-browsing-context> (set up a
    // window environment settings object) is performed by the same call, which
    // is why this function returns the settings object rather than a bare realm
    // execution context.
    let creator_wiring = match parent_engine.as_mut() {
        Some(engine) => with_global_scope(&mut **engine, |global_scope, _ec| {
            Ok(Some((
                global_scope.new_document_registry(),
                global_scope.trace_sender(),
                global_scope.worker_owner_inbox(),
                global_scope.network_extension_sender(),
                global_scope.event_loop_id(),
                global_scope.content_command_sender(),
                global_scope.indexed_db_next_id(),
                global_scope.network_partition_event_loop_id(),
                global_scope.network_process_token(),
            )))
        })
        .map_err(|error| {
            format!(
                "failed to read the creator realm's document registry: {}",
                error.display()
            )
        })?,
        None => None,
    };
    let mut settings = EnvironmentSettingsObject::new_in_realm(
        parent_engine,
        document,
        Url::parse("about:blank").map_err(|error| error.to_string())?,
        creator_origin,
        active_sandboxing_flag_set,
        Some(wiring),
    )?;

    // Note: The Window platform object for the step 10 customization (for the
    // global object, create a new Window object) was created during realm
    // setup; extract it from the new realm's global object while the realm is
    // current.
    let global_object = settings.realm_execution_context.realm_global_object();
    let window = settings
        .realm_execution_context
        .with_object_any(&global_object)
        .and_then(|data| data.downcast_ref::<Window>().cloned())
        .ok_or_else(|| String::from("realm global object is not a Window"))?;
    if let Some((
        new_document_registry,
        trace_sender,
        worker_owner_inbox,
        network_extension_sender,
        event_loop_id,
        content_command_sender,
        indexed_db_next_id,
        network_partition_event_loop_id,
        network_process_token,
    )) = creator_wiring
    {
        with_global_scope(
            &mut settings.realm_execution_context,
            |global_scope, _ec| {
                if let Some(registry) = new_document_registry {
                    global_scope.set_new_document_registry(registry);
                }
                global_scope.set_trace_sender(trace_sender);
                if let Some(worker_owner_inbox) = worker_owner_inbox {
                    global_scope.set_worker_owner_inbox(worker_owner_inbox);
                }
                if let Some(network_extension_sender) = network_extension_sender {
                    global_scope.set_network_extension_sender(network_extension_sender);
                }
                if let Some(event_loop_id) = event_loop_id {
                    global_scope.set_event_loop_id(event_loop_id);
                }
                global_scope.set_file_system_environment_id(EventLoopId::new());
                if let Some(content_command_sender) = content_command_sender {
                    global_scope.set_content_command_sender(content_command_sender);
                }
                global_scope.set_indexed_db_next_id(indexed_db_next_id);
                if let Some(network_partition_event_loop_id) = network_partition_event_loop_id {
                    global_scope
                        .set_network_partition_event_loop_id(network_partition_event_loop_id);
                }
                if let Some(network_process_token) = network_process_token {
                    global_scope.set_network_process_token(network_process_token);
                }
                Ok(())
            },
        )
        .map_err(|error| format!("failed to share the document registry: {}", error.display()))?;
    }
    Ok((global_object, window, settings))
}

/// Forward a navigation request to the user agent, which runs
/// <https://html.spec.whatwg.org/#navigate> for the target navigable.
#[allow(clippy::too_many_arguments)]
pub(crate) fn navigate(
    event_sender: &IpcSender<ContentEvent>,
    source_navigable_id: NavigableId,
    chosen_navigable_id: Option<NavigableId>,
    destination_url: String,
    target: String,
    user_involvement: UserNavigationInvolvement,
    noopener: bool,
    referrer_policy: Option<String>,
    features_json: Option<String>,
    srcdoc_html: Option<String>,
    sandboxing_flags: Option<SandboxingFlagSet>,
) -> Result<(), String> {
    let request = NavigateRequest {
        navigation_id: Some(NavigationId::new()),
        source_navigable_id,
        chosen_navigable_id,
        destination_url,
        target,
        user_involvement,
        noopener,
        referrer_policy,
        features_json,
        srcdoc_html,
        sandboxing_flags,
    };
    event_sender
        .send(ContentEvent::NavigationRequested(request))
        .map_err(|error| format!("failed to send navigation request: {error}"))
}

/// <https://html.spec.whatwg.org/#the-rules-for-choosing-a-navigable>
pub(crate) struct ChosenNavigableResult {
    pub(crate) chosen_navigable_id: Option<NavigableId>,
    /// Whether this call created `chosen_navigable_id`'s browsing context
    /// (step 8), which decides the `windowType` branches of
    /// <https://html.spec.whatwg.org/#window-open-steps>.
    pub(crate) new_traversable: bool,
    pub(crate) return_window: Option<(Window, JsObject)>,
}

/// <https://html.spec.whatwg.org/#the-rules-for-choosing-a-navigable>
#[allow(clippy::too_many_arguments)]
pub(crate) fn the_rules_for_choosing_a_navigable(
    source_navigable_id: NavigableId,
    parent_navigable_id: Option<NavigableId>,
    top_level_navigable_id: NavigableId,
    target_name: &str,
    noopener: bool,
    global_scope: Option<&GlobalScope>,
    window_global: Option<<crate::js::Types as js_engine::JsTypes>::JsObject>,
    parent_engine: Option<&mut Engine>,
    event_sender: &IpcSender<ContentEvent>,
) -> ChosenNavigableResult {
    // Step 1: Let chosen be null.
    let mut chosen: Option<NavigableId> = None;

    // Note: Step 2 (windowType) and Step 3 (sandboxingFlagSet) are not
    // tracked as spec variables: `new_traversable` in the result is this
    // implementation's record that step 8 created a browsing context (the
    // "new and unrestricted"/"new with no opener" window types), and the
    // creation sandboxing flags are read from the current realm at step 8.

    // Step 4: If name is the empty string or an ASCII case-insensitive match for
    //         "_self", then set chosen to currentNavigable.
    if target_name.is_empty() || target_name.eq_ignore_ascii_case("_self") {
        chosen = Some(source_navigable_id);
    }

    // Step 5: Otherwise, if name is an ASCII case-insensitive match for "_parent",
    //         set chosen to currentNavigable's parent, if any, and currentNavigable
    //         otherwise.
    if chosen.is_none() && target_name.eq_ignore_ascii_case("_parent") {
        chosen = Some(parent_navigable_id.unwrap_or(source_navigable_id));
    }

    // Step 6: Otherwise, if name is an ASCII case-insensitive match for "_top", set
    //         chosen to currentNavigable's traversable navigable.
    if chosen.is_none() && target_name.eq_ignore_ascii_case("_top") {
        chosen = Some(top_level_navigable_id);
    }

    // Step 7: Otherwise, if name is not an ASCII case-insensitive match for "_blank"
    //         and noopener is false, then set chosen to the result of finding a
    //         navigable by target name given name and currentNavigable.
    if chosen.is_none() && !target_name.eq_ignore_ascii_case("_blank") && !noopener {
        // Content cannot cross-process lookup; delegate to UA.
        // TODO: implement local same-process target-name lookup against
        //       navigable registry.
    }

    // Step 8: If chosen is null, then a new top-level traversable is being requested.
    // <https://html.spec.whatwg.org/#creating-a-new-top-level-traversable>
    // Note: The creation is requested from the user agent, never performed by
    // the navigation request; the navigation follows on its own request.
    let Some(chosen) = chosen else {
        let Some(global_scope) = global_scope else {
            // No realm state to create a document with: the user agent
            // resolves the target and runs the creation inside the navigate
            // algorithm.
            return ChosenNavigableResult {
                chosen_navigable_id: None,
                new_traversable: false,
                return_window: None,
            };
        };
        let new_traversable_id = NavigableId::new();

        // Step 8.8: "Otherwise:"
        // Step 8.8.1: "Set chosen to the result of creating a new top-level
        //             traversable given currentNavigable's active browsing
        //             context, targetName, and currentNavigable."
        // <https://html.spec.whatwg.org/#creating-a-new-auxiliary-browsing-context>
        // Note: The auxiliary browsing context reuses the opener's group.  An
        // inherited origin's agent cluster is the opener's, so `window.open`
        // creates the realm here and returns that WindowProxy (step 19 of the
        // window open steps).  A popup sandboxing flag set (step 8.9) that
        // forces a new opaque origin leaves the document to the agent's content
        // process.  The flags travel with the creation request either way.
        if !noopener && window_global.is_some() {
            let mut tracer = verification::TLATracer::new(
                "Navigation",
                "formal-web:content",
                global_scope.trace_sender(),
            );
            let created = match global_scope.create_auxiliary_context_document(
                parent_engine,
                new_traversable_id,
                Some(target_name.to_owned()),
                &mut tracer,
            ) {
                Ok(created) => created,
                Err(error) => {
                    error!(
                        "the_rules_for_choosing_a_navigable: failed to create document: {error}"
                    );
                    return ChosenNavigableResult {
                        chosen_navigable_id: None,
                        new_traversable: false,
                        return_window: None,
                    };
                }
            };
            return match created.document {
                Some(created_document) => {
                    let document_id = created_document.document_id;
                    let (global_object, window, settings, document) = created_document.realm;
                    if let Err(error) = global_scope.register_new_traversable_document(
                        document_id,
                        settings,
                        document,
                    ) {
                        error!(
                            "the_rules_for_choosing_a_navigable: failed to register document: {error}"
                        );
                    }
                    ChosenNavigableResult {
                        chosen_navigable_id: Some(created.navigable_id),
                        new_traversable: true,
                        return_window: Some((window, global_object)),
                    }
                }
                // The popup's initial document has a new opaque origin (the
                // popup sandboxing flag set), so its agent belongs to another
                // content process: the user agent asks that process for the
                // document and `window.open` returns this realm's
                // cross-process WindowProxy for the navigable.
                None => ChosenNavigableResult {
                    chosen_navigable_id: Some(created.navigable_id),
                    new_traversable: true,
                    return_window: None,
                },
            };
        }

        // Step 8.7: "If noopener is true, then set chosen to the result of
        //           creating a new top-level traversable given null, targetName,
        //           and currentNavigable."
        // Step 8.8.1 for the case with no realm to create the document in.
        // Note: Either way the new document runs in a new agent, which does not
        // exist yet, so the user agent creates the agent first and then asks
        // that agent's content process for the document-creating steps.  The
        // opening navigable is recorded as the new browsing context's opener
        // unless noopener removed it.
        let opener_navigable_id = if noopener {
            None
        } else {
            Some(source_navigable_id)
        };
        // Step 8.9 of <https://html.spec.whatwg.org/#the-rules-for-choosing-a-navigable>: "If sandboxingFlagSet's sandbox propagates to auxiliary browsing contexts flag is set, then all the flags that are set in sandboxingFlagSet must be set in chosen's active browsing context's popup sandboxing flag set."
        // Note: The set travels with the creation request, so the user agent
        // stores it on the new navigable and its document is created with it.
        let active_sandboxing_flag_set = global_scope.active_sandboxing_flag_set();
        let popup_sandboxing_flag_set =
            if active_sandboxing_flag_set.propagates_to_auxiliary_contexts() {
                active_sandboxing_flag_set
            } else {
                SandboxingFlagSet::default()
            };
        let navigable_id = match create_a_new_browsing_context_and_document(
            new_traversable_id,
            BrowsingContextCreation::TopLevel {
                opener_navigable_id,
                target_name: target_name.to_owned(),
            },
            None,
            popup_sandboxing_flag_set,
            event_sender.clone(),
            &mut verification::TLATracer::new(
                "Navigation",
                "formal-web:content",
                global_scope.trace_sender(),
            ),
        )
        .map(|created| created.navigable_id)
        {
            Ok(navigable_id) => navigable_id,
            Err(error) => {
                error!("the_rules_for_choosing_a_navigable: {error}");
                return ChosenNavigableResult {
                    chosen_navigable_id: None,
                    new_traversable: false,
                    return_window: None,
                };
            }
        };
        return ChosenNavigableResult {
            chosen_navigable_id: Some(navigable_id),
            new_traversable: true,
            return_window: None,
        };
    };

    // Step 9: Return chosen and windowType.
    // Note: windowType is always "existing or none" (Step 2 deferred).
    // The return_window for _self / _parent / _top is the source document's
    // Window (correct for _self; _parent and _top that target a
    // different process are a known gap — see content/src/html/README.md).
    // The realm is the source window's realm here, so its platform data is
    // reachable from the parent engine's execution context.
    let return_window = window_global.as_ref().and_then(|object| {
        parent_engine
            .as_ref()
            .and_then(|engine| engine.with_object_any(object))
            .and_then(|data| data.downcast_ref::<Window>().cloned())
            .map(|window| (window, object.clone()))
    });
    ChosenNavigableResult {
        chosen_navigable_id: Some(chosen),
        new_traversable: false,
        return_window,
    }
}
