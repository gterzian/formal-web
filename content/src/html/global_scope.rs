use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    slice::from_ref,
    vec::Vec,
};

use super::windowproxy::{WindowProxy, WindowProxyBacking, same_content_process_backing};
use super::{
    BrowsingContextCreation, ChannelMessaging, CreatedBrowsingContextAndDocument,
    SandboxingFlagSet, Window, create_a_new_browsing_context_and_document,
    environment_settings_object::{EnvironmentSettingsObject, Origin},
};

use super::timers::TimerRealm;

use super::workers::dedicated_worker_agent::{
    OwnedWorkerChannel, WorkerChannelMessage, WorkerEvent, WorkerMessageQueue,
};

use blitz_dom::BaseDocument;
use blitz_traits::NodeId;
use ipc::IpcSender;
use ipc_messages::content::{
    CanvasId, Command as ContentCommand, DocumentId, Event as ContentEvent, EventLoopId,
    ImageElementId, NavigableId, WindowTimerKey, WorkerId,
};
use ipc_messages::media::{MediaPipelineId, VideoPaintId};
use ipc_messages::network::Request as NetworkRequest;
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, JsTypesGcExt, PromiseResolvers, gc_struct};
use log::{debug, error};
use uuid::Uuid;

use super::event_loop::{EventLoopTaskSources, Task};
use crate::dom::event::EventTarget;
use crate::filesystem::realm::FileSystemRealm;
use crate::html::document_providers::{DocumentProviders, PaintDirty};
use crate::html::images_processing_model::{
    self, DecodeSettlement, ImageAttributes, ImageRegistry, ImageUpdateEnvironment,
    PendingImageDataUpdate,
};
use crate::indexeddb::IdbFactory;
use crate::js::{Engine, Types};
use crate::storage::StorageManager;
use crate::webidl::Callback;
use crate::webidl::dom_exception::encoding_error_value;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// The weak back-link to a node's platform object.  V8 uses the engine's
/// weak reflector so a dropped wrapper can be collected; Boa's reflector is a
/// strong `JsObject` and stays traced (Boa has no exposed weak wrapper).
#[cfg(v8_backend)]
type NodeReflector = <Types as JsTypesGcExt>::Reflector;
#[cfg(boa_backend)]
type NodeReflector = JsObject;

/// The shared (document_id, node_id) → CanvasId registry held by both
/// GlobalScope and ContentProcess.
pub(crate) type CanvasRegistry = Rc<RefCell<HashMap<(DocumentId, NodeId), CanvasId>>>;

/// The shared (document_id, node_id) → VideoPaintId registry.
pub(crate) type VideoPaintRegistry = HashMap<(DocumentId, NodeId), VideoPaintId>;

/// The media pipelines each document's `<video>` elements created.
pub(crate) type MediaPipelineRegistry = HashMap<DocumentId, Vec<MediaPipelineId>>;

/// Documents created by `window.open`, keyed by document id.  The realm and
/// document exist before `window.open` returns; the content process drains this
/// map to build its own records for them.
pub(crate) type NewDocumentRegistry =
    HashMap<DocumentId, (EnvironmentSettingsObject, Rc<RefCell<BaseDocument>>)>;

fn timer_debug_enabled() -> bool {
    std::env::var_os("FORMAL_WEB_DEBUG_TIMERS").is_some()
}

fn collect_subtree_node_ids(document: &BaseDocument, node_id: NodeId, node_ids: &mut Vec<NodeId>) {
    let Some(node) = document.get_node(node_id) else {
        return;
    };
    node_ids.push(node_id);
    for child_id in node.children.iter().copied() {
        collect_subtree_node_ids(document, child_id, node_ids);
    }
}

fn log_timer_debug(message: impl AsRef<str>) {
    if timer_debug_enabled() {
        debug!("[timer-debug][global] {}", message.as_ref());
    }
}

/// <https://html.spec.whatwg.org/#global-object>
#[derive(Debug, Clone, Copy)]
pub enum GlobalScopeKind {
    /// <https://html.spec.whatwg.org/#window>
    Window,
    /// <https://html.spec.whatwg.org/#the-workerglobalscope-common-interface>
    Worker,
}

/// <https://html.spec.whatwg.org/#global-object>
#[gc_struct]
pub struct CachedNodeObject {
    /// <https://dom.spec.whatwg.org/#interface-node>
    #[ignore_trace]
    pub node_id: NodeId,

    /// <https://webidl.spec.whatwg.org/#dfn-platform-object>
    #[cfg(v8_backend)]
    #[ignore_trace]
    pub reflector: NodeReflector,

    /// Boa's reflector is a strong `JsObject`, so it must stay traced.
    #[cfg(boa_backend)]
    pub reflector: NodeReflector,
}

/// A cached WindowProxy for a navigable, keyed by navigable id.  The cache
/// lives on the realm's GlobalScope so the same WindowProxy JS object is
/// returned for `event.source`, `iframe.contentWindow`, and `window.open`
/// results referring to the same navigable.  The same entry also records the
/// iframe node whose content navigable the WindowProxy backs (the
/// `contentWindow` binding resolves the navigable from the element's node
/// id).  `window_proxy` is the domain WindowProxy whose backing cell carries
/// the navigable's active Window; `js_object` is the ECMAScript Proxy
/// wrapping the platform object that is handed to JavaScript.
/// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
#[gc_struct]
pub struct CachedWindowProxy {
    /// <https://html.spec.whatwg.org/#navigable>
    #[ignore_trace]
    pub navigable_id: ipc_messages::content::NavigableId,

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    /// The domain WindowProxy (the platform object's data, shared with the
    /// platform object created from it via the backing cell); `None` until
    /// the proxy for the navigable is first created.
    pub window_proxy: Option<WindowProxy>,

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    /// The JS object handed to JavaScript (the ECMAScript Proxy wrapping the
    /// window proxy's platform object); `None` until the realm first
    /// accesses the window.
    pub js_object: Option<JsObject>,

    /// <https://html.spec.whatwg.org/#content-navigable>
    /// The iframe element's node id in this realm's document when the
    /// navigable is that element's content navigable.
    #[ignore_trace]
    pub iframe_node_id: Option<NodeId>,
}

/// <https://html.spec.whatwg.org/#list-of-animation-frame-callbacks>
#[gc_struct]
pub struct AnimationFrameCallback {
    /// <https://html.spec.whatwg.org/#animation-frame-callback-identifier>
    #[ignore_trace]
    pub handle: u32,

    /// <https://webidl.spec.whatwg.org/#idl-callback-function>
    pub callback: Callback,
}

/// The resolving functions of one `decode()` promise.
/// <https://html.spec.whatwg.org/#dom-img-decode>
#[gc_struct]
struct PendingImageDecode {
    /// The identity the processing model uses for the `<img>` element.
    #[ignore_trace]
    element_id: ImageElementId,
    /// The identity of the current request the promise waits on, or `None`
    /// until the microtask queued at `decode()` step 2 reads it
    /// (<https://html.spec.whatwg.org/#dom-img-decode>).
    #[ignore_trace]
    request_id: Option<u64>,
    /// The promise's resolving and rejecting functions.
    resolvers: PromiseResolvers<Types>,
}

/// <https://html.spec.whatwg.org/#timers>
#[gc_struct]
pub enum TimerHandler {
    Function {
        /// <https://webidl.spec.whatwg.org/#idl-callback-function>
        callback: Callback,
    },
    String {
        /// <https://html.spec.whatwg.org/#timerhandler>
        #[ignore_trace]
        source: String,
    },
}

/// <https://html.spec.whatwg.org/#timers>
#[gc_struct]
pub struct WindowTimer {
    /// <https://html.spec.whatwg.org/#map-of-settimeout-and-setinterval-ids>
    #[ignore_trace]
    pub id: u32,

    /// <https://html.spec.whatwg.org/#run-steps-after-a-timeout>
    #[ignore_trace]
    pub timer_key: WindowTimerKey,

    /// <https://html.spec.whatwg.org/#timerhandler>
    pub handler: TimerHandler,

    /// <https://html.spec.whatwg.org/#timers>
    pub arguments: Vec<JsValue>,

    /// <https://html.spec.whatwg.org/#timers>
    #[ignore_trace]
    pub repeat: bool,

    /// <https://html.spec.whatwg.org/#timers>
    #[ignore_trace]
    pub timeout_ms: u32,
}

/// <https://html.spec.whatwg.org/#global-object>
#[gc_struct]
pub struct GlobalScope {
    /// <https://html.spec.whatwg.org/#global-object>
    #[ignore_trace]
    pub kind: GlobalScopeKind,

    /// <https://html.spec.whatwg.org/#concept-document-window>
    /// The DOM document the global scope resolves nodes against.  The outer
    /// `Rc<RefCell<..>>` slot is shared across every `GlobalScope` clone so a
    /// step-6 window reuse (a new document taking over an existing realm) can
    /// re-point it for all clones.
    #[ignore_trace]
    document: Rc<RefCell<Rc<RefCell<BaseDocument>>>>,

    /// <https://dom.spec.whatwg.org/#interface-document>
    document_object: GcCell<Option<JsObject>>,

    /// <https://html.spec.whatwg.org/#dom-location>
    location_object: GcCell<Option<JsObject>>,

    /// WindowProxy cache entries for navigables (and the iframe node each
    /// navigable is the content navigable of), keyed by navigable id.
    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    window_proxies: GcCell<Vec<CachedWindowProxy>>,

    /// <https://webidl.spec.whatwg.org/#dfn-platform-object>
    node_objects: GcCell<Vec<CachedNodeObject>>,

    /// Node ids whose wrapper the engine collected, shared with every
    /// reflector finalizer this realm installs.
    #[ignore_trace]
    collected_node_ids: Rc<RefCell<Vec<NodeId>>>,

    /// Node ids an operation detached from this realm's document.
    #[ignore_trace]
    detached_candidates: Rc<RefCell<Vec<NodeId>>>,

    /// <https://html.spec.whatwg.org/#animation-frame-callback-identifier>
    #[ignore_trace]
    animation_frame_callback_identifier: Cell<u32>,

    /// <https://html.spec.whatwg.org/#list-of-animation-frame-callbacks>
    animation_frame_callbacks: GcCell<Vec<AnimationFrameCallback>>,

