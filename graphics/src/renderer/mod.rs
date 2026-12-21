//! Per-webview GPU renderers behind a common [`SurfaceRenderer`] trait. The
//! graphics process event loop operates on the renderer only through this
//! trait; the concrete implementation is chosen at compile time by the
//! surface backend features (see graphics/README.md): the CPU readback
//! backend (`renderer/cpu.rs`) off macOS and with the `cpu_readback`
//! feature, the zero-copy IOSurface backend (`renderer/iosurface.rs`) on
//! macOS by default.
//!
//! Each backend defines its own [`SurfaceRenderer::RenderData`] associated
//! type — the per-frame payload produced at submit time and consumed by
//! [`SurfaceRenderer::handle_render_done`] when the GPU completes the frame.
//! The shared [`GpuContext`] holds what every backend needs (the wgpu
//! device, the Vello renderer, the video texture machinery); each backend
//! owns its surface buffers ([`SurfaceBuffers`]) and its delivery path.

use anyrender::PaintScene;
use image::ImageDecoder;
use ipc_messages::content::{FrameId, ImageIdentifier, WebviewId};
use ipc_messages::graphics::{
    ChildViewport, CompositingLayerId, CompositionKind, FrameHitInfo, GraphicsEvent,
};
#[cfg(target_os = "macos")]
use ipc_messages::media::VideoPaintId;
use kurbo::Affine;
use log::debug;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::ProtocolObject;
#[cfg(target_os = "macos")]
use objc2_core_video::CVPixelBuffer;
#[cfg(target_os = "macos")]
use objc2_metal::MTLDevice;
use vello::{
    AaConfig, AaSupport, RenderParams, Renderer as VelloRenderer, RendererOptions,
    Scene as VelloScene,
};
use wgpu::{Texture, TextureViewDescriptor};

use crate::ComposedScene;
use verification::TLATracer;

/// Trace the composition kind a frame implements, immediately before the
/// frame is sent to the user agent: the model's composition action must not be
/// stamped after `PixelFrameReady`, or the user agent's acting on the frame
/// (releasing the update it waited for, queueing the next one) can reach the
/// trace first.
pub(crate) fn trace_composition(
    tracer: &mut TLATracer,
    webview_id: WebviewId,
    kind: CompositionKind,
) {
    if !tracer.is_enabled() {
        return;
    }
    let action = match kind {
        CompositionKind::ContentUpdate => "GraphicsComputed",
        CompositionKind::Deadline => "Deadline",
        CompositionKind::OutOfBand => "OutOfBandComputed",
    };
    tracer.log_with_location(
        Some("RenderingOpportunity"),
        action,
        vec![webview_id.0.to_string()],
        file!(),
        line!(),
    );
}

/// Frame metadata captured at submit time and delivered with the frame when
/// the GPU completes it.
#[derive(Clone)]
pub struct FrameMetadata {
    pub webview_id: WebviewId,
    pub frame_hit_info: Vec<FrameHitInfo>,
    pub child_viewports: Vec<ChildViewport>,
    pub child_frame_to_webview: HashMap<FrameId, WebviewId>,
    pub animating: bool,
    /// The composed frames (the top-level frame and embedded child frames)
    /// that carry the animating flag; the UA notes UI state updates for these
    /// navigables.
    pub animating_frame_ids: Vec<FrameId>,
    /// Which composition path produced this frame; the graphics process traces
    /// the render-cycle action it names before the frame is sent.
    pub composition_kind: CompositionKind,
}

/// The outcome of one composition: which layer surfaces reached the embedder
/// and whether the GPU has work in flight for them.
pub struct SubmitOutcome {
    /// The layers this composition delivered a surface for — re-rendered, or
    /// presented directly from a shared surface. The compositor clears these
    /// layers' dirty flags; a layer the outcome omits keeps its dirty flag and
    /// is presented again on the next composition, so a failed submission
    /// never loses a surface.
    pub delivered: Vec<CompositingLayerId>,
    /// True when GPU work was submitted and the frame is delivered on
    /// completion. False when nothing was rendered (every layer clean): the
    /// renderer then sends a surface-less `PixelFrameReady` itself, so the
    /// frame never reaches [`handle_render_done`](SurfaceRenderer::handle_render_done).
    pub gpu_work: bool,
}

