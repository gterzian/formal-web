//! CPU readback surface backend: renders Vello into an intermediate texture,
//! submits a GPU → CPU readback, and copies the pixels into the webview's
//! shared-memory ring once the readback completes. This is the backend off
//! macOS (GStreamer media backend) and on macOS when built with the
//! `cpu_readback` feature.

use super::image::StoredImageResult;
use super::{
    FrameMetadata, GpuContext, MAX_SURFACE_DIMENSION, PollRequest, ReadbackChannels, RenderError,
    SubmitOutcome, SurfaceBuffers, SurfaceRenderer, SurfaceRingState, frame_metadata,
    trace_composition,
};
use ipc_messages::content::{ImageIdentifier, WebviewId};
use ipc_messages::graphics::{CompositingLayerId, GraphicsEvent, LayerTopology, SurfacePayload};
use log::{debug, error, info};
use std::collections::{HashMap, HashSet};
use verification::TLATracer;
use wgpu::{
    BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, Origin3d,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};

#[cfg(target_os = "macos")]
use ipc_messages::media::VideoPaintId;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_core_video::CVPixelBuffer;

use crate::ComposedScene;

/// The CPU backend's per-layer double-buffer payload: each of the two slots
/// holds the shared-memory pixels delivered to the embedder and the GPU
/// staging buffer the readback is copied into. Keeping the staging buffer
/// beside the slot it reads extends the double-buffer alternation to the
/// staging buffers: any number of layers in a cycle can be in flight at once,
/// and a second cycle uses the other slot while the first completes.
struct CpuLayerPayload {
    regions: [ipc::IpcSharedRegion; 2],
    readback_buffers: [Option<(wgpu::Buffer, u32, u32)>; 2],
    /// Surface generation of the readback currently in flight on this slot.
    inflight_generations: [Option<u64>; 2],
}

impl CpuLayerPayload {
    /// Two shared-memory pixel buffers, sized for `width`×`height` RGBA8.
    fn new(width: u32, height: u32) -> Result<Self, ipc::IpcError> {
        let byte_count = (width as usize) * (height as usize) * 4;
        let region_zero = ipc::IpcSharedRegion::allocate(byte_count)?;
        let region_one = ipc::IpcSharedRegion::allocate(byte_count)?;
        Ok(Self {
            regions: [region_zero, region_one],
            readback_buffers: [None, None],
            inflight_generations: [None, None],
        })
    }
}

/// Per-layer render data for the CPU readback path: delivered by the readback
/// map callback when the GPU completes the copy. Each message is one layer's
/// readback; the renderer accumulates them per cycle and emits one
/// `PixelFrameReady` when the last one lands.
pub struct CpuRenderData {
    pub webview_id: WebviewId,
    pub cycle: u64,
    /// Unique surface generation (also the `shmem_key` of the delivered
    /// surface) for this layer's readback.
    pub generation: u64,
    pub layer_id: CompositingLayerId,
    pub width: u32,
    pub height: u32,
    pub buffer_index: usize,
    pub result: Result<(), wgpu::BufferAsyncError>,
}

/// Accumulates one render cycle's per-layer readbacks so the CPU path emits a
/// single `PixelFrameReady` once every layer submitted this cycle has
/// finished.
struct CycleAccumulator {
    webview_id: WebviewId,
    generation: u64,
    /// Total layers submitted this cycle (readbacks outstanding).
    total: usize,
    /// How many readbacks have completed so far.
    received: usize,
    /// Topology in submission order; an entry's `surface` stays `Some` only
    /// if its readback completed successfully.
    layers: Vec<LayerTopology>,
    /// Shared-memory regions collected, keyed by shmem_key, for the send.
    shmem_regions: HashMap<usize, ipc::IpcSharedRegion>,
    metadata: FrameMetadata,
}

