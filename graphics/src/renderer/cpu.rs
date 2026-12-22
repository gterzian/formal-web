//! CPU readback surface backend: renders Vello into an intermediate texture,
//! submits a GPU → CPU readback, and copies the pixels into the webview's
//! shared-memory ring once the readback completes. This is the backend off
//! macOS (GStreamer media backend) and on macOS when built with the
//! `cpu_readback` feature.

use super::image::StoredImageResult;
use super::{
    FrameMetadata, GpuContext, MAX_SURFACE_DIMENSION, PollRequest, ReadbackChannels, RenderError,
    SubmitOutcome, SurfaceRenderer, frame_metadata, trace_composition,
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

/// One CPU readback slot for a layer: the shared-memory region delivered to
/// the embedder and the GPU staging buffer the readback is copied into. A slot
/// belongs either to a layer's free list or to an in-flight readback.
struct CpuSlot {
    region: ipc::IpcSharedRegion,
    readback_buffer: wgpu::Buffer,
    width: u32,
    height: u32,
}

impl CpuSlot {
    /// Allocate a shared-memory pixel region and a staging buffer sized for
    /// `width`×`height` RGBA8.
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Result<Self, ipc::IpcError> {
        let byte_count = (width as usize) * (height as usize) * 4;
        let region = ipc::IpcSharedRegion::allocate(byte_count)?;
        // bytes_per_row must be a multiple of COPY_BYTES_PER_ROW_ALIGNMENT (256).
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bytes_per_row = (width * 4).div_ceil(alignment) * alignment;
        let readback_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("surface-readback"),
            size: (bytes_per_row * height) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            region,
            readback_buffer,
            width,
            height,
        })
    }
}

/// A layer's free readback slots for one surface size. In-flight slots live in
/// `pending_readbacks`, so replacing this entry when the layer's size changes
/// leaves readbacks already in flight intact.
struct CpuLayerBuffers {
    width: u32,
    height: u32,
    free: Vec<CpuSlot>,
}

impl CpuLayerBuffers {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            free: Vec::new(),
        }
    }
}

/// The slot of one submitted readback, keyed by its unique surface generation
/// until the map callback reports completion.
struct PendingReadback {
    layer_id: CompositingLayerId,
    slot: CpuSlot,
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
    /// Per-layer free readback slots for the layer's current surface size.
    buffers: HashMap<CompositingLayerId, CpuLayerBuffers>,
    /// In-flight readbacks by surface generation.
    pending_readbacks: HashMap<u64, PendingReadback>,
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