#[derive(Debug)]
pub enum RenderError {
    /// Buffer allocation or GPU failure; the scene was dropped.
    Failed,
}

/// A request for the GPU poll thread to block until the given device
/// submission completes. The readback map callbacks (CPU path) fire there
/// and deliver the backend's `RenderData`; when `done` is present
/// (zero-copy path, which has no map callback) the poll thread delivers it
/// after the poll.
pub struct PollRequest<D> {
    pub device: wgpu_context::DeviceHandle,
    /// The submission to wait for; `None` waits for all submitted work
    /// (used by the shared-texture path, where Vello submits internally).
    pub submission_index: Option<wgpu::SubmissionIndex>,
    /// Zero-copy path: delivered after the GPU work completes.
    pub done: Option<D>,
}

/// The channels connecting the renderers to the GPU poll thread and the
/// main loop, created once at graphics-process startup. `D` is the surface
/// backend's `RenderData`.
pub struct ReadbackChannels<D> {
    /// Requests for the poll thread to block on a device submission.
    pub poll_tx: crossbeam_channel::Sender<PollRequest<D>>,
    /// Completed frames: delivered by the readback map callbacks (CPU path)
    /// and by the poll thread (zero-copy path).
    pub render_done_tx: crossbeam_channel::Sender<D>,
    /// The device and Vello state shared by every webview of this graphics
    /// process; a webview's renderer takes a handle here instead of building
    /// its own.
    pub shared_gpu: Rc<SharedGpu>,
}

impl<D> ReadbackChannels<D> {
    /// Create the channels plus the receivers, for the poll thread and the
    /// main loop.
    pub fn new(
        shared_gpu: Rc<SharedGpu>,
    ) -> (
        Self,
        crossbeam_channel::Receiver<PollRequest<D>>,
        crossbeam_channel::Receiver<D>,
    ) {
        let (poll_tx, poll_rx) = crossbeam_channel::unbounded();
        let (render_done_tx, render_done_rx) = crossbeam_channel::unbounded();
        (
            Self {
                poll_tx,
                render_done_tx,
                shared_gpu,
            },
            poll_rx,
            render_done_rx,
        )
    }
}

impl<D> Clone for ReadbackChannels<D> {
    fn clone(&self) -> Self {
        Self {
            poll_tx: self.poll_tx.clone(),
            render_done_tx: self.render_done_tx.clone(),
            shared_gpu: Rc::clone(&self.shared_gpu),
        }
    }
}

/// The shared per-webview GPU state every surface backend needs: the wgpu
/// device, the Vello renderer, the image decoder, the video texture machinery,
/// The GPU state one graphics process shares across every webview it
/// composes: the wgpu device and Vello's renderer state (shader pipelines,
/// glyph and image atlases).  A webview's renderer owns only its surface
/// buffers and its image/video state, so opening another window does not
/// build another device and atlas set.
///
/// The graphics event loop is single-threaded and composes one webview at a
/// time, so the renderer and its scene are borrowed mutably for the duration
/// of a render.
pub struct SharedGpu {
    pub(crate) device_handle: wgpu_context::DeviceHandle,
    pub(crate) vello: Rc<RefCell<VelloState>>,
}

impl SharedGpu {
    pub fn new() -> Result<Self, String> {
        let features = wgpu::Features::CLEAR_TEXTURE | wgpu::Features::PIPELINE_CACHE;
        let context = wgpu_context::WGPUContext::with_features_and_limits(Some(features), None);
        let device_handle = pollster::block_on(context.create_device_handle(None))
            .map_err(|e| format!("failed to create wgpu device: {e}"))?;
        let vello = Rc::new(RefCell::new(VelloState::new(&device_handle)?));
        debug!("[graphics-retained] shared gpu device and Vello renderer created");
        Ok(Self {
            device_handle,
            vello,
        })
    }
}

