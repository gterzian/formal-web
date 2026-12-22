# Graphics Process — Surface Delivery Pipeline

## Surface backends

Composed scenes reach the embedder over one of two surface backends, chosen
at compile time on the `graphics` build (the embedder spawns the
`formal-web-graphics` binary it finds next to its own executable, so rebuild
that binary with the chosen backend before running):

- **CPU readback + shared memory** — the graphics process renders each frame
  with Vello, reads the pixels back to CPU, and ships them through IPC shared
  memory; the embedder uploads those bytes into a persistent per-webview GPU
  texture and blits it.  Works on every platform; the only option off macOS
  and when building with `--features cpu_readback`.
- **Zero-copy IOSurface** (macOS default, matching the default AVFoundation
  media backend) — the graphics process renders directly into a shared
  IOSurface texture and the embedder imports the same surface and blits it:
  no readback, no IPC pixel bytes, no upload.  The cross-process transport
  (shipping the surface's Mach port) comes from the forked `ipc-channel`
  (a git dependency on <https://github.com/gterzian/ipc-channel>), which adds
  an `OsMachPort` serde-transportable type.

Both payloads flow through the same message enum
(`GraphicsEvent::PixelFrameReady` carries `CpuShmem` or `SharedTexture`),
and the embedder and user agent handle both regardless of which backend the
graphics process was built with.  `run_graphics_process` is generic over
the renderer exactly like the media backend
(`run_graphics_process<B: MediaBackend, R: SurfaceRenderer>`); the two
renderers (`renderer/cpu.rs`, `renderer/iosurface.rs`) are the only
compiled-per-configuration parts.

Every webview of a process shares one GPU device and one Vello renderer
(`SharedGpu`: device, shader pipelines, glyph and image atlases); a webview's
renderer owns only its surface buffers, image decoder and video textures.
Neither `RegisterWebview` nor a child navigable may build a device or renderer
of its own: opening a window or a tab would otherwise allocate another full
GPU pipeline and atlas set, which is IOKit footprint invisible to RSS.

## Surface delivery invariants

The cross-process render cycle is documented in `user_agent/README.md`
("Rendering pipeline"). The `RenderingOpportunity` TLA+ model
(`verification/tla_specs/RenderingOpportunity.tla`) checks it; this process
traces the composition action its kind names (`GraphicsComputed`, `Deadline`, or
`OutOfBandComputed`) immediately before sending `PixelFrameReady`, so the stamp
precedes everything the user agent does with the frame. A change to the cycle
must keep the model's checks true
(see `verification/README.md`). The graphics-specific delivery invariants:

- The per-webview buffers **alternate**: each render cycle renders into the
  buffer the last render did not use.  Rendering-opportunity pacing allows
  only one render per cycle, so the chosen buffer holds the frame from two
  cycles ago — long since consumed by the embedder.  **No ack is sent**; the
  alternation guarantees the chosen buffer is free.
- The renderer always produces a frame (sizes are clamped to ≥ 1) so the
  UA's rendering-opportunity cycle never stalls. The CPU renderer takes a
  per-layer readback slot (shared-memory region plus staging buffer) for each
  rendered layer, so every layer of a composition can have its readback in
  flight at once; an in-flight slot belongs to its readback until the map
  callback completes, so a layer resize or an overlapping composition never
  loses a submitted readback.
- The renderer holds buffers only for layers the compositor still holds.
  After each composition the event loop passes the compositor's live layer
  set (`Compositor::live_layer_ids`) to `SurfaceRenderer::retain_layers`,
  and the renderer releases every other layer's ring and (macOS) video
  textures. A navigated-away frame gets a fresh `FrameId` and is dropped
  from the compositor's committed set, so its two surfaces are released
  when the navigation finalizes (or on the next composition). A merely
  offscreen layer stays in the compositor's committed set, so it stays live
  and keeps its buffers — scrolling does not reallocate them.
- A media pipeline's destruction (`MediaDestroy`) drops its video frame
  from the compositor, so its layer surface and decoded pixel buffer are
  released with the pipeline instead of waiting for the document to go.
- The graphics event loop only sees the `SurfaceRenderer` trait
  (`submit_layers`, `handle_render_done`, `retain_layers`); the double
  buffer is hidden inside
  the renderer (`SurfaceBuffers`/`SurfaceRingState` per backend payload).
  Each renderer's `RenderData` associated type is the per-frame payload
  produced at submit time and consumed by its `handle_render_done`, which
  sends `PixelFrameReady`; completed frames arrive on a single channel whose
  message type is that `RenderData`.
- **A layer carries a surface only when that composition presents it**: it
  became dirty (its content changed), or it re-enters the composition after
  being absent from the previous one. Every layer kind follows this — the
  document layer, iframe layers, video, offscreen canvas, and `<img>`
  layers, whose macOS direct surface is fixed at decode time and is
  therefore delivered exactly once per presentation. A clean layer is
  reported as topology only (`render` and `direct_surface` both `None`) and
  the embedder keeps the contents it already has.

  This is not an optimisation to skip: the embedder presents a surface by
  setting the layer's CoreAnimation `contents`, which the window server
  treats as a layer update even when the surface is the one already
  presented (Quartz Debug then flashes the layer's bounds with no pixel
  change). Re-sending an unchanged surface is what a flash-per-input-event
  looks like; every new layer kind must opt into the dirty/absent rule
  instead. The dirty bit comes from the process that produced the content —
  content reports `PaintFrame.scene_unchanged` for a cycle that recorded
  nothing, either because it skipped the paint (`content/README.md`, "Render
  invalidation"), because the resolve pass changed no computed style, or
  because only the document's embed sites changed (it re-sends the scene it
  kept with a rebuilt composition) — never from comparing the content in
  graphics: that would walk the whole
  scene every cycle, and `RecordedScene`'s derived `PartialEq` cannot compare
  it anyway (a `Paint::Custom` compares by `Arc` identity, floats by `==`).
  The rule also keeps a layer that was dropped and re-presented (a
  child navigable scrolled out of view and back) from coming back blank: the
  compositor records the layers the last delivered composition presented and
  treats a layer missing from that set as needing presentation.
- Per-frame copies on the CPU path today: GPU → CPU readback, kernel copy in
  the IPC transport, CPU → GPU upload, and Vello's internal atlas copy.

## Zero-copy IOSurface route: constraints and gotchas

### Platform APIs relied on (macOS)

The route uses `objc2-io-surface` (`IOSurfaceRef::create`,
`.create_mach_port()`, `.id()`, `.lookup(id)`, `.lookup_from_mach_port(port)`),
`objc2-metal`'s `MTLDevice::newTextureWithDescriptor_iosurface_plane`, and
wgpu's hal import (`Device::create_texture_from_hal::<Metal>` /
`Device::as_hal::<Metal>()`, plus
`wgpu_hal::metal::Device::texture_from_raw` and `raw_device()`, which speak the
objc2 types rather than the `metal` crate's).  Versions come from `Cargo.lock`.

### Shared-texture constraints

- **Format**: the shared texture must be `Rgba8Unorm` (IOSurface `'RGBA'`,
  `MTLPixelFormat::RGBA8Unorm`) — Vello's `register_texture` requires it.
- **Usage**: producer needs `STORAGE_BINDING | TEXTURE_BINDING | COPY_SRC`
  (Vello renders via compute into the target); consumer needs
  `TEXTURE_BINDING | COPY_SRC` (the `register_texture` requirement).
- **Width padding**: Metal rejects an IOSurface-backed texture whose **width is
  not a multiple of 64** (verified empirically: 1516 fails, 1600 works; height
  is unconstrained). Both sides create/import the surface at
  `round_up_64(width)` and the producer renders only the logical width's
  top-left region; the consumer clips the draw to the logical rect. See
  `graphics/tests/iosurface_sizes.rs`.
- **GPU sync**: the producer waits for its render submission to complete (the
  dedicated poll thread, `PollRequest.done`) before sending `PixelFrameReady`,
  so the embedder's blit never starts before the producer's render. A true
  fence would use a shared `MTLSharedEvent`.
- **Lifecycle**: resize recreates the IOSurface + re-shares + re-registers; the
  texture handle's lifetime must outlive in-flight blits.

### Transporting the IOSurface ID and Mach port

The producer creates each shared surface with `kIOSurfaceIsGlobal` and ships
both the surface's global ID and a Mach port in the `PixelFrameReady`
message; the embedder looks the surface up by ID first (`IOSurfaceLookup`)
and falls back to the Mach port.  Both handles exist because of how
CoreAnimation composites layer contents: a surface object imported only from
its Mach port (`IOSurfaceLookupFromMachPort`) renders empty in a `CALayer`,
while a by-ID lookup of the same surface composites correctly — and, without
`kIOSurfaceIsGlobal`, the by-ID lookup fails for a surface created in
another process (macOS 13+ keeps IOSurfaces process-local by default; the
deprecated global flag is the only cross-process visibility mechanism, and
the surfaces carry page pixels, not secrets).  The port remains as a
fallback for producers that do not mark the surface global.

The forked `ipc-channel` provides the serializable `OsMachPort`: the port is
pushed into a serialization thread-local and popped on deserialize,
traveling as a single `MACH_MSG_OOL_PORTS_DESCRIPTOR` (out-of-line ports,
`MOVE_SEND`) appended after the shared-memory descriptors.  The fork adds
`OsIpcSender::send_with_mach_ports`; non-macOS platforms are untouched.

## Adding or changing a renderer or payload

The consumer side (embedder) dispatches on the payload:
`NewWebContentSurface` matches `CpuShmem` → `write_texture` from the bytes
into the persistent texture; `SharedTexture` → the `WebviewSurfaceTexture`
is created from the imported shared texture (via the hal-import machinery),
registered once, then blit.  The draw path (`PaintRef::Resource`) is
identical for both, so a new backend must produce one of the two payloads
and keep that registration/blit contract.

The video texture import (macOS AVFoundation `PixelBufferFrame` → Metal
texture → Vello `override_image`) lives in its own module, `renderer/video.rs`,
behind the renderer trait's macOS-only `store_video_frame`.

`RegisterImage` carries the encoded image bytes (PNG/JPEG/...), not raw
pixels. The renderer's `ImageDecoder` decodes them; the compositor stores the
resulting presentation entry. `ImageDecoder` is the single decode interface;
`renderer/image/mod.rs` selects the one implementation a build compiles:

- **CPU / cross-platform** (`renderer/image/cpu.rs`, the slow path, also the
  macOS `cpu_readback` build): the `image` crate decodes to RGBA8 `ImageData`;
  the image layer is rendered into its own layer surface like other scene
  content.
- **macOS** (`renderer/image/macos.rs`): Image I/O decodes the bytes and Core
  Graphics draws them once into a global IOSurface owned by the graphics
  process. The compositor emits the image layer as a direct surface; the
  embedder looks it up by IOSurfaceID and sets it as the contents of that
  image layer's CoreAnimation sublayer. The surface is padded to the Metal
  width constraint and the embedder crops it with `contentsRect`. The surface
  is fixed by the decode, so it is delivered for the composition that presents
  the layer and withheld from the cycles that follow, exactly like a
  re-rendered layer (see "Surface delivery invariants").

A new platform decoder is a sibling module implementing `ImageDecoder`, added
to the cfg selection in `renderer/image/mod.rs`.

The `image` crate is a dependency of the slow path only: it is enabled off macOS
and by `cpu_readback` (`graphics/Cargo.toml`), so the macOS zero-copy build
compiles no Rust image decoder at all and reads through Image I/O instead. The
decoder tests still use the crate as a dev-dependency, to decode the same
fixtures through both decoders; nothing else in the workspace may pull `image`
into the graphics binary's dependency tree, which is why the verification
crate's screenshot tool sits behind its `screenshot-check` feature.

The content process sends each `ImageIdentifier` once, with the encoded bytes,
before it knows anything about the image: the decoder is the only source of the
image's dimensions and format. Every registration is answered with
`GraphicsEvent::ImageDecoded`, whose `result` is the `DecodedImage` (dimensions
plus the `ImageFormat` the decoder recognized) or `Err` with the decoder's
failure reason. The UA forwards it to content, which runs step 27 of
<https://html.spec.whatwg.org/#update-the-image-data> from that report — its
accepted set is PNG/JPEG/GIF/WebP, so a format the decoder reports as `Other`
fails the request, and the content process unregisters the decoded image again.

`GraphicsCommand::UnregisterImages` releases a document's decoded
data/IOSurfaces when its `DestroyDocument` arrives; that is also how a rejected
format's surface is released, so an image otherwise stays resident for the
webview's lifetime.

Limitations:

- The CPU path renders each image into a layer surface.
- CSS `background-image`/`mask-image` are not decoded by anyone: the
  document's layout-time image loader is answered with a failed load, so blitz
  paints nothing there. `<img>` elements become image layers in their own
  document's frame, including inside an iframe.
- **Document-owned layers belong to the root webview, at any nesting depth.**
  Decoded images, canvas scenes and media frames are stored in the compositor
  of the navigable's root webview (`root_webview_owner` walks the
  `child_webview_to_parent` chain): `RegisterImage`, `UnregisterImages`,
  `RegisterCanvas` (and therefore `CanvasPaint`), `CreateMediaPipeline` and
  `RemoveVideoFrame` remap the command's webview, and a child `PaintFrame` is
  stored beside its parent's frame in the same compositor
  (`GraphicsCommand::PaintFrame`), so nested iframes compose. Decode and
  lifecycle reports (`ImageDecoded`, `VideoEnded`) still go to the
  *registering* navigable, because that is the content process whose model
  waits for them. Apply the same split when adding a subresource kind.
- The macOS path has no fallback decoder. Content accepts PNG, JPEG, GIF and
  WebP because its `image`-crate probe recognizes them, but Image I/O's support
  varies by OS version (Apple documents no cross-version guarantee, and WebKit
  gates WebP behind a platform check). On an OS missing one of those formats
  the registration fails with an `ImageDecoded` error rather than a blank
  layer. The decoder tests cover all four formats, including a checked-in 4:2:0
  JPEG (the `image` crate's JPEG encoder is fixed at 4:2:2), and assert that
  Image I/O lists GIF and WebP.
- The two decoders colour-manage differently, deliberately: the macOS draw goes
  through an sRGB bitmap context, so an embedded ICC profile is converted to
  sRGB, while the `image`-crate decoder ignores profiles and returns the file's
  raw values. A tagged image therefore decodes to different bytes on the two
  paths; the macOS result is what the platform composites for the same file.
  The tests' fixtures are untagged, so nothing asserts this difference.

## Video frames → shared texture (macOS)

The AVFoundation pipeline delivers the decoded `CVPixelBuffer` itself
(`MediaBackendEvent::PixelBufferFrame`) as bi-planar NV12 (see
`media/README.md` for why the pool requests that format); the graphics
process wraps each plane as a Metal texture via
`CVMetalTextureCacheCreateTextureFromImage` (zero-copy when the pixel buffer
is GPU-backed), converts both planes to RGBA in one compute pass into a
per-pipeline RGBA texture, and registers that texture with its Vello renderer
via `Renderer::override_image` (a fake `ImageData` with an empty blob; the
scene draws it as a plain image brush).  GStreamer keeps the CPU byte path
(`MediaBackendEvent::Frame`).

The conversion needs a YUV→RGB matrix, which the frame's
`kCVImageBufferYCbCrMatrixKey` attachment names (BT.601, BT.709, SMPTE 240M,
or BT.2020; BT.709 when the buffer carries none) and a range conversion for
the video-range signal the pool produces.  Chroma is half resolution in both
axes and is upsampled with a linear sampler.

**The import is deferred from frame arrival to compose time.** The media
callback (`store_video_frame`) only stores the latest raw frame — the pixel
buffer, its size, and a generation counter — without touching the GPU.  When
`submit_layers` runs, `VideoTextures::record_imports` converts exactly the
frames whose generation is newer than the last imported one in their own
submission, right before Vello's render submits (two back-to-back
submissions; GPU execution order guarantees the conversion completes before
the render reads it).  Reconverted images are marked dirty so Vello recopies
them into its atlas; unchanged frames reuse their RGBA texture.

Why: every `queue.submit` on the main thread blocks on the gpu poll thread's
fence lock until its current `device.poll(Wait)` finishes, so an import from
the media event path would stall the loop — and frames that are never
composited should never be converted.  Caveats: the `CVPixelBuffer` must stay
alive while the textures referencing its planes are in use (the stored raw
frame keeps it until the next frame replaces it); the RGBA intermediate is
needed because Vello's `register_texture` requires `Rgba8Unorm`.  A
conversion that fails to wrap its source (first import of a paint) records a
texture clear instead so the frame shows black — like a browser shows for a
video that fails to decode — and is retried on the next compose; a failed
reconversion of a previously imported paint leaves the last good frame in
place.

**Dead end:** merging the import pass and Vello's render into a single command
encoder + one submit was tried and parked — it needs a record-only vello API
that the pinned vello does not expose.  A modified vello source carrying
`render_to_texture_into` / `run_recording_into` is parked at
`../../Projects/vello`; the build uses stock vello with the two-submit layout.

## Video frames drive their own composition

A video frame changes only the video's own layer; the document's recorded scene
is untouched, so content runs no render cycle for it and `PaintFrame.animating`
reports document animation (blitz CSS/scroll animation, a pending
`requestAnimationFrame`). The media pipeline stores each decoded frame and
graphics reports `GraphicsEvent::OutOfBandLayerChanged`; the UA answers with
`GraphicsCommand::ComposeOutOfBand` and graphics composes the committed root
with the stored frame (`ComposeOutOfBand` in `lib.rs`). The video's own frame
arrivals pace those presentations.

A `PaintFrame` carries the user agent's render cycle. The user agent numbers its
cycles, starts a new one when a composition presents the top-level frame, and
misses a cycle whose update stays outstanding past its timeout; a frame whose
cycle is older than the webview's current one belongs to a superseded cycle, so
the process drops it (traced as `FrameDropped`) instead of storing and composing
it, and the abandoned cycle's pending composition is dropped when the new
cycle's `RenderStarted` arrives.

A dropped frame is decoded before the drop: decoding is what registers the
frame's fonts in the webview's transport state, and a document sends each font
only on the frame that first draws it (every later frame names it by id). A
drop that skipped registration would leave the following frames asking for a
font this process never received, which `FontTransportReceiver::resolve_font`
reports by asserting on the unknown font id rather than drawing with an empty
font. The id is derived from the font's bytes, face index and the webview the
sender paints into, so successive documents in one webview resolve to the
same registration and the transport table is bounded by the fonts the webview
draws, not by the number of documents that painted.  The sender caches the
bytes hash per font blob: a scene names a font once per text run, and scanning
a multi-megabyte font per run would make every paint (and so every scroll)
linear in the number of text runs.

Two gates keep that path from doing redundant work:

- **A content render cycle in flight owns the next composition.** The UA arms
  `RenderStarted` when it queues a cycle and the arriving `PaintFrame` clears
  it, so an armed `cycle_deadline` means content is rendering. A
  `ComposeOutOfBand` that arrives then is dropped: the cycle's frame composes
  the stored video frame, which is newer than a composition against the last
  committed root presents.
- **A clean out-of-band layer is not recomposed.** `has_dirty_out_of_band_layer`
  is false once a composition delivered the video layer, so a
  `ComposeOutOfBand` for a frame that was already presented composes nothing.

Every composition reports its kind in `PixelFrameReady`: `ContentUpdate` when
it presents a top-level frame, `Deadline` when the render cycle's deadline
presents the committed root, `OutOfBand` for an out-of-band video frame. The
graphics process traces the render-cycle action that kind names before the send;
the UA releases the in-flight content update for the two kinds that serve one
(see `user_agent/README.md`, "Video frames: a composition with no content
update").

## Retained-resource diagnostics

Start the graphics process with `RUST_LOG=graphics=debug` (helpers inherit the
embedder's environment) and read the `[graphics-retained]` lines. Every drop
point logs what it still retains after it ran: `layer_surfaces` and their
bytes, `image_surfaces`/`image_surface_bytes` (IOSurface backend) or
`image_pixels`/`image_pixel_bytes` (CPU backend), `video_frames`,
`video_textures` and their bytes, `fonts` and `font_bytes`, plus the
compositor and webview counts at unregister and navigation. `summary` lines
aggregate the same counters at navigation and media-destroy points, together
with the process-wide maps (`image_owners`, `pipelines`, `canvases_routed`,
`webviews`):

```
[graphics-retained] summary webview=… committed=0 pending=0 videos=0 canvases=0
  images=0 image_owners=0 pipelines=0 canvases_routed=0 webviews=1
  layer_surfaces=0 layer_surface_bytes=0 image_surfaces=0
  image_surface_bytes=0 video_frames=0 video_textures=0 video_bytes=0
```

The font table is reported by the `decode_frame` lines (`fonts=3
font_bytes=7014192` for a document with text). It has no release path: a
registration is dropped only when its webview is unregistered, so it is
bounded by the fonts a webview draws, not by the documents that painted.

A counter that ratchets up across navigations and never returns is retained; a
counter that falls back to the same floor after each navigation is not.

## Open risks and questions

- **The graphics process's physical footprint reached gigabytes during a full
  WPT run.** Activity Monitor reported 2.45 GB / 2.23 GB for the run's
  `formal-web-graphics` while `ps` reported ~97 MB resident and 466 GB virtual
  (the Metal/wgpu address reservation). The run leaves 13 top-level webviews
  open (the formal `window.open` tests), and every `RegisterWebview` built its
  own `GpuContext`: a wgpu device and a Vello renderer with its shader
  pipelines, glyph and image atlases. The webviews now share one `SharedGpu`
  per process, which a run creates once (`[graphics-retained] shared gpu
  device and Vello renderer created`); `webviews=13` on the
  `[graphics-retained] summary` lines still holds their surface buffers, but
  the per-webview devices and atlas sets are gone.

- **The windowed winit embedder panics on a playing video (unfixed).** With
  `--features winit_embedder` and a headed `cdp` session, a page containing a
  playing `<video>` intermittently kills the embedder: the panic is Vello's
  "Tried to draw an invalid empty image (id: 12). Maybe it was registered to a
  different renderer, or unregistered before this render was submitted",
  raised from `VelloWindowRenderer::render` inside the winit window event
  handler. The embedder draws a scene that references the video's empty-blob
  `ImageData`, whose `override_image` registration exists only in the graphics
  process's renderer. Ruled out as causes: the pixel format (the same panic
  reproduces with the BGRA import) and the headless host (no panic there).
  Observed in 3 of 5 headed runs. CDP screenshots cannot observe it because
  `automation_screenshot_png` returns a blank image in both hosts. Not
  investigated further.
- **A playing video never notifies content that it ended.** Nothing needs the
  signal: a video's layer is composed per stored frame (above), and the last
  frame stays in the compositor, so an ended pipeline only stops being
  sampled. Playing a second clip through the same element, or a second
  `src` change, has no pipeline lifecycle to drive it.
- **An offscreen video keeps requesting compositions.** Arrivals are not
  filtered by visibility: `ShowsLayer` skips the video's pixels in
  `compose_layers`, so the layer is never delivered, its `dirty` flag stays
  set, and each arriving frame reports a change and composes a composition whose
  only dirty layer is skipped. The composition rasterizes nothing, so the cost
  is the compose walk plus a `PixelFrameReady` per frame, but it is spent on a
  video nobody sees.
- **A clean cycle ships the scene it marks unchanged.** Content
  re-serializes `last_scene` into shared memory and graphics deserializes it,
  only for `store_frame` to replace the copy it already holds.
  `scene_unchanged` is not the whole payload because graphics can have dropped
  its copy while content still holds the scene (a `NavigationFinalized` arriving
  after the incoming document's first paint); the stale-frame fallback then
  paints the arriving scene instead of leaving the layer blank. Dropping the
  payload needs graphics to ask content for a full frame when its stored copy
  is gone.
- **Composition waits for video frames, not child frames.** A top-level
  `PaintFrame` marks the composition pending and defers it only while a video
  frame whose pipeline is live and has not ended/failed is missing
  (`expected_videos`). Child (iframe) frames do not gate composition: their
  rendering opportunities only arrive via the parent's composed scene, so
  waiting for one would deadlock a child whose navigation is slow or failed.
  The parent composes without it, and a dirty child frame that arrives later
  sends `CompositionChanged`, which notes a UI state update for the parent so
  its next frame includes the child. For the normal case the render-cycle
  batching is one composition per top-level frame.
- **A `RenderStarted` deadline composes without a late top-level frame.**
  The UA sends `GraphicsCommand::RenderStarted { webview_id, deadline_ms }`
  when it queues a top-level update-the-rendering cycle, with the display
  deadline the embedder measured (the AppKit display link reports the interval
  to the refresh it targets; `FRAME_DEADLINE_MS`, a 60 Hz frame, stands in for
  the winit backends, which have no display link). Graphics arms a one-shot
  timer at three quarters of that interval: the remaining quarter is what the
  composed frame needs to reach the window server before the refresh. When the
  top-level `PaintFrame` arrives, the deadline is cleared and composition
  proceeds normally, which retires the timer. When it is late or never
  arrives — a content event loop blocked in script — the timer fires and
  graphics composes against the last committed root, so a worker animation
  keeps running while the window's main thread is busy. The
  deadline only fires when a root frame has been committed and an out-of-band
  layer (a worker's `OffscreenCanvas` commit or a video frame) actually
  changed; those are committed independently of the top-level content render,
  while a dirty child frame rides the normal render cycle and is composed with
  the top-level frame as before. A layer that becomes dirty after its
  webview's deadline has already fired is composed immediately, because the
  loop checks expired deadlines whenever another event wakes it: the one-shot
  timer covers only the earliest deadline still ahead. A later top-level frame
  composes again, so a
  cycle whose top-level frame was late can produce two compositions.
- **The composed scene aggregates the animating flag across the composed
  frames.** `PaintFrame.animating` is recorded per stored frame; a
  composition reports `animating = true` when any composed frame animates
  (the top-level document or any iframe), and carries the animating frame
  ids. The UA uses that report to keep the
  cycle alive for the animating navigables (see `user_agent/README.md`,
  "Rendering pipeline").
- **Resize**: on resize the whole 2-slot IOSurface double buffer is recreated
  and the embedder re-imports + re-registers the new surfaces. The update
  happens in one large step once the resize settles — there is no incremental
  (live) resize animation. Known and accepted for now; a smoother resize would
  re-render at intermediate sizes during the drag and/or reuse buffer slots
  whose size is unchanged.
- **GPU sync across processes**: the producer waits for its render submission
  before signaling (coarse fence); a true zero-copy path may need a shared
  `MTLSharedEvent` to bound the consumer's blit against the producer's render
  without the CPU-side wait.
- **Consumer-blit vs. producer-overwrite ordering**: the consumer's blit of a
  shared buffer and the producer's next render into the same buffer are not
  synchronized at the GPU level (no shared `MTLSharedEvent`). The submission
  ordering is what makes this safe in practice: the producer is strictly
  request-paced — content renders and the producer submits only in response to
  the embedder's `frame_needed`, which `paint_frame` sends before the blit, and
  the UA gates update-the-rendering on a rendering opportunity (noted when
  `frame_needed` arrives) — so the producer can
  never submit a render whose frame the consumer has not requested at a redraw
  (it never runs more than one frame ahead). The alternation means a given
  buffer is written every other cycle; the write into buffer B at cycle N+2 is
  submitted only after the consumer has processed `PixelFrameReady` for B(N) and
  A(N+1), so the B(N) blit was enqueued a full redraw earlier and the overwrite
  submission is downstream of a further full redraw plus a content render. The
  residual (the blit's GPU execution overlapping the overwrite's execution)
  therefore requires the consumer's single draw call to remain unexecuted for
  more than a full render cycle — a consumer-side GPU queue stall. The
  submission ordering is structural; only the GPU execution timing of an
  already-enqueued blit vs. a much-later-submitted overwrite is unenforced.
- **Device topology**: the zero-copy path works best with one shared wgpu
  device across webviews (and with the media backend); today the graphics
  process creates a device per webview. Video textures live on the webview's
  device, so a pipeline plays only on the webview it was created for.
- **Format/lifecycle**: RGBA-only for Vello, pixel-buffer/texture lifetime
  management, the 64-multiple width padding (see above).
- **Layer granularity is one layer per navigable (plus one per video,
  offscreen canvas, and `<img>` instance).** Each document is rendered into a
  single `RecordedScene` and presented to CoreAnimation as one `IOSurface` per
  web layer; there is no sub-division within a document. A change that
  genuinely alters the document's visible output (a `:hover` effect, a caret
  blink, a scroll) therefore re-rasterizes and re-presents the whole layer's
  surface — content marks the frame changed wholesale, and `setContents:`
  swaps the entire `IOSurface` with no old-vs-new diff, so Quartz Debug flashes
  the full layer bounds rather than the changed pixels. This is expected for
  the current granularity, not a bug in the dirty tracking; eliminating it
  needs damage-rect tracking inside the raster step, or splitting a document
  into multiple GPU-composited layers per containing block / `will-change`
  promotion.
- **`is_animating()` is too coarse: `has_canvas` is unconditional.** Blitz's
  `BaseDocument::is_animating()` includes `has_canvas`, and `compute_has_canvas`
  returns true for any node that is a `<canvas>` element with a `src`
  attribute — regardless of whether that canvas is being redrawn. Content
  therefore treats a page containing a `src`-bearing canvas as animating and
  runs blitz resolve every cycle for the whole document. Painting still
  depends on the resolve pass reporting damage, so such a page keeps its layer
  clean when nothing actually changed. Not fixable in-repo:
  `is_animating`/`compute_has_canvas` live in the pinned blitz git dependency.
- **A removed `<video>` element keeps its compositor frame until navigation.**
  `MediaDestroy` stops the pipeline and finishes the paint id but keeps the
  last decoded frame in `video_frames` (a frame stays composed as a static
  image after end of stream), and `GraphicsCommand::RemoveVideoFrame` is
  handled but nothing sends it. A long-lived document that creates and
  destroys many video elements therefore holds each one's last frame (a
  `CVPixelBuffer` or pixel bytes) and its surface buffers until the next
  navigation, which clears `video_frames`. A fix needs a per-element destroy
  signal from content (`RemoveVideoFrame` for a removed `<video>`, the way
  `UnregisterCanvas` releases a removed canvas). Canvas layers do not share
  this fate: content sends
  `GraphicsCommand::UnregisterCanvas` for a destroyed document's canvases and
  for canvases whose element was collected, and graphics drops the canvas
  frame and sweeps its surfaces.