/// The CPU readback renderer: a [`GpuContext`] plus the intermediate
/// texture, the per-layer shared-memory rings and readback staging buffers,
/// and the per-cycle accumulators.
pub struct CpuRenderer {
    gpu: GpuContext,
    channels: ReadbackChannels<CpuRenderData>,
    /// Intermediate texture for Vello compute (has STORAGE_BINDING +
    /// COPY_SRC); the CPU readback source.
    render_tex: Option<(wgpu::Texture, u32, u32)>,
    /// Per-layer shared-memory double buffers and their readback staging
    /// buffers, reallocated on resize.
    buffers: HashMap<CompositingLayerId, SurfaceBuffers<CpuLayerPayload>>,
    /// Cycle id of the most recent submit.
    cycle_sequence: u64,
    /// In-flight cycles: outstanding layer readbacks and the topology
    /// collected so far, each flushed to one PixelFrameReady when its last
    /// layer readback completes.
    pending_cycles: HashMap<u64, CycleAccumulator>,
}

impl CpuRenderer {
    fn ensure_render_tex(&mut self, width: u32, height: u32) {
        if self
            .render_tex
            .as_ref()
            .map(|(_, render_width, render_height)| {
                *render_width == width && *render_height == height
            })
            .unwrap_or(false)
        {
            return;
        }
        let tex = self
            .gpu
            .device_handle
            .device
            .create_texture(&TextureDescriptor {
                label: Some("vello-intermediate"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::STORAGE_BINDING
                    | TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_SRC,
                view_formats: &[],
            });
        self.render_tex = Some((tex, width, height));
    }

    /// Release one slot's in-flight readback marker and unmap its staging
    /// buffer. Every abort path reaches here without going through
    /// `copy_readback`, which unmaps the buffer on its own paths; a slot
    /// freed with its buffer still mapped would make the next copy into that
    /// buffer fail with "buffer is still mapped".
    fn release_readback(payload: &mut CpuLayerPayload, buffer_index: usize, generation: u64) {
        if payload.inflight_generations[buffer_index] != Some(generation) {
            error!(
                "[gpu-renderer] readback slot {} gen={} is not in flight",
                buffer_index, generation
            );
            return;
        }
        if let Some((buffer, _, _)) = payload.readback_buffers[buffer_index].as_ref() {
            buffer.unmap();
        }
        payload.inflight_generations[buffer_index] = None;
        debug!(
            "[gpu-renderer] released readback slot {} gen={}",
            buffer_index, generation
        );
    }

    /// Copy the completed readback's pixels into the slot's shared-memory
    /// region (tightly packed, `width * height * 4` bytes), unmap the staging
    /// buffer, and clear the in-flight marker. Returns false when the slot is
    /// not in flight or the copy fails.
    fn copy_readback(
        payload: &mut CpuLayerPayload,
        buffer_index: usize,
        generation: u64,
        width: u32,
        height: u32,
    ) -> bool {
        let CpuLayerPayload {
            regions,
            readback_buffers,
            inflight_generations,
        } = payload;
        if inflight_generations[buffer_index] != Some(generation) {
            error!(
                "[gpu-renderer] readback slot {} gen={} is not in flight",
                buffer_index, generation
            );
            return false;
        }
        let Some((buf, _, _)) = readback_buffers[buffer_index].as_ref() else {
            error!(
                "[gpu-renderer] readback slot {} has no buffer",
                buffer_index
            );
            inflight_generations[buffer_index] = None;
            return false;
        };
        let data = match buf.slice(..).get_mapped_range() {
            Ok(data) => data,
            Err(error) => {
                error!(
                    "[gpu-renderer] failed to map readback slot {} for reading: {error:?}",
                    buffer_index
                );
                buf.unmap();
                inflight_generations[buffer_index] = None;
                return false;
            }
        };
        let Some(region) = regions.get_mut(buffer_index) else {
            error!(
                "[gpu-renderer] no shared-memory region for readback slot {}",
                buffer_index
            );
            drop(data);
            buf.unmap();
            inflight_generations[buffer_index] = None;
            return false;
        };
        // SAFETY: this region was reserved at submit time and its pixels are
        // delivered exactly once here, before it is marked pending; no other
        // party reads or writes these pages in between.
        let pixels = unsafe { region.as_mut_slice() };
        // Strip alignment padding — write only the actual pixel data into
        // the destination slice, which is tightly packed (width * 4 bytes
        // per row).
        let pixel_count = (width * height * 4) as usize;
        if pixels.len() < pixel_count {
            error!(
                "[gpu-renderer] destination too small: {}B for {}x{} (need {}B)",
                pixels.len(),
                width,
                height,
                pixel_count
            );
            drop(data);
            buf.unmap();
            inflight_generations[buffer_index] = None;
            return false;
        }
        let padded_bytes_per_row = ((width * 4) as usize).div_ceil(256) * 256;
        let row_bytes = (width * 4) as usize;
        if padded_bytes_per_row == row_bytes {
            pixels[..pixel_count].copy_from_slice(&data[..pixel_count]);
        } else {
            for (row_index, row) in data.chunks(padded_bytes_per_row).enumerate() {
                let start = row_index * row_bytes;
                pixels[start..start + row_bytes].copy_from_slice(&row[..row_bytes]);
            }
        }
        drop(data);
        buf.unmap();
        inflight_generations[buffer_index] = None;
        debug!(
            "[gpu-renderer] readback complete slot={} gen={} pixels={}B",
            buffer_index, generation, pixel_count
        );
        true
    }

    fn ensure_readback_buffer<'a>(
        readback_buffer: &'a mut Option<(wgpu::Buffer, u32, u32)>,
        device_handle: &wgpu_context::DeviceHandle,
        width: u32,
        height: u32,
    ) -> Option<&'a wgpu::Buffer> {
        // bytes_per_row must be a multiple of COPY_BYTES_PER_ROW_ALIGNMENT (256).
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bytes_per_row = (width * 4).div_ceil(alignment) * alignment;
        let size = (bytes_per_row * height) as u64;
        let needs_new = match readback_buffer {
            Some((_, buffer_width, buffer_height)) => {
                *buffer_width != width || *buffer_height != height
            }
            None => true,
        };
        if !needs_new {
            return readback_buffer.as_ref().map(|(b, _, _)| b);
        }
        let buf = device_handle.device.create_buffer(&BufferDescriptor {
            label: Some("surface-readback"),
            size,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        *readback_buffer = Some((buf, width, height));
        readback_buffer.as_ref().map(|(b, _, _)| b)
    }
}

impl SurfaceRenderer for CpuRenderer {
    type RenderData = CpuRenderData;

