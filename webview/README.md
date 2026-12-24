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
- Re-exports the host-facing type vocabulary whose definitions live in the ipc
  crates: the composed-scene and per-layer frame payloads, the surface-port
  deallocation helper, the input event types (`UiEvent`, `BlitzKeyEvent`,
  `BlitzPointerEvent`, …) that embedder backends convert platform input into,
  and `ColorScheme`.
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
the display refresh rate on macOS, with a 60 Hz timer as the fallback when no
display is available. The run always fails when the animation stops or a
content frame re-renders no root layer. Frames over the display budget, missed
refreshes, and deadline compositions are printed after each run without gating
on timing.

The benchmark samples the resident set of the benchmark's whole process tree
after warm-up and after every 60-frame batch. p50, p95, p99 and max frame
latency, peak process-tree RSS, and RSS growth are published as separate
CodSpeed benchmarks because the walltime instrument only uploads timings. The
run fails when process-tree RSS grows by more than 64 MiB over the measured
run, exceeds its warm-up baseline by more than 128 MiB, when the process-tree
snapshot cannot be taken, or when helper processes remain alive after the
provider shuts down. A local `cargo bench` run prints Criterion's change
against the previous local run together with the per-frame distribution and
process-tree memory summary.

Build the helper executables in release mode first, then run the benchmark;
`cargo bench` does not rebuild them. On macOS the default build uses V8,
IOSurface, AVFoundation and the CoreVideo display link:

```bash
cargo build --release --locked -p content -p graphics -p net
cargo bench -p webview --bench frame_latency
```

On Linux, content is built with the Boa backend because the V8 backend build
is limited to aarch64-apple-darwin, and the graphics process uses the
cross-platform CPU readback path, GStreamer and software Vulkan (lavapipe):

```bash
cargo build --release --locked --no-default-features --features boa,media -p content
cargo build --release --locked -p graphics -p net
cargo bench -p webview --bench frame_latency
```

The Linux configuration also builds on macOS, which exercises the Boa content
backend, the CPU readback surface backend and the timer pacer locally:

```bash
cargo build --release --locked --no-default-features --features boa,media -p content
cargo build --release --locked -p graphics --features cpu_readback
cargo build --release --locked -p net
FRAME_LATENCY_PACER=timer cargo bench -p webview --bench frame_latency
```

`FRAME_LATENCY_PACER=timer` selects the timer pacer on macOS instead of the
CoreVideo display link. The benchmark initializes `env_logger`, so `RUST_LOG`
surfaces the user-agent and helper-process logs of a run.

The CodSpeed walltime path compiles the benchmark with its patched Criterion
(`cargo codspeed build -m walltime -p webview --bench frame_latency`), then
runs it (`cargo codspeed run -m walltime -p webview --bench frame_latency`).
Only the `run` command starts the engine and its helper processes. Set
`CODSPEED_ENV=1` on a local run so the synthetic latency/memory metrics are
written to the CodSpeed results directory, matching what the CI action does.
The memory path builds and runs the same benchmark with `-m memory`: the
benchmark takes the Criterion `.iter` path instead of `.iter_custom`, and
CodSpeed's eBPF memory instrument tracks the whole process tree's allocations
and peak RSS.

The `Benchmarks` job in `.github/workflows/codspeed.yml` runs both modes on
the CodSpeed macro runner `codspeed-macro-x64-ryzen-9950x-ubuntu-24-04`
through one action invocation with `mode: walltime,memory`; keep that label
fixed so CodSpeed compares against the same machine over time. The job fails
when the benchmark or its memory/teardown assertions fail, and CodSpeed
reports the performance comparison check against the branch baseline.
