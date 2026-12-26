#![recursion_limit = "512"]

#[path = "../../webview/src/ui_event.rs"]
#[allow(dead_code)]
pub(crate) mod ui_event;

pub mod css;
pub(crate) mod fetch;
pub(crate) mod fileapi;
pub(crate) mod filesystem;
pub mod infra;
pub mod js;
pub mod testutils;
pub(crate) mod url;
pub(crate) mod url_pattern;

pub mod compression;
pub mod dom;
pub mod encoding;
#[cfg(test)]
mod generic_js_test;
pub mod html;
pub mod indexeddb;
pub mod storage;
pub mod streams;
pub mod ui_events;
#[cfg(all(boa_backend, feature = "wasm"))]
pub mod wasm;
pub mod webidl;

use crate::dom::document::DocumentReadiness;
use crate::dom::{EventTargetAccess, dispatch_with_path, fire_event, simple_path};
use crate::fileapi::filereader::handle_file_reader_task;
use crate::filesystem::handle_file_system_task;
use crate::html::document_load::{DocumentLoadState, LoadEventDelayHolder};
use crate::html::document_providers::{
    AssetRequest, DocumentProviders, IframeMutationSteps, PaintDirty,
    PendingEmbedOnlyAttributeChange, PendingIframeSteps, install_resource,
};
use crate::html::environment_settings_object::{Origin as SettingsOrigin, RealmWiring};
use crate::html::event_loop::{EventLoopTaskSources, Task, TaskQueue};
use crate::html::images_processing_model::{
    self, ImageAttributes, ImageFetchOutcome, ImageRegistry,
};
use crate::html::spin_the_event_loop::{PendingSpins, Spin, SpinEvent};
use crate::html::timers::MapOfActiveTimers;
use crate::html::timers::TimerRealm;
use crate::html::ui_events::{dispatch_trusted_click_event, dispatch_ui_event};
use crate::html::workers::dedicated_worker_agent::{
    WorkerChannelMessage, WorkerEvent, WorkerHandle, WorkerInbound, fire_worker_posted_message,
};
use crate::html::{
    EnvironmentSettingsObject, HTMLImageElement, HTMLVideoElement, JsHtmlParserProvider,
    MessageEvent, PendingParserScript, SandboxingFlagSet, Window, execute_parser_scripts,
    fire_a_page_transition_event, parse_html_into_document, process_iframe_attributes,
    run_dom_post_connection_steps_for_document, run_dom_removing_steps_for_document,
    run_iframe_load_event_steps_for_traversable, run_iframe_post_connection_steps,
    run_iframe_removing_steps,
    structured_data::safe_passing_of_structured_data::{
        SerializeWithTransferResult, structured_deserialize_with_transfer,
    },
    windowproxy::{WindowProxyBacking, same_content_process_backing},
    {MediaPipelineRegistry, NewDocumentRegistry, VideoPaintRegistry},
};
use crate::indexeddb::{handle_indexed_db_task, queue_a_database_task};
use crate::infra::strip_and_collapse_ascii_whitespace;
use crate::js::Engine;
use crate::js::downcast::{
    event_target_from_js_object, try_with_event_target_mut, with_cloned_platform_mut,
};
use crate::js::platform_objects::{
    document_object, log_tla_event_with_environment, log_tla_event_with_environment_for_scope,
    resolve_element_object, with_global_scope,
};
use crate::ui_event::deserialize_ui_event;
#[cfg(all(boa_backend, feature = "wasm"))]
use crate::wasm::{WasmResult, compile_continuation, compile_rejection, instantiate_continuation};
use anyrender::Scene as RenderScene;
use blitz_dom::{BaseDocument, DocumentConfig, MutationHooks, ResourceHooks};
use blitz_paint::paint_scene;
use blitz_traits::NodeId;
use blitz_traits::events::UiEvent;
use blitz_traits::net::Request;
use blitz_traits::shell::{ClipboardError, ColorScheme, ShellProvider, Viewport};
use data_url::DataUrl;
use html5ever::local_name;
use js_engine::{EcmascriptHost, ExecutionContext, JsTypes};

use crate::fetch::{FetchContext, InternalFetchRequest, fetch};
use ipc_messages::content::Command::{
    ClickElement, CompleteDocumentFetch, ContentBootstrap, CreateBrowsingContextDocument,
    CreateLoadedDocument, DestroyDocument, DispatchEvent, EvaluateScript, FailDocumentFetch,
    ImageDecoded, IndexedDbTask, LoadEventDelayReleased, RunAnimationFrameCallbacks,
    RunIframeLoadEventSteps, RunImageElementTask, RunImageEnvironmentUpdate, RunMediaElementTask,
    SetTraversableViewport, SetViewport, Shutdown, UpdateTheRendering, VideoIntrinsicSize,
};
use ipc_messages::content::{
    BeforeUnloadCheckId, CanvasEmbedSite, CanvasId, ClipboardWriteRequested,
    ColorScheme as MessageColorScheme, Command, DispatchEventEntry, DocumentFetchId, DocumentId,
    ElementClickResult, EmbedBackgroundPolicy, EmbedLayout, EmbedSite, EmbedSiteId,
    Event as ContentEvent, EventLoopId, FetchResponse as ContentFetchResponse, FontTransportSender,
    FrameCompositionMetadata, FrameId, IframeEmbedSite, ImageElementId, ImageEmbedData, ImageEvent,
    ImageIdentifier, ImagePaintId, ImageTransportSender, LoadedDocumentResponse, MediaElementEvent,
    NavigableId, NavigationId, PaintFrame, PortId, PortTaskKind, PreparedScene, RecordedScene,
    ResourcePartitionKey, ScriptEvaluationResult, TitleChanged, TraversableViewport, UserScript,
    ViewportSnapshot, WebviewId, WindowTimerKey, WorkerId, WorkerOwner,
};
use ipc_messages::filesystem::FileSystemTask;
use ipc_messages::graphics::{DecodedImage, GraphicsCommand, ImageFormat};
use ipc_messages::indexeddb::{IdbTask, IndexedDbRequest};
use ipc_messages::media::{
    VideoEmbedData, VideoObjectFit, VideoObjectPosition, VideoObjectPositionComponent, VideoPaintId,
};
use ipc_messages::network::Request as NetworkRequest;
use ipc_messages::safe_passing_of_structured_data::PostMessageRequest;
use log::{debug, error, info, warn};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    env,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use style::values::computed::{LengthPercentage, ObjectFit, Position, Size as ComputedSize};
use url_crate::Url;
use uuid::Uuid;
use verification::{TLATracer, TraceSender};

use crate::webidl::bindings::create_interface_instance;

type JsValue = <crate::js::Types as JsTypes>::JsValue;
type JsObject = <crate::js::Types as JsTypes>::JsObject;

pub(crate) const EMPTY_HTML_DOCUMENT: &str = "<html><head></head><body></body></html>";

fn normalized_content_type_essence(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_javascript_mime_essence(essence: &str) -> bool {
    matches!(
        essence,
        "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "text/ecmascript"
            | "application/x-javascript"
            | "text/x-javascript"
    )
}

pub(crate) fn deferred_script_response_is_executable(response: &ContentFetchResponse) -> bool {
    if !(200..=299).contains(&response.status) {
        return false;
    }

    let essence = normalized_content_type_essence(&response.content_type);
    essence.is_empty() || is_javascript_mime_essence(&essence)
}

fn new_font_namespace() -> u64 {
    let pid = u64::from(std::process::id());
    let start_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    pid.rotate_left(32) ^ start_nanos
}

/// Milliseconds since the Unix epoch of `instant`, measured on the
/// monotonic clock shared with the user agent process.
fn epoch_millis(epoch_anchor: Instant, epoch_anchor_wall_ms: f64, instant: Instant) -> f64 {
    epoch_anchor_wall_ms
        + instant
            .saturating_duration_since(epoch_anchor)
            .as_secs_f64()
            * 1000.0
}

pub(crate) enum PendingNetworkHandler {
    /// A stylesheet, font, or background image reported by a `blitz-dom`
    /// document hook.
    Asset {
        document_id: DocumentId,
        request: AssetRequest,
    },
    /// The response of an `<img>` element's image request.
    Image {
        document_id: DocumentId,
        navigable_id: NavigableId,
        /// The element the request belongs to; the response is routed to that
        /// element's processing model state without searching for it.
        element_id: ImageElementId,
    },
    DeferredScript {
        document_id: DocumentId,
        script_id: u64,
    },
}

pub(crate) struct LocalContentState {
    pub(crate) pending_handlers: HashMap<DocumentFetchId, PendingNetworkHandler>,
    /// The iframe DOM mutation steps the document tree mutation hooks recorded.
    /// They run as part of the operation that produced them, as soon as this
    /// process has the document and realm state back
    /// (`ContentProcess::drain_dom_hook_steps`).
    pub(crate) pending_iframe_steps: Vec<PendingIframeSteps>,
    /// The `<img>` attribute changes the hooks recorded that only the image
    /// pipeline acts on. Their blitz restyle damage is dropped as part of the
    /// same operation (`ContentProcess::drain_dom_hook_steps`).
    pub(crate) pending_embed_only_attribute_changes: Vec<PendingEmbedOnlyAttributeChange>,
}

pub(crate) type LocalContentStateRef = Rc<RefCell<LocalContentState>>;

/// Shared clipboard cache for paste-without-IPC.
/// The embedder prefetches clipboard text before dispatching the key event
/// that asks for a paste and writes it here via `set_clipboard_cache`;
/// `request_clipboard_text` records the request, and the paste it asks for is
/// dispatched from the cache once the key event's dispatch has returned.
type ClipboardCache = Rc<RefCell<Option<String>>>;

fn new_clipboard_cache() -> ClipboardCache {
    Rc::new(RefCell::new(None))
}

/// Whether blitz asked for the clipboard text while dispatching an event.
type ClipboardRequest = Rc<Cell<bool>>;

struct ContentShellProvider {
    event_sender: ipc::IpcSender<ContentEvent>,
    clipboard_request: ClipboardRequest,
    /// The document's pending paint work, set through this provider as blitz
    /// asks for a repaint (a resource loaded, a selection changed) or for a
    /// restyle (a hover state changed). Shared with the `ContentDocument` that
    /// `update_the_rendering` reads; see `PaintDirty` for how each kind is
    /// resolved into a repaint.
    paint_dirty: Rc<PaintDirty>,
}

impl ContentShellProvider {
    fn new(
        event_sender: ipc::IpcSender<ContentEvent>,
        clipboard_request: ClipboardRequest,
        paint_dirty: Rc<PaintDirty>,
    ) -> Self {
        Self {
            event_sender,
            clipboard_request,
            paint_dirty,
        }
    }
}

impl ShellProvider for ContentShellProvider {
    fn request_redraw(&self) {
        self.paint_dirty.blitz_requested_redraw();
    }

    fn request_restyle(&self) {
        self.paint_dirty.note_restyle();
    }

    fn request_clipboard_text(&self) -> Result<(), ClipboardError> {
        // The embedder prefetched the clipboard text into the cache before
        // dispatching the key event that asked for a paste
        // (DispatchEventEntry.prefetched_clipboard_text); content never reads
        // the system clipboard itself.  The paste is dispatched from the cache
        // once the current event's dispatch returns.
        self.clipboard_request.set(true);
        Ok(())
    }

    fn set_clipboard_text(&self, text: String) -> Result<(), ClipboardError> {
        // Fire-and-forget: send the write request, no reply expected.
        self.event_sender
            .send(ContentEvent::ClipboardWriteRequested(
                ClipboardWriteRequested { text },
            ))
            .map_err(|_| ClipboardError)
    }
}

#[derive(Clone)]
enum DeferredScriptState {
    Inline { source: String },
    ExternalPending { src: String },
    ExternalReady { source: String },
    ExternalFailed { src: String },
}

/// One entry of a document's list of scripts that will execute when the
/// document has finished parsing
/// (<https://html.spec.whatwg.org/#list-of-scripts-that-will-execute-when-the-document-has-finished-parsing>).
struct DeferredScript {
    /// Identifies the script for its fetch and its load event delay holder,
    /// which outlive its place at the head of the list.
    script_id: u64,
    state: DeferredScriptState,
    /// Whether the parser must execute this script before it passes the
    /// element: an inline script, or an external one without `defer` and
    /// `async`.  A script in the async set executes only once every
    /// parser-blocking script before it has executed.
    parser_blocking: bool,
}

#[derive(Clone)]
pub(crate) struct NavigableContainerState {
    pub(crate) content_navigable: Option<NavigableId>,
    pub(crate) content_frame_id: FrameId,
    pub(crate) current_key: String,
    /// Whether the child document finished loading before the parent's
    /// document load completion ("the end" step 7); when true, the
    /// iframe load event steps of "completely finish loading" step 4 are
    /// held back and run after the parent's load completion, once its
    /// deferred parser scripts have executed.
    pub(crate) child_document_loaded: bool,
    /// <https://html.spec.whatwg.org/#iframe-sandboxing-flag-set>
    pub(crate) sandboxing_flag_set: SandboxingFlagSet,
}

/// One `<img>` response whose bytes are with the graphics process: the state
/// step 27 of <https://html.spec.whatwg.org/#update-the-image-data> (and steps
/// 17.5.1-17.5.3 of
/// <https://html.spec.whatwg.org/#reacting-to-environment-changes>) needs once
/// the decoder reports on the image identifier.
struct PendingImageDecode {
    document_id: DocumentId,
    navigable_id: NavigableId,
    element_id: ImageElementId,
    handler_id: DocumentFetchId,
}

/// <https://html.spec.whatwg.org/#initialise-the-document-object> — step 9
/// Whether the document's URL makes it inherit the creator's origin and base
/// URL: an initial `about:blank` document and an iframe `about:srcdoc` document
/// inherit the creator's origin.
fn is_creator_origin_url(url: &str) -> bool {
    Url::parse(url)
        .map(|parsed| {
            parsed.scheme() == "about" && (parsed.path() == "blank" || parsed.path() == "srcdoc")
        })
        .unwrap_or(false)
}

/// The "supported file format" test of step 27 of
/// <https://html.spec.whatwg.org/#update-the-image-data> (and of steps
/// 17.5.1-17.5.3 of
/// <https://html.spec.whatwg.org/#reacting-to-environment-changes>) for the
/// format the graphics process's decoder reported.
fn is_supported_image_format(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    )
}

/// Run the embedder's scripts in a new document's realm, before the
/// document is populated, so a page's own scripts see whatever they set up.
///
/// The user agent has already dropped the scripts a child navigable must
/// not run.
fn run_user_scripts(settings: &mut EnvironmentSettingsObject, user_scripts: &[UserScript]) {
    for script in user_scripts {
        if let Err(error) = settings.evaluate_script(&script.source) {
            error!("failed to run an embedder script: {error}");
        }
    }
}

fn viewport_of_snapshot(snapshot: &ViewportSnapshot) -> Viewport {
    let color_scheme = match snapshot.color_scheme {
        MessageColorScheme::Light => ColorScheme::Light,
        MessageColorScheme::Dark => ColorScheme::Dark,
    };
    Viewport::new(
        snapshot.width,
        snapshot.height,
        snapshot.scale,
        color_scheme,
    )
}

fn render_state_debug_enabled() -> bool {
    env::var_os("FORMAL_WEB_DEBUG_RENDER_STATE").is_some()
}

fn log_render_state_debug(message: impl AsRef<str>) {
    if render_state_debug_enabled() {
        debug!("[render-state][content] {}", message.as_ref());
    }
}

pub(crate) struct ContentDocument {
    traversable_id: NavigableId,
    parent_traversable_id: Option<NavigableId>,
    top_level_traversable_id: NavigableId,
    frame_id: FrameId,
    /// The stable storage key of this document's opaque origin when it is a
    /// non-sandboxed `file:` document or one of its `about:srcdoc` children.
    file_storage_key: Option<String>,
    /// The user agent's render cycle this document last rendered for; its
    /// frames carry the number so graphics can drop a superseded cycle's.
    render_cycle: u64,
    document: Rc<RefCell<BaseDocument>>,
    settings: EnvironmentSettingsObject,
    /// The document's `DocumentProviders`, which the content process uses to
    /// apply the microtasks and presentation state the DOM hooks produce.
    /// `None` for a document created without hooks (the initial about:blank
    /// document of a `window.open` realm).
    providers: Option<Rc<DocumentProviders>>,
    /// The URL the navigation finalized with, reported to the user agent when
    /// "the end" step 11 finishes loading the document.  Empty for a document
    /// created outside the navigation path (an initial about:blank), which
    /// never reports a commit.
    finalize_url: String,
    /// <https://html.spec.whatwg.org/#page-showing>
    page_showing: bool,
    /// <https://html.spec.whatwg.org/#list-of-scripts-that-will-execute-when-the-document-has-finished-parsing>
    deferred_scripts: Vec<DeferredScript>,
    /// <https://html.spec.whatwg.org/#set-of-scripts-that-will-execute-as-soon-as-possible>
    async_scripts: Vec<DeferredScript>,
    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    /// Shared with the document's `DocumentProviders`, whose hooks add and
    /// release the style sheets and image fetches of the same sets.
    load_state: Rc<RefCell<DocumentLoadState>>,
    /// "the end" step 13.
    /// <https://html.spec.whatwg.org/#the-end>
    ready_for_post_load_tasks: bool,
    navigable_container_states: HashMap<NodeId, NavigableContainerState>,
    viewport_offset_x: f32,
    viewport_offset_y: f32,
    /// The document's pending paint work, cleared after a render is produced.
    /// `update_the_rendering` runs the blitz resolve pass when this asks for
    /// one or the document is animating, and paints only when the pass reports
    /// a change or the change came from content itself (a script ran, an embed
    /// site appeared) — so a static document that keeps being asked to render
    /// (pointer moves, a video elsewhere driving the render cycle) neither
    /// resolves nor paints, and its frame is marked unchanged so graphics
    /// keeps the layer clean.
    paint_dirty: Rc<PaintDirty>,
    /// Whether a UI state update for this document's navigable is already
    /// outstanding: a note sent while it is set would only add work the render
    /// already queued, so the content process skips it.  Cleared by the render
    /// the note asked for.
    ui_state_update_noted: Cell<bool>,
    /// The last recorded scene, reused verbatim on a clean render cycle. Fonts
    /// are not re-sent on a clean cycle (they are already registered on the
    /// graphics side).
    last_scene: Option<RecordedScene>,
    /// The last frame composition metadata, reused when the scene is clean and
    /// no embed site changed (see `PaintDirty::note_composition`).
    last_composition: Option<FrameCompositionMetadata>,
}

/// The per-document state update the rendering carries between its
/// per-document passes: the unnecessary-rendering decision (step 3.4),
/// animation frame callbacks (step 3.14), style and layout (step 3.16.2.1),
/// and the update itself (step 3.22).
struct RenderingDocument {
    document_id: DocumentId,
    frame_timestamp_ms: f64,
    animation_time: f64,
    must_paint: bool,
    needs_resolve: bool,
    should_paint: bool,
    /// The document's embed sites changed while its scene did not: the frame is
    /// re-sent with a rebuilt composition and its scene marked unchanged.
    needs_composition: bool,
    /// The document's global scope held animation frame callbacks after step
    /// 3.14 ran them: a callback that re-registered itself is an animation
    /// loop, so the frame is reported animating and the UA queues the next
    /// rendering opportunity.
    has_pending_animation_frame_callbacks: bool,
}

#[derive(Clone)]
struct DocumentViewportState {
    snapshot: ViewportSnapshot,
    offset_x: f32,
    offset_y: f32,
}

fn video_object_fit(object_fit: ObjectFit) -> VideoObjectFit {
    match object_fit {
        ObjectFit::Fill => VideoObjectFit::Fill,
        ObjectFit::Contain => VideoObjectFit::Contain,
        ObjectFit::Cover => VideoObjectFit::Cover,
        ObjectFit::None => VideoObjectFit::None,
        ObjectFit::ScaleDown => VideoObjectFit::ScaleDown,
    }
}

fn video_object_position_component(
    component: &LengthPercentage,
    scale: f64,
) -> VideoObjectPositionComponent {
    if let Some(percentage) = component.to_percentage() {
        VideoObjectPositionComponent::Percentage(f64::from(percentage.0))
    } else if let Some(length) = component.to_length() {
        VideoObjectPositionComponent::Length(f64::from(length.px()) * scale)
    } else {
        // A calc() component mixes lengths and percentages; it is not
        // decomposed here, so the initial value's center is used instead.
        VideoObjectPositionComponent::Percentage(0.5)
    }
}

fn video_object_position(position: &Position, scale: f64) -> VideoObjectPosition {
    VideoObjectPosition {
        horizontal: video_object_position_component(&position.horizontal, scale),
        vertical: video_object_position_component(&position.vertical, scale),
    }
}

/// The content process: this implementation's realization of one agent
/// cluster (<https://html.spec.whatwg.org/multipage/webappapis.html#agent-cluster>)
/// as the physical `formal-web-content` process.  The process hosts exactly
/// one similar-origin window agent
/// (<https://html.spec.whatwg.org/multipage/webappapis.html#similar-origin-window-agent>)
/// plus the dedicated worker agents
/// (<https://html.spec.whatwg.org/multipage/webappapis.html#dedicated-worker-agent>)
/// of the workers the cluster's realms create.
///
/// The main thread doubles as the agent cluster's command endpoint and as
/// the window event loop
/// (<https://html.spec.whatwg.org/multipage/webappapis.html#window-event-loop>)
/// of the cluster's similar-origin window agent.  As the cluster's command
/// endpoint it consumes every `ipc_messages::content::Command` sent to the
/// process's main command channel — the user agent's commands, and the net
/// process's document-fetch completions routed back over
/// `ResponseRecipient::ContentProcess` — (`run_content_message_loop`
/// selects on the command channel): the commands whose spec steps say to
/// queue a task on the window event loop are queued as `Task`s, and the
/// cluster-level commands (bootstrap, viewport, document lifecycle,
/// navigation-fetch completions, shutdown) run directly on this thread.  As
/// the window event loop it runs those tasks — its task queue, timers, and
/// documents are the state below.  The dedicated worker agents each run
/// their own worker event loop
/// (<https://html.spec.whatwg.org/multipage/webappapis.html#worker-event-loop-2>)
/// on their own native thread (see
/// `content/src/html/workers/dedicated_worker_agent.rs`), addressed by the
/// user agent over the agent's own command channel instead of this process's
/// main thread.  The window agent keeps the [`WorkerHandle`] of each worker
/// its documents own (`ContentProcess::workers`); each worker agent owns its
/// nested workers the same way, and each worker reports itself to the user
/// agent (`ContentEvent::DedicatedWorkerAgentObtained`, carrying the agent's
/// own worker event loop id and the user-agent end of the agent's own
/// command channel).
pub(crate) struct ContentProcess {
    event_sender: ipc::IpcSender<ContentEvent>,
    event_loop_id: EventLoopId,
    local_state: LocalContentStateRef,
    default_viewport: Option<ViewportSnapshot>,
    traversable_viewports: HashMap<NavigableId, DocumentViewportState>,
    documents: HashMap<DocumentId, ContentDocument>,
    /// <https://html.spec.whatwg.org/#run-a-worker>
    /// The dedicated workers this window agent owns (the workers its
    /// documents created), each with its [`WorkerHandle`]: the owner→worker
    /// channel end used to terminate a worker whose owner document is
    /// destroyed (and at shutdown) and its agent's thread, joined when the
    /// worker closes.
    workers: Vec<WorkerHandle>,
    /// The window agent's worker inbox: the channel the workers its
    /// documents own register on and report their posted messages and
    /// lifecycle over.  The sender is cloned onto every window realm's
    /// GlobalScope (see GlobalScope::set_worker_owner_inbox) so their
    /// Worker constructors can register the workers they spawn; the main
    /// loop selects on the receiver.
    worker_event_sender: crossbeam_channel::Sender<WorkerEvent>,
    /// The window agent's worker inbox receiver: the dedicated worker events
    /// (registration, posted messages and lifecycle reports of the workers
    /// the documents of this process own).
    worker_event_receiver: crossbeam_channel::Receiver<WorkerEvent>,
    active_documents_by_traversable: HashMap<NavigableId, DocumentId>,
    font_namespace: u64,
    font_sender: FontTransportSender,
    /// Tracks which `<img>` resources this process already shipped to the
    /// graphics process, so an image's decoded pixels cross the boundary
    /// once per webview lifetime.
    image_sender: ImageTransportSender,
    /// The `<img>` processing model state shared by the process's documents.
    image_registry: Rc<RefCell<ImageRegistry>>,
    /// The image identifiers each document has registered with the graphics
    /// process; released when the document is destroyed.
    registered_images_by_document: HashMap<DocumentId, HashSet<ImageIdentifier>>,
    /// The `<img>` responses whose bytes are with the graphics process: step 27
    /// of <https://html.spec.whatwg.org/#update-the-image-data> (and of
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>) runs
    /// when the decoder reports back on the image identifier.
    pending_image_decodes: HashMap<ImageIdentifier, PendingImageDecode>,
    tla_tracer: TLATracer,
    /// Shared clipboard cache. The embedder writes prefetched clipboard text
    /// here before dispatching the key event that asks for a paste;
    /// `ShellProvider::request_clipboard_text` records the request, and the
    /// paste is dispatched from this cache after that event.
    clipboard_cache: ClipboardCache,
    /// Set by `ShellProvider::request_clipboard_text` while an event is being
    /// dispatched.
    clipboard_request: ClipboardRequest,
    /// Shared registry for traversable documents created during JS execution
    /// (window.open).  ContentProcess holds one Rc and sets it on every realm
    /// it creates, so `register_new_traversable_document` inserts directly into
    /// this map and `drain_new_traversable_documents` addresses the document.
    new_document_registry: Rc<RefCell<NewDocumentRegistry>>,

    /// Consolidated wasm content-process state (worker + pending tracking).
    #[cfg(all(boa_backend, feature = "wasm"))]
    wasm: crate::wasm::ContentWasmState,

    video_paint_registry: Rc<RefCell<VideoPaintRegistry>>,
    /// The media pipelines each document's `<video>` elements created.
    /// Destroying a document destroys its pipelines, so a navigation stops the
    /// outgoing page's video frames instead of leaving them to keep composing
    /// against the incoming document.
    media_pipeline_registry: Rc<RefCell<MediaPipelineRegistry>>,
    /// Shared registry mapping (document_id, node_id) → CanvasId, set on each
    /// realm's GlobalScope so `transferControlToOffscreen` can register canvas
    /// ids and `build_frame_composition_metadata` can read them back.
    canvas_registry: Rc<RefCell<HashMap<(DocumentId, NodeId), CanvasId>>>,
    /// Direct sender to the net extension. Set during DirectChannelsSetup.
    network_extension_sender: ipc::IpcSender<ipc_messages::network::Request>,
    /// Direct sender to the graphics process (composition + media). Set during ContentBootstrap.
    graphics_sender: Option<ipc::IpcSender<ipc_messages::graphics::GraphicsCommand>>,
    /// The token net uses to authorize this content process's IndexedDB storage keys.
    network_process_token: Uuid,
    /// This content process's own command sender, used by net for direct response routing.
    content_command_sender: ipc::IpcSender<Command>,
    /// The process's shared Indexed Database id counter across realm factories.
    indexed_db_next_id: Rc<Cell<u64>>,
    /// Monotonic-clock reading captured at the same moment as
    /// `epoch_anchor_wall_ms`; together they convert monotonic readings to
    /// epoch-relative milliseconds on the clock shared with the user agent
    /// (HR Time "estimated monotonic time of the Unix epoch").
    epoch_anchor: Instant,
    /// Wall-clock milliseconds since the Unix epoch at the moment
    /// `epoch_anchor` was captured.
    epoch_anchor_wall_ms: f64,
    /// Raw TLA trace sender, forwarded to each realm's GlobalScope for the
    /// MessagePort spec trace (the Navigation tracer above is separate).
    trace_sender: Option<TraceSender>,
    realm_parent: Engine,
    /// <https://html.spec.whatwg.org/#map-of-active-timers>
    active_timers: Rc<RefCell<MapOfActiveTimers>>,
    /// <https://html.spec.whatwg.org/#task-queue>
    task_queue: TaskQueue,
    /// The window event loop's registered spins.
    pending_spins: PendingSpins,
    /// The URL schemes the embedder serves itself, received in
    /// `ContentBootstrap` and fixed for the life of the process. A fetch for
    /// one of them goes to the user agent instead of to net.
    embedder_schemes: Rc<HashSet<String>>,
}

