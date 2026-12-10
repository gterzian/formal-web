# content/src/wasm — WebAssembly JS API

Implements the [`WebAssembly`](https://www.w3.org/TR/wasm-js-api/) namespace
exposed to web content.  Uses the `wasmtime` crate (crates.io) as the
underlying WebAssembly engine.  Only compiled on the Boa backend behind the
`wasm` feature (V8 implements WebAssembly natively).

## Module layout

`namespace.rs` carries the spec-mapped `WebAssembly` namespace algorithms
(`validate`, `compile`, `instantiate` and its named sub-algorithms),
`conversions.rs` the Core Embedding value-type conversions, and `worker.rs`
the background compilation worker (`WasmWorker`), fed by
`ContentProcess::handle_command` draining pending requests between commands.

## Domain vs binding separation

The **domain layer** (`content/src/wasm/`) implements the spec algorithms.
The **bindings layer** (`content/src/js/bindings/wasm/`) is the thin
outermost wrapper — it extracts JS arguments, calls the domain function, and
transforms the return value into `JsResult<JsValue>`.  Domain functions
receive clean Rust types, never raw `JsValue`; the domain file may create
promises and return their JS value where the algorithm calls for it.

**Do not put `WebIdlInterface` implementations, `JsObject` construction,
or `WebIdlNamespace` impls in `content/src/wasm/`.**  Those belong in
`content/src/js/bindings/wasm/` (interfaces and error types in
`interfaces.rs`, the `WasmNamespace` and thin binding functions in
`mod.rs`), which registers them through the Web IDL infra
(`register_namespace_spec`, `register_interface_spec`, `legacy_namespace()`)
rather than calling the engine directly.

## Current status

The `wasm` tests are covered by `tests/formal/tests/wasm-compile-instantiate.html`
(requires the `wasm` feature; enabled by uncommenting its entry in
`tests/formal/include.ini`).  `namespace.rs` receives already-converted Rust
types (`Vec<u8>` for buffer sources, `&WasmModule` for module objects) and
orchestrates the async flow: create promises via
`crate::webidl::a_new_promise`, push pending requests onto `GlobalScope`, and
return the JS promise.

### Scaffolded but not wired

The following Rust data types are defined in `types.rs` with `JsData`
implementations but have no JS-visible constructors or methods yet:

- `WasmInstance` — for `WebAssembly.Instance`
- `WasmMemory` — for `WebAssembly.Memory`
- `WasmTable` — for `WebAssembly.Table`
- `WasmGlobal` — for `WebAssembly.Global`
- `WasmTag` — for `WebAssembly.Tag`

### Not yet implemented

- **`WebAssembly.instantiate(moduleObject, importObject)`** — the
  module-object overload that instantiates a compiled module with
  imports.
- **`WebAssembly.instantiate(bytes, importObject)`** — the bytes
  overload currently follows the same compile-only path as `compile()`.
  Full instantiation requires import resolution, host function wrapping,
  and exports object construction.
- **`WebAssembly.Module.imports(moduleObject)`** — returns import
  descriptors.
- **`WebAssembly.Module.customSections(moduleObject, sectionName)`** —
  returns custom-section ArrayBuffers.
- **`WebAssembly.Instance`** — the `exports` readonly attribute and
  constructor.
- **`WebAssembly.Memory`** — constructor, `buffer` getter (needs
  ["identified with"](https://www.w3.org/TR/wasm-js-api/#identified-with)
  `ArrayBuffer` DataBlock binding), `grow` method.
- **`WebAssembly.Table`** — constructor, `get`/`set`/`grow`/`length`.
- **`WebAssembly.Global`** — constructor, `value` getter/setter,
  `valueOf`.
- **`WebAssembly.Tag`** — constructor (exception tag).
- **Exported Functions** — calling wasm functions from JS via
  `WebAssembly.Instance.exports`.
- **Host Functions** — providing JS functions as wasm imports.
- **`WebAssembly` JSTag** — the `JSTag` readonly attribute.
