# `js_engine` — generic JS engine trait

<https://tc39.es/ecma262/>

Bridges between ECMAScript engines (Boa and V8) and formal-web's
HTML/DOM/WebIDL layers. Content code never depends on backend-specific APIs —
it sees only the generic traits below.

## Architecture

Two categories of abstraction:

1. **Standard** — `JsEngine<T>` and `ExecutionContext<T>` mirror ECMA-262
   abstract operations (§7–§27). `ExecutionContext<T>` is threaded through
   every binding function and domain method as the HTML specification's realm
   execution context.
2. **Engine-specific** — `gc.rs` abstracts GC (`Trace`, `Finalize`,
   `GcRootHandle`, `GcCell`) which has no ECMA-262 equivalent.

### Key traits

| Trait | Role |
|---|---|
| `JsTypes` | Associated types for a backend's value/object/string/realm/etc. |
| `JsEngine<T>` | Factory operations: realm creation, script evaluation, builtin functions |
| `ExecutionContext<T>` | Interface for ECMA-262 operations that reference the surrounding agent's running execution context |
| `JsTypesGcExt` | Cycle-safe reflector link between Rust domain objects and their JS wrappers |

`JsTypesGcExt::create_reflector_with_finalizer` installs a callback that runs
when the engine collects the wrapper.  V8 builds a `v8::Weak` with a
guaranteed finalizer; Boa returns its strong reflector and never invokes the
callback.  The callback runs during collection, so it must not call back into
the engine or touch state an engine operation may be borrowing; it queues the
payload for the next operation to consume.

Values in an execution context's host-defined data store are typed-erased.
`store_host_any` is only for values with no GC edges; values containing JS
handles must go through `gc::store_host_any_traced`, which keeps them in the
backend's reachability graph (Boa stores a `TraceableBox` carrying the
concrete type's trace and finalize functions; a V8 host-data value is a strong
root either way).

### Module layout

| Module | Contents |
|---|---|
| `types` | `JsTypes`, `JsTypesWithRealm` |
| `engine` | `JsEngine`, `ExecutionContext`, `Completion`, `HostHooks` |
| `enums` | `Numeric`, `PreferredType`, `IntegrityLevel`, `PromiseState`, etc. |
| `records` | `IteratorRecord`, `PromiseCapability`, `PromiseResolvers`, `PropertyDescriptor`, `RealmIntrinsics` |
| `gc` | `Trace`, `Finalize`, `GcRootHandle`, `GcCell` (backend-abstracted) |
| `boa/` | Boa backend — see `src/boa/README.md` |
| `v8/` | V8 backend through `rusty_v8` (macOS arm64) — see `src/v8/README.md` |

## Feature flags

| Flag | Engine | Default |
|---|---|---|
| `v8` | V8 150.1.0 through `rusty_v8` (macOS arm64) | **default** |
| `boa` | Boa (git dep) | opt-in |

Exactly one engine feature must be active. The `wasm` feature (the
Wasmtime-based WebAssembly implementation) only applies to the Boa backend
— Boa has no native WebAssembly, while V8 implements WebAssembly
natively.

## Per-engine documentation

- [`src/v8/README.md`](src/v8/README.md) — V8 backend design (cppgc tracing), build commands, WPT results, remaining work
- [`src/boa/README.md`](src/boa/README.md) — Boa backend build commands, WPT results
- [`src/jsc/README.md`](src/jsc/README.md) — notes from the removed JavaScriptCore backend
