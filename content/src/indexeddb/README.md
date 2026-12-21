# content/src/indexeddb — Indexed Database API domain layer

Implements the script-handle side of <https://w3c.github.io/IndexedDB/>.
Each spec interface has one module, with shared support in `events`, `key`,
`key_path`, `key_range`, `name_list`, `realm` and `tasks`.  The `indexedDB`
attribute caches one `IDBFactory` platform object per global scope
(`[SameObject]`).  The factory's `objects` enum stores the script objects
captured across an algorithm's event-loop steps, its parallel steps in the net
process, and the queued task that resumes on the event loop; net keys the
matching parallel state by the factory UUID and an id from the content
process's shared counter (so ids stay distinct across realms in the trace).
Finished requests, cursors and transactions are removed from the factory when
their transaction finishes, and an open request is removed after its final
success/error task.  Storage keys come from `content/src/storage/`.

## Adding an operation

- Add the request/operation variant to `ipc_messages::indexeddb` and handle it
  in `net/src/indexeddb/manager.rs`.  Content never opens the SQLite files; it
  serializes values with `structured_serialize_for_storage`, validates the
  script-call steps synchronously, creates its local script object in the
  factory's `objects`, allocates its id from the shared counter, and sends
  an IPC request with the reply target's factory UUID and that local id.  Net
  keys its parallel state by `(factory UUID, local id)` and queues the
  continuation task back with the local id.
- Validate every condition for which the standard requires a synchronous
  throw before sending: deleted object store/index, transaction state and mode,
  key conversion, key path validity, and key-path extraction/injection checks.
  The net process still re-checks data-dependent failures inside a `SAVEPOINT`
  and returns them as request errors (or aborts an upgrade transaction).
- Fire an event and run the algorithm's post-dispatch steps synchronously
  after the dispatch returns (e.g. `finish_request_success_handler` and
  `finish_request_error_handler`).  On return from each event listener
  callback, a microtask checkpoint is performed (HTML "clean up after running
  script" in `dom/dispatch.rs`), and the cleanup Indexed Database transactions
  algorithm runs at that checkpoint (HTML "perform a microtask checkpoint"
  step 5), so handler microtasks still see the transaction active and
  transactions created by a handler are deactivated before the next listener
  runs.  Content sends `TransactionCommitted` after step 2.5.2 sets the
  transaction's state to finished and before firing the `complete` event, so
  net sees the old transaction as finished while a `complete` handler can
  create a new transaction on the same connection.
- Names are `IdbName` (UTF-16 code units), never Rust `String`: DOMString
  conversion is lossy for lone surrogates, which the standard treats as
  distinct names.
- Events are propagated along the standard's `get the parent` chain: request
  events pass through the transaction to the database, transaction events
  through the database.  Dispatch through
  `dispatch_event_at_target_with_parents`.

## Stubs and remaining work

- Key paths are evaluated over the structured-serialized value, so
  Blob/File type-specific properties (`size`, `type`, `name`, `lastModified`)
  are not visible; content does not implement `Blob`/`File` yet.
- Key paths are stored as `IdbKeyPath::String`/`Array` of Rust `String`, so a
  lone surrogate in a `keyPath` is not preserved (object store and index names
  use `IdbName` UTF-16 code units).
