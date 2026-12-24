# Safety

Never write any unsafe code withou the user's explicit approval.

## Unsafe-code discipline

Every `unsafe` block states the precondition it relies on in a `// SAFETY:`
comment, and asserts that precondition at the block whenever the check is
O(1) — a deterministic panic (or abort) is better than undefined behavior.

- Preconditions are checked with `assert!` (never `debug_assert!`): a release
  build fails loudly too. An invariant that only diagnoses a latent bug (e.g.
  a store-invariant violation that over-retains rather than dangles) is still
  a hard failure, not a release-build counter — a counter means the invariant
  is only visible in logs nobody reads.
- A check inside an `extern "C"` frame or a cppgc/GC trace callback must not
  unwind into C++; use `js_engine::fatal_invariant!` (logs and aborts) there.
- An invariant that cannot be checked at the point of the unsafe operation
  (the callee has no access to the state that would disprove it) is checked
  where that state is available instead: a value stamped with the collection
  epoch it survived, a borrow flag on the borrowed object, a thread id on the
  handle — so the failure is caught before the memory is dereferenced rather
  than asserted after it.
- When a precondition genuinely cannot be checked cheaply (a property of the
  allocator or of V8 internals, not of the call), the `// SAFETY:` comment is
  the enforcement and no assertion is expected.
- A manual `unsafe impl Send`/`Sync` keeps the bound auto-derivation would
  impose on every field it wraps (a generic wrapper of `T` keeps `T: Send`),
  and a thread-affine type asserts its thread at the point where the pointer
  or handle escapes (`MainThreadHandle::app_ptr` checks
  `MainThreadMarker::new()`), not only in the impl's comment.

# Documentation Chain

Read repository documentation from general to specific:

1. `AGENTS.md` (top-level).
2. Every `README.md` found by walking from the repo root down to the
   directory containing the file(s) your task touches, in that order.

There is exactly one `AGENTS.md`, at the repository root.  Every other
level of the tree documents itself with a `README.md`; nested `AGENTS.md`
files are not part of the chain and must not be created.

Concatenate all of them; together they form the "doc chain" for a task.

## The placement invariant

Every README must sit at the **lowest point in the tree that still covers
all the code beneath it**. Before adding or editing guidance, ask:

- **Is this true for everything below this directory, and only things below
  this directory?** If code in a sibling directory needs the same rule, the
  guidance is too specific for this level — move it up (or leave it out and
  let the parent README cover it).
- **Does this only apply to a subset of what's below this directory?** If
  so, it's too broad for this level — move it down to the README that
  actually owns that subset, or add a new lower README if none exists yet.

`AGENTS.md` sits above everything, so anything placed there is implicitly
claimed to apply repo-wide. Before adding something to `AGENTS.md`, check
whether it's actually scoped to one crate or subtree — if so, it belongs in
that subtree's README instead, not at the root.

## Duplication rule

Do not duplicate guidance between a README and any README already above it
in the same chain (including `AGENTS.md`, which is above everything) — a
task that loads the lower README always loads the higher one too, so nothing
is gained and the two copies will drift out of sync. If a lower README needs
to reference something explained above it, point to the file that owns it
("see `<path>/README.md` for ...") rather than restating it.

Duplication between two READMEs is only acceptable when they can appear in
*separate* doc chains — i.e. a task could plausibly load one without the
other. Example: guidance that applies to a web standard's implementation can
reasonably appear in both `content/README.md` and another crate's README if
a task could touch that standard's code in one crate without touching the
other. When you do duplicate for this reason, keep the duplicate short and
put the full/definitive version in exactly one file, referenced by name from
the other.

## Keeping the chain honest over time

When editing a README, check whether the same fact now also lives in a
README above it in the chain (most commonly `AGENTS.md` itself) — this
happens easily as guidance gets elaborated locally after being introduced
briefly at a higher level. If so, collapse to one copy at the correct level
per the placement invariant above.

## Rules are stated once and stated sharply

A rule that earns its way into the chain reads clearly at exactly one
level, in exactly one place — the pruning that produced it is part of the
rule.  When tightening a rule after a violation, treat these as symptoms
that it has gone soft, and fix them in the chain before restating it
anywhere:

- **The rule already exists elsewhere, vaguer.**  Duplicate and partial
  restatements drift and read as negotiable.  Collapse to the sharpest
  statement at the level that covers every subject of the rule (the
  placement invariant), then cross-reference it by name from the other
  places that used to state it.
- **The rule is phrased with adjectives, not a test.**  "Be clear", "stay
  current", "keep it concise" say nothing about how to tell a violation
  from the allowed case.  Give the operational test — the current-state
  rule's is the deletion test: if deleting a clause leaves the sentence
  complete and accurate, the clause was decoration.
- **The rule's own examples break it.**  A rule against history narration
  must not lean on "no longer", and a rule about current state must not be
  illustrated with the discarded design.  Write examples in the voice the
  rule demands.
- **Rationale wanders or lands on the wrong bullet.**  Cut it; a rationale
  that contradicts the rule (e.g. one that uses a word the rule bans) is
  scruff, not justification.

# Skills

Skills live in `.agents/skills/<name>/`; Pi discovers these directories
natively. `SKILLS.md` is the guide: it indexes the skills, owns the install and
runtime requirements, and states the conventions for adding or restructuring a
skill. Read it before first use, then read the skill's `SKILL.md` before
running it. When a skill cannot run, report that and wait for direction.

# Algorithm Implementation

## Three-layer architecture

Every Web-exposed feature (DOM, HTML, Streams, WebAssembly) follows the same
three-layer split (domain → Web IDL infra → JS bindings glue), with code
placement dictated by which spec the algorithm comes from.  See
`content/src/js/bindings/README.md` for the three layers, the binding-side
rules, and worked examples.  These spec-mapping and documentation conventions
apply to every component that implements a web standard — content, net,
graphics, embedder, and user agent — not only to content.

When implementing a spec algorithm, every changed file must satisfy these checks
before the task is considered done.

