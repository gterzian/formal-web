pub mod compositor;
// The zero-copy IOSurface surface backend: the default on macOS; disabled
// by the `cpu_readback` feature. IOSurface sharing is macOS-only.
#[cfg(all(target_os = "macos", not(feature = "cpu_readback")))]
pub mod iosurface;
pub mod renderer;

#[cfg(all(not(target_os = "macos"), feature = "zero_copy"))]
compile_error!(
    "the `zero_copy` feature requires macOS: IOSurface texture sharing is not available on this platform (use `cpu_readback` or no features)"
);

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::renderer::{ReadbackChannels, SharedGpu, SurfaceRenderer};
use compositor::{Compositor, CompositorVideoFrame, ContentFrame, LayerUpdate};
use crossbeam_channel::{Receiver, after, never, select, tick};
use ipc_messages::content::{
    CanvasId, FrameId, ImageIdentifier, WebviewId, deserialize_scene_from_slice,
};
use ipc_messages::graphics::{CompositionKind, FrameHitInfo, GraphicsCommand, GraphicsEvent};
use ipc_messages::media::{MediaPipelineId, VideoPaintId};
use log::{debug, error, info};
use media::backend::{MediaBackend, MediaBackendEvent, PipelineHandle};
use verification::TLATracer;

/// The share of the display deadline the composition waits for the top-level
/// frame: three quarters of the interval the embedder measured to the refresh
/// it targets. The remaining quarter is the time the composed frame has to
/// reach the window server before that refresh.
const COMPOSITION_DEADLINE_NUMERATOR: u64 = 3;
const COMPOSITION_DEADLINE_DENOMINATOR: u64 = 4;

/// The composed scene for one webview — the final result after compositing
/// all iframe and video embed sites into the root scene.
#[derive(Clone)]
pub struct ComposedScene {
    pub webview_id: WebviewId,
    /// The per-layer decomposition of this webview's composition. Each layer
    /// is its own surface; `render` is `Some` for layers re-rasterized this
    /// cycle (dirty) and `direct_surface` for layers presented from a shared
    /// surface. A clean layer that stays presented has both `None` and keeps
    /// its last surface.
    pub layers: Vec<LayerUpdate>,
    pub frame_hit_info: Vec<FrameHitInfo>,
    /// Viewport data for child frames, keyed by child webview_id.
    /// Populated during compose_scene from the compositor's visible_frame_viewports.
    pub child_viewports: HashMap<WebviewId, [f64; 4]>,
    /// Mapping from child frame_id (the content_frame_id used in embed sites)
    /// to the child webview_id. Used by the UA to route UI events to the
    /// correct child traversable instead of the root.
    pub child_frame_to_webview: HashMap<FrameId, WebviewId>,
    /// True when the composed scene contains animated content (video, CSS
    /// animations) that requires the UA to note a UI state update even
    /// without user input. `animating_frame_ids` lists which composed frames
    /// are animating, so the UA notes those navigables (and not static
    /// siblings).
    pub animating: bool,
    pub animating_frame_ids: Vec<FrameId>,
    /// Which composition path produced this scene (a top-level content
    /// frame, the render cycle's deadline, or an out-of-band layer). The UA
    /// traces the render-cycle action it implements and uses it to decide
    /// whether the composition settles the content update.
    pub composition_kind: CompositionKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisibleFrameViewport {
    pub frame_id: FrameId,
    pub offset_x: f32,
    pub offset_y: f32,
    pub width: u32,
    pub height: u32,
}

/// A webview's per-webview state: the compositor (scene assembly, fonts,
/// video frames) and the renderer (Vello + surface delivery, the ring, the
/// deferred scene).
struct WebviewState<R> {
    compositor: Compositor,
    /// The user agent's current render cycle for this webview, set by
    /// `RenderStarted`. A `PaintFrame` carrying an older cycle belongs to a
    /// superseded cycle and is dropped.
    cycle: u64,
    renderer: R,
    /// The current render cycle's composition deadline, armed by
    /// `RenderStarted` and cleared when the top-level frame arrives or the
    /// deadline expires. A layer that arrives before the top-level frame is
    /// composited against the last committed root at the deadline, so a
    /// worker's OffscreenCanvas keeps animating while the content event loop
    /// is blocked.
    cycle_deadline: Option<Instant>,
}

impl<R: SurfaceRenderer> WebviewState<R> {
    fn new(channels: ReadbackChannels<R::RenderData>) -> Self {
        Self {
            compositor: Compositor::default(),
            cycle: 0,
            renderer: R::new(channels).unwrap_or_else(|error| panic!("renderer init: {error}")),
            cycle_deadline: None,
        }
    }
}

/// Run the graphics extension over an already-established connection: the
/// entry point for the in-process transport, where the embedding process
/// registers this function as the graphics extension's runner instead of
/// launching the `formal-web-graphics` binary.
pub fn run_graphics_extension(
    server: ipc::ExtensionServer<GraphicsEvent, GraphicsCommand>,
) -> Result<(), String> {
    let receiver = ipc::crossbeam_proxy(server.connection.receiver);
    let event_tx = server.connection.sender.clone();

    // The media backend is chosen at compile time by feature: AVFoundation
    // on Apple platforms when it is the active backend (explicit feature, or
    // the default when no backend feature is selected); GStreamer otherwise.
    #[cfg(all(
        any(target_os = "macos", target_os = "ios"),
        any(feature = "backend-avfoundation", not(feature = "backend-gstreamer"))
    ))]
    let backend: Option<media::backend::avfoundation::AvfBackend> =
        match media::backend::avfoundation::AvfBackend::init() {
            Ok(backend) => {
                info!("[graphics] AVFoundation backend initialized");
                Some(backend)
            }
            Err(error) => {
                error!("[graphics] AVFoundation init failed: {error}");
                None
            }
        };

    #[cfg(not(all(
        any(target_os = "macos", target_os = "ios"),
        any(feature = "backend-avfoundation", not(feature = "backend-gstreamer"))
    )))]
    let backend: Option<media::backend::gstreamer::GStreamerBackend> =
        match media::backend::gstreamer::GStreamerBackend::init() {
            Ok(backend) => {
                info!("[graphics] GStreamer backend initialized");
                Some(backend)
            }
            Err(error) => {
                error!("[graphics] GStreamer init failed: {error}");
                None
            }
        };

    // The surface renderer is chosen at compile time by feature: the
    // zero-copy IOSurface renderer on macOS by default, the CPU readback
    // renderer off macOS and with `cpu_readback`.
    #[cfg(all(target_os = "macos", not(feature = "cpu_readback")))]
    run_graphics_process::<_, renderer::IosurfaceRenderer>(receiver, event_tx, backend);
    #[cfg(any(not(target_os = "macos"), feature = "cpu_readback"))]
    run_graphics_process::<_, renderer::CpuRenderer>(receiver, event_tx, backend);

    Ok(())
}