/// Vello's per-device state: the renderer and the scene recorded into it.
pub(crate) struct VelloState {
    renderer: VelloRenderer,
    scene: VelloScene,
}

impl VelloState {
    fn new(device_handle: &wgpu_context::DeviceHandle) -> Result<Self, String> {
        let renderer = VelloRenderer::new(
            &device_handle.device,
            RendererOptions {
                use_cpu: false,
                num_init_threads: None,
                antialiasing_support: AaSupport::area_only(),
                pipeline_cache: None,
            },
        )
        .map_err(|e| format!("failed to create Vello renderer: {e}"))?;
        Ok(Self {
            renderer,
            scene: VelloScene::new(),
        })
    }
}

/// The per-webview GPU state: the shared device's handle, the shared Vello
/// renderer, the image decoder, the video texture machinery, and the frame
/// generation counter. Backend-specific state (surface buffers, staging
/// buffers) lives on the concrete renderers.
pub(crate) struct GpuContext {
    pub(crate) device_handle: wgpu_context::DeviceHandle,
    vello: Rc<RefCell<VelloState>>,
    image_decoder: image::Decoder,
    pub(crate) generation: u64,
    #[cfg(target_os = "macos")]
    video: video::VideoTextures,
}

impl GpuContext {
    pub(crate) fn new(shared: &SharedGpu) -> Self {
        Self {
            device_handle: shared.device_handle.clone(),
            vello: Rc::clone(&shared.vello),
            image_decoder: image::Decoder::new(),
            generation: 0,
            #[cfg(target_os = "macos")]
            video: video::VideoTextures::new(),
        }
    }

    /// Decode one `<img>` resource into the image decoder's storage. Returns
    /// the stored image (rendered pixels or a direct IOSurface) with the
    /// dimensions and format the decoder reported.
    pub(crate) fn store_image(
        &mut self,
        id: &ImageIdentifier,
        encoded: &[u8],
    ) -> Result<image::StoredImageResult, String> {
        let mut vello = self.vello.borrow_mut();
        self.image_decoder.store_image(
            &self.device_handle.device,
            &self.device_handle.queue,
            &mut vello.renderer,
            id,
            encoded,
        )
    }

    /// Drop the decoded image state and shared surfaces for images whose
    /// document was unloaded.
    pub(crate) fn release_images(&mut self, image_ids: &[ImageIdentifier]) {
        self.image_decoder.release_images(image_ids);
    }

