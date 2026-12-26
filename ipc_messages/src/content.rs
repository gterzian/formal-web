use crate::filesystem::FileSystemTask;
use crate::filesystem::SerializedBlob;
use crate::graphics::DecodedImage;
use crate::media::{VideoEmbedData, VideoPaintId};
use crate::origin::Origin;
use crate::safe_passing_of_structured_data::{PortMessagePayload, PostMessageRequest};
use crate::sandboxing::SandboxingFlagSet;
use anyrender::{
    AntiAliasing, BoxShadowKind, Filter, Glyph, MaskMode, NonUniformRoundedRect, NormalizedCoord,
    Paint, Scene,
    filters::FilterImage,
    recording::{
        BoxShadowCommand, ClipCommand, FillCommand, GlyphRunCommand, LayerCommand,
        MaskLayerCommand, RenderCommand, StrokeCommand,
    },
};

use peniko::Color;
use peniko::FontData;
use peniko::kurbo::{Affine, BezPath, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use uuid::Uuid;
use verification::TraceSender;

macro_rules! uuid_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            pub fn parse_str(value: &str) -> Result<Self, uuid::Error> {
                Uuid::parse_str(value).map(Self)
            }

            pub fn from_u128(value: u128) -> Self {
                Self(Uuid::from_u128(value))
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(formatter)
            }
        }
    };
}

uuid_id!(DocumentFetchId);
uuid_id!(NavigationFetchId);
uuid_id!(EmbedderSchemeFetchId);
uuid_id!(WindowTimerKey);
uuid_id!(EventLoopId);
uuid_id!(BrowsingContextId);
uuid_id!(BrowsingContextGroupId);
uuid_id!(DocumentId);
uuid_id!(AgentClusterId);
uuid_id!(AgentId);
uuid_id!(BeforeUnloadCheckId);
uuid_id!(NavigableId);
uuid_id!(FrameId);
uuid_id!(CanvasId);
uuid_id!(ImagePaintId);
uuid_id!(ImageElementId);
uuid_id!(NavigationId);
uuid_id!(PortId);
uuid_id!(MessageId);
uuid_id!(WorkerId);

impl ImagePaintId {
    /// Dedicated UUIDv5 namespace for `<img>` layer identifiers.
    const LAYER_NAMESPACE: Uuid = Uuid::from_u128(0x6d5f0a1e_9c3b_4f2a_8e7d_1b2c3d4e5f60);

    /// Derive the layer identifier for the `<img>` element at `node_id` in
    /// the document hosted by `navigable_id`. A navigable hosts one document
    /// at a time and a node id is stable for the element's life, so the
    /// identifier is stable across frames and unique within a webview; the
    /// frame-composition builder recomputes it without a side table.
    ///
    /// <https://html.spec.whatwg.org/#htmlimageelement>
    pub fn for_node(navigable_id: NavigableId, node_id: u64) -> Self {
        let name = format!("{}:{node_id}", navigable_id.0);
        Self(Uuid::new_v5(&Self::LAYER_NAMESPACE, name.as_bytes()))
    }
}

/// The cache partition a resource load belongs to: the top-level
/// traversable that owns the document and the document's origin. Two loads
/// that differ in either component never share a decoded-image cache entry.
///
/// <https://html.spec.whatwg.org/#origin>
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResourcePartitionKey {
    pub top_level_traversable: NavigableId,
    pub origin: String,
}

/// Identifies a decoded raster image: the content process-local `Blob` id
/// stamped when the resource was loaded, scoped to the partition it was
/// loaded in.
///
/// <https://html.spec.whatwg.org/#the-img-element>
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageIdentifier {
    pub partition: ResourcePartitionKey,
    pub blob_id: u64,
}

/// A decoded raster image shipped to the graphics process, once per
/// `ImageIdentifier`. The bytes travel in the IPC shared memory map under
/// `data_shmem_key`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredImage {
    pub id: ImageIdentifier,
    pub data_shmem_key: usize,
}

/// Tracks which `ImageIdentifier`s this content process already shipped, so
/// an image's pixels cross the process boundary at most once per identifier.
#[derive(Debug, Default)]
pub struct ImageTransportSender {
    sent_images: HashSet<ImageIdentifier>,
}

impl ImageTransportSender {
    /// Register `id`'s decoded bytes for transport if it has not been sent
    /// before, assigning the next shared-memory key. Returns the
    /// registration and the shmem region to place under that key, or
    /// `None` when the image was already shipped.
    pub fn prepare_image(
        &mut self,
        id: ImageIdentifier,
        encoded_bytes: &[u8],
        next_shmem_key: &mut usize,
    ) -> Option<(RegisteredImage, ipc::IpcSharedRegion)> {
        if !self.sent_images.insert(id.clone()) {
            return None;
        }
        let data_shmem_key = *next_shmem_key;
        *next_shmem_key += 1;
        Some((
            RegisteredImage { id, data_shmem_key },
            ipc::IpcSharedRegion::from_bytes(encoded_bytes),
        ))
    }