/// Run the graphics process event loop.
/// The media backend (if provided) runs directly in this loop — no separate IPC.
/// The pipeline_to_webview mapping is managed via RegisterMediaPipeline from content.
/// The surface renderer is chosen at compile time by feature and passed as
/// the generic `R` (see graphics/README.md); the loop interacts with it only
/// through the `SurfaceRenderer` trait.
pub fn run_graphics_process<B: MediaBackend + 'static, R: SurfaceRenderer>(
    cmd_rx: Receiver<ipc::IpcIncoming<GraphicsCommand>>,
    graphics_event_tx: ipc::IpcSender<GraphicsEvent>,
    media_backend: Option<B>,
) {
    let mut webviews: HashMap<WebviewId, WebviewState<R>> = HashMap::new();
    let event_sender = graphics_event_tx;

    // Readback plumbing created once at startup: a native poll thread blocks
    // on device.poll(Wait) for each submitted frame (firing the readback map
    // callbacks on the CPU path), so the select! loop never has to poll at an
    // interval or busy-wait. Completed frames arrive on the single
    // `render_done` channel, whose message type is the renderer's RenderData.
    let shared_gpu =
        std::rc::Rc::new(SharedGpu::new().unwrap_or_else(|error| panic!("renderer init: {error}")));
    let (channels, poll_rx, render_done_rx) = ReadbackChannels::<R::RenderData>::new(shared_gpu);
    let render_done_tx = channels.render_done_tx.clone();
    let poll_thread = std::thread::Builder::new()
        .name(String::from("formal-web:gpu-poll"))
        .spawn(move || {
            while let Ok(request) = poll_rx.recv() {
                // Block until the requested submission(s) complete; the map
                // callbacks registered with map_buffer_on_submit fire here,
                // delivering the completed frame to the main loop.
                if let Err(poll_error) = request.device.device.poll(wgpu::PollType::Wait {
                    submission_index: request.submission_index,
                    timeout: None,
                }) {
                    error!("[graphics] gpu poll failed: {poll_error:?}");
                }
                // Zero-copy path: no map callback exists; deliver the done
                // notice directly.
                if let Some(done) = request.done
                    && let Err(send_error) = render_done_tx.send(done)
                {
                    error!("[graphics] failed to deliver render done: {send_error}");
                }
            }
        })
        .expect("failed to spawn gpu poll thread");

    let mut finished_videos: HashSet<VideoPaintId> = HashSet::new();

    // The frame dimensions reported to the content process for each video
    // paint id, so a report is sent once per size instead of per frame.
    let mut reported_video_sizes: HashMap<VideoPaintId, (u32, u32)> = HashMap::new();

    // Media pipeline state.
    let mut pipelines: HashMap<MediaPipelineId, B::Pipeline> = HashMap::new();
    let mut pipeline_webview_map: HashMap<MediaPipelineId, PipelineWebview> = HashMap::new();
    // Sample tick: dynamically switches between never() (no active pipelines)
    // and tick(8ms) (at least one pipeline needs sampling). This avoids waking
    // the select! loop every 8ms when everything is idle.
    let mut sample_tick: Receiver<Instant> = never();
    let mut had_active_pipelines = false;
    // Composition-deadline timer: one `after()` at the earliest armed deadline
    // across webviews, replaced when that instant changes and dropped
    // (`never()`) when no deadline is armed. `after` cannot be cancelled, so a
    // composition that stores the top-level frame before its deadline clears
    // the webview's deadline, which retires the receiver on the next pass.
    let mut deadline_timer: Receiver<Instant> = never();
    let mut deadline_timer_at: Option<Instant> = None;

    // Reverse mapping from child webview -> (parent webview, content_frame_id).
    // Populated by RegisterChildNavigableHost and used in PaintFrame to remap
    // child PaintFrames into the parent's compositor slot.
    let mut child_webview_to_parent: HashMap<WebviewId, (WebviewId, FrameId)> = HashMap::new();
    // The navigable that registered each image, so the decode report reaches the
    // content process whose image processing model is waiting for it.  The
    // decoded pixels themselves are stored in the registering navigable's root
    // webview, whose compositor composes the frame that draws them.
    let mut image_owners: HashMap<ImageIdentifier, WebviewId> = HashMap::new();

    // Mapping from offscreen canvas id -> owning webview. Populated by
    // RegisterCanvas; CanvasPaint uses it to route the committed scene to the
    // owning webview's compositor.
    let mut canvas_to_webview: HashMap<CanvasId, WebviewId> = HashMap::new();

    // The RenderingOpportunity tracer. The user agent hands the sender over as
    // the process's first command, so every composition this process delivers is
    // traced.
    let mut tla_tracer = TLATracer::new("RenderingOpportunity", "formal-web:graphics", None);

    // Use crossbeam's never() channel when there's no backend so the select! loop
    // has a single uniform structure regardless of whether a backend exists.
    let (mut backend, media_event_rx) = match media_backend {
        Some(b) => {
            let rx = b.event_receiver();
            (Some(b), rx)
        }
        None => (None, never()),
    };

    loop {
        // Dynamically switch the sample tick: when at least one pipeline
        // needs sampling, use an 8ms tick. When none do, use never() so the
        // select! loop doesn't wake up at all for sampling.
        let has_active_pipelines = pipelines.values().any(|p| !p.is_done());
        if has_active_pipelines && !had_active_pipelines {
            sample_tick = tick(Duration::from_millis(8));
            had_active_pipelines = true;
        } else if !has_active_pipelines && had_active_pipelines {
            sample_tick = never();
            had_active_pipelines = false;
        }
        // A deadline that expired while another event woke the loop is checked
        // here: the one-shot below only covers the earliest deadline still in
        // the future, and an out-of-band layer that becomes dirty after its
        // webview's deadline has passed (a worker's `CanvasPaint`, a video
        // frame) must still compose against the committed root.
        if webviews.values().any(|slot| {
            slot.cycle_deadline
                .is_some_and(|deadline| deadline <= Instant::now())
        }) {
            compose_expired_deadlines(
                &mut webviews,
                &pipeline_webview_map,
                &finished_videos,
                &child_webview_to_parent,
                &event_sender,
                &mut tla_tracer,
            );
        }
        // Arm one timer for the earliest deadline still ahead of us. A
        // deadline the timer already fired for is not re-armed (its fire is
        // what woke the loop), and a composition that cleared its webview's
        // deadline retires the timer, so `after` is set once per deadline.
        let next_deadline = webviews
            .values()
            .filter_map(|slot| slot.cycle_deadline)
            .filter(|deadline| *deadline > Instant::now())
            .min();
        if next_deadline != deadline_timer_at {
            deadline_timer_at = next_deadline;
            deadline_timer = match next_deadline {
                Some(deadline) => after(deadline.saturating_duration_since(Instant::now())),
                None => never(),
            };
        }

        select! {
            recv(cmd_rx) -> cmd => {
                let Ok(incoming) = cmd else { break };
                if handle_command(
                    incoming.payload,
                    &mut webviews,
                    &incoming.shmem_regions,
                    &mut pipelines,
                    &mut pipeline_webview_map,
                    backend.as_mut(),
                    &mut child_webview_to_parent,
                    &mut canvas_to_webview,
                    &mut image_owners,
                    &mut finished_videos,
                    &mut reported_video_sizes,
                    &channels,
                    &event_sender,
                    &mut tla_tracer,
                ) {
                    break;
                }
            }
            recv(media_event_rx) -> event => {
                let Ok(event) = event else { break };
                handle_media_event(
                    event,
                    &pipeline_webview_map,
                    &mut webviews,
                    &event_sender,
                    &child_webview_to_parent,
                    &mut finished_videos,
                    &mut reported_video_sizes,
                    &mut tla_tracer,
                );
            }
            recv(sample_tick) -> _ => {
                // Only sample pipelines that haven't reached end-of-stream.
                // Sampling an idle pipeline burns CPU running the AVFoundation
                // run loop drain (NSRunLoop::runUntilDate with 8ms timeout).
                for pipeline in pipelines.values() {
                    if !pipeline.is_done() {
                        pipeline.sample();
                    }
                }
            }
            recv(render_done_rx) -> done => {
                let Ok(done) = done else { break };
                handle_render_done(&mut webviews, &event_sender, done, &mut tla_tracer);
            }
            recv(deadline_timer) -> _ => {
                compose_expired_deadlines(
                    &mut webviews,
                    &pipeline_webview_map,
                    &finished_videos,
                    &child_webview_to_parent,
                    &event_sender,
                    &mut tla_tracer,
                );
            }
        }
    }

    // Shutdown: drop every poll sender (the renderers' ReadbackChannels clones
    // and the main channels) so the poll thread's channel closes, then join it.
    // The poll thread may still be blocked in device.poll(Wait) for the current
    // submission; that completes, the next recv() sees the closed channel, and
    // the thread exits.
    drop(webviews);
    drop(channels);
    if let Err(error) = poll_thread.join() {
        error!("[graphics] gpu poll thread panicked: {error:?}");
    }
}