impl ContentProcess {
    #[allow(clippy::too_many_arguments)]
    fn new(
        event_sender: ipc::IpcSender<ContentEvent>,
        _wasm_signal_sender: crossbeam_channel::Sender<()>,
        event_loop_id: EventLoopId,
        network_process_token: Uuid,
        network_extension_sender: ipc::IpcSender<ipc_messages::network::Request>,
        graphics_sender: Option<ipc::IpcSender<ipc_messages::graphics::GraphicsCommand>>,
        content_command_sender: ipc::IpcSender<Command>,
        trace_sender: Option<TraceSender>,
        embedder_schemes: Vec<String>,
    ) -> Self {
        let clipboard_cache = new_clipboard_cache();
        // HR Time "estimated monotonic time of the Unix epoch": simultaneous
        // wall-clock and monotonic readings at process start, so epoch
        // timestamps sent by the user agent (e.g. the rendering opportunity
        // time in UpdateTheRendering) map onto this process's monotonic clock.
        let epoch_anchor = Instant::now();
        let epoch_anchor_wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        let (worker_event_sender, worker_event_receiver) = crossbeam_channel::unbounded();
        let workers = Vec::new();
        Self {
            event_sender,
            event_loop_id,
            local_state: Rc::new(RefCell::new(LocalContentState {
                pending_handlers: HashMap::new(),
                pending_iframe_steps: Vec::new(),
                pending_embed_only_attribute_changes: Vec::new(),
            })),
            default_viewport: None,
            traversable_viewports: HashMap::new(),
            documents: HashMap::new(),
            workers,
            worker_event_sender,
            worker_event_receiver,
            active_documents_by_traversable: HashMap::new(),
            font_namespace: new_font_namespace(),
            font_sender: FontTransportSender::default(),
            image_sender: ImageTransportSender::default(),
            image_registry: Rc::new(RefCell::new(ImageRegistry::default())),
            registered_images_by_document: HashMap::new(),
            pending_image_decodes: HashMap::new(),
            tla_tracer: TLATracer::new("Navigation", "formal-web:content", trace_sender.clone()),
            clipboard_cache: clipboard_cache.clone(),
            clipboard_request: Rc::new(Cell::new(false)),
            new_document_registry: Rc::new(RefCell::new(HashMap::new())),
            video_paint_registry: Rc::new(RefCell::new(HashMap::new())),
            media_pipeline_registry: Rc::new(RefCell::new(HashMap::new())),
            canvas_registry: Rc::new(RefCell::new(HashMap::new())),
            #[cfg(all(boa_backend, feature = "wasm"))]
            wasm: crate::wasm::ContentWasmState::new(_wasm_signal_sender),
            network_process_token,
            network_extension_sender,
            graphics_sender,
            content_command_sender,
            indexed_db_next_id: Rc::new(Cell::new(1)),
            epoch_anchor,
            epoch_anchor_wall_ms,
            trace_sender,
            realm_parent: Engine::new(),
            active_timers: Rc::new(RefCell::new(MapOfActiveTimers::default())),
            task_queue: TaskQueue::new(),
            pending_spins: PendingSpins::new(),
            embedder_schemes: Rc::new(embedder_schemes.into_iter().collect()),
        }
    }

    /// Build the realm, its Window and the environment settings object as one
    /// unit: steps 11.5, 11.6 and 11.10 of
    /// <https://html.spec.whatwg.org/#initialise-the-document-object>, with the
    /// creation URL and the document's active sandboxing flag set.
    #[allow(clippy::too_many_arguments)]
    fn create_environment_settings_object(
        &mut self,
        document: Rc<RefCell<BaseDocument>>,
        creation_url: Url,
        origin: SettingsOrigin,
        active_sandboxing_flag_set: SandboxingFlagSet,
        traversable_id: NavigableId,
        document_id: DocumentId,
        creator_traversable_id: Option<NavigableId>,
    ) -> Result<EnvironmentSettingsObject, String> {
        let event_sender = self.event_sender.clone();
        let task_sources = self.event_loop_task_sources();
        let realm_parent = match creator_traversable_id
            .and_then(|creator_traversable_id| {
                self.active_documents_by_traversable
                    .get(&creator_traversable_id)
                    .copied()
            })
            .and_then(|creator_document_id| self.documents.get_mut(&creator_document_id))
        {
            Some(creator) => &mut creator.settings.realm_execution_context,
            None => &mut self.realm_parent,
        };
        let mut settings = EnvironmentSettingsObject::new_in_realm(
            Some(realm_parent),
            document,
            creation_url,
            Some(origin),
            active_sandboxing_flag_set,
            Some(RealmWiring {
                source_navigable_id: traversable_id,
                document_id,
                event_sender,
                task_sources,
            }),
        )?;
        // The realm belongs to this content process's event loop; the global
        // scope needs the id for channel messaging (per-event-loop port
        // management), the trace sender, its worker-owner inbox — the window
        // agent's worker inbox, where the workers this realm spawns register
        // and report — the network partition key and the net extension
        // sender (the script fetches of those workers).
        let trace_sender = self.trace_sender.clone();
        let worker_event_sender = self.worker_event_sender.clone();
        let network_extension_sender = self.network_extension_sender.clone();
        let new_document_registry = Rc::clone(&self.new_document_registry);
        let content_command_sender = self.content_command_sender.clone();
        let indexed_db_next_id = Rc::clone(&self.indexed_db_next_id);
        with_global_scope(
            &mut settings.realm_execution_context,
            |global_scope, _ec| {
                global_scope.set_event_loop_id(self.event_loop_id);
                global_scope.set_file_system_environment_id(EventLoopId::new());
                global_scope.set_content_command_sender(content_command_sender.clone());
                global_scope.set_indexed_db_next_id(indexed_db_next_id);
                global_scope.set_trace_sender(trace_sender.clone());
                global_scope.set_worker_owner_inbox(worker_event_sender.clone());
                global_scope.set_network_partition_event_loop_id(self.event_loop_id);
                global_scope.set_network_process_token(self.network_process_token);
                global_scope.set_network_extension_sender(network_extension_sender.clone());
                global_scope.set_image_registry(Rc::clone(&self.image_registry));
                global_scope.set_new_document_registry(new_document_registry.clone());
                Ok(())
            },
        )
        .map_err(|error| format!("failed to set event loop id: {}", error.display()))?;
        Ok(settings)
    }

    /// Set the clipboard cache from a prefetched clipboard text.
    /// Called before dispatching paste events.
    fn set_clipboard_cache(&self, text: Option<String>) {
        *self.clipboard_cache.borrow_mut() = text;
    }

    fn document_viewport_state(
        &self,
        traversable_id: NavigableId,
    ) -> Option<DocumentViewportState> {
        self.traversable_viewports
            .get(&traversable_id)
            .cloned()
            .or_else(|| {
                self.default_viewport
                    .as_ref()
                    .cloned()
                    .map(|snapshot| DocumentViewportState {
                        snapshot,
                        offset_x: 0.0,
                        offset_y: 0.0,
                    })
            })
    }

    /// Connects a document's realm to its `DocumentProviders`.  The providers
    /// run `blitz-dom`'s hooks, which cannot reach the realm: the mutation
    /// hooks have no execution context, so they queue their microtasks on the
    /// realm's queue (<https://html.spec.whatwg.org/#queue-a-microtask>), and
    /// the resource hooks need the document's base URL, partition and origin.
    /// The realm's algorithms read the providers back for that state and for
    /// the image fetch sink.
    fn wire_document_providers(
        &mut self,
        settings: &mut EnvironmentSettingsObject,
        providers: &Rc<DocumentProviders>,
    ) -> Result<(), String> {
        let queue = settings.realm_execution_context.realm_job_queue();
        providers.set_job_queue(queue);
        let blob_url = with_global_scope(
            &mut settings.realm_execution_context,
            |global_scope, _ec| {
                let store = global_scope.blob_url_store();
                let content_process = global_scope.network_process_token();
                let storage_key = crate::storage::obtain_a_storage_key(global_scope);
                Ok(content_process
                    .zip(storage_key)
                    .map(
                        |(content_process, storage_key)| crate::fetch::BlobUrlContext {
                            store,
                            content_process,
                            storage_key,
                        },
                    ))
            },
        )
        .map_err(|error| format!("failed to read blob URL context: {}", error.display()))?;
        if let Some(blob_url) = blob_url {
            providers.set_blob_url_context(blob_url);
        }
        with_global_scope(
            &mut settings.realm_execution_context,
            |global_scope, _ec| {
                global_scope.set_document_providers(Rc::clone(providers));
                Ok(())
            },
        )
        .map_err(|error| {
            format!(
                "failed to connect the document's providers: {}",
                error.display()
            )
        })
    }

    fn document_config(
        &self,
        traversable_id: NavigableId,
        top_level_traversable_id: NavigableId,
        base_url: Option<String>,
        origin: String,
        paint_dirty: Rc<PaintDirty>,
        document_id: DocumentId,
    ) -> (DocumentConfig, Rc<DocumentProviders>) {
        let partition = ResourcePartitionKey {
            top_level_traversable: top_level_traversable_id,
            origin,
        };
        let load_state = Rc::new(RefCell::new(DocumentLoadState::new()));
        let providers = Rc::new(DocumentProviders::new(
            document_id,
            traversable_id,
            self.event_loop_id,
            base_url.as_ref().and_then(|url| Url::parse(url).ok()),
            partition,
            Rc::clone(&self.local_state),
            self.network_extension_sender.clone(),
            self.content_command_sender.clone(),
            self.event_sender.clone(),
            Rc::clone(&self.embedder_schemes),
            Rc::clone(&self.image_registry),
            load_state,
            Rc::clone(&paint_dirty),
        ));
        let config = DocumentConfig {
            embedded_images: true,
            viewport: self
                .document_viewport_state(traversable_id)
                .map(|viewport| viewport_of_snapshot(&viewport.snapshot)),
            base_url,
            mutation_hooks: Some(Rc::clone(&providers) as Rc<dyn MutationHooks>),
            resource_hooks: Some(Rc::clone(&providers) as Rc<dyn ResourceHooks>),
            // blitz's `DocumentConfig` takes `Arc<dyn ShellProvider>` while the
            // provider holds `Rc` state, since the content process is
            // single-threaded: the `Arc` is a container here, not a
            // thread-safety requirement.
            #[allow(clippy::arc_with_non_send_sync)]
            shell_provider: Some(Arc::new(ContentShellProvider::new(
                self.event_sender.clone(),
                self.clipboard_request.clone(),
                paint_dirty,
            ))),
            html_parser_provider: Some(Arc::new(JsHtmlParserProvider)),
            ..DocumentConfig::default()
        };
        (config, providers)
    }

    fn set_viewport(&mut self, viewport: ViewportSnapshot) {
        self.default_viewport = Some(viewport);
    }

    fn set_traversable_viewport(&mut self, viewport: TraversableViewport) -> Result<(), String> {
        let traversable_id = viewport.traversable_id;
        let viewport_state = DocumentViewportState {
            snapshot: viewport.viewport,
            offset_x: viewport.offset_x,
            offset_y: viewport.offset_y,
        };
        self.traversable_viewports
            .insert(traversable_id, viewport_state.clone());

        let active_document_id = self
            .active_documents_by_traversable
            .get(&traversable_id)
            .copied();
        log_render_state_debug(format!(
            "set traversable viewport traversable={} document={:?} size=({}, {}) scale={} offset=({}, {})",
            traversable_id,
            active_document_id,
            viewport_state.snapshot.width,
            viewport_state.snapshot.height,
            viewport_state.snapshot.scale,
            viewport_state.offset_x,
            viewport_state.offset_y,
        ));

        let Some(document_id) = self
            .active_documents_by_traversable
            .get(&traversable_id)
            .copied()
        else {
            return Ok(());
        };
        let Some(document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };

        // A viewport change resizes the document surface; mark it dirty so the
        // next update-the-rendering re-paints instead of reusing the stale-size
        // cached scene.
        document.paint_dirty.note_paint();
        document
            .document
            .borrow_mut()
            .set_viewport(viewport_of_snapshot(&viewport_state.snapshot));
        document.viewport_offset_x = viewport_state.offset_x;
        document.viewport_offset_y = viewport_state.offset_y;

        // <https://html.spec.whatwg.org/#reacting-to-environment-changes>
        // The viewport change is a stable state: let every `<img>` in the
        // document react to the new environment.
        let image_node_ids: Vec<NodeId> = {
            let registry = self.image_registry.borrow_mut();
            registry
                .elements
                .values()
                .filter(|element| element.document_id == document_id)
                .map(|element| element.node_id)
                .collect()
        };
        let providers = document.providers.clone();
        if let Some(providers) = providers {
            let mut images = Vec::new();
            {
                let document_guard = document.document.borrow();
                for node_id in image_node_ids {
                    if let Some(element) = document_guard
                        .get_node(node_id)
                        .and_then(|node| node.element_data())
                    {
                        images.push((node_id, ImageAttributes::from_element(element)));
                    }
                }
            }
            for (node_id, attributes) in images {
                images_processing_model::reacting_to_environment_changes(
                    &providers,
                    node_id,
                    &attributes,
                );
            }
        }

        // The UA notes a UI state update after sending this command,
        // so embed-site geometry (including iframe clip/transform) will be
        // repainted on the next UpdateTheRendering cycle.
        Ok(())
    }

    /// `navigable_id` is the navigable of the document the fetch is for;
    /// an embedder-scheme fetch names it to the user agent.
    fn request_remote_fetch(
        &self,
        handler_id: DocumentFetchId,
        navigable_id: NavigableId,
        pending: PendingNetworkHandler,
        request: Request,
    ) -> Result<(), String> {
        log_render_state_debug(format!(
            "request remote fetch handler={} method={} url={}",
            handler_id, request.method, request.url,
        ));
        let document_id = match &pending {
            PendingNetworkHandler::Asset { document_id, .. }
            | PendingNetworkHandler::Image { document_id, .. }
            | PendingNetworkHandler::DeferredScript { document_id, .. } => Some(*document_id),
        };
        let blob_url = document_id
            .and_then(|document_id| self.documents.get(&document_id))
            .and_then(|document| document.providers.as_ref())
            .and_then(|providers| providers.blob_url_context());
        let context = FetchContext {
            event_loop_id: self.event_loop_id,
            navigable_id,
            content_command_sender: &self.content_command_sender,
            event_sender: &self.event_sender,
            network_extension_sender: &self.network_extension_sender,
            embedder_schemes: self.embedder_schemes.as_ref(),
            local_state: &self.local_state,
            blob_url,
        };
        fetch(
            &context,
            handler_id,
            pending,
            InternalFetchRequest::from_request(&request),
        )
    }

    fn deferred_script_state(script: PendingParserScript) -> DeferredScriptState {
        match script {
            PendingParserScript::Inline { source } => DeferredScriptState::Inline { source },
            PendingParserScript::External { src, .. } => {
                DeferredScriptState::ExternalPending { src }
            }
        }
    }

    fn deferred_script_state_mut(
        &mut self,
        document_id: DocumentId,
        script_id: u64,
    ) -> Option<&mut DeferredScriptState> {
        let content_document = self.documents.get_mut(&document_id)?;
        content_document
            .deferred_scripts
            .iter_mut()
            .chain(content_document.async_scripts.iter_mut())
            .find(|script| script.script_id == script_id)
            .map(|script| &mut script.state)
    }

    /// Whether `script_id` names a script in the document's set of scripts
    /// that will execute as soon as possible.
    /// <https://html.spec.whatwg.org/#set-of-scripts-that-will-execute-as-soon-as-possible>
    fn is_async_script(&self, document_id: DocumentId, script_id: u64) -> bool {
        self.documents
            .get(&document_id)
            .is_some_and(|content_document| {
                content_document
                    .async_scripts
                    .iter()
                    .any(|script| script.script_id == script_id)
            })
    }

    /// The state of one of the document's parser-discovered scripts, whether it
    /// is in the deferred list or the async set.
    fn script_state(&self, document_id: DocumentId, script_id: u64) -> Option<DeferredScriptState> {
        let content_document = self.documents.get(&document_id)?;
        content_document
            .deferred_scripts
            .iter()
            .chain(content_document.async_scripts.iter())
            .find(|script| script.script_id == script_id)
            .map(|script| script.state.clone())
    }

