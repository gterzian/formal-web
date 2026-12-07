# webview crate

The `webview` crate is the embedder-facing API of formal-web: the embedder
crates depend on `webview` alone and never name the ipc crates underneath
it.

- Re-exports the `Embedder` host-interface trait (navigation, paint,
  clipboard, viewport, and window-title callbacks). The `user_agent` crate
  defines the trait and calls it from the user-agent thread; the embedder
  backends implement it, and `WebviewProvider` hands their implementation to
  the user agent at startup. New host callbacks are defined on
  `user_agent::Embedder` only — never mirrored on a second trait behind a
  forwarding adapter in `webview`.
- Re-exports the host-facing type vocabulary whose definitions live in the
  ipc crates: `WebviewId`, the composed-scene payloads (`RecordedScene`,
  `deserialize_scene_from_slice`, `FontTransportReceiver`, `RegisteredFont`),
  the per-layer frame payloads (`LayerFrame`, `SurfaceFrame`,
  `CompositingLayerId`), and the macOS surface-port deallocation helper.
- Re-exports the input event types (`UiEvent`, `BlitzKeyEvent`,
  `BlitzPointerEvent`, …) that embedder backends convert platform input
  into, and `ColorScheme`.
- `WebviewProvider` owns the user-agent handle and exposes the embedder entry
  points: top-level traversal startup, navigation, viewport publication, UI
  event forwarding (serialized in `ui_event`), script evaluation, the
  `frame_needed` pacing signal, and the answers to embedder-served fetches.
  The rendering cycle these entry points drive is documented in
  `user_agent/README.md` ("Rendering pipeline").
- What the embedder settles once is passed at instantiation rather than
  published afterwards: `EmbedderConfig` carries the directory the extension
  executables are spawned from, the URL schemes the embedder serves itself,
  and the user scripts a webview it did not ask for by name carries. Webview
  creation is non-blocking, so a setting published after startup would race
  the first document it is meant to apply to; for the same reason the scripts
  of a named webview are an argument to `start`, the call that creates it.

## Frame latency benchmark

`benches/frame_latency.rs` measures the interval from the `frame_needed`
call to the `new_web_content_layers` callback for an animated adaptation of
the startup demo: image layers, a canvas, a moving element, and a static
same-origin child frame. A CoreVideo display link drives `frame_needed` at
the display refresh rate, with a 60 Hz timer as the fallback when no display
is available. The run always fails when the animation stops or a content
frame re-renders no root layer. Frames over the display budget, missed
refreshes, and deadline compositions are printed after each run and asserted
only when `FORMAL_WEB_BENCH_STRICT_TIMING` is set, for dedicated hardware.
p50/p95/p99/max latencies are printed too. `FORMAL_WEB_BENCH_MAX_MISSED_PERCENT`
and `FORMAL_WEB_BENCH_MAX_P99_MS` set failure thresholds for shared runners;
the workflow uses 10% and 30 ms. p99 and max are also published as separate
CodSpeed benchmarks, because the walltime instrument only uploads timings.
Build the helper executables in release mode first, then run the benchmark;
`cargo bench` does not rebuild them.

```bash
cargo build --release -p content -p graphics -p net
cargo bench -p webview --bench frame_latency
```

The CodSpeed walltime path compiles the benchmark with its patched Criterion
(`cargo codspeed build -m walltime -p webview --bench frame_latency`), then
runs it (`cargo codspeed run -m walltime -p webview --bench frame_latency`).
Only the `run` command starts the engine and its helper processes.  The
`frame-latency` job in `.github/workflows/codspeed.yml` runs both on every
push to `main` and every pull request.