    /// Forget images whose document unloaded.  A later document that loads
    /// the same resource gets a fresh `ImageIdentifier` (the blob id is
    /// allocated per fetched request), so these identifiers will not be
    /// registered again.
    pub fn forget_images(&mut self, image_ids: &[ImageIdentifier]) {
        for image_id in image_ids {
            self.sent_images.remove(image_id);
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum ColorScheme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportSnapshot {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub color_scheme: ColorScheme,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraversableViewport {
    pub traversable_id: NavigableId,
    pub viewport: ViewportSnapshot,
    pub offset_x: f32,
    pub offset_y: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchRequest {
    pub handler_id: DocumentFetchId,
    pub url: String,
    pub method: String,
    /// <https://fetch.spec.whatwg.org/#concept-request-header-list>
    pub header_list: Vec<(String, String)>,
    pub body: String,
}

/// A script the embedder asks to run in a document's realm before the
/// document is parsed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserScript {
    pub source: String,
    /// The script runs only in a traversable navigable's document, not in
    /// the documents of its child navigables.
    pub main_frame_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedDocumentResponse {
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchResponse {
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UserNavigationInvolvement {
    None,
    Activation,
    BrowserUi,
}

/// A request to create a browsing context and document, sent by the content
/// process when it cannot finish
/// <https://html.spec.whatwg.org/#creating-a-new-browsing-context> alone.
///
/// The request is separate from `NavigateRequest`: creation is not a
/// navigation, and the navigation an algorithm performs after creating a
/// browsing context travels on its own `NavigationRequested` event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowsingContextCreationRequest {
    /// The navigable the new browsing context runs as.  The content process
    /// allocates it before sending the request, so the creation and any later
    /// navigation of the same navigable name the same id.
    pub navigable_id: NavigableId,
    pub kind: BrowsingContextCreationKind,
    /// <https://html.spec.whatwg.org/#concept-origin>
    /// The origin the content process determined for the new browsing
    /// context's initial `about:blank` document
    /// (<https://html.spec.whatwg.org/#creating-a-new-browsing-context> step 7).
    pub origin: Origin,
    /// The sandboxing flags the new browsing context's document is created
    /// with
    /// (<https://html.spec.whatwg.org/#determining-the-creation-sandboxing-flags>).
    #[serde(default)]
    pub sandboxing_flags: SandboxingFlagSet,
    /// Whether the requesting content process created the initial `about:blank`
    /// document itself.  It does so when the creation origin is the creator's
    /// origin (so the agent cluster is the creator's, whose agent is that
    /// process's); the user agent must then not create a document for the
    /// browsing context.
    pub document_created: bool,
}

/// Which creation algorithm a `BrowsingContextCreationRequest` runs, and
/// therefore which process runs the first step of
/// <https://html.spec.whatwg.org/#creating-a-new-browsing-context>.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BrowsingContextCreationKind {
    /// <https://html.spec.whatwg.org/#create-a-new-child-navigable>: the
    /// content process created the document and the user agent creates the
    /// child navigable's browsing context in the parent's group.
    Child {
        parent_traversable_id: NavigableId,
        content_frame_id: FrameId,
        /// The document the content process created.  No
        /// `CreateBrowsingContextDocument` command is sent for it.
        document_id: DocumentId,
        #[serde(default)]
        target_name: Option<String>,
    },
    /// <https://html.spec.whatwg.org/#creating-a-new-auxiliary-browsing-context>:
    /// a new top-level traversable whose document the content process
    /// created in the opener's realm.
    Auxiliary {
        /// The navigable whose document opened the new one; the user agent
        /// records it as the new browsing context's opener.
        opener_navigable_id: NavigableId,
        document_id: DocumentId,
        #[serde(default)]
        target_name: Option<String>,
    },
    /// <https://html.spec.whatwg.org/#creating-a-new-top-level-browsing-context>:
    /// a new top-level traversable whose agent and document the user agent
    /// creates.  It creates the agent first, then sends
    /// `Command::CreateBrowsingContextDocument` to that agent's content
    /// process for the document-owning steps.
    TopLevel {
        #[serde(default)]
        opener_navigable_id: Option<NavigableId>,
        target_name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateRequest {
    #[serde(default)]
    pub navigation_id: Option<NavigationId>,
    pub source_navigable_id: NavigableId,
    #[serde(default)]
    pub chosen_navigable_id: Option<NavigableId>,
    pub destination_url: String,
    pub target: String,
    pub user_involvement: UserNavigationInvolvement,
    pub noopener: bool,
    /// Referrer policy override for the navigation. `None` means the default referrer
    /// policy from the source document is used.
    pub referrer_policy: Option<String>,
    /// JSON-serialized tokenized features from `window.open()`. `None` means the request
    /// did not originate from `window.open`. Carried to the user agent for popup detection
    /// and browsing context feature setup.
    pub features_json: Option<String>,
    /// The document source of a navigation to the `srcdoc` resource of an
    /// iframe. The user agent answers the navigation with this body instead of
    /// fetching `about:srcdoc`.
    /// <https://html.spec.whatwg.org/#about:srcdoc>
    #[serde(default)]
    pub srcdoc_html: Option<String>,
    /// The sandboxing flags a document created for this navigable is created
    /// with
    /// (<https://html.spec.whatwg.org/#determining-the-creation-sandboxing-flags>);
    /// `None` leaves the target navigable's stored set unchanged.
    #[serde(default)]
    pub sandboxing_flags: Option<SandboxingFlagSet>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeforeUnloadResult {
    pub document_id: DocumentId,
    pub check_id: BeforeUnloadCheckId,
    pub canceled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinalizeNavigation {
    pub document_id: DocumentId,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IframeTraversableRemoval {
    pub parent_traversable_id: NavigableId,
    pub content_navigable_id: NavigableId,
    pub content_frame_id: FrameId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WebviewId(pub NavigableId);

pub fn iframe_target_name(
    parent_traversable_id: NavigableId,
    content_navigable_id: NavigableId,
    content_frame_id: FrameId,
) -> String {
    format!("_iframe|{parent_traversable_id}|{content_navigable_id}|{content_frame_id}")
}

pub fn parse_iframe_target_name(target_name: &str) -> Option<(NavigableId, NavigableId, FrameId)> {
    let payload = target_name.strip_prefix("_iframe|")?;
    let mut parts = payload.split('|');
    let parent_traversable_id = NavigableId::parse_str(parts.next()?).ok()?;
    let content_navigable_id = NavigableId::parse_str(parts.next()?).ok()?;
    let content_frame_id = FrameId::parse_str(parts.next()?).ok()?;
    if parts.next().is_some() {
        return None;
    }

    Some((
        parent_traversable_id,
        content_navigable_id,
        content_frame_id,
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptEvaluationResult {
    pub request_id: u64,
    pub value_json: String,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementClickResult {
    pub request_id: u64,
    #[serde(default)]
    pub error: Option<String>,
}

/// Fire-and-forget clipboard write request.
/// No reply expected — the embedder writes to the system clipboard
/// and does not need to acknowledge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardWriteRequested {
    pub text: String,
}

/// A fetch whose URL scheme the embedder serves itself, sent to the user
/// agent instead of to the net process: the embedder, not the network, is
/// the source of the response, so the fetch never leaves this path.
/// <https://fetch.spec.whatwg.org/#scheme-fetch>
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedderSchemeFetchRequested {
    /// The navigable whose document started the fetch. The user agent maps
    /// it to the top-level traversable it hands the embedder.
    pub navigable_id: NavigableId,
    /// The content-side handler waiting for the response; the user agent
    /// names it again in the `CompleteDocumentFetch` it sends back.
    pub handler_id: DocumentFetchId,
    pub request: FetchRequest,
}

/// A message a document sent to the embedder through the host-message
/// binding on its Window. Fire and forget: the embedder answers, when it
/// answers at all, by evaluating a script in the same navigable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostMessageRequested {
    /// The navigable whose document sent the message.
    pub navigable_id: NavigableId,
    /// The sending document's URL.
    pub url: String,
    pub body: String,
}

/// The parsed title of a top-level document. The content process sends
/// this after parsing a document whose navigable is the top-level
/// traversable; the embedder uses it to label the tab and window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleChanged {
    /// The top-level traversable whose document title changed.
    pub traversable_id: NavigableId,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchEventEntry {
    pub document_id: DocumentId,
    pub event: Vec<u8>,
    /// Prefetched clipboard text attached by the embedder when it detects
    /// a paste shortcut before forwarding the event to content.
    /// Content stores this in a local cache so `ShellProvider::get_clipboard_text`
    /// can return it without a blocking IPC round-trip.
    #[serde(default)]
    pub prefetched_clipboard_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
/// Notifies the user agent of a media pipeline that content already created
/// directly with the media extension. The UA uses this mapping to route
/// incoming video frames to the correct compositor slot.
pub struct RegisterMediaPipeline {
    /// The URL of the media resource to load.
    pub url: String,
    /// The document requesting the load.
    pub document_id: DocumentId,
    /// The traversable containing the media element.
    pub traversable_id: NavigableId,
    /// Pipeline ID assigned by content. Content sends CreatePipeline+Play
    /// directly to the media extension; the UA uses this to route video frames.
    pub pipeline_id: crate::media::MediaPipelineId,
    /// Paint-layer identifier assigned by content for the video element.
    /// Echoed in EmbedSite::Video so the compositor can route frames.
    pub video_paint_id: crate::media::VideoPaintId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EmbedSiteId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmbedBackgroundPolicy {
    Transparent,
    OpaqueWhite,
}

/// Layout properties shared by all embedded content (iframes, video, etc.).
/// Used by the compositor to sort and position embed sites in the parent frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedLayout {
    pub transform: [f64; 6],
    pub clip_bounds: [f64; 4],
    pub z_index: i32,
    pub paint_order: u32,
}

/// An iframe embed site, identified by its child frame id.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IframeEmbedSite {
    pub embed_site_id: EmbedSiteId,
    pub child_frame_id: FrameId,
    pub background_policy: EmbedBackgroundPolicy,
    pub clip_svg_path: String,
    pub layout: EmbedLayout,
}

/// A canvas embed site, identified by its offscreen canvas id. The
/// placeholder `canvas` element's box is the embed site; the graphics
/// process fills it from the committed scene of the transferred
/// `OffscreenCanvas`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanvasEmbedSite {
    pub embed_site_id: EmbedSiteId,
    pub canvas_id: CanvasId,
    pub background_policy: EmbedBackgroundPolicy,
    pub clip_svg_path: String,
    pub layout: EmbedLayout,
}

/// An `<img>` embed site: a rectangle of externally-sourced raster content,
/// positioned by layout and composited as its own layer. `paint_id`
/// identifies the on-screen instance (so two `<img>` elements showing the
/// same URL get two layers); `image_id` identifies the shared decoded
/// texture that layer's one-node scene draws.
///
/// <https://html.spec.whatwg.org/#the-img-element>
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageEmbedData {
    pub embed_site_id: EmbedSiteId,
    pub paint_id: ImagePaintId,
    pub image_id: ImageIdentifier,
    pub background_policy: EmbedBackgroundPolicy,
    pub clip_svg_path: String,
    pub clip_radius: f64,
    pub layout: EmbedLayout,
}

/// A single embed site within a parent document's composition.
/// Iframes, video, offscreen canvas and images are
/// [embedded content](https://html.spec.whatwg.org/#embedded-content)
/// and share the same z-order / paint-order space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EmbedSite {
    Frame(IframeEmbedSite),
    Video(VideoEmbedData),
    Canvas(CanvasEmbedSite),
    Image(ImageEmbedData),
}

impl EmbedSite {
    pub fn layout(&self) -> &EmbedLayout {
        match self {
            EmbedSite::Frame(s) => &s.layout,
            EmbedSite::Video(s) => &s.layout,
            EmbedSite::Canvas(s) => &s.layout,
            EmbedSite::Image(s) => &s.layout,
        }
    }

    pub fn z_index(&self) -> i32 {
        self.layout().z_index
    }

    pub fn paint_order(&self) -> u32 {
        self.layout().paint_order
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FrameCompositionMetadata {
    /// All embedded content (iframes, video) sorted by the content process
    /// in document order. The compositor sorts by z_index / paint_order.
    pub embed_sites: Vec<EmbedSite>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FontIdentifier {
    pub namespace: u64,
    pub blob_id: u64,
    pub index: u32,
}

impl FontIdentifier {
    /// A font's identity within its sender's namespace and the webview the
    /// sender paints into: the webview, the font's bytes and its face index,
    /// mixed into one id.  The receiver deduplicates registrations by this
    /// identifier, so deriving it from the bytes keeps a webview's font table
    /// bounded by the fonts it draws rather than by the number of documents
    /// that painted into it; the webview is part of the hash because one
    /// content process paints into several webviews (`window.open`,
    /// same-origin child navigables), each with its own font table.
    ///
    /// `font_bytes_hash` is [`font_bytes_hash`]'s result; it is passed in so
    /// the caller can cache the O(font size) scan (see
    /// `FontTransportSender`).
    pub fn from_font_data(
        namespace: u64,
        webview: WebviewId,
        font_bytes_hash: u64,
        index: u32,
    ) -> Self {
        let mut hasher = DefaultHasher::new();
        webview.hash(&mut hasher);
        font_bytes_hash.hash(&mut hasher);
        index.hash(&mut hasher);
        Self {
            namespace,
            blob_id: hasher.finish(),
            index,
        }
    }
}

/// The content hash of a font's bytes and face index.  Scanning every font in
/// a paint is what [`FontIdentifier::from_font_data`] must not do per command:
/// the scan is O(font size) and a scene names a font once per text run.
pub fn font_bytes_hash(font_data: &FontData) -> u64 {
    let mut hasher = DefaultHasher::new();
    font_data.data.data().hash(&mut hasher);
    font_data.index.hash(&mut hasher);
    hasher.finish()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredFont {
    pub id: FontIdentifier,
    /// Key into the IPC shared memory map for this font's binary data.
    /// Set by the sender before serialization; the receiver looks up the
    /// font bytes from the shmem map using this key.
    pub data_shmem_key: usize,
}

impl RegisteredFont {
    fn from_font_data(id: FontIdentifier, font_data: &FontData, key: usize) -> (Self, Vec<u8>) {
        (
            Self {
                id,
                data_shmem_key: key,
            },
            font_data.data.data().to_vec(),
        )
    }

    fn into_font_data_from_bytes(self, data: Vec<u8>) -> FontData {
        FontData::new(data.into(), self.id.index)
    }
}

#[derive(Debug, Clone)]
pub struct PreparedScene {
    pub scene: RecordedScene,
    pub registered_fonts: Vec<RegisteredFont>,
    /// Font binary data indexed by each font's `data_shmem_key`.
    /// The caller must place this data into the IPC shared memory map
    /// before sending the `PaintFrame` message.
    pub font_shmem: HashMap<usize, ipc::IpcSharedRegion>,
}

/// The number of font-content hashes the transport sender keeps cached.  The
/// cache only avoids re-scanning a font's bytes once per paint command, so
/// clearing it costs one scan per font the next paint draws.
const CACHED_FONT_HASH_LIMIT: usize = 1024;

#[derive(Debug, Default)]
pub struct FontTransportSender {
    sent_fonts: HashSet<FontIdentifier>,
    /// The content hash of each font blob, keyed by the blob's own allocation
    /// id and face index.  Hashing is O(font size) and a scene names a font
    /// once per text run, so the result is reused across every command of the
    /// paints that share the same `FontData`.
    font_hashes: HashMap<(u64, u32), u64>,
}

impl FontTransportSender {
    /// Assign shmem keys starting from `next_key` and return the font data
    /// alongside the prepared scene.  The caller places the returned font data
    /// into the IPC shared memory map under each font's `data_shmem_key`.
    pub fn prepare_scene(
        &mut self,
        font_namespace: u64,
        painting_webview: WebviewId,
        scene: Scene,
        next_shmem_key: &mut usize,
    ) -> PreparedScene {
        let mut font_ids = Vec::new();
        let mut scene_font_ids = HashMap::new();
        let mut registered_fonts = Vec::new();
        let mut font_shmem: HashMap<usize, ipc::IpcSharedRegion> = HashMap::new();
        if self.font_hashes.len() >= CACHED_FONT_HASH_LIMIT {
            self.font_hashes.clear();
        }
        let FontTransportSender {
            sent_fonts,
            font_hashes,
        } = self;
        let commands = scene
            .commands
            .into_iter()
            .map(|command| {
                SerializableRenderCommand::from_render_command(command, &mut |font_data_ref| {
                    let bytes_hash =
                        *match font_hashes.entry((font_data_ref.data.id(), font_data_ref.index)) {
                            Entry::Occupied(entry) => entry.into_mut(),
                            Entry::Vacant(entry) => entry.insert(font_bytes_hash(font_data_ref)),
                        };
                    let font_id = FontIdentifier::from_font_data(
                        font_namespace,
                        painting_webview,
                        bytes_hash,
                        font_data_ref.index,
                    );
                    let next_scene_font_id = font_ids.len() as u32;
                    let scene_font_id = match scene_font_ids.entry(font_id) {
                        Entry::Occupied(entry) => *entry.get(),
                        Entry::Vacant(entry) => {
                            font_ids.push(font_id);
                            entry.insert(next_scene_font_id);
                            next_scene_font_id
                        }
                    };

                    if sent_fonts.insert(font_id) {
                        let (font, raw_data) =
                            RegisteredFont::from_font_data(font_id, font_data_ref, *next_shmem_key);
                        *next_shmem_key += 1;
                        font_shmem.insert(
                            font.data_shmem_key,
                            ipc::IpcSharedRegion::from_bytes(&raw_data),
                        );
                        registered_fonts.push(font);
                    }

                    scene_font_id
                })
            })
            .collect();

        PreparedScene {
            scene: RecordedScene {
                tolerance: scene.tolerance,
                font_ids,
                commands,
            },
            registered_fonts,
            font_shmem,
        }
    }
}

#[derive(Debug, Default)]
pub struct FontTransportReceiver {
    fonts: HashMap<FontIdentifier, FontData>,
}

impl FontTransportReceiver {
    /// Register fonts, reading each font's binary data from the IPC shared
    /// memory map indexed by `data_shmem_key`.
    pub fn register_fonts(
        &mut self,
        registered_fonts: Vec<RegisteredFont>,
        font_data: &HashMap<usize, Vec<u8>>,
    ) {
        for font in registered_fonts {
            if let Entry::Vacant(entry) = self.fonts.entry(font.id)
                && let Some(data) = font_data.get(&font.data_shmem_key)
            {
                entry.insert(font.into_font_data_from_bytes(data.clone()));
            }
        }
    }

    /// The retained font registrations: how many, and the font bytes they
    /// hold, for the graphics process's retained-surface diagnostic.
    pub fn retained(&self) -> (usize, usize) {
        let bytes = self.fonts.values().map(|font| font.data.data().len()).sum();
        (self.fonts.len(), bytes)
    }

    pub fn resolve_font(&self, font_ids: &[FontIdentifier], scene_font_id: u32) -> FontData {
        // A recorded scene only names font ids the sender resolved, and every
        // font a document sends is registered when its frame is decoded
        // (`FontTransportReceiver::register_fonts`): a scene naming an unknown
        // font is a transport invariant violation, so it fails here by name
        // instead of in vello's `FontRef::from_index` as `OutOfBounds`.
        let Some(&font_id) = font_ids.get(scene_font_id as usize) else {
            panic!("recorded scene referenced missing scene font id {scene_font_id}");
        };
        let Some(font) = self.fonts.get(&font_id) else {
            panic!("recorded scene referenced an unregistered font {font_id:?}");
        };
        font.clone()
    }
}

/// A render command in wire form.
///
/// The wire format spells every field out instead of reusing the renderer
/// crate's own `Serialize` impls: some of those `skip_serializing_if` a
/// defaulted field (the anti-aliasing flag), which a self-describing format can
/// read back but postcard cannot — the omitted field leaves the reader misframed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SerializableRenderCommand {
    PushLayer(SerializableLayerCommand),
    PushClipLayer(SerializableClipCommand),
    PushMaskLayer(SerializableMaskCommand),
    PopLayer,
    Stroke(SerializableStrokeCommand),
    Fill(SerializableFillCommand),
    GlyphRun(SerializableGlyphRunCommand),
    BoxShadow(SerializableBoxShadowCommand),
}

/// A filter graph whose `feImage` scenes are in transport form: each carries
/// render commands whose font references are scene-local ids.
pub type SerializableFilter = Filter<SerializableFilterImage>;

/// The scene of a filter's `feImage` primitive, in transport form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableFilterImage {
    pub tolerance: f64,
    pub commands: Vec<SerializableRenderCommand>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableLayerCommand {
    pub fill: peniko::Fill,
    pub blend: peniko::BlendMode,
    pub alpha: f32,
    pub transform: Affine,
    pub clip: BezPath,
    pub filter: Option<Arc<SerializableFilter>>,
    pub backdrop_filter: Option<Arc<SerializableFilter>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableClipCommand {
    pub fill: peniko::Fill,
    pub transform: Affine,
    pub clip: BezPath,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableMaskCommand {
    pub fill: peniko::Fill,
    pub mode: MaskMode,
    pub transform: Affine,
    pub clip: BezPath,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableStrokeCommand {
    pub style: Stroke,
    pub transform: Affine,
    pub brush: Paint,
    pub brush_transform: Option<Affine>,
    pub shape: BezPath,
    pub anti_aliasing: AntiAliasing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableFillCommand {
    pub fill: peniko::Fill,
    pub transform: Affine,
    pub brush: Paint,
    pub brush_transform: Option<Affine>,
    pub shape: BezPath,
    pub anti_aliasing: AntiAliasing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableGlyphRunCommand {
    /// Scene-local font id: an index into the scene's `font_ids`.
    pub font_data: u32,
    pub font_size: f32,
    pub hint: bool,
    pub normalized_coords: Vec<NormalizedCoord>,
    pub embolden: Vec2,
    pub style: peniko::Style,
    pub brush: Paint,
    pub brush_alpha: f32,
    pub transform: Affine,
    pub glyph_transform: Option<Affine>,
    pub glyphs: Vec<Glyph>,
    pub anti_aliasing: AntiAliasing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SerializableBoxShadowCommand {
    pub transform: Affine,
    pub box_shape: NonUniformRoundedRect,
    pub offset: Vec2,
    pub spread: f64,
    pub std_dev: f64,
    pub color: Color,
    pub kind: BoxShadowKind,
}

impl SerializableRenderCommand {
    fn from_render_command(
        command: RenderCommand,
        scene_font_id: &mut impl FnMut(&FontData) -> u32,
    ) -> Self {
        match command {
            RenderCommand::PushLayer(command) => Self::PushLayer(SerializableLayerCommand {
                fill: command.fill,
                blend: command.blend,
                alpha: command.alpha,
                transform: command.transform,
                clip: command.clip,
                filter: record_filter(command.filter, scene_font_id),
                backdrop_filter: record_filter(command.backdrop_filter, scene_font_id),
            }),
            RenderCommand::PushClipLayer(command) => Self::PushClipLayer(SerializableClipCommand {
                fill: command.fill,
                transform: command.transform,
                clip: command.clip,
            }),
            RenderCommand::PushMaskLayer(command) => Self::PushMaskLayer(SerializableMaskCommand {
                fill: command.fill,
                mode: command.mode,
                transform: command.transform,
                clip: command.clip,
            }),
            RenderCommand::PopLayer => Self::PopLayer,
            RenderCommand::Stroke(command) => Self::Stroke(SerializableStrokeCommand {
                style: command.style,
                transform: command.transform,
                brush: command.brush,
                brush_transform: command.brush_transform,
                shape: command.shape,
                anti_aliasing: command.anti_aliasing,
            }),
            RenderCommand::Fill(command) => Self::Fill(SerializableFillCommand {
                fill: command.fill,
                transform: command.transform,
                brush: command.brush,
                brush_transform: command.brush_transform,
                shape: command.shape,
                anti_aliasing: command.anti_aliasing,
            }),
            RenderCommand::GlyphRun(command) => Self::GlyphRun(SerializableGlyphRunCommand {
                font_data: scene_font_id(&command.font_data),
                font_size: command.font_size,
                hint: command.hint,
                normalized_coords: command.normalized_coords,
                embolden: command.embolden,
                style: command.style,
                brush: command.brush,
                brush_alpha: command.brush_alpha,
                transform: command.transform,
                glyph_transform: command.glyph_transform,
                glyphs: command.glyphs,
                anti_aliasing: command.anti_aliasing,
            }),
            RenderCommand::BoxShadow(command) => Self::BoxShadow(SerializableBoxShadowCommand {
                transform: command.transform,
                box_shape: command.box_shape,
                offset: command.offset,
                spread: command.spread,
                std_dev: command.std_dev,
                color: command.color,
                kind: command.kind,
            }),
        }
    }

    fn into_render_command(self, font_data: &mut impl FnMut(u32) -> FontData) -> RenderCommand {
        match self {
            Self::PushLayer(command) => RenderCommand::PushLayer(LayerCommand {
                fill: command.fill,
                blend: command.blend,
                alpha: command.alpha,
                transform: command.transform,
                clip: command.clip,
                filter: restore_filter(command.filter, font_data),
                backdrop_filter: restore_filter(command.backdrop_filter, font_data),
            }),
            Self::PushClipLayer(command) => RenderCommand::PushClipLayer(ClipCommand {
                fill: command.fill,
                transform: command.transform,
                clip: command.clip,
            }),
            Self::PushMaskLayer(command) => RenderCommand::PushMaskLayer(MaskLayerCommand {
                fill: command.fill,
                mode: command.mode,
                transform: command.transform,
                clip: command.clip,
            }),
            Self::PopLayer => RenderCommand::PopLayer,
            Self::Stroke(command) => RenderCommand::Stroke(StrokeCommand {
                style: command.style,
                transform: command.transform,
                brush: command.brush,
                brush_transform: command.brush_transform,
                shape: command.shape,
                anti_aliasing: command.anti_aliasing,
            }),
            Self::Fill(command) => RenderCommand::Fill(FillCommand {
                fill: command.fill,
                transform: command.transform,
                brush: command.brush,
                brush_transform: command.brush_transform,
                shape: command.shape,
                anti_aliasing: command.anti_aliasing,
            }),
            Self::GlyphRun(command) => RenderCommand::GlyphRun(GlyphRunCommand {
                font_data: font_data(command.font_data),
                font_size: command.font_size,
                hint: command.hint,
                normalized_coords: command.normalized_coords,
                embolden: command.embolden,
                style: command.style,
                brush: command.brush,
                brush_alpha: command.brush_alpha,
                transform: command.transform,
                glyph_transform: command.glyph_transform,
                glyphs: command.glyphs,
                anti_aliasing: command.anti_aliasing,
            }),
            Self::BoxShadow(command) => RenderCommand::BoxShadow(BoxShadowCommand {
                transform: command.transform,
                box_shape: command.box_shape,
                offset: command.offset,
                spread: command.spread,
                std_dev: command.std_dev,
                color: command.color,
                kind: command.kind,
            }),
        }
    }
}

/// Record a layer filter, carrying each `feImage` scene in transport form.
fn record_filter(
    filter: Option<Arc<Filter<FilterImage>>>,
    scene_font_id: &mut impl FnMut(&FontData) -> u32,
) -> Option<Arc<SerializableFilter>> {
    let filter = filter?;
    let filter = filter.try_map_images(|image| {
        let mut commands = Vec::with_capacity(image.scene.commands.len());
        for command in &image.scene.commands {
            commands.push(SerializableRenderCommand::from_render_command(
                command.clone(),
                scene_font_id,
            ));
        }
        Ok::<_, Infallible>(SerializableFilterImage {
            tolerance: image.scene.tolerance,
            commands,
        })
    });
    match filter {
        Ok(filter) => Some(Arc::new(filter)),
        Err(never) => match never {},
    }
}

/// Rebuild a layer filter, resolving each `feImage` scene's font ids.
fn restore_filter(
    filter: Option<Arc<SerializableFilter>>,
    font_data: &mut impl FnMut(u32) -> FontData,
) -> Option<Arc<Filter<FilterImage>>> {
    let filter = filter?;
    let filter = filter.try_map_images(|image| {
        let mut commands = Vec::with_capacity(image.commands.len());
        for command in &image.commands {
            commands.push(command.clone().into_render_command(font_data));
        }
        Ok::<_, Infallible>(FilterImage {
            scene: Scene {
                tolerance: image.tolerance,
                commands,
            },
        })
    });
    match filter {
        Ok(filter) => Some(Arc::new(filter)),
        Err(never) => match never {},
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedScene {
    pub tolerance: f64,
    pub font_ids: Vec<FontIdentifier>,
    pub commands: Vec<SerializableRenderCommand>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SceneSummary {
    pub commands: usize,
    pub glyph_runs: usize,
    pub glyphs: usize,
    pub font_refs: usize,
    pub fill_commands: usize,
    pub stroke_commands: usize,
    pub push_layer_commands: usize,
    pub push_clip_layer_commands: usize,
    pub push_mask_layer_commands: usize,
    pub pop_layer_commands: usize,
    pub box_shadow_commands: usize,
    pub solid_glyph_brush_runs: usize,
    pub gradient_glyph_brush_runs: usize,
    pub image_glyph_brush_runs: usize,
}

impl SceneSummary {
    pub fn describe(&self) -> String {
        format!(
            "commands={} glyph_runs={} glyphs={} font_refs={} fills={} strokes={} push_layers={} push_clip_layers={} push_mask_layers={} pops={} box_shadows={} glyph_brushes(solid={}, gradient={}, image={})",
            self.commands,
            self.glyph_runs,
            self.glyphs,
            self.font_refs,
            self.fill_commands,
            self.stroke_commands,
            self.push_layer_commands,
            self.push_clip_layer_commands,
            self.push_mask_layer_commands,
            self.pop_layer_commands,
            self.box_shadow_commands,
            self.solid_glyph_brush_runs,
            self.gradient_glyph_brush_runs,
            self.image_glyph_brush_runs,
        )
    }
}

impl RecordedScene {
    /// Convert an [`anyrender::Scene`] into a `RecordedScene` that carries no
    /// fonts. Used by the worker's `OffscreenCanvas` commit, whose drawing
    /// commands (fills, strokes) reference no glyph runs; a glyph run in the
    /// scene records a zeroed font identifier and resolves to the empty font
    /// on the graphics side.
    pub fn from_scene_without_fonts(scene: anyrender::Scene) -> Self {
        RecordedScene {
            tolerance: scene.tolerance,
            font_ids: Vec::new(),
            commands: scene
                .commands
                .into_iter()
                .map(|command| {
                    SerializableRenderCommand::from_render_command(command, &mut |_font_data| 0)
                })
                .collect(),
        }
    }

    pub fn summary(&self) -> SceneSummary {
        let mut summary = SceneSummary {
            commands: self.commands.len(),
            font_refs: self.font_ids.len(),
            ..SceneSummary::default()
        };

        for command in &self.commands {
            match &command {
                SerializableRenderCommand::PushLayer(_) => summary.push_layer_commands += 1,
                SerializableRenderCommand::PushClipLayer(_) => {
                    summary.push_clip_layer_commands += 1
                }
                SerializableRenderCommand::PushMaskLayer(_) => {
                    summary.push_mask_layer_commands += 1
                }
                SerializableRenderCommand::PopLayer => summary.pop_layer_commands += 1,
                SerializableRenderCommand::Stroke(_) => summary.stroke_commands += 1,
                SerializableRenderCommand::Fill(_) => summary.fill_commands += 1,
                SerializableRenderCommand::GlyphRun(command) => {
                    summary.glyph_runs += 1;
                    summary.glyphs += command.glyphs.len();
                    use anyrender::Paint;
                    match &command.brush {
                        Paint::Solid(_) => summary.solid_glyph_brush_runs += 1,
                        Paint::Gradient(_) => summary.gradient_glyph_brush_runs += 1,
                        Paint::Image(_) => summary.image_glyph_brush_runs += 1,
                        Paint::Resource(_) | Paint::Custom(_) | Paint::Pattern(_) => {}
                    }
                }
                SerializableRenderCommand::BoxShadow(_) => summary.box_shadow_commands += 1,
            }
        }

        summary
    }

    pub fn into_scene(self, font_receiver: &FontTransportReceiver) -> Scene {
        let RecordedScene {
            tolerance,
            font_ids,
            commands,
        } = self;

        Scene {
            tolerance,
            commands: commands
                .into_iter()
                .map(|command| {
                    command.into_render_command(&mut |scene_font_id| {
                        font_receiver.resolve_font(&font_ids, scene_font_id)
                    })
                })
                .collect(),
        }
    }
}

fn validate_paint(paint: &Paint) -> Result<(), String> {
    match paint {
        Paint::Custom(_) => Err(String::from(
            "scene wire format cannot represent an anyrender Paint::Custom",
        )),
        Paint::Pattern(_) => Err(String::from(
            "scene wire format cannot represent an anyrender Paint::Pattern",
        )),
        Paint::Solid(_) | Paint::Gradient(_) | Paint::Image(_) | Paint::Resource(_) => Ok(()),
    }
}

fn validate_filter(filter: &SerializableFilter) -> Result<(), String> {
    for image in filter.images() {
        for command in &image.commands {
            validate_render_command(command)?;
        }
    }
    Ok(())
}

fn validate_optional_filter(filter: &Option<Arc<SerializableFilter>>) -> Result<(), String> {
    filter.as_deref().map(validate_filter).unwrap_or(Ok(()))
}

fn validate_render_command(command: &SerializableRenderCommand) -> Result<(), String> {
    match command {
        SerializableRenderCommand::PushLayer(command) => {
            validate_optional_filter(&command.filter)?;
            validate_optional_filter(&command.backdrop_filter)
        }
        SerializableRenderCommand::Stroke(command) => validate_paint(&command.brush),
        SerializableRenderCommand::Fill(command) => validate_paint(&command.brush),
        SerializableRenderCommand::GlyphRun(command) => validate_paint(&command.brush),
        SerializableRenderCommand::PushClipLayer(_)
        | SerializableRenderCommand::PushMaskLayer(_)
        | SerializableRenderCommand::PopLayer
        | SerializableRenderCommand::BoxShadow(_) => Ok(()),
    }
}

pub fn serialize_scene_to_vec(scene: &RecordedScene) -> Result<Vec<u8>, String> {
    for command in &scene.commands {
        validate_render_command(command)?;
    }
    postcard::to_allocvec(scene)
        .map_err(|error| format!("failed to serialize paint scene: {error}"))
}

pub fn deserialize_scene_from_slice(scene_bytes: &[u8]) -> Result<RecordedScene, String> {
    postcard::from_bytes(scene_bytes)
        .map_err(|error| format!("failed to deserialize paint scene: {error}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaintFrame {
    pub traversable_id: WebviewId,
    pub frame_id: FrameId,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub composition: FrameCompositionMetadata,
    font_registrations: Vec<RegisteredFont>,
    /// Key into the IPC shared memory map.  The sender serialized the paint
    /// scene into a byte buffer and placed it under this key; the receiver
    /// reads the bytes from the shmem map using this key and passes them to
    /// `into_recorded_scene()`.
    pub scene_shmem_key: usize,
    /// True when the rendered scene contains animated content (e.g. video,
    /// CSS animations). The graphics process forwards this to the UA so it
    /// can keep noting UI state updates without user input.
    pub animating: bool,
    /// True when the sender re-sent the scene it sent for this frame last
    /// time instead of recording a new one. The receiver keeps the frame's
    /// layer clean rather than re-rasterizing identical content.
    pub scene_unchanged: bool,
    /// The user agent's render cycle this frame belongs to. Graphics drops a
    /// frame whose cycle a newer one superseded.
    pub cycle: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaintTransportSummary {
    pub scene_bytes: usize,
    pub registered_fonts: usize,
}

impl PaintFrame {
    /// Create a `PaintFrame` and return it together with the serialised scene
    /// bytes and font data that the caller must place into the IPC shared
    /// memory map.
    ///
    /// `next_shmem_key` is used to assign unique keys for the scene bytes and
    /// each font's data.  On return it is advanced past all assigned keys.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        traversable_id: WebviewId,
        frame_id: FrameId,
        viewport_width: u32,
        viewport_height: u32,
        composition: FrameCompositionMetadata,
        scene: PreparedScene,
        next_shmem_key: &mut usize,
        animating: bool,
        cycle: u64,
    ) -> Result<(Self, HashMap<usize, ipc::IpcSharedRegion>), String> {
        let PreparedScene {
            scene,
            registered_fonts,
            font_shmem,
        } = scene;

        let mut shmem_map: HashMap<usize, ipc::IpcSharedRegion> = font_shmem;

        let scene_shmem_key = *next_shmem_key;
        *next_shmem_key += 1;
        let scene_bytes = serialize_scene_to_vec(&scene)?;
        let scene_region = ipc::IpcSharedRegion::from_bytes(&scene_bytes);
        shmem_map.insert(scene_shmem_key, scene_region);

        Ok((
            Self {
                traversable_id,
                frame_id,
                viewport_width,
                viewport_height,
                composition,
                font_registrations: registered_fonts,
                scene_shmem_key,
                animating,
                scene_unchanged: false,
                cycle,
            },
            shmem_map,
        ))
    }

    pub fn transport_summary(
        &self,
        shmem_regions: &HashMap<usize, ipc::IpcSharedRegion>,
    ) -> PaintTransportSummary {
        let scene_bytes = shmem_regions
            .get(&self.scene_shmem_key)
            .map(|r| r.size())
            .unwrap_or(0);
        PaintTransportSummary {
            scene_bytes,
            registered_fonts: self.font_registrations.len(),
        }
    }

    /// Consume the paint frame into a `RecordedScene`.  The scene bytes and
    /// font data are read from the IPC shmem regions map, keyed by the
    /// values stored in this frame.  No copy is made beyond the final
    /// deserialization.
    pub fn into_recorded_scene(
        self,
        font_receiver: &mut FontTransportReceiver,
        shmem_regions: &HashMap<usize, ipc::IpcSharedRegion>,
    ) -> Result<RecordedScene, String> {
        let PaintFrame {
            font_registrations, ..
        } = self;

        // Reconstruct font data from the shmem regions for the receiver.
        let mut font_data: HashMap<usize, Vec<u8>> = HashMap::new();
        for font in &font_registrations {
            if let Some(region) = shmem_regions.get(&font.data_shmem_key) {
                font_data.insert(font.data_shmem_key, region.as_slice().to_vec());
            }
        }
        font_receiver.register_fonts(font_registrations, &font_data);

        let scene_bytes = shmem_regions
            .get(&self.scene_shmem_key)
            .map(|r| r.as_slice())
            .unwrap_or_default();
        deserialize_scene_from_slice(scene_bytes)
    }
}

#[derive(Debug, Clone)]
pub enum WebviewProviderMessage {
    /// A paint frame with its associated scene and font data reconstructed
    /// from the IPC shared memory map.  The webview calls
    /// `PaintFrame::into_recorded_scene()` with `scene_bytes` and
    /// `font_data`.
    PaintFrame {
        frame: PaintFrame,
        /// IPC shared memory regions. The caller passes this to
        /// `PaintFrame::into_recorded_scene()`, which reads scene bytes
        /// and font data from the regions keyed by `scene_shmem_key` and
        /// each font's `data_shmem_key`.
        shmem_regions: HashMap<usize, ipc::IpcSharedRegion>,
    },
    RegisterChildNavigableHost {
        child_webview_id: WebviewId,
        parent_traversable_id: WebviewId,
        content_frame_id: FrameId,
    },
    NewWebview {
        webview_id: WebviewId,
    },
    /// A decoded video frame from the media process, ready for the compositor.
    /// Carries the owning webview id, the paint id for compositor lookup,
    /// and the RGBA8 pixel data as shared memory.
    VideoFrameReady {
        webview_id: WebviewId,
        paint_id: crate::media::VideoPaintId,
        /// RGBA8 pixel data as shared memory.
        data: crate::media::VideoFrame,
    },
}

/// A request to create (or, for shared workers, obtain) a worker, sent by
/// the `Worker` constructor to the content process hosting the owner realm
/// (dedicated workers are entirely content-process-nested; see
/// `content/src/html/workers/dedicated_worker_agent.rs`).  A future shared-worker
/// implementation would involve the user agent to look up an existing shared
/// worker by (origin, name) instead of always starting a fresh one.
/// <https://html.spec.whatwg.org/#run-a-worker>
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerRequest {
    /// The id of the worker being created, shared with the content process's
    /// worker table and the `Worker` platform object in the owner realm.
    pub worker_id: WorkerId,
    /// The absolute URL of the worker script, resolved by the constructor
    /// steps before the request is sent.
    /// <https://html.spec.whatwg.org/#dedicated-workers-and-the-worker-interface>
    pub script_url: String,
    /// The script bytes when the URL is a blob URL whose blob is held in
    /// memory, resolved in the owner realm's blob URL store.
    pub script_body: Option<Vec<u8>>,
    /// A referenced blob when the URL is a blob URL whose blob has file
    /// references, resolved in the owner realm's blob URL store.  The worker
    /// agent reads its bytes through the net process without blocking the
    /// owner event loop.
    pub script_blob: Option<WorkerScriptBlob>,
    /// <https://html.spec.whatwg.org/#dom-workeroptions-name>
    pub name: String,
    /// The worker type: "classic" or "module".
    /// <https://html.spec.whatwg.org/#dom-workeroptions-type>
    pub worker_type: String,
    /// The realm that created the worker: the owner document, or the
    /// worker global scope when a worker creates a nested worker.
    /// <https://html.spec.whatwg.org/#the-worker's-lifetime>
    pub owner: WorkerOwner,
}

/// A serialized blob a worker script URL names in the owner realm's blob URL
/// store, with the storage identity needed to read its referenced parts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerScriptBlob {
    pub content_process: Uuid,
    pub storage_key: String,
    pub blob: SerializedBlob,
}

/// The realm that created a worker (its relevant owner to add).
/// <https://html.spec.whatwg.org/#the-worker's-lifetime>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkerOwner {
    /// The worker was created by a window; its owner is that window's
    /// associated Document.
    Document(DocumentId),
    /// The worker was created by another worker global scope.
    Worker(WorkerId),
}

/// The event an `<img>` element task fires.
/// <https://html.spec.whatwg.org/#update-the-image-data>
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageEvent {
    /// <https://html.spec.whatwg.org/#event-load>
    Load,
    /// <https://html.spec.whatwg.org/#event-error>
    Error,
}

/// An event fired by a media element task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaElementEvent {
    /// <https://html.spec.whatwg.org/#event-media-durationchange>
    DurationChange,
    /// <https://html.spec.whatwg.org/#event-media-loadedmetadata>
    LoadedMetadata,
    /// <https://html.spec.whatwg.org/#event-media-resize>
    Resize,
}

/// A message the user agent (or the net process) sends into a content
/// process to drive it.  A content process is one agent cluster; most
/// commands are addressed to the cluster's single similar-origin window
/// agent and arrive on the process's main command channel, whose receiver —
/// the content process main thread — both handles the cluster's work
/// (bootstrap, viewport, document lifecycle, navigation-fetch completions,
/// image element tasks, shutdown) and runs the window agent's event loop.  A
/// command that only triggers an event-loop task queues the corresponding
/// `Task` while handling the command (see
/// `content/src/html/event_loop.rs`); a command that *is* the queued task
/// (the image element tasks) runs its steps directly; the cluster-level
/// commands it runs directly as well.  A dedicated worker agent of the
/// cluster is addressed over its own user-agent command channel (see
/// `ContentEvent::DedicatedWorkerAgentObtained`) rather than the process's
/// main channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    SetViewport(ViewportSnapshot),
    SetTraversableViewport(TraversableViewport),
    /// The content-process side of
    /// <https://html.spec.whatwg.org/#creating-a-new-browsing-context> when the
    /// user agent created the agent: the agent's content process creates the
    /// new browsing context's document and finishes loading it.
    CreateBrowsingContextDocument {
        traversable_id: NavigableId,
        document_id: DocumentId,
        frame_id: Option<FrameId>,
        /// <https://html.spec.whatwg.org/multipage/#navigable>'s parent navigable id, if any.
        parent_traversable_id: Option<NavigableId>,
        /// The root of this navigable's traversable navigable chain.
        top_level_traversable_id: NavigableId,
        /// The embedder's scripts for this navigable, run in the new
        /// document's realm before it is populated.
        user_scripts: Vec<UserScript>,
        /// <https://html.spec.whatwg.org/#concept-origin>
        /// The origin the user agent determined for the initial `about:blank`
        /// document
        /// (<https://html.spec.whatwg.org/#creating-a-new-browsing-context> step 7).
        origin: Origin,
        /// <https://html.spec.whatwg.org/#active-sandboxing-flag-set>
        sandboxing_flags: SandboxingFlagSet,
        /// Whether this command completes a creation the user agent started
        /// (`true`) rather than creating the document for a browsing context a
        /// content process asked for (`false`).
        completes_user_agent_creation: bool,
    },
    CreateLoadedDocument {
        traversable_id: NavigableId,
        document_id: DocumentId,
        frame_id: Option<FrameId>,
        response: LoadedDocumentResponse,
        /// <https://html.spec.whatwg.org/multipage/#navigable>'s parent navigable id, if any.
        parent_traversable_id: Option<NavigableId>,
        /// The root of this navigable's traversable navigable chain.
        top_level_traversable_id: NavigableId,
        /// The embedder's scripts for this navigable, run in the new
        /// document's realm before the response body is parsed.
        user_scripts: Vec<UserScript>,
        /// <https://html.spec.whatwg.org/#navigation-params-origin>
        /// The navigation params's origin the new document is created with.
        origin: Origin,
        /// <https://html.spec.whatwg.org/#active-sandboxing-flag-set>
        sandboxing_flags: SandboxingFlagSet,
    },
    DestroyDocument {
        document_id: DocumentId,
    },
    /// The parent content process runs the iframe load event steps for a child
    /// navigable whose document finished loading in another content process.
    RunIframeLoadEventSteps {
        child_traversable_id: NavigableId,
    },
    /// A load event delay the document's providers released while a DOM hook
    /// held the document (an `<img>` fetch that settled or was abandoned): the
    /// content process notifies the document's pending spins, the way step 10
    /// of <https://html.spec.whatwg.org/#the-end> re-reads the delays.
    LoadEventDelayReleased {
        document_id: DocumentId,
    },
    EvaluateScript {
        traversable_id: NavigableId,
        request_id: u64,
        source: String,
    },
    ClickElement {
        traversable_id: NavigableId,
        request_id: u64,
        selector: String,
    },
    DispatchEvent {
        events: Vec<DispatchEventEntry>,
    },
    RunBeforeUnload {
        document_id: DocumentId,
        navigable_id: NavigableId,
        check_id: BeforeUnloadCheckId,
        navigation_id: NavigationId,
    },
    UpdateTheRendering {
        traversable_id: NavigableId,
        document_id: DocumentId,
        /// Milliseconds since the Unix epoch on the browser-wide monotonic
        /// clock, captured when the user agent noted the UI state update that
        /// queued update the rendering (the HTML event loop's "last render
        /// opportunity time").
        frame_timestamp_epoch_ms: f64,
        /// The user agent's render cycle this update belongs to; content
        /// stamps it on the frames it paints.
        cycle: u64,
    },
    /// The user-agent half of a dedicated worker's animation frame request:
    /// run the worker global scope's animation frame callbacks. Sent over the
    /// worker agent's own user-agent command channel when the worker's owner
    /// navigable reaches a rendering opportunity and its update the rendering
    /// is queued, so the worker's `requestAnimationFrame` callbacks run on the
    /// frame cadence.
    /// <https://html.spec.whatwg.org/#run-the-animation-frame-callbacks>
    RunAnimationFrameCallbacks {
        worker_id: WorkerId,
        /// Milliseconds since the Unix epoch on the browser-wide monotonic
        /// clock, converted to the worker realm's relative time origin before
        /// the callbacks run.
        frame_timestamp_epoch_ms: f64,
    },
    CompleteDocumentFetch {
        handler_id: DocumentFetchId,
        response: FetchResponse,
    },
    FailDocumentFetch {
        handler_id: DocumentFetchId,
    },
    /// Combined bootstrap message, sent as the first command.
    /// Content blocks on `cmd_rx` for this before entering its event loop.
    /// Carries net/media senders, the content process's own command sender (for
    /// direct net→content response routing), the TLA trace sender, and initial
    /// configuration.
    ContentBootstrap {
        /// The event loop id of the similar-origin window agent whose window
        /// event loop this content process (its agent cluster) will run on
        /// its main thread.  The id doubles as the cluster's network
        /// partition key: every realm of the cluster — the window agent's
        /// and its dedicated worker agents' alike — keys its fetches by it.
        event_loop_id: EventLoopId,
        network_process_token: Uuid,
        net_sender: ipc::IpcSender<crate::network::Request>,
        /// Direct sender to the graphics process.
        graphics_sender: Option<ipc::IpcSender<crate::graphics::GraphicsCommand>>,
        /// The content process's own command sender. Net uses this to route
        /// `CompleteDocumentFetch` directly to this content process.
        content_command_sender: ipc::IpcSender<Command>,
        /// TLA trace sender for logging spec-level events from the content process
        /// (e.g. RunBeforeUnload).
        trace_sender: Option<TraceSender>,
        /// The URL schemes the embedder serves itself, fixed for the life of
        /// the user agent. A fetch for one of them goes to the user agent as
        /// `Event::EmbedderSchemeFetchRequested` and never reaches net.
        embedder_schemes: Vec<String>,
    },
    /// The graphics process finished decoding an `<img>` resource.  Content
    /// records the result and settles the `decode()` promises waiting on that
    /// image (step 2.3 of `decode()`).
    ImageDecoded {
        image_id: ImageIdentifier,
        /// The graphics process's decode report; `Err` carries the decoder's
        /// failure reason.
        result: Result<DecodedImage, String>,
    },
    /// An element task on the DOM manipulation task source queued by an image
    /// algorithm: run the task's steps, which may set the current URL and fire
    /// `load` or `error` at the `<img>` element.
    /// <https://html.spec.whatwg.org/#queue-an-element-task>
    RunImageElementTask {
        document_id: DocumentId,
        node_id: u64,
        event: ImageEvent,
        /// The current request URL the task sets before firing, when the
        /// algorithm's queued steps include it (steps 11.2.1 and 13.4.1).
        current_url: Option<String>,
    },
    /// The element task queued by "reacting to environment changes" to run
    /// `finishUpdate`.
    /// <https://html.spec.whatwg.org/#reacting-to-environment-changes>
    RunImageEnvironmentUpdate {
        document_id: DocumentId,
        node_id: u64,
        instance_id: u64,
        selected_source: String,
        selected_pixel_density: f64,
    },
    /// The pixel dimensions of a video pipeline's frames, routed from the
    /// graphics process (which owns decoding) so the `<video>` element can be
    /// laid out with its intrinsic size.
    VideoIntrinsicSize {
        paint_id: VideoPaintId,
        width: u32,
        height: u32,
    },
    /// A media element task queued on the media element event task source:
    /// fire the named event at the `<video>` element.
    /// <https://html.spec.whatwg.org/#queue-a-media-element-task>
    RunMediaElementTask {
        document_id: DocumentId,
        paint_id: VideoPaintId,
        event: MediaElementEvent,
    },
    /// The target-process half of the window post message steps (step 8 and
    /// its substeps): the user agent routes this to the target window's event
    /// loop after the source content process ran steps 1–7.
    /// <https://html.spec.whatwg.org/#window-post-message-steps>
    PostMessage(PostMessageRequest),
    /// The user-agent half of the port message routing (RouteMessage in the
    /// MessagePortExtraFG TLA model): the routing item the user agent
    /// processed, sent to the port's owning event loop, which queues it as a
    /// task.  `NewTask` is the message task for a routed "Single" item;
    /// `Buffer` is the transfer-completion task carrying the messages that
    /// were buffered while the port was in transit.
    ///
    /// The command is sent over the event loop's own user-agent channel: the
    /// similar-origin window agent's channel (the content process's command
    /// channel) for the window event loop, or the dedicated worker agent's
    /// own user-agent channel (carried in
    /// `ContentEvent::DedicatedWorkerAgentObtained`) for a worker event
    /// loop.
    /// <https://html.spec.whatwg.org/#message-port-post-message-steps>
    PortTask {
        port: PortId,
        task: PortTaskKind,
    },
    /// A task queued by the Indexed Database parallel steps in the network
    /// process on this content process's event loop.
    /// <https://w3c.github.io/IndexedDB/#queue-a-database-task>
    IndexedDbTask {
        document_id: DocumentId,
        task: crate::indexeddb::IdbTask,
    },
    /// A task queued by the File System or File API parallel steps in the
    /// network process.
    FileSystemTask {
        document_id: DocumentId,
        task: FileSystemTask,
    },
    Shutdown,
}

/// A task queued on a port's owning event loop by the user agent's
/// routing (the `el_tasks` of the MessagePortExtraFG TLA model).
/// <https://html.spec.whatwg.org/#message-ports>
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PortTaskKind {
    /// A routed "Single" message: run the message task for `msg`.
    NewTask { msg: PortMessagePayload },
    /// A transfer-completion task: append the buffered messages to the
    /// port's queue (the TLA model's `RunTask` with a "Buffer" task).
    Buffer { buf: Vec<PortMessagePayload> },
}

/// The transfer state of a port (the `TS_*` constants of the
/// MessagePortExtraFG TLA model).
/// <https://html.spec.whatwg.org/#message-ports:transfer-steps>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferState {
    /// The port is managed by an event loop and can receive messages.
    Managed,
    /// The port was transferred out of its owning event loop and has not
    /// been received anywhere yet.
    TransferInProgress,
    /// The port was received by a new event loop and its transfer is
    /// completing (a completion task is pending).
    CompletionInProgress,
    /// The port was transferred again while a previous transfer was
    /// completing.
    CompletionFailed,
    /// A new event loop requested completion after a failed transfer.
    CompletionRequested,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    NavigationRequested(NavigateRequest),
    /// The content process ran the document-owning steps of
    /// <https://html.spec.whatwg.org/#creating-a-new-browsing-context> and asks
    /// the user agent to run the rest, or to start the creation itself when
    /// the new browsing context's agent does not exist yet.
    CreateBrowsingContextRequested(BrowsingContextCreationRequest),
    BeforeUnloadCompleted(BeforeUnloadResult),
    FinalizeNavigation(FinalizeNavigation),
    /// A child document finished loading in this content process; the user
    /// agent tells the parent navigable's content process to fire the iframe
    /// load event when the container lives in a different process.
    ChildDocumentLoadCompleted {
        parent_traversable_id: NavigableId,
        child_traversable_id: NavigableId,
    },
    IframeTraversableRemoved(IframeTraversableRemoval),
    /// <https://html.spec.whatwg.org/#determining-the-creation-sandboxing-flags>
    IframeSandboxingFlagsUpdated {
        navigable_id: NavigableId,
        sandboxing_flags: SandboxingFlagSet,
    },
    ScriptEvaluated(ScriptEvaluationResult),
    ElementClicked(ElementClickResult),
    /// A request from content to write text to the system clipboard.
    /// This is fire-and-forget — no reply is sent.
    ClipboardWriteRequested(ClipboardWriteRequested),
    /// A fetch whose URL scheme the embedder serves itself. The user agent
    /// asks the embedder for the response and sends it back as
    /// `Command::CompleteDocumentFetch`.
    EmbedderSchemeFetchRequested(EmbedderSchemeFetchRequested),
    /// A message a document sent to the embedder through the host-message
    /// binding on its Window. This is fire-and-forget — no reply is sent.
    HostMessageRequested(HostMessageRequested),
    /// Content notes a UI state update, e.g. after a network fetch completes.
    NoteUiStateUpdate(NavigableId),
    RegisterMediaPipeline(RegisterMediaPipeline),
    /// The source-process half of the window post message steps: the source
    /// content process ran steps 1–7 and hands the serialized message to the
    /// user agent, which runs step 8 (queue a global task on the posted
    /// message task source given targetWindow) and routes to the target
    /// window's event loop.
    /// <https://html.spec.whatwg.org/#window-post-message-steps>
    PostMessageRequested(PostMessageRequest),
    /// The two ports of a newly created MessageChannel, registered with the
    /// user agent so its routing can deliver messages to either port's
    /// owning event loop (the `NewChannel` action of the MessagePortExtraFG
    /// TLA model).
    ///
    /// The owning event loop is carried in the payload: worker realms send
    /// their channel-messaging events over the same content-process channel
    /// as the window event loop, so the user agent cannot infer the owning
    /// event loop from the transport channel.
    /// <https://html.spec.whatwg.org/#dom-messagechannel>
    PortChannelCreated {
        /// The event loop whose realm created the channel: the window event
        /// loop of the sending content process, or the worker event loop of
        /// one of its dedicated worker agents.
        event_loop: EventLoopId,
        port1: PortId,
        port2: PortId,
    },
    /// A port was transferred out of its owning event loop during
    /// structured serialization (the `Transfer` action of the
    /// MessagePortExtraFG TLA model).
    /// <https://html.spec.whatwg.org/#message-ports:transfer-steps>
    PortTransferStarted {
        port: PortId,
    },
    /// A transferred port was received in an event loop during structured
    /// deserialization (the `TransferReceive` action of the MessagePortExtraFG
    /// TLA model).
    ///
    /// The receiving event loop is carried in the payload: worker realms
    /// send their channel-messaging events over the same content-process
    /// channel as the window event loop, so the user agent cannot infer the
    /// receiving event loop from the transport channel.
    /// <https://html.spec.whatwg.org/#message-ports:transfer-receiving-steps>
    PortTransferReceived {
        /// The event loop that received the transferred port: the window
        /// event loop of the sending content process, or the worker event
        /// loop of one of its dedicated worker agents.
        event_loop: EventLoopId,
        port: PortId,
    },
    /// The message port post message steps could not deliver a message
    /// directly because the target port is not managed by the source event
    /// loop; the message is appended to the user agent's routing queue as a
    /// "Single" item.
    /// <https://html.spec.whatwg.org/#message-port-post-message-steps>
    PortMessageRouted {
        tgt: PortId,
        msg: PortMessagePayload,
    },
    /// A transfer-completion task ran on an event loop whose port was
    /// transferred away before the task ran; the task's buffer is returned
    /// to the user agent's routing queue as a "ReturnedBuffer" item.
    PortBufferReturned {
        tgt: PortId,
        buf: Vec<PortMessagePayload>,
    },
    /// A transfer-completion task ran on the port's owning event loop and
    /// the port is now managed; the "Success" routing item completes the
    /// transfer at the user agent.
    PortTransferCompleted {
        tgt: PortId,
    },
    /// The parsed title of a top-level document, reported after parsing so
    /// the embedder can label the corresponding tab and window.
    /// <https://html.spec.whatwg.org/#the-title-element>
    TitleChanged(TitleChanged),
    /// The dedicated worker agent of one of this content process's workers
    /// was obtained: the run-a-worker step 4 split of "obtain a dedicated/
    /// shared worker agent" (dedicated path, is shared false).  The content
    /// side ran the local half of the step — creating the agent's native
    /// thread that implements the agent and its worker event loop — and the
    /// Worker constructor registered the worker's handle with its owner
    /// event loop (the window agent's main-loop worker inbox, or the owner
    /// worker agent's own inbox for a nested worker); the user agent runs
    /// its half here: recording the dedicated worker agent and its worker
    /// event loop, so port tasks routed to the agent's event loop can be
    /// sent over the agent's own user-agent channel.
    ///
    /// The event is sent over the content process's event channel, which
    /// identifies the agent cluster (the similar-origin window agent's
    /// event loop) hosting the worker.
    /// <https://html.spec.whatwg.org/#dedicated-worker-agent>
    DedicatedWorkerAgentObtained {
        worker_id: WorkerId,
        /// <https://html.spec.whatwg.org/#worker-event-loop-2>
        /// The worker event loop of the new dedicated worker agent.
        event_loop_id: EventLoopId,
        /// The realm that created the worker.
        /// <https://html.spec.whatwg.org/#the-worker's-lifetime>
        owner: WorkerOwner,
        /// The user-agent end of the dedicated worker agent's own command
        /// channel: the user agent sends commands addressed to this agent's
        /// event loop (e.g. the port tasks of `Command::PortTask`) directly
        /// over it, bypassing the content process's main-thread forwarding.
        ua_command_sender: ipc::IpcSender<Command>,
    },
    /// A dedicated worker agent of one of this content process's workers
    /// closed: its realm was torn down and its worker event loop destroyed
    /// (run-a-worker steps 12.19-12.21 ran in the content process).  The
    /// user agent drops the agent record it created on
    /// `DedicatedWorkerAgentObtained`; ports the closed agent's event loop
    /// owned are no longer addressable.
    /// <https://html.spec.whatwg.org/#run-a-worker>
    DedicatedWorkerAgentClosed {
        worker_id: WorkerId,
    },
    /// A dedicated worker requested an animation frame
    /// (`requestAnimationFrame` on its `DedicatedWorkerGlobalScope`, via the
    /// `WindowOrWorkerGlobalScope` mixin). The user agent records the request
    /// against the worker's owner navigable and notes a rendering
    /// opportunity for it; when that navigable's update the rendering is
    /// queued, the user agent sends `Command::RunAnimationFrameCallbacks` to
    /// the worker's own event loop, so the callbacks run at the display
    /// cadence.
    /// <https://html.spec.whatwg.org/#dom-animationframeprovider-requestanimationframe>
    WorkerAnimationFrameRequested {
        worker_id: WorkerId,
    },
    ShutdownCompleted,
}

#[cfg(test)]
mod tests {
    use super::{
        Command, DocumentFetchId, DocumentId, EmbedderSchemeFetchRequested, Event, FetchRequest,
        FetchResponse, FontTransportReceiver, FontTransportSender, FrameCompositionMetadata,
        FrameId, LoadedDocumentResponse, NavigableId, PaintFrame, PaintTransportSummary,
        PreparedScene, SceneSummary, UserScript, WebviewId,
    };
    use crate::origin::Origin;
    use crate::sandboxing::SandboxingFlagSet;
    use anyrender::{AntiAliasing, Glyph, PaintScene, Scene, recording::RenderCommand};
    use peniko::{
        Color, Fill, FontData,
        kurbo::{Affine, Vec2},
    };

    fn scene_with_glyph(font: &FontData, glyph_id: u16, x: f32, y: f32) -> Scene {
        let mut scene = Scene::new();
        scene.draw_glyphs(
            font,
            16.0,
            true,
            &[],
            Vec2::ZERO,
            Fill::NonZero,
            Color::BLACK,
            1.0,
            Affine::IDENTITY,
            None,
            [Glyph {
                id: glyph_id.into(),
                x,
                y,
            }]
            .into_iter(),
            AntiAliasing::Enabled,
        );
        scene
    }

    fn assert_single_glyph_run_font(scene: &Scene, expected_bytes: &[u8], expected_glyph_id: u16) {
        assert_eq!(scene.commands.len(), 1);
        match &scene.commands[0] {
            RenderCommand::GlyphRun(command) => {
                assert_eq!(command.font_data.data.data(), expected_bytes);
                assert_eq!(command.font_data.index, 0);
                assert_eq!(command.glyphs.len(), 1);
                assert_eq!(command.glyphs[0].id, u32::from(expected_glyph_id));
            }
            other => panic!("expected glyph run, got {other:?}"),
        }
    }

    #[test]
    fn transport_commands_round_trip_directly() {
        let font = FontData::new(vec![1_u8, 2, 3, 4].into(), 0);
        let scene = scene_with_glyph(&font, 7, 12.0, 18.0);
        let commands: Vec<super::SerializableRenderCommand> = scene
            .commands
            .into_iter()
            .map(|command| {
                super::SerializableRenderCommand::from_render_command(command, &mut |_| 0)
            })
            .collect();
        let bytes = postcard::to_allocvec(&commands).expect("commands should serialize");
        let roundtripped: Vec<super::SerializableRenderCommand> =
            postcard::from_bytes(&bytes).expect("commands should deserialize directly");
        assert_eq!(roundtripped, commands);
    }

    #[test]
    fn recorded_scene_round_trips_glyph_runs() {
        let font = FontData::new(vec![1_u8, 2, 3, 4].into(), 0);
        let scene = scene_with_glyph(&font, 7, 12.0, 18.0);
        let mut sender = FontTransportSender::default();
        let mut next_shmem_key = 0;
        let prepared = sender.prepare_scene(
            11,
            WebviewId(NavigableId::from_u128(1)),
            scene.clone(),
            &mut next_shmem_key,
        );

        assert_eq!(prepared.scene.font_ids.len(), 1);
        assert_eq!(prepared.registered_fonts.len(), 1);
        let summary = prepared.scene.summary();
        assert_eq!(
            summary,
            SceneSummary {
                commands: 1,
                glyph_runs: 1,
                glyphs: 1,
                font_refs: 1,
                fill_commands: 0,
                stroke_commands: 0,
                push_layer_commands: 0,
                push_clip_layer_commands: 0,
                push_mask_layer_commands: 0,
                pop_layer_commands: 0,
                box_shadow_commands: 0,
                solid_glyph_brush_runs: 1,
                gradient_glyph_brush_runs: 0,
                image_glyph_brush_runs: 0,
            }
        );

        let PreparedScene {
            scene,
            registered_fonts,
            font_shmem,
        } = prepared;
        let font_data = font_shmem
            .into_iter()
            .map(|(key, region)| (key, region.as_slice().to_vec()))
            .collect();
        let mut receiver = FontTransportReceiver::default();
        receiver.register_fonts(registered_fonts, &font_data);
        let roundtripped = scene.into_scene(&receiver);
        assert_single_glyph_run_font(&roundtripped, &[1, 2, 3, 4], 7);
    }

    #[test]
    fn recorded_scene_deduplicates_shared_font_payloads() {
        let font = FontData::new(vec![1_u8, 2, 3, 4].into(), 0);
        let mut scene = scene_with_glyph(&font, 7, 12.0, 18.0);
        scene.draw_glyphs(
            &font,
            16.0,
            true,
            &[],
            Vec2::ZERO,
            Fill::NonZero,
            Color::BLACK,
            1.0,
            Affine::IDENTITY,
            None,
            [Glyph {
                id: 8,
                x: 28.0,
                y: 18.0,
            }]
            .into_iter(),
            AntiAliasing::Enabled,
        );

        let mut sender = FontTransportSender::default();
        let mut next_shmem_key = 0;
        let prepared = sender.prepare_scene(
            17,
            WebviewId(NavigableId::from_u128(1)),
            scene.clone(),
            &mut next_shmem_key,
        );
        assert_eq!(prepared.scene.font_ids.len(), 1);
        assert_eq!(prepared.registered_fonts.len(), 1);
        assert_eq!(prepared.scene.summary().font_refs, 1);

        let PreparedScene {
            scene,
            registered_fonts,
            font_shmem,
        } = prepared;
        let font_data = font_shmem
            .into_iter()
            .map(|(key, region)| (key, region.as_slice().to_vec()))
            .collect();
        let mut receiver = FontTransportReceiver::default();
        receiver.register_fonts(registered_fonts, &font_data);
        let roundtripped = scene.into_scene(&receiver);
        assert_eq!(roundtripped.commands.len(), 2);
    }

    #[test]
    fn paint_frame_round_trips_layers_masks_and_filters() {
        use anyrender::{MaskMode, filters::FilterEffect, filters::FilterImage};
        use peniko::BlendMode;
        use peniko::kurbo::{Rect, RoundedRect, Stroke};
        use std::sync::Arc;

        let mut scene = Scene::new();
        let bounds = Rect::new(0.0, 0.0, 100.0, 40.0);
        let shape = RoundedRect::from_rect(bounds, 4.0);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::new([1.0, 0.0, 0.0, 1.0]),
            None,
            &shape,
            AntiAliasing::Enabled,
        );
        scene.push_mask_layer(Fill::NonZero, MaskMode::Luminance, Affine::IDENTITY, &shape);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::new([0.0, 0.0, 1.0, 1.0]),
            None,
            &shape,
            AntiAliasing::Enabled,
        );
        scene.pop_layer();
        let filter: anyrender::Filter<FilterImage> = anyrender::Filter::single(
            FilterEffect::Flood(peniko::color::AlphaColor::new([0.0, 0.0, 0.0, 0.5])),
            bounds,
        );
        scene.push_layer(
            Fill::NonZero,
            BlendMode::default(),
            1.0,
            Affine::IDENTITY,
            &shape,
            Some(Arc::new(filter)),
            None,
        );
        scene.stroke(
            &Stroke::new(2.0),
            Affine::IDENTITY,
            Color::new([0.0, 1.0, 0.0, 1.0]),
            None,
            &shape,
            AntiAliasing::Enabled,
        );
        scene.pop_layer();

        let mut sender = FontTransportSender::default();
        let mut next_shmem_key = 0;
        let prepared = sender.prepare_scene(
            29,
            WebviewId(NavigableId::from_u128(1)),
            scene,
            &mut next_shmem_key,
        );
        let expected_recorded = prepared.scene.clone();
        let (paint_frame, shmem_regions) = PaintFrame::new(
            WebviewId(NavigableId::from_u128(9)),
            FrameId::from_u128(9),
            320,
            240,
            FrameCompositionMetadata::default(),
            prepared,
            &mut next_shmem_key,
            false,
            0,
        )
        .expect("paint frame should serialize into shared memory");

        let mut receiver = FontTransportReceiver::default();
        let roundtripped = paint_frame
            .into_recorded_scene(&mut receiver, &shmem_regions)
            .expect("paint frame should deserialize scene bytes");

        assert_eq!(roundtripped, expected_recorded);
    }

    #[test]
    fn transport_round_trips_gradient_image_and_feimage_scenes() {
        use anyrender::filters::{FilterEffect, FilterImage};
        use peniko::{
            BlendMode, Gradient, ImageAlphaType, ImageBrush, ImageData, ImageFormat,
            kurbo::{Rect, Stroke},
        };
        use std::sync::Arc;

        let bounds = Rect::new(0.0, 0.0, 64.0, 32.0);
        let gradient = Gradient::new_linear((0.0, 0.0), (64.0, 0.0))
            .with_stops([Color::from_rgb8(255, 0, 0), Color::from_rgb8(0, 0, 255)]);
        let image = ImageBrush::new(ImageData {
            data: peniko::Blob::from(vec![0_u8; 16]),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: 2,
            height: 2,
        });
        let mut scene = Scene::new();
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            &gradient,
            None,
            &bounds,
            AntiAliasing::Enabled,
        );
        scene.fill(
            Fill::NonZero,
            Affine::translate((4.0, 6.0)),
            image.as_ref(),
            Some(Affine::scale(2.0)),
            &bounds,
            AntiAliasing::Disabled,
        );
        let font = FontData::new(vec![5_u8, 6, 7, 8].into(), 0);
        scene.draw_glyphs(
            &font,
            21.5,
            false,
            &[1, -2],
            Vec2::new(1.0, 0.5),
            Fill::EvenOdd,
            &gradient,
            0.75,
            Affine::translate((3.0, 4.0)),
            Some(Affine::scale(1.5)),
            [Glyph {
                id: 11,
                x: 7.0,
                y: 9.0,
            }]
            .into_iter(),
            AntiAliasing::Disabled,
        );
        let fe_image_scene = {
            let mut scene = Scene::new();
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                image.as_ref(),
                None,
                &bounds,
                AntiAliasing::Enabled,
            );
            scene
        };
        let filter: anyrender::Filter<FilterImage> = anyrender::Filter::single(
            FilterEffect::Image(FilterImage {
                scene: fe_image_scene,
            }),
            bounds,
        );
        scene.push_layer(
            Fill::NonZero,
            BlendMode::default(),
            0.5,
            Affine::IDENTITY,
            &bounds,
            Some(Arc::new(filter)),
            None,
        );
        scene.stroke(
            &Stroke::new(3.0),
            Affine::IDENTITY,
            image.as_ref(),
            None,
            &bounds,
            AntiAliasing::Disabled,
        );
        scene.pop_layer();

        let mut sender = FontTransportSender::default();
        let mut next_shmem_key = 0;
        let prepared = sender.prepare_scene(
            37,
            WebviewId(NavigableId::from_u128(1)),
            scene,
            &mut next_shmem_key,
        );
        let expected_recorded = prepared.scene.clone();
        let bytes = super::serialize_scene_to_vec(&expected_recorded)
            .expect("scene with gradient, image, glyph run and feImage should serialize");
        let deserialized = super::deserialize_scene_from_slice(&bytes)
            .expect("scene with gradient, image, glyph run and feImage should deserialize");
        assert_eq!(deserialized.summary(), expected_recorded.summary());
        assert_eq!(
            super::serialize_scene_to_vec(&deserialized)
                .expect("the deserialized scene should serialize again"),
            bytes,
            "the scene wire bytes must survive a round trip"
        );

        let PreparedScene {
            registered_fonts,
            font_shmem,
            ..
        } = prepared;
        let font_data = font_shmem
            .into_iter()
            .map(|(key, region)| (key, region.as_slice().to_vec()))
            .collect();
        let mut receiver = FontTransportReceiver::default();
        receiver.register_fonts(registered_fonts, &font_data);
        let restored = deserialized.into_scene(&receiver);
        assert_eq!(restored.commands.len(), 6);
        match &restored.commands[0] {
            RenderCommand::Fill(command) => {
                assert!(matches!(command.brush, anyrender::Paint::Gradient(_)));
            }
            other => panic!("expected gradient fill, got {other:?}"),
        }
        match &restored.commands[1] {
            RenderCommand::Fill(command) => {
                assert!(matches!(command.brush, anyrender::Paint::Image(_)));
            }
            other => panic!("expected image fill, got {other:?}"),
        }
        match &restored.commands[2] {
            RenderCommand::GlyphRun(command) => {
                assert!(!command.hint);
                assert_eq!(command.normalized_coords, [1, -2]);
                assert_eq!(command.embolden, Vec2::new(1.0, 0.5));
                assert_eq!(command.brush_alpha, 0.75);
                assert!(command.glyph_transform.is_some());
                assert_eq!(command.anti_aliasing, AntiAliasing::Disabled);
                assert!(matches!(command.brush, anyrender::Paint::Gradient(_)));
            }
            other => panic!("expected glyph run, got {other:?}"),
        }
        match &restored.commands[3] {
            RenderCommand::PushLayer(command) => {
                let filter = command.filter.as_ref().expect("feImage filter");
                assert!(
                    filter
                        .images()
                        .any(|image| !image.scene.commands.is_empty()),
                    "the feImage scene must survive record_filter and restore_filter"
                );
            }
            other => panic!("expected feImage layer, got {other:?}"),
        }
    }

    #[test]
    fn serialize_scene_rejects_a_custom_paint() {
        let scene = super::RecordedScene {
            tolerance: 0.1,
            font_ids: Vec::new(),
            commands: vec![super::SerializableRenderCommand::Fill(
                super::SerializableFillCommand {
                    fill: Fill::NonZero,
                    transform: Affine::IDENTITY,
                    brush: anyrender::Paint::Custom(std::sync::Arc::new(1_u8)),
                    brush_transform: None,
                    shape: peniko::kurbo::BezPath::new(),
                    anti_aliasing: AntiAliasing::Enabled,
                },
            )],
        };
        let error = super::serialize_scene_to_vec(&scene)
            .expect_err("a Custom paint must fail serialization by name");
        assert!(error.contains("Paint::Custom"), "unexpected error: {error}");
    }

    #[test]
    fn serialize_scene_rejects_a_pattern_paint() {
        let scene = super::RecordedScene {
            tolerance: 0.1,
            font_ids: Vec::new(),
            commands: vec![super::SerializableRenderCommand::Fill(
                super::SerializableFillCommand {
                    fill: Fill::NonZero,
                    transform: Affine::IDENTITY,
                    brush: anyrender::Paint::Pattern(anyrender::Pattern::new(
                        Scene::new(),
                        peniko::kurbo::Rect::new(0.0, 0.0, 4.0, 4.0),
                    )),
                    brush_transform: None,
                    shape: peniko::kurbo::BezPath::new(),
                    anti_aliasing: AntiAliasing::Enabled,
                },
            )],
        };
        let error = super::serialize_scene_to_vec(&scene)
            .expect_err("a Pattern paint must fail serialization by name");
        assert!(
            error.contains("Paint::Pattern"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn paint_frame_round_trips_scene_through_shared_memory() {
        let font = FontData::new(vec![1_u8, 2, 3, 4].into(), 0);
        let scene = scene_with_glyph(&font, 7, 12.0, 18.0);
        let mut sender = FontTransportSender::default();
        let mut next_shmem_key = 0;
        let prepared = sender.prepare_scene(
            23,
            WebviewId(NavigableId::from_u128(7)),
            scene,
            &mut next_shmem_key,
        );
        let expected_recorded = prepared.scene.clone();
        let (paint_frame, shmem_regions) = PaintFrame::new(
            WebviewId(NavigableId::from_u128(7)),
            FrameId::from_u128(7),
            320,
            240,
            FrameCompositionMetadata::default(),
            prepared,
            &mut next_shmem_key,
            false,
            0,
        )
        .expect("paint frame should serialize into shared memory");

        let scene_key = paint_frame.scene_shmem_key;
        let region = shmem_regions.get(&scene_key).expect("scene region");
        let expected_len = super::serialize_scene_to_vec(&expected_recorded)
            .expect("scene should serialize")
            .len();
        assert_eq!(region.size(), expected_len, "scene region size");
        let mut receiver = FontTransportReceiver::default();
        let roundtripped = paint_frame
            .into_recorded_scene(&mut receiver, &shmem_regions)
            .expect("paint frame should deserialize scene bytes");

        assert_eq!(roundtripped, expected_recorded);
    }

    #[test]
    fn discarding_a_decoded_frame_keeps_its_fonts_registered() {
        // A document sends each font once, on the frame that first draws it, and
        // every later frame names it by id only. A consumer that discards a
        // frame — graphics drops the frames of superseded render cycles — must
        // therefore register the fonts before discarding it.
        let font = FontData::new(vec![1_u8, 2, 3, 4].into(), 0);
        let mut sender = FontTransportSender::default();
        let mut next_shmem_key = 0;
        let prepared = sender.prepare_scene(
            31,
            WebviewId(NavigableId::from_u128(1)),
            scene_with_glyph(&font, 9, 4.0, 6.0),
            &mut next_shmem_key,
        );
        let scene_font_ids = prepared.scene.font_ids.clone();
        let (paint_frame, shmem_regions) = PaintFrame::new(
            WebviewId(NavigableId::from_u128(7)),
            FrameId::from_u128(7),
            320,
            240,
            FrameCompositionMetadata::default(),
            prepared,
            &mut next_shmem_key,
            false,
            0,
        )
        .expect("paint frame should serialize");

        let mut receiver = FontTransportReceiver::default();
        let discarded = paint_frame
            .into_recorded_scene(&mut receiver, &shmem_regions)
            .expect("frame should decode");
        drop(discarded);

        let resolved = receiver.resolve_font(&scene_font_ids, 0);
        assert_eq!(resolved.data.data(), &[1, 2, 3, 4]);
    }

    #[test]
    fn paint_frame_omits_previously_registered_font_payloads() {
        let font = FontData::new(vec![1_u8, 2, 3, 4].into(), 0);
        let mut sender = FontTransportSender::default();
        let mut receiver = FontTransportReceiver::default();
        let mut next_shmem_key = 0;

        let first_prepared = sender.prepare_scene(
            29,
            WebviewId(NavigableId::from_u128(7)),
            scene_with_glyph(&font, 7, 12.0, 18.0),
            &mut next_shmem_key,
        );
        let (first_frame, first_shmem_regions) = PaintFrame::new(
            WebviewId(NavigableId::from_u128(7)),
            FrameId::from_u128(7),
            320,
            240,
            FrameCompositionMetadata::default(),
            first_prepared,
            &mut next_shmem_key,
            false,
            0,
        )
        .expect("first frame should serialize");
        let first_summary = first_frame.transport_summary(&first_shmem_regions);
        assert_eq!(
            first_summary,
            PaintTransportSummary {
                scene_bytes: first_summary.scene_bytes,
                registered_fonts: 1,
            }
        );

        let first_scene = first_frame
            .into_recorded_scene(&mut receiver, &first_shmem_regions)
            .expect("first frame should decode")
            .into_scene(&receiver);
        assert_single_glyph_run_font(&first_scene, &[1, 2, 3, 4], 7);

        let second_prepared = sender.prepare_scene(
            29,
            WebviewId(NavigableId::from_u128(7)),
            scene_with_glyph(&font, 8, 28.0, 18.0),
            &mut next_shmem_key,
        );
        let (second_frame, second_shmem_regions) = PaintFrame::new(
            WebviewId(NavigableId::from_u128(7)),
            FrameId::from_u128(7),
            320,
            240,
            FrameCompositionMetadata::default(),
            second_prepared,
            &mut next_shmem_key,
            false,
            1,
        )
        .expect("second frame should serialize");
        let second_summary = second_frame.transport_summary(&second_shmem_regions);
        assert_eq!(
            second_summary,
            PaintTransportSummary {
                scene_bytes: second_summary.scene_bytes,
                registered_fonts: 0,
            }
        );

        let second_scene = second_frame
            .into_recorded_scene(&mut receiver, &second_shmem_regions)
            .expect("second frame should decode")
            .into_scene(&receiver);
        assert_single_glyph_run_font(&second_scene, &[1, 2, 3, 4], 8);
    }

    #[test]
    fn create_loaded_document_command_round_trips_response_metadata() {
        let encoded = postcard::to_allocvec(&Command::CreateLoadedDocument {
            traversable_id: NavigableId::from_u128(3),
            document_id: DocumentId::from_u128(7),
            frame_id: None,
            response: LoadedDocumentResponse {
                final_url: String::from("https://example.test/final"),
                status: 201,
                content_type: String::from("text/html; charset=utf-8"),
                body: String::from("<p>ok</p>"),
            },
            parent_traversable_id: Some(NavigableId::from_u128(2)),
            top_level_traversable_id: NavigableId::from_u128(1),
            user_scripts: vec![UserScript {
                source: String::from("globalThis.injected = true"),
                main_frame_only: true,
            }],
            sandboxing_flags: {
                let mut flags = SandboxingFlagSet::default();
                flags.insert(crate::sandboxing::SandboxingFlag::Scripts);
                flags
            },
            origin: Origin::Tuple {
                scheme: String::from("https"),
                host: String::from("example.test"),
                port: None,
            },
        })
        .expect("create-loaded-document should serialize");
        let decoded: Command =
            postcard::from_bytes(&encoded).expect("create-loaded-document should deserialize");

        match decoded {
            Command::CreateLoadedDocument {
                traversable_id,
                document_id,
                frame_id,
                response,
                parent_traversable_id,
                top_level_traversable_id,
                user_scripts,
                sandboxing_flags,
                origin,
            } => {
                assert_eq!(traversable_id, NavigableId::from_u128(3));
                assert_eq!(sandboxing_flags, {
                    let mut flags = SandboxingFlagSet::default();
                    flags.insert(crate::sandboxing::SandboxingFlag::Scripts);
                    flags
                });
                assert_eq!(document_id, DocumentId::from_u128(7));
                assert_eq!(frame_id, None);
                assert_eq!(parent_traversable_id, Some(NavigableId::from_u128(2)));
                assert_eq!(top_level_traversable_id, NavigableId::from_u128(1));
                assert_eq!(user_scripts.len(), 1);
                assert_eq!(user_scripts[0].source, "globalThis.injected = true");
                assert!(user_scripts[0].main_frame_only);
                assert_eq!(
                    origin,
                    Origin::Tuple {
                        scheme: String::from("https"),
                        host: String::from("example.test"),
                        port: None,
                    }
                );
                assert_eq!(
                    response,
                    LoadedDocumentResponse {
                        final_url: String::from("https://example.test/final"),
                        status: 201,
                        content_type: String::from("text/html; charset=utf-8"),
                        body: String::from("<p>ok</p>"),
                    }
                );
            }
            other => panic!("expected CreateLoadedDocument, got {other:?}"),
        }
    }

    #[test]
    fn complete_document_fetch_command_round_trips_response_metadata() {
        let handler_id = DocumentFetchId::from_u128(19);
        let encoded = postcard::to_allocvec(&Command::CompleteDocumentFetch {
            handler_id,
            response: FetchResponse {
                final_url: String::from("https://example.test/script.js"),
                status: 404,
                content_type: String::from("text/html"),
                body: vec![1, 2, 3, 4],
            },
        })
        .expect("complete-document-fetch should serialize");
        let decoded: Command =
            postcard::from_bytes(&encoded).expect("complete-document-fetch should deserialize");

        match decoded {
            Command::CompleteDocumentFetch {
                handler_id,
                response,
            } => {
                assert_eq!(handler_id, DocumentFetchId::from_u128(19));
                assert_eq!(
                    response,
                    FetchResponse {
                        final_url: String::from("https://example.test/script.js"),
                        status: 404,
                        content_type: String::from("text/html"),
                        body: vec![1, 2, 3, 4],
                    }
                );
            }
            other => panic!("expected CompleteDocumentFetch, got {other:?}"),
        }
    }

    #[test]
    fn embedder_scheme_fetch_requested_event_round_trips_the_request() {
        let encoded = postcard::to_allocvec(&Event::EmbedderSchemeFetchRequested(
            EmbedderSchemeFetchRequested {
                navigable_id: NavigableId::from_u128(5),
                handler_id: DocumentFetchId::from_u128(11),
                request: FetchRequest {
                    handler_id: DocumentFetchId::from_u128(11),
                    url: String::from("app://localhost/main.js"),
                    method: String::from("GET"),
                    header_list: vec![(String::from("accept"), String::from("*/*"))],
                    body: String::new(),
                },
            },
        ))
        .expect("embedder-scheme-fetch-requested should serialize");
        let decoded: Event = postcard::from_bytes(&encoded)
            .expect("embedder-scheme-fetch-requested should deserialize");

        match decoded {
            Event::EmbedderSchemeFetchRequested(requested) => {
                assert_eq!(requested.navigable_id, NavigableId::from_u128(5));
                assert_eq!(requested.handler_id, DocumentFetchId::from_u128(11));
                assert_eq!(requested.request.url, "app://localhost/main.js");
                assert_eq!(
                    requested.request.header_list,
                    vec![(String::from("accept"), String::from("*/*"))]
                );
            }
            other => panic!("expected EmbedderSchemeFetchRequested, got {other:?}"),
        }
    }
}