    /// Runs a script's source in the document's realm, unless scripting is
    /// disabled for the document.
    fn run_script_source(&mut self, document_id: DocumentId, script_id: u64, source: &str) {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return;
        };
        if !content_document.settings.scripts_allowed() {
            return;
        }
        if let Err(error) = content_document.settings.evaluate_script(source) {
            error!("[script eval #{script_id}] content error: {error}");
        }
    }

    fn mark_deferred_script_failed(&mut self, document_id: DocumentId, script_id: u64) {
        let failed_src = {
            let Some(script) = self.deferred_script_state_mut(document_id, script_id) else {
                return;
            };
            match script {
                DeferredScriptState::ExternalPending { src }
                | DeferredScriptState::ExternalFailed { src } => src.clone(),
                DeferredScriptState::Inline { .. } | DeferredScriptState::ExternalReady { .. } => {
                    return;
                }
            }
        };
        if let Some(script) = self.deferred_script_state_mut(document_id, script_id) {
            *script = DeferredScriptState::ExternalFailed { src: failed_src };
        }
        if self.is_async_script(document_id, script_id) {
            self.run_unblocked_async_scripts(document_id);
            return;
        }
        self.settle_deferred_script_fetch(document_id, script_id);
    }

    fn complete_deferred_script_fetch(
        &mut self,
        document_id: DocumentId,
        script_id: u64,
        body: Vec<u8>,
    ) {
        let became_ready = {
            let Some(script) = self.deferred_script_state_mut(document_id, script_id) else {
                return;
            };
            if matches!(script, DeferredScriptState::ExternalPending { .. }) {
                *script = DeferredScriptState::ExternalReady {
                    source: String::from_utf8_lossy(&body).into_owned(),
                };
                true
            } else {
                false
            }
        };
        if !became_ready {
            return;
        }
        if self.is_async_script(document_id, script_id) {
            self.run_unblocked_async_scripts(document_id);
            return;
        }
        self.settle_deferred_script_fetch(document_id, script_id);
    }

    /// <https://html.spec.whatwg.org/#set-of-scripts-that-will-execute-as-soon-as-possible>
    // Note: The spec's "steps to run when the result is ready" for a script in
    // this set are "execute the script element el" and "remove el from scripts";
    // the fetch's `onComplete` runs them.  Because this parser has already
    // passed every element in the document, a script in the set runs no earlier
    // than the parser reached it: it waits until every earlier
    // parser-blocking script has executed, which is the order the parser would
    // have produced.  Its load event delay is held until it does run, so the
    // window's load event does not pass an async script that is waiting.
    fn run_unblocked_async_scripts(&mut self, document_id: DocumentId) {
        let Some(content_document) = self.documents.get(&document_id) else {
            return;
        };
        let ready_script_ids = content_document
            .async_scripts
            .iter()
            .filter(|script| {
                matches!(
                    script.state,
                    DeferredScriptState::ExternalReady { .. }
                        | DeferredScriptState::ExternalFailed { .. }
                )
            })
            .filter(|script| {
                !content_document
                    .deferred_scripts
                    .iter()
                    .any(|earlier| earlier.parser_blocking && earlier.script_id < script.script_id)
            })
            .map(|script| script.script_id)
            .collect::<Vec<_>>();
        for script_id in ready_script_ids {
            self.execute_async_script(document_id, script_id);
        }
    }

    /// <https://html.spec.whatwg.org/#execute-the-script-block>
    fn execute_async_script(&mut self, document_id: DocumentId, script_id: u64) {
        let Some(state) = self.script_state(document_id, script_id) else {
            return;
        };
        self.release_the_load_event(document_id, LoadEventDelayHolder::Script { script_id });
        match &state {
            DeferredScriptState::ExternalReady { source } => {
                self.run_script_source(document_id, script_id, source);
            }
            // Note: The spec fires an event named `error` at the script element
            // whose fetch failed; the element's `error` event is not implemented.
            DeferredScriptState::ExternalFailed { .. } => {}
            DeferredScriptState::Inline { .. } | DeferredScriptState::ExternalPending { .. } => {}
        }
        if let Some(content_document) = self.documents.get_mut(&document_id) {
            content_document
                .async_scripts
                .retain(|script| script.script_id != script_id);
        }
        self.notify_spins(SpinEvent::ScriptReady { document_id });
    }

    /// A deferred script's fetch settled, whether it succeeded or failed: the
    /// script's load event delay ends and the document's spins are notified
    /// that the head script may be ready to be parser-executed.
    fn settle_deferred_script_fetch(&mut self, document_id: DocumentId, script_id: u64) {
        self.release_the_load_event(document_id, LoadEventDelayHolder::Script { script_id });
        self.notify_spins(SpinEvent::ScriptReady { document_id });
    }

    fn start_deferred_script_fetch(
        &mut self,
        document_id: DocumentId,
        script_id: u64,
        src: &str,
    ) -> Result<(), String> {
        let content_document = self
            .documents
            .get(&document_id)
            .ok_or_else(|| format!("unknown document id: {document_id}"))?;
        let navigable_id = content_document.traversable_id;
        let creation_url = content_document.settings.creation_url.clone();
        let resolved_url = creation_url
            .join(src)
            .map_err(|error| format!("failed to resolve deferred script URL `{src}`: {error}"))?;

        if resolved_url.scheme() == "data" {
            let (bytes, _fragment) = DataUrl::process(resolved_url.as_str())
                .map_err(|error| format!("failed to decode deferred data script URL: {error}"))?
                .decode_to_vec()
                .map_err(|error| format!("failed to read deferred data script body: {error}"))?;
            self.complete_deferred_script_fetch(document_id, script_id, bytes);
            return Ok(());
        }

        let holder = LoadEventDelayHolder::Script { script_id };
        if let Some(content_document) = self.documents.get(&document_id) {
            content_document
                .load_state
                .borrow_mut()
                .delay_the_load_event(holder);
        }
        let handler_id = DocumentFetchId::new();
        self.request_remote_fetch(
            handler_id,
            navigable_id,
            PendingNetworkHandler::DeferredScript {
                document_id,
                script_id,
            },
            Request::get(resolved_url),
        )?;
        Ok(())
    }

    fn allocate_navigable_id(&self) -> Result<NavigableId, String> {
        Ok(NavigableId::new())
    }

    fn allocate_child_frame_id(&self) -> FrameId {
        FrameId::new()
    }

    /// Builds the content-process record for each document `window.open`
    /// created.  The realm and document exist already; this makes them
    /// addressable.  Runs once per event-loop iteration, before a command about
    /// the new navigable is read.
    fn drain_new_traversable_documents(&mut self) -> Result<(), String> {
        let pending = std::mem::take(&mut *self.new_document_registry.borrow_mut());
        if pending.is_empty() {
            return Ok(());
        }
        for (document_id, (mut settings, document)) in pending {
            if self.documents.contains_key(&document_id) {
                continue;
            }
            // The new GlobalScope records the navigable id it was created for.
            // An auxiliary browsing context is a top-level traversable, so that
            // id is also its top-level id.
            let traversable_id = with_global_scope(settings.ec(), |global_scope, _ec| {
                Ok(global_scope.source_navigable_id())
            })
            .map_err(|error| format!("failed to read new traversable id: {}", error.display()))?
            .ok_or_else(|| String::from("a created traversable document has no navigable id"))?;
            self.documents.insert(
                document_id,
                ContentDocument {
                    traversable_id,
                    parent_traversable_id: None,
                    top_level_traversable_id: traversable_id,
                    frame_id: FrameId::default(),
                    file_storage_key: None,
                    render_cycle: 0,
                    document,
                    settings,
                    providers: None,
                    finalize_url: String::new(),
                    page_showing: false,
                    deferred_scripts: Vec::new(),
                    async_scripts: Vec::new(),
                    load_state: Rc::new(RefCell::new(DocumentLoadState::new())),
                    ready_for_post_load_tasks: false,
                    navigable_container_states: HashMap::new(),
                    viewport_offset_x: 0.0,
                    viewport_offset_y: 0.0,
                    paint_dirty: Rc::new(PaintDirty::default()),
                    ui_state_update_noted: Cell::new(false),
                    last_scene: None,
                    last_composition: None,
                },
            );
            self.active_documents_by_traversable
                .insert(traversable_id, document_id);
        }
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#the-end>
    fn stop_parsing(&mut self, document_id: DocumentId) -> Result<(), String> {
        if !self.documents.contains_key(&document_id) {
            return Ok(());
        }
        // Step 1: If the active speculative HTML parser is not null, then stop the
        // speculative HTML parser and return.
        // Note: The engine runs no speculative HTML parser.
        // Step 2: If the parser's fragment parser abort requested is true, then return.
        // Note: The fragment parser is a separate entry point that does not
        // parse a fetched document.
        // Step 3: Set the insertion point to undefined.
        // Note: html5ever finished the parse, so no insertion point exists.
        // Step 4: Update the current document readiness to "interactive".
        self.update_the_current_document_readiness(document_id, DocumentReadiness::Interactive)?;
        verification::tla_log!(self.tla_tracer, "ParsingDone", document_id);
        // Step 5: Repeatedly pop the current node off the stack of open elements
        // until it is empty.
        // Note: html5ever finished the stack of open elements at the end of the
        // parse.
        // Step 6: If the parser's fragment context element is non-null (fragment case):
        // Note: Not reached: this algorithm runs for a document parse.
        // Step 7: Execute the deferred scripts given the parser's Document.
        self.execute_the_deferred_scripts(document_id)
    }

    /// <https://html.spec.whatwg.org/#execute-the-deferred-scripts>
    fn execute_the_deferred_scripts(&mut self, document_id: DocumentId) -> Result<(), String> {
        // Step 1: While document's list of scripts that will execute when the
        // document has finished parsing is not empty:
        let has_deferred_scripts = self
            .documents
            .get(&document_id)
            .is_some_and(|content_document| !content_document.deferred_scripts.is_empty());
        if has_deferred_scripts {
            // Step 1.1: Spin the event loop until the first script in document's list of
            // scripts that will execute when the document has finished parsing has its
            // ready to be parser-executed set to true and document has no style sheet
            // that is blocking scripts.
            // Note: The spin's continuation, `resume_execute_the_deferred_scripts`,
            // runs steps 1.2 and 1.3 and re-enters this loop.
            self.register_spin(Spin::ExecuteDeferredScripts { document_id });
            return Ok(());
        }
        self.the_end_after_deferred_scripts(document_id)
    }

    /// <https://html.spec.whatwg.org/#execute-the-deferred-scripts>
    fn resume_execute_the_deferred_scripts(
        &mut self,
        document_id: DocumentId,
    ) -> Result<(), String> {
        let Some(first_script) = self
            .documents
            .get(&document_id)
            .and_then(|content_document| content_document.deferred_scripts.first())
            .map(|script| (script.script_id, script.state.clone()))
        else {
            return self.the_end_after_deferred_scripts(document_id);
        };
        let (script_id, state) = first_script;
        // Step 1.2: Execute the script element given by the first script in document's
        // list of scripts that will execute when the document has finished parsing.
        match &state {
            DeferredScriptState::Inline { source }
            | DeferredScriptState::ExternalReady { source } => {
                self.run_script_source(document_id, script_id, source);
            }
            // Note: The spec fires an event named `error` at the script element
            // whose fetch failed; the element's `error` event is not implemented.
            DeferredScriptState::ExternalFailed { .. } => {}
            // Note: The spin only resumes once the head script is ready, so a
            // pending fetch is never executed.
            DeferredScriptState::ExternalPending { .. } => {}
        }
        // Step 1.3: Remove the first script element from document's list of scripts
        // that will execute when the document has finished parsing (i.e. shift out
        // the first entry in the list).
        if let Some(content_document) = self.documents.get_mut(&document_id) {
            content_document.deferred_scripts.remove(0);
        }
        // The deferred script may have been the last parser-blocking script
        // before an async script's fetch completed.
        self.run_unblocked_async_scripts(document_id);
        // The script may have inserted, changed or removed an iframe.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();
        // Step 1: While document's list of scripts that will execute when the
        // document has finished parsing is not empty:
        self.execute_the_deferred_scripts(document_id)
    }

    /// <https://html.spec.whatwg.org/#the-end>
    fn the_end_after_deferred_scripts(&mut self, document_id: DocumentId) -> Result<(), String> {
        // Step 8: Queue a global task on the DOM manipulation task source given the
        // Document's relevant global object to run the following substeps:
        // Note: `FireDomContentLoaded` runs steps 8.1-8.5.
        self.task_queue
            .queue_a_task(Task::FireDomContentLoaded { document_id });
        // Step 9: Spin the event loop until the set of scripts that will execute as
        // soon as possible and the list of scripts that will execute in order as
        // soon as possible are empty.
        // Note: The set of scripts that will execute as soon as possible holds the
        // parser-discovered `async` scripts whose fetch has not settled; the list
        // of scripts that will execute in order as soon as possible is not
        // modeled (it holds only dom-created `async = false` scripts).
        self.register_spin(Spin::AsyncScripts { document_id });
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#the-end>
    fn resume_async_scripts(&mut self, document_id: DocumentId) -> Result<(), String> {
        // Step 10: Spin the event loop until there is nothing that delays the load
        // event in the Document.
        // Note: The spin's continuation, `resume_load_event_delays`, queues the
        // task that runs step 11.
        self.register_spin(Spin::LoadEventDelays { document_id });
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#the-end>
    fn resume_load_event_delays(&mut self, document_id: DocumentId) -> Result<(), String> {
        verification::tla_log!(self.tla_tracer, "NothingDelaysLoad", document_id);
        // Step 11: Queue a global task on the DOM manipulation task source given the
        // Document's relevant global object to run the following steps:
        // Note: `CompleteLoad` runs steps 11.1-11.13.
        self.task_queue
            .queue_a_task(Task::CompleteLoad { document_id });
        // Step 12: If the Document's print when loaded flag is set, then run the
        // printing steps.
        // TODO: The print when loaded flag and the printing steps are not
        // implemented.
        // Step 13: The Document is now ready for post-load tasks.
        if let Some(content_document) = self.documents.get_mut(&document_id) {
            content_document.ready_for_post_load_tasks = true;
        }
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#the-end>
    fn fire_dom_content_loaded(&mut self, document_id: DocumentId) -> Result<(), String> {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        // Step 8.1: Set the Document's load timing info's DOM content loaded event
        // start time to the current high resolution time given the Document's
        // relevant global object.
        // TODO: load timing info is not tracked.
        let document_object = {
            let ec = &mut content_document.settings.realm_execution_context;
            document_object(ec)
                .map_err(|error| format!("failed to read the document object: {error:?}"))?
        };
        let document_value = crate::js::Types::value_from_object(document_object);
        let time_millis = content_document.settings.current_time_millis();
        let ec = &mut content_document.settings.realm_execution_context;
        try_with_event_target_mut(&document_value, ec, |target, ec| {
            // Step 8.2: Fire an event named DOMContentLoaded at the Document object,
            // with its bubbles attribute initialized to true.
            fire_event(ec, target, "DOMContentLoaded", true, time_millis, None)
        })
        .and_then(|outcome| outcome)
        .map_err(|error| format!("failed to fire DOMContentLoaded: {error:?}"))?;
        verification::tla_log!(self.tla_tracer, "DomContentLoaded", document_id);
        // Step 8.3: Set the Document's load timing info's DOM content loaded event
        // end time to the current high resolution time given the Document's
        // relevant global object.
        // TODO: load timing info is not tracked.
        // Step 8.4: Enable the client message queue of the ServiceWorkerContainer
        // object whose associated service worker client is the Document object's
        // relevant settings object.
        // TODO: Service workers are not implemented.
        // Step 8.5: Invoke WebDriver BiDi DOM content loaded with the Document's
        // browsing context, and a new WebDriver BiDi navigation status whose id is
        // the Document object's during-loading navigation ID for WebDriver BiDi,
        // status is "pending", and url is the Document object's URL.
        // TODO: WebDriver BiDi is not implemented.
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#update-the-current-document-readiness>
    fn update_the_current_document_readiness(
        &mut self,
        document_id: DocumentId,
        readiness_value: DocumentReadiness,
    ) -> Result<(), String> {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let current_document_readiness = Rc::clone(
            &content_document
                .settings
                .document
                .current_document_readiness,
        );
        // Step 1: If document's current document readiness equals readinessValue,
        // then return.
        if current_document_readiness.get() == readiness_value {
            return Ok(());
        }
        // Step 2: Set document's current document readiness to readinessValue.
        current_document_readiness.set(readiness_value);
        // Step 3: If document is associated with an HTML parser:
        // Note: Load timing info is not tracked, so steps 3.1-3.3 (setting the
        // DOM complete and DOM interactive times) are not implemented.  The
        // parser's own `stop_parsing` calls 3.3 and `complete_load` calls 3.2.
        // Step 4: Fire an event named readystatechange at document.
        let time_millis = content_document.settings.current_time_millis();
        let ec = &mut content_document.settings.realm_execution_context;
        let document_object = document_object(ec)
            .map_err(|error| format!("failed to read the document object: {error:?}"))?;
        let document_value = crate::js::Types::value_from_object(document_object);
        try_with_event_target_mut(&document_value, ec, |target, ec| {
            fire_event(ec, target, "readystatechange", false, time_millis, None)
        })
        .and_then(|outcome| outcome)
        .map_err(|error| format!("failed to fire readystatechange: {error:?}"))?;
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#the-end>
    fn complete_load(&mut self, document_id: DocumentId) -> Result<(), String> {
        // Step 11.1: Update the current document readiness to "complete".
        self.update_the_current_document_readiness(document_id, DocumentReadiness::Complete)?;
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        // Step 11.2: If the Document object's browsing context is null, then abort
        // these steps.
        // Note: A document whose browsing context is gone has been removed from
        // this process's document table, which the `let Some` above already
        // handled.
        // Step 11.3: Let window be the Document's relevant global object.
        let window = content_document
            .settings
            .realm_execution_context
            .realm_global_object();
        // Step 11.4: Set the Document's load timing info's load event start time to
        // the current high resolution time given window.
        // TODO: load timing info is not tracked.
        let time_millis = content_document.settings.current_time_millis();
        let ec = &mut content_document.settings.realm_execution_context;
        let window_target = ec
            .with_object_any(&window)
            .and_then(|data| data.downcast_ref::<Window>().cloned())
            .map(|window| window.get_event_target(ec))
            .ok_or_else(|| {
                let message = String::from("failed to extract EventTarget from Window");
                log::error!("{message}");
                message
            })?;
        // Step 11.5: Fire an event named load at window, with legacy target override
        // flag set.
        // Note: The override target is window's associated Document, which the
        // domain EventTarget does not carry.
        let document_object = document_object(ec)
            .map_err(|error| format!("failed to read the document object: {error:?}"))?;
        let document_value = crate::js::Types::value_from_object(document_object);
        let document_target =
            try_with_event_target_mut(&document_value, ec, |target, _ec| target.clone())
                .map_err(|error| format!("failed to read the document event target: {error:?}"))?;
        fire_event(
            ec,
            &window_target,
            "load",
            false,
            time_millis,
            Some(document_target.clone()),
        )
        .map_err(|error| format!("fire_event failed: {error:?}"))?;
        let traversable_id = content_document.traversable_id;
        let finalize_url = content_document.finalize_url.clone();
        // Step 11.6: Invoke WebDriver BiDi load complete with the Document's browsing
        // context, and a new WebDriver BiDi navigation status whose id is the
        // Document object's during-loading navigation ID for WebDriver BiDi, status
        // is "complete", and url is the Document object's URL.
        // TODO: WebDriver BiDi is not implemented.
        // Step 11.7: Set the Document object's during-loading navigation ID for
        // WebDriver BiDi to null.
        // TODO: WebDriver BiDi is not implemented.
        // Step 11.8: Set the Document's load timing info's load event end time to the
        // current high resolution time given window.
        // TODO: load timing info is not tracked.
        // Step 11.9: Assert: Document's page showing is false.
        debug_assert!(!content_document.page_showing);
        // Step 11.10: Set the Document's page showing to true.
        content_document.page_showing = true;
        // Step 11.11: Fire a page transition event named pageshow at window with false.
        fire_a_page_transition_event(
            ec,
            &window_target,
            "pageshow",
            false,
            time_millis,
            document_target,
        )
        .map_err(|error| format!("failed to fire pageshow: {error:?}"))?;
        // Step 11.12: Completely finish loading the Document.
        self.active_documents_by_traversable
            .insert(traversable_id, document_id);
        run_iframe_load_event_steps_for_traversable(self, traversable_id)?;
        // Fire the iframe load events the child load completions deferred until the
        // parent's load completion (the parent's deferred parser scripts have now
        // run, so the iframe's onload handler can resolve them).
        crate::html::fire_deferred_iframe_load_events(self, document_id)?;
        // Step 11.13: Queue the navigation timing entry for the Document.
        // TODO: Navigation timing is not implemented.
        verification::tla_log!(self.tla_tracer, "DocumentLoad", document_id);
        log_render_state_debug(format!(
            "finalize document load document={} traversable={} url={}",
            document_id, traversable_id, finalize_url,
        ));
        // Note: The navigation commit the user agent waits on follows "the
        // end": it reports the document's final URL so the user agent can run
        // `finalize a cross-document navigation`.
        self.event_sender
            .send(ContentEvent::FinalizeNavigation(
                ipc_messages::content::FinalizeNavigation {
                    document_id,
                    url: finalize_url,
                },
            ))
            .map_err(|error| format!("failed to send finalize-navigation event: {error}"))?;
        // The UA notes a UI state update upon receiving FinalizeNavigation,
        // so we don't request one here.
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#spin-the-event-loop>
    fn register_spin(&mut self, spin: Spin) {
        // Step 1: Let task be the event loop's currently running task.
        // Step 2: Let task source be task's source.
        // Step 3: Let old stack be a copy of the JavaScript execution context stack.
        // Step 4: Empty the JavaScript execution context stack.
        // Step 5: Perform a microtask checkpoint.
        // Step 6: In parallel:
        // Step 6.1: Wait until the condition goal is met.
        // Step 6.2: Queue a task on task source to:
        // Step 6.2.1: Replace the JavaScript execution context stack with old stack.
        // Step 6.2.2: Perform any steps that appear after this spin the event loop
        // instance in the original algorithm.
        // Step 7: Stop task, allowing whatever algorithm that invoked it to resume.
        // Note: Steps 1-4 and 6.2.1 are not implemented: the registry runs on the
        // content main thread with the JavaScript execution context stack already
        // empty, because every spin is registered from a task the event loop
        // started, and `ResumeSpin` queues step 6.2's task.  A goal that already
        // holds still resumes through that task.
        if let Err(error) = self.perform_microtask_checkpoint() {
            error!("microtask checkpoint at a spin failed: {error}");
        }
        let goal_already_met = self.pending_spins.register(spin, &self.documents);
        if goal_already_met {
            self.task_queue.queue_a_task(Task::ResumeSpin(spin));
        }
    }

    /// <https://html.spec.whatwg.org/#spin-the-event-loop>
    fn notify_spins(&mut self, event: SpinEvent) {
        // Step 6.1: Wait until the condition goal is met.
        // Step 6.2: Queue a task on task source to:
        // Step 6.2.2: Perform any steps that appear after this spin the event loop
        // instance in the original algorithm.
        // Note: The wait is `PendingSpins::notify`; the task it reports is
        // `Task::ResumeSpin`, which runs step 6.2.2.
        let resumed_spins = self.pending_spins.notify(event, &self.documents);
        for spin in resumed_spins {
            self.task_queue.queue_a_task(Task::ResumeSpin(spin));
        }
    }

    fn resume_spin(&mut self, spin: Spin) -> Result<(), String> {
        let document_id = spin.document_id();
        if !self.documents.contains_key(&document_id) {
            return Ok(());
        }
        match spin {
            Spin::ExecuteDeferredScripts { document_id } => {
                self.resume_execute_the_deferred_scripts(document_id)
            }
            Spin::AsyncScripts { document_id } => self.resume_async_scripts(document_id),
            Spin::LoadEventDelays { document_id } => self.resume_load_event_delays(document_id),
        }
    }

    /// Releases a load event delay and notifies the document's pending spins.
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    fn release_the_load_event(&mut self, document_id: DocumentId, holder: LoadEventDelayHolder) {
        let released = self
            .documents
            .get(&document_id)
            .is_some_and(|content_document| {
                content_document
                    .load_state
                    .borrow_mut()
                    .release_the_load_event(holder)
            });
        if released {
            self.notify_spins(SpinEvent::LoadEventDelayReleased { document_id });
        }
    }

    /// <https://html.spec.whatwg.org/#creating-a-new-browsing-context>
    #[allow(clippy::too_many_arguments)]
    fn create_a_new_browsing_context_document(
        &mut self,
        traversable_id: NavigableId,
        document_id: DocumentId,
        frame_id: Option<FrameId>,
        parent_traversable_id: Option<NavigableId>,
        top_level_traversable_id: NavigableId,
        user_scripts: Vec<UserScript>,
        origin: SettingsOrigin,
        sandboxing_flags: SandboxingFlagSet,
        completes_user_agent_creation: bool,
    ) -> Result<(), String> {
        let viewport_state = self.document_viewport_state(traversable_id);
        let frame_id = frame_id.unwrap_or_default();
        let paint_dirty = Rc::new(PaintDirty::default());
        let (document_config, providers) = self.document_config(
            traversable_id,
            top_level_traversable_id,
            None,
            origin.partition_key(),
            Rc::clone(&paint_dirty),
            document_id,
        );
        let document = Rc::new(RefCell::new(BaseDocument::new(document_config)));
        // Step 13: "Set up a window environment settings object with about:blank, realm execution
        // context, null, topLevelCreationURL, and topLevelOrigin."
        // Note: The user agent sends this command only for a document whose origin is a new
        // opaque origin.  That origin always obtains a new agent cluster and content process,
        // so the creator document is never in this one.
        let creator_traversable_id = parent_traversable_id;
        let mut settings = self.create_environment_settings_object(
            Rc::clone(&document),
            Url::parse("about:blank").map_err(|error| error.to_string())?,
            origin,
            sandboxing_flags,
            traversable_id,
            document_id,
            creator_traversable_id,
        )?;
        self.wire_document_providers(&mut settings, &providers)?;
        let document_time_origin = settings.time_origin;
        // Set the video-paint registry on GlobalScope so that
        // resource_selection_algorithm can register paint IDs, along with the
        // document's clocks and its pending paint work.
        if let Err(error) = with_global_scope(settings.ec(), |global_scope, _ec| {
            global_scope.set_video_paint_registry(Rc::clone(&self.video_paint_registry));
            global_scope.set_media_pipeline_registry(Rc::clone(&self.media_pipeline_registry));
            global_scope.set_canvas_registry(Rc::clone(&self.canvas_registry));
            if let Some(ref sender) = self.graphics_sender {
                global_scope.set_graphics_sender(sender.clone());
            }
            global_scope.set_epoch_anchor(self.epoch_anchor, self.epoch_anchor_wall_ms);
            global_scope.set_document_time_origin(document_time_origin);
            global_scope.set_paint_dirty(Rc::clone(&paint_dirty));
            Ok(())
        }) {
            error!(
                "[media] failed to set video paint registry on GlobalScope: {}",
                error.display()
            );
        }

        run_user_scripts(&mut settings, &user_scripts);

        // This block continues <https://html.spec.whatwg.org/#creating-a-new-browsing-context>.
        // Step 21: "Mark document as ready for post-load tasks."
        // TODO: Persist the document's post-load readiness state in the DOM model.
        let parser_scripts = {
            let mut document_guard = document.borrow_mut();

            // Step 22: "Populate with html/head/body given document."
            // The content process drives the shared HTML parser with a fixed `about:blank` skeleton.
            parse_html_into_document(&mut document_guard, EMPTY_HTML_DOCUMENT)
        };

        // Step 24: "Completely finish loading document."
        // Execute parser-discovered classic scripts after the initial tree build.
        // TODO: Model the rest of the `completely finish loading` bookkeeping explicitly instead of relying on parser-discovered script execution alone.
        // Step 23: "Make active document."
        // Records the document as addressable under `document_id` after init completes.
        self.documents.insert(
            document_id,
            ContentDocument {
                traversable_id,
                parent_traversable_id,
                top_level_traversable_id,
                frame_id,
                file_storage_key: None,
                render_cycle: 0,
                document,
                settings,
                providers: Some(providers),
                finalize_url: String::new(),
                page_showing: false,
                deferred_scripts: Vec::new(),
                async_scripts: Vec::new(),
                load_state: Rc::new(RefCell::new(DocumentLoadState::new())),
                ready_for_post_load_tasks: false,
                navigable_container_states: HashMap::new(),
                viewport_offset_x: viewport_state
                    .as_ref()
                    .map(|viewport| viewport.offset_x)
                    .unwrap_or(0.0),
                viewport_offset_y: viewport_state
                    .as_ref()
                    .map(|viewport| viewport.offset_y)
                    .unwrap_or(0.0),
                paint_dirty,
                ui_state_update_noted: Cell::new(false),
                last_scene: None,
                last_composition: None,
            },
        );
        self.active_documents_by_traversable
            .insert(traversable_id, document_id);

        // Set the navigable hierarchy on the GlobalScope so that `window.open`
        // can resolve `_parent`/`_top` targets.
        self.set_navigable_hierarchy_on_global_scope(document_id)?;

        run_dom_post_connection_steps_for_document(self, document_id)?;
        let content_document = self
            .documents
            .get_mut(&document_id)
            .ok_or_else(|| format!("unknown document id: {document_id}"))?;
        if content_document.settings.scripts_allowed() {
            execute_parser_scripts(&mut content_document.settings, parser_scripts)?;
        }
        // Step 25: "Return browsingContext and document."
        // Note: The user agent created the navigable and the document id before
        // this command was sent; this event records that the document-owning
        // half of the creation ran, which only completes the pair of creation
        // events when the user agent started the creation.
        if completes_user_agent_creation {
            verification::tla_log!(
                self.tla_tracer,
                "ContentCompleteNavigableCreation",
                traversable_id
            );
        }
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#initialise-the-document-object>
    #[allow(clippy::type_complexity)]
    #[allow(clippy::too_many_arguments)]
    fn initialise_the_document_object(
        &mut self,
        traversable_id: NavigableId,
        document_id: DocumentId,
        top_level_traversable_id: NavigableId,
        final_url: &str,
        parent_traversable_id: Option<NavigableId>,
        origin: SettingsOrigin,
        active_sandboxing_flag_set: SandboxingFlagSet,
    ) -> Result<
        (
            Rc<RefCell<BaseDocument>>,
            EnvironmentSettingsObject,
            Rc<PaintDirty>,
            Rc<DocumentProviders>,
            Option<String>,
        ),
        String,
    > {
        // Step 1: "Let unsafeNavigationStartTime be the unsafe shared current time."
        // TODO: Not implemented.
        // Step 2: "Let navigable be navigationParams's navigable."
        // Note: The arguments identify the navigable.
        // Step 3: "Let browsingContext be the result of obtaining a browsing context to use for a navigation response given navigationParams."
        // Note: Ran in the user agent: `UserAgent::initialise_the_document_object` resolved
        // the browsing context and, for cross-origin loads, moved the traversable to a new
        // event loop (a fresh content process).  This function runs in the process that
        // receives the CreateLoadedDocument command.
        // Step 4: "Let permissionsPolicy be the result of creating a permissions policy from a response given navigable's container, navigationParams's origin, and navigationParams's response."
        // Note: Not implemented: permissions policy is not tracked.
        // Step 5: "Let creationURL be navigationParams's response's URL."
        // Step 6: "If navigationParams's request is non-null, then set creationURL to navigationParams's request's current URL."
        // Note: Redirect chains are collapsed by the fetch layer: `final_url` is the
        // response's final URL.
        // Step 7: "Let fetchTimingInfo be null."
        // TODO: Not implemented.
        // Step 8: "If navigationParams's fetch controller is not null, then set fetchTimingInfo to the result of extracting the full timing info from navigationParams's fetch controller."
        // TODO: Not implemented.
        // Step 9: "Let window be null."
        // Note: Steps 1-9 ran in the user agent when it created the
        // navigation params; the origin they fixed is `origin`, and this
        // process creates the document with it.  The base URL follows the same
        // creator-origin rule: an about:blank or about:srcdoc document
        // resolves subresource URLs against its parent's base URL; every other
        // destination is its own base URL.
        let creation_url = Url::parse(final_url).map_err(|error| error.to_string())?;
        let parent_document = parent_traversable_id
            .and_then(|parent_id| {
                self.active_documents_by_traversable
                    .get(&parent_id)
                    .copied()
            })
            .and_then(|parent_document_id| self.documents.get(&parent_document_id));
        let active_document = self
            .active_documents_by_traversable
            .get(&traversable_id)
            .copied()
            .and_then(|document_id| self.documents.get(&document_id));
        let file_storage_key = if active_sandboxing_flag_set.forces_opaque_origin() {
            None
        } else if creation_url.scheme() == "file" {
            let mut source_url = creation_url.clone();
            source_url.set_fragment(None);
            Some(format!("file:{source_url}"))
        } else if creation_url.scheme() == "about" && creation_url.path() == "srcdoc" {
            parent_document.and_then(|parent| parent.file_storage_key.clone())
        } else {
            None
        };
        let inherited_base_url = is_creator_origin_url(final_url).then(|| {
            parent_document
                .and_then(|document| {
                    document
                        .providers
                        .as_ref()
                        .and_then(|providers| providers.base_url().map(Url::to_string))
                        .or_else(|| Some(document.settings.creation_url.to_string()))
                })
                .or_else(|| {
                    active_document.map(|document| document.settings.creation_url.to_string())
                })
        });
        let base_url = inherited_base_url
            .flatten()
            .or_else(|| Some(final_url.to_string()));

        // Step 10: "If browsingContext's active document's is initial about:blank is true, and browsingContext's active document's origin is same origin-domain with navigationParams's origin, then set window to browsingContext's active window."
        // Note: Implemented here: when the traversable's active document is the initial
        // about:blank in this process and the destination is same-origin with it (the
        // same-origin-domain condition is approximated by a same-origin comparison —
        // document.domain is not modeled), the document below is created in the existing
        // realm/Window instead of a fresh one: `take_initial_about_blank_settings` moves the
        // initial about:blank document's settings object (realm/Window) out of
        // `self.documents`, and `repoint_document` re-points it at the new document.  The
        // WindowProxy keeps its identity because the realm is unchanged; a
        // cross-origin destination falls through to step 11 and gets a fresh
        // realm.
        let reused_settings = self.take_initial_about_blank_settings(traversable_id, &origin);
        // Step 11: "Otherwise:"
        // Step 11.1: "Let oacHeader be the result of getting a structured field value given `Origin-Agent-Cluster` and \"item\" from navigationParams's response's header list."
        // Step 11.2: "Let requestsOAC be true if oacHeader is not null and oacHeader[0] is the boolean true; otherwise false."
        // Step 11.3: "If navigationParams's reserved environment is a non-secure context, then set requestsOAC to false."
        // TODO: Steps 11.1-11.3 are not implemented: Origin-Agent-Cluster is not tracked.
        // Step 11.4: "Let agent be the result of obtaining a similar-origin window agent given navigationParams's origin, browsingContext's group, and requestsOAC."
        // Note: Ran in the user agent: for same-process loads this event loop's agent is
        // reused; for cross-origin loads the traversable was moved to a fresh agent (new
        // content process) before CreateLoadedDocument was dispatched.
        // Step 11.5: "Let realmExecutionContext be the result of creating a new realm given agent and the following customizations:"
        // Step 11.6: "Set window to the global object of realmExecutionContext's Realm component."
        // Step 11.7: "Let topLevelCreationURL be creationURL."
        // Step 11.8: "Let topLevelOrigin be navigationParams's origin."
        // Step 11.9: "If navigable's container is not null:"
        // Step 11.9.1: "Let parentEnvironment be navigable's container's relevant settings object."
        // Step 11.9.2: "Set topLevelCreationURL to parentEnvironment's top-level creation URL."
        // Step 11.9.3: "Set topLevelOrigin to parentEnvironment's top-level origin."
        // Step 11.10: "Set up a window environment settings object with creationURL, realmExecutionContext, navigationParams's reserved environment, topLevelCreationURL, and topLevelOrigin."
        // Note: Steps 11.5, 11.6 and 11.10 run together in
        // `create_environment_settings_object`: it creates the realm, the Window and the
        // environment settings object as one unit. Steps 11.7-11.9 are not implemented.
        // Step 12: "Let loadTimingInfo be a new document load timing info."
        // Note: Not implemented: load timing info is not tracked.
        // Step 13: "Let document be a new Document, with"
        // Note: `BaseDocument::new` builds the domain Document; the Document properties
        // (origin, policy container, permissions policy, sandboxing flags, ...) are not
        // all implemented. The origin and active sandboxing flag set are represented
        // by the environment settings object.
        // Step 14: "Set window's associated Document to document."
        // Note: The settings object ties the domain Document to the realm; the platform
        // Document object is stored on the GlobalScope.
        // Step 15: "If fetchTimingInfo is not null, then set loadTimingInfo's navigation start time to fetchTimingInfo's start time."
        // Step 16: "Otherwise, set loadTimingInfo's navigation start time to the result of coarsening unsafeNavigationStartTime given window's relevant settings object's cross-origin isolated capability."
        // Step 17: "Set document's internal ancestor origin objects list to the result of running the internal ancestor origin objects list creation steps given document and navigationParams's iframe element referrer policy."
        // Step 18: "Set document's ancestor origins list to the result of running the ancestor origins list creation steps given document."
        // Step 19: "Run CSP initialization for a Document given document."
        // Step 20: "If navigationParams's request is non-null:"
        // Step 21: "If fetchTimingInfo is not null:"
        // Step 22: "Otherwise:"
        // Step 23: "If navigationParams's response has a `Refresh` header:"
        // Step 24: "If navigationParams's commit early hints is not null, then call navigationParams's commit early hints with document."
        // Step 25: "Process link headers given document, navigationParams's response, and \"pre-media\"."
        // Step 26: "If navigable is a top-level traversable, then process the `Speculation-Rules` header given document and navigationParams's response."
        // Step 27: "Potentially free deferred fetch quota for document."
        // TODO: Steps 15-27 are not implemented.
        // Step 28: "Return document."
        // Note: The document and settings object are returned to the caller
        // (`create_loaded_document`), which continues navigate-html with the parse.
        let paint_dirty = Rc::new(PaintDirty::default());
        let (document_config, providers) = self.document_config(
            traversable_id,
            top_level_traversable_id,
            base_url,
            origin.partition_key(),
            Rc::clone(&paint_dirty),
            document_id,
        );
        let document = Rc::new(RefCell::new(BaseDocument::new(document_config)));
        // Steps 11.5, 11.6 and 11.10 run in `create_environment_settings_object` for the
        // otherwise branch; for the step-10 branch they already ran when the reused realm was
        // created, and `repoint_document` re-points that realm at the new document.
        let mut settings = match reused_settings {
            Some(mut reused) => {
                reused.repoint_document(
                    Rc::clone(&document),
                    creation_url,
                    origin.clone(),
                    active_sandboxing_flag_set,
                    document_id,
                )?;
                reused
            }
            None => self.create_environment_settings_object(
                Rc::clone(&document),
                creation_url,
                origin,
                active_sandboxing_flag_set,
                traversable_id,
                document_id,
                parent_traversable_id,
            )?,
        };
        {
            let trace_sender = self.trace_sender.clone();
            let worker_event_sender = self.worker_event_sender.clone();
            let network_extension_sender = self.network_extension_sender.clone();
            let new_document_registry = Rc::clone(&self.new_document_registry);
            let content_command_sender = self.content_command_sender.clone();
            let indexed_db_next_id = Rc::clone(&self.indexed_db_next_id);
            with_global_scope(settings.ec(), |global_scope, _ec| {
                global_scope.set_event_loop_id(self.event_loop_id);
                global_scope.set_file_system_environment_id(EventLoopId::new());
                global_scope.set_content_command_sender(content_command_sender);
                global_scope.set_trace_sender(trace_sender);
                global_scope.set_worker_owner_inbox(worker_event_sender);
                global_scope.set_network_partition_event_loop_id(self.event_loop_id);
                global_scope.set_network_process_token(self.network_process_token);
                global_scope.set_network_extension_sender(network_extension_sender);
                global_scope.set_new_document_registry(new_document_registry);
                global_scope.set_indexed_db_next_id(indexed_db_next_id);
                global_scope.set_file_storage_key(file_storage_key.clone());
                Ok(())
            })
            .map_err(|error| {
                format!(
                    "failed to wire the document's realm to the content process: {}",
                    error.display()
                )
            })?;
        }
        self.wire_document_providers(&mut settings, &providers)?;

        // The video-paint registry and graphics sender are engine integration, not spec
        // steps: they wire the document's GlobalScope to the media and graphics pipelines.
        // The image registry is set here too, so a realm reused from an initial
        // about:blank document (created outside this function) also reads the
        // document's `<img>` processing-model state.  The document's clocks and
        // pending paint work are wired here as well.
        let image_registry = Rc::clone(&self.image_registry);
        let document_time_origin = settings.time_origin;
        if let Err(error) = with_global_scope(settings.ec(), |global_scope, _ec| {
            global_scope.set_image_registry(image_registry.clone());
            global_scope.set_video_paint_registry(Rc::clone(&self.video_paint_registry));
            global_scope.set_media_pipeline_registry(Rc::clone(&self.media_pipeline_registry));
            global_scope.set_canvas_registry(Rc::clone(&self.canvas_registry));
            if let Some(ref sender) = self.graphics_sender {
                global_scope.set_graphics_sender(sender.clone());
            }
            global_scope.set_epoch_anchor(self.epoch_anchor, self.epoch_anchor_wall_ms);
            global_scope.set_document_time_origin(document_time_origin);
            global_scope.set_paint_dirty(Rc::clone(&paint_dirty));
            Ok(())
        }) {
            error!(
                "[media] failed to set video paint registry on GlobalScope: {}",
                error.display()
            );
        }

        Ok((document, settings, paint_dirty, providers, file_storage_key))
    }

    /// The step-10 branch of
    /// <https://html.spec.whatwg.org/#initialise-the-document-object>: the
    /// active document's settings object (realm/Window) is returned when the
    /// active document is the initial `about:blank` and the destination
    /// origin is same origin with it, so the new document reuses that realm.
    fn take_initial_about_blank_settings(
        &mut self,
        traversable_id: NavigableId,
        destination_origin: &SettingsOrigin,
    ) -> Option<EnvironmentSettingsObject> {
        let active_document_id = *self.active_documents_by_traversable.get(&traversable_id)?;
        let (is_initial_about_blank, active_origin) = {
            let active_document = self.documents.get(&active_document_id)?;
            (
                active_document.settings.creation_url.as_str() == "about:blank",
                active_document.settings.origin.clone(),
            )
        };
        if !is_initial_about_blank {
            return None;
        }
        if !active_origin.same_origin(destination_origin) {
            return None;
        }
        self.documents
            .remove(&active_document_id)
            .map(|document| document.settings)
    }

    /// <https://html.spec.whatwg.org/#navigate-html>
    #[allow(clippy::too_many_arguments)]
    fn create_loaded_document(
        &mut self,
        traversable_id: NavigableId,
        document_id: DocumentId,
        frame_id: Option<FrameId>,
        response: LoadedDocumentResponse,
        parent_traversable_id: Option<NavigableId>,
        top_level_traversable_id: NavigableId,
        user_scripts: Vec<UserScript>,
        origin: SettingsOrigin,
        sandboxing_flags: SandboxingFlagSet,
    ) -> Result<(), String> {
        let LoadedDocumentResponse {
            final_url,
            status: _,
            content_type: _,
            body,
        } = response;
        let active_sandboxing_flag_set = sandboxing_flags;
        let viewport_state = self.document_viewport_state(traversable_id);
        let frame_id = frame_id.unwrap_or_default();
        // This block continues <https://html.spec.whatwg.org/#navigate-html>.
        // Step 1: "Let document be the result of creating and initializing a `Document` object
        // given `html`, `text/html`, and navigationParams."
        // Note: The content-side steps of `initialise-the-document-object` run in
        // `Self::initialise_the_document_object`; the user-agent-side steps (the browsing
        // context and the document's agent) ran in `UserAgent::initialise_the_document_object`
        // before this command was dispatched.
        let (document, mut settings, paint_dirty, providers, file_storage_key) = self
            .initialise_the_document_object(
                traversable_id,
                document_id,
                top_level_traversable_id,
                &final_url,
                parent_traversable_id,
                origin,
                active_sandboxing_flag_set,
            )?;

        run_user_scripts(&mut settings, &user_scripts);

        let parser_scripts = {
            let mut document_guard = document.borrow_mut();

            // Step 2: "If document's URL is about:blank, then populate with html/head/body
            // given document."
            // Note: Not implemented as a special case: an about:blank body is empty, and the
            // HTML parser produces the same html/head/body skeleton from it below.
            // Step 3: "Otherwise, create an HTML parser whose allow declarative shadow roots
            // is true and associate it with document."
            // Note: The embedder has buffered the response body; feed into parser immediately.
            parse_html_into_document(&mut document_guard, &body)
        };

        // Step 4: "Return document."
        // Note: navigate-html returns the document to "attempt to populate the history
        // entry's document", whose content-side continuation runs below: the document is
        // registered as the traversable's active document, its parser-discovered scripts join
        // its list of scripts that will execute when the document has finished parsing, and
        // the task that has the parser process the implied EOF character is queued.

        // The async branch of <https://html.spec.whatwg.org/#prepare-the-script-element>
        // adds a classic script with a `src` and either the `async` content
        // attribute or the force async flag to the document's set of scripts
        // that will execute as soon as possible instead of the list of scripts
        // that will execute when the document has finished parsing.
        // Note: The parser's script list is collected after the parse, so the
        // partition selects the set by the `async` content attribute and leaves
        // the force async flag (dom-created scripts) to the unimplemented
        // dynamic script path.
        let (deferred_scripts, async_scripts) = if settings.scripts_allowed() {
            let mut deferred_scripts = Vec::new();
            let mut async_scripts = Vec::new();
            for (index, parser_script) in parser_scripts.into_iter().enumerate() {
                let (is_async, parser_blocking) = match &parser_script {
                    PendingParserScript::External {
                        is_async, is_defer, ..
                    } => (*is_async, !is_async && !is_defer),
                    PendingParserScript::Inline { .. } => (false, true),
                };
                let script = DeferredScript {
                    script_id: index as u64,
                    state: Self::deferred_script_state(parser_script),
                    parser_blocking,
                };
                if is_async {
                    async_scripts.push(script);
                } else {
                    deferred_scripts.push(script);
                }
            }
            (deferred_scripts, async_scripts)
        } else {
            (Vec::new(), Vec::new())
        };
        let load_state_for_document = providers.load_state();

        self.documents.insert(
            document_id,
            ContentDocument {
                traversable_id,
                parent_traversable_id,
                top_level_traversable_id,
                frame_id,
                file_storage_key,
                render_cycle: 0,
                document: Rc::clone(&document),
                settings,
                providers: Some(providers),
                finalize_url: final_url.clone(),
                page_showing: false,
                deferred_scripts,
                async_scripts,
                load_state: load_state_for_document,
                ready_for_post_load_tasks: false,
                navigable_container_states: HashMap::new(),
                viewport_offset_x: viewport_state
                    .as_ref()
                    .map(|viewport| viewport.offset_x)
                    .unwrap_or(0.0),
                viewport_offset_y: viewport_state
                    .as_ref()
                    .map(|viewport| viewport.offset_y)
                    .unwrap_or(0.0),
                paint_dirty,
                ui_state_update_noted: Cell::new(false),
                last_scene: None,
                last_composition: None,
            },
        );
        // Make the document addressable immediately so the shared
        // new-document registry (window.open) works during the load's
        // script execution.
        self.active_documents_by_traversable
            .insert(traversable_id, document_id);

        // The parse task's stable state: run the document's microtask
        // checkpoint so the continuations the parsed `<img>` elements queued at
        // step 8 of "update the image data" start their fetches before the
        // document starts its other subresource fetches; an image's load event
        // then does not have to wait for them behind the deferred scripts.
        if let Some(content_document) = self.documents.get_mut(&document_id)
            && let Err(error) = content_document.settings.perform_a_microtask_checkpoint()
        {
            error!("failed to run the parsed document's microtask checkpoint: {error}");
        }
        // Set the navigable hierarchy on the GlobalScope so that `window.open`
        // can resolve `_parent`/`_top` targets.
        let _ = self.set_navigable_hierarchy_on_global_scope(document_id);

        run_dom_post_connection_steps_for_document(self, document_id)?;

        let deferred_fetches = self
            .documents
            .get(&document_id)
            .map(|content_document| {
                content_document
                    .deferred_scripts
                    .iter()
                    .chain(content_document.async_scripts.iter())
                    .filter_map(|script| match &script.state {
                        DeferredScriptState::ExternalPending { src } => {
                            Some((script.script_id, src.clone()))
                        }
                        DeferredScriptState::Inline { .. }
                        | DeferredScriptState::ExternalReady { .. }
                        | DeferredScriptState::ExternalFailed { .. } => None,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        for (script_id, src) in deferred_fetches {
            if let Err(error) = self.start_deferred_script_fetch(document_id, script_id, &src) {
                error!("[deferred fetch] content error: {error}");
                self.mark_deferred_script_failed(document_id, script_id);
            }
        }

        self.report_document_title(traversable_id, top_level_traversable_id, document_id);
        // Step 3, in the parser's place: "When no more bytes are available, the
        // user agent must queue a global task on the networking task source given
        // document's relevant global object to have the parser process the
        // implied EOF character, which eventually causes a load event to be
        // fired."
        self.task_queue
            .queue_a_task(Task::ProcessImpliedEof { document_id });
        Ok(())
    }

    /// Report the parsed title of a top-level document to the user agent so
    /// the embedder can label the corresponding tab and window.
    /// <https://html.spec.whatwg.org/#the-title-element>
    fn report_document_title(
        &self,
        traversable_id: NavigableId,
        top_level_traversable_id: NavigableId,
        document_id: DocumentId,
    ) {
        // The title element: "User agents should use the document's title
        // when referring to the document in their user interface."
        // Only the top-level document's title labels the tab; iframe
        // documents carry their own titles.
        if traversable_id != top_level_traversable_id {
            return;
        }
        let Some(content_document) = self.documents.get(&document_id) else {
            return;
        };
        let title = content_document
            .document
            .borrow()
            .find_title_node()
            .map(|node| node.text_content())
            .unwrap_or_default();
        let title = strip_and_collapse_ascii_whitespace(&title);
        if title.is_empty() {
            return;
        }
        if let Err(error) = self
            .event_sender
            .send(ContentEvent::TitleChanged(TitleChanged {
                traversable_id: top_level_traversable_id,
                title,
            }))
        {
            error!("failed to report document title: {error}");
        }
    }

    fn evaluate_script(
        &mut self,
        traversable_id: NavigableId,
        source: String,
    ) -> Result<serde_json::Value, String> {
        // Note: the document needs no mark here. Every DOM mutation goes through
        // blitz's mutator, which reaches this document's mutation hooks (a
        // hard repaint) or the text-node data setter (`Node::run_set_text_content`,
        // a hard repaint); an `<img>` source swap is left to the presentation
        // the image's decode produces.
        let document_id = *self
            .active_documents_by_traversable
            .get(&traversable_id)
            .ok_or_else(|| format!("unknown traversable id: {traversable_id}"))?;
        let document = self
            .documents
            .get_mut(&document_id)
            .ok_or_else(|| format!("unknown document id: {document_id}"))?;
        let result = document.settings.evaluate_script_to_json(&source);

        // The same scripts may have inserted, changed or removed an iframe.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();

        result
    }

    fn click_element(
        &mut self,
        traversable_id: NavigableId,
        selector: String,
    ) -> Result<(), String> {
        // Note: the document needs no mark here; see `evaluate_script`.
        let document_id = *self
            .active_documents_by_traversable
            .get(&traversable_id)
            .ok_or_else(|| format!("unknown traversable id: {traversable_id}"))?;
        let document = self
            .documents
            .get_mut(&document_id)
            .ok_or_else(|| format!("unknown document id: {document_id}"))?;
        let target_node_id = {
            let document_guard = document.document.borrow();
            document_guard
                .query_selector(&selector)
                .map_err(|error| format!("invalid selector `{selector}`: {error:?}"))?
        }
        .ok_or_else(|| format!("no element matched selector `{selector}`"))?;

        dispatch_trusted_click_event(&mut document.settings, target_node_id)
    }

    fn evaluate_script_and_send_result(
        &mut self,
        traversable_id: NavigableId,
        request_id: u64,
        source: String,
    ) -> Result<(), String> {
        let (value_json, error) = match self.evaluate_script(traversable_id, source) {
            Ok(value) => {
                let value_json = match serde_json::to_string(&value) {
                    Ok(json) => json,
                    Err(error) => {
                        error!("failed to encode script evaluation result: {error}");
                        return Ok(());
                    }
                };
                (value_json, None)
            }
            Err(error) => (String::from("null"), Some(error)),
        };
        if let Err(error) =
            self.event_sender
                .send(ContentEvent::ScriptEvaluated(ScriptEvaluationResult {
                    request_id,
                    value_json,
                    error,
                }))
        {
            error!("failed to send script evaluation result: {error}");
        }
        Ok(())
    }

    fn click_element_and_send_result(
        &mut self,
        traversable_id: NavigableId,
        request_id: u64,
        selector: String,
    ) -> Result<(), String> {
        let error = self.click_element(traversable_id, selector).err();
        self.event_sender
            .send(ContentEvent::ElementClicked(ElementClickResult {
                request_id,
                error,
            }))
            .map_err(|error| format!("failed to send element click result: {error}"))
    }

    fn destroy_document(&mut self, document_id: DocumentId) -> Result<(), String> {
        // The document's algorithms stop here: a spin it registered has no
        // goal left to reach, and the tasks it queued find no document.
        self.notify_spins(SpinEvent::DocumentDestroyed { document_id });
        run_dom_removing_steps_for_document(self, document_id)?;
        // Terminate the dedicated workers this document owns: the document is
        // going away, so its workers are no longer actively needed.  Their
        // handles stay registered until the workers' closed reports arrive
        // (joining their threads); the owner-side discard in the destroyed
        // document's realm is skipped then, since the realm is gone.
        // <https://html.spec.whatwg.org/#the-worker's-lifetime>
        let owned_worker_ids: Vec<WorkerId> = self
            .workers
            .iter()
            .filter(|handle| {
                matches!(
                    handle.owner,
                    WorkerOwner::Document(owner_id) if owner_id == document_id
                )
            })
            .map(|handle| handle.worker_id)
            .collect();
        for worker_id in owned_worker_ids {
            if let Err(error) = self.terminate_worker(worker_id) {
                error!(
                    "failed to terminate worker {worker_id} owned by destroyed document: {error}"
                );
            }
        }
        if let Some(mut content_document) = self.documents.remove(&document_id) {
            let traversable_id = content_document.traversable_id;
            // Release every event listener and event handler callback on the
            // document's EventTargets (window, document, cached node
            // wrappers): the callbacks are strong JS handles that would
            // otherwise root the realm's objects and keep the whole context
            // alive after the document is gone.
            if let Err(error) = Self::clear_document_event_listeners(&mut content_document) {
                error!("failed to clear event listeners during document teardown: {error}");
            }
            if let Err(error) = with_global_scope(
                content_document.settings.ec(),
                |global_scope, ec| {
                    let Some(factory) = global_scope.existing_indexed_db(ec) else {
                        return Ok(());
                    };
                    let connection_ids = factory.connection_ids_for_force_close(ec);
                    let Some(sender) = global_scope.network_extension_sender() else {
                        return Ok(());
                    };
                    for connection in connection_ids {
                        if let Err(error) = sender.send(NetworkRequest::IndexedDb(
                            IndexedDbRequest::ForceCloseDatabaseConnection {
                                factory: factory.factory_id,
                                connection,
                            },
                        )) {
                            error!(
                                "failed to send IndexedDB force-close for destroyed document: {error}"
                            );
                        }
                    }
                    Ok(())
                },
            ) {
                error!(
                    "failed to force-close IndexedDB connections for destroyed document: {error:?}"
                );
            }
            if let Err(error) =
                with_global_scope(content_document.settings.ec(), |global_scope, _ec| {
                    let Some(sender) = global_scope.network_extension_sender() else {
                        return Ok(());
                    };
                    let Some(content_process) = global_scope.network_process_token() else {
                        return Ok(());
                    };
                    let Some(env) = global_scope.file_system_environment_id() else {
                        return Ok(());
                    };
                    log_tla_event_with_environment_for_scope(
                        global_scope,
                        "FileSystem",
                        "Unload",
                        Vec::new(),
                    );
                    if let Err(send_error) = sender.send(NetworkRequest::FileSystem(
                        ipc_messages::filesystem::FileSystemRequest::ReleaseEnvironment {
                            content_process,
                            env,
                        },
                    )) {
                        error!("failed to send file system environment release: {send_error}");
                    }
                    Ok(())
                })
            {
                error!("failed to release file system locks for destroyed document: {error:?}");
            }
            if self
                .active_documents_by_traversable
                .get(&content_document.traversable_id)
                .is_some_and(|current_document_id| *current_document_id == document_id)
            {
                self.active_documents_by_traversable
                    .remove(&content_document.traversable_id);
            }
            // WindowProxy lifecycle: navigation commit re-points the
            // cached WindowProxy backings for this navigable.  If a new
            // document for the traversable is already active in this process
            // (same-process navigation), re-point to its Window; otherwise
            // the navigable's document was created in another content process
            // and every WindowProxy for it becomes cross-content.
            // <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
            let replacement_window = self
                .active_documents_by_traversable
                .get(&traversable_id)
                .and_then(|current_document_id| self.documents.get(current_document_id))
                .and_then(|document| {
                    let global_object = document
                        .settings
                        .realm_execution_context
                        .realm_global_object();
                    document
                        .settings
                        .realm_execution_context
                        .with_object_any(&global_object)
                        .and_then(|data| data.downcast_ref::<Window>().cloned())
                        .map(|window| (window, global_object))
                });
            if let Err(error) = self.sever_window_proxy_backings(traversable_id, replacement_window)
            {
                error!("failed to sever window proxy backings: {error}");
            }
            if let Err(error) = content_document.settings.clear_all_window_timers() {
                error!("failed to clear window timers during document teardown: {error}");
            }
            // A response whose bytes are already with the graphics process
            // keeps its pending entry: the decode report still has to settle
            // through `complete_image_decode` (which finds no providers and
            // releases the surface).
            let mut image_ids: HashSet<ImageIdentifier> = self
                .registered_images_by_document
                .remove(&document_id)
                .unwrap_or_default();
            image_ids.extend(
                self.image_registry
                    .borrow_mut()
                    .forget_document(document_id),
            );
            if !image_ids.is_empty() {
                let image_ids: Vec<ImageIdentifier> = image_ids.into_iter().collect();
                self.image_sender.forget_images(&image_ids);
                if let Some(graphics_sender) = &self.graphics_sender
                    && let Err(error) = graphics_sender.send(GraphicsCommand::UnregisterImages {
                        webview_id: WebviewId(traversable_id),
                        image_ids,
                    })
                {
                    error!("failed to unregister images with graphics: {error}");
                }
            }
            // The document's offscreen canvases are gone with it: no paint
            // will commit them again, so the graphics process drops their
            // layers and shared surfaces instead of holding them for the
            // process's lifetime.
            let canvas_ids: Vec<CanvasId> = self
                .canvas_registry
                .borrow_mut()
                .extract_if(|(owner_document_id, _), _| *owner_document_id == document_id)
                .map(|(_, canvas_id)| canvas_id)
                .collect();
            if !canvas_ids.is_empty()
                && let Some(graphics_sender) = &self.graphics_sender
            {
                for canvas_id in canvas_ids {
                    if let Err(error) =
                        graphics_sender.send(GraphicsCommand::UnregisterCanvas { canvas_id })
                    {
                        error!("failed to unregister canvas with graphics: {error}");
                    }
                }
            }
            // The document's media elements are gone with it, so their
            // paint ids and pipelines must go too: a surviving pipeline would
            // keep reporting (and composing) video frames for a document that
            // no longer exists.
            self.video_paint_registry
                .borrow_mut()
                .retain(|(owner_document_id, _), _| *owner_document_id != document_id);
            let media_pipelines = self
                .media_pipeline_registry
                .borrow_mut()
                .remove(&document_id)
                .unwrap_or_default();
            if let Some(graphics_sender) = &self.graphics_sender {
                for pipeline_id in media_pipelines {
                    if let Err(error) =
                        graphics_sender.send(GraphicsCommand::MediaDestroy { pipeline_id })
                    {
                        error!("failed to destroy a media pipeline with its document: {error}");
                    }
                }
            }
            drop(content_document);
        }
        #[cfg(all(boa_backend, feature = "wasm"))]
        {
            // Clean up any pending wasm requests for this document so that
            // worker results arriving after destruction are not misattributed,
            // and to avoid orphaned promise entries.
            // https://webassembly.github.io/spec/js-api/#asynchronously-compile-a-webassembly-module
            self.wasm
                .pending_requests
                .retain(|_request_id, doc_id| *doc_id != document_id);
            self.wasm.pending_modules.retain(|request_id, _module| {
                !self.wasm.pending_requests.contains_key(request_id)
                    || self.wasm.pending_requests.get(request_id) != Some(&document_id)
            });
        }
        let mut local_state = self.local_state.borrow_mut();
        local_state
            .pending_handlers
            .retain(|_, pending_handler| match pending_handler {
                PendingNetworkHandler::Asset {
                    document_id: pending_document_id,
                    ..
                } => *pending_document_id != document_id,
                PendingNetworkHandler::Image {
                    document_id: pending_document_id,
                    ..
                }
                | PendingNetworkHandler::DeferredScript {
                    document_id: pending_document_id,
                    ..
                } => *pending_document_id != document_id,
            });
        drop(local_state);

        // Tear down the destroyed document's realm: prune callback records
        // whose creation realm has died (housekeeping — the captures are
        // cppgc edges, so the realm is collectable without it) and drain the
        // shared microtask queue. No collection is forced here: the dead
        // realm is reclaimed at the next natural V8 + cppgc collection.
        #[cfg(v8_backend)]
        self.realm_parent.prune_dead_realm_callbacks();
        if let Err(error) = self.realm_parent.perform_a_microtask_checkpoint() {
            log::debug!("microtask checkpoint during document teardown failed: {error:?}");
        }
        Ok(())
    }

    /// Navigation-commit hook: every cached WindowProxy (in every realm of
    /// this process) that targets a navigable whose document was just
    /// destroyed is re-pointed.  `replacement_window` is the new document's
    /// Window when the navigation stayed in this process, and `None` when
    /// the navigable's document was created in another content process (the
    /// WindowProxy becomes cross-content).
    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    fn sever_window_proxy_backings(
        &mut self,
        traversable_id: NavigableId,
        replacement_window: Option<(Window, JsObject)>,
    ) -> Result<(), String> {
        let backing = match replacement_window {
            Some((window, js_object)) => same_content_process_backing(window, js_object),
            None => WindowProxyBacking::CrossContentProcess,
        };
        let document_ids: Vec<DocumentId> = self.documents.keys().copied().collect();
        for document_id in document_ids {
            let Some(content_document) = self.documents.get_mut(&document_id) else {
                continue;
            };
            with_global_scope(
                &mut content_document.settings.realm_execution_context,
                |global_scope, ec| {
                    global_scope.set_window_proxy_backing(traversable_id, backing.clone(), ec);
                    Ok(())
                },
            )
            .map_err(|error| {
                format!("failed to sever window proxy backings: {}", error.display())
            })?;
        }
        Ok(())
    }

    /// Release every event listener and event handler callback held by the
    /// document's EventTargets (the Window, the Document, and every cached
    /// node wrapper). Called during document teardown: the callbacks are
    /// strong JS handles, and a listener whose bound function references its
    /// own platform wrapper would otherwise root the realm's objects and
    /// keep the whole context alive after the document is gone.
    fn clear_document_event_listeners(
        content_document: &mut ContentDocument,
    ) -> Result<(), String> {
        with_global_scope(content_document.settings.ec(), |global_scope, ec| {
            let window_value = crate::js::Types::value_from_object(ec.realm_global_object());
            let mut cleared = 0usize;
            let _ = try_with_event_target_mut(&window_value, ec, |target, ec| {
                cleared += target.clear_all_listeners_and_handlers(ec);
            });
            if let Some(document_object) = global_scope.document_object(ec) {
                let value = crate::js::Types::value_from_object(document_object);
                let _ = try_with_event_target_mut(&value, ec, |target, ec| {
                    cleared += target.clear_all_listeners_and_handlers(ec);
                });
            }
            for object in global_scope.cached_node_objects(ec) {
                let value = crate::js::Types::value_from_object(object);
                let _ = try_with_event_target_mut(&value, ec, |target, ec| {
                    cleared += target.clear_all_listeners_and_handlers(ec);
                });
            }
            let _ = cleared;
            Ok(())
        })
        .map_err(|error| format!("failed to clear document event listeners: {error:?}"))
    }

    fn dispatch_events(&mut self, events: Vec<DispatchEventEntry>) -> Result<(), String> {
        for DispatchEventEntry {
            document_id,
            event,
            prefetched_clipboard_text,
        } in events
        {
            // Store prefetched clipboard text before dispatching the event
            // so that `ShellProvider::get_clipboard_text` can return it
            // without a blocking IPC round-trip.
            self.set_clipboard_cache(prefetched_clipboard_text);

            let Some(document) = self.documents.get_mut(&document_id) else {
                continue;
            };

            // Continues <https://dom.spec.whatwg.org/#concept-event-fire> after the
            // user agent writes the serialized UI event batch to the content process.
            let event = deserialize_ui_event(&event)?;
            // Note: the event needs no mark here. A listener that runs mutates
            // the document through blitz's mutator, which reaches this
            // document's mutation hooks or the text-node data setter (both mark
            // a repaint); blitz requests its own repaints for the state changes
            // it makes while handling the event (a hover, a click), and an
            // `<img>` source swap is left to the presentation the image's
            // decode produces.
            // Only a request made while this event dispatches belongs to it: an
            // earlier event whose dispatch returned before the paste was taken
            // must not make this one paste.
            self.clipboard_request.set(false);
            dispatch_ui_event(
                Rc::clone(&document.document),
                &mut document.settings,
                document.viewport_offset_x,
                document.viewport_offset_y,
                event,
            )?;

            // blitz asked for the clipboard text while dispatching the event
            // (a paste keybinding): dispatch the paste it asks for now that the
            // event's dispatch has returned.
            if self.clipboard_request.replace(false) {
                let clipboard_text = self.clipboard_cache.borrow_mut().take();
                match clipboard_text {
                    Some(text) => {
                        dispatch_ui_event(
                            Rc::clone(&document.document),
                            &mut document.settings,
                            document.viewport_offset_x,
                            document.viewport_offset_y,
                            UiEvent::Paste(text),
                        )?;
                    }
                    None => error!("clipboard read requested but no prefetched text is available"),
                }
            }

            // The same script may have inserted, changed or removed an iframe.
            self.drain_dom_hook_steps();
            self.drain_detached_nodes();
        }

        Ok(())
    }

    /// The target-process half of the window post message steps (the
    /// substeps of step 8).  The user agent routed `request` to this event
    /// loop after the source content process ran steps 1–7.
    /// <https://html.spec.whatwg.org/#window-post-message-steps>
    fn dispatch_post_message(&mut self, request: PostMessageRequest) -> Result<(), String> {
        // Step 8.1: If the targetOrigin argument is not a single literal U+002A
        //           ASTERISK character (*) and targetWindow's associated
        //           Document's origin is not same origin with targetOrigin,
        //           then return.
        // Note: targetOrigin crosses the IPC boundary as a serialization, which
        // loses an opaque origin's identity (every opaque origin serializes as
        // "null"), so an opaque target is never same origin with it and the
        // message is dropped.
        let target_document_id = *self
            .active_documents_by_traversable
            .get(&request.target_navigable_id)
            .ok_or_else(|| {
                format!(
                    "postMessage: unknown target traversable {}",
                    request.target_navigable_id
                )
            })?;
        let target_origin = self
            .documents
            .get(&target_document_id)
            .map(|document| document.settings.origin.clone())
            .ok_or_else(|| format!("postMessage: unknown target document {target_document_id}"))?;
        if request.target_origin != "*"
            && (target_origin.is_opaque() || request.target_origin != target_origin.serialization())
        {
            return Ok(());
        }

        // The message handler may mutate the target document; the mutation
        // marks the document (see `evaluate_script`). Request a UI state update
        // from the UA so the target's render cycle is driven and it receives
        // UpdateTheRendering: the handler runs here
        // (in the target's content process) and mutates the document, but
        // without this note the UA never knows to re-render the navigable, so
        // a cross-origin iframe's change waits for an unrelated input event to
        // come through before it appears.
        self.note_ui_state_update(request.target_navigable_id);

        // Step 8.2: Let origin be incumbentSettings's origin.
        let origin = request.source_origin.clone();

        // Step 8.3: Let source be the WindowProxy object corresponding to
        //           incumbentSettings's global object (a Window object).
        // The WindowProxy is created in the target realm so its methods
        // (postMessage) run in a realm that can reach the user agent; when
        // the source navigable's document lives in this content process, the
        // WindowProxy is backed by the source Window.
        let source_window = self
            .active_documents_by_traversable
            .get(&request.source_navigable_id)
            .and_then(|document_id| self.documents.get(document_id))
            .and_then(|document| {
                let global_object = document
                    .settings
                    .realm_execution_context
                    .realm_global_object();
                document
                    .settings
                    .realm_execution_context
                    .with_object_any(&global_object)
                    .and_then(|data| data.downcast_ref::<Window>().cloned())
                    .map(|window| (window, global_object))
            });
        let source = {
            let ec = &mut self
                .documents
                .get_mut(&target_document_id)
                .ok_or_else(|| {
                    format!("postMessage: unknown target document {target_document_id}")
                })?
                .settings
                .realm_execution_context;
            crate::html::windowproxy::window_proxy_object(
                request.source_navigable_id,
                source_window,
                ec,
            )
            .map_err(|error| {
                ec.to_rust_string(error).unwrap_or_else(|_| {
                    String::from("postMessage: failed to create source WindowProxy")
                })
            })?
        };

        let document = self
            .documents
            .get_mut(&target_document_id)
            .ok_or_else(|| format!("postMessage: unknown target document {target_document_id}"))?;

        // Step 8.4: Let deserializeRecord be
        //           StructuredDeserializeWithTransfer(serializeWithTransferResult,
        //           targetRealm).
        // Note: The deserialization runs in the target window's realm (the
        // target document's execution context), so `targetRealm` is the
        // current realm; the targetRealm argument is unused by the
        // deserializer, which constructs objects in the current realm.
        let serialize_result = SerializeWithTransferResult {
            serialized: request.serialized,
            transfer_data_holders: request.transfer_data_holders,
        };
        let deserialize_outcome = {
            let ec = &mut document.settings.realm_execution_context;
            structured_deserialize_with_transfer(&serialize_result, &ec.value_undefined(), ec)
        };
        let deserialize_result = match deserialize_outcome {
            Ok(result) => result,
            Err(_) => {
                // If this throws an exception, catch it, fire an event named
                // messageerror at targetWindow, using MessageEvent, with its
                // origin initialized to origin and the source attribute
                // initialized to source, and then return.
                let data = {
                    let ec = &mut document.settings.realm_execution_context;
                    ec.value_null()
                };
                let message_event = build_message_event(
                    &mut document.settings,
                    "messageerror",
                    origin,
                    Some(source),
                    data,
                    Vec::new(),
                )?;
                fire_event_at_window(&mut document.settings, &message_event.event)?;
                return Ok(());
            }
        };

        // Step 8.5: Let messageClone be deserializeRecord.[[Deserialized]].
        let message_clone = deserialize_result.deserialized;

        // Step 8.6: Let newPorts be a new frozen array consisting of all
        //           MessagePort objects in deserializeRecord.[[TransferredValues]],
        //           if any, maintaining their relative order.
        let new_ports: Vec<JsObject> = deserialize_result
            .transferred_values
            .iter()
            .filter_map(crate::js::Types::value_as_object)
            .collect();

        // Step 8.7: Fire an event named message at targetWindow, using
        //           MessageEvent, with its origin initialized to origin, the
        //           source attribute initialized to source, the data attribute
        //           initialized to messageClone, and the ports attribute
        //           initialized to newPorts.
        let message_event = build_message_event(
            &mut document.settings,
            "message",
            origin,
            Some(source),
            message_clone,
            new_ports,
        )?;
        fire_event_at_window(&mut document.settings, &message_event.event)?;

        // The same script may have inserted, changed or removed an iframe.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();

        Ok(())
    }

    /// Find the document whose realm manages a port record.
    fn find_port_document(&mut self, port_id: PortId) -> Option<DocumentId> {
        let mut found = None;
        for (document_id, document) in self.documents.iter_mut() {
            let result = with_global_scope(document.settings.ec(), |global_scope, ec| {
                Ok(global_scope
                    .channel_messaging(ec)
                    .map(|messaging| messaging.has_port(port_id, ec))
                    .unwrap_or(false))
            });
            if matches!(result, Ok(true)) {
                found = Some(*document_id);
                break;
            }
        }
        found
    }

    /// The channel messaging of the first realm in this process, used to
    /// return tasks to the user agent's routing queue when the port is no
    /// longer managed by this event loop.
    fn any_channel_messaging(&mut self) -> Option<crate::html::ChannelMessaging> {
        let (_, document) = self.documents.iter_mut().next()?;
        let messaging = with_global_scope(document.settings.ec(), |global_scope, ec| {
            Ok(global_scope.channel_messaging(ec))
        })
        .ok()
        .flatten()?;
        Some(messaging)
    }

    /// Run a task queued on this event loop by the user agent's routing
    /// (`MessagePortExtraFG.tla`'s `RunTask`).  The task is appended to the
    /// port's queue or returned to the routing queue when the port left this
    /// event loop.  When the port is enabled, the message task (the substeps
    /// 7.1-7.7 of the message port post message steps) runs here, within the
    /// delivering task's slot: the message event fires without a further
    /// round-trip to request a task.
    fn handle_port_task(&mut self, port_id: PortId, task: PortTaskKind) -> Result<(), String> {
        let event_sender = self.event_sender.clone();
        let Some(document_id) = self.find_port_document(port_id) else {
            // The port is not owned by any document realm of this event
            // loop: it left the event loop (transferred away or closed)
            // before the routed task ran.  Return the task to the user
            // agent's routing queue, which re-routes it to the port's
            // current owner or drops it once the port is gone.
            // Note: A port owned by one of this process's dedicated worker
            // agents never reaches this handler: the user agent addresses
            // the task to the worker agent's own event loop, and the
            // command handling forwards it directly to that agent (see
            // `Command::PortTask`); there is no broadcast over the
            // cluster's worker agents.
            let messaging = self.any_channel_messaging().ok_or_else(|| {
                format!("port task: no realm to return the task for port {port_id}")
            })?;
            messaging
                .return_task_to_ua(port_id, task, &event_sender, &mut self.realm_parent)
                .map_err(|error| format!("port task return failed: {error}"))?;
            return Ok(());
        };
        let content_document = self
            .documents
            .get_mut(&document_id)
            .ok_or_else(|| format!("port task: unknown document {document_id}"))?;
        let fire = with_global_scope(content_document.settings.ec(), |global_scope, ec| {
            let Some(messaging) = global_scope.channel_messaging(ec) else {
                return Ok(false);
            };
            messaging
                .handle_port_task(port_id, task, &event_sender, ec)
                .map_err(|error| ec.new_type_error(&format!("port task: {error}")))
        })
        .map_err(|error| format!("port task failed: {}", error.display()))?;
        if fire {
            // The delivery task runs the message task itself (the message
            // event fires within this task's slot).
            self.handle_run_port_message_task(port_id)?;
        }
        Ok(())
    }

    /// Fire one queued message event on a port (the message task of the
    /// message port post message steps).
    fn handle_run_port_message_task(&mut self, port_id: PortId) -> Result<(), String> {
        let Some(document_id) = self.find_port_document(port_id) else {
            return Ok(());
        };
        let time_millis = self
            .documents
            .get(&document_id)
            .map(|document| document.settings.current_time_millis())
            .unwrap_or(0.0);
        let content_document = self
            .documents
            .get_mut(&document_id)
            .ok_or_else(|| format!("port message task: unknown document {document_id}"))?;
        with_global_scope(content_document.settings.ec(), |global_scope, ec| {
            let Some(messaging) = global_scope.channel_messaging(ec) else {
                return Ok(());
            };
            let Some(port) = messaging.port_object(port_id, ec) else {
                return Ok(());
            };
            port.run_message_task(time_millis, ec)
        })
        .map_err(|error| format!("port message task failed: {}", error.display()))?;

        // The message task's handler may have mutated the target document (which
        // marks the document itself; see `evaluate_script`). Request a UI state
        // update from the UA so the target's render cycle is driven, instead of
        // the change waiting for an unrelated input event to come through.
        let traversable_id = self
            .documents
            .get(&document_id)
            .map(|document| document.traversable_id);
        if let Some(traversable_id) = traversable_id {
            self.note_ui_state_update(traversable_id);
        }
        Ok(())
    }

    fn run_before_unload(
        &mut self,
        document_id: DocumentId,
        navigable_id: NavigableId,
        check_id: BeforeUnloadCheckId,
        navigation_id: NavigationId,
    ) -> Result<(), String> {
        let canceled = if let Some(document) = self.documents.get_mut(&document_id) {
            let time_millis = document.settings.current_time_millis();
            !crate::html::dispatch::steps_to_fire_beforeunload(
                &mut document.settings.realm_execution_context,
                "beforeunload",
                true,
                time_millis,
            )
            .map_err(|error| format!("steps_to_fire_beforeunload failed: {error:?}"))?
        } else {
            // Note: The user agent asked about a document this content process no longer
            // holds, so no document is left that could cancel the navigation. The trace still
            // records the navigable's outcome, which the user agent acts on.
            false
        };
        let outcome = if canceled { "Aborted" } else { "Approved" };
        info!(
            "[nav] beforeunload result document={} check={} navigable={} outcome={}",
            document_id, check_id, navigable_id, outcome
        );
        verification::tla_log!(
            self.tla_tracer,
            "StepsToFireBeforeUnload",
            navigable_id,
            navigation_id,
            outcome
        );
        self.event_sender
            .send(ContentEvent::BeforeUnloadCompleted(
                ipc_messages::content::BeforeUnloadResult {
                    document_id,
                    check_id,
                    canceled,
                },
            ))
            .map_err(|error| format!("failed to send beforeunload completion: {error}"))
    }

    /// The documents of this event loop for step 3.2 of
    /// <https://html.spec.whatwg.org/#update-the-rendering>: a document whose
    /// container document is in this process is listed after it, and sibling
    /// documents are listed in the tree order of their navigable containers.
    fn documents_for_update_the_rendering(&self) -> Vec<DocumentId> {
        let mut children_by_parent: HashMap<NavigableId, Vec<NavigableId>> = HashMap::new();
        let mut roots = Vec::new();
        for (&navigable_id, &document_id) in &self.active_documents_by_traversable {
            let Some(document) = self.documents.get(&document_id) else {
                continue;
            };
            match document.parent_traversable_id {
                Some(parent_traversable_id)
                    if self
                        .active_documents_by_traversable
                        .contains_key(&parent_traversable_id) =>
                {
                    children_by_parent
                        .entry(parent_traversable_id)
                        .or_default()
                        .push(navigable_id);
                }
                _ => roots.push(navigable_id),
            }
        }

        for (parent_traversable_id, children) in &mut children_by_parent {
            let Some(&parent_document_id) = self
                .active_documents_by_traversable
                .get(parent_traversable_id)
            else {
                continue;
            };
            let Some(parent_document) = self.documents.get(&parent_document_id) else {
                continue;
            };
            let container_order = {
                let document = parent_document.document.borrow();
                let mut node_positions = HashMap::new();
                let mut position = 0usize;
                document.visit(|node_id, _| {
                    node_positions.insert(node_id, position);
                    position += 1;
                });
                let mut container_order = HashMap::new();
                for (node_id, state) in &parent_document.navigable_container_states {
                    if let Some(child_navigable_id) = state.content_navigable {
                        container_order.insert(
                            child_navigable_id,
                            node_positions.get(node_id).copied().unwrap_or(usize::MAX),
                        );
                    }
                }
                container_order
            };
            children.sort_by_key(|child| container_order.get(child).copied().unwrap_or(usize::MAX));
        }

        roots.sort_by_key(|navigable_id| navigable_id.0.as_u128());
        let mut ordered = Vec::with_capacity(self.active_documents_by_traversable.len());
        let mut pending: Vec<NavigableId> = roots.into_iter().rev().collect();
        while let Some(navigable_id) = pending.pop() {
            let Some(&document_id) = self.active_documents_by_traversable.get(&navigable_id) else {
                continue;
            };
            ordered.push(document_id);
            if let Some(children) = children_by_parent.remove(&navigable_id) {
                pending.extend(children.into_iter().rev());
            }
        }
        ordered
    }

    /// <https://html.spec.whatwg.org/#update-the-rendering>
    fn update_the_rendering(
        &mut self,
        navigable_id: NavigableId,
        requested_document_id: DocumentId,
        frame_timestamp_epoch_ms: f64,
        cycle: u64,
    ) -> Result<(), String> {
        // Step 3.1: "Let frameTimestamp be eventLoop's last render opportunity time."
        // The user agent stamps the opportunity time on the browser-wide monotonic
        // clock when it notes the opportunity and passes it in the UpdateTheRendering
        // command; each document converts frameTimestamp to a duration from its own
        // time origin (HR Time "relative high resolution time") below.
        let frame_timestamp = frame_timestamp_epoch_ms;

        // Step 3.2: "Let docs be all fully active Document objects whose relevant
        // agent's event loop is eventLoop, sorted arbitrarily except that the
        // following conditions must be met:"
        // Note: The list is resolved from this process's active documents when the
        // task runs, so a navigation that committed in between does not leave the
        // task naming a replaced document — the spec's note on the queueing step
        // records that "the document associated with the task might become inactive
        // before the task is processed".
        let event_loop_documents = self.documents_for_update_the_rendering();
        // The user agent's cycle travels with the update so the frames this
        // pass paints carry it: graphics drops a frame whose cycle a newer one
        // superseded.
        for document_id in &event_loop_documents {
            if let Some(document) = self.documents.get_mut(document_id) {
                document.render_cycle = cycle;
            }
        }
        if let Some(&document_id) = self.active_documents_by_traversable.get(&navigable_id)
            && document_id != requested_document_id
        {
            info!(
                "[render-pipe] Content update-the-rendering named replaced document navigable={} document={} (command named {})",
                navigable_id, document_id, requested_document_id
            );
        }

        // This is where the update-the-rendering steps run: the rendering
        // opportunity arrives from the user agent as an UpdateTheRendering
        // command carrying the event loop's last render opportunity time.
        log_render_state_debug(format!(
            "process update-the-rendering navigable={} documents={:?}",
            navigable_id, event_loop_documents,
        ));
        let video_paint_registry = Rc::clone(&self.video_paint_registry);
        let canvas_registry = Rc::clone(&self.canvas_registry);
        let image_registry = Rc::clone(&self.image_registry);

        let mut rendering_documents = Vec::with_capacity(event_loop_documents.len());
        for document_id in &event_loop_documents {
            let Some(document) = self.documents.get_mut(document_id) else {
                continue;
            };

            let frame_timestamp_ms = frame_timestamp
                - epoch_millis(
                    self.epoch_anchor,
                    self.epoch_anchor_wall_ms,
                    document.settings.time_origin,
                );
            let animation_time = frame_timestamp_ms / 1000.0;

            // Step 3.4: "Unnecessary rendering: Remove from docs any Document
            // object doc for which all of the following are true:"
            // The conditions are inverted here into the paint decision: every
            // document of the event loop is processed (its animation frame
            // callbacks run and it gets a frame), and is repainted when
            // `needs_paint` (content changed something blitz does not model) or
            // when `last_scene` being absent forces the first paint so blitz has
            // a scene to reuse.
            //
            // A paint-dirty document needs the repaint whatever the resolve
            // pass reports: content changed something blitz does not model (a
            // stylesheet loaded, an embed site appeared). A restyle-dirty
            // document (blitz reported that a computed style may have changed,
            // e.g. a `:hover` state change or a DOM mutation a script made)
            // needs the resolve pass to find out, and is repainted only when
            // that pass reports a change — otherwise a pointer move that
            // re-targets `:hover` on a page with no `:hover` rule would
            // re-rasterize the layer for nothing. A document whose embed sites
            // changed while its scene did not is re-composed, not repainted.
            let paint_dirty = Rc::clone(&document.paint_dirty);
            let needs_restyle = paint_dirty.needs_restyle();
            let needs_composition = paint_dirty.needs_composition();
            let (must_paint, is_animating) = {
                let document_guard = document.document.borrow();
                (
                    paint_dirty.needs_paint()
                        // A fresh document has never painted; fail open so the first
                        // frame always runs blitz and populates the cache.
                        || document.last_scene.is_none(),
                    document_guard.is_animating(),
                )
            };
            // Blitz reports CSS animation damage only when the resolve pass
            // runs; it does not request a redraw per animation tick. An
            // animating document therefore still resolves, while `must_paint`
            // stays false so a video-driven cycle reuses the scene unless the
            // pass reports a change.
            let needs_resolve = must_paint || needs_restyle || is_animating;
            rendering_documents.push(RenderingDocument {
                document_id: *document_id,
                frame_timestamp_ms,
                animation_time,
                must_paint,
                needs_resolve,
                should_paint: must_paint,
                needs_composition,
                has_pending_animation_frame_callbacks: false,
            });
        }

        // Step 3.14: "For each doc of docs, run the animation frame callbacks
        // for doc, passing in the relative high resolution time given
        // frameTimestamp and doc's relevant global object as the timestamp."
        // Note: the paint decision above was made before the callbacks ran, so
        // a mutation a callback makes is honored here. A callback that changes
        // only an embed site (`<img>` source) marks no paint, so the document
        // is re-composed and its own layer keeps the surface it already shows.
        for rendering_document in &mut rendering_documents {
            let Some(document) = self.documents.get_mut(&rendering_document.document_id) else {
                continue;
            };
            document
                .settings
                .run_animation_frame_callbacks(rendering_document.frame_timestamp_ms)?;
            if document.paint_dirty.needs_paint() && !rendering_document.must_paint {
                rendering_document.must_paint = true;
                rendering_document.needs_resolve = true;
                rendering_document.should_paint = true;
            }
            rendering_document.has_pending_animation_frame_callbacks =
                document.settings.has_pending_animation_frame_callbacks();
        }

        // Step 3.16.2.1: "Recalculate styles and update layout for doc."
        // `resolve` advances style, layout, and resource-driven document updates.
        for rendering_document in &mut rendering_documents {
            if !rendering_document.needs_resolve {
                continue;
            }
            let Some(document) = self.documents.get_mut(&rendering_document.document_id) else {
                continue;
            };
            let mut document_guard = document.document.borrow_mut();
            let rendering_changed = document_guard.resolve(rendering_document.animation_time);
            rendering_document.should_paint = rendering_document.must_paint || rendering_changed;
        }

        // Step 3.22: "For each doc of docs, update the rendering or user
        // interface of doc and its node navigable to reflect the current state."
        // The image registry is borrowed only here: the animation frame
        // callbacks above may run script that mutates an `<img>` (`obtain_images`
        // borrows the same registry).
        let image_registry_guard = image_registry.borrow_mut();
        let mut paint_frames = Vec::with_capacity(rendering_documents.len());
        for rendering_document in &rendering_documents {
            let document_id = rendering_document.document_id;
            let Some(document) = self.documents.get_mut(&document_id) else {
                continue;
            };
            // The callbacks have run. Animating means the document's own
            // content animates — blitz is animating (CSS
            // animations/transitions, scroll animations) or a script holds a
            // pending animation frame callback. Graphics forwards this to the
            // UA, which keeps noting UI state updates to drive animation.
            //
            // A playing video does not make the document animating: its frames
            // are decoded by the graphics process, which composes the video's
            // own layer as they arrive (graphics/README.md, "Video frames drive
            // their own composition"). Reporting a video here would put the
            // document through a full update-the-rendering cycle per video
            // frame, for a frame whose document layer is unchanged.
            let document_is_animating = {
                let document_guard = document.document.borrow();
                document_guard.is_animating()
            };
            let document_animates =
                document_is_animating || rendering_document.has_pending_animation_frame_callbacks;
            let navigable_id = document.traversable_id;
            let frame = if !rendering_document.should_paint {
                // Clean render: reuse the last recorded scene, with no paint
                // recording and no font re-send. A resolve pass that ran
                // reported no change, and the frame is marked unchanged, so the
                // graphics process keeps this frame's layer clean. The render
                // cycle still completes, so a new video frame is composed
                // against the unchanged content layer.
                //
                // A document whose embed sites changed while its scene did not
                // (an `<img>` layer switched to a newly decoded image) rebuilds
                // its composition instead of reusing the stored one: the
                // graphics process recomputes every embed site's placement from
                // the composition on each compose walk and presents the layers
                // that changed, so the page's own layer keeps the surface it
                // already shows.
                let recompose = rendering_document.needs_composition;
                if recompose {
                    info!(
                        "[render-pipe] Content compose only navigable={} document={} (reusing the last scene)",
                        navigable_id, document_id
                    );
                } else {
                    info!(
                        "[render-pipe] Content clean render navigable={} document={} (reusing the last scene)",
                        navigable_id, document_id
                    );
                }
                let recorded_scene = document.last_scene.clone().ok_or_else(|| {
                    format!(
                        "content render: no cached scene for clean cycle document={document_id}"
                    )
                })?;
                let (paint_frame, shmem_data, rebuilt_composition) = {
                    let document_guard = document.document.borrow();
                    let viewport = document_guard.viewport().clone();
                    let (width, height) = viewport.window_size;
                    let composition = if recompose {
                        Self::build_frame_composition_metadata(
                            document_id,
                            navigable_id,
                            &document_guard,
                            &document.navigable_container_states,
                            viewport.scale_f64(),
                            &mut video_paint_registry.borrow_mut(),
                            &canvas_registry.borrow(),
                            &image_registry_guard,
                        )
                    } else {
                        document.last_composition.clone().ok_or_else(|| {
                            format!("content render: no cached composition for clean cycle document={document_id}")
                        })?
                    };
                    let animating = document_animates;
                    // Re-send the recorded scene without font data: the fonts are
                    // already registered on the graphics side, and re-sending them
                    // would reuse stale shared-memory keys.
                    let scene = PreparedScene {
                        scene: recorded_scene,
                        registered_fonts: Vec::new(),
                        font_shmem: HashMap::new(),
                    };
                    let mut next_shmem_key = 0usize;
                    let render_cycle: u64 = document.render_cycle;
                    let (mut paint_frame, shmem_data) = PaintFrame::new(
                        WebviewId(navigable_id),
                        document.frame_id,
                        width,
                        height,
                        composition.clone(),
                        scene,
                        &mut next_shmem_key,
                        animating,
                        render_cycle,
                    )?;
                    // The scene is the one this document recorded last time, so the
                    // graphics process keeps the frame's layer clean.
                    paint_frame.scene_unchanged = true;
                    (paint_frame, shmem_data, recompose.then_some(composition))
                };
                if let Some(composition) = rebuilt_composition {
                    document.last_composition = Some(composition);
                }
                (paint_frame, shmem_data)
            } else {
                info!(
                    "[render-pipe] Content render navigable={} document={} iframes={} video_registry_entries={}",
                    navigable_id,
                    document_id,
                    document.navigable_container_states.len(),
                    video_paint_registry.borrow().len()
                );
                let (paint_frame, shmem_data, recorded_scene, composition) = {
                    let document_guard = document.document.borrow();
                    let viewport = document_guard.viewport().clone();
                    let (width, height) = viewport.window_size;
                    let mut scene = RenderScene::new();
                    let composition = Self::build_frame_composition_metadata(
                        document_id,
                        navigable_id,
                        &document_guard,
                        &document.navigable_container_states,
                        viewport.scale_f64(),
                        &mut video_paint_registry.borrow_mut(),
                        &canvas_registry.borrow(),
                        &image_registry_guard,
                    );

                    paint_scene(
                        &mut scene,
                        &document_guard,
                        viewport.scale_f64(),
                        width,
                        height,
                        0,
                        0,
                    );
                    let mut next_shmem_key = 0usize;
                    // The graphics compositor that registers these fonts is
                    // the painting document's top-level webview, which is what
                    // its font identifiers are scoped by.
                    let painting_webview = WebviewId(document.top_level_traversable_id);
                    let prepared = self.font_sender.prepare_scene(
                        self.font_namespace,
                        painting_webview,
                        scene,
                        &mut next_shmem_key,
                    );

                    log_render_state_debug(format!(
                        "emit paint navigable={} document={} size=({}, {})",
                        navigable_id, document_id, width, height,
                    ));
                    let has_video = video_paint_registry
                        .borrow()
                        .keys()
                        .any(|(doc_id, _)| *doc_id == document_id);
                    let animating = document_animates;
                    info!(
                        "[render-pipe] Content paint_frame ready navigable={} frame={} size=({},{}) has_video={} animating={} embed_sites={}",
                        navigable_id,
                        document.frame_id.0,
                        width,
                        height,
                        has_video,
                        animating,
                        composition.embed_sites.len()
                    );
                    let recorded_scene = prepared.scene.clone();
                    let render_cycle: u64 = document.render_cycle;
                    let (paint_frame, shmem_data) = PaintFrame::new(
                        WebviewId(navigable_id),
                        document.frame_id,
                        width,
                        height,
                        composition.clone(),
                        prepared,
                        &mut next_shmem_key,
                        animating,
                        render_cycle,
                    )?;
                    (paint_frame, shmem_data, recorded_scene, composition)
                };
                document.last_scene = Some(recorded_scene);
                document.last_composition = Some(composition);
                (paint_frame, shmem_data)
            };
            document.paint_dirty.clear();
            // The render this note asked for has happened; a later change to the
            // document notes the user agent again.
            document.ui_state_update_noted.set(false);
            paint_frames.push(frame);
        }

        if self
            .active_documents_by_traversable
            .contains_key(&navigable_id)
        {
            verification::tla_log!(
                self.tla_tracer,
                -> "RenderingOpportunity",
                "UpdateTheRendering",
                navigable_id
            );
        }

        // Send the PaintFrames directly to the graphics process for composition.
        if let Some(graphics_sender) = &self.graphics_sender {
            for (paint_frame, shmem_map) in paint_frames {
                let command = ipc_messages::graphics::GraphicsCommand::PaintFrame {
                    frame: paint_frame.clone(),
                };
                if let Err(error) = graphics_sender.send_with_shmem_map(command, shmem_map.clone())
                {
                    error!("failed to send paint frame to graphics process: {error}");
                }
            }
        }

        Ok(())
    }

    fn node_absolute_border_origin(
        document: &BaseDocument,
        node_id: NodeId,
        scale: f64,
    ) -> Option<(f64, f64)> {
        let mut x = -document.viewport_scroll().x * scale;
        let mut y = -document.viewport_scroll().y * scale;
        let mut current = Some(node_id);
        while let Some(id) = current {
            let node = document.get_node(id)?;
            x += (f64::from(node.final_layout().location.x) - node.scroll_offset().x) * scale;
            y += (f64::from(node.final_layout().location.y) - node.scroll_offset().y) * scale;
            current = node.parent;
        }
        Some((x, y))
    }

    fn content_box_for_node(
        document: &BaseDocument,
        node_id: NodeId,
        scale: f64,
    ) -> Option<(f64, f64, f64, f64)> {
        let node = document.get_node(node_id)?;
        let layout = node.final_layout();
        let edge = layout.padding + layout.border;
        debug!(
            "[layout] node {:?} layout size=({}, {}) padding+border=({},{},{},{}) scroll=({},{})",
            node_id,
            layout.size.width,
            layout.size.height,
            edge.left,
            edge.right,
            edge.top,
            edge.bottom,
            node.scroll_offset().x,
            node.scroll_offset().y
        );
        let (border_x, border_y) = Self::node_absolute_border_origin(document, node_id, scale)?;
        let x = border_x + f64::from(edge.left) * scale;
        let y = border_y + f64::from(edge.top) * scale;
        let width = (f64::from(layout.size.width) - f64::from(edge.left + edge.right)) * scale;
        let height = (f64::from(layout.size.height) - f64::from(edge.top + edge.bottom)) * scale;
        if width <= 0.0 || height <= 0.0 {
            debug!(
                "[layout] node {:?} skipped: computed size ({:.1},{:.1})",
                node_id, width, height
            );
            return None;
        }
        Some((x, y, width, height))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_frame_composition_metadata(
        document_id: DocumentId,
        navigable_id: NavigableId,
        document: &BaseDocument,
        container_states: &HashMap<NodeId, NavigableContainerState>,
        scale: f64,
        video_paint_registry: &mut HashMap<(DocumentId, NodeId), VideoPaintId>,
        canvas_registry: &HashMap<(DocumentId, NodeId), CanvasId>,
        image_registry: &ImageRegistry,
    ) -> FrameCompositionMetadata {
        let mut iframe_node_ids = container_states
            .iter()
            .map(|(iframe_node_id, state)| (*iframe_node_id, state))
            .collect::<Vec<_>>();
        iframe_node_ids.sort_by_key(|(iframe_node_id, _)| *iframe_node_id);

        // Collect video node ids by scanning the document tree for <video> elements.
        let mut video_node_ids = Vec::new();
        document.visit(|node_id, node| {
            if let Some(element_data) = node.element_data()
                && element_data.name.local == local_name!("video")
            {
                video_node_ids.push(node_id);
            }
        });

        // Collect image node ids by scanning the document tree for <img> elements.
        let mut image_node_ids = Vec::new();
        document.visit(|node_id, node| {
            if let Some(element_data) = node.element_data()
                && element_data.name.local == local_name!("img")
            {
                image_node_ids.push(node_id);
            }
        });

        // Build iframe embed sites.
        let iframe_count = iframe_node_ids.len();
        let video_count = video_node_ids.len();
        let mut embed_sites = Vec::with_capacity(iframe_count + video_count);

        let viewport_scroll = document.viewport_scroll();
        for (paint_order, (iframe_node_id, state)) in iframe_node_ids.into_iter().enumerate() {
            let (x, y, width, height) =
                match Self::content_box_for_node(document, iframe_node_id, scale) {
                    Some(box_) => box_,
                    None => continue,
                };
            debug!(
                "[layout] iframe node {} embed site: pos=({:.0},{:.0}) size=({:.0},{:.0}) viewport_scroll=({:.0},{:.0})",
                iframe_node_id, x, y, width, height, viewport_scroll.x, viewport_scroll.y
            );
            let clip_svg_path = format!("M0,0 L{width},0 L{width},{height} L0,{height} Z");
            embed_sites.push(EmbedSite::Frame(IframeEmbedSite {
                embed_site_id: EmbedSiteId(iframe_node_id.as_u64().wrapping_add(1)),
                child_frame_id: state.content_frame_id,
                background_policy: EmbedBackgroundPolicy::OpaqueWhite,
                clip_svg_path,
                layout: EmbedLayout {
                    z_index: 0,
                    paint_order: paint_order as u32,
                    transform: [1.0, 0.0, 0.0, 1.0, x, y],
                    clip_bounds: [x, y, x + width, y + height],
                },
            }));
        }

        // Build video embed sites.
        for (paint_offset, video_node_id) in video_node_ids.into_iter().enumerate() {
            let (x, y, width, height) = match Self::content_box_for_node(
                document,
                video_node_id,
                scale,
            ) {
                Some(box_) => box_,
                None => {
                    // Fallback: video element has 0x0 layout size (blitz doesn't natively
                    // size video elements). Compute position only and use a default size.
                    let fallback_w = 300.0 * scale;
                    let fallback_h = 150.0 * scale;
                    if let Some((bx, by)) =
                        Self::node_absolute_border_origin(document, video_node_id, scale)
                    {
                        debug!(
                            "[layout] video node {} fallback position=({:.0},{:.0}) size=({:.0},{:.0})",
                            video_node_id, bx, by, fallback_w, fallback_h
                        );
                        (bx, by, fallback_w, fallback_h)
                    } else {
                        debug!("[layout] video node {} skipped: no position", video_node_id);
                        continue;
                    }
                }
            };
            debug!(
                "[layout] video node {} embed site: pos=({:.0},{:.0}) size=({:.0},{:.0}) viewport_scroll=({:.0},{:.0})",
                video_node_id, x, y, width, height, viewport_scroll.x, viewport_scroll.y
            );
            // Read border-radius from the element's computed style. This defaults to a
            // small rounded radius if available, otherwise 0 (rect clip). For simplicity,
            // we read from the style attribute — a full computed style lookup would be
            // more accurate but the border radius is typically small.
            let clip_radius = document
                .get_node(video_node_id)
                .and_then(|n| n.element_data())
                .and_then(|el| el.attr(local_name!("style")))
                .and_then(|style_str| {
                    // Look for border-radius in inline style: "border-radius: Npx" or "border-radius: Nrem"
                    let s = style_str.to_lowercase();
                    s.split(';')
                        .find(|part| part.trim().starts_with("border-radius"))
                        .and_then(|part| {
                            let val = part.split(':').nth(1)?.trim();
                            if val.ends_with("px") {
                                val.trim_end_matches("px")
                                    .parse::<f64>()
                                    .ok()
                                    .map(|v| v * scale)
                            } else if val.ends_with("rem") {
                                // rem is relative to root font-size (typically 16px)
                                val.trim_end_matches("rem")
                                    .parse::<f64>()
                                    .ok()
                                    .map(|v| v * 16.0 * scale)
                            } else {
                                None
                            }
                        })
                })
                .unwrap_or(0.0);

            let paint_id = video_paint_registry
                .entry((document_id, video_node_id))
                .or_default();

            let (object_fit, object_position) = document
                .get_node(video_node_id)
                .and_then(|node| node.primary_styles())
                .map(|style| {
                    let position_style = style.get_position();
                    (
                        video_object_fit(position_style.object_fit),
                        video_object_position(&position_style.object_position, scale),
                    )
                })
                .unwrap_or((
                    VideoObjectFit::Contain,
                    VideoObjectPosition {
                        horizontal: VideoObjectPositionComponent::Percentage(0.5),
                        vertical: VideoObjectPositionComponent::Percentage(0.5),
                    },
                ));

            embed_sites.push(EmbedSite::Video(VideoEmbedData {
                paint_id: *paint_id,
                layout: EmbedLayout {
                    z_index: 0,
                    paint_order: (iframe_count + paint_offset) as u32,
                    transform: [1.0, 0.0, 0.0, 1.0, x, y],
                    clip_bounds: [x, y, x + width, y + height],
                },
                clip_radius,
                object_fit,
                object_position,
                device_scale_factor: scale,
            }));
        }

        // Build canvas embed sites: every canvas element whose node has been
        // registered by `transferControlToOffscreen` becomes an embed site the
        // graphics process fills from the OffscreenCanvas's committed scenes.
        let mut canvas_entries = canvas_registry
            .iter()
            .filter(|((registry_document_id, _), _)| *registry_document_id == document_id)
            .collect::<Vec<_>>();
        canvas_entries.sort_by_key(|((_, canvas_node_id), _)| *canvas_node_id);
        let canvas_count = canvas_entries.len();
        for (canvas_offset, ((_, canvas_node_id), canvas_id)) in
            canvas_entries.into_iter().enumerate()
        {
            let Some((x, y, width, height)) = Self::canvas_box(document, *canvas_node_id, scale)
            else {
                debug!("[layout] canvas node {canvas_node_id} skipped: no box");
                continue;
            };
            let clip_svg_path = format!("M0,0 L{width},0 L{width},{height} L0,{height} Z");
            embed_sites.push(EmbedSite::Canvas(CanvasEmbedSite {
                embed_site_id: EmbedSiteId(canvas_node_id.as_u64().wrapping_add(1)),
                canvas_id: *canvas_id,
                background_policy: EmbedBackgroundPolicy::Transparent,
                clip_svg_path,
                layout: EmbedLayout {
                    z_index: 0,
                    paint_order: (iframe_count + video_count + canvas_offset) as u32,
                    transform: [1.0, 0.0, 0.0, 1.0, x, y],
                    clip_bounds: [x, y, x + width, y + height],
                },
            }));
        }

        // Build image embed sites: every <img> element whose current request
        // is available becomes its own compositing layer, drawing a shared
        // decoded image registered once with the graphics process.
        for (image_offset, image_node_id) in image_node_ids.into_iter().enumerate() {
            let Some((x, y, width, height)) =
                Self::content_box_for_node(document, image_node_id, scale)
            else {
                continue;
            };
            let element =
                images_processing_model::image_element(image_registry, document_id, image_node_id);
            if !images_processing_model::is_available(&element) {
                continue;
            }
            let Some(image_id) = images_processing_model::current_image_id(&element) else {
                continue;
            };
            let clip_svg_path = format!("M0,0 L{width},0 L{width},{height} L0,{height} Z");
            embed_sites.push(EmbedSite::Image(ImageEmbedData {
                embed_site_id: EmbedSiteId(image_node_id.as_u64().wrapping_add(1)),
                paint_id: ImagePaintId::for_node(navigable_id, image_node_id.as_u64()),
                image_id,
                background_policy: EmbedBackgroundPolicy::Transparent,
                clip_svg_path,
                clip_radius: 0.0,
                layout: EmbedLayout {
                    z_index: 0,
                    paint_order: (iframe_count + video_count + canvas_count + image_offset) as u32,
                    transform: [1.0, 0.0, 0.0, 1.0, x, y],
                    clip_bounds: [x, y, x + width, y + height],
                },
            }));
        }

        FrameCompositionMetadata { embed_sites }
    }

    fn canvas_box(
        document: &BaseDocument,
        node_id: NodeId,
        scale: f64,
    ) -> Option<(f64, f64, f64, f64)> {
        if let Some(box_) = Self::content_box_for_node(document, node_id, scale) {
            return Some(box_);
        }
        let node = document.get_node(node_id)?;
        let element = node.element_data()?;
        let width = element
            .attr(local_name!("width"))
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(300.0)
            * scale;
        let height = element
            .attr(local_name!("height"))
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(150.0)
            * scale;
        let (x, y) = Self::node_absolute_border_origin(document, node_id, scale)?;
        Some((x, y, width, height))
    }

    fn complete_asset_fetch(
        &mut self,
        document_id: DocumentId,
        request: AssetRequest,
        response_url: &str,
        body: &[u8],
    ) -> Result<(), String> {
        let Some(traversable_id) = self
            .documents
            .get(&document_id)
            .map(|content_document| content_document.traversable_id)
        else {
            error!("[content] complete_asset_fetch: document {document_id} not found");
            return Ok(());
        };
        let Some(document) = self
            .documents
            .get(&document_id)
            .map(|content_document| Rc::clone(&content_document.document))
        else {
            error!("[content] complete_asset_fetch: document {document_id} not found");
            return Ok(());
        };
        let installed = install_resource(&mut document.borrow_mut(), &request, response_url, body);
        match &request {
            AssetRequest::Stylesheet {
                node_id,
                request_id,
                ..
            } => self.process_the_linked_stylesheet_resource(
                document_id,
                *node_id,
                *request_id,
                installed.is_ok(),
            )?,
            _ => installed?,
        }
        self.mark_document_dirty(document_id);
        self.note_ui_state_update(traversable_id);
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#link-type-stylesheet>
    fn process_the_linked_stylesheet_resource(
        &mut self,
        document_id: DocumentId,
        node_id: NodeId,
        request_id: Option<usize>,
        success: bool,
    ) -> Result<(), String> {
        // Step 1: If the resource's Content-Type metadata is not text/css, then
        // set success to false.
        // Note: The fetched response's Content-Type metadata is not tracked; a
        // body that is not UTF-8 is reported as a failed install by
        // `install_resource`.
        // Step 2: If el no longer creates an external resource link that
        // contributes to the styling processing model, or if, since the
        // resource in question was fetched, it has become appropriate to fetch it
        // again:
        // Note: Not modeled: a sheet whose element was changed or removed while
        // its fetch was in flight still installs its response.
        // Step 3: If el has an associated CSS style sheet, remove the CSS style
        // sheet.
        // Note: `install_resource` installs the sheet and blitz replaces the
        // element's previous sheet with it.
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let time_millis = content_document.settings.current_time_millis();
        let ec = &mut content_document.settings.realm_execution_context;
        let element_object = resolve_element_object(node_id, ec)
            .map_err(|error| format!("failed to resolve the link element: {error:?}"))?;
        let Some(event_target) = event_target_from_js_object(ec, &element_object) else {
            return Err(String::from("the link element is not an EventTarget"));
        };
        if success {
            // Step 4: If success is true:
            // Step 4.2: Fire an event named load at el.
            fire_event(ec, &event_target, "load", false, time_millis, None)
                .map_err(|error| format!("failed to fire the link load event: {error:?}"))?;
        } else {
            // Step 5: Otherwise, fire an event named error at el.
            fire_event(ec, &event_target, "error", false, time_millis, None)
                .map_err(|error| format!("failed to fire the link error event: {error:?}"))?;
        }
        // Step 6: If el contributes a script-blocking style sheet:
        // Step 6.1: Assert: el's node document's script-blocking style sheet set
        // contains el.
        // Step 6.2: Remove el from its node document's script-blocking style
        // sheet set.
        // Note: Step 6.2 and the load event delay the sheet holds are released
        // together by `settle_script_blocking_style_sheet`; a sheet linked from
        // the document body holds no request id and neither applies.
        // Step 7: Unblock rendering on el.
        // Note: Render blocking is blitz's own bookkeeping, not modeled here.
        if let Some(request_id) = request_id {
            self.settle_script_blocking_style_sheet(document_id, request_id);
        }
        Ok(())
    }

    fn fail_asset_fetch(
        &mut self,
        document_id: DocumentId,
        request: AssetRequest,
    ) -> Result<(), String> {
        let traversable_id = self
            .documents
            .get(&document_id)
            .map(|content_document| content_document.traversable_id);
        match request {
            AssetRequest::Stylesheet {
                node_id,
                request_id,
                ..
            } => {
                if let Some(request_id) = request_id
                    && let Some(content_document) = self.documents.get(&document_id)
                {
                    content_document
                        .document
                        .borrow_mut()
                        .cancel_pending_resource(request_id);
                }
                self.process_the_linked_stylesheet_resource(
                    document_id,
                    node_id,
                    request_id,
                    false,
                )?;
            }
            AssetRequest::StylesheetImport { .. } => {
                // A stylesheet that failed to load is not retried; the
                // document load continues without it.
            }
            AssetRequest::Font { .. } | AssetRequest::DecodedImage { .. } => {}
        }
        self.mark_document_dirty(document_id);
        if let Some(traversable_id) = traversable_id {
            self.note_ui_state_update(traversable_id);
        }
        Ok(())
    }

    /// A script-blocking style sheet's fetch settled, whether it loaded or
    /// failed: it leaves the document's set, releases its load event delay, and
    /// the document's spins are notified of both changes.
    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    fn settle_script_blocking_style_sheet(&mut self, document_id: DocumentId, request_id: usize) {
        let holder = LoadEventDelayHolder::StyleSheet { request_id };
        let Some(content_document) = self.documents.get(&document_id) else {
            return;
        };
        let released = content_document
            .load_state
            .borrow_mut()
            .settle_script_blocking_style_sheet(holder);
        self.notify_spins(SpinEvent::StyleSheetSettled { document_id });
        if released {
            self.notify_spins(SpinEvent::LoadEventDelayReleased { document_id });
        }
    }

    /// The image fetch's `processResponse` of step 27 of
    /// <https://html.spec.whatwg.org/#update-the-image-data> (and of steps
    /// 17.5.1-17.5.3 of
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>): ship
    /// the body to the graphics process, the only decoder, and record what the
    /// step needs once it reports.
    fn process_image_fetch_response(
        &mut self,
        document_id: DocumentId,
        navigable_id: NavigableId,
        element_id: ImageElementId,
        handler_id: DocumentFetchId,
        body: &[u8],
    ) -> Result<(), String> {
        // The graphics process is the only decoder: this process never sees
        // the image's dimensions or format itself, so step 27 runs when the
        // decoder reports back (`complete_image_decode`). Ship the bytes now.
        let image_id = {
            let registry = self.image_registry.borrow();
            images_processing_model::request_image_id(&registry, element_id, handler_id)
        };
        let Some(image_id) = image_id else {
            // A response for a request the processing model already aborted:
            // there is nothing to register, and step 27 fails it.
            let providers = self
                .documents
                .get(&document_id)
                .and_then(|content_document| content_document.providers.clone());
            let Some(providers) = providers else {
                return Ok(());
            };
            let outcome = {
                let mut registry = self.image_registry.borrow_mut();
                images_processing_model::process_image_fetch_response(
                    &mut registry,
                    providers.as_ref(),
                    element_id,
                    handler_id,
                    None,
                )
            };
            if let ImageFetchOutcome::ImageAvailable(aborted_id) = outcome {
                // The model cannot make an aborted request available; log the
                // identity it produced so a regression is visible.
                error!("an aborted image request became available as {aborted_id:?}");
            }
            self.settle_image_decodes(element_id);
            return Ok(());
        };
        self.pending_image_decodes.insert(
            image_id.clone(),
            PendingImageDecode {
                document_id,
                navigable_id,
                element_id,
                handler_id,
            },
        );
        // Track the registration from the moment the bytes leave: a document
        // destroyed before the decode report arrives releases the surface with
        // its other registered images.
        self.registered_images_by_document
            .entry(document_id)
            .or_default()
            .insert(image_id.clone());
        let encoded = Arc::new(body.to_vec());
        self.register_image_with_graphics(navigable_id, image_id, encoded)
    }

    /// The second half of the image fetch's `processResponse` of step 27 of
    /// <https://html.spec.whatwg.org/#update-the-image-data> (and of steps
    /// 17.5.1-17.5.3 of
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>), which
    /// waits for the graphics process to decode the body: runs the model's
    /// response step with the decoder's report and settles the `decode()`
    /// promises waiting on it.
    ///
    /// `report` is the decoder's report; `None` means the bytes were never
    /// decoded into an image, which takes step 27's "not in a supported file
    /// format" branch.
    fn complete_image_decode(
        &mut self,
        image_id: &ImageIdentifier,
        report: Option<DecodedImage>,
    ) -> Result<(), String> {
        let Some(pending) = self.pending_image_decodes.remove(image_id) else {
            // A report for a fetch this process no longer tracks (its document
            // was destroyed, or the response was already completed).
            return Ok(());
        };
        let providers = self
            .documents
            .get(&pending.document_id)
            .and_then(|content_document| content_document.providers.clone());
        let Some(providers) = providers else {
            self.unregister_image(pending.navigable_id, image_id);
            return Ok(());
        };
        // Note: the net process delivers the whole response body in one
        // message, so this is step 27's last networking task; fetch does not
        // stream chunks yet, so the per-chunk presentation updates of the
        // earlier networking tasks are not modeled.
        let dimensions = report
            .filter(|report| is_supported_image_format(report.format))
            .map(|report| (report.width, report.height));
        let outcome = {
            let mut registry = self.image_registry.borrow_mut();
            images_processing_model::process_image_fetch_response(
                &mut registry,
                providers.as_ref(),
                pending.element_id,
                pending.handler_id,
                dimensions,
            )
        };
        let decoded = match outcome {
            ImageFetchOutcome::ImageAvailable(available_id) => {
                self.registered_images_by_document
                    .entry(pending.document_id)
                    .or_default()
                    .insert(available_id.clone());
                if &available_id != image_id {
                    // The registration belongs to `image_id`; an identity the
                    // model settled instead would leave it unreachable.
                    self.unregister_image(pending.navigable_id, image_id);
                    self.registered_images_by_document
                        .entry(pending.document_id)
                        .or_default()
                        .remove(image_id);
                }
                true
            }
            ImageFetchOutcome::Failed => {
                // The decoder produced a surface for a format this process does
                // not accept, or the request failed after the bytes were
                // shipped: drop it instead of holding it for the webview's
                // lifetime.
                self.unregister_image(pending.navigable_id, image_id);
                self.registered_images_by_document
                    .entry(pending.document_id)
                    .or_default()
                    .remove(image_id);
                false
            }
        };
        let settled = {
            let mut registry = self.image_registry.borrow_mut();
            images_processing_model::image_decoded(&mut registry, image_id, decoded)
        };
        for element_id in settled {
            self.settle_image_decodes(element_id);
        }
        self.settle_image_decodes(pending.element_id);
        Ok(())
    }

    /// The image fetch's `processResponse` failure branch: a network error or
    /// a response that is not a usable image, per
    /// <https://html.spec.whatwg.org/#update-the-image-data> and
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>.
    fn process_image_fetch_failure(
        &mut self,
        element_id: ImageElementId,
        handler_id: DocumentFetchId,
    ) -> Result<(), String> {
        let document_id = {
            let registry = self.image_registry.borrow();
            registry
                .element_location(element_id)
                .map(|(document_id, _)| document_id)
        };
        let Some(document_id) = document_id else {
            return Ok(());
        };
        let providers = self
            .documents
            .get(&document_id)
            .and_then(|content_document| content_document.providers.clone());
        let Some(providers) = providers else {
            return Ok(());
        };
        {
            let mut registry = self.image_registry.borrow_mut();
            images_processing_model::process_image_fetch_response(
                &mut registry,
                providers.as_ref(),
                element_id,
                handler_id,
                None,
            );
        }
        self.settle_image_decodes(element_id);
        Ok(())
    }

    /// Ship the encoded bytes of an `<img>` resource to the graphics process,
    /// which is the only image decoder. Its `ImageDecoded` report completes
    /// step 27 of <https://html.spec.whatwg.org/#update-the-image-data> (and of
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>) through
    /// `complete_image_decode`.
    fn register_image_with_graphics(
        &mut self,
        navigable_id: NavigableId,
        image_id: ImageIdentifier,
        encoded: Arc<Vec<u8>>,
    ) -> Result<(), String> {
        let mut next_shmem_key = 0usize;
        let Some((registration, region)) =
            self.image_sender
                .prepare_image(image_id.clone(), &encoded, &mut next_shmem_key)
        else {
            // The bytes never reach the graphics process, so nothing will
            // decode this image: step 27 fails it.
            return self.complete_image_decode(&image_id, None);
        };
        let data_shmem_key = registration.data_shmem_key;
        let mut image_shmem = HashMap::new();
        image_shmem.insert(data_shmem_key, region);
        let command = GraphicsCommand::RegisterImage {
            webview_id: WebviewId(navigable_id),
            image_id: registration.id,
            data_shmem_key,
        };
        let send_result = {
            let Some(graphics_sender) = &self.graphics_sender else {
                // Without a graphics process nothing decodes this image.
                return self.complete_image_decode(&image_id, None);
            };
            graphics_sender.send_with_shmem_map(command, image_shmem)
        };
        if let Err(error) = send_result {
            // The graphics process never received the bytes, so no report will
            // arrive: run the response step without one.
            self.complete_image_decode(&image_id, None)?;
            return Err(format!("failed to register image with graphics: {error}"));
        }
        Ok(())
    }

    /// Release one image's decoded surface and its transport entry, for a
    /// resource the processing model will not present.
    fn unregister_image(&mut self, navigable_id: NavigableId, image_id: &ImageIdentifier) {
        self.image_sender
            .forget_images(std::slice::from_ref(image_id));
        let Some(graphics_sender) = &self.graphics_sender else {
            return;
        };
        let command = GraphicsCommand::UnregisterImages {
            webview_id: WebviewId(navigable_id),
            image_ids: vec![image_id.clone()],
        };
        if let Err(error) = graphics_sender.send(command) {
            error!("failed to unregister an image with graphics: {error}");
        }
    }

    /// Runs the DOM mutation bookkeeping the document tree hooks recorded.  The
    /// DOM mutation algorithms run their steps synchronously; a DOM hook runs
    /// while blitz holds the document (and, during script execution, the realm)
    /// mutably borrowed, so the hook records the step and this process runs it as
    /// soon as it has the state back, at the end of the current operation (see
    /// `dom_trees.rs`, "Iframes" in content/src/html/README.md).
    fn drain_dom_hook_steps(&mut self) {
        self.clear_embed_only_attribute_damage();
        let pending = {
            let mut local_state = self.local_state.borrow_mut();
            std::mem::take(&mut local_state.pending_iframe_steps)
        };
        for step in pending {
            let document_id = step.document_id;
            let iframe_node_id = step.iframe_node_id;
            let result = match step.steps {
                IframeMutationSteps::PostConnection => {
                    run_iframe_post_connection_steps(self, document_id, iframe_node_id)
                }
                IframeMutationSteps::AttributeChange => {
                    process_iframe_attributes(self, document_id, iframe_node_id, false)
                }
                IframeMutationSteps::Removing => {
                    run_iframe_removing_steps(self, document_id, iframe_node_id)
                }
            };
            if let Err(error) = result {
                error!(
                    "failed to run iframe DOM mutation steps document={document_id} node={iframe_node_id}: {error}"
                );
            }
        }
    }

    /// Drops the blitz restyle damage an `<img>`'s image attribute change
    /// inserted, and ends the window in which blitz's repaint request for that
    /// mutation is dropped (`PaintDirty::blitz_requested_redraw`).  Blitz inserts
    /// damage for every attribute change, while these attributes are owned by the
    /// image processing model: whether the document's own scene changes is
    /// decided by the presentation the image's decode produces
    /// (`apply_pending_image_presentation`), and the embed layer is re-presented
    /// from the composition either way.  Left in place, the damage would make the
    /// next resolve pass repaint the whole page for a change that cannot affect
    /// it.
    fn clear_embed_only_attribute_damage(&mut self) {
        let pending = {
            let mut local_state = self.local_state.borrow_mut();
            std::mem::take(&mut local_state.pending_embed_only_attribute_changes)
        };
        for change in pending {
            let Some(content_document) = self.documents.get(&change.document_id) else {
                continue;
            };
            content_document.paint_dirty.clear_embed_only_mutation();
            let mut document = content_document.document.borrow_mut();
            if let Some(node) = document.get_node_mut(change.img_node_id) {
                node.clear_damage_mut();
            }
        }
    }

    /// Drops the detached subtrees whose wrappers the engine collected, and
    /// the subtrees detaching operations recorded during the current task.
    /// Runs after the current operation's iframe steps, with no outstanding
    /// borrow of a Blitz document.
    fn drain_detached_nodes(&mut self) {
        let document_ids: Vec<DocumentId> = self.documents.keys().copied().collect();
        for document_id in document_ids {
            self.drain_detached_nodes_for_document(document_id);
        }
    }

    fn drain_detached_nodes_for_document(&mut self, document_id: DocumentId) {
        let droppable = {
            let Some(content_document) = self.documents.get_mut(&document_id) else {
                return;
            };
            let result = with_global_scope(
                &mut content_document.settings.realm_execution_context,
                |global_scope, ec| Ok(global_scope.take_detached_root_subtrees(ec)),
            );
            match result {
                Ok(droppable) => droppable,
                Err(error) => {
                    error!(
                        "failed to resolve collected node wrappers for document {document_id}: {}",
                        error.display()
                    );
                    return;
                }
            }
        };
        if droppable.is_empty() {
            return;
        }

        let (released_canvas_ids, released_image_holders) = {
            let mut image_registry = self.image_registry.borrow_mut();
            let mut canvas_registry = self.canvas_registry.borrow_mut();
            let mut video_paint_registry = self.video_paint_registry.borrow_mut();
            let mut released_canvas_ids = Vec::new();
            let mut released_image_holders = Vec::new();
            for (_, node_ids) in &droppable {
                for node_id in node_ids.iter().copied() {
                    if let Some(element_id) =
                        image_registry.existing_element_id(document_id, node_id)
                    {
                        released_image_holders.push(LoadEventDelayHolder::Image { element_id });
                    }
                    image_registry.forget_element(document_id, node_id);
                    if let Some(canvas_id) = canvas_registry.remove(&(document_id, node_id)) {
                        released_canvas_ids.push(canvas_id);
                    }
                    video_paint_registry.remove(&(document_id, node_id));
                }
            }
            (released_canvas_ids, released_image_holders)
        };
        // A collected `<img>` takes any fetch it still holds with it.
        for holder in released_image_holders {
            self.release_the_load_event(document_id, holder);
        }
        // A canvas whose element was collected is gone: its committed layer
        // and shared surfaces are released in the graphics process, the same
        // way a destroyed document's canvases are.
        if !released_canvas_ids.is_empty()
            && let Some(graphics_sender) = &self.graphics_sender
        {
            for canvas_id in released_canvas_ids {
                if let Err(error) =
                    graphics_sender.send(GraphicsCommand::UnregisterCanvas { canvas_id })
                {
                    error!("failed to unregister canvas with graphics: {error}");
                }
            }
        }

        let dropped_node_ids: HashSet<NodeId> = droppable
            .iter()
            .flat_map(|(_, node_ids)| node_ids.iter().copied())
            .collect();
        {
            let mut local_state = self.local_state.borrow_mut();
            local_state.pending_iframe_steps.retain(|step| {
                step.document_id != document_id || !dropped_node_ids.contains(&step.iframe_node_id)
            });
            local_state.pending_handlers.retain(|_, handler| {
                let PendingNetworkHandler::Asset {
                    document_id: handler_document_id,
                    request,
                } = handler
                else {
                    return true;
                };
                if *handler_document_id != document_id {
                    return true;
                }
                let node_id = match request {
                    AssetRequest::Stylesheet { node_id, .. }
                    | AssetRequest::DecodedImage { node_id, .. } => Some(*node_id),
                    AssetRequest::StylesheetImport { .. } | AssetRequest::Font { .. } => None,
                };
                !node_id.is_some_and(|node_id| dropped_node_ids.contains(&node_id))
            });
        }

        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return;
        };
        content_document
            .navigable_container_states
            .retain(|iframe_node_id, _| !dropped_node_ids.contains(iframe_node_id));

        let mut document = content_document.document.borrow_mut();
        let mut mutator = document.mutate();
        for (root_id, _) in droppable {
            mutator.drop_detached_subtree(root_id);
        }
    }

    /// Writes the "prepare an image for presentation" state the processing
    /// model produced to the documents' blitz trees.  This is model state, not
    /// a queued task: a DOM hook runs while blitz holds the document mutably
    /// borrowed, so the write waits until the content process has the document
    /// again.
    fn apply_pending_image_presentation(&mut self) -> Result<(), String> {
        let presentations = {
            let mut registry = self.image_registry.borrow_mut();
            registry.take_pending_presentation()
        };
        for presentation in presentations {
            let Some(content_document) = self.documents.get(&presentation.document_id) else {
                continue;
            };
            let traversable_id = content_document.traversable_id;
            let paint_id = ImagePaintId::for_node(traversable_id, presentation.node_id.as_u64());
            // The document's own scene draws nothing for an available `<img>`
            // (the graphics process draws the image on its own layer), so a
            // presentation reaches it only when the element becomes available
            // (the alt text it painted goes away) or when the new intrinsic size
            // moves the element's box. Otherwise only the embed layer changes:
            // the composition is rebuilt and the element's layer is
            // re-presented with the new image, and the page's own layer keeps
            // the surface it already shows.
            let composition_only = {
                let mut document = content_document.document.borrow_mut();
                let had_embed_site =
                    content_document
                        .last_composition
                        .as_ref()
                        .is_some_and(|composition| {
                            composition.embed_sites.iter().any(|site| {
                            matches!(site, EmbedSite::Image(image) if image.paint_id == paint_id)
                        })
                        });
                let image_node_id = presentation.node_id;
                let fixed_box =
                    Self::image_box_is_independent_of_intrinsic_size(&document, image_node_id);
                let composition_only = had_embed_site && fixed_box;
                if composition_only {
                    // `set_image_intrinsic_size` inserts restyle damage on the
                    // element and on every element with an inline layout,
                    // unconditionally. The document's own scene cannot change
                    // here (the element already draws its image on its own
                    // layer, and its box cannot move), so only the damage this
                    // one call added is dropped: leaving it in place would make
                    // the resolve pass repaint the whole page. Damage another
                    // change had already put on a node is kept, so a script
                    // that changed something the document draws in the same
                    // task still repaints.
                    let damaged_before = Self::damaged_nodes(&document);
                    document.set_image_intrinsic_size(
                        image_node_id,
                        presentation.width,
                        presentation.height,
                    );
                    let added_damage: Vec<NodeId> = Self::damaged_nodes(&document)
                        .difference(&damaged_before)
                        .copied()
                        .collect();
                    for node_id in added_damage {
                        if let Some(node) = document.get_node_mut(node_id) {
                            node.clear_damage_mut();
                        }
                    }
                } else {
                    document.set_image_intrinsic_size(
                        image_node_id,
                        presentation.width,
                        presentation.height,
                    );
                }
                composition_only
            };
            if composition_only {
                content_document.paint_dirty.note_composition();
            } else {
                content_document.paint_dirty.note_paint();
            }
            self.note_ui_state_update(traversable_id);
        }
        Ok(())
    }

    /// Whether an `<img>`'s used box is fixed by its computed style. With both
    /// `width` and `height` specified, the image's intrinsic size only affects
    /// how the image is fitted inside that box, never the box itself, so a newly
    /// decoded image cannot move anything the document's own scene draws.
    // Note: a percentage resolves against the containing block's used width, so
    // it is fixed here only while the containing block does not size itself
    // from its contents (a float or an auto-width `inline-block` does, and the
    // element then keeps the layout of the previous image until something else
    // repaints the document).
    fn image_box_is_independent_of_intrinsic_size(
        document: &BaseDocument,
        node_id: NodeId,
    ) -> bool {
        let Some(node) = document.get_node(node_id) else {
            return false;
        };
        let Some(style) = node.primary_styles() else {
            return false;
        };
        let position_style = style.get_position();
        matches!(position_style.width, ComputedSize::LengthPercentage(_))
            && matches!(position_style.height, ComputedSize::LengthPercentage(_))
    }

    /// The nodes whose restyle damage is not empty.
    fn damaged_nodes(document: &BaseDocument) -> HashSet<NodeId> {
        let mut damaged = HashSet::new();
        document.visit(|node_id, node| {
            if node.damage().is_some_and(|damage| !damage.is_empty()) {
                damaged.insert(node_id);
            }
        });
        damaged
    }

    fn complete_document_fetch(
        &mut self,
        handler_id: DocumentFetchId,
        response: ContentFetchResponse,
    ) -> Result<(), String> {
        let response_url = response.final_url.clone();
        let response_status = response.status;
        let response_type = response.content_type.clone();
        let pending_handler = {
            let mut local_state = self.local_state.borrow_mut();
            local_state.pending_handlers.remove(&handler_id)
        };

        let Some(pending_handler) = pending_handler else {
            return Ok(());
        };

        match pending_handler {
            PendingNetworkHandler::Asset {
                document_id,
                request,
            } => {
                log_render_state_debug(format!(
                    "complete asset fetch handler={} document={} status={} type={} url={}",
                    handler_id, document_id, response_status, response_type, response_url,
                ));
                self.complete_asset_fetch(document_id, request, &response_url, &response.body)
            }
            PendingNetworkHandler::Image {
                document_id,
                navigable_id,
                element_id,
            } => {
                log_render_state_debug(format!(
                    "complete image fetch handler={} document={} element={} status={} type={} url={}",
                    handler_id,
                    document_id,
                    element_id,
                    response_status,
                    response_type,
                    response_url,
                ));
                self.process_image_fetch_response(
                    document_id,
                    navigable_id,
                    element_id,
                    handler_id,
                    &response.body,
                )
            }
            PendingNetworkHandler::DeferredScript {
                document_id,
                script_id,
            } => {
                if deferred_script_response_is_executable(&response) {
                    self.complete_deferred_script_fetch(document_id, script_id, response.body);
                } else {
                    warn!(
                        "content deferred script rejected: url={} status={} content-type={}",
                        response.final_url, response.status, response.content_type,
                    );
                    self.mark_deferred_script_failed(document_id, script_id);
                }
                let Some(content_document) = self.documents.get(&document_id) else {
                    error!(
                        "[content] complete_document_fetch (deferred script): document {document_id} not found"
                    );
                    return Ok(());
                };
                let traversable_id = content_document.traversable_id;
                log_render_state_debug(format!(
                    "complete deferred-script fetch handler={} traversable={} document={} script_id={} status={} type={} url={}",
                    handler_id,
                    traversable_id,
                    document_id,
                    script_id,
                    response_status,
                    response_type,
                    response_url,
                ));
                self.note_ui_state_update(traversable_id);
                Ok(())
            }
        }
    }

    fn fail_document_fetch(&mut self, handler_id: DocumentFetchId) -> Result<(), String> {
        let pending_handler = {
            let mut local_state = self.local_state.borrow_mut();
            local_state.pending_handlers.remove(&handler_id)
        };

        let Some(pending_handler) = pending_handler else {
            return Ok(());
        };

        match pending_handler {
            PendingNetworkHandler::Asset {
                document_id,
                request,
            } => {
                warn!(
                    "content asset fetch failed handler={} document={} request={request:?}",
                    handler_id, document_id,
                );
                self.fail_asset_fetch(document_id, request)
            }
            PendingNetworkHandler::Image {
                document_id,
                element_id,
                ..
            } => {
                warn!(
                    "content image fetch failed handler={} document={} element={}",
                    handler_id, document_id, element_id,
                );
                self.process_image_fetch_failure(element_id, handler_id)
            }
            PendingNetworkHandler::DeferredScript {
                document_id,
                script_id,
            } => {
                self.mark_deferred_script_failed(document_id, script_id);
                let Some(content_document) = self.documents.get(&document_id) else {
                    error!(
                        "[content] fail_document_fetch (deferred script): document {document_id} not found"
                    );
                    return Ok(());
                };
                let traversable_id = content_document.traversable_id;
                log_render_state_debug(format!(
                    "fail deferred-script fetch handler={} traversable={} document={} script_id={}",
                    handler_id, traversable_id, document_id, script_id,
                ));
                self.note_ui_state_update(traversable_id);
                Ok(())
            }
        }
    }

    /// <https://html.spec.whatwg.org/#terminate-a-worker>
    fn terminate_worker(&mut self, worker_id: WorkerId) -> Result<(), String> {
        // The command half of terminate a worker: send the terminate command
        // over the worker's owner→worker channel (its agent sets its closing
        // flag and discards its queued tasks, then tears down its realm and
        // its own nested workers).  The worker's closed report then reaches
        // this agent's worker inbox; the content process joins its thread and
        // runs the owner-side cleanup (terminate-a-worker step 4 and
        // run-a-worker steps 12.19-12.21).
        let Some(worker) = self
            .workers
            .iter()
            .find(|handle| handle.worker_id == worker_id)
        else {
            // The worker already closed (its closed report is queued).
            return Ok(());
        };
        worker
            .owner_to_worker
            .send(WorkerInbound::Terminate)
            .map_err(|error| format!("failed to terminate worker {worker_id}: {error}"))
    }

    /// Handle an event on the window agent's worker inbox: registration,
    /// posted messages and lifecycle reports of the workers the documents of
    /// this process own.  Each dedicated worker agent owns its own nested
    /// workers (their events go to the agent's own inbox), so the events
    /// here are always for document-owned workers.
    fn handle_worker_event(&mut self, event: WorkerEvent) -> Result<(), String> {
        match event {
            WorkerEvent::NewWorker {
                worker_id,
                owner,
                owner_to_worker,
                join_handle,
            } => {
                // The Worker constructor registered a worker this window
                // agent owns: keep its handle (the owner→worker channel end
                // used to terminate it when its owner document is destroyed,
                // and its agent's thread, joined when the worker closes).
                let WorkerOwner::Document(owner_document_id) = owner else {
                    return Err(format!(
                        "worker inbox received a NewWorker for owner {owner:?}"
                    ));
                };
                if !self.documents.contains_key(&owner_document_id) {
                    // The owner document was destroyed before the inbox
                    // processed the registration; terminate the worker
                    // immediately and join its thread.
                    let _ = owner_to_worker.send(WorkerInbound::Terminate);
                    let _ = join_handle.join();
                    return Ok(());
                }
                self.workers.push(WorkerHandle {
                    worker_id,
                    owner,
                    owner_to_worker,
                    join_handle: Some(join_handle),
                });
                Ok(())
            }
            WorkerEvent::Message { worker_id, payload } => {
                // A worker this agent owns posted a message back: queue it as
                // a message task at the worker's Worker object (or buffer it
                // until that worker's queue is enabled), in its owner
                // document's realm.
                let Some(document_id) = self.worker_owner_document(worker_id) else {
                    return Ok(());
                };
                self.handle_worker_posted_message(document_id, worker_id, payload)
            }
            WorkerEvent::EnableQueue { worker_id } => {
                // run-a-worker step 12.14, owner half: enable the delivery of
                // the worker's posted messages in its owner document's realm.
                let Some(document_id) = self.worker_owner_document(worker_id) else {
                    return Ok(());
                };
                self.enable_worker_messages(document_id, worker_id)
            }
            WorkerEvent::FireError { worker_id } => {
                // run-a-worker step 12.4.1: fire an event named error at the
                // worker's Worker object in its owner document's realm.
                let Some(document_id) = self.worker_owner_document(worker_id) else {
                    return Ok(());
                };
                self.fire_worker_error(document_id, worker_id)
            }
            WorkerEvent::Closed { worker_id } => {
                // The worker's agent exited: join its thread (its handle was
                // registered when the worker was spawned) and drop the owner
                // end of its channel in the owner document's realm
                // (terminate-a-worker step 4 and run-a-worker step 12.20).
                let Some(mut handle) = self
                    .workers
                    .iter()
                    .position(|handle| handle.worker_id == worker_id)
                    .map(|index| self.workers.remove(index))
                else {
                    return Ok(());
                };
                if let Some(join_handle) = handle.join_handle.take()
                    && let Err(panic) = join_handle.join()
                {
                    error!("worker {worker_id} thread panicked: {panic:?}");
                }
                // The owner document may already be gone (destroyed); its
                // channel state dropped with the realm, so there is nothing
                // to clean up.
                if let WorkerOwner::Document(document_id) = handle.owner
                    && self.documents.contains_key(&document_id)
                    && let Some(document) = self.documents.get_mut(&document_id)
                {
                    with_global_scope(document.settings.ec(), |global_scope, ec| {
                        global_scope.discard_owned_worker(worker_id, ec);
                        Ok(())
                    })
                    .map_err(|error| {
                        format!(
                            "failed to discard closed worker {worker_id}: {}",
                            error.display()
                        )
                    })?;
                }
                Ok(())
            }
        }
    }

    /// The owner document of a worker this window agent owns, if the worker
    /// is still registered.
    fn worker_owner_document(&mut self, worker_id: WorkerId) -> Option<DocumentId> {
        self.workers.iter().find_map(|handle| {
            if handle.worker_id == worker_id {
                match handle.owner {
                    WorkerOwner::Document(document_id) => Some(document_id),
                    WorkerOwner::Worker(worker_id) => {
                        error!("window agent owns worker {worker_id}?");
                        None
                    }
                }
            } else {
                None
            }
        })
    }

    /// The main event loop received a message a document-owned worker
    /// posted back over the worker inbox: queue it as a message task at the
    /// worker's Worker object (or buffer it until that worker's queue is
    /// enabled), in the owner document's realm.
    fn handle_worker_posted_message(
        &mut self,
        document_id: DocumentId,
        worker_id: WorkerId,
        payload: WorkerChannelMessage,
    ) -> Result<(), String> {
        let Some(document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        with_global_scope(document.settings.ec(), |global_scope, ec| {
            global_scope.handle_worker_posted_message(worker_id, payload, ec);
            Ok(())
        })
        .map_err(|error| format!("worker channel message failed: {}", error.display()))
    }

    /// run-a-worker step 12.14, owner half, for a document-owned worker:
    /// enable the delivery of its posted messages in its owner document's
    /// realm.
    fn enable_worker_messages(
        &mut self,
        document_id: DocumentId,
        worker_id: WorkerId,
    ) -> Result<(), String> {
        let Some(document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        with_global_scope(document.settings.ec(), |global_scope, ec| {
            global_scope.enable_owned_worker_messages(worker_id, ec);
            Ok(())
        })
        .map_err(|error| {
            format!(
                "failed to enable worker {worker_id} messages: {}",
                error.display()
            )
        })
    }

    /// run-a-worker step 12.4.1, for a document-owned worker: fire an event
    /// named error at its Worker object in its owner document's realm.
    fn fire_worker_error(
        &mut self,
        document_id: DocumentId,
        worker_id: WorkerId,
    ) -> Result<(), String> {
        let Some(document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let time_millis = document.settings.current_time_millis();
        with_global_scope(document.settings.ec(), |global_scope, ec| {
            let Some(target) = global_scope.owned_worker_event_target(worker_id, ec) else {
                return Ok(());
            };
            fire_event(ec, &target, "error", false, time_millis, None)
                .map(|_| ())
                .map_err(|error| {
                    ec.new_type_error(&format!("failed to fire worker error event: {error:?}"))
                })?;
            Ok(())
        })
        .map_err(|error| format!("worker error event failed: {}", error.display()))
    }

    /// Terminate and join every dedicated worker agent (its thread), used at
    /// shutdown so the process does not exit with live worker agents.  Each
    /// worker agent terminates and joins its own nested workers before its
    /// thread returns, so shutting down the window agent's workers shuts the
    /// whole chain down.
    fn shutdown_workers(&mut self) -> Result<(), String> {
        let workers = std::mem::take(&mut self.workers);
        for handle in &workers {
            let _ = handle.owner_to_worker.send(WorkerInbound::Terminate);
        }
        for handle in workers {
            if let Some(join_handle) = handle.join_handle
                && let Err(panic) = join_handle.join()
            {
                error!(
                    "worker {} thread panicked during shutdown: {panic:?}",
                    handle.worker_id
                );
            }
        }
        Ok(())
    }

    fn run_window_timer(
        &mut self,
        document_id: DocumentId,
        timer_id: u32,
        timer_key: WindowTimerKey,
        nesting_level: u32,
    ) -> Result<(), String> {
        {
            let Some(document) = self.documents.get_mut(&document_id) else {
                return Ok(());
            };
            document
                .settings
                .run_window_timer(timer_id, timer_key, nesting_level)?;
        }
        // The same scripts may have inserted, changed or removed an iframe.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();
        Ok(())
    }

    fn note_shutdown_completed(&self) -> Result<(), String> {
        self.event_sender
            .send(ContentEvent::ShutdownCompleted)
            .map_err(|error| format!("failed to send content shutdown completion: {error}"))
    }

    /// Set the navigable hierarchy on the GlobalScope so that `window.open`
    /// can resolve `_parent`/`_top` targets in
    /// `the_rules_for_choosing_a_navigable`.
    fn set_navigable_hierarchy_on_global_scope(
        &mut self,
        document_id: DocumentId,
    ) -> Result<(), String> {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Err(format!("unknown document id: {document_id}"));
        };
        let parent_traversable_id = content_document.parent_traversable_id;
        let top_level_traversable_id = content_document.top_level_traversable_id;
        with_global_scope(content_document.settings.ec(), |global_scope, _ec| {
            global_scope.set_navigable_hierarchy(parent_traversable_id, top_level_traversable_id);
            Ok(())
        })
        .map_err(|error| error.display().to_string())
    }

    /// Drain pending WebAssembly requests from all documents and submit
    /// them to the background worker.
    fn drain_all_pending_wasm_requests(&mut self) {
        #[cfg(all(boa_backend, feature = "wasm"))]
        {
            let document_ids: Vec<DocumentId> = self.documents.keys().copied().collect();

            for document_id in document_ids {
                let Some(content_document) = self.documents.get_mut(&document_id) else {
                    continue;
                };

                // Submit compile batches.
                let batches = content_document.settings.take_pending_wasm_batches();
                for (request_id, bytes) in batches {
                    self.wasm.pending_requests.insert(request_id, document_id);
                    self.wasm.worker.submit_compile(bytes, request_id);
                }

                // Submit instantiate requests.
                let instantiates = content_document.settings.take_pending_wasm_instantiates();
                for (request_id, module) in instantiates {
                    self.wasm.pending_requests.insert(request_id, document_id);
                    self.wasm.pending_modules.insert(request_id, module.clone());
                    self.wasm.worker.submit_instantiate(module, request_id);
                }
            }
        }
    }

    /// Drain completed wasm results from the shared queue.
    /// Called both at the end of `handle_command` and when the dedicated
    /// IPC signal fires.
    fn drain_wasm_results(&mut self) {
        #[cfg(all(boa_backend, feature = "wasm"))]
        {
            let completed: Vec<(u64, WasmResult)> = {
                let results = self.wasm.worker.drain_results();
                results
                    .into_iter()
                    .map(|result| {
                        let request_id = match &result {
                            WasmResult::Compiled { request_id, .. }
                            | WasmResult::CompileError { request_id, .. }
                            | WasmResult::Instantiated { request_id, .. }
                            | WasmResult::InstantiateError { request_id, .. } => *request_id,
                        };
                        (request_id, result)
                    })
                    .collect()
            };

            for (request_id, result) in completed {
                let Some(&document_id) = self.wasm.pending_requests.get(&request_id) else {
                    // This is expected when a document is destroyed before the
                    // worker finishes — the destroy_document cleanup removes the
                    // entry, and the worker's result arrives safely discarded.
                    continue;
                };

                let Some(content_document) = self.documents.get_mut(&document_id) else {
                    error!("WebAssembly: document {} not found", document_id);
                    self.wasm.pending_requests.remove(&request_id);
                    continue;
                };

                let Some((_promise, resolvers)) =
                    content_document.settings.consume_wasm_request(request_id)
                else {
                    error!(
                        "WebAssembly: request {} not found on document {}",
                        request_id, document_id
                    );
                    self.wasm.pending_requests.remove(&request_id);
                    continue;
                };

                match result {
                    WasmResult::Compiled {
                        request_id: _,
                        module,
                    } => {
                        if let Err(error) = compile_continuation(
                            &resolvers,
                            module,
                            Vec::new(),
                            content_document.settings.ec(),
                        ) {
                            error!(
                                "WebAssembly: failed to resolve compile promise: {}",
                                error.display()
                            );
                        }
                    }
                    WasmResult::CompileError {
                        request_id: _,
                        message,
                    } => {
                        if let Err(error) =
                            compile_rejection(&resolvers, message, content_document.settings.ec())
                        {
                            error!(
                                "WebAssembly: failed to reject compile promise: {}",
                                error.display()
                            );
                        }
                    }
                    WasmResult::Instantiated {
                        request_id: _,
                        store,
                        instance,
                    } => {
                        let module = self.wasm.pending_modules.remove(&request_id);
                        let Some(module) = module else {
                            error!(
                                "WebAssembly: no module found for instantiate request {}",
                                request_id
                            );
                            self.wasm.pending_requests.remove(&request_id);
                            continue;
                        };
                        if let Err(error) = instantiate_continuation(
                            &module,
                            &instance,
                            &store,
                            &resolvers,
                            content_document.settings.ec(),
                        ) {
                            error!(
                                "WebAssembly: failed to resolve instantiate promise: {}",
                                error.display()
                            );
                        }
                    }
                    WasmResult::InstantiateError {
                        request_id: _,
                        message,
                    } => {
                        if let Err(error) =
                            compile_rejection(&resolvers, message, content_document.settings.ec())
                        {
                            error!(
                                "WebAssembly: failed to reject instantiate promise: {}",
                                error.display()
                            );
                        }
                    }
                }

                self.wasm.pending_requests.remove(&request_id);
            }

            // Flush microtasks (promise .then() handlers) after resolving/rejecting.
            for document in self.documents.values_mut() {
                if let Err(error) = document.settings.perform_a_microtask_checkpoint() {
                    error!("WebAssembly: microtask checkpoint failed: {error}");
                }
            }
        }
    }

    fn handle_command(&mut self, command: Command) -> Result<bool, String> {
        let result = self.handle_command_inner(command);
        // Run the iframe DOM mutation steps the command's DOM work recorded,
        // before the task checkpoint and the microtasks see the result.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();
        if let Err(error) = self.apply_pending_image_presentation() {
            error!("failed to apply pending image presentation after a command: {error}");
        }

        #[cfg(all(boa_backend, feature = "wasm"))]
        {
            // After every command, drain any pending WebAssembly requests and
            // process completed results from the shared queue.
            self.drain_all_pending_wasm_requests();
            self.drain_wasm_results();
        }

        // <https://html.spec.whatwg.org/#perform-a-microtask-checkpoint>
        // Every command that is conceptually a task ends with a checkpoint;
        // commands that only queue a task run their checkpoint when that task
        // finishes.
        if matches!(&result, Ok(true))
            && let Err(error) = self.perform_microtask_checkpoint()
        {
            error!("microtask checkpoint after a command failed: {error}");
        }

        result
    }

    /// <https://html.spec.whatwg.org/#event-loop-processing-model>
    fn run_task(&mut self, oldest_task: Task) -> Result<(), String> {
        // Step 1: "Let oldestTask and taskStartTime be null."
        // Step 2: "If the event loop has a task queue with at least one runnable task:"
        // Step 2.1: "Let taskQueue be one such task queue, chosen in an
        // implementation-defined manner."
        // Note: Tasks from every task source share one queue, so there is
        // nothing to choose between.
        // Step 2.2: "Set taskStartTime to the unsafe shared current time."
        // Note: Not implemented: task start time is not recorded.
        // Step 2.3: "Set oldestTask to the first runnable task in taskQueue, and
        // remove it from taskQueue."
        // Note: The receive in `run_content_message_loop` took the task off the
        // queue and passed it here; runnability is not tracked, so the oldest
        // task is the oldest queued one.
        // Step 2.4: "If oldestTask's document is not null, then record task
        // start time given taskStartTime and oldestTask's document."
        // Step 2.5: "Set the event loop's currently running task to oldestTask."
        // Note: Not implemented: task timing is not recorded and the currently
        // running task is not tracked.
        // Step 2.6: "Perform oldestTask's steps."
        let steps = match oldest_task {
            Task::RunWindowTimer {
                document_id,
                timer_id,
                timer_key,
                nesting_level,
            } => {
                // Note: the callback's DOM mutations mark the document
                // themselves; see `evaluate_script`.
                self.run_window_timer(document_id, timer_id, timer_key, nesting_level)
            }
            Task::RunPortMessage { port } => self.handle_run_port_message_task(port),
            Task::RunWorkerTimer { worker_id, .. } => {
                // A worker timer task should never reach the window event
                // loop: worker timers are reaped by the worker's own event
                // loop.
                error!("window event loop received a timer task for worker {worker_id}");
                Ok(())
            }
            Task::RunWorkerInboundMessage { worker_id, .. } => {
                // An inbound worker message task fires at the worker global
                // scope on the worker's own event loop; it should never reach
                // the window event loop.
                error!("window event loop received an inbound message task for worker {worker_id}");
                Ok(())
            }
            Task::RunWorkerOutboundMessage { worker_id, payload } => {
                // The message task of one message a dedicated worker posted
                // back to its owner document: fire it at the worker's Worker
                // object in the owner document's realm.
                self.handle_worker_outbound_message(worker_id, payload)
            }
            Task::PortRouting { port, kind } => self.handle_port_task(port, kind),
            Task::PostMessage(request) => self.dispatch_post_message(request),
            Task::UpdateTheRendering {
                traversable_id,
                document_id,
                frame_timestamp_epoch_ms,
                cycle,
            } => self.update_the_rendering(
                traversable_id,
                document_id,
                frame_timestamp_epoch_ms,
                cycle,
            ),
            Task::EvaluateScript {
                traversable_id,
                request_id,
                source,
            } => self.evaluate_script_and_send_result(traversable_id, request_id, source),
            Task::ClickElement {
                traversable_id,
                request_id,
                selector,
            } => self.click_element_and_send_result(traversable_id, request_id, selector),
            Task::DispatchEvent { events } => self.dispatch_events(events),
            Task::RunBeforeUnload {
                document_id,
                navigable_id,
                check_id,
                navigation_id,
            } => self.run_before_unload(document_id, navigable_id, check_id, navigation_id),
            Task::RunAnimationFrameCallbacks { .. } => Err(String::from(
                "window event loop received a worker animation-frame task",
            )),
            Task::ProcessImpliedEof { document_id } => self.stop_parsing(document_id),
            Task::ResumeSpin(spin) => self.resume_spin(spin),
            Task::FireDomContentLoaded { document_id } => self.fire_dom_content_loaded(document_id),
            Task::CompleteLoad { document_id } => self.complete_load(document_id),
            Task::RunIndexedDb { document_id, task } => self.run_indexed_db_task(document_id, task),
            Task::RunFileSystem { document_id, task } => {
                self.run_file_system_task(document_id, task)
            }
            Task::RunFileReader { document_id, task } => {
                self.run_file_reader_task(document_id, task)
            }
        };

        #[cfg(all(boa_backend, feature = "wasm"))]
        {
            // After the task's steps, drain any pending WebAssembly requests and
            // process completed results from the shared queue.
            self.drain_all_pending_wasm_requests();
            self.drain_wasm_results();
        }
        steps?;

        // Run the iframe DOM mutation steps the task's DOM work recorded.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();

        // Image mutations observed by the DOM hooks produce presentation state;
        // write it as part of the task that caused it.
        self.apply_pending_image_presentation()?;

        // Step 2.7: "Set the event loop's currently running task back to null."
        // Note: Not implemented, as for step 2.5.
        // Step 2.8: "Perform a microtask checkpoint."
        self.perform_microtask_checkpoint()?;
        Ok(())
    }

    fn run_indexed_db_task(
        &mut self,
        document_id: DocumentId,
        task: IdbTask,
    ) -> Result<(), String> {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let ec = content_document.settings.ec();
        handle_indexed_db_task(task, ec).map_err(|error| {
            format!(
                "IndexedDB task failed: {}",
                ec.to_rust_string(error).unwrap_or_default()
            )
        })
    }

    fn run_file_system_task(
        &mut self,
        document_id: DocumentId,
        task: FileSystemTask,
    ) -> Result<(), String> {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let ec = content_document.settings.ec();
        log_tla_event_with_environment(ec, "FileSystem", "RunTask", Vec::new());
        handle_file_system_task(task, ec).map_err(|error| {
            format!(
                "file system task failed: {}",
                ec.to_rust_string(error).unwrap_or_default()
            )
        })
    }

    fn run_file_reader_task(
        &mut self,
        document_id: DocumentId,
        task: crate::fileapi::filereader::FileReaderTask,
    ) -> Result<(), String> {
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let ec = content_document.settings.ec();
        handle_file_reader_task(task, ec).map_err(|error| {
            format!(
                "FileReader task failed: {}",
                ec.to_rust_string(error).unwrap_or_default()
            )
        })
    }

    /// Applies the pixel dimensions the graphics process reported for a video
    /// pipeline to the `<video>` element: its layout box (the element has no
    /// intrinsic size of its own, so without this its box falls back to the
    /// 300x150 default object size and the frame is drawn into a box of the
    /// wrong shape) and its platform object, whose `videoWidth`/`videoHeight`
    /// getters read the natural size and whose ready state becomes
    /// `HAVE_METADATA`.  Runs when the dimensions are first known and whenever
    /// they change (a source swap to a video of another size).
    fn apply_video_intrinsic_size(
        &mut self,
        paint_id: VideoPaintId,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let location = self
            .video_paint_registry
            .borrow()
            .iter()
            .find(|(_, registered)| **registered == paint_id)
            .map(|((document_id, node_id), _)| (*document_id, *node_id));
        let Some((document_id, node_id)) = location else {
            // The element is gone (or its pipeline outlived the document); its
            // box no longer matters.
            return Ok(());
        };
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let traversable_id = content_document.traversable_id;
        let video_node_id = node_id;
        {
            let mut document = content_document.document.borrow_mut();
            // The dimensions are the element's intrinsic size, so they are
            // applied the way a decoded `<img>` reports its own: as the
            // replaced element's intrinsic size, with no paint source (the
            // frame is drawn by the graphics process on its own layer).
            document.set_image_intrinsic_size(video_node_id, width, height);
        }
        let ec = content_document.settings.ec();
        let events = if let Ok(object) = resolve_element_object(video_node_id, ec) {
            with_cloned_platform_mut::<HTMLVideoElement, _>(&object, ec, |video, _ec| {
                video.set_video_intrinsic_size(width, height)
            })
            .unwrap_or_default()
        } else {
            Default::default()
        };
        content_document.paint_dirty.note_paint();
        self.note_ui_state_update(traversable_id);
        if events.durationchange {
            self.queue_media_element_task(document_id, paint_id, MediaElementEvent::DurationChange);
        }
        if events.resize {
            self.queue_media_element_task(document_id, paint_id, MediaElementEvent::Resize);
        }
        if events.loaded_metadata {
            self.queue_media_element_task(document_id, paint_id, MediaElementEvent::LoadedMetadata);
        }
        Ok(())
    }

    fn queue_media_element_task(
        &self,
        document_id: DocumentId,
        paint_id: VideoPaintId,
        event: MediaElementEvent,
    ) {
        let command = Command::RunMediaElementTask {
            document_id,
            paint_id,
            event,
        };
        if let Err(error) = self.content_command_sender.send(command) {
            error!("failed to queue a media element task: {error}");
        }
    }

    fn run_media_element_event(
        &mut self,
        document_id: DocumentId,
        paint_id: VideoPaintId,
        event: MediaElementEvent,
    ) -> Result<(), String> {
        let video_node_id = {
            let registry = self.video_paint_registry.borrow();
            registry
                .iter()
                .find(|((registered_document_id, _), registered_paint_id)| {
                    *registered_document_id == document_id && **registered_paint_id == paint_id
                })
                .map(|((_, node_id), _)| *node_id)
        };
        let Some(video_node_id) = video_node_id else {
            return Ok(());
        };
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let is_current_video = content_document
            .document
            .borrow()
            .get_node(video_node_id)
            .and_then(|node| node.element_data())
            .is_some_and(|element| element.name.local == local_name!("video"));
        if !is_current_video {
            return Ok(());
        }
        let time_millis = content_document.settings.current_time_millis();
        let traversable_id = content_document.traversable_id;
        let ec = content_document.settings.ec();
        let Ok(object) = resolve_element_object(video_node_id, ec) else {
            return Ok(());
        };
        let Some(event_target) = event_target_from_js_object(ec, &object) else {
            return Ok(());
        };
        let event_type = match event {
            MediaElementEvent::DurationChange => "durationchange",
            MediaElementEvent::LoadedMetadata => "loadedmetadata",
            MediaElementEvent::Resize => "resize",
        };
        if let Err(error) = fire_event(ec, &event_target, event_type, false, time_millis, None) {
            warn!("failed to fire {event_type} event for <video>: {error:?}");
        }
        self.event_sender
            .send(ContentEvent::NoteUiStateUpdate(traversable_id))
            .map_err(|error| {
                format!("failed to note ui state update for a media element event: {error}")
            })
    }

    /// Runs a queued image element task: set the current URL when the
    /// algorithm's queued steps include it (steps 11.2.1 and 13.4.1), then fire
    /// `load` or `error` at the element (steps 7.4.7.3, 11.2.2, 13.4.2, 27.14,
    /// and environment step 15.7) — see
    /// <https://html.spec.whatwg.org/#update-the-image-data> and
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>.
    fn run_image_event(
        &mut self,
        document_id: DocumentId,
        node_id: NodeId,
        event: ImageEvent,
        current_url: Option<String>,
    ) -> Result<(), String> {
        let result = self.fire_image_element_event(document_id, node_id, event, current_url);
        // The element task that reports the response runs before the document's
        // load event delay ends, so the element's `load`/`error` event fires
        // before the window's `load`.
        let element_id = self
            .image_registry
            .borrow()
            .existing_element_id(document_id, node_id);
        if let Some(element_id) = element_id {
            self.release_image_load_event_delay(element_id);
        }
        result
    }

    fn fire_image_element_event(
        &mut self,
        document_id: DocumentId,
        node_id: NodeId,
        event: ImageEvent,
        current_url: Option<String>,
    ) -> Result<(), String> {
        if let Some(current_url) = current_url {
            let mut registry = self.image_registry.borrow_mut();
            registry
                .element_mut(document_id, node_id)
                .current_request
                .current_url = current_url;
        }
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        let time_millis = content_document.settings.current_time_millis();
        let ec = content_document.settings.ec();
        let Ok(object) = resolve_element_object(node_id, ec) else {
            return Ok(());
        };
        let event_target = ec.with_object_any(&object).and_then(|data| {
            data.downcast_ref::<HTMLImageElement>()
                .map(|image| image.html_element.element.node.event_target.clone())
        });
        let Some(event_target) = event_target else {
            return Ok(());
        };
        let event_type = match event {
            ImageEvent::Load => "load",
            ImageEvent::Error => "error",
        };
        if let Err(error) = fire_event(ec, &event_target, event_type, false, time_millis, None) {
            warn!("failed to fire {event_type} event for <img>: {error:?}");
        }
        // The load/error handler can change the DOM, and the UI state update
        // noted when the image became available may already be in flight, so
        // its paint predates the event. Note a fresh update for the handler's
        // changes.
        let traversable_id = content_document.traversable_id;
        self.event_sender
            .send(ContentEvent::NoteUiStateUpdate(traversable_id))
            .map_err(|error| format!("failed to note ui state update for an image event: {error}"))
    }

    /// Releases the load event delay an `<img>` element's fetch held, once no
    /// request of the element has a fetch in flight and the element task that
    /// reports the response has run.
    /// <https://html.spec.whatwg.org/#updating-the-image-data:delay-the-load-event>
    fn release_image_load_event_delay(&mut self, element_id: ImageElementId) {
        let document_id = self
            .image_registry
            .borrow()
            .element_location(element_id)
            .map(|(document_id, _)| document_id);
        let Some(document_id) = document_id else {
            return;
        };
        if images_processing_model::image_fetch_in_flight(&self.image_registry.borrow(), element_id)
        {
            return;
        }
        self.release_the_load_event(document_id, LoadEventDelayHolder::Image { element_id });
    }

    /// Runs the `finishUpdate` element task queued at step 16.2 or 17.5.3 of
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>.
    fn run_image_environment_update(
        &mut self,
        document_id: DocumentId,
        node_id: NodeId,
        instance_id: u64,
        selected_source: &str,
        selected_pixel_density: f64,
    ) -> Result<(), String> {
        let fire_load = {
            let mut registry = self.image_registry.borrow_mut();
            images_processing_model::finish_environment_update(
                &mut registry,
                document_id,
                node_id,
                instance_id,
                selected_source,
                selected_pixel_density,
            )
        };
        let element_id = {
            let registry = self.image_registry.borrow();
            registry.existing_element_id(document_id, node_id)
        };
        if let Some(element_id) = element_id {
            self.settle_image_decodes(element_id);
        }
        if fire_load {
            // Step 15.6 runs before step 15.7, so write the presentation the
            // `finishUpdate` task produced before firing `load`.
            self.apply_pending_image_presentation()?;
            self.run_image_event(document_id, node_id, ImageEvent::Load, None)?;
        }
        Ok(())
    }

    /// The message task of one message a dedicated worker posted back to its
    /// owner document: run the delivery steps at the worker's Worker platform
    /// object, in the owner document's realm (the messages of worker-owned
    /// workers run on the owner worker's own event loop).
    fn handle_worker_outbound_message(
        &mut self,
        worker_id: WorkerId,
        payload: WorkerChannelMessage,
    ) -> Result<(), String> {
        let Some(document_id) = self.worker_owner_document(worker_id) else {
            // The worker closed before the task ran; its channel state was
            // discarded, so there is nothing to deliver.
            return Ok(());
        };
        let Some(document) = self.documents.get_mut(&document_id) else {
            return Ok(());
        };
        fire_worker_posted_message(&mut document.settings, worker_id, payload)
    }

    fn event_loop_task_sources(&self) -> EventLoopTaskSources {
        EventLoopTaskSources::new(self.task_queue.clone(), Rc::clone(&self.active_timers))
    }

    fn earliest_timer_expiry_wait(&self) -> Option<Duration> {
        self.active_timers.borrow().earliest_expiry_wait()
    }

    /// <https://html.spec.whatwg.org/#run-steps-after-a-timeout>
    fn run_steps_after_a_timeout(&mut self) -> Result<Vec<(Instant, Task)>, String> {
        // Step 1: "Let timerKey be a new unique internal value."
        // Step 2: "Let startTime be the current high resolution time given global."
        // Step 3: "Set global's map of active timers[timerKey] to startTime plus milliseconds."
        // Note: Steps 1-3 and 5 ran in `MapOfActiveTimers::run_steps_after_a_timeout`
        // when the timer was scheduled; only the in-parallel steps remain.

        // Step 4: "Run the following steps in parallel:"
        // Note: Runs on the content process main loop once the `select!` wait on
        // `earliest_timer_expiry_wait` fires.  One iteration per expired timer.
        //
        // Step 4.1: "If global is a Window object, wait until global's associated
        // Document has been fully active for a further milliseconds milliseconds
        // (not necessarily consecutively)."
        // Note: Realized by the `select!` wait on `earliest_timer_expiry_wait`.
        //
        // Step 4.2: "Wait until any invocations of this algorithm that had the
        // same global and orderingIdentifier, that started before this one, and
        // whose milliseconds is less than or equal to this one's, have completed."
        // Note: `take_expired_timers` returns the expired timers ordered by
        // expiry time, then start order, so completion steps queue in that order.
        //
        // Step 4.3: "Optionally, wait a further implementation-defined length of time."
        // Note: Not implemented: expiry times are exact.
        let expired = self.active_timers.borrow_mut().take_expired_timers();

        // Step 4.4: "Perform completionSteps."
        // Note: The completion step of the timer initialization steps queues a
        // global task on the timer task source to run the timer's task.  The
        // returned tasks carry the timer's expiry time as the time they were
        // queued, so the event loop runs a due timer task ahead of the tasks
        // queued after the timer expired (see `run_content_message_loop`).
        let mut due_tasks = Vec::new();
        for timer in expired {
            // The window agent's timer map only ever holds document timers:
            // worker timers live in each worker's own map, reaped by the
            // worker's event loop.
            if let TimerRealm::Document(document_id) = timer.realm {
                due_tasks.push((
                    timer.expiry_time,
                    Task::RunWindowTimer {
                        document_id,
                        timer_id: timer.timer_id,
                        timer_key: timer.timer_key,
                        nesting_level: timer.nesting_level,
                    },
                ));
            }
        }

        // Step 4.5: "Remove global's map of active timers[timerKey]."
        // Note: `take_expired_timers` removed each expired entry as it collected
        // the timers.
        //
        // Step 5: "Return timerKey."
        // Note: Nothing to return: the id was already handed back when the timer
        // was scheduled.
        Ok(due_tasks)
    }

    /// <https://html.spec.whatwg.org/#perform-a-microtask-checkpoint>
    fn perform_microtask_checkpoint(&mut self) -> Result<(), String> {
        // Each document's checkpoint runs the "update the image data"
        // continuations its DOM hooks queued (step 8) before the engine's job
        // queue: their instances queued them during a mutation that ran before
        // any microtask this task enqueued.
        for document in self.documents.values_mut() {
            document
                .settings
                .perform_a_microtask_checkpoint()
                .map_err(|error| format!("microtask checkpoint failed: {error}"))?;
        }
        // A promise job may have inserted, changed or removed an iframe.
        self.drain_dom_hook_steps();
        self.drain_detached_nodes();
        Ok(())
    }

    /// Settles the `decode()` promises waiting on one `<img>` element, whose
    /// image data the processing model just moved to a new state: the content
    /// process's side of `decode()` step 2.2 and 2.3
    /// (<https://html.spec.whatwg.org/#dom-img-decode>).
    fn settle_image_decodes(&mut self, element_id: ImageElementId) {
        let location = {
            let registry = self.image_registry.borrow_mut();
            registry.element_location(element_id)
        };
        let Some((document_id, _node_id)) = location else {
            return;
        };
        let Some(content_document) = self.documents.get_mut(&document_id) else {
            return;
        };
        let result = with_global_scope(content_document.settings.ec(), |global_scope, ec| {
            global_scope.settle_pending_image_decodes(ec, element_id)
        });
        if let Err(error) = result {
            let message = content_document
                .settings
                .ec()
                .to_rust_string(error)
                .unwrap_or_else(|_| String::from("unknown error"));
            error!("failed to settle pending image decode promises: {message}");
        }
    }

    /// Mark a document as needing a repaint. Called for the changes content
    /// makes that the resolve pass cannot report: a stylesheet or font loaded,
    /// an embed site appeared or changed, a video ended. A render cycle driven
    /// solely by external animation (a video frame arriving at the graphics
    /// process) does not call this, so a static document that keeps being asked
    /// to render neither resolves nor paints.
    fn mark_document_dirty(&self, document_id: DocumentId) {
        if let Some(document) = self.documents.get(&document_id) {
            document.paint_dirty.note_paint();
        }
    }

    /// The navigable whose update the rendering covers `navigable_id` on this
    /// event loop: the root document of the document tree hosted by this
    /// process.  A cross-origin child's container document lives in another
    /// process, so that child is the root here.
    fn event_loop_root_navigable(&self, navigable_id: NavigableId) -> NavigableId {
        let mut current = navigable_id;
        loop {
            let Some(&document_id) = self.active_documents_by_traversable.get(&current) else {
                return current;
            };
            let Some(document) = self.documents.get(&document_id) else {
                return current;
            };
            let Some(parent_traversable_id) = document.parent_traversable_id else {
                return current;
            };
            if !self
                .active_documents_by_traversable
                .contains_key(&parent_traversable_id)
            {
                return current;
            }
            current = parent_traversable_id;
        }
    }

    /// Notes a UI state update for the event loop root covering `navigable_id`
    /// unless one is already outstanding for its document.  The user agent
    /// batches a note that arrives while an update is in flight ("Unnecessary
    /// rendering", step 3.4 of
    /// <https://html.spec.whatwg.org/#update-the-rendering>), so a second note
    /// only asks for a render the first one already queued — in this content
    /// process that would be a duplicate `UpdateTheRendering`, since the render
    /// each note asks for paints every document of the event loop.
    fn note_ui_state_update(&mut self, navigable_id: NavigableId) {
        let navigable_id = self.event_loop_root_navigable(navigable_id);
        let Some(document_id) = self
            .active_documents_by_traversable
            .get(&navigable_id)
            .copied()
        else {
            return;
        };
        let Some(document) = self.documents.get(&document_id) else {
            return;
        };
        if document.ui_state_update_noted.replace(true) {
            return;
        }
        if let Err(error) = self
            .event_sender
            .send(ContentEvent::NoteUiStateUpdate(navigable_id))
        {
            error!("failed to note a ui state update for navigable={navigable_id}: {error}");
        }
    }

    fn handle_command_inner(&mut self, command: Command) -> Result<bool, String> {
        match command {
            SetViewport(viewport) => {
                self.set_viewport(viewport);
                Ok(true)
            }
            SetTraversableViewport(viewport) => {
                self.set_traversable_viewport(viewport)?;
                Ok(true)
            }
            CreateBrowsingContextDocument {
                traversable_id,
                document_id,
                frame_id,
                parent_traversable_id,
                top_level_traversable_id,
                user_scripts,
                origin,
                sandboxing_flags,
                completes_user_agent_creation,
            } => {
                self.create_a_new_browsing_context_document(
                    traversable_id,
                    document_id,
                    frame_id,
                    parent_traversable_id,
                    top_level_traversable_id,
                    user_scripts,
                    origin,
                    sandboxing_flags,
                    completes_user_agent_creation,
                )?;
                Ok(true)
            }
            CreateLoadedDocument {
                traversable_id,
                document_id,
                frame_id,
                response,
                parent_traversable_id,
                top_level_traversable_id,
                user_scripts,
                origin,
                sandboxing_flags,
            } => {
                self.create_loaded_document(
                    traversable_id,
                    document_id,
                    frame_id,
                    response,
                    parent_traversable_id,
                    top_level_traversable_id,
                    user_scripts,
                    origin,
                    sandboxing_flags,
                )?;
                Ok(true)
            }
            DestroyDocument { document_id } => {
                self.destroy_document(document_id)?;
                Ok(true)
            }
            RunIframeLoadEventSteps {
                child_traversable_id,
            } => {
                run_iframe_load_event_steps_for_traversable(self, child_traversable_id)?;
                Ok(true)
            }
            LoadEventDelayReleased { document_id } => {
                self.notify_spins(SpinEvent::LoadEventDelayReleased { document_id });
                Ok(true)
            }
            EvaluateScript {
                traversable_id,
                request_id,
                source,
            } => {
                self.task_queue.queue_a_task(Task::EvaluateScript {
                    traversable_id,
                    request_id,
                    source,
                });
                Ok(true)
            }
            ClickElement {
                traversable_id,
                request_id,
                selector,
            } => {
                self.task_queue.queue_a_task(Task::ClickElement {
                    traversable_id,
                    request_id,
                    selector,
                });
                Ok(true)
            }
            DispatchEvent { events } => {
                self.task_queue.queue_a_task(Task::DispatchEvent { events });
                Ok(true)
            }
            Command::PostMessage(request) => {
                self.task_queue.queue_a_task(Task::PostMessage(request));
                Ok(true)
            }
            Command::PortTask { port, task } => {
                self.task_queue
                    .queue_a_task(Task::PortRouting { port, kind: task });
                Ok(true)
            }
            Command::RunBeforeUnload {
                document_id,
                navigable_id,
                check_id,
                navigation_id,
            } => {
                self.task_queue.queue_a_task(Task::RunBeforeUnload {
                    document_id,
                    navigable_id,
                    check_id,
                    navigation_id,
                });
                Ok(true)
            }
            UpdateTheRendering {
                traversable_id,
                document_id,
                frame_timestamp_epoch_ms,
                cycle,
            } => {
                self.task_queue.queue_a_task(Task::UpdateTheRendering {
                    traversable_id,
                    document_id,
                    frame_timestamp_epoch_ms,
                    cycle,
                });
                Ok(true)
            }
            CompleteDocumentFetch {
                handler_id,
                response,
            } => {
                self.complete_document_fetch(handler_id, response)?;
                Ok(true)
            }
            FailDocumentFetch { handler_id } => {
                self.fail_document_fetch(handler_id)?;
                Ok(true)
            }
            ImageDecoded { image_id, result } => {
                if let Err(error) = &result {
                    error!("graphics failed to decode an image: {error}");
                }
                self.complete_image_decode(&image_id, result.ok())?;
                Ok(true)
            }

            RunImageElementTask {
                document_id,
                node_id,
                event,
                current_url,
            } => {
                self.run_image_event(document_id, NodeId::from_u64(node_id), event, current_url)?;
                Ok(true)
            }
            RunImageEnvironmentUpdate {
                document_id,
                node_id,
                instance_id,
                selected_source,
                selected_pixel_density,
            } => {
                self.run_image_environment_update(
                    document_id,
                    NodeId::from_u64(node_id),
                    instance_id,
                    &selected_source,
                    selected_pixel_density,
                )?;
                Ok(true)
            }
            VideoIntrinsicSize {
                paint_id,
                width,
                height,
            } => {
                self.apply_video_intrinsic_size(paint_id, width, height)?;
                Ok(true)
            }
            RunMediaElementTask {
                document_id,
                paint_id,
                event,
            } => {
                self.run_media_element_event(document_id, paint_id, event)?;
                Ok(true)
            }
            IndexedDbTask { document_id, task } => {
                queue_a_database_task(&self.task_queue, document_id, task);
                Ok(true)
            }
            Command::FileSystemTask { document_id, task } => {
                queue_a_file_system_task(&self.task_queue, document_id, task);
                Ok(true)
            }
            ContentBootstrap { .. } => {
                // Handled before the event loop in run_content_process.
                debug_assert!(false, "ContentBootstrap should not reach handle_command");
                Ok(true)
            }
            Shutdown => {
                // Terminate and join the dedicated worker agents before the
                // process exits.
                self.shutdown_workers()?;
                self.note_shutdown_completed()?;
                Ok(false)
            }
            RunAnimationFrameCallbacks { .. } => {
                // The worker's animation frame callbacks run on the dedicated
                // worker agent's own event loop, not the window event loop
                // this command channel drives; the user agent routes this
                // command over the worker agent's own command channel.
                error!("window event loop received a worker animation-frame command");
                Ok(true)
            }
        }
    }
}

fn content_token_from_args() -> Result<Option<String>, String> {
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--content-token" {
            return args
                .next()
                .map(Some)
                .ok_or_else(|| String::from("missing content token value"));
        }
    }
    Ok(None)
}

/// Run the content extension.
pub fn run_content_process(token: String) -> Result<(), String> {
    ipc::run_extension::<Command, ContentEvent>(&token, run_content_process_with_server)
}

/// Run the content extension over an already-established connection: the
/// entry point for the in-process transport, where the embedding process
/// registers this function as the content extension's runner instead of
/// launching the `formal-web-content` binary.
pub fn run_content_process_with_server(
    server: ipc::ExtensionServer<ContentEvent, Command>,
) -> Result<(), String> {
    // When WASM is not enabled, use `never()` so the select never fires.
    // When WASM IS enabled, create a real channel that the wasm worker
    // signals when compilation completes.
    let (wasm_rx, wasm_signal_sender) = if cfg!(all(boa_backend, feature = "wasm")) {
        let (tx, rx) = crossbeam_channel::unbounded::<()>();
        (rx, tx)
    } else {
        let rx = crossbeam_channel::never::<()>();
        let (tx, _) = crossbeam_channel::bounded::<()>(1);
        (rx, tx)
    };

    let event_sender = server.connection.sender.clone();

    let cmd_rx = ipc::crossbeam_proxy(server.connection.receiver);

    let (
        event_loop_id,
        network_process_token,
        network_extension_sender,
        graphics_sender,
        content_command_sender,
        trace_sender,
        embedder_schemes,
    ) = {
        match cmd_rx.recv() {
            Ok(incoming) => match incoming.payload {
                ContentBootstrap {
                    event_loop_id,
                    network_process_token,
                    net_sender,
                    graphics_sender,
                    content_command_sender,
                    trace_sender,
                    embedder_schemes,
                } => (
                    event_loop_id,
                    network_process_token,
                    net_sender,
                    graphics_sender,
                    content_command_sender,
                    trace_sender,
                    embedder_schemes,
                ),
                other => {
                    error!("first message must be ContentBootstrap, got: {other:?}");
                    return Err("wrong first message, expected ContentBootstrap".into());
                }
            },
            Err(_) => return Err("command channel closed before ContentBootstrap".into()),
        }
    };

    let mut process = {
        ContentProcess::new(
            event_sender.clone(),
            wasm_signal_sender,
            event_loop_id,
            network_process_token,
            network_extension_sender,
            graphics_sender,
            content_command_sender,
            trace_sender,
            embedder_schemes,
        )
    };

    run_content_message_loop(&cmd_rx, &wasm_rx, &mut process)
}

/// <https://html.spec.whatwg.org/#event-loop-processing-model>
fn run_content_message_loop(
    cmd_rx: &crossbeam_channel::Receiver<ipc::IpcIncoming<Command>>,
    wasm_rx: &crossbeam_channel::Receiver<()>,
    process: &mut ContentProcess,
) -> Result<(), String> {
    // A task already taken from the queue (to compare its enqueue time with
    // the due timers' expiry times) and the expired timers' tasks not yet run.
    let mut pending_task: Option<(Instant, Task)> = None;
    let mut due_timer_tasks: Vec<(Instant, Task)> = Vec::new();
    loop {
        // The event loop chooses between a due timer task and the oldest queued
        // task by time: a timer task is queued at its expiry, so it runs ahead
        // of the tasks enqueued after that time and behind those enqueued
        // before it (the choice of task queue is implementation-defined).
        if pending_task.is_none()
            && let Some(queued) = process.task_queue.take_queued_task()
        {
            pending_task = Some(queued);
        }
        match process.run_steps_after_a_timeout() {
            Ok(mut due) => due_timer_tasks.append(&mut due),
            Err(error) => error!("content error: {error}"),
        }
        // A timer scheduled while an earlier one was due can expire sooner than
        // that earlier one runs, so order each batch by expiry.
        due_timer_tasks.sort_by_key(|(expiry_time, _)| *expiry_time);
        let due_timer_is_next = match (due_timer_tasks.first(), pending_task.as_ref()) {
            (Some((expiry_time, _)), Some((queued_at, _))) => expiry_time <= queued_at,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if due_timer_is_next {
            let (_, timer_task) = due_timer_tasks.remove(0);
            if let Err(error) = process.run_task(timer_task) {
                error!("content error: {error}");
            }
        } else if let Some((_, task)) = pending_task.take() {
            if let Err(error) = process.run_task(task) {
                error!("content error: {error}");
            }
        } else {
            // Nothing is runnable: wait for an input.  The select borrows the
            // process's receivers; this block ends those borrows before the
            // drain below mutates the process.
            {
                // Step 3: "Let taskEndTime be the unsafe shared current time."
                // Step 4: "If oldestTask is not null:"
                // Step 5: "If this is a window event loop that has no runnable task in
                // this event loop's task queues:"
                // Step 6: "If this is a worker event loop:"
                // Note: Steps 3-4 (long task reporting) and step 5 (idle periods) are
                // not implemented, and step 6 does not apply: this event loop is a
                // window event loop.  The loop waits here for the next input: the oldest
                // task on the task queue, a command from the user agent, a WebAssembly
                // result, or the earliest expiry time in the map of active timers.  One
                // task runs per iteration, so a task that queues another task (a message
                // event handler posting a message) does not starve the other inputs.
                let timer_expiry = match process.earliest_timer_expiry_wait() {
                    Some(wait) => crossbeam_channel::after(wait),
                    None => crossbeam_channel::never(),
                };
                let task_queue = process.task_queue.receiver();

                let mut select = crossbeam_channel::Select::new();
                let task_arm = select.recv(&task_queue);
                let wasm_arm = select.recv(wasm_rx);
                let timer_arm = select.recv(&timer_expiry);
                // The command and worker-event channels join the wait only
                // while no task is queued.  Their steps run as soon as they are
                // read, so reading one with tasks already queued would run those
                // steps ahead of them.
                let command_arm = if process.task_queue.is_empty() {
                    Some(select.recv(cmd_rx))
                } else {
                    None
                };
                // The window agent's worker inbox: the registration, posted messages
                // and lifecycle reports of the workers its documents own.  A posted
                // message queues a message task at the worker's Worker object (a
                // task source, so the inbox joins the wait always, like the task
                // queue itself); its handling runs through the owner document's
                // realm.  Worker-owned (nested) workers report to their owner
                // worker agent's own inbox instead.
                let worker_event_arm = select.recv(&process.worker_event_receiver);

                let operation = select.select();
                let arm = operation.index();
                if arm == task_arm {
                    match operation.recv(&task_queue) {
                        Ok(oldest_task) => pending_task = Some(oldest_task),
                        Err(_) => return Ok(()),
                    }
                } else if arm == wasm_arm {
                    match operation.recv(wasm_rx) {
                        Ok(()) => {
                            process.drain_all_pending_wasm_requests();
                            process.drain_wasm_results();

                            // <https://html.spec.whatwg.org/#perform-a-microtask-checkpoint>
                            // Wasm compilation results resolve promises, so run a
                            // microtask checkpoint after they are processed.
                            if let Err(error) = process.perform_microtask_checkpoint() {
                                error!("microtask checkpoint after wasm failed: {error}");
                            }
                        }
                        Err(_) => return Ok(()),
                    }
                } else if arm == timer_arm {
                    // The expiry only wakes the loop: the next iteration's reap
                    // runs the expired timers' tasks.
                    if let Err(error) = operation.recv(&timer_expiry) {
                        error!("failed to receive the timer expiry signal: {error}");
                    }
                } else if Some(arm) == command_arm {
                    match operation.recv(cmd_rx) {
                        Ok(incoming) => match process.handle_command(incoming.payload) {
                            Ok(true) => {}
                            Ok(false) => return Ok(()),
                            Err(error) => error!("content error: {error}"),
                        },
                        Err(_) => return Ok(()),
                    }
                } else if arm == worker_event_arm {
                    match operation.recv(&process.worker_event_receiver) {
                        Ok(event) => {
                            if let Err(error) = process.handle_worker_event(event) {
                                error!("worker event error: {error}");
                            }
                        }
                        Err(_) => return Ok(()),
                    }
                }
            }
        }
        // A script that ran in this iteration may have created a popup with
        // `window.open`; build its content-process record before the next input.
        if let Err(error) = process.drain_new_traversable_documents() {
            error!("failed to drain new traversable documents: {error}");
        }
    }
}

pub fn run_content_process_from_args() -> Result<(), String> {
    let token = content_token_from_args()?;
    // The embedder passes a bootstrap token via `--content-token` (see
    // user_agent's ContentExtensionManifest); connect to it to receive the
    // parent↔content channels.
    run_content_process(token.unwrap_or_default())
}
/// Build the MessageEvent for the `message`/`messageerror` event fired by
/// the window post message steps (steps 8.4 and 8.7), with the message
/// attributes and the trusted flag + timestamp of a user-agent-fired event.
/// The caller fires it via <https://dom.spec.whatwg.org/#concept-event-fire>.
fn build_message_event(
    settings: &mut EnvironmentSettingsObject,
    event_type: &str,
    origin: String,
    source: Option<JsObject>,
    data: JsValue,
    ports: Vec<JsObject>,
) -> Result<MessageEvent, String> {
    let time_millis = settings.current_time_millis();
    let ec = &mut settings.realm_execution_context;
    let message_event = crate::html::MessageEvent::new(
        event_type.to_owned(),
        crate::html::MessageEventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
            data,
            origin,
            last_event_id: String::new(),
            source,
            ports,
        },
        ec,
    );
    let event_object =
        create_interface_instance::<crate::js::Types, MessageEvent>(message_event, ec)
            .map_err(|error| format!("failed to create MessageEvent: {error:?}"))?;
    let message_event: MessageEvent = ec
        .with_object_any(&event_object)
        .and_then(|data| data.downcast_ref::<MessageEvent>().cloned())
        .ok_or_else(|| String::from("event_object is not a MessageEvent"))?;
    // <https://dom.spec.whatwg.org/#concept-event-fire>
    // Events fired by the user agent are trusted and carry the current time.
    *message_event.event.is_trusted.borrow_mut(ec) = true;
    *message_event.event.time_stamp.borrow_mut(ec) = time_millis;
    Ok(message_event)
}

/// <https://dom.spec.whatwg.org/#concept-event-fire>
/// Fire a pre-built event at the realm's Window: build the event path and
/// dispatch (the fire-event algorithm with the event already created and
/// initialized).
fn fire_event_at_window(
    settings: &mut EnvironmentSettingsObject,
    event: &crate::dom::Event,
) -> Result<(), String> {
    let ec = &mut settings.realm_execution_context;
    let window_target = ec
        .with_object_any(&ec.realm_global_object())
        .and_then(|data| data.downcast_ref::<crate::html::Window>().cloned())
        .map(|window| window.get_event_target(ec))
        .ok_or_else(|| String::from("target window not found"))?;
    let path = simple_path(&window_target, ec);
    dispatch_with_path(ec, &path, event)
        .map(|_| ())
        .map_err(|error| format!("failed to dispatch event: {error:?}"))
}

pub(crate) fn queue_a_file_system_task(
    task_queue: &crate::html::event_loop::TaskQueue,
    document_id: DocumentId,
    task: FileSystemTask,
) {
    task_queue.queue_a_task(crate::html::event_loop::Task::RunFileSystem { document_id, task });
}