1. **Step comments** — Every spec step has a `// Step N:` comment inside the
   function body quoting the **exact spec step text verbatim** — not an
   abbreviation or summary.  Step numbering must match the spec exactly.
   Blank lines separate code BLOCKS, not comments from code:
   - NO blank line between the function/block opening `{` and the first step comment.
   - NO blank line between a step comment and its immediately following code.
   - Blank line AFTER the code, before the next step's comment.
   **Per-step notes, not summaries.**  Each step gets its own `// Step N:`
   comment, in step order, followed — when the step needs explanation (where
   it runs, what is missing, a re-ordering) — by a `// Note:` below that
   step's comment.  When the same note applies to several consecutive steps,
   group those step comments together and write a single `// Note:` below
   the group.  Do NOT write summarizing comments that describe the overall
   split in place of per-step documentation (e.g. a preamble saying "steps
   X, Y, Z run here; the rest run in the user agent") — the per-step
   comments and their notes carry that information.  A function-level
   contract that is not tied to any step (e.g. keeping a returned value
   alive) belongs in the note of the step that returns it.
   **Quote only the steps that run in the context.**  When an algorithm is
   split between processes (e.g. content runs the document-owning steps,
   the user agent the navigable-owning ones), each side quotes the steps
   that run on that side with the same step numbers, and a `// Note:` states
   where a split step (or its queued task) ran.  Do not quote steps that ran
   entirely on the other side.  When all substeps of a container step (e.g.
   "Run these steps in parallel" or "Queue a database task to run these
   steps") run on the other side, quote only the container step with a
   `// Note:` below it naming where the substeps run; do not list the
   substeps that did not execute here.
   **Another algorithm's step carries that algorithm's anchor URL.**  A step
   of the algorithm named by the function's own top anchor is written
   `// Step N: …` with no URL.  A step comment that quotes a step of an
   algorithm other than the one the enclosing item implements writes the link
   inline — `// Step 9 of
   <https://html.spec.whatwg.org/#creating-a-new-browsing-context>: Let agent
   be the result of …` — never a prose name, and a note that names such a
   step cites the same link.  That is what tells `spec.mjs verify` which
   algorithm to check the step against.
   **Prose definitions get their wording, not a step number.**  Many spec
   algorithms are a single sentence with no numbered steps: an IDL attribute's
   "The `localName` getter steps are to return this's local name.", a legacy
   attribute's "The `persisted` attribute must return the value it was
   initialized to.", an HTML "To fire a page transition event …".  Quote that
   wording verbatim in the body as a plain `//` comment, exactly like a step
   comment: the exact text, code directly below it, a blank line after the
   code.  It is not a `// Step N:` comment because the spec has no `N`.
   `spec.mjs verify` checks that each prose definition's wording appears in the
   body of the function that carries its anchor.
2. **Anchor URLs** — Every function, struct, associated constant, and
   constant definition top doc comment has **only** the correct spec anchor
   URL (`<https://html.spec.whatwg.org/#...>`).  No description, no step
   summary, no prose.  **Zero prose — not a single explanatory sentence.**
   If the function name is not enough context, the spec IS the documentation.
   Explanatory doc comments on spec-implementing functions are violations.
   The same holds for module docs: a module that owns a spec section carries
   that section's anchor and nothing else.

   The Rust function name MUST match the spec algorithm name, with `_`
   separators replacing spaces and hyphens.  For example, "steps to fire
   beforeunload" becomes `steps_to_fire_beforeunload`, not `fire_global_event`.
   The spec→code mapping must be discoverable by name alone.  Each
   asynchronous part of a split algorithm is named for the part it implements,
   and a comment that names a spec step, method, or attribute links the
   algorithm or interface that defines it — a bare member name is not a spec
   reference.

   The anchor is a claim that the item **is** that algorithm.  It must name
   the algorithm the item implements, never an algorithm that merely calls
   it or contains the step it runs: a function carrying `#run-a-worker`
   must be run-a-worker.  A helper that stands in for a named sub-algorithm
   the spec calls into (e.g. the fetch that run-a-worker performs) is a
   partial implementation of that sub-algorithm: it gets the sub-algorithm's
   anchor (`#fetch-a-classic-worker-script`), with what is missing
   documented in body `// Note:`s — never the calling algorithm's anchor.
   Code that is not a spec algorithm (IPC commands, enum variants, async
   continuations of a split algorithm, state fields, bindings glue) carries
   no algorithm anchor; its doc comment says what it does and names the
   exact step it serves.

   | ❌ Wrong | ✅ Right |
   |---|---|
   | `/// <…>\n/// Queues a microtask via Boa's enqueue_job API.` | `/// <https://html.spec.whatwg.org/#queue-a-microtask>` |
   | `/// <…>\n/// Content-process portion of the algorithm. …` | `/// <https://html.spec.whatwg.org/#creating-a-new-browsing-context>` |
   | `/// <…>\n/// Result of the rules for choosing a navigable. …` | `/// <https://html.spec.whatwg.org/#the-rules-for-choosing-a-navigable>` |
   | `/// <https://html.spec.whatwg.org/#run-a-worker>` on `start_script_fetch`, a fetch helper that run-a-worker only calls | The sub-algorithm the helper stands in for (`#fetch-a-classic-worker-script`), with the missing parts in body `// Note:`s |

   Constants like `NETWORK_EMPTY`, `HAVE_NOTHING`, and
   `MEDIA_ERR_ABORTED` are spec-defined IDL enum values and must carry their
   spec anchor (`#dom-media-networkstate`, `#dom-media-readystate`,
   `#dom-mediaerror-media_err_aborted` etc.) just like any method or struct;
   IDL dictionary types use `#dictdef-<name>`.
3. **`// Note:` only for discrepancies** — A `// Note:`, in the body or following
   the anchor URL, is the **only** exception to the no-prose rule, and only for
   genuine discrepancies between the code and the spec (steps merged, split
   across processes, browser-engine specific refactoring).  Design
   notes, architecture rationales, and implementation plans belong in the README
   chain, not in doc comments or `// Note:`.

4. **Mirror spec sub-algorithms as separate functions** — When a spec algorithm
   calls a named sub-algorithm (e.g. "instantiate the core of a WebAssembly
   module", "initialize an instance object"), create a dedicated function with
   its own anchor URL and step comments.  Do not inline sub-algorithm logic
   into the parent function.

5. **No catch-all utility files** — Name domain modules by spec capability, not
   by `utils.rs`/`functions.rs`/`helpers.rs`.  Each file should correspond to
   a well-defined spec concept or algorithm group.

6. **Domain methods take IDL types, never `JsValue`** — The binding layer converts
   JavaScript values to proper Web IDL types (DOMString → String, EventListener?
   → Option<Callback>, etc.).  Domain methods receive these IDL types and
   implement the spec algorithm.  The only exception is `&mut dyn ExecutionContext<T>`
   when the algorithm needs ECMA-262 operations (promise creation, property access).
   A domain struct's only `JsObject` is its own `reflector` field.

7. **Reflectors are set by the Web IDL layer automatically** — The `reflector`
   field on `EventTarget` and `Event` is set by `create_interface_instance`
   via `PostCreateReflector::set_reflector`.  Domain code must never touch
   reflectors.  The binding layer must never set reflectors manually.

8. **Event path building is the caller's responsibility** — `dispatch_with_path`
   takes a pre-built `&[EventPathItem]`.  The caller (binding, HTML event handler)
   resolves JsObjects to EventTargets and builds the path.  The dispatch algorithm
   in `dispatch.rs` operates on domain types only — no JsObject appears in the
   path or the dispatch loop.

See the "Spec-mapping review" step under "End-of-Task Flow" for the full
review checklist.

## State-machine invariants

When a component owns state modeled by a TLA+ specification under
`verification/tla_specs/`, the state-machine code documents each invariant it
relies on and names the TLA+ invariant it maps to — or the part of that
invariant the check covers.  Hard assertions (`assert!`/`assert_eq!`, never
`debug_assert!`) enforce them: a transition, completion, or message handler
that would break an invariant panics with the model invariant's name instead
of silently returning.  A no-op handler for a message that can arrive after
the model's finished object was removed says why in a comment.

# Process Boundaries

Each process owns one capability, and the boundary has to be enforceable
rather than advisory: each helper process will run under a per-platform
sandbox that allows it only its own capability (network, GPU, filesystem), iOS
first. Code that performs another process's work "works today" and becomes a
failure the moment its sandbox lands — so the rule is checked when the code is
written, not when the sandbox breaks it.

- **Content owns the DOM and runs JavaScript.** It executes scripts, holds the
  document and its algorithms' state, and never touches the network, a GPU API,
  or a window-system surface. It never decodes or encodes an image or a media
  stream: it ships the bytes to graphics and renders what graphics reports
  back (`GraphicsEvent::ImageDecoded`, video frames, composed surfaces).
- **Net owns all network I/O.** Every request — navigation, subresource,
  script fetch, worker script — goes through the net process. Content does not
  open sockets, and graphics does not fetch anything it needs to decode.
- **Graphics owns everything the GPU and window system own.** Decoding images
  and video, compositing, surfaces (IOSurface/Metal/CoreAnimation, Vello,
  AVFoundation/GStreamer) all live there. Nothing else paints, decodes, or
  holds a surface.
- **The user agent coordinates and the embedder presents.** They route IPC and
  own the window; they do not do content's, net's, or graphics' work.

Operational tests before adding code or a dependency:

- Which process's capability does this need? If the answer is not the process
  you are editing, the work goes in the owning process and travels over IPC
  (paint payloads on shared memory, metadata and handles as typed messages).
- Does the dependency grant a capability the sandbox will deny — a socket, a
  GPU or window-system API, an image/video codec? Then it belongs to the
  process that owns that capability. A helper that pulls a codec dependency in
  only to inspect or decode a few bytes is the same violation as calling the
  API elsewhere.
- A format or protocol decision made from bytes belongs to the owner of those
  bytes: content decides a response's *supported-format* policy from graphics'
  report, but graphics is what reads the bitstream.

# Project Structure

The formal-web project implements a web browser from scratch from separate processes coordinated by the user agent. The main `formal-web` binary runs the embedder directly in-process and launches dedicated `formal-web-content`, `formal-web-net`, and `formal-web-graphics` helper processes from the `content`, `net`, and `graphics` packages. It delegates to these processes through the `webview` and `user_agent` layers, keeps paint payloads on shared-memory transport, and uses typed IPC messages for metadata and handles. Navigation completion uses explicit content-to-embedder commit signaling.

TLA+ models under `verification/` verify critical algorithms (e.g. navigation). The TLA+ Toolbox jar is at `/Applications/TLA+ Toolbox.app/Contents/Eclipse/tla2tools.jar`. Verification artifacts go in temporary directories.

Plans and temporary task notes go under `scratchpad/`.

## Build Architecture

The root `Cargo.toml` defines a `[workspace]` with all project packages as
members.  `cargo build --release` builds everything in one invocation with
shared dependency resolution and incremental compilation.

### Components

- **Root binary** (`formal-web`): runs the embedder directly in-process, creating the window and event loop.
- **Embedder** (`embedder/`, three independent crates sharing only the `webview`
  crate API): the root `embedder` crate is a thin dispatcher — CLI entry
  points plus the windowed-backend selection (AppKit on macOS by default,
  winit elsewhere). `mac-embedder` is the self-contained AppKit app (no
  winit/Blitz/GPU dependencies). `winit-embedder` holds the winit windowed
  app (Blitz chrome, gated behind its `windowed` feature) **and** the
  headless app used by WPT/WebDriver/CDP. A standalone
  `formal-web-embedder` binary is also produced for direct use.  See
  `embedder/README.md` ("Windowed backend selection") for which automation
  entry points dispatch to winit, what the `winit_embedder` feature gates, and
  why the AppKit app never pulls winit.
- **Helper processes** (`formal-web-content`, `formal-web-net`, `formal-web-graphics`): spawned by the embedder.
  - `formal-web-graphics` owns per-webview compositors and runs the media backend (video/audio
    playback) in-process. It receives `PaintFrame` and media-command payloads and sends back
    composed scenes with `FrameHitInfo` for hit-testing.
- **`js_engine` crate**: a generic JS engine trait and ECMA-262 abstract operations. Two backends: V8 (default, runs WPT) and Boa (opt-in). The `wasm` feature is the Wasmtime-based WebAssembly implementation for the Boa engine only (V8 implements WebAssembly natively). See `js_engine/README.md`.
- **`js_engine_macros` crate**: proc-macro companion providing `#[gc_struct]` for GC-traced platform objects.

### Feature flags

| Flag | Effect | Default |
|---|---|---|
| `v8` | V8 backend via `rusty_v8` (macOS arm64, runs WPT) | **yes** |
| `boa` | Boa JS engine backend (opt-in; hosts the `wasm` feature) | no |
| `wasm` | Wasmtime-based WebAssembly implementation (opt-in, Boa only) | no |
| `media` | Video/audio playback support | yes |
| `winit_embedder` | Build the winit **windowed** embedder on macOS (the AppKit backend is the default headed one there and the only one built without this feature); no-op elsewhere, where winit is the only option. On macOS the winit embedder always builds **headless-only** (no graphics deps) for automation (WPT/WebDriver/CDP/verification); this feature adds its windowed app, which headed automation also requires — automation never runs on the AppKit backend | no |
| `thread-backend` | Run content, net, and graphics in-process on threads over crossbeam channels instead of in helper processes (see `ipc/ARCHITECTURE.md`) | no |

V8 is the default backend for running WPT tests.  Wasm is a separate feature
(and Boa-only) to avoid pulling in wasmtime when not needed.

## Build commands

### Default build (V8)

```bash
# Check all — type-check every package
rustup run 1.95.0 cargo check

# Build all — produce all binaries
rustup run 1.95.0 cargo build --release

# Run all — launch the embedder
rustup run 1.95.0 cargo run --release

# Run WPT tests (primary verification)
rustup run 1.95.0 cargo run --release -- wpt
```

### Boa (opt-in)

```bash
rustup run 1.95.0 cargo build --release --no-default-features --features boa,media
rustup run 1.95.0 cargo run --release --no-default-features --features boa,media -- wpt
```

### With WebAssembly (opt-in, Boa only)

The `wasm` feature is the Wasmtime-based WebAssembly implementation for the
Boa engine (V8 implements WebAssembly natively — no feature needed).

```bash
rustup run 1.95.0 cargo build --release --no-default-features --features boa,wasm,media
```

### Without media (no video playback)

```bash
rustup run 1.95.0 cargo build --release --no-default-features --features v8
rustup run 1.95.0 cargo run --release --no-default-features --features v8
```

### Winit embedder (opt-in, macOS only)

```bash
rustup run 1.95.0 cargo build --release --features winit_embedder
rustup run 1.95.0 cargo run --release --features winit_embedder
```

### Individual packages

```bash
cargo build --release -p content --bin formal-web-content
cargo build --release -p net     --bin formal-web-net
cargo build --release -p embedder --bin formal-web-embedder
```

### Graphics binary (composition + media backend)

The media backend (AVFoundation on macOS by default, GStreamer opt-in) and
the surface backend are both compiled into the `formal-web-graphics` binary;
there is no separate media process. Backend features are declared on the
`graphics` package and forwarded into the `media` crate.

```bash
# macOS: AVFoundation media backend (default) + zero-copy IOSurface surface
# backend (default) — no special flags needed
cargo build --release -p graphics --bin formal-web-graphics

# macOS: GStreamer media backend (opt-in) + CPU readback surface backend
cargo build --release -p graphics --features backend-gstreamer,cpu_readback

# macOS: CPU readback surface backend with the AVFoundation media backend
cargo build --release -p graphics --features cpu_readback

# Linux: GStreamer media backend + CPU readback surface backend are the
# only options — no special flags needed
cargo build --release -p graphics --bin formal-web-graphics
```

### External dependencies: blitz and anyrender

Blitz crates (blitz-traits, blitz-dom, blitz-paint, blitz-html) come from the
`main` branch of <https://github.com/gterzian/blitz> (`0.3.0-beta.4`), a fork
of <https://github.com/DioxusLabs/blitz> rebased onto upstream `main`.  It
carries the `DocumentConfig::embedded_images` edit that keeps `<img>` out of
the document's own scene, and the split `MutationHooks`/`ResourceHooks` that
make the embedder load subresources and observe DOM tree mutations.  The
fork's `main` is the contract, and `Cargo.lock` records the commit it resolved
to.

Stylo is `0.24.0`.  The AnyRender crates (anyrender, anyrender_vello,
anyrender_svg, wgpu_context) come from the Git revision the blitz workspace
pins (`DioxusLabs/anyrender` `f749ad59226ddf0529eca739ad67c842a4f3bcb5`).
The scenes `blitz-paint` returns cross the IPC boundary, so both the content
and graphics processes must use the identical `anyrender` package instance.
That revision is anyrender `0.14.0`, anyrender_vello `0.15.0` and
wgpu_context `0.10.0`, and it fixes the `vello` (`0.12`) and `wgpu` (`30`)
versions the graphics process builds against.

`ipc_messages` defines the scene wire format and spells out every
render-command field (`SerializableRenderCommand` and its per-command
structs).  anyrender's own `Serialize` impls `skip_serializing_if` a
defaulted field (the anti-aliasing flag), which a self-describing format reads
back but postcard cannot — the omitted field leaves the reader misframed, so a
scene serialized with anyrender's derives fails to deserialize as
`DeserializeUnexpectedEnd`.

### IPC wire format consistency

The helper processes (`formal-web-content`, `formal-web-net`,
`formal-web-graphics`) are separate workspace member binaries, **not** in
the root binary's dependency tree.  `cargo run --release` rebuilds only
the root binary and its transitive library deps — it does **not** rebuild
the helper binaries.

As long as Rust types (`IpcSender<T>`, message enums) stay the same,
stale helper binaries are harmless — parent and child share the same
serde-driven wire format.  But any change to a message type (`ipc_messages`)
that alters the **wire envelope** (a new struct field — `#[serde(default)]`
does not help, postcard is not self-describing — a new enum variant, a
reordered field, wrapping messages in a new tuple, or changing the channel
type parameter) changes the serialization format.  After such a change, old
helper binaries misread every message: they fail to deserialize with
`DeserializeUnexpectedEnd`, or hang until the WebDriver session times out.
Cargo cannot detect this because the wire format is an implicit protocol, not
a type-level dependency.

**To recover from protocol mismatch:** `cargo clean` the affected
member packages and rebuild:

```bash
cargo clean -p content -p net -p graphics -p ipc -p user_agent -p embedder
cargo build --release
cargo run --release
```

To avoid the issue entirely after a protocol-changing edit, run a full
build before running:

```bash
cargo build --release   # rebuilds EVERY workspace binary
cargo run --release     # all processes are in sync
```

The root package's build script prebuilds only `formal-web-content` and
`formal-web-net`, and the WPT runner reuses whatever sits in
`target/{profile}`; `formal-web-graphics` is built only by a workspace
`cargo build`.  After a wire change, run the full build above before
`cargo run --release -- wpt`.

Rebuilding a helper with a non-default feature set has the same trap even
without a wire change.  A `formal-web-graphics` built with `--features
cpu_readback` (or any other non-default backend) stays in `target/{profile}`
and `cargo run --release` reuses it, so the default AppKit embedder receives
CPU-readback payloads it rejects.  Run a full `cargo build --release` after
switching a helper's feature set.

A stale helper can also stall shutdown: the embedder waits for every helper
to exit, so a helper that does not understand the current shutdown message
leaves `formal-web-embedder` blocked in `wait` after the WebDriver session is
deleted (observed: `formal-web-content` exited while `formal-web-net` and
`formal-web-graphics` stayed alive, and the embedder never returned).  Every
harness that builds only a subset of helpers must build **all** the helpers
it spawns — the `verification/` scripts build the embedder, content, net,
and graphics for this reason.

### Process binary search paths

When the embedder spawns a helper process, it searches the directory
containing its own executable (`target/{profile}/`).  With the workspace,
all binaries land in the shared `target/{profile}/` directory, so the
embedder finds them by default.

# Testing with formal-web

Formal-web supports three testing interfaces. See `automation/README.md`
for detailed documentation.

Benchmarking and its CodSpeed workflows are documented in `webview/README.md`
("Frame latency benchmark") and `tests/wpt_runner/README.md` ("CodSpeed
benchmark").

# Naming Conventions

- Use descriptive variable names throughout. Single-letter names (`s`, `st`, `wid`, `el`, `p`,
  `cs`, `at`, `ch`) are prohibited in new code and should be expanded when touching existing
  code. A variable called `state` is always clearer than `s`.
- **Name a shared mechanism for what it is, not for its first user (`job_queue`, not
  `image_job_queue`).
- **Keep separate things separate.**  When two spec concepts are distinct,
  their code, modules, README sections and names stay distinct; do not group
  them under an umbrella that exists nowhere in the spec (one module or one
  README section titled after a combination, e.g. "spins and load event
  delays").  A mechanism gets a name of its own only when one algorithm owns
  it, and then that name is the spec's.
- **Name a module after the platform or capability it covers, never after the
  framework it calls.** A platform path is one module — `renderer/image/macos.rs`
  uses Image I/O and Core Graphics inside it — so a framework file (`imageio.rs`,
  `coregraphics.rs`) as a sibling of the platform file splits one path into
  pieces whose names say nothing about where they run. Split a module when it
  owns a separate capability (`renderer/video.rs`, `renderer/image/cpu.rs`), not
  when a different library serves the same one.
- Exception: closure parameters in iterator chains (`.map(|x| ...)`) where the type is obvious
  from context. But even there, prefer short but meaningful names like `tab` over `t`.
- **Never use fully qualified paths** — no `crate::foo::bar::baz(...)` anywhere.
  Import with `use` at the top of the file and call unqualified.
  The only exception is disambiguating between two crates that export the same name,
  and even then prefer `use ... as` renaming.
- Do not bulk-rename existing code with scripts — it creates merge conflicts, breaks history,
  and introduces subtle bugs when renames are inconsistent. Rename incrementally when
  modifying nearby code.
- **No wildcard imports** — `use foo::bar::*` is prohibited. Every import must list the
  specific types or traits used. This makes dependencies clear at every module boundary.

# Statics and Atomics

Never use a `static` or atomic when a local variable or parameter will do.
Statics and atomics are only justified for genuinely cross-thread shared
mutable state (e.g. a counter accessed from multiple OS threads).  Do not
reach for them as a convenience — a plain local is simpler, testable, and
ever correct.

# GcCell Borrow Discipline

Never call an engine method (any `ec` operation) while a `GcCell` borrow
(`borrow`/`borrow_mut` guard) is live — shared or mutable.  See
`content/README.md` ("GcCell borrow discipline") for the mechanism, the
approved patterns, and the remaining exception class.

# Never Assume Test Failures Are Pre-Existing

Every test failure is a regression until proven otherwise.  A failure
is NOT "pre-existing to the current session" — it might pre-exist on
the current branch, but that still means the branch has a bug that
needs fixing.  Never dismiss a failure as "pre-existing" without first
verifying the test baseline.  If you do not know the baseline, say so — do not
fabricate one.

When investigating a failing test, ask: did this test ever pass on
this branch?  If you changed code that a test exercises, that test is
your responsibility until it passes.  Dismissing failures as "not yet
implemented" is a form of speculation: you are guessing that the
feature never worked, instead of checking whether it did.

Git writes are forbidden here, so "revert and re-run" is not available.
Establish the baseline instead by (1) reading the committed version of
the exact code path the test exercises — `git show HEAD:<path>` is a
read of history and is allowed — and confirming whether the changeset
touched it, and (2) reproducing the failing behavior directly through
the CDP browser tools on a minimal page, so the observed cause is a
fact rather than an inference from the test result.  Report both.

# Spec Fidelity

- Use the `web-standards` skill (see `SKILLS.md`) to read spec content instead of reading local copies.
- **Reading the spec is a gate, not a reference.** Before you write or change code, an anchor URL, a `// Step N:` comment or a `// Note:`, and before you review or correct any of those, read the algorithm itself with the skill (`lookup`, `refs --read`). Quoting step text, numbering steps, or asserting what a step requires from memory is a violation even when the conclusion turns out right — you cannot claim a step that you have not just read.
- Consult the spec **iteratively** as you write code: read the algorithm first to understand the structure, implement the corresponding code, then re-read the spec and compare each step against what you wrote. The spec is the source of truth for both the algorithm logic and the documentation annotations (`// Step N:`, anchor URLs, `// Note:` for discrepancies) that code must carry. The end-of-task spec-mapping review (step 5 below) is the final checkpoint that every algorithm in the changeset is consistently implemented and properly annotated, using the skill's `verify` command on every changed file.
- **Step numbering uses the spec's own path.** A step nested under another step is numbered with its full dotted path (`// Step 3.14:` for step 14 of the algorithm nested under step 3), and `spec.mjs verify` checks step comments against exactly that numbering. Code written against an older rendering of the algorithm keeps its old step numbers only if the spec still numbers the step that way — re-read the algorithm and renumber.
- **A blocked skill is a task.** When the skill cannot answer a question the task needs — an anchor that `lookup` truncates, a step list the extraction misses, a step numbering that `verify` rejects — fix the skill (`SKILLS.md`, `.agents/skills/web-standards/`) as part of the task and record the fix there, rather than working around it from memory or falling back to fetching the spec by hand.
- **Reference URLs vs canonical URLs.** In web standards, every definition (`#dfn-foo`) has corresponding reference links (`#ref-for-dfn-foo`, `#ref-for-dfn-foo①`, …) at each usage site. When documenting code that implements a specific algorithm step, prefer the *reference URL* over the canonical concept URL — your code implements "the thing as used in a particular algorithm", not the thing itself. Use the skill's `refs` command to find all reference URLs for a concept.
- Treat `vendor/` and vendored WPT resources as read-only unless the task explicitly requires vendor changes.
- The words "runtime", "sidecar", "carrier", "root", and "domain document" (or "domain_document") are forbidden in this repo.
- **Document only verified facts.** Never speculate about root causes, fixes, or
  explanations for observed behavior unless you have confirmed them through
  instrumentation, debugging, or testing.  When documenting an issue, state
  only what was observed, what was tried, and what was ruled out.  A statement
  like "this might be caused by X" is speculation unless X was verified.
  Prefer phrasing like "symptom: X works then crashes; Y was tried and failed;
  Z was not investigated" over "the issue is likely due to X".

# Prose

Applies to every sentence in documentation, READMEs, code and TLA+ comments,
and commit messages.

State the action plainly, with the actor that performs it.  When no real
actor performs the action, use the passive voice or first person ("coverage
is checked", "we check coverage").  Do not nominalize a verb into an abstract
noun and then make that noun do something: "a coverage check maps", "the
transaction lifecycle decides", "the trace records", "a message or a task
carries the values that its receiver needs".  One action then becomes two
concepts — an invented entity and a verb — so routine engineering (reactive
UI state, a test replay, a queue copy) is presented as self-organizing
architecture.

Operational test: underline the sentence's subject and verb.  If the subject
is an abstract noun and the verb names the action it is made from, an actor
has been invented: rewrite the sentence with the code, handler, process, or
test that performs the action, or in the passive voice ("both effects are
recorded as one trace event", "each file's result is looked up in the
coverage map", "the action name and arguments are stored as fields of the
message record").  One action, one verb, no invented agent.

# Dead Code and Comments

- **Never use `#[allow(dead_code)]` on fields or functions.** A field stored only for
  RAII cleanup must be explicitly used during shutdown (send shutdown signal, wait for
  acknowledgement, join the child process). Remove the dead code instead of annotating
  around it.
- **Remove unused bindings; never silence them with `_`-prefixed names or `let _ =`.**
  If a pattern field, parameter, or local variable is not used, delete it: elide
  unneeded struct/enum fields with `..` in the pattern, drop the binding or parameter,
  and remove any code that existed only to consume it. An unused binding kept alive as
  `_foo`, `_bar` or `let _ = ...` is dead code that silently accumulates — the warning
  is a request to delete the binding, not to rename it.
- **In code and doc comments, describe the code as it is now — never as it was,
  never against an earlier design.**  No migration or design-history narration:
  no "now comes from X instead of Y", "previously maintained by Z", "no
  cluster-side forwarding and no worker registry in the content process", "no
  longer protected".  Test a clause: if deleting it leaves the sentence
  complete and accurate, it only contrasts with history — delete it, and say
  what the code does: "the user agent routes port tasks directly to this thread
  over the agent's own channel" needs no tail.  Keep clauses that carry live
  state ("a worker this realm no longer owns — it closed — drops the message")
  or name the real external constraint they exist for (a spec requirement, a
  trait bound).  Rewrite or delete comments that are out of date.  The
  one comparison a comment may draw is a `// Note:` spec-discrepancy
  annotation: code against spec text, never against an earlier design.
- **The code speaks for itself — comments add what the code can't show.**  A
  comment earns its place by carrying the spec mapping (anchor URL, `// Step
  N:`, a `// Note:` discrepancy), a reason the code does not make visible (why
  this shape, what external constraint forces it), or the cross-process
  context of a step.  It never paraphrases the lines it sits on: a doc comment
  that restates the item it documents — an enum essay re-listing what the
  variants below already show, a field doc re-describing the field it sits on
  — is vacuous; cut it.  The `// Step N:` quotes and `// Note:` annotations
  that map the code to the spec are the mapping, not paraphrase, and stay.
  README prose is held to the same standard (see "README Documentation
  Policy").
- **No state-change framing or counterfactual prose.**  Name entities as they
  are at the point of the code — "the outgoing document", not "the previous
  document" — and state behavior without justifying it by what would happen if
  the code did something else ("reporting a child id would make the embedder
  request a redraw...").
# Logging

The project uses the standard `log` crate with `env_logger` for structured logging. All crates depend on `log`; binary crates also depend on `env_logger` and call `env_logger::init()` at startup.

## Log levels by category

| Level | When to use |
|---|---|
| `error!` | Operation failures, system errors, unexpected conditions that need investigation |
| `warn!` | Non-critical issues, unimplemented features, recoverable problems |
| `info!` | Lifecycle events, startup/shutdown, test summaries |
| `debug!` | Debug traces enabled by toggle (e.g. `render-state`, `timer-debug`, `stream-debug`, `cdp`) |
| `trace!` | Very verbose debugging enabled by toggle (e.g. `input-debug`, `startup-debug`) |

## Rules

- Errors must always be logged before being discarded. A `Result` value must never be silently dropped anywhere in the codebase — every `Result<_, E>` carries diagnostic information that can help debug failures in this multi-process system.
- **Remove development-time tracing when the work lands.** Toggle-gated `debug!`/`trace!` logs added to trace a feature being implemented (e.g. per-message routing traces) must be removed once the feature works; they are not durable instrumentation.  Keep only toggles that serve ongoing diagnostics of a subsystem (e.g. `render-state`, `timer-debug`, `input-debug`).
- **Never use `let _ = ...`** to silence a `Result`. Every `Result` carries diagnostic
  information; silent discarding makes multi-process failures impossible to debug.
  Always use `if let Err(error) = fallible_operation() { error!("...: {error}"); }`.
  The error message must identify the operation.
- The only exception is IPC `send()` on reply channels (e.g. `reply.send(...)`, `waiter.send(...)`) where a closed receiver is an expected condition (client disconnected) rather than a system error.
- Avoid bare `.expect()` and `.unwrap()` on `Result` — prefer propagating the error with `?` or logging with `error!` and recovering.
- Use `.ok()` only when the `None`/`Err` case carries no diagnostic value (e.g. parsing an optional value from a fallible source where `None` is a valid "not present" signal).
- The `ConsoleSink::Stderr` variant in `content/src/js/bindings/console.rs` is exempt — it implements the browser Console API output destination, not error logging.

# README Documentation Policy

The code is the primary documentation.  Spec-implementing code carries its
anchor URL and verbatim `// Step N:` comments, with `// Note:` only for
discrepancies; plumbing is documented where it diverges from or serves a
spec step.  A README in the doc chain is read before code under it is
touched, so every sentence must earn that place by telling the reader
something the code does not show on sight:

- **Guidance** — conventions and patterns to follow when extending the code
  (what to wire where, what NOT to do, pitfalls), and non-obvious decisions
  whose reason the code cannot show (why a component has the shape it does).
- **Work still to be done** — unfixed bugs and pre-existing issues, plus
  **dead-end investigations** for currently-unfixed issues (what was tried
  and ruled out), so future sessions do not repeat them.

A README never restates what the annotated code shows: no architecture
essays, no narration of an algorithm or of a split across processes (the
per-step comments on each side carry it), no re-printed struct fields,
signatures, or call flows, no layout trees for a directory structure the
file tree itself shows, no "status" lists of features that work (the code
and its tests show them).  And it never documents history — past changes,
completed fixes, design iterations, session logs — nor frames the current
design against an earlier one (no "no X registry", "previously ...",
"no longer ..." contrasts); the one past-tense exception is a dead-end
note for a still-unfixed issue.  The "describe the code as it is now" rule
under Dead Code and Comments governs this prose.

Operational test: if deleting a sentence leaves the README no less complete
for the next task that reads it, the sentence did not earn its place — it
paraphrased the code or a higher README.  When a feature lands, its
documentation lands in the code's annotations, and the README gains nothing;
end-of-task step 7 ("Prune READMEs") applies this test to every changed
subtree.  "Document only verified facts" applies throughout.

# End-of-Task Flow

At the end of each task, run the following steps **in order**:

1. **Tear down browser/CDP infra** — Kill any formal-web processes
   (`pkill -f "formal-web"`), CDP servers, or other processes that
   were started during the session. Leftover processes can block ports and
   interfere with subsequent tasks.

2. **Remove session artifacts** — Delete any temporary test files,
   screenshots, test pages, or other debug artifacts created during the
   session under the repo root.  These are not part of the project and
   should not be committed.  Exception: artifacts placed under
   `scratchpad/` are intentional and may be kept.

3. **Run `cargo clippy`** — Lint the workspace (excluding vendor) and fix any
   warnings before committing. Run from the project root:

   ```bash
   rustup run 1.95.0 cargo clippy --workspace --all-targets
   ```

   Fix all warnings that appear (patch and vendored warnings can be ignored;
   focus on code-level warnings).

4. **Run `cargo fmt`** — Format the project's code before committing. Run
   from the project root: `cargo fmt`. This formats the workspace's own
   packages only — `vendor/` sub-crates are not workspace members and are
   never reformatted. Never run `cargo fmt` with `--all` or from inside a
   `vendor/` directory, as vendored formatting changes must not be committed.

5. **Spec-mapping review** — First, **re-read the documentation chain**
   (`content/src/js/bindings/README.md`, `AGENTS.md` Algorithm Implementation
   section, `content/README.md`, and any domain-specific READMEs) to
   re-familiarize yourself with the exact rules for anchor URLs, step
   comments, Note conventions, and the three-layer architecture (domain
   method vs JS binding function).  Then review all changed files in that
   light.  For each algorithm implemented:
   - Does the code map to the spec algorithm correctly at the conceptual
     level?  Read the spec algorithm, understand what each step does
     architecturally (which component owns which state, which side effects
     happen where), and verify the implementation reflects that split.
   - Is the algorithm in the right layer?  Domain implementations go in
     `content/src/<domain>/`.  JS binding functions (thin arg-extraction +
     delegation) go in `content/src/js/bindings/<domain>/`.  Only domain
     functions get spec annotations — binding functions have none (they are
     plumbing, not algorithm steps).
   - Does every domain method have `// Step N:` comments quoting the
     **exact spec step text verbatim** (not an abbreviation)?  Step
     numbering must match the spec exactly.  A definition the spec writes as
     a single sentence instead of numbered steps (a getter, a setter, a
     "To …" algorithm) carries that sentence verbatim in the body, without a
     step number.
   - Run the annotation check on every changed `.rs` file — it validates
     anchors, step comments and prose-definition wording in the lines the
     change adds:

     ```bash
     node .agents/skills/web-standards/scripts/spec.mjs verify --changed --base <rev> <changed .rs files>
     ```

     `--base` is the revision the change is measured against (`HEAD` for
     uncommitted work, the branch's base to review committed work); omit
     `--changed` to check every annotation in the files.  Fix any issue it
     reports before finishing the review.
   - Does every domain method, function, struct, and associated
     constant top doc comment have **only** the spec anchor URL
     (`<https://html.spec.whatwg.org/#...>`)?  No description, no step
     summary, no prose, no "Implements the spec algorithm" boilerplate.
     Constants (`NETWORK_EMPTY`, `HAVE_NOTHING`, `MEDIA_ERR_ABORTED`)
     are spec IDL values and must carry their anchor just like any
     method.
   - Is every anchor a claim that the item **is** that algorithm — never
     the anchor of an algorithm that merely calls the item or contains
     the step it runs?  Partial stand-ins for a sub-algorithm the spec
     calls into carry the sub-algorithm's own anchor with the missing
     parts in body `// Note:`s; plumbing carries no algorithm anchor.
   - Are binding function bodies free of fully qualified paths like
     `crate::wasm::namespace::fn_name(...)`?  Import with `use` at the
     top and call unqualified.
   - Are `Note:` comments used only for discrepancies between the code and
     the spec text (never for design notes, implementation plans, or
     architecture rationales — those belong in the README chain)?
   - Are dead or `#[allow(dead_code)]` items justified with a `// Note:` or
     `// TODO:` explaining the gap?
   Fix any issues found.

6. **Fold this task's lessons back into the chain** — A general lesson the
   session produced (a pitfall hit twice, a rule that was restated in a lower
   README, a fact that drifted) lands in the single README or `AGENTS.md`
   section that covers it, per the Documentation Chain rules above.

7. **Prune READMEs** — Apply the README Documentation Policy's deletion test
   to every subtree the task touched: strip completed fixes, historical
   session logs, and any architecture or status narration the task's own
   code annotations now show.  A README tracks only remaining work,
   dead-end investigations for currently-unfixed issues, and guidance (see
   "README Documentation Policy" above).

8. **Promote newly-passing WPT tests to the default selection** — When a
   WPT test was previously disabled or unselected and now passes, make that
   permanent so it runs as a standard from now on:
   - Remove its `disabled:` entry from `tests/wpt/meta/` (the metadata
     `disabled` reason is what keeps a test out of the default run — stale
     `disabled` entries silently hide new passes).
   - If the test lives in a directory that `tests/wpt/include.ini` does not
     select, add a `[path/to/test]` / `skip: false` entry so it is collected.
   - If a test cannot pass on every supported engine (V8 and Boa are the
     two that must pass) or on every feature build, keep it
     disabled and update its `disabled` reason to state exactly which
     dependency is missing — never leave a stale reason describing the old
     failure.
   - Update any README "known failures" entry for the fixed test (step 7).

9. **Run all verification steps** — Every end-of-task run executes ALL verification steps unconditionally, with one exception: a changeset that changes only documentation — `.md` files and comments in source — skips them. Report that the change is documentation-only. The exception follows the diff, not the clock: when the steps already ran in this session and every change since then is documentation, do not run them again — a documentation edit cannot change what a build, a test run, or a trace check produces. Every other change — executable code, tests, configuration — reruns every step, wherever it sits in the tree, because changes to seemingly unrelated files (test pages, configuration) routinely break downstream steps in this multi-process system. Do not skip a step based on a subjective assessment of relevance.

   Two engines run WPT: V8 (default) and Boa (opt-in).  Local end-of-task runs
   use macOS with the default fast-path features (V8, IOSurface/AVFoundation,
   CoreVideo display link, CPU readback only where the platform requires it);
   `.github/workflows/codspeed.yml` runs both benchmarks in one `Benchmarks`
   job on Ubuntu through a single CodSpeed action invocation with
   `mode: walltime,memory`, using Boa, GStreamer, CPU readback and software
   Vulkan; walltime runs the frame and WPT benchmarks and memory runs the
   frame benchmark.  Run Boa locally with
   `--no-default-features --features boa,media` when checking that backend.
   `CODSPEED_ENV=1` makes local `cargo codspeed run` write the raw walltime
   results and synthetic metrics to the CodSpeed results directory instead of
   reporting that no benchmarks were found.

   - **Frame latency benchmark (macOS)** — Builds the helper processes with
     the default macOS features and runs the benchmark through CodSpeed's
     walltime path:

     ```bash
     rustup run 1.95.0 cargo build --release --locked -p content -p graphics -p net
     rustup run 1.95.0 cargo codspeed build --locked -m walltime -p webview --bench frame_latency
     CODSPEED_ENV=1 rustup run 1.95.0 cargo codspeed run -m walltime -p webview --bench frame_latency
     ```

     Review Criterion's change against the previous local run, the printed
     p50/p95/p99/max frame latencies, and the process-tree RSS summary.  The
     run fails on static or unrendered frames, an unreadable process-tree
     snapshot, RSS growth beyond its leak threshold, or helper processes left
     behind; treat a leak assertion as a bug to fix before finishing.  The
     CodSpeed memory instrument (`-m memory`) is Linux-only and runs in the
     same CI job.

   - **WPT run through CodSpeed (macOS)** — Builds the runner and default
     macOS binaries, then runs the default WPT selection through the CodSpeed
     walltime benchmark:

     ```bash
     rustup run 1.95.0 cargo build --release --locked -p content -p graphics -p net -p embedder -p wpt_runner
     rustup run 1.95.0 cargo codspeed build --locked -m walltime -p wpt_runner --bench wpt_run
     CODSPEED_ENV=1 rustup run 1.95.0 cargo codspeed run -m walltime -p wpt_runner --bench wpt_run
     ```

     The benchmark reports time per executed test, so adding tests to the
     default selection does not inflate the comparison; review the printed
     per-test time and its change against the previous local run, peak RSS,
     and settled RSS growth.  The run fails on unexpected WPT results, RSS
     growth beyond its leak threshold, and surviving browser helper processes;
     fix any leak assertion before finishing.  The WPT runner requires a
     working Python 3 with a functioning `ssl` module and `venv` support. If
     the run fails with a Python-related error, check
     `tests/wpt_runner/README.md` for debugging guidance.

   - **Spec verification** — Validates all TLA+ spec traces (Navigation, RenderingOpportunity, etc.) via the headless verification script (no GUI needed, fully automated):

     ```bash
     JAVA_HOME=/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home ./verification/verify-specs.sh
     ```

     TLC runs on Java; set `JAVA_HOME` to a JDK home when the macOS `/usr/bin/java` stub cannot locate a JVM (see `verification/README.md`, "TLA+/TLC gotchas").

     The script starts the embedder headless with TLA+ tracing, runs a minimal WebDriver session, collects trace events, and validates them against TLA+ models.

10. **Suggest a commit message** — Every change is delivered with a suggested commit message for it: the response that reports the change ends with one, whether or not the user asked.  Read the current diff first: run `git diff --stat HEAD`, then `git diff HEAD`, and `git status --short` for untracked new files, and write the message from that output alone.  Never write it from memory of the session — the working tree may hold changes the session did not make, and changes it made in an earlier turn may already be committed.  The message is for that diff (the uncommitted changes), not for the session's work; an empty diff has nothing to commit and takes no message.  The message describes what the diff changes and why, and nothing else: no test runs, verification commands or their results, WPT counts, or session narration.  Those are evidence for the session, not part of the change, and a recorded run or count goes stale in history.  Operational test: every line must describe something the diff does — if the line would read the same with the change reverted, cut it.  The message carries no `Signed-off-by` line: git inserts that trailer into the commit itself, so a proposed message that includes one commits it twice.  End the message at its last prose line.

# Forbidden commands

- Do not use Git except for reading history.
