# content/src/indexeddb — Indexed Database API domain layer

Implements the script-handle side of <https://w3c.github.io/IndexedDB/>.
Script objects live in the content process; the parallel state (open requests,
connection queues, connections, transactions, requests, databases) and every
database operation live in the net process (`net/src/indexeddb/`).  The wire
messages and tasks are in `ipc_messages/src/indexeddb.rs`.

## Adding an operation

- Add the request/operation variant to `ipc_messages::indexeddb` and handle it
  in `net/src/indexeddb/manager.rs`.  Content never opens the SQLite files; it
  serializes values with `structured_serialize_for_storage`, validates the
  script-call steps synchronously, and sends an IPC request.
- Validate everything the standard throws synchronously before sending:
  deleted object store/index, transaction state and mode, key conversion, key
  path validity, and key-path extraction/injection checks.  The net process
  still re-checks data-dependent failures inside a `SAVEPOINT` and returns them
  as request errors (or aborts an upgrade transaction).
- Schedule the post-event steps from `HandlerCompletion`, not inside the event
  dispatch: the transaction stays active through the microtask checkpoint (the
  `finish_indexed_db_event_handler` call in the content event loop), then
  deactivates, aborts, or commits.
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
- A `file:` document is allowed to give an opaque origin its own storage key so
  local verification pages can use IndexedDB; other opaque origins throw
  `SecurityError`.