/// The webview one media pipeline is tied to: the webview whose compositor
/// receives the decoded frames — the root webview of the navigable that owns
/// the `<video>` element, so a video inside an iframe is composed into the
/// parent's frame tree.
#[derive(Clone, Copy)]
struct PipelineWebview {
    storage: WebviewId,
    paint_id: VideoPaintId,
}

#[allow(clippy::too_many_arguments)]
fn handle_media_event<R: SurfaceRenderer>(
    event: MediaBackendEvent,
    pipeline_webview_map: &HashMap<MediaPipelineId, PipelineWebview>,
    webviews: &mut HashMap<WebviewId, WebviewState<R>>,
    composed_scene_sender: &ipc::IpcSender<GraphicsEvent>,
    child_webview_to_parent: &HashMap<WebviewId, (WebviewId, FrameId)>,
    finished_videos: &mut HashSet<VideoPaintId>,
    reported_video_sizes: &mut HashMap<VideoPaintId, (u32, u32)>,
    tla_tracer: &mut TLATracer,
) {
    match event {
        MediaBackendEvent::Frame(mut video_frame) => {
            let pipeline_id = video_frame.pipeline_id;
            let Some(pipeline) = pipeline_webview_map.get(&pipeline_id).copied() else {
                debug!("[graphics] frame for unknown pipeline {:?}", pipeline_id);
                return;
            };
            let webview_id = pipeline.storage;
            let paint_id = pipeline.paint_id;
            debug!(
                "[graphics] video frame arrived pipeline={:?} webview={:?}",
                pipeline_id, webview_id
            );
            let pixel_bytes: std::sync::Arc<[u8]> = std::mem::take(&mut video_frame.data).into();
            let frame_size = (video_frame.width, video_frame.height);
            report_video_intrinsic_size(
                webview_id,
                paint_id,
                frame_size,
                reported_video_sizes,
                composed_scene_sender,
            );
            let cf = CompositorVideoFrame {
                video_paint_id: paint_id,
                width: video_frame.width,
                height: video_frame.height,
                content: compositor::VideoFrameContent::Bytes(pixel_bytes),
                dirty: true,
            };
            if let Some(slot) = webviews.get_mut(&webview_id) {
                slot.compositor.update_video_frame(cf);
            }
            report_out_of_band_layer_change(webviews, webview_id, composed_scene_sender);
        }
        // AVFoundation video frames arrive as GPU pixel buffers and are
        // composited as textures; GStreamer delivers CPU bytes (Frame
        // above). The variant exists only when AVFoundation is the active
        // media backend (explicit feature, or the default on macOS when no
        // backend feature is selected).
        #[cfg(all(
            target_os = "macos",
            any(feature = "backend-avfoundation", not(feature = "backend-gstreamer"))
        ))]
        MediaBackendEvent::PixelBufferFrame(frame) => {
            let pipeline_id = frame.pipeline_id;
            let Some(pipeline) = pipeline_webview_map.get(&pipeline_id).copied() else {
                debug!(
                    "[graphics] pixel buffer frame for unknown pipeline {:?}",
                    pipeline_id
                );
                return;
            };
            let webview_id = pipeline.storage;
            let paint_id = pipeline.paint_id;
            let Some(slot) = webviews.get_mut(&webview_id) else {
                return;
            };
            // Store the raw frame on the renderer without touching the GPU:
            // the conversion (import) is deferred to the next compose, which
            // converts only frames newer than the last imported one into the
            // same encoder as the Vello render (a single submission per
            // compose, so the import does not contend with the gpu poll
            // thread).
            let Some(resource_id) = slot.renderer.store_video_frame(
                paint_id,
                frame.pixel_buffer(),
                frame.width,
                frame.height,
            ) else {
                error!(
                    "[graphics] failed to store video texture pipeline={:?}",
                    pipeline_id
                );
                return;
            };
            report_video_intrinsic_size(
                webview_id,
                paint_id,
                (frame.width, frame.height),
                reported_video_sizes,
                composed_scene_sender,
            );
            let cf = CompositorVideoFrame {
                video_paint_id: paint_id,
                width: frame.width,
                height: frame.height,
                content: compositor::VideoFrameContent::Texture(resource_id),
                dirty: true,
            };
            slot.compositor.update_video_frame(cf);
            report_out_of_band_layer_change(webviews, webview_id, composed_scene_sender);
        }
        MediaBackendEvent::Eos { pipeline_id } => {
            if let Some(pipeline) = pipeline_webview_map.get(&pipeline_id).copied() {
                // The pipeline will not produce more frames; a pending
                // composition must not wait on it. The last video frame stays
                // in the compositor and continues to render as a static image.
                finished_videos.insert(pipeline.paint_id);
                maybe_compose(
                    webviews,
                    pipeline.storage,
                    &expected_videos(pipeline_webview_map, finished_videos),
                    child_webview_to_parent,
                    composed_scene_sender,
                    tla_tracer,
                );
            }
        }
        MediaBackendEvent::Error {
            pipeline_id,
            message,
        } => {
            error!("[graphics] pipeline {:?} error: {}", pipeline_id, message);
            // The pipeline will never deliver a frame; a pending composition
            // must not wait on it.
            if let Some(pipeline) = pipeline_webview_map.get(&pipeline_id).copied() {
                finished_videos.insert(pipeline.paint_id);
                maybe_compose(
                    webviews,
                    pipeline.storage,
                    &expected_videos(pipeline_webview_map, finished_videos),
                    child_webview_to_parent,
                    composed_scene_sender,
                    tla_tracer,
                );
            }
        }
        MediaBackendEvent::DurationChanged {
            pipeline_id,
            duration_secs,
        } => {
            debug!(
                "[graphics] pipeline {:?} duration: {}s",
                pipeline_id, duration_secs
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_command<B: MediaBackend + 'static, R: SurfaceRenderer>(
    cmd: GraphicsCommand,
    webviews: &mut HashMap<WebviewId, WebviewState<R>>,
    shmem_regions: &HashMap<usize, ipc::IpcSharedRegion>,
    pipelines: &mut HashMap<MediaPipelineId, B::Pipeline>,
    pipeline_webview_map: &mut HashMap<MediaPipelineId, PipelineWebview>,
    media_backend: Option<&mut B>,
    child_webview_to_parent: &mut HashMap<WebviewId, (WebviewId, FrameId)>,
    canvas_to_webview: &mut HashMap<CanvasId, WebviewId>,
    image_owners: &mut HashMap<ImageIdentifier, WebviewId>,
    finished_videos: &mut HashSet<VideoPaintId>,
    reported_video_sizes: &mut HashMap<VideoPaintId, (u32, u32)>,
    channels: &ReadbackChannels<R::RenderData>,
    composed_scene_sender: &ipc::IpcSender<GraphicsEvent>,
    tla_tracer: &mut TLATracer,
) -> bool {
    match cmd {
        GraphicsCommand::SetTraceSender(sender) => tla_tracer.set_sender(sender),
        GraphicsCommand::RegisterWebview { webview_id } => {
            // A child navigable's frames are composed by the root webview's
            // compositor (`PaintFrame` remaps them), so a slot for the child
            // would build a renderer — its own wgpu device, Vello renderer and
            // shader pipelines — that never renders. Register only webviews
            // that compose their own frames: the root of a frame tree.
            if child_webview_to_parent.contains_key(&webview_id) {
                debug!(
                    "[graphics] not registering child webview {:?}: composed by its root",
                    webview_id
                );
                return false;
            }
            debug!("[graphics] registering webview {:?}", webview_id);
            webviews
                .entry(webview_id)
                .or_insert_with(|| WebviewState::new(channels.clone()));
        }
        GraphicsCommand::UnregisterWebview { webview_id } => {
            debug!("[graphics] unregistering webview {:?}", webview_id);
            // Release the images this navigable registered in a root webview.
            // The content process's own UnregisterImages races this command, and
            // once the webview is gone its chain entry cannot resolve the root.
            let owned_images: Vec<ImageIdentifier> = image_owners
                .iter()
                .filter(|(_, owner)| **owner == webview_id)
                .map(|(image_id, _)| image_id.clone())
                .collect();
            if !owned_images.is_empty() {
                let root_webview_id = root_webview_owner(child_webview_to_parent, webview_id);
                if let Some(slot) = webviews.get_mut(&root_webview_id) {
                    slot.compositor.remove_images(&owned_images);
                    slot.renderer.release_images(&owned_images);
                }
                for image_id in &owned_images {
                    image_owners.remove(image_id);
                }
            }
            webviews.remove(&webview_id);
            debug!(
                "[graphics-retained] unregister_webview removed={webview_id:?} webviews_left={}",
                webviews.len()
            );
            // Drop canvas registrations owned by the removed webview so a
            // canvas id whose owner is gone does not keep routing paints.
            canvas_to_webview.retain(|_, owner| *owner != webview_id);
            // If the webview is a child navigable, its frames were composed
            // into the parent's compositor. Mark the child frame removed so
            // a deferred composition of the parent never waits for a frame
            // that will not arrive (the iframe was torn down), and release
            // any composition already pending on it.
            if let Some((parent_webview_id, content_frame_id)) =
                child_webview_to_parent.remove(&webview_id)
            {
                let root_webview_id =
                    root_webview_owner(child_webview_to_parent, parent_webview_id);
                info!(
                    "[render-pipe] Graphics unregister child webview={:?} parent={:?} frame={}",
                    webview_id, parent_webview_id, content_frame_id.0
                );
                if let Some(parent_slot) = webviews.get_mut(&root_webview_id) {
                    parent_slot
                        .compositor
                        .mark_child_frame_removed(content_frame_id);
                }
                maybe_compose(
                    webviews,
                    root_webview_id,
                    &expected_videos(pipeline_webview_map, finished_videos),
                    child_webview_to_parent,
                    composed_scene_sender,
                    tla_tracer,
                );
            }
        }
        GraphicsCommand::PaintFrame { frame } => {
            // Remap child PaintFrames into the parent's compositor slot.
            // A child navigable's frame belongs to the root webview's compositor
            // at any nesting depth: the root composes the whole frame tree, so a
            // grandchild frame is stored beside its parent's frame.
            let (target_webview_id, actual_frame_id, is_root_candidate) =
                if let Some(&(_, content_frame_id)) =
                    child_webview_to_parent.get(&frame.traversable_id)
                {
                    (
                        root_webview_owner(child_webview_to_parent, frame.traversable_id),
                        content_frame_id,
                        false,
                    )
                } else {
                    (frame.traversable_id, frame.frame_id, true)
                };
            let webview_id = target_webview_id;
            let slot = webviews
                .entry(webview_id)
                .or_insert_with(|| WebviewState::new(channels.clone()));
            let composition = frame.composition.clone();
            let viewport_width = frame.viewport_width;
            let viewport_height = frame.viewport_height;
            let frame_id = actual_frame_id;
            let frame_cycle = frame.cycle;
            let animating = frame.animating;
            let scene_unchanged = frame.scene_unchanged;
            info!(
                "[render-pipe] Graphics store frame id={} traversable={} webview={} root_candidate={} viewport={}x{} children={}",
                frame_id.0,
                frame.traversable_id.0,
                webview_id.0,
                is_root_candidate,
                viewport_width,
                viewport_height,
                composition.embed_sites.len()
            );
            // Decode before the cycle check: a document sends each font once,
            // on the frame that first draws it, and every later frame
            // references it by id. `decode_frame` is what registers them, so a
            // frame dropped as superseded still leaves its fonts behind for
            // the frames the user agent keeps asking for.
            let recorded_scene = match slot.compositor.decode_frame(frame, shmem_regions) {
                Ok(scene) => scene,
                Err(error) => {
                    error!("[graphics] deserialize paint frame: {error}");
                    return false;
                }
            };
            if frame_cycle < slot.cycle {
                debug!(
                    "[render-pipe] dropped frame from superseded cycle webview={} frame_cycle={} current_cycle={}",
                    webview_id.0, frame_cycle, slot.cycle
                );
                verification::tla_log!(
                    *tla_tracer,
                    -> "RenderingOpportunity",
                    "FrameDropped",
                    webview_id.0
                );
                return false;
            }
            let frame_dirty = slot.compositor.store_frame(
                frame_id,
                ContentFrame {
                    viewport_width,
                    viewport_height,
                    composition,
                    scene: recorded_scene,
                    scene_unchanged,
                },
                is_root_candidate,
            );
            // Record the animating flag of every stored frame (top-level and
            // child): the composed scene aggregates it so the UA keeps
            // noting UI state updates while any composing frame animates.
            slot.compositor.note_frame_animating(frame_id, animating);
            // Only the top-level frame drives composition: child
            // PaintFrames and video frames are buffered locally and included
            // when the top-level frame triggers composition. This ensures
            // exactly one texture per render cycle regardless of how many
            // embedded frames exist.
            if is_root_candidate {
                // Defer composition until every embedded frame the
                // top-level frame references has arrived, so a child frame
                // racing behind it is still included (never dropped). The
                // top-level frame arrived: the cycle's deadline is satisfied.
                // Traced before the deadline is cleared, so the model learns
                // the frame arrived at the user agent's behalf.
                verification::tla_log!(
                    *tla_tracer,
                    -> "RenderingOpportunity",
                    "FrameStored",
                    webview_id.0
                );
                slot.compositor
                    .mark_composition_pending(CompositionKind::ContentUpdate);
                slot.cycle_deadline = None;
            } else {
                // A cross-origin iframe's content changed: note a UI state
                // update for the parent traversable so its render cycle
                // re-composes and includes the child's new frame. Without
                // this, the child's change sits in the parent's compositor
                // until an unrelated input event happens to drive a top-level
                // render. Only note it when the child's content actually
                // changed, so a duplicate child frame (a static child
                // re-sending during a video-driven cycle) does not spin the
                // parent.
                if frame_dirty {
                    info!(
                        "[render-pipe] Graphics child frame changed parent={:?} frame={}",
                        webview_id.0, frame_id.0
                    );
                    if let Err(send_error) = composed_scene_sender.send(
                        ipc_messages::graphics::GraphicsEvent::CompositionChanged { webview_id },
                    ) {
                        error!(
                            "[graphics] failed to send CompositionChanged for {:?}: {send_error}",
                            webview_id
                        );
                    }
                }
            }
            maybe_compose(
                webviews,
                webview_id,
                &expected_videos(pipeline_webview_map, finished_videos),
                child_webview_to_parent,
                composed_scene_sender,
                tla_tracer,
            );
        }
        GraphicsCommand::ComposeOutOfBand { webview_id } => {
            // The UA answered a reported out-of-band layer change. Compose
            // only when such a layer is actually dirty (a frame may have been
            // presented by an earlier composition), and never in the middle of
            // a content render cycle: that cycle's frame composes the stored
            // video frame, so composing here would present the stale root and
            // then compose again.
            let should_compose = webviews.get(&webview_id).is_some_and(|slot| {
                slot.cycle_deadline.is_none() && slot.compositor.has_dirty_out_of_band_layer()
            });
            if !should_compose {
                return false;
            }
            if let Some(slot) = webviews.get_mut(&webview_id) {
                slot.compositor
                    .mark_composition_pending(CompositionKind::OutOfBand);
            }
            maybe_compose(
                webviews,
                webview_id,
                &expected_videos(pipeline_webview_map, finished_videos),
                child_webview_to_parent,
                composed_scene_sender,
                tla_tracer,
            );
        }
        GraphicsCommand::RenderStarted {
            webview_id,
            deadline_ms,
            cycle,
        } => {
            let slot = webviews
                .entry(webview_id)
                .or_insert_with(|| WebviewState::new(channels.clone()));
            if cycle != slot.cycle {
                // The user agent superseded the previous cycle (a missed
                // frame): whatever it still had pending belongs to the
                // abandoned cycle.
                slot.compositor.abandon_cycle();
                slot.cycle = cycle;
            }
            // Compose three quarters of the way to the display refresh the
            // embedder targets: the remaining quarter is the time the composed
            // frame has to reach the window server before that refresh.
            let composition_deadline = Duration::from_millis(
                deadline_ms.saturating_mul(COMPOSITION_DEADLINE_NUMERATOR)
                    / COMPOSITION_DEADLINE_DENOMINATOR,
            );
            slot.cycle_deadline = Some(Instant::now() + composition_deadline);
            debug!(
                "[render-pipe] Graphics render started webview={} display_deadline_ms={} composition_deadline_ms={}",
                webview_id.0,
                deadline_ms,
                composition_deadline.as_millis()
            );
        }
        GraphicsCommand::RegisterImage {
            webview_id,
            image_id,
            data_shmem_key,
        } => {
            let registering_webview_id = webview_id;
            let webview_id = root_webview_owner(child_webview_to_parent, webview_id);
            let bytes = shmem_regions
                .get(&data_shmem_key)
                .map(|region| region.as_slice())
                .unwrap_or_default();
            let slot = webviews
                .entry(webview_id)
                .or_insert_with(|| WebviewState::new(channels.clone()));
            let stored = slot.renderer.store_image(&image_id, bytes);
            let result = match stored {
                Ok((stored, decoded)) => {
                    slot.compositor
                        .insert_image(image_id.clone(), stored, decoded);
                    debug!(
                        "[render-pipe] Graphics register image webview={:?} size={}x{} format={:?} encoded_bytes={}",
                        webview_id,
                        decoded.width,
                        decoded.height,
                        decoded.format,
                        bytes.len()
                    );
                    Ok(decoded)
                }
                Err(error) => {
                    error!("[render-pipe] Graphics failed to decode image: {error}");
                    Err(error)
                }
            };
            image_owners.insert(image_id.clone(), registering_webview_id);
            if let Err(send_error) = composed_scene_sender.send(GraphicsEvent::ImageDecoded {
                webview_id: registering_webview_id,
                image_id,
                result,
            }) {
                error!(
                    "[graphics] failed to report image decode result for {:?}: {send_error}",
                    registering_webview_id
                );
            }
        }
        GraphicsCommand::UnregisterImages {
            webview_id,
            image_ids,
        } => {
            let webview_id = root_webview_owner(child_webview_to_parent, webview_id);
            if let Some(slot) = webviews.get_mut(&webview_id) {
                slot.compositor.remove_images(&image_ids);
                slot.renderer.release_images(&image_ids);
            }
            for image_id in &image_ids {
                image_owners.remove(image_id);
            }
            debug!(
                "[graphics-retained] unregister_images webview={webview_id:?} removed={} owners_left={}",
                image_ids.len(),
                image_owners.len()
            );
        }
        GraphicsCommand::RemoveVideoFrame {
            webview_id,
            paint_id,
        } => {
            let webview_id = root_webview_owner(child_webview_to_parent, webview_id);
            if let Some(slot) = webviews.get_mut(&webview_id) {
                slot.compositor.remove_video_frame(paint_id);
            }
            reported_video_sizes.remove(&paint_id);
            debug!("[graphics-retained] remove_video_frame removed={paint_id:?}");
        }
        GraphicsCommand::RegisterChildNavigableHost {
            child_webview_id,
            parent_traversable_id,
            content_frame_id,
        } => {
            info!(
                "[render-pipe] Graphics register child host child={:?} parent={:?} frame={}",
                child_webview_id, parent_traversable_id, content_frame_id.0
            );
            child_webview_to_parent
                .insert(child_webview_id, (parent_traversable_id, content_frame_id));
        }
        GraphicsCommand::RegisterCanvas {
            webview_id,
            canvas_id,
        } => {
            let webview_id = root_webview_owner(child_webview_to_parent, webview_id);
            info!(
                "[render-pipe] Graphics register canvas canvas={:?} webview={:?}",
                canvas_id, webview_id
            );
            canvas_to_webview.insert(canvas_id, webview_id);
        }
        GraphicsCommand::UnregisterCanvas { canvas_id } => {
            let Some(webview_id) = canvas_to_webview.remove(&canvas_id) else {
                return false;
            };
            let Some(slot) = webviews.get_mut(&webview_id) else {
                return false;
            };
            info!(
                "[render-pipe] Graphics unregister canvas canvas={:?} webview={:?}",
                canvas_id, webview_id
            );
            slot.compositor.remove_canvas_frame(canvas_id);
            // Release the layer's shared surfaces now: no composition will
            // render it again, and nothing else would trigger the sweep.
            slot.renderer
                .retain_layers(&slot.compositor.live_layer_ids());
            debug!(
                "[graphics-retained] unregister_canvas removed={canvas_id:?} canvases_left={}",
                slot.compositor.canvas_frame_count()
            );
        }
        GraphicsCommand::CanvasPaint {
            canvas_id,
            width,
            height,
            scene_shmem_key,
        } => {
            let Some(&webview_id) = canvas_to_webview.get(&canvas_id) else {
                error!("[graphics] canvas paint for unregistered canvas {canvas_id:?}");
                return false;
            };
            let scene_bytes = shmem_regions
                .get(&scene_shmem_key)
                .map(|region| region.as_slice())
                .unwrap_or_default();
            let recorded_scene = match deserialize_scene_from_slice(scene_bytes) {
                Ok(scene) => scene,
                Err(error) => {
                    error!("[graphics] deserialize canvas scene: {error}");
                    return false;
                }
            };
            info!(
                "[render-pipe] Graphics canvas paint canvas={:?} webview={:?} size={}x{}",
                canvas_id, webview_id, width, height
            );
            let slot = webviews
                .entry(webview_id)
                .or_insert_with(|| WebviewState::new(channels.clone()));
            slot.compositor
                .store_canvas_frame(compositor::CompositorCanvasFrame {
                    canvas_id,
                    width,
                    height,
                    scene: recorded_scene,
                    dirty: true,
                });
            // The canvas layer changed without the top-level content process
            // driving a render; note a UI state update for the owner
            // traversable so its render cycle re-composes the canvas layer.
            if let Err(send_error) = composed_scene_sender
                .send(ipc_messages::graphics::GraphicsEvent::CompositionChanged { webview_id })
            {
                error!(
                    "[graphics] failed to send CompositionChanged for canvas {:?}: {send_error}",
                    canvas_id
                );
            }
            maybe_compose(
                webviews,
                webview_id,
                &expected_videos(pipeline_webview_map, finished_videos),
                child_webview_to_parent,
                composed_scene_sender,
                tla_tracer,
            );
        }
        GraphicsCommand::ChildNavigationFinalized {
            parent_traversable_id,
            content_frame_id,
        } => {
            info!(
                "[render-pipe] Graphics child navigation finalized parent={:?} frame={}",
                parent_traversable_id, content_frame_id.0
            );
            if let Some(slot) = webviews.get_mut(&parent_traversable_id) {
                slot.compositor
                    .note_child_navigation_finalized(content_frame_id);
                // The child's frames are gone from the parent's committed
                // set, so its layer surfaces are dead: release them now
                // instead of waiting for the parent's next composition.
                slot.renderer
                    .retain_layers(&slot.compositor.live_layer_ids());
            }
            log_retained_summary(
                webviews,
                parent_traversable_id,
                image_owners.len(),
                pipelines.len(),
                canvas_to_webview.len(),
            );
        }
        GraphicsCommand::NavigationFinalized { webview_id } => {
            info!(
                "[render-pipe] Graphics navigation finalized webview={:?}",
                webview_id
            );
            if let Some(slot) = webviews.get_mut(&webview_id) {
                slot.compositor.note_navigation_finalized();
                // Every layer this webview held belonged to the outgoing
                // document, whose surfaces the embedder has already taken
                // over: release the renderer's references at the navigation
                // instead of waiting for the incoming document's first
                // composition.
                slot.renderer
                    .retain_layers(&slot.compositor.live_layer_ids());
            }
            log_retained_summary(
                webviews,
                webview_id,
                image_owners.len(),
                pipelines.len(),
                canvas_to_webview.len(),
            );
        }
        GraphicsCommand::CreateMediaPipeline {
            pipeline_id,
            url,
            webview_id,
            video_paint_id,
        } => {
            debug!(
                "[graphics:media] create pipeline {:?} url={} webview={:?} paint={:?}",
                pipeline_id, url, webview_id, video_paint_id
            );
            pipeline_webview_map.insert(
                pipeline_id,
                PipelineWebview {
                    storage: root_webview_owner(child_webview_to_parent, webview_id),
                    paint_id: video_paint_id,
                },
            );
            if let Some(backend) = media_backend {
                match backend.create_pipeline(pipeline_id, url) {
                    Ok(pipeline) => {
                        pipelines.insert(pipeline_id, pipeline);
                    }
                    Err(e) => error!("[graphics:media] create failed: {e}"),
                }
            }
        }
        GraphicsCommand::MediaPlay { pipeline_id } => {
            if let Some(p) = pipelines.get(&pipeline_id)
                && let Err(e) = p.play()
            {
                error!("[graphics:media] play: {e}");
            }
        }
        GraphicsCommand::MediaPause { pipeline_id } => {
            if let Some(p) = pipelines.get(&pipeline_id)
                && let Err(e) = p.pause()
            {
                error!("[graphics:media] pause: {e}");
            }
        }
        GraphicsCommand::MediaSeek {
            pipeline_id,
            position_secs,
        } => {
            if let Some(p) = pipelines.get(&pipeline_id)
                && let Err(e) = p.seek(position_secs)
            {
                error!("[graphics:media] seek: {e}");
            }
        }
        GraphicsCommand::MediaDestroy { pipeline_id } => {
            if let Some(pipeline) = pipelines.remove(&pipeline_id)
                && let Err(e) = pipeline.destroy()
            {
                error!("[graphics:media] destroy: {e}");
            }
            // The paint id will never produce more frames; drop it from the
            // expected set so a pending composition does not wait on it, and
            // from the compositor so its layer surface and decoded pixel
            // buffer are released with the pipeline.
            if let Some(pipeline) = pipeline_webview_map.remove(&pipeline_id) {
                finished_videos.remove(&pipeline.paint_id);
                reported_video_sizes.remove(&pipeline.paint_id);
                if let Some(slot) = webviews.get_mut(&pipeline.storage) {
                    slot.compositor.remove_video_frame(pipeline.paint_id);
                    slot.renderer
                        .retain_layers(&slot.compositor.live_layer_ids());
                }
                debug!(
                    "[graphics-retained] media_destroy pipeline={pipeline_id:?} removed_video={:?}",
                    pipeline.paint_id
                );
                log_retained_summary(
                    webviews,
                    pipeline.storage,
                    image_owners.len(),
                    pipelines.len(),
                    canvas_to_webview.len(),
                );
                maybe_compose(
                    webviews,
                    pipeline.storage,
                    &expected_videos(pipeline_webview_map, finished_videos),
                    child_webview_to_parent,
                    composed_scene_sender,
                    tla_tracer,
                );
            }
        }

        GraphicsCommand::Shutdown => return true,
    }
    false
}

/// The root webview of `webview_id`: the webview whose compositor composes a
/// child navigable's frames, at any nesting depth.  A top-level navigable is
/// its own root.
fn root_webview_owner(
    child_webview_to_parent: &HashMap<WebviewId, (WebviewId, FrameId)>,
    webview_id: WebviewId,
) -> WebviewId {
    let mut root = webview_id;
    let mut visited = HashSet::from([root]);
    while let Some(&(parent_webview_id, _)) = child_webview_to_parent.get(&root) {
        if !visited.insert(parent_webview_id) {
            break;
        }
        root = parent_webview_id;
    }
    root
}

/// Log every retained-resource counter the graphics process can attribute:
/// the webview's compositor maps and surface backend, plus the maps shared by
/// the process. Emitted at navigation and teardown points so a counter that
/// ratchets up across navigations stands out from one that returns to its
/// floor.
#[allow(clippy::too_many_arguments)]
fn log_retained_summary<R: SurfaceRenderer>(
    webviews: &HashMap<WebviewId, WebviewState<R>>,
    webview_id: WebviewId,
    image_owners: usize,
    pipelines: usize,
    canvases_routed: usize,
) {
    let Some(slot) = webviews.get(&webview_id) else {
        return;
    };
    let (committed, pending, videos, canvases, images) = slot.compositor.retained_counts();
    debug!(
        "[graphics-retained] summary webview={webview_id:?} committed={committed} pending={pending} videos={videos} canvases={canvases} images={images} image_owners={image_owners} pipelines={pipelines} canvases_routed={canvases_routed} webviews={} {}",
        webviews.len(),
        slot.renderer.retained_report()
    );
}

/// The video paint ids whose pipeline is live and will produce more frames:
/// a pending composition waits for a frame from these, but never waits on a
/// paint id with no pipeline or one that ended or failed.
fn expected_videos(
    pipeline_webview_map: &HashMap<MediaPipelineId, PipelineWebview>,
    finished_videos: &HashSet<VideoPaintId>,
) -> HashSet<VideoPaintId> {
    pipeline_webview_map
        .values()
        .map(|pipeline| pipeline.paint_id)
        .filter(|paint_id| !finished_videos.contains(paint_id))
        .collect()
}

/// Compose the webviews whose render-cycle deadline expired without a
/// top-level frame. The composition runs against the last committed root, so
/// an embedded layer that did arrive (a worker's OffscreenCanvas commit) is
/// presented even though the content event loop has not produced its
/// top-level frame.
fn compose_expired_deadlines<R: SurfaceRenderer>(
    webviews: &mut HashMap<WebviewId, WebviewState<R>>,
    pipeline_webview_map: &HashMap<MediaPipelineId, PipelineWebview>,
    finished_videos: &HashSet<VideoPaintId>,
    child_webview_to_parent: &HashMap<WebviewId, (WebviewId, FrameId)>,
    composed_scene_sender: &ipc::IpcSender<GraphicsEvent>,
    tla_tracer: &mut TLATracer,
) {
    let now = Instant::now();
    let expired: Vec<WebviewId> = webviews
        .iter()
        .filter(|(_, slot)| slot.cycle_deadline.is_some_and(|deadline| deadline <= now))
        .map(|(webview_id, _)| *webview_id)
        .collect();
    for webview_id in expired {
        // The deadline stands in for the missing top-level frame: mark the
        // composition pending so `maybe_compose` proceeds. It only composes
        // when a root frame exists to compose against (the very first frame
        // still has to come from content) and an out-of-band layer (canvas or
        // video) actually changed; without that there is nothing to present
        // early, and a top-level frame will compose the cycle normally.
        let should_compose = webviews.get(&webview_id).is_some_and(|slot| {
            slot.compositor.top_level_frame_id().is_some()
                && slot.compositor.has_dirty_out_of_band_layer()
        });
        if !should_compose {
            continue;
        }
        if let Some(slot) = webviews.get_mut(&webview_id) {
            slot.cycle_deadline = None;
            slot.compositor
                .mark_composition_pending(CompositionKind::Deadline);
        }
        maybe_compose(
            webviews,
            webview_id,
            &expected_videos(pipeline_webview_map, finished_videos),
            child_webview_to_parent,
            composed_scene_sender,
            tla_tracer,
        );
    }
}

/// Report a stored video frame to the user agent, which answers with
/// `ComposeOutOfBand`: the video's layer changed without a content update, so
/// the composition that presents it is the UA's decision, like every other
/// composition in the render cycle.
fn report_out_of_band_layer_change<R: SurfaceRenderer>(
    webviews: &HashMap<WebviewId, WebviewState<R>>,
    webview_id: WebviewId,
    composed_scene_sender: &ipc::IpcSender<GraphicsEvent>,
) {
    // Nothing to present before the first top-level frame commits: the
    // arriving composition includes the stored frame.
    if webviews
        .get(&webview_id)
        .is_none_or(|slot| slot.compositor.top_level_frame_id().is_none())
    {
        return;
    }
    if let Err(send_error) =
        composed_scene_sender.send(GraphicsEvent::OutOfBandLayerChanged { webview_id })
    {
        error!(
            "[graphics] failed to report an out-of-band layer change for {:?}: {send_error}",
            webview_id
        );
    }
}

/// Report a video pipeline's frame dimensions to the user agent the first time
/// they are known, and again whenever they change. The content process needs
/// them to lay out the `<video>` element (it has no intrinsic size of its own;
/// the only process that decodes the video is this one).
fn report_video_intrinsic_size(
    webview_id: WebviewId,
    paint_id: VideoPaintId,
    size: (u32, u32),
    reported_video_sizes: &mut HashMap<VideoPaintId, (u32, u32)>,
    composed_scene_sender: &ipc::IpcSender<GraphicsEvent>,
) {
    if size.0 == 0 || size.1 == 0 {
        return;
    }
    if reported_video_sizes.insert(paint_id, size) == Some(size) {
        return;
    }
    if let Err(send_error) = composed_scene_sender.send(GraphicsEvent::VideoIntrinsicSize {
        webview_id,
        paint_id,
        width: size.0,
        height: size.1,
    }) {
        error!(
            "[graphics] failed to report a video's intrinsic size for {:?}: {send_error}",
            paint_id
        );
    }
}

/// Compose the webview's scene when a top-level frame arrived and every
/// embedded frame it references has been stored (child frames, and video
/// frames that are still expected). One composition per top-level frame,
/// deferred until its embedded frames catch up — a child frame racing
/// behind it is still included instead of being dropped.
fn maybe_compose<R: SurfaceRenderer>(
    webviews: &mut HashMap<WebviewId, WebviewState<R>>,
    webview_id: WebviewId,
    expected_videos: &HashSet<VideoPaintId>,
    child_webview_to_parent: &HashMap<WebviewId, (WebviewId, FrameId)>,
    composed_scene_sender: &ipc::IpcSender<GraphicsEvent>,
    tla_tracer: &mut TLATracer,
) {
    let Some(slot) = webviews.get_mut(&webview_id) else {
        return;
    };
    if !slot.compositor.has_pending_composition() {
        return;
    }
    if !slot.compositor.composition_ready(expected_videos) {
        let (missing_child_ids, missing_video_ids) =
            slot.compositor.missing_embedded_frames(expected_videos);
        debug!(
            "[render-pipe] Graphics defer composition webview={} waiting children={:?} videos={:?} root={:?} committed={:?}",
            webview_id.0,
            missing_child_ids,
            missing_video_ids,
            slot.compositor.top_level_frame_id().map(|id| id.0),
            slot.compositor.committed_frame_ids(),
        );
        return;
    }
    info!(
        "[render-pipe] Graphics compose scene webview={} top_level_frame={:?}",
        webview_id.0,
        slot.compositor.top_level_frame_id(),
    );
    let Some(mut composed) = slot.compositor.compose_scene(webview_id) else {
        return;
    };
    // Populate child data for the UA to publish and route.
    let (child_viewports, child_frame_to_webview) =
        build_child_data(&mut slot.compositor, child_webview_to_parent);
    composed.child_viewports = child_viewports;
    composed.child_frame_to_webview = child_frame_to_webview;
    // animating comes from the content-process PaintFrame flag on the
    // top-level frame. Content knows what's animating (video, CSS animations)
    // and sets this; the composed scene reports it so the UA keeps noting UI
    // state updates. Graphics just passes it through.
    match slot
        .renderer
        .submit_layers(composed, composed_scene_sender, tla_tracer)
    {
        Ok(outcome) => {
            slot.compositor.mark_layers_delivered(&outcome.delivered);
            // Release surfaces for layers the compositor no longer holds
            // (a navigated-away frame, a torn-down child): `live` is the
            // compositor's current layer set, so layers that are merely
            // offscreen keep their buffers.
            let live = slot.compositor.live_layer_ids();
            slot.renderer.retain_layers(&live);
        }
        Err(error) => {
            error!(
                "[graphics] submit composed scene failed for {:?}: {error:?}",
                webview_id
            );
        }
    }
}

/// Extract child frame data from the compositor and match against the
/// child_webview_to_parent mapping. Returns (child_viewports, child_frame_to_webview).
fn build_child_data(
    compositor: &mut Compositor,
    child_webview_to_parent: &HashMap<WebviewId, (WebviewId, FrameId)>,
) -> (HashMap<WebviewId, [f64; 4]>, HashMap<FrameId, WebviewId>) {
    let mut viewports = HashMap::new();
    let mut frame_to_webview = HashMap::new();
    // Build a reverse lookup: content_frame_id -> child_webview_id
    let frame_to_child: HashMap<FrameId, WebviewId> = child_webview_to_parent
        .iter()
        .map(|(child, &(_, content_fid))| (content_fid, *child))
        .collect();
    for vp in compositor.visible_frame_viewports() {
        let Some(&child_wv) = frame_to_child.get(&vp.frame_id) else {
            continue;
        };
        frame_to_webview.insert(vp.frame_id, child_wv);
        viewports.insert(
            child_wv,
            [
                f64::from(vp.offset_x),
                f64::from(vp.offset_y),
                f64::from(vp.offset_x) + f64::from(vp.width),
                f64::from(vp.offset_y) + f64::from(vp.height),
            ],
        );
    }
    (viewports, frame_to_webview)
}

/// Deliver a completed frame: look up the webview's renderer and hand the
/// backend's `RenderData` to its `handle_render_done` (which marks the ring
/// buffer pending and sends `PixelFrameReady`).
fn handle_render_done<R: SurfaceRenderer>(
    webviews: &mut HashMap<WebviewId, WebviewState<R>>,
    sender: &ipc::IpcSender<GraphicsEvent>,
    done: R::RenderData,
    tla_tracer: &mut TLATracer,
) {
    let webview_id = R::render_done_webview_id(&done);
    let Some(slot) = webviews.get_mut(&webview_id) else {
        debug!(
            "[graphics] render done for unknown webview {:?}",
            webview_id
        );
        return;
    };
    slot.renderer.handle_render_done(done, sender, tla_tracer);
}
