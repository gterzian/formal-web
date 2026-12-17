# content/src/indexeddb — Indexed Database API domain layer

Implements the script-handle side of <https://w3c.github.io/IndexedDB/>.
Each spec interface has one module, with shared support in `events`, `key`,
`key_path`, `key_range`, `name_list`, `realm` and `tasks`.  The `indexedDB`
attribute caches one `IDBFactory` platform object per global scope
(`[SameObject]`).  The factory's `objects` enum holds the script objects
captured across an algorithm's event-loop steps, its parallel steps in the net
process, and the queued task that resumes on the event loop; the factory UUID
and an id from the content process's shared counter (so ids stay distinct
across realms in the trace) scope the matching parallel state in net.  Finished
requests, cursors and transactions are removed from the factory when their
transaction finishes, and an open request is removed after its final
success/error task.  Storage keys come from `content/src/storage/`.

## Adding an operation

- Add the request/operation variant to `ipc_messages::indexeddb` and handle it
  in `net/src/indexeddb/manager.rs`.  Content never opens the SQLite files; it
  serializes values with `structured_serialize_for_storage`, validates the
  script-call steps synchronously, creates its local script object in the
  factory's `objects`, allocates its id from the shared counter, and sends
  an IPC request carrying the reply target's factory UUID and that local id.  Net keys its parallel state by `(factory UUID, local id)` and queues the
  continuation task back with the local id.
- Validate everything the standard throws synchronously before sending:
  deleted object store/index, transaction state and mode, key conversion, key
  path validity, and key-path extraction/injection checks.  The net process
  still re-checks data-dependent failures inside a `SAVEPOINT` and returns them
  as request errors (or aborts an upgrade transaction).
- Fire an event and run the algorithm's post-dispatch steps synchronously
  after the dispatch returns (e.g. `finish_request_success_handler` and
  `finish_request_error_handler`).  Each event listener callback performs a
  microtask checkpoint on return (HTML "clean up after running script" in
  `dom/dispatch.rs`), and that checkpoint runs cleanup Indexed Database
  transactions (HTML "perform a microtask checkpoint" step 5), so handler
  microtasks still see the transaction active and transactions created by a
  handler are deactivated before the next listener runs.  When a transaction's
  complete event has been dispatched, content sends `TransactionCommitted` to
  net so the parallel side marks it committed and can release the next
  connection-queue request.
- Names are `IdbName` (UTF-16 code units), never Rust `String`: DOMString
  conversion is lossy for lone surrogates, which the standard treats as
  distinct names.
- Events propagate along the standard's `get the parent` chain: request events
  pass through the transaction to the database, transaction events through the
  database.  Dispatch through `dispatch_event_at_target_with_parents`.

## Stubs and remaining work

- Dedicated worker realms register the IDB interfaces and expose `indexedDB`,
  but have no `DocumentId`/content command sender wired into `RealmIdbInfo`, so
  operations throw `UnknownError`.  Workers need their own net reply channel and
  worker event-loop task dispatch.
- Key-path evaluation is over the structured-serialized value, so a key path
  cannot see Blob/File type-specific properties (`size`, `type`, `name`,
  `lastModified`); content does not implement `Blob`/`File` yet.
- `IDBGetAllOptions`'s `count` and `direction` members are ignored: only the
  key-range query form and the separate `count` argument are implemented
  (`create_a_request_to_retrieve_multiple_items`).
- Key paths are stored as `IdbKeyPath::String`/`Array` of Rust `String`, so a
  lone surrogate in a `keyPath` is not preserved (object store and index names
  use `IdbName` UTF-16 code units).