    /// The retained image and (macOS) video state, as the surface backend's
    /// `[graphics-retained]` diagnostic fragment.
    pub(crate) fn retained_report(&self) -> String {
        let (images, image_bytes) = self.image_decoder.retained();
        #[cfg(target_os = "macos")]
        {
            let (frames, textures, video_bytes) = self.video.retained();
            format!(
                "image_surfaces={images} image_surface_bytes={image_bytes} video_frames={frames} video_textures={textures} video_bytes={video_bytes}"
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            format!("image_pixels={images} image_pixel_bytes={image_bytes}")
        }
    }

    /// The raw Metal device backing this renderer (macOS), needed to create
    /// IOSurface-backed Metal textures and the video Metal texture cache.
    #[cfg(target_os = "macos")]
    pub(crate) fn raw_metal_device(&self) -> Option<Retained<ProtocolObject<dyn MTLDevice>>> {
        // SAFETY: the hal device is this renderer's own device; the returned
        // raw Metal device is used only to create textures on it.
        let hal_device = unsafe { self.device_handle.device.as_hal::<wgpu::hal::metal::Api>() }?;
        Some(hal_device.raw_device().clone())
    }

    /// Paint `scene` into `target` with Vello's compute renderer, after
    /// importing (converting) the pending video frames in their own
    /// submission: two submits back to back, the conversion then Vello's
    /// render (GPU execution order guarantees the conversion completes
    /// before the render reads it). Blits run only for paints whose stored raw frame
    /// is newer than the last imported one; unchanged frames reuse their
    /// RGBA texture.
    pub(crate) fn render_into(
        &mut self,
        scene: &anyrender::Scene,
        target: &Texture,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        self.import_video_frames();

        let mut vello = self.vello.borrow_mut();
        let vello = &mut *vello;
        vello.scene.reset();
        {
            let mut painter = anyrender_vello::VelloScenePainter::new(&mut vello.scene);
            painter.append_scene(scene.clone(), Affine::IDENTITY);
        }

        let view = target.create_view(&TextureViewDescriptor::default());
        vello
            .renderer
            .render_to_texture(
                &self.device_handle.device,
                &self.device_handle.queue,
                &vello.scene,
                &view,
                &RenderParams {
                    base_color: vello::peniko::Color::TRANSPARENT,
                    width,
                    height,
                    antialiasing_method: AaConfig::Area,
                },
            )
            .map_err(|e| format!("Vello render failed: {e:?}"))
    }

    /// Convert the pending video frames (macOS) in their own submission,
    /// right before Vello's render submits. Every `queue.submit` on the main
    /// thread blocks on the gpu poll thread's fence lock until its current
    /// `device.poll(Wait)` finishes; two back-to-back submits per composed
    /// frame are accepted — the win is that the media event path no longer
    /// submits at all, and frames that are never composited are never
    /// converted.
    #[cfg(target_os = "macos")]
    fn import_video_frames(&mut self) {
        let Some(raw_device) = self.raw_metal_device() else {
            return;
        };
        let mut encoder =
            self.device_handle
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("video-import"),
                });
        let mut vello = self.vello.borrow_mut();
        if self.video.record_imports(
            &mut encoder,
            &self.device_handle.device,
            &mut vello.renderer,
            Some(&raw_device),
        ) {
            self.device_handle.queue.submit([encoder.finish()]);
        }
    }

    /// Store a video frame for `paint_id` without touching the GPU: the
    /// media callback keeps the latest decoded pixel buffer plus its
    /// metadata here, and the compose-time import (conversion) happens in
    /// [`render_into`](Self::render_into). Returns the fake `ImageData`
    /// (empty blob, real size) composed scenes embed as a plain image
    /// brush; its blob is registered with Vello's `override_image` when
    /// the frame is imported.
    #[cfg(target_os = "macos")]
    pub(crate) fn store_video_frame(
        &mut self,
        paint_id: VideoPaintId,
        pixel_buffer: &Retained<CVPixelBuffer>,
        width: u32,
        height: u32,
    ) -> Option<peniko::ImageData> {
        self.video
            .store_frame(paint_id, pixel_buffer, width, height)
    }

    /// Drop the video textures, stored frames, and Vello override
    /// registrations for the paint ids the compositor no longer holds, so a
    /// removed video's GPU targets and pixel buffers do not accumulate over
    /// the renderer's lifetime.
    #[cfg(target_os = "macos")]
    pub(crate) fn retain_video_paints(&mut self, live: &HashSet<VideoPaintId>) {
        let (frames_before, textures_before) = self.video.retained_counts();
        let mut vello = self.vello.borrow_mut();
        self.video.retain(live, &mut vello.renderer);
        let (frames, textures, bytes) = self.video.retained();
        debug!(
            "[graphics-retained] video_frames={frames} video_textures={textures} video_bytes={bytes} (released_frames={} released_textures={}) live={}",
            frames_before - frames,
            textures_before - textures,
            live.len()
        );
    }
}

/// The alternating double-buffer lifecycle shared by both backends: each
/// render cycle renders into the buffer the last render did not use. The
/// chosen buffer therefore holds the frame from two cycles ago, which the
/// embedder has long since consumed.
pub(crate) struct SurfaceRingState {
    /// Index of the buffer the most recent render used; the next render
    /// uses the other one (buffer 0 on the first frame after allocation).
    last_used: Option<usize>,
    width: u32,
    height: u32,
}