    /// <https://html.spec.whatwg.org/#timers>
    #[ignore_trace]
    timer_callback_identifier: Cell<u32>,

    /// <https://html.spec.whatwg.org/#map-of-settimeout-and-setinterval-ids>
    window_timers: GcCell<Vec<WindowTimer>>,

    /// <https://html.spec.whatwg.org/#timer-nesting-level>
    #[ignore_trace]
    current_timer_nesting_level: Cell<Option<u32>>,

    /// <https://html.spec.whatwg.org/#task-source>
    #[ignore_trace]
    task_sources: Rc<RefCell<Option<EventLoopTaskSources>>>,

    /// <https://html.spec.whatwg.org/#perform-a-microtask-checkpoint>
    #[ignore_trace]
    pub(crate) performing_microtask_checkpoint: Rc<Cell<bool>>,

    /// <https://html.spec.whatwg.org/#concept-navigable>
    #[ignore_trace]
    source_navigable_id: Rc<Cell<Option<NavigableId>>>,

    /// <https://html.spec.whatwg.org/#responsible-event-loop>
    /// The id of this global object's responsible event loop (its relevant
    /// agent's event loop), set by the content process at document creation.
    #[ignore_trace]
    event_loop_id: Rc<Cell<Option<ipc_messages::content::EventLoopId>>>,

    /// The environment id net uses to own this realm's file system state and
    /// the File System model's `Environments` element.
    #[ignore_trace]
    file_system_environment_id: Rc<Cell<Option<ipc_messages::content::EventLoopId>>>,

    /// The id of the worker this global scope belongs to, when the global
    /// object is a worker global scope.  The timer machinery uses it to
    /// schedule and route the realm's timers (a worker realm has no
    /// document).
    #[ignore_trace]
    worker_id: Rc<Cell<Option<WorkerId>>>,

    /// Per-realm channel messaging state (ports, message queues, transfer
    /// state), created lazily on first port use.
    channel_messaging: GcCell<Option<ChannelMessaging>>,

    /// TLA trace sender for the MessagePort spec, set by the content process
    /// at document creation (mirrors the `event_sender` wiring).
    #[ignore_trace]
    trace_sender: Rc<RefCell<Option<verification::TraceSender>>>,

    /// <https://html.spec.whatwg.org/#parent-navigable>
    /// The parent of this document's navigable in the navigable tree.
    /// None indicates a top-level traversable.
    #[ignore_trace]
    parent_traversable_id: Rc<Cell<Option<NavigableId>>>,

    /// <https://html.spec.whatwg.org/#traversable-navigable>
    /// The top-level traversable for this navigable tree.
    #[ignore_trace]
    top_level_traversable_id: Rc<Cell<Option<NavigableId>>>,

    /// <https://html.spec.whatwg.org/#concept-document>
    /// The document id for the document associated with this global scope.
    #[ignore_trace]
    document_id: Rc<RefCell<Option<DocumentId>>>,

    /// Sender for content-to-user-agent IPC events (e.g. navigation requests).
    #[ignore_trace]
    event_sender: Rc<RefCell<Option<IpcSender<ContentEvent>>>>,

    /// The content process's own command sender, used to receive the tasks
    /// the network process queues for Indexed Database operations.
    #[ignore_trace]
    content_command_sender: Rc<RefCell<Option<IpcSender<ContentCommand>>>>,

    /// Captured `[SameObject]` IDBFactory for the `indexedDB` getter (<https://w3c.github.io/IndexedDB/#dom-windoworworkerglobalscope-indexeddb>).
    indexed_db: GcCell<Option<IdbFactory>>,

    /// The content process's shared Indexed Database id counter so ids are
    /// unique across the realms' factories in the trace.
    #[ignore_trace]
    indexed_db_next_id: Rc<RefCell<Rc<Cell<u64>>>>,

    /// The realm's File System and File API script-object state.
    file_system_realm: GcCell<Option<FileSystemRealm>>,

    /// Captured [SameObject] StorageManager for navigator.storage.
    storage_manager_object: GcCell<Option<JsObject>>,

    /// <https://w3c.github.io/FileAPI/#BlobURLStore>
    #[ignore_trace]
    blob_url_store: Rc<RefCell<HashMap<String, crate::fileapi::Blob>>>,

    /// The channel to the worker inbox of the event loop that owns the
    /// workers this realm spawns — that loop runs this realm (the window
    /// agent's main loop, or a dedicated worker agent's own event loop):
    /// the Worker constructor registers the worker's handle here, and the
    /// worker's posted messages and lifecycle reports arrive here.  Set by
    /// the owner loop before any of this realm's scripts can spawn a
    /// worker.
    /// <https://html.spec.whatwg.org/#run-a-worker>
    #[ignore_trace]
    worker_owner_inbox: Rc<RefCell<Option<crossbeam_channel::Sender<WorkerEvent>>>>,

    /// The network partition key of the fetches this realm's workers make:
    /// the event loop id of the similar-origin window agent of this realm's
    /// agent cluster (a dedicated worker shares the network partition of its
    /// owner's window event loop).
    /// <https://html.spec.whatwg.org/#run-a-worker>
    #[ignore_trace]
    network_partition_event_loop_id: Rc<Cell<Option<EventLoopId>>>,

    /// The direct sender to the net extension, used by the script fetches of
    /// the workers this realm spawns.
    #[ignore_trace]
    network_extension_sender: Rc<RefCell<Option<IpcSender<NetworkRequest>>>>,

    /// The token net uses to authorize IndexedDB storage keys for this content process.
    #[ignore_trace]
    network_process_token: Rc<Cell<Option<Uuid>>>,

    /// The dedicated workers this realm owns (it created their Worker
    /// platform objects): each worker's owner-side delivery state — its
    /// Worker object's event target and the message queue its posted
    /// messages flow through (see `OwnedWorkerChannel`).  A GcCell of a
    /// Vec, not a HashMap, because the GC trace impls cover Vec but not
    /// HashMap.
    owned_workers: GcCell<Vec<OwnedWorkerChannel>>,

    /// Registry of documents created by `window.open`.  `ContentProcess` sets
    /// one `Rc` on every realm it creates; `GlobalScope` inserts, the process
    /// drains.
    #[ignore_trace]
    new_document_registry: Rc<RefCell<Option<Rc<RefCell<NewDocumentRegistry>>>>>,

    /// Shared registry mapping (document_id, node_id) → VideoPaintId.
    /// Set by `ContentProcess` during document creation so that both
    /// `resource_selection_algorithm` (to insert) and
    /// `ContentProcess::build_frame_composition_metadata` (to read) share
    /// the same `Rc`.
    #[ignore_trace]
    video_paint_registry: Rc<RefCell<Option<Rc<RefCell<VideoPaintRegistry>>>>>,

    /// Shared registry of the media pipelines each document's `<video>`
    /// elements created, keyed by document id. Set by `ContentProcess` during
    /// document creation so the media element load algorithm can record a
    /// pipeline and `ContentProcess::destroy_document` can destroy the
    /// document's pipelines with it.
    #[ignore_trace]
    media_pipeline_registry: Rc<RefCell<Option<Rc<RefCell<MediaPipelineRegistry>>>>>,

    /// Shared registry mapping (document_id, node_id) → CanvasId. Set by
    /// `ContentProcess` during document creation so that both
    /// `HTMLCanvasElement.transferControlToOffscreen` (to insert) and
    /// `ContentProcess::build_frame_composition_metadata` (to read) share
    /// the same `Rc`.
    #[ignore_trace]
    canvas_registry: Rc<RefCell<Option<CanvasRegistry>>>,

    /// Direct sender to the graphics process (composition + media).
    #[ignore_trace]
    graphics_sender: Rc<RefCell<Option<IpcSender<ipc_messages::graphics::GraphicsCommand>>>>,

    /// Monotonic-clock reading captured at the same moment as
    /// `epoch_anchor_wall_ms`; together they convert monotonic readings to
    /// epoch-relative milliseconds (HR Time "estimated monotonic time of the
    /// Unix epoch"). Set by `ContentProcess` during document creation so
    /// worker realms spawned from this realm can convert their animation
    /// frame timestamps.
    #[ignore_trace]
    epoch_anchor: Rc<std::cell::Cell<Option<std::time::Instant>>>,
    /// Wall-clock milliseconds since the Unix epoch at the moment
    /// `epoch_anchor` was captured.
    #[ignore_trace]
    epoch_anchor_wall_ms: Rc<std::cell::Cell<Option<f64>>>,

    /// <https://html.spec.whatwg.org/#concept-settings-object-time-origin>
    /// The time origin of the document's environment settings object: a
    /// synchronous resolve pass measures animation time from it, as
    /// `update_the_rendering` does.
    #[ignore_trace]
    document_time_origin: Rc<Cell<Option<std::time::Instant>>>,

    /// The image processing model state shared with `ContentProcess`, so the
    /// `<img>` IDL members can read the current request's state.
    #[ignore_trace]
    image_registry: Rc<RefCell<Option<Rc<RefCell<ImageRegistry>>>>>,

    /// The document's providers, from which the realm reads the document's
    /// base URL, partition and origin and starts the image fetch.
    #[ignore_trace]
    document_providers: Rc<RefCell<Option<Rc<DocumentProviders>>>>,

    /// The `decode()` promises whose image request is not decoded yet.
    pending_image_decodes: GcCell<Vec<PendingImageDecode>>,

    /// The document's pending paint work, shared with `ContentDocument`: a
    /// script that mutates only canvas/offscreen state (no DOM mutation) asks
    /// for a repaint here so the next update-the-rendering re-runs blitz and
    /// rebuilds the frame composition (which picks up a newly registered
    /// canvas embed site).
    #[ignore_trace]
    paint_dirty: Rc<RefCell<Option<Rc<PaintDirty>>>>,

    /// <https://html.spec.whatwg.org/#concept-environment-creation-url>
    /// The creation URL of this window's Document.
    #[ignore_trace]
    creation_url: Rc<RefCell<Option<url_crate::Url>>>,

    /// <https://html.spec.whatwg.org/#concept-settings-object-origin>
    /// The structured origin of this global's environment settings object.
    /// For an about:blank document this is the inherited creator origin (the
    /// URL's own origin is opaque), so origin comparisons must read this, not
    /// the creation URL.
    #[ignore_trace]
    origin: Rc<RefCell<Option<Origin>>>,

