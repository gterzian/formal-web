# JavaScriptCore backend — not viable

The JavaScriptCore backend (`feature = "jsc"`) is not part of the tree.  This
note records why, and which approaches were tried and ruled out, so the
investigation is not repeated.

## Verdict

The system JavaScriptCore, driven through its public C API (plus a small
Objective-C shim exposing `JSManagedValue`), cannot back a web engine.  Two
properties of the public API cannot be reconciled with the HTML/ECMA-262
execution model:

1. **Microtasks.**  JSC drains its microtask queue only when control returns
   from the outermost C API call.  Web-platform algorithms run inside a JS call
   (streams, promise reactions), where `.then()` handlers therefore do not run.
   No public C API forces a drain.
2. **GC.**  Values held only by Rust are invisible to JSC's GC.  The public
   managed-reference mechanism (`JSManagedValue` + `addManagedReference:`) can
   root them, but the registrations corrupt the heap during `JSGarbageCollect`
   (SIGSEGV in a later `JSEvaluateScript`), and a correct Rust↔JS cycle
   collector is out of reach.

The backend reached a useful WPT subset (DOM tests, the readable/transform/
writable stream suites, most of `streams/piping`) but never made the piping
suite and `gc-protection` reliable.  V8 (default) and Boa are the supported
engines.

## Public-API walls

- **Immutable global `[[Prototype]]`.**  Assigning it through `set_prototype`
  fails; copying `Window`/`EventTarget` members onto the global object made the
  methods work but left `instanceof Window` false.
- **No forced microtask drain.**  `CFRunLoopRunInMode` does not drain the queue
  either; drainage is tied to returning from the outermost C API call.
- **No `queueMicrotask`** in the system JSC.
- **One `JSGlobalContextRef` per realm; a shared context breaks evaluation.**
  `JSEvaluateScript` resolves globals against the context's global object, not a
  child realm's global, so child-realm scripts lose `window`.  `window.open`
  windows therefore live in a separate JSC heap, and `WindowProxy` could not
  read the backing window.
- **Symbol property keys** silently no-op through the string-based property API;
  the `...ForKey` APIs (macOS 10.15+) are required for `@@asyncIterator` and the
  like.
- **Setting a property from inside a C callback crashes JSC.**  A durable crash
  class, not a caller bug.
- **`JSObjectSetPrototype` crashes on objects that have a `callAsConstructor`
  callback** (macOS 26).
- **`to_object` must go through `JSValueToObject`**; a raw primitive cell
  crashes the property APIs.
- **Wasm background compilation** needs the creating thread's run loop pumped,
  so compile/instantiate timed out.

## GC integration: what was tried

`GcCell<T>` on JSC was `Rc<RefCell<T>>`, invisible to JSC's GC, so a JS value
in a cell was not kept alive.  Three designs were built: per-value protect
wrappers anchored on the realm, a unified `GcCell` with managed edges, and
per-object owners exported on each reflector.  Established facts:

- The owner of a managed reference must be an Objective-C object **exported to
  JS** (a `JSAPIWrapperObject`); the `JSContext` wrapper as owner does not
  protect.
- `removeManagedReference` only takes effect under the **synchronous**
  collector (`JSSynchronousGarbageCollectForDebugging` plus a brief run-loop
  pump); plain `JSGarbageCollect` reclaims nothing on its own.
- **`JSGarbageCollect` corrupts the heap while VM managed references exist**
  (`formal/gc-protection.html` SIGSEGVs inside
  `JSC::ProgramExecutable::initializeGlobalProperties` on the first
  `JSEvaluateScript` after `TestUtils.gc()`).  `JSValueProtect` as a substitute
  crashed too (its unprotect runs during GC finalization).
- The unified managed edges and the per-object owner export each crashed the GC
  on their own during the streams suite.
- **Cross-language cycles were never collectable.**  A realm-lifetime
  `protected_objects` root pinned every platform wrapper, so
  `wrapper → platform data → … → wrapper` was never freed.
- JSC conservatively scans the stack, so collection-after-release is not
  observable from Rust tests.

## Microtasks: what was tried

Rust-side "queue a microtask" jobs were moved into JSC's own microtask queue
(a `JOB_CLASS` function object carrying the job as private data, queued with
`Promise.resolve(undefined).then(jobFn)`).  Depth-0 enqueues had to be deferred
(`pending_jobs`, flushed with `eval_script_raw("void 0")`), because queueing a
microtask at depth 0 is itself an outermost call and drains on return.  Because
`promise_state` could not observe chained promises inside nested calls,
`perform_promise_then` and `new_promise_capability` recorded settlements on the
Rust side; an eval-based `promise_state` fallback re-entered itself and needed
a re-entrancy guard.

**Never solved.**  The pipe state machine completed correctly, but the JS-level
promise/timer machinery stalled, and engine-created function objects were
collected while still referenced.  The principled fix — hold the JSLock across
whole content-command handling so microtasks drain only at the explicit
checkpoint — is not implementable through the public C API.

## Other dead ends

- **`new_shared_realm()` + shared context:** a child realm's `realm_global` is a
  plain object, so child-realm scripts lose `window`.
- **`JSValueProtect`/`JSValueUnprotect` as a managed-reference substitute:**
  crashes, and leaves values uncollected after unprotect.
- **Lock-holder hack:** wrapping each queued Rust job in a no-op builtin call to
  hold the JSLock fixed ordering but was superseded by the microtask redesign;
  the cached lock-holder object was not rooted and crashed.
- **Spec-deferred pull erroring** (error the stream only on pullPromise
  rejection, per spec) fixed JSC but broke Boa's `tee.any.js`, so synchronous
  erroring plus chunk-delivery reordering was kept; the difference is not a JSC
  option.
- **Disabling generational/concurrent GC, the JIT, `JSC_verifyGC`; clearing
  `CURRENT_ENGINE` around `JSGarbageCollect`:** no effect on the
  corruption/crashes.
- **Clobbering Rust locals before `gc()`** to observe release: the pointer
  survives in registers/spill slots.
- **Non-enumerable `formalWebGcAnchor`** through the C API: crashes from within
  a callback.
- **`std::backtrace` in a SIGSEGV handler:** cannot unwind the signal frame;
  `backtrace_symbols_fd` works.
- **Diagnostics:** the content process generated no crash reports on the
  development machine and lldb was unavailable, so no backtraces were captured
  for the post-change crashes; the exact JSC-internal crash mechanism was never
  identified.