    /// Copy a completed readback's pixels from the slot's staging buffer into
    /// its shared-memory region (tightly packed, `width * height * 4` bytes)
    /// and unmap the staging buffer.
    fn copy_readback(slot: &mut CpuSlot, generation: u64) -> Result<(), String> {
        let CpuSlot {
            region,
            readback_buffer,
            width,
            height,
        } = slot;
        let data = match readback_buffer.slice(..).get_mapped_range() {
            Ok(data) => data,
            Err(error) => {
                readback_buffer.unmap();
                return Err(format!(
                    "failed to map readback buffer for reading: {error:?}"
                ));
            }
        };
        // SAFETY: this region belongs to the slot the readback was submitted
        // into and is written exactly once here, before the slot is returned
        // to the layer's free list or delivered to the embedder.
        let pixels = unsafe { region.as_mut_slice() };
        // Strip alignment padding — write only the actual pixel data into
        // the destination slice, which is tightly packed (width * 4 bytes
        // per row).
        let pixel_count = (*width as usize) * (*height as usize) * 4;
        if pixels.len() < pixel_count {
            drop(data);
            readback_buffer.unmap();
            return Err(format!(
                "destination too small: {}B for {}x{} (need {}B)",
                pixels.len(),
                width,
                height,
                pixel_count
            ));
        }
        let padded_bytes_per_row = ((*width * 4) as usize).div_ceil(256) * 256;
        let row_bytes = (*width * 4) as usize;
        if padded_bytes_per_row == row_bytes {
            pixels[..pixel_count].copy_from_slice(&data[..pixel_count]);
        } else {
            for (row_index, row) in data.chunks(padded_bytes_per_row).enumerate() {
                let start = row_index * row_bytes;
                pixels[start..start + row_bytes].copy_from_slice(&row[..row_bytes]);
            }
        }
        drop(data);
        readback_buffer.unmap();
        debug!(
            "[gpu-renderer] readback complete gen={} pixels={}B",
            generation, pixel_count
        );
        Ok(())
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
            pending_readbacks: HashMap::new(),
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

            // Take a free slot for this layer's current size, or allocate one
            // when the layer is new, resized, or more submissions are in flight
            // than the pool holds.
            let layer_buffers = self
                .buffers
                .entry(layer_id)
                .or_insert_with(|| CpuLayerBuffers::new(width, height));
            if layer_buffers.width != width || layer_buffers.height != height {
                *layer_buffers = CpuLayerBuffers::new(width, height);
            }
            let cached_slot = layer_buffers.free.pop();
            let slot = match cached_slot {
                Some(slot) => slot,
                None => CpuSlot::new(&self.gpu.device_handle.device, width, height).map_err(
                    |error| {
                        error!(
                            "[graphics] allocate surface shmem {}x{}: {error}",
                            width, height
                        );
                        RenderError::Failed
                    },
                )?,
            };

            // Vello render into the intermediate texture.
            let (src_tex, _, _) = self.render_tex.as_ref().ok_or(RenderError::Failed)?;
            if let Err(error) = self.gpu.render_into(scene, src_tex, width, height) {
                error!("[gpu-renderer] {error}");
                if let Some(layer_buffers) = self.buffers.get_mut(&layer_id) {
                    layer_buffers.free.push(slot);
                }
                return Err(RenderError::Failed);
            }

            let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let aligned_bytes_per_row = (width * 4).div_ceil(alignment) * alignment;
            let aligned_size = aligned_bytes_per_row * height;
            let device_handle = &self.gpu.device_handle;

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
                    buffer: &slot.readback_buffer,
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
            self.gpu.generation += 1;
            let generation = self.gpu.generation;
            let render_done_tx = self.channels.render_done_tx.clone();
            encoder.map_buffer_on_submit(
                &slot.readback_buffer,
                wgpu::MapMode::Read,
                0..aligned_size as u64,
                move |result| {
                    if let Err(send_error) = render_done_tx.send(CpuRenderData {
                        webview_id,
                        cycle,
                        generation,
                        result,
                    }) {
                        error!("[gpu-renderer] failed to deliver readback ready: {send_error}");
                    }
                },
            );
            let submission_index = self.gpu.device_handle.queue.submit([encoder.finish()]);
            self.pending_readbacks
                .insert(generation, PendingReadback { layer_id, slot });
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
            result,
        } = data;
        let Some(PendingReadback { layer_id, mut slot }) =
            self.pending_readbacks.remove(&generation)
        else {
            error!(
                "[graphics] readback for unknown generation {} cycle={} webview={:?}",
                generation, cycle, webview_id
            );
            return;
        };
        let mut usable = false;
        if let Err(error) = result {
            error!(
                "[graphics] readback map failed for {:?} cycle={} layer={:?} gen={}: {error:?}",
                webview_id, cycle, layer_id, generation
            );
            slot.readback_buffer.unmap();
        } else if let Err(error) = Self::copy_readback(&mut slot, generation) {
            error!(
                "[graphics] readback copy failed for {:?} cycle={} layer={:?} gen={}: {error}",
                webview_id, cycle, layer_id, generation
            );
        } else {
            usable = true;
        }
        let delivery_region = usable.then(|| slot.region.clone());
        // Only a slot matching the layer's current size can be reused; an old
        // size's slot is dropped along with readbacks of the old size.
        if let Some(layer_buffers) = self.buffers.get_mut(&layer_id)
            && layer_buffers.width == slot.width
            && layer_buffers.height == slot.height
        {
            layer_buffers.free.push(slot);
        }

        let Some(cycle_state) = self.pending_cycles.get_mut(&cycle) else {
            error!(
                "[graphics] readback for unknown cycle {:?} cycle={} gen={}",
                webview_id, cycle, generation
            );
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
        let free_bytes: usize = self
            .buffers
            .values()
            .flat_map(|buffers| buffers.free.iter())
            .map(|slot| (slot.width as usize) * (slot.height as usize) * 4)
            .sum();
        let pending_bytes: usize = self
            .pending_readbacks
            .values()
            .map(|pending| (pending.slot.width as usize) * (pending.slot.height as usize) * 4)
            .sum();
        format!(
            "layer_surfaces={} layer_surface_bytes={} {}",
            self.buffers.len(),
            free_bytes + pending_bytes,
            self.gpu.retained_report()
        )
    }
}