    /// Stable storage key for a non-sandboxed `file:` document or its
    /// `about:srcdoc` children.
    #[ignore_trace]
    file_storage_key: Rc<RefCell<Option<String>>>,

    /// <https://html.spec.whatwg.org/#active-sandboxing-flag-set>
    #[ignore_trace]
    active_sandboxing_flag_set: Rc<RefCell<SandboxingFlagSet>>,

    /// Consolidated wasm state (pending requests, resolvers, counter).
    #[cfg(all(boa_backend, feature = "wasm"))]
    wasm_state: Option<crate::wasm::WasmState>,
}

impl GlobalScope {
    /// The realm-independent part of a global scope: the document and the
    /// shared state the realm wiring fills in (document object, creation URL,
    /// origin, active sandboxing flag set, timers).
    pub fn new(
        kind: GlobalScopeKind,
        document: Rc<RefCell<BaseDocument>>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            kind,
            document: Rc::new(RefCell::new(document)),
            document_object: gc_cell_new(None, ec),
            location_object: gc_cell_new(None, ec),
            window_proxies: gc_cell_new(Vec::new(), ec),
            node_objects: gc_cell_new(Vec::new(), ec),
            collected_node_ids: Rc::new(RefCell::new(Vec::new())),
            detached_candidates: Rc::new(RefCell::new(Vec::new())),
            animation_frame_callback_identifier: Cell::new(0),
            animation_frame_callbacks: gc_cell_new(Vec::new(), ec),
            timer_callback_identifier: Cell::new(0),
            window_timers: gc_cell_new(Vec::new(), ec),
            current_timer_nesting_level: Cell::new(None),
            task_sources: Rc::new(RefCell::new(None)),
            performing_microtask_checkpoint: Rc::new(Cell::new(false)),
            source_navigable_id: Rc::new(Cell::new(None)),
            event_loop_id: Rc::new(Cell::new(None)),
            file_system_environment_id: Rc::new(Cell::new(None)),
            worker_id: Rc::new(Cell::new(None)),
            channel_messaging: gc_cell_new(None, ec),
            trace_sender: Rc::new(RefCell::new(None)),
            parent_traversable_id: Rc::new(Cell::new(None)),
            top_level_traversable_id: Rc::new(Cell::new(None)),
            document_id: Rc::new(RefCell::new(None)),
            event_sender: Rc::new(RefCell::new(None)),
            content_command_sender: Rc::new(RefCell::new(None)),
            indexed_db: gc_cell_new(None, ec),
            indexed_db_next_id: Rc::new(RefCell::new(Rc::new(Cell::new(1)))),
            file_system_realm: gc_cell_new(None, ec),
            storage_manager_object: gc_cell_new(None, ec),
            blob_url_store: Rc::new(RefCell::new(HashMap::new())),
            worker_owner_inbox: Rc::new(RefCell::new(None)),
            network_partition_event_loop_id: Rc::new(Cell::new(None)),
            network_extension_sender: Rc::new(RefCell::new(None)),
            network_process_token: Rc::new(Cell::new(None)),
            owned_workers: gc_cell_new(Vec::new(), ec),

            new_document_registry: Rc::new(RefCell::new(None)),
            video_paint_registry: Rc::new(RefCell::new(None)),
            media_pipeline_registry: Rc::new(RefCell::new(None)),
            canvas_registry: Rc::new(RefCell::new(None)),
            graphics_sender: Rc::new(RefCell::new(None)),
            epoch_anchor: Rc::new(std::cell::Cell::new(None)),
            epoch_anchor_wall_ms: Rc::new(std::cell::Cell::new(None)),
            paint_dirty: Rc::new(RefCell::new(None)),
            document_time_origin: Rc::new(Cell::new(None)),
            image_registry: Rc::new(RefCell::new(None)),
            document_providers: Rc::new(RefCell::new(None)),
            pending_image_decodes: gc_cell_new(Vec::new(), ec),

            creation_url: Rc::new(RefCell::new(None)),
            origin: Rc::new(RefCell::new(None)),
            file_storage_key: Rc::new(RefCell::new(None)),
            active_sandboxing_flag_set: Rc::new(RefCell::new(SandboxingFlagSet::default())),
            #[cfg(all(boa_backend, feature = "wasm"))]
            wasm_state: Some(crate::wasm::WasmState::new(ec)),
        }
    }

    fn next_timer_id(&self, ec: &mut dyn ExecutionContext<Types>) -> u32 {
        let timers = self.window_timers.borrow(ec);
        let mut handle = self.timer_callback_identifier.get();

        loop {
            handle = handle.wrapping_add(1);
            if handle == 0 {
                continue;
            }
            if timers.iter().all(|entry| entry.id != handle) {
                break;
            }
        }

        drop(timers);
        self.timer_callback_identifier.set(handle);
        handle
    }

    fn next_timer_key(&self) -> Result<WindowTimerKey, String> {
        Ok(WindowTimerKey::new())
    }

    pub(crate) fn document(&self) -> Rc<RefCell<BaseDocument>> {
        self.document.borrow().clone()
    }

    /// <https://html.spec.whatwg.org/#initialise-the-document-object> step 6
    /// Re-point this realm's associated Document, origin and creation URL at a
    /// new document that is taking over the (reused) Window: the DOM document
    /// the global scope resolves nodes against, the stored platform Document
    /// object, the document-scoped bookkeeping (document id, creation URL), and
    /// the per-document caches (node wrappers, location) so the new document's
    /// nodes resolve to fresh wrappers and `location` reflects the new URL.
    pub(crate) fn repoint_document(
        &self,
        document: Rc<RefCell<BaseDocument>>,
        document_object: JsObject,
        document_id: DocumentId,
        creation_url: url_crate::Url,
        origin: Origin,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        *self.document.borrow_mut() = document;
        self.document_object.borrow_mut(ec).replace(document_object);
        self.node_objects.borrow_mut(ec).clear();
        self.collected_node_ids.borrow_mut().clear();
        self.detached_candidates.borrow_mut().clear();
        self.location_object.borrow_mut(ec).take();
        self.document_id.borrow_mut().replace(document_id);
        self.creation_url.borrow_mut().replace(creation_url);
        self.set_origin(origin);
    }

    pub(crate) fn set_navigation_info(
        &self,
        source_navigable_id: NavigableId,
        event_sender: IpcSender<ContentEvent>,
    ) {
        self.source_navigable_id.set(Some(source_navigable_id));
        self.event_sender.borrow_mut().replace(event_sender);
    }

    /// Set the content-to-user-agent event sender of a worker realm's global
    /// scope (a worker has no navigable, so no source navigable id).
    pub(crate) fn set_event_sender(&self, event_sender: IpcSender<ContentEvent>) {
        self.event_sender.borrow_mut().replace(event_sender);
    }

    pub(crate) fn set_navigable_hierarchy(
        &self,
        parent_traversable_id: Option<NavigableId>,
        top_level_traversable_id: NavigableId,
    ) {
        self.parent_traversable_id.set(parent_traversable_id);
        self.top_level_traversable_id
            .set(Some(top_level_traversable_id));
    }

    pub(crate) fn parent_traversable_id(&self) -> Option<NavigableId> {
        self.parent_traversable_id.get()
    }

    pub(crate) fn top_level_traversable_id(&self) -> Option<NavigableId> {
        self.top_level_traversable_id.get()
    }

    pub(crate) fn source_navigable_id(&self) -> Option<NavigableId> {
        self.source_navigable_id.get()
    }

    pub(crate) fn set_event_loop_id(&self, event_loop_id: ipc_messages::content::EventLoopId) {
        self.event_loop_id.set(Some(event_loop_id));
    }

    pub(crate) fn event_loop_id(&self) -> Option<ipc_messages::content::EventLoopId> {
        self.event_loop_id.get()
    }

    pub(crate) fn set_file_system_environment_id(
        &self,
        environment_id: ipc_messages::content::EventLoopId,
    ) {
        self.file_system_environment_id.set(Some(environment_id));
    }

    pub(crate) fn file_system_environment_id(&self) -> Option<ipc_messages::content::EventLoopId> {
        self.file_system_environment_id.get()
    }

    pub(crate) fn worker_id(&self) -> Option<WorkerId> {
        self.worker_id.get()
    }

    /// Set the TLA trace sender for the MessagePort spec.
    pub(crate) fn set_trace_sender(&self, sender: Option<verification::TraceSender>) {
        *self.trace_sender.borrow_mut() = sender;
    }

    pub(crate) fn trace_sender(&self) -> Option<verification::TraceSender> {
        self.trace_sender.borrow().clone()
    }

    /// The per-realm channel messaging state, created on first use.
    pub(crate) fn channel_messaging(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<ChannelMessaging> {
        let event_loop_id = self.event_loop_id()?;
        let existing = self.channel_messaging.borrow(ec).clone();
        if let Some(existing) = existing {
            return Some(existing);
        }
        let created = ChannelMessaging::new(
            event_loop_id,
            self.trace_sender(),
            self.task_sources().ok()?.task_queue(),
            ec,
        );
        self.channel_messaging.set(Some(created.clone()), ec);
        Some(created)
    }

    /// <https://html.spec.whatwg.org/#task-source>
    pub(crate) fn set_task_sources(
        &self,
        document_id: DocumentId,
        task_sources: EventLoopTaskSources,
    ) {
        self.document_id.borrow_mut().replace(document_id);
        *self.task_sources.borrow_mut() = Some(task_sources);
    }

    /// Wire a worker realm's global scope to its own agent's event loop:
    /// its task sources (the worker's own task queue and timer map) and
    /// worker id (a worker realm has no document).
    /// <https://html.spec.whatwg.org/#task-source>
    pub(crate) fn set_worker_task_sources(
        &self,
        worker_id: WorkerId,
        task_sources: EventLoopTaskSources,
    ) {
        self.worker_id.set(Some(worker_id));
        *self.task_sources.borrow_mut() = Some(task_sources);
    }

    pub(crate) fn document_id(&self) -> Option<DocumentId> {
        *self.document_id.borrow()
    }

    pub(crate) fn set_document_id(&self, document_id: DocumentId) {
        self.document_id.borrow_mut().replace(document_id);
    }

    pub(crate) fn event_sender(&self) -> Option<IpcSender<ContentEvent>> {
        self.event_sender.borrow().clone()
    }

    /// Set the content process's own command sender for Indexed Database tasks.
    pub(crate) fn set_content_command_sender(&self, sender: IpcSender<ContentCommand>) {
        self.content_command_sender.borrow_mut().replace(sender);
    }

    /// The content process's own command sender for Indexed Database tasks, if set.
    pub(crate) fn content_command_sender(&self) -> Option<IpcSender<ContentCommand>> {
        self.content_command_sender.borrow().clone()
    }

    /// Return the realm's cached IDBFactory, creating it on first access for the `indexedDB` getter (<https://w3c.github.io/IndexedDB/#dom-windoworworkerglobalscope-indexeddb>).
    pub(crate) fn indexed_db(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<IdbFactory, Types> {
        if let Some(factory) = self.indexed_db.get(ec) {
            return Ok(factory);
        }
        let factory = IdbFactory::create(ec, self.indexed_db_next_id())?;
        self.indexed_db.set(Some(factory.clone()), ec);
        Ok(factory)
    }

    pub(crate) fn set_indexed_db_next_id(&self, next_id: Rc<Cell<u64>>) {
        *self.indexed_db_next_id.borrow_mut() = next_id;
    }

    pub(crate) fn indexed_db_next_id(&self) -> Rc<Cell<u64>> {
        Rc::clone(&self.indexed_db_next_id.borrow())
    }

    /// Return the realm's cached IDBFactory without creating one.
    pub(crate) fn existing_indexed_db(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<IdbFactory> {
        self.indexed_db.get(ec)
    }

    /// Return the realm's File System state, creating it on first access.
    pub(crate) fn file_system_realm(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> FileSystemRealm {
        if let Some(realm) = self.file_system_realm.get(ec) {
            return realm;
        }
        let realm = FileSystemRealm::new(ec);
        self.file_system_realm.set(Some(realm.clone()), ec);
        realm
    }

    pub(crate) fn blob_url_store(&self) -> Rc<RefCell<HashMap<String, crate::fileapi::Blob>>> {
        Rc::clone(&self.blob_url_store)
    }

    /// <https://w3c.github.io/FileAPI/#add-an-entry>
    pub(crate) fn add_blob_url(&self, blob: crate::fileapi::Blob) -> String {
        let origin = self
            .origin()
            .map(|origin| origin.serialization())
            .unwrap_or_else(|| String::from("null"));
        let url = format!("blob:{origin}/{}", Uuid::new_v4());
        self.blob_url_store.borrow_mut().insert(url.clone(), blob);
        url
    }

    /// <https://w3c.github.io/FileAPI/#removeTheEntry>
    pub(crate) fn remove_blob_url(&self, url: &str) {
        self.blob_url_store.borrow_mut().remove(url);
    }

    /// Return the realm's cached StorageManager object for `navigator.storage`.
    pub(crate) fn storage_manager_object(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        if let Some(object) = self.storage_manager_object.get(ec) {
            return Ok(object);
        }
        let object = crate::webidl::bindings::create_interface_instance::<Types, StorageManager>(
            StorageManager::new(),
            ec,
        )?;
        self.storage_manager_object.set(Some(object.clone()), ec);
        Ok(object)
    }

    /// Set the channel to the worker inbox of the event loop that owns the
    /// workers this realm spawns: where they register and report.
    pub(crate) fn set_worker_owner_inbox(
        &self,
        worker_owner_inbox: crossbeam_channel::Sender<WorkerEvent>,
    ) {
        *self.worker_owner_inbox.borrow_mut() = Some(worker_owner_inbox);
    }

    /// The channel to the worker inbox of the event loop that owns the
    /// workers this realm spawns, if set.
    pub(crate) fn worker_owner_inbox(&self) -> Option<crossbeam_channel::Sender<WorkerEvent>> {
        self.worker_owner_inbox.borrow().clone()
    }

    /// Set the network partition key of the fetches this realm's workers
    /// make (the event loop id of the agent cluster's similar-origin window
    /// agent).
    pub(crate) fn set_network_partition_event_loop_id(&self, event_loop_id: EventLoopId) {
        self.network_partition_event_loop_id
            .set(Some(event_loop_id));
    }

    /// The network partition key of the fetches this realm's workers make,
    /// if set.
    pub(crate) fn network_partition_event_loop_id(&self) -> Option<EventLoopId> {
        self.network_partition_event_loop_id.get()
    }

    /// Set the direct sender to the net extension, used by the script
    /// fetches of the workers this realm spawns.
    pub(crate) fn set_network_extension_sender(&self, sender: IpcSender<NetworkRequest>) {
        self.network_extension_sender.borrow_mut().replace(sender);
    }

    /// The direct sender to the net extension, if set.
    pub(crate) fn network_extension_sender(&self) -> Option<IpcSender<NetworkRequest>> {
        self.network_extension_sender.borrow().clone()
    }

    pub(crate) fn set_network_process_token(&self, token: Uuid) {
        self.network_process_token.set(Some(token));
    }

    pub(crate) fn network_process_token(&self) -> Option<Uuid> {
        self.network_process_token.get()
    }

    /// <https://html.spec.whatwg.org/#dedicated-workers-and-the-worker-interface>
    /// The Worker constructor registers the worker this realm owns: the
    /// record holds the event target the messages the worker posts back
    /// fire at, and a message queue that starts disabled.
    pub(crate) fn register_owned_worker(
        &self,
        worker_id: WorkerId,
        worker_target: EventTarget,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let mut owned_workers = self.owned_workers.borrow_mut(ec);
        if owned_workers
            .iter()
            .any(|record| record.worker_id == worker_id)
        {
            return;
        }
        owned_workers.push(OwnedWorkerChannel {
            worker_target,
            worker_id,
            queue: Rc::new(RefCell::new(WorkerMessageQueue::default())),
        });
    }

    /// <https://html.spec.whatwg.org/#dedicated-workers-and-the-worker-interface>
    /// Mirror a Worker platform object's reflector onto the event target
    /// this realm registered for it (see `register_owned_worker`).  The
    /// message and error events of the worker fire at that registered event
    /// target, which was cloned from the Worker before its wrapper existed;
    /// EventTarget clones share their listener state but not their reflector
    /// slot, so without this the events' `target` would not resolve to the
    /// Worker object.  Called when the Worker wrapper's reflector is set
    /// (`try_set_event_target_reflector`).
    pub(crate) fn sync_owned_worker_reflector(
        &self,
        worker_id: WorkerId,
        reflector: JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        // The record's target lives in the cell; the reflector slot is
        // written through `store_js_object` (it converts the rooted handle
        // into a cppgc edge and may allocate), so the target is cloned out,
        // updated with no cell borrow live, and written back under a borrow
        // held only for the assignment.
        let Some(mut worker_target) = self
            .owned_workers
            .borrow(ec)
            .iter()
            .find(|record| record.worker_id == worker_id)
            .map(|record| record.worker_target.clone())
        else {
            return;
        };
        ec.store_js_object(&mut worker_target.reflector, reflector);
        let mut owned_workers = self.owned_workers.borrow_mut(ec);
        if let Some(record) = owned_workers
            .iter_mut()
            .find(|record| record.worker_id == worker_id)
        {
            record.worker_target = worker_target;
        }
    }

    /// The Worker object's event target of a worker this realm owns, if
    /// any: the target the message and error events of that worker fire at.
    pub(crate) fn owned_worker_event_target(
        &self,
        worker_id: WorkerId,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<EventTarget> {
        self.owned_workers
            .borrow(ec)
            .iter()
            .find(|record| record.worker_id == worker_id)
            .map(|record| record.worker_target.clone())
    }

    /// <https://html.spec.whatwg.org/#message-port-post-message-steps>
    /// The owner's event loop received a message a worker this realm owns
    /// posted: when the worker's message queue is enabled the message is
    /// queued as a message task (firing a message event at the worker's
    /// Worker object); otherwise it waits in the queue until the queue is
    /// enabled (run-a-worker step 12.14, or the first onmessage handler on
    /// the Worker object).  A worker this realm no longer owns drops the
    /// message.
    pub(crate) fn handle_worker_posted_message(
        &self,
        worker_id: WorkerId,
        payload: WorkerChannelMessage,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let queue_task = {
            let mut owned_workers = self.owned_workers.borrow_mut(ec);
            let Some(record) = owned_workers
                .iter_mut()
                .find(|record| record.worker_id == worker_id)
            else {
                return;
            };
            let mut queue = record.queue.borrow_mut();
            if queue.enabled {
                Some(payload)
            } else {
                queue.pending.push_back(payload);
                None
            }
        };
        if let Some(payload) = queue_task {
            self.queue_worker_message_task(worker_id, payload);
        }
    }

    /// <https://html.spec.whatwg.org/#messageeventtarget>
    /// Enable the message queue of a worker this realm owns (run-a-worker
    /// step 12.14, or the first onmessage handler on its Worker object): the
    /// messages the worker posted while the queue was disabled now fire as
    /// message tasks, in order.
    pub(crate) fn enable_owned_worker_messages(
        &self,
        worker_id: WorkerId,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let pending: Vec<WorkerChannelMessage> = {
            let mut owned_workers = self.owned_workers.borrow_mut(ec);
            let Some(record) = owned_workers
                .iter_mut()
                .find(|record| record.worker_id == worker_id)
            else {
                return;
            };
            let mut queue = record.queue.borrow_mut();
            queue.enabled = true;
            queue.pending.drain(..).collect()
        };
        for payload in pending {
            self.queue_worker_message_task(worker_id, payload);
        }
    }

    /// Queue one message a worker this realm owns posted as a message task
    /// on this realm's event loop, firing a message event at the worker's
    /// Worker object.
    fn queue_worker_message_task(&self, worker_id: WorkerId, payload: WorkerChannelMessage) {
        let Ok(task_sources) = self.task_sources() else {
            error!("realm has no task sources; dropping worker message");
            return;
        };
        task_sources
            .task_queue()
            .queue_a_task(Task::RunWorkerOutboundMessage { worker_id, payload });
    }

    /// <https://html.spec.whatwg.org/#terminate-a-worker>
    /// A worker this realm owns closed: drop its channel registry entry,
    /// discarding the messages that had not yet fired (terminate-a-worker
    /// step 4 empties the queue of the port the worker's implicit port is
    /// entangled with; run-a-worker step 12.20 disentangles the worker's
    /// ports).
    pub(crate) fn discard_owned_worker(
        &self,
        worker_id: WorkerId,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let mut owned_workers = self.owned_workers.borrow_mut(ec);
        owned_workers.retain(|record| record.worker_id != worker_id);
    }

    /// <https://html.spec.whatwg.org/#event-loop-processing-model>
    pub(crate) fn task_sources(&self) -> Result<EventLoopTaskSources, String> {
        self.task_sources
            .borrow()
            .clone()
            .ok_or_else(|| String::from("event loop task sources are not installed"))
    }

    pub(crate) fn document_object(&self, ec: &mut dyn ExecutionContext<Types>) -> Option<JsObject> {
        self.document_object.borrow(ec).clone()
    }

    pub(crate) fn store_document_object(
        &self,
        object: JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.document_object.borrow_mut(ec).replace(object);
    }

    pub(crate) fn location_object(&self, ec: &mut dyn ExecutionContext<Types>) -> Option<JsObject> {
        self.location_object.borrow(ec).clone()
    }

    pub(crate) fn store_location_object(
        &self,
        object: JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.location_object.borrow_mut(ec).replace(object);
    }

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    /// Returns the (domain WindowProxy, JS object) pair cached for the
    /// navigable, if any.
    pub(crate) fn cached_window_proxy_state(
        &self,
        navigable_id: ipc_messages::content::NavigableId,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> (Option<WindowProxy>, Option<JsObject>) {
        let mut state = (None, None);
        for entry in self.window_proxies.borrow(ec).iter() {
            if entry.navigable_id == navigable_id {
                state = (entry.window_proxy.clone(), entry.js_object.clone());
            }
        }
        state
    }

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    pub(crate) fn cache_window_proxy(
        &self,
        navigable_id: ipc_messages::content::NavigableId,
        window_proxy: WindowProxy,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let mut entries = self.window_proxies.borrow_mut(ec);
        match entries
            .iter_mut()
            .find(|entry| entry.navigable_id == navigable_id)
        {
            Some(entry) => {
                if entry.window_proxy.is_none() {
                    entry.window_proxy = Some(window_proxy);
                }
            }
            None => entries.push(CachedWindowProxy {
                navigable_id,
                window_proxy: Some(window_proxy),
                js_object: None,
                iframe_node_id: None,
            }),
        }
    }

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    pub(crate) fn cache_window_proxy_object(
        &self,
        navigable_id: ipc_messages::content::NavigableId,
        js_object: JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let mut entries = self.window_proxies.borrow_mut(ec);
        match entries
            .iter_mut()
            .find(|entry| entry.navigable_id == navigable_id)
        {
            Some(entry) => {
                if entry.js_object.is_none() {
                    entry.js_object = Some(js_object);
                }
            }
            None => entries.push(CachedWindowProxy {
                navigable_id,
                window_proxy: None,
                js_object: Some(js_object),
                iframe_node_id: None,
            }),
        }
    }

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    /// Re-point the backing of every cached WindowProxy for a navigable.
    /// `create_window_proxy` seeds the backing when a same-process Window
    /// becomes known; navigation commit calls this with
    /// `WindowProxyBacking::CrossContentProcess` when the navigable's active
    /// document was created in another content process, or with
    /// `WindowProxyBacking::SameContentProcess` when the navigation stays in
    /// this process.  The backing cell is shared with the platform objects
    /// created from the cached clones, so the traps read the new backing.
    pub(crate) fn set_window_proxy_backing(
        &self,
        navigable_id: ipc_messages::content::NavigableId,
        backing: WindowProxyBacking,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let proxies: Vec<WindowProxy> = self
            .window_proxies
            .borrow(ec)
            .iter()
            .filter(|entry| entry.navigable_id == navigable_id)
            .filter_map(|entry| entry.window_proxy.clone())
            .collect();
        for proxy in proxies {
            proxy.set_backing(backing.clone(), ec);
        }
    }

    /// <https://html.spec.whatwg.org/#content-navigable>
    /// Look up the content navigable registered for an iframe node id in
    /// this realm's document.
    pub(crate) fn content_navigable_for_iframe(
        &self,
        node_id: NodeId,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<ipc_messages::content::NavigableId> {
        self.window_proxies
            .borrow(ec)
            .iter()
            .find(|entry| entry.iframe_node_id == Some(node_id))
            .map(|entry| entry.navigable_id)
    }

    /// <https://html.spec.whatwg.org/#create-a-new-child-navigable>
    /// Registers the iframe node -> content navigable mapping used by the
    /// `contentWindow` getter, and caches the navigable's WindowProxy with
    /// the child document's Window (created in this process) as its backing,
    /// so the `contentWindow` binding hands out a locally-backed WindowProxy.
    pub(crate) fn register_iframe_content_navigable(
        &self,
        node_id: NodeId,
        navigable_id: ipc_messages::content::NavigableId,
        local_window: Option<(Window, JsObject)>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Clone the current entry state out of the cell before creating the
        // window proxy (which allocates and must not run under the cell
        // borrow).
        let existing = {
            let entries = self.window_proxies.borrow(ec);
            entries
                .iter()
                .find(|entry| entry.navigable_id == navigable_id)
                .cloned()
        };

        // A node can only be the content navigable of one element.
        {
            let mut entries = self.window_proxies.borrow_mut(ec);
            for entry in entries.iter_mut() {
                if entry.iframe_node_id == Some(node_id) {
                    entry.iframe_node_id = None;
                }
            }
        }

        let window_proxy = if existing
            .as_ref()
            .and_then(|entry| entry.window_proxy.as_ref())
            .is_some()
        {
            None
        } else {
            let backing = match local_window {
                Some((window, js_object)) => same_content_process_backing(window, js_object),
                None => WindowProxyBacking::CrossContentProcess,
            };
            Some(WindowProxy::new(navigable_id, backing, ec))
        };

        let mut entries = self.window_proxies.borrow_mut(ec);
        match entries
            .iter_mut()
            .find(|entry| entry.navigable_id == navigable_id)
        {
            Some(entry) => {
                entry.iframe_node_id = Some(node_id);
                if entry.window_proxy.is_none() {
                    entry.window_proxy = window_proxy;
                }
            }
            None => entries.push(CachedWindowProxy {
                navigable_id,
                window_proxy,
                js_object: None,
                iframe_node_id: Some(node_id),
            }),
        }
        Ok(())
    }

    /// Unregisters the iframe node -> content navigable mapping: the content
    /// half of step 3 of
    /// <https://html.spec.whatwg.org/#destroy-a-child-navigable> ("Set
    /// container's content navigable to null"), run by the iframe element's
    /// removing steps.
    pub(crate) fn unregister_iframe_content_navigable(
        &self,
        node_id: NodeId,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let mut entries = self.window_proxies.borrow_mut(ec);
        for entry in entries.iter_mut() {
            if entry.iframe_node_id == Some(node_id) {
                entry.iframe_node_id = None;
            }
        }
    }

    pub(crate) fn cached_node_object(
        &self,
        node_id: NodeId,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<JsObject> {
        // The cache is sorted by node id; clone the weak reflector out before
        // upgrading (an upgrade is an engine call, which must not run under a
        // cell borrow).
        let reflector = {
            let entries = self.node_objects.borrow(ec);
            let index = entries
                .binary_search_by_key(&node_id, |entry| entry.node_id)
                .ok()?;
            entries[index].reflector.clone()
        };
        <Types as JsTypesGcExt>::upgrade_reflector(ec, &reflector)
    }

    pub(crate) fn cache_node_object(
        &self,
        node_id: NodeId,
        object: JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let collected_node_ids = Rc::clone(&self.collected_node_ids);
        let reflector = <Types as JsTypesGcExt>::create_reflector_with_finalizer(
            ec,
            &object,
            Box::new(move || collected_node_ids.borrow_mut().push(node_id)),
        );
        let mut entries = self.node_objects.borrow_mut(ec);
        let entry = CachedNodeObject { node_id, reflector };
        match entries.binary_search_by_key(&node_id, |entry| entry.node_id) {
            Ok(index) => entries[index] = entry,
            Err(index) => entries.insert(index, entry),
        }
    }

    pub(crate) fn queue_detached_candidates(&self, node_ids: &[NodeId]) {
        self.detached_candidates
            .borrow_mut()
            .extend_from_slice(node_ids);
    }

    fn cached_node_reflector(
        &self,
        node_id: NodeId,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<NodeReflector> {
        let entries = self.node_objects.borrow(ec);
        let index = entries
            .binary_search_by_key(&node_id, |entry| entry.node_id)
            .ok()?;
        Some(entries[index].reflector.clone())
    }

    /// Resolves the collected and detached candidates into detached subtrees
    /// whose nodes no live wrapper reaches, clears their cache entries, and
    /// returns the roots with the subtree ids the caller must clear from
    /// content-level registries before dropping them.
    pub(crate) fn take_detached_root_subtrees(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<(NodeId, Vec<NodeId>)> {
        let collected = std::mem::take(&mut *self.collected_node_ids.borrow_mut());
        let detached = std::mem::take(&mut *self.detached_candidates.borrow_mut());

        for node_id in collected.iter().copied() {
            let Some(reflector) = self.cached_node_reflector(node_id, ec) else {
                continue;
            };
            if <Types as JsTypesGcExt>::upgrade_reflector(ec, &reflector).is_none() {
                self.node_objects
                    .borrow_mut(ec)
                    .retain(|entry| entry.node_id != node_id);
            }
        }

        let document = self.document();
        let mut roots = Vec::new();
        let mut seen_roots = HashSet::new();
        {
            let document = document.borrow();
            for node_id in collected.into_iter().chain(detached) {
                if document.get_node(node_id).is_none() {
                    continue;
                }
                let mut root_id = node_id;
                while let Some(parent_id) = document.get_node(root_id).and_then(|node| node.parent)
                {
                    root_id = parent_id;
                }
                if root_id != crate::dom::document_node_id(&document) && seen_roots.insert(root_id)
                {
                    roots.push(root_id);
                }
            }
        }

        let mut droppable = Vec::new();
        let mut dropped_node_ids = HashSet::new();
        for root_id in roots {
            let subtree_ids = {
                let document = document.borrow();
                let mut subtree_ids = Vec::new();
                collect_subtree_node_ids(&document, root_id, &mut subtree_ids);
                subtree_ids
            };

            let mut live_wrapper_found = false;
            for node_id in subtree_ids.iter().copied() {
                let Some(reflector) = self.cached_node_reflector(node_id, ec) else {
                    continue;
                };
                if <Types as JsTypesGcExt>::upgrade_reflector(ec, &reflector).is_some() {
                    live_wrapper_found = true;
                    break;
                }
            }
            if live_wrapper_found {
                continue;
            }

            dropped_node_ids.extend(subtree_ids.iter().copied());
            droppable.push((root_id, subtree_ids));
        }

        if !dropped_node_ids.is_empty() {
            self.node_objects
                .borrow_mut(ec)
                .retain(|entry| !dropped_node_ids.contains(&entry.node_id));
            let mut entries = self.window_proxies.borrow_mut(ec);
            for entry in entries.iter_mut() {
                if entry
                    .iframe_node_id
                    .is_some_and(|node_id| dropped_node_ids.contains(&node_id))
                {
                    entry.iframe_node_id = None;
                }
            }
        }

        droppable
    }

    /// Clone every cached node wrapper out of the cache, for teardown walks
    /// that must clear per-node state without holding the cell borrow.
    pub(crate) fn cached_node_objects(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<JsObject> {
        // Clone the weak reflectors out before upgrading (upgrading is an
        // engine call and must not run under a cell borrow).  Entries whose
        // wrapper was collected contribute nothing.
        let reflectors: Vec<_> = self
            .node_objects
            .borrow(ec)
            .iter()
            .map(|entry| entry.reflector.clone())
            .collect();
        reflectors
            .into_iter()
            .filter_map(|reflector| <Types as JsTypesGcExt>::upgrade_reflector(ec, &reflector))
            .collect()
    }

    /// <https://html.spec.whatwg.org/#dom-animationframeprovider-requestanimationframe>
    pub(crate) fn request_animation_frame(
        &self,
        callback: Callback,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> u32 {
        let callbacks = self.animation_frame_callbacks.borrow(ec);
        let mut handle = self.animation_frame_callback_identifier.get();

        loop {
            handle = handle.wrapping_add(1);
            if handle == 0 {
                continue;
            }
            if callbacks.iter().all(|entry| entry.handle != handle) {
                break;
            }
        }

        drop(callbacks);
        self.animation_frame_callback_identifier.set(handle);
        self.animation_frame_callbacks
            .borrow_mut(ec)
            .push(AnimationFrameCallback { handle, callback });
        handle
    }

    /// <https://html.spec.whatwg.org/#timer-nesting-level>
    pub(crate) fn current_timer_nesting_level(&self) -> Option<u32> {
        self.current_timer_nesting_level.get()
    }

    /// <https://html.spec.whatwg.org/#timer-nesting-level>
    pub(crate) fn set_current_timer_nesting_level(
        &self,
        nesting_level: Option<u32>,
    ) -> Option<u32> {
        let previous = self.current_timer_nesting_level.get();
        self.current_timer_nesting_level.set(nesting_level);
        previous
    }

    /// <https://html.spec.whatwg.org/#timer-initialisation-steps>
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn timer_initialization_steps(
        &self,
        previous_id: Option<u32>,
        handler: TimerHandler,
        arguments: Vec<JsValue>,
        repeat: bool,
        timeout_ms: u32,
        nesting_level: u32,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Result<u32, String> {
        // Note: This helper continues the `timer initialization steps` algorithm at the `GlobalScope`-owned pieces. The mixin implementation already handled the preliminary timeout conversion, clamping, and task setup.

        // Step 3: "If previousId was given, let id be previousId; otherwise, let id be an implementation-defined integer that is greater than zero and does not already exist in global's map of setTimeout and setInterval IDs."
        let timer_id = previous_id.unwrap_or_else(|| self.next_timer_id(ec));

        // Step 13: "Set uniqueHandle to the result of running steps after a timeout given global, \"setTimeout/setInterval\", timeout, and completionStep."
        // Note: The content process main thread runs the in-parallel steps of "run steps
        // after a timeout"; recording the expiry time here is what its main loop waits on.
        let timer_key = self.next_timer_key()?;
        log_timer_debug(format!(
            "schedule timer id={} key={} timeout_ms={} nesting={} repeat={} previous_id={:?}",
            timer_id, timer_key, timeout_ms, nesting_level, repeat, previous_id
        ));
        let realm = match self.worker_id() {
            Some(worker_id) => TimerRealm::Worker(worker_id),
            None => TimerRealm::Document(self.document_id().ok_or_else(|| {
                String::from("window timer scheduled without an associated document")
            })?),
        };
        self.task_sources()?.run_steps_after_a_timeout(
            realm,
            timer_key,
            timeout_ms,
            timer_id,
            nesting_level,
        );

        // Step 14: "Set global's map of setTimeout and setInterval IDs[id] to uniqueHandle."
        let mut timers = self.window_timers.borrow_mut(ec);
        if let Some(index) = timers.iter().position(|entry| entry.id == timer_id) {
            timers.remove(index);
        }
        timers.push(WindowTimer {
            id: timer_id,
            timer_key,
            handler,
            arguments,
            repeat,
            timeout_ms,
        });

        // Step 15: "Return id."
        Ok(timer_id)
    }

    /// <https://html.spec.whatwg.org/#dom-cleartimeout>
    pub(crate) fn clear_timer(&self, timer_id: u32, ec: &mut dyn ExecutionContext<Types>) {
        // Note: This is the shared storage helper used by both `clearTimeout()` and `clearInterval()`.

        // Step 1: "Remove this's map of setTimeout and setInterval IDs[id]."
        let removed_timer = {
            let mut timers = self.window_timers.borrow_mut(ec);
            timers
                .iter()
                .position(|entry| entry.id == timer_id)
                .map(|index| timers.remove(index))
        };
        let Some(removed_timer) = removed_timer else {
            return;
        };
        log_timer_debug(format!(
            "clear timer id={} key={}",
            removed_timer.id, removed_timer.timer_key
        ));
        let Ok(task_sources) = self.task_sources() else {
            return;
        };
        task_sources.remove_active_timer(removed_timer.timer_key);
    }

    /// <https://html.spec.whatwg.org/#timer-initialisation-steps>
    pub(crate) fn window_timer(
        &self,
        timer_id: u32,
        timer_key: WindowTimerKey,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<WindowTimer> {
        // Note: This model-local lookup exposes the stored `(id, uniqueHandle)` registration so the queued timer task can check whether the timer still exists and still maps to the same handle before running the handler.
        self.window_timers
            .borrow(ec)
            .iter()
            .find(|entry| entry.id == timer_id && entry.timer_key == timer_key)
            .cloned()
    }

    /// <https://html.spec.whatwg.org/#timer-initialisation-steps>
    pub(crate) fn complete_window_timer(
        &self,
        timer_id: u32,
        timer_key: WindowTimerKey,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Result<(), String> {
        // Note: This helper continues the queued timer task after the handler and the stale-handle checks have already run inside `EnvironmentSettingsObject::run_window_timer`.
        let timer = self.window_timer(timer_id, timer_key, ec);
        let Some(timer) = timer else {
            log_timer_debug(format!(
                "complete timer id={} key={} skipped_missing",
                timer_id, timer_key
            ));
            return Ok(());
        };

        log_timer_debug(format!(
            "complete timer id={} key={} repeat={}",
            timer_id, timer_key, timer.repeat
        ));

        // Step 9.12: "Otherwise, remove global's map of setTimeout and setInterval IDs[id]."
        if !timer.repeat {
            self.window_timers
                .borrow_mut(ec)
                .retain(|entry| !(entry.id == timer_id && entry.timer_key == timer_key));
            return Ok(());
        }

        // Step 9.11: "If repeat is true, then perform the timer initialization steps again, given global, handler, timeout, arguments, true, and id."
        let next_nesting_level = self
            .current_timer_nesting_level()
            .unwrap_or(0)
            .saturating_add(1);
        let task_sources = self.task_sources()?;
        let realm = match self.worker_id() {
            Some(worker_id) => TimerRealm::Worker(worker_id),
            None => TimerRealm::Document(self.document_id().ok_or_else(|| {
                String::from("window timer rescheduled without an associated document")
            })?),
        };
        let next_timer_key = self.next_timer_key()?;
        log_timer_debug(format!(
            "reschedule interval id={} old_key={} new_key={} timeout_ms={} nesting={}",
            timer_id, timer_key, next_timer_key, timer.timeout_ms, next_nesting_level
        ));
        task_sources.run_steps_after_a_timeout(
            realm,
            next_timer_key,
            timer.timeout_ms,
            timer_id,
            next_nesting_level,
        );

        let mut timers = self.window_timers.borrow_mut(ec);
        let Some(entry) = timers
            .iter_mut()
            .find(|entry| entry.id == timer_id && entry.timer_key == timer_key)
        else {
            return Ok(());
        };
        entry.timer_key = next_timer_key;
        Ok(())
    }

    pub(crate) fn clear_all_timers(&self, ec: &mut dyn ExecutionContext<Types>) {
        let cleared_timers = self.window_timers.take_all(ec);
        let Ok(task_sources) = self.task_sources() else {
            return;
        };
        for timer in cleared_timers {
            task_sources.remove_active_timer(timer.timer_key);
        }
    }

    /// <https://html.spec.whatwg.org/#creating-a-new-auxiliary-browsing-context>
    pub(crate) fn create_auxiliary_context_document(
        &self,
        parent_engine: Option<&mut Engine>,
        new_traversable_id: NavigableId,
        target_name: Option<String>,
        tracer: &mut verification::TLATracer,
    ) -> Result<CreatedBrowsingContextAndDocument, String> {
        let event_sender = self
            .event_sender()
            .ok_or_else(|| String::from("GlobalScope has no event sender"))?;
        // Step 1: "Let openerTopLevelBrowsingContext be opener's top-level traversable's active
        // browsing context."
        // Step 2: "Let group be openerTopLevelBrowsingContext's group."
        // Step 3: "Assert: group is non-null, as navigating invokes this directly."
        // Note: Runs in the user agent, which the creation request asks for it.
        // Step 4: "Let browsingContext and document be the result of creating a
        // new browsing context and document with opener's active document, null,
        // and group."
        // Note: The creator is this realm's document and the embedder is null;
        // step 7 of <https://html.spec.whatwg.org/#creating-a-new-browsing-context>
        // determines the origin below, and step 9 resolves the agent (in the user
        // agent).  This process runs steps 10, 13, 15 and 22 when the origin is
        // the opener's; otherwise the agent's content process runs them.
        // Step 5: "Set browsingContext's is auxiliary to true."
        // Step 6: "Append browsingContext to group."
        // Note: Runs in the user agent, which the creation request asks for both.
        // Step 7: "Set browsingContext's opener browsing context to opener."
        // Step 8: "Set browsingContext's virtual browsing context group ID to
        //         openerTopLevelBrowsingContext's virtual browsing context group ID."
        // Step 9: "Set browsingContext's opener origin at creation to opener's active
        //         document's origin."
        // Step 10: "Return browsingContext and document."
        // Note: Steps 7-10 run in the user agent, except that step 10's document is
        // the one this process created; steps 8-9 are not implemented (virtual
        // browsing context group ids and opener origins at creation are not
        // tracked).
        // Step 7 of <https://html.spec.whatwg.org/#creating-a-new-browsing-context>:
        // "Let origin be the result of determining the origin given about:blank,
        // sandboxFlags, and creatorOrigin."
        // Note: The about:blank document inherits the opener's origin (the creator
        // origin of this window.open), so the initial about:blank Window can be reused for
        // a later same-origin navigation (step 6 of `initialise-the-document-object`).
        let creator_origin = self.origin();
        // Step 8.9 of <https://html.spec.whatwg.org/#the-rules-for-choosing-a-navigable>: "If sandboxingFlagSet's sandbox propagates to auxiliary browsing contexts flag is set, then all the flags that are set in sandboxingFlagSet must be set in chosen's active browsing context's popup sandboxing flag set."
        // Note: The popup sandboxing flag set is what the initial about:blank
        // document is created with, and it travels with the creation request
        // so the new traversable carries it for its later navigations.
        let active_sandboxing_flag_set = self.active_sandboxing_flag_set();
        let active_sandboxing_flag_set =
            if active_sandboxing_flag_set.propagates_to_auxiliary_contexts() {
                active_sandboxing_flag_set
            } else {
                SandboxingFlagSet::default()
            };
        let opener_navigable_id = self.source_navigable_id().ok_or_else(|| {
            String::from("auxiliary browsing context creation without a source navigable")
        })?;
        create_a_new_browsing_context_and_document(
            new_traversable_id,
            BrowsingContextCreation::Auxiliary {
                opener_navigable_id,
                target_name,
                parent_engine,
                task_sources: self.task_sources()?,
            },
            creator_origin,
            active_sandboxing_flag_set,
            event_sender,
            tracer,
        )
    }

    /// Set the shared new-document registry that both GlobalScope and
    /// ContentProcess access.  ContentProcess sets this on every realm it
    /// creates, so a script's `window.open` can register the popup it creates.
    pub(crate) fn set_new_document_registry(&self, registry: Rc<RefCell<NewDocumentRegistry>>) {
        *self.new_document_registry.borrow_mut() = Some(registry);
    }

    /// The registry this realm shares with its content process, when it has one.
    pub(crate) fn new_document_registry(&self) -> Option<Rc<RefCell<NewDocumentRegistry>>> {
        self.new_document_registry.borrow().clone()
    }

    /// Register a newly-created traversable document in the shared registry.
    /// Returns an error if no registry has been set (caller error).
    pub(crate) fn register_new_traversable_document(
        &self,
        document_id: DocumentId,
        settings: EnvironmentSettingsObject,
        document: Rc<RefCell<BaseDocument>>,
    ) -> Result<(), String> {
        let registry = self
            .new_document_registry
            .borrow()
            .clone()
            .ok_or_else(|| String::from("no new_document_registry set on GlobalScope"))?;
        registry
            .borrow_mut()
            .insert(document_id, (settings, document));
        Ok(())
    }

    /// Set the image processing model state shared with `ContentProcess`, so
    /// the `<img>` IDL members can read the current request's state.
    pub(crate) fn set_image_registry(&self, registry: Rc<RefCell<ImageRegistry>>) {
        self.image_registry.borrow_mut().replace(registry);
    }

    /// The image processing model state, if this realm's document has one.
    pub(crate) fn image_registry(&self) -> Option<Rc<RefCell<ImageRegistry>>> {
        self.image_registry.borrow().clone()
    }

    /// The document's providers, from which the realm reads the document's
    /// base URL, partition and origin and starts the image fetch.
    pub(crate) fn set_document_providers(&self, providers: Rc<DocumentProviders>) {
        self.document_providers.borrow_mut().replace(providers);
    }

    fn document_providers(&self) -> Option<Rc<DocumentProviders>> {
        self.document_providers.borrow().clone()
    }

    /// Records the resolving functions of the promise `decode()` step 1
    /// creates.
    /// <https://html.spec.whatwg.org/#dom-img-decode>
    pub(crate) fn add_pending_image_decode(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
        element_id: ImageElementId,
        resolvers: PromiseResolvers<Types>,
    ) {
        self.pending_image_decodes
            .borrow_mut(ec)
            .push(PendingImageDecode {
                element_id,
                request_id: None,
                resolvers,
            });
    }

    /// The identity the processing model uses for the `<img>` element at
    /// `node_id`, allocated on first use.
    pub(crate) fn image_element_id(&self, node_id: NodeId) -> Option<ImageElementId> {
        let registry = self.image_registry()?;
        let document_id = self.document_id()?;
        let mut registry = registry.borrow_mut();
        Some(registry.element_id(document_id, node_id))
    }

    /// The identities `decode()` step 2.2 and 2.3 read from the element's
    /// current request.
    /// <https://html.spec.whatwg.org/#dom-img-decode>
    pub(crate) fn arm_pending_image_decodes(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
        element_id: ImageElementId,
    ) -> Completion<(), Types> {
        let Some(registry) = self.image_registry() else {
            return Ok(());
        };
        let request_id = {
            let registry = registry.borrow_mut();
            match registry.element_location(element_id) {
                Some((document_id, node_id)) => images_processing_model::current_request_id(
                    &registry.element(document_id, node_id),
                ),
                // The processing model never installed a request for this
                // element, so the request identity `decode()` waits on is the
                // default one (0), which `decode_settlement` rejects.
                None => 0,
            }
        };
        {
            let mut waiters = self.pending_image_decodes.borrow_mut(ec);
            for waiter in waiters.iter_mut() {
                if waiter.element_id == element_id && waiter.request_id.is_none() {
                    waiter.request_id = Some(request_id);
                }
            }
        }
        self.settle_pending_image_decodes(ec, element_id)
    }

    /// <https://html.spec.whatwg.org/#dom-img-decode>
    pub(crate) fn settle_pending_image_decodes(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
        element_id: ImageElementId,
    ) -> Completion<(), Types> {
        let Some(registry) = self.image_registry() else {
            return Ok(());
        };
        let waiters = {
            let registered = self.pending_image_decodes.borrow(ec);
            registered
                .iter()
                .enumerate()
                .filter(|(_, waiter)| waiter.element_id == element_id)
                .filter_map(|(index, waiter)| {
                    waiter
                        .request_id
                        .map(|request_id| (index, request_id, waiter.resolvers.clone()))
                })
                .collect::<Vec<_>>()
        };
        if waiters.is_empty() {
            return Ok(());
        }
        let settlings = {
            let registry = registry.borrow_mut();
            let location = registry.element_location(element_id);
            waiters
                .iter()
                .map(|(_, request_id, _)| match location {
                    Some((document_id, node_id)) => images_processing_model::decode_settlement(
                        &registry,
                        document_id,
                        node_id,
                        *request_id,
                    ),
                    // The element's document went away: the wait ends without
                    // a decode, which `decode()` step 2.3 rejects.
                    None => DecodeSettlement::Reject,
                })
                .collect::<Vec<_>>()
        };
        let mut settled = Vec::new();
        for (index, (waiter_index, _, resolvers)) in waiters.iter().enumerate() {
            match settlings[index] {
                DecodeSettlement::Wait => continue,
                DecodeSettlement::Resolve => {
                    let undefined = ec.value_undefined();
                    ec.call(&resolvers.resolve, &undefined, from_ref(&undefined))?;
                }
                DecodeSettlement::Reject => {
                    reject_with_encoding_error(resolvers, ec)?;
                }
            }
            settled.push(*waiter_index);
        }
        if !settled.is_empty() {
            let mut registered = self.pending_image_decodes.borrow_mut(ec);
            for index in settled.into_iter().rev() {
                registered.remove(index);
            }
        }
        Ok(())
    }

    /// <https://html.spec.whatwg.org/#update-the-image-data>
    pub(crate) fn update_the_image_data_microtask(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
        update: &PendingImageDataUpdate,
    ) -> Completion<(), Types> {
        let Some(registry) = self.image_registry() else {
            return Ok(());
        };
        let Some(providers) = self.document_providers() else {
            return Ok(());
        };
        let Some((_document_id, node_id)) = registry.borrow().element_location(update.element_id)
        else {
            return Ok(());
        };
        let environment = {
            let document = self.document();
            let document = document.borrow();
            let Some(element) = document
                .get_node(node_id)
                .and_then(|node| node.element_data())
            else {
                return Ok(());
            };
            ImageUpdateEnvironment {
                attributes: ImageAttributes::from_element(element),
                base_url: providers.base_url().cloned(),
                partition: providers.partition().clone(),
                origin: providers.partition().origin.clone(),
            }
        };
        {
            let mut registry = registry.borrow_mut();
            images_processing_model::continue_update_the_image_data(
                &mut registry,
                providers.as_ref(),
                &environment,
                update,
            );
        }
        // Steps 10-18 may have replaced the element's current request, which
        // decides the promises waiting on it.
        self.settle_pending_image_decodes(ec, update.element_id)
    }

    pub(crate) fn set_graphics_sender(
        &self,
        sender: IpcSender<ipc_messages::graphics::GraphicsCommand>,
    ) {
        self.graphics_sender.borrow_mut().replace(sender);
    }

    pub(crate) fn graphics_sender(
        &self,
    ) -> Option<IpcSender<ipc_messages::graphics::GraphicsCommand>> {
        self.graphics_sender.borrow().clone()
    }

    /// Set the monotonic-clock anchor shared with the content process, so
    /// worker realms spawned from this realm can convert animation frame
    /// timestamps.
    pub(crate) fn set_epoch_anchor(&self, anchor: std::time::Instant, wall_ms: f64) {
        self.epoch_anchor.set(Some(anchor));
        self.epoch_anchor_wall_ms.set(Some(wall_ms));
    }

    pub(crate) fn epoch_anchor(&self) -> Option<(std::time::Instant, f64)> {
        match (self.epoch_anchor.get(), self.epoch_anchor_wall_ms.get()) {
            (Some(anchor), Some(wall_ms)) => Some((anchor, wall_ms)),
            _ => None,
        }
    }

    /// Set the shared paint work that both GlobalScope and ContentDocument
    /// access. ContentProcess sets this during document creation.
    pub(crate) fn set_paint_dirty(&self, dirty: Rc<PaintDirty>) {
        *self.paint_dirty.borrow_mut() = Some(dirty);
    }

    /// Set the time origin the document's settings object was created with, so
    /// a synchronous resolve pass measures animation time from the same origin
    /// as `update_the_rendering`.
    pub(crate) fn set_document_time_origin(&self, time_origin: std::time::Instant) {
        self.document_time_origin.set(Some(time_origin));
    }

    /// Apply the document's pending style and layout updates, so a script that
    /// reads geometry before the next rendering opportunity reads the document
    /// as it is now rather than as it was at the last resolve pass.
    pub(crate) fn flush_style_and_layout(&self) {
        let Some(paint_dirty) = self.paint_dirty.borrow().clone() else {
            return;
        };
        if !paint_dirty.needs_layout_flush() {
            return;
        }
        let Some(time_origin) = self.document_time_origin.get() else {
            return;
        };

        let document = self.document();
        document
            .borrow_mut()
            .resolve(time_origin.elapsed().as_secs_f64());
        paint_dirty.note_layout_flushed();
    }

    /// Mark the document dirty without mutating the DOM (e.g. registering an
    /// offscreen canvas embed site), so the next update-the-rendering re-runs
    /// blitz and rebuilds the frame composition.
    pub(crate) fn mark_document_dirty(&self) {
        if let Some(dirty) = self.paint_dirty.borrow().as_ref() {
            dirty.note_paint();
        }
    }

    pub(crate) fn allocate_media_pipeline_id(&self) -> ipc_messages::media::MediaPipelineId {
        ipc_messages::media::MediaPipelineId(uuid::Uuid::new_v4())
    }

    /// Set the shared video-paint registry that both GlobalScope and
    /// ContentProcess access. ContentProcess sets this during document
    /// creation so media resources can register paint IDs.
    pub(crate) fn set_video_paint_registry(
        &self,
        registry: Rc<RefCell<HashMap<(DocumentId, NodeId), VideoPaintId>>>,
    ) {
        *self.video_paint_registry.borrow_mut() = Some(registry);
    }

    /// Register a VideoPaintId for a (document_id, node_id) pair.
    /// Returns the existing paint ID if one is already registered, or
    /// inserts and returns the given one.
    pub(crate) fn register_video_paint_id(
        &self,
        document_id: DocumentId,
        node_id: NodeId,
        paint_id: VideoPaintId,
    ) {
        if let Some(registry) = self.video_paint_registry.borrow().as_ref() {
            registry
                .borrow_mut()
                .entry((document_id, node_id))
                .or_insert(paint_id);
        }
    }

    /// Set the shared registry that records the media pipelines each document
    /// created. ContentProcess sets this during document creation so the media
    /// element load algorithm can record its pipeline and document teardown can
    /// destroy it.
    pub(crate) fn set_media_pipeline_registry(
        &self,
        registry: Rc<RefCell<HashMap<DocumentId, Vec<MediaPipelineId>>>>,
    ) {
        *self.media_pipeline_registry.borrow_mut() = Some(registry);
    }

    /// Record a media pipeline as owned by `document_id`, so destroying the
    /// document destroys the pipeline.
    pub(crate) fn register_media_pipeline(
        &self,
        document_id: DocumentId,
        pipeline_id: MediaPipelineId,
    ) {
        if let Some(registry) = self.media_pipeline_registry.borrow().as_ref() {
            registry
                .borrow_mut()
                .entry(document_id)
                .or_default()
                .push(pipeline_id);
        }
    }

    pub(crate) fn set_creation_url(&self, url: url_crate::Url) {
        self.creation_url.borrow_mut().replace(url);
    }

    pub(crate) fn creation_url(&self) -> Option<url_crate::Url> {
        self.creation_url.borrow().clone()
    }

    /// <https://html.spec.whatwg.org/#concept-settings-object-origin>
    pub(crate) fn set_origin(&self, origin: Origin) {
        self.origin.borrow_mut().replace(origin);
    }

    pub(crate) fn set_file_storage_key(&self, value: Option<String>) {
        *self.file_storage_key.borrow_mut() = value;
    }

    pub(crate) fn file_storage_key(&self) -> Option<String> {
        self.file_storage_key.borrow().clone()
    }

    /// <https://html.spec.whatwg.org/#concept-settings-object-origin>
    pub(crate) fn origin(&self) -> Option<Origin> {
        self.origin.borrow().clone()
    }

    /// <https://html.spec.whatwg.org/#active-sandboxing-flag-set>
    pub(crate) fn set_active_sandboxing_flag_set(&self, flags: SandboxingFlagSet) {
        self.active_sandboxing_flag_set.replace(flags);
    }

    /// <https://html.spec.whatwg.org/#active-sandboxing-flag-set>
    pub(crate) fn active_sandboxing_flag_set(&self) -> SandboxingFlagSet {
        *self.active_sandboxing_flag_set.borrow()
    }

    /// Set the shared canvas registry that both GlobalScope and
    /// ContentProcess access. ContentProcess sets this during document
    /// creation so `transferControlToOffscreen` can register canvas ids and
    /// `build_frame_composition_metadata` can read them back.
    pub(crate) fn set_canvas_registry(&self, registry: CanvasRegistry) {
        *self.canvas_registry.borrow_mut() = Some(registry);
    }

    /// The shared canvas registry, present once ContentProcess has set it.
    pub(crate) fn canvas_registry(&self) -> Option<CanvasRegistry> {
        self.canvas_registry.borrow().clone()
    }

    pub(crate) fn cancel_animation_frame(&self, handle: u32, ec: &mut dyn ExecutionContext<Types>) {
        self.animation_frame_callbacks
            .borrow_mut(ec)
            .retain(|entry| entry.handle != handle);
    }

    /// Whether any animation frame callbacks are queued (a pending skeleton
    /// or rAF that will be run at the next rendering opportunity). Used by
    /// `update_the_rendering` to decide whether a render must run even when
    /// the document is otherwise clean — a script-driven animation loop keeps
    /// re-registering callbacks right after they run.
    pub(crate) fn has_pending_animation_frame_callbacks(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> bool {
        !self.animation_frame_callbacks.borrow(ec).is_empty()
    }

    /// <https://html.spec.whatwg.org/#run-the-animation-frame-callbacks>
    pub(crate) fn take_animation_frame_callbacks(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<Callback> {
        let callback_handles: Vec<u32> = self
            .animation_frame_callbacks
            .borrow(ec)
            .iter()
            .map(|entry| entry.handle)
            .collect();

        let mut callbacks = self.animation_frame_callbacks.borrow_mut(ec);
        let mut taken = Vec::with_capacity(callback_handles.len());
        for handle in callback_handles {
            let Some(index) = callbacks.iter().position(|entry| entry.handle == handle) else {
                continue;
            };
            taken.push(callbacks.remove(index).callback.clone());
        }
        taken
    }

    /// Delegation methods to WasmState.
    #[cfg(all(boa_backend, feature = "wasm"))]
    pub(crate) fn next_wasm_request_id(&self) -> u64 {
        self.wasm_state
            .as_ref()
            .map(|state| state.next_request_id())
            .unwrap_or(0)
    }

    #[cfg(all(boa_backend, feature = "wasm"))]
    pub(crate) fn push_pending_request(
        &self,
        request: crate::wasm::PendingRequest,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        if let Some(state) = &self.wasm_state {
            state.push_pending_request(request, ec);
        }
    }

    #[cfg(all(boa_backend, feature = "wasm"))]
    pub(crate) fn store_wasm_resolver(
        &self,
        request_id: u64,
        promise: JsObject,
        resolvers: js_engine::records::PromiseResolvers<Types>,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        if let Some(state) = &self.wasm_state {
            state.store_wasm_resolver(request_id, promise, resolvers, ec);
        }
    }

    #[cfg(all(boa_backend, feature = "wasm"))]
    pub(crate) fn take_pending_wasm_batches(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<(u64, Vec<u8>)> {
        self.wasm_state
            .as_ref()
            .map(|state| state.take_pending_wasm_batches(ec))
            .unwrap_or_default()
    }

    #[cfg(all(boa_backend, feature = "wasm"))]
    pub(crate) fn take_pending_wasm_instantiates(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Vec<(u64, wasmtime::Module)> {
        self.wasm_state
            .as_ref()
            .map(|state| state.take_pending_wasm_instantiates(ec))
            .unwrap_or_default()
    }

    #[cfg(all(boa_backend, feature = "wasm"))]
    pub(crate) fn consume_wasm_request(
        &self,
        request_id: u64,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Option<(JsObject, js_engine::records::PromiseResolvers<Types>)> {
        self.wasm_state
            .as_ref()
            .and_then(|state| state.consume_wasm_request(request_id, ec))
    }
}

/// Rejects one `decode()` promise with the DOMException that step 2.2 and
/// step 2.3 reject with.
/// <https://html.spec.whatwg.org/#dom-img-decode>
fn reject_with_encoding_error(
    resolvers: &PromiseResolvers<Types>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let reason = encoding_error_value(ec);
    let undefined = ec.value_undefined();
    ec.call(&resolvers.reject, &undefined, &[reason])?;
    Ok(())
}