impl SurfaceRingState {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self {
            last_used: None,
            width,
            height,
        }
    }

    /// Receives a ring's logical size, for the retained-surface diagnostic.
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The buffer to render into this cycle: the one not used by the last
    /// render.
    pub(crate) fn next_buffer(&mut self) -> usize {
        let next = match self.last_used {
            None => 0,
            Some(last_used) => 1 - last_used,
        };
        self.last_used = Some(next);
        next
    }
}

/// The per-webview frame buffers for one surface backend: the shared ring
/// lifecycle plus the backend's buffer payloads (shared-memory regions on
/// the CPU path, IOSurface textures on the zero-copy path).
pub(crate) struct SurfaceBuffers<P> {
    ring: SurfaceRingState,
    payload: P,
}

impl<P> SurfaceBuffers<P> {
    pub(crate) fn new(ring: SurfaceRingState, payload: P) -> Self {
        Self { ring, payload }
    }

    pub(crate) fn ring(&self) -> &SurfaceRingState {
        &self.ring
    }

    #[cfg(all(target_os = "macos", not(feature = "cpu_readback")))]
    pub(crate) fn payload(&self) -> &P {
        &self.payload
    }

    /// Mutable payload access; only the CPU readback backend writes into its
    /// shared-memory regions when a readback completes.
    #[cfg(any(not(target_os = "macos"), feature = "cpu_readback"))]
    pub(crate) fn payload_mut(&mut self) -> &mut P {
        &mut self.payload
    }

    /// The buffer to render into this cycle: the one not used by the last
    /// render.
    pub(crate) fn next_buffer(&mut self) -> usize {
        self.ring.next_buffer()
    }
}

/// The maximum surface dimension accepted from content-claimed viewport
/// dimensions. Content is the least-trusted process and reports the viewport
/// it renders at; without an upper bound a buggy or compromised content
/// process could claim an arbitrarily large viewport and drive huge
/// graphics-process allocations (shared memory, IOSurfaces, intermediate
/// textures). Far above any real display size (8K is 7680×4320).
pub(crate) const MAX_SURFACE_DIMENSION: u32 = 8192;

/// Build the frame metadata delivered with the completed frame, converting
/// the child viewport map to the wire `ChildViewport` list.
pub(crate) fn frame_metadata(
    webview_id: WebviewId,
    frame_hit_info: Vec<FrameHitInfo>,
    child_viewports: HashMap<WebviewId, [f64; 4]>,
    child_frame_to_webview: HashMap<FrameId, WebviewId>,
    animating: bool,
    animating_frame_ids: Vec<FrameId>,
    composition_kind: CompositionKind,
) -> FrameMetadata {
    let child_ports: Vec<ChildViewport> = child_viewports
        .into_iter()
        .map(|(child_webview_id, root_clip_bounds)| ChildViewport {
            child_webview_id,
            root_clip_bounds,
        })
        .collect();
    FrameMetadata {
        webview_id,
        frame_hit_info,
        child_viewports: child_ports,
        child_frame_to_webview,
        animating,
        animating_frame_ids,
        composition_kind,
    }
}

/// A per-webview GPU renderer: submits a composed scene's render and, when
/// the GPU completes it, delivers the pixels to the embedder. The associated
/// `RenderData` is the per-frame payload produced at submit time and
/// consumed by [`handle_render_done`](Self::handle_render_done); each
/// surface backend provides its own implementation (CPU readback + shared
/// memory, or zero-copy IOSurface).
pub trait SurfaceRenderer {
    /// Per-frame data produced at submit time, consumed at GPU completion.
    type RenderData: Send + 'static;

    /// Create a renderer for one webview: the wgpu device, Vello renderer,
    /// and readback plumbing.
    fn new(channels: ReadbackChannels<Self::RenderData>) -> Result<Self, String>
    where
        Self: Sized;