    fn new(channels: ReadbackChannels<CpuRenderData>) -> Result<Self, String> {
        Ok(Self {
            gpu: GpuContext::new(&channels.shared_gpu),
            channels,
            render_tex: None,
            buffers: HashMap::new(),
            cycle_sequence: 0,
            pending_cycles: HashMap::new(),
        })
    }

    fn store_image(
        &mut self,
        id: &ImageIdentifier,
        encoded: &[u8],
    ) -> Result<StoredImageResult, String> {
        self.gpu.store_image(id, encoded)
    }

    fn release_images(&mut self, image_ids: &[ImageIdentifier]) {
        self.gpu.release_images(image_ids);
    }

    fn submit_layers(
        &mut self,
        composed: ComposedScene,
        sender: &ipc::IpcSender<GraphicsEvent>,
        tracer: &mut TLATracer,
    ) -> Result<SubmitOutcome, RenderError> {
        let ComposedScene {
            webview_id,
            layers,
            frame_hit_info,
            child_viewports,
            child_frame_to_webview,
            animating,
            animating_frame_ids,
            composition_kind,
        } = composed;
        info!(
            "[render-pipe] Graphics CPU submit layers webview={} layers={} child_frames={} animating={}",
            webview_id.0,
            layers.len(),
            child_viewports.len(),
            animating,
        );

        let metadata = frame_metadata(
            webview_id,
            frame_hit_info,
            child_viewports,
            child_frame_to_webview,
            animating,
            animating_frame_ids,
            composition_kind,
        );

        let mut rendered = Vec::new();
        let mut topology = Vec::with_capacity(layers.len());
        let mut total = 0;
        self.cycle_sequence += 1;
        let cycle = self.cycle_sequence;

        for layer in layers {
            debug_assert!(
                layer.direct_surface.is_none(),
                "CPU image backend must not produce a direct surface"
            );
            let Some(ref scene) = layer.render else {
                // Clean layer: keep its last surface, still report topology.
                topology.push(layer.into_layer_topology());
                continue;
            };
            let layer_id = layer.layer_id;
            let width = layer.width.clamp(1, MAX_SURFACE_DIMENSION);
            let height = layer.height.clamp(1, MAX_SURFACE_DIMENSION);

            // The intermediate render target must match this layer's size
            // before the buffers borrow below.
            self.ensure_render_tex(width, height);

            let needs_new = self.buffers.get(&layer_id).is_none_or(|buffers| {
                let (buffer_width, buffer_height) = buffers.ring().size();
                buffer_width != width || buffer_height != height
            });
            if needs_new {
                let payload = CpuLayerPayload::new(width, height).map_err(|error| {
                    error!(
                        "[graphics] allocate surface shmem {}x{}: {error}",
                        width, height
                    );
                    RenderError::Failed
                })?;
                self.buffers.insert(
                    layer_id,
                    SurfaceBuffers::new(SurfaceRingState::new(width, height), payload),
                );
            }
            let buffer_index = self
                .buffers
                .get_mut(&layer_id)
                .ok_or(RenderError::Failed)?
                .next_buffer();

            // Vello render into the intermediate texture.
            let (src_tex, _, _) = self.render_tex.as_ref().ok_or(RenderError::Failed)?;
            if let Err(error) = self.gpu.render_into(scene, src_tex, width, height) {
                error!("[gpu-renderer] {error}");
                return Err(RenderError::Failed);
            }

            // Submit the readback into this layer slot's staging buffer.
            let device_handle = &self.gpu.device_handle;
            self.gpu.generation += 1;
            let generation = self.gpu.generation;
            let layer_buffers = self.buffers.get_mut(&layer_id).ok_or(RenderError::Failed)?;
            let payload = layer_buffers.payload_mut();
            if payload.inflight_generations[buffer_index].is_some() {
                error!(
                    "[gpu-renderer] readback slot {} for layer {:?} is still in flight",
                    buffer_index, layer_id
                );
                return Err(RenderError::Failed);
            }
            let CpuLayerPayload {
                readback_buffers,
                inflight_generations,
                ..
            } = payload;
            let readback_buffer = &mut readback_buffers[buffer_index];
            let Some(readback_buf) =
                Self::ensure_readback_buffer(readback_buffer, device_handle, width, height)
            else {
                return Err(RenderError::Failed);
            };
            let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let aligned_bytes_per_row = (width * 4).div_ceil(alignment) * alignment;
            let aligned_size = aligned_bytes_per_row * height;

            let mut encoder =
                device_handle
                    .device
                    .create_command_encoder(&CommandEncoderDescriptor {
                        label: Some("surface-readback"),
                    });
            let (src_tex, _, _) = self.render_tex.as_ref().ok_or(RenderError::Failed)?;
            encoder.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture: src_tex,
                    mip_level: 0,
                    origin: Origin3d::ZERO,
                    aspect: TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: readback_buf,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(aligned_bytes_per_row),
                        rows_per_image: Some(height),
                    },
                },
                Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            let render_done_tx = self.channels.render_done_tx.clone();
            encoder.map_buffer_on_submit(
                readback_buf,
                wgpu::MapMode::Read,
                0..aligned_size as u64,
                move |result| {
                    if let Err(send_error) = render_done_tx.send(CpuRenderData {
                        webview_id,
                        cycle,
                        generation,
                        layer_id,
                        width,
                        height,
                        buffer_index,
                        result,
                    }) {
                        error!("[gpu-renderer] failed to deliver readback ready: {send_error}");
                    }
                },
            );
            inflight_generations[buffer_index] = Some(generation);
            let submission_index = self.gpu.device_handle.queue.submit([encoder.finish()]);
            // Ask the poll thread to block until this submission completes.
            if let Err(send_error) = self.channels.poll_tx.send(PollRequest {
                device: self.gpu.device_handle.clone(),
                submission_index: Some(submission_index),
                done: None,
            }) {
                error!("[gpu-renderer] failed to queue poll request: {send_error}");
            }

            topology.push(
                layer.into_layer_topology_with_surface(SurfacePayload::CpuShmem {
                    shmem_key: generation as usize,
                }),
            );
            rendered.push(layer_id);
            total += 1;
        }

        let frame_generation = self.gpu.generation;
        if total > 0 {
            self.pending_cycles.insert(
                cycle,
                CycleAccumulator {
                    webview_id,
                    generation: frame_generation,
                    total,
                    received: 0,
                    layers: topology,
                    shmem_regions: HashMap::new(),
                    metadata,
                },
            );
        } else {
            // Nothing was re-rendered this cycle (every layer clean): emit a
            // surface-less PixelFrameReady so the UA still learns the
            // composition completed and clears the navigable's pending
            // update-the-rendering. The embedder keeps its last surfaces.
            let frame_event = GraphicsEvent::PixelFrameReady {
                webview_id,
                layers: topology,
                animating: metadata.animating,
                animating_frame_ids: metadata.animating_frame_ids,
                composition_kind: metadata.composition_kind,
                generation: frame_generation,
                frame_hit_info: metadata.frame_hit_info,
                child_viewports: metadata.child_viewports,
                child_frame_to_webview: metadata.child_frame_to_webview,
            };
            trace_composition(tracer, webview_id, metadata.composition_kind);
            if let Err(send_error) = sender.send(frame_event) {
                error!(
                    "[gpu-renderer] failed to send empty PixelFrameReady for {:?}: {send_error}",
                    webview_id
                );
            }
        }
        Ok(SubmitOutcome {
            delivered: rendered,
            gpu_work: total > 0,
        })
    }

    fn handle_render_done(
        &mut self,
        data: CpuRenderData,
        sender: &ipc::IpcSender<GraphicsEvent>,
        tracer: &mut TLATracer,
    ) {
        let CpuRenderData {
            webview_id,
            cycle,
            generation,
            layer_id,
            width,
            height,
            buffer_index,
            result,
        } = data;
        let is_current_cycle = self.pending_cycles.contains_key(&cycle);
        let mut usable = false;
        let mut delivery_region = None;
        if let Some(layer_buffers) = self.buffers.get_mut(&layer_id) {
            let payload = layer_buffers.payload_mut();
            if payload
                .inflight_generations
                .get(buffer_index)
                .copied()
                .flatten()
                != Some(generation)
            {
                error!(
                    "[graphics] readback for unknown slot layer={:?} slot={} gen={}",
                    layer_id, buffer_index, generation
                );
                return;
            }
            if let Err(error) = result {
                error!(
                    "[graphics] readback map failed for {:?} cycle={} gen={}: {error:?}",
                    webview_id, cycle, generation
                );
                Self::release_readback(payload, buffer_index, generation);
            } else if !is_current_cycle {
                error!(
                    "[graphics] readback for unknown cycle {:?} cycle={} gen={}",
                    webview_id, cycle, generation
                );
                Self::release_readback(payload, buffer_index, generation);
                return;
            } else if Self::copy_readback(payload, buffer_index, generation, width, height) {
                delivery_region = payload.regions.get(buffer_index).cloned();
                usable = delivery_region.is_some();
                if !usable {
                    error!(
                        "[graphics] no shared-memory region for layer {:?} slot={} gen={}",
                        layer_id, buffer_index, generation
                    );
                }
            } else {
                error!(
                    "[graphics] readback copy failed for {:?} cycle={} gen={}",
                    webview_id, cycle, generation
                );
            }
        } else {
            error!(
                "[graphics] no surface buffers for layer {:?} gen={}",
                layer_id, generation
            );
            return;
        }

        let Some(cycle_state) = self.pending_cycles.get_mut(&cycle) else {
            return;
        };
        if let Some(region) = delivery_region {
            cycle_state
                .shmem_regions
                .insert(generation as usize, region);
        }
        if !usable
            && let Some(layer) = cycle_state
                .layers
                .iter_mut()
                .find(|layer| layer.layer_id == layer_id)
        {
            layer.surface = None;
        }
        cycle_state.received += 1;

        if cycle_state.received == cycle_state.total {
            let Some(pending) = self.pending_cycles.remove(&cycle) else {
                return;
            };
            trace_composition(
                tracer,
                pending.webview_id,
                pending.metadata.composition_kind,
            );
            if sender
                .send_with_shmem_map(
                    GraphicsEvent::PixelFrameReady {
                        webview_id: pending.webview_id,
                        layers: pending.layers,
                        animating: pending.metadata.animating,
                        animating_frame_ids: pending.metadata.animating_frame_ids,
                        composition_kind: pending.metadata.composition_kind,
                        generation: pending.generation,
                        frame_hit_info: pending.metadata.frame_hit_info,
                        child_viewports: pending.metadata.child_viewports,
                        child_frame_to_webview: pending.metadata.child_frame_to_webview,
                    },
                    pending.shmem_regions,
                )
                .is_err()
            {
                error!(
                    "[graphics] failed to send PixelFrameReady for {:?}",
                    pending.webview_id
                );
            }
        }
    }

    fn render_done_webview_id(data: &CpuRenderData) -> WebviewId {
        data.webview_id
    }

    #[cfg(target_os = "macos")]
    fn store_video_frame(
        &mut self,
        paint_id: VideoPaintId,
        pixel_buffer: &Retained<CVPixelBuffer>,
        width: u32,
        height: u32,
    ) -> Option<peniko::ImageData> {
        self.gpu
            .store_video_frame(paint_id, pixel_buffer, width, height)
    }

    fn retain_layers(&mut self, live: &HashSet<CompositingLayerId>) {
        let before = self.buffers.len();
        self.buffers.retain(|layer_id, _| live.contains(layer_id));
        #[cfg(target_os = "macos")]
        {
            let live_videos: HashSet<VideoPaintId> = live
                .iter()
                .filter_map(|layer_id| match layer_id {
                    CompositingLayerId::Video(paint_id) => Some(*paint_id),
                    CompositingLayerId::Navigable(_)
                    | CompositingLayerId::Canvas(_)
                    | CompositingLayerId::Image(_) => None,
                })
                .collect();
            self.gpu.retain_video_paints(&live_videos);
        }
        if self.buffers.len() != before {
            debug!(
                "[cpu-renderer] released {} layer buffers (live={})",
                before - self.buffers.len(),
                self.buffers.len()
            );
        }
    }

    fn retained_report(&self) -> String {
        let layer_bytes: usize = self
            .buffers
            .values()
            .map(|buffers| {
                let (width, height) = buffers.ring().size();
                usize::try_from(width).unwrap_or(0) * usize::try_from(height).unwrap_or(0) * 4 * 2
            })
            .sum();
        format!(
            "layer_surfaces={} layer_surface_bytes={layer_bytes} {}",
            self.buffers.len(),
            self.gpu.retained_report()
        )
    }
}