    /// Submit `composed` for per-layer rendering. Each layer with a `render`
    /// scene is rasterized into its own surface, and each layer with a
    /// `direct_surface` is delivered as that surface; clean layers (both
    /// `None`) are skipped and keep their last surface. The GPU completion is
    /// delivered on `ReadbackChannels::render_done_tx` as `Self::RenderData`.
    /// When nothing was rendered, `sender` is used to emit a surface-less
    /// `PixelFrameReady` so the UA still learns the composition completed.
    /// `tracer` records the composition action the frame implements before the
    /// frame is sent (see [`trace_composition`]).
    fn submit_layers(
        &mut self,
        composed: ComposedScene,
        sender: &ipc::IpcSender<GraphicsEvent>,
        tracer: &mut TLATracer,
    ) -> Result<SubmitOutcome, RenderError>;

    /// The GPU completed a frame: trace the composition action the frame
    /// implements, then deliver the frame to the user agent as
    /// `PixelFrameReady`.
    fn handle_render_done(
        &mut self,
        data: Self::RenderData,
        sender: &ipc::IpcSender<GraphicsEvent>,
        tracer: &mut TLATracer,
    );

    /// The webview a completed frame belongs to (used to look up the
    /// webview's renderer).
    fn render_done_webview_id(data: &Self::RenderData) -> WebviewId;

    /// Decode one `<img>` resource into the backend's image storage. Returns
    /// the stored image with the dimensions and format the decoder reported.
    fn store_image(
        &mut self,
        id: &ImageIdentifier,
        encoded: &[u8],
    ) -> Result<image::StoredImageResult, String>;

    /// Drop the decoded image state and any shared surfaces for the given
    /// image identifiers (their document was unloaded).
    fn release_images(&mut self, image_ids: &[ImageIdentifier]);

    /// Store a video frame for `paint_id` without touching the GPU: the
    /// media callback keeps the latest decoded pixel buffer plus its
    /// metadata here, and the compose-time import (conversion) happens in
    /// `submit_scene`. Returns the fake `ImageData` (empty blob, real
    /// size) composed scenes embed as a plain image brush.
    #[cfg(target_os = "macos")]
    fn store_video_frame(
        &mut self,
        paint_id: VideoPaintId,
        pixel_buffer: &Retained<CVPixelBuffer>,
        width: u32,
        height: u32,
    ) -> Option<peniko::ImageData>;

    /// Drop the surfaces of layers the compositor no longer holds. `live`
    /// is the compositor's current layer set; every other layer's buffers
    /// are released (a navigated-away frame, a torn-down child, a removed
    /// video or canvas). Layers that are merely offscreen stay in the live
    /// set and keep their buffers, so scrolling does not reallocate them.
    fn retain_layers(&mut self, live: &HashSet<CompositingLayerId>);

    /// A one-line report of every resource this renderer still holds, for the
    /// graphics process's `[graphics-retained]` diagnostic.
    fn retained_report(&self) -> String;
}

#[cfg(target_os = "macos")]
mod video;

pub(crate) mod image;

/// The CPU readback backend: renders into an intermediate texture and ships
/// pixels through the webview's shared-memory ring. The backend off macOS
/// (GStreamer media backend) and on macOS when built with `cpu_readback`.
#[cfg(any(not(target_os = "macos"), feature = "cpu_readback"))]
pub(crate) mod cpu;
/// The zero-copy IOSurface backend (macOS default): renders directly into a
/// shared IOSurface texture.
#[cfg(all(target_os = "macos", not(feature = "cpu_readback")))]
mod iosurface;

#[cfg(any(not(target_os = "macos"), feature = "cpu_readback"))]
pub use cpu::{CpuRenderData, CpuRenderer};
#[cfg(all(target_os = "macos", not(feature = "cpu_readback")))]
pub use iosurface::{IosurfaceRenderer, SharedRenderData};
