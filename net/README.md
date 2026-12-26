# net crate

The `net` crate owns the `formal-web-net` entrypoint: it launches the dedicated
net process, performs typed IPC bootstrap, and executes file and HTTP fetch
requests on behalf of the user-agent fetch worker.  HTTP cache logic belongs
here when the Fetch spec reaches that layer.

## Modular network backends

Network work is hidden behind the `NetworkBackend` trait
(`net/src/backend/`), whose single method, `http_network_or_cache_fetch`,
maps coarsely to the fetch spec's
[HTTP-network-or-cache fetch](https://fetch.spec.whatwg.org/#http-network-or-cache-fetch).
Each build feature provides one concrete backend:

| Feature | Backend | Notes |
|---|---|---|
| `url_session` | `UrlSessionBackend` (`backend/url_session.rs`) | Apple URLSession, macOS/iOS only; wins over `tokio` when both are enabled |
| `tokio` | `TokioBackend` (`backend/tokio.rs`) | reqwest blocking client |

On Apple platforms the URLSession backend is the default: `build.rs` emits
the `url_session_default` cfg when no backend feature is enabled, so a
plain `cargo build` compiles no reqwest/tokio stack there. On non-Apple
platforms the tokio backend is the only option and is always compiled. The
tokio backend on Apple is opt-in via `--features tokio` (the URLSession
feature flag itself is a marker — the `url_session_sys` crate is always
compiled on Apple).

The root build prebuilds `formal-web-net` with the platform default backend
(see `build.rs`).

## File System storage

The file system queue runs in `net/src/filesystem/` on its own manager thread.
Its on-disk layout, signed locators, lock invariants and asynchronous Indexed
Database copy path are documented in `net/src/filesystem/README.md`.

### Session partitioning by event loop

Each backend keeps one session per
[network partition key](https://fetch.spec.whatwg.org/#network-partition-key),
which is modelled as the event loop id that travels on every fetch message:
the tokio backend stores one reqwest client per key, the URLSession backend
stores one session (with no shared cache) per key. Sessions are created on
first use and reused.

### Response routing lives in the main loop

The backends deliver fetch outcomes on a plain crossbeam reply channel: each
`http_network_or_cache_fetch` call takes a clone of the process-wide
`FetchReplySender` (`backend/mod.rs`) and sends `(request_id, result)` on it.
The main loop (`main.rs`) stores the `reply_to` recipient of every in-flight
request in a pending map, `select!`s over the request receiver and the reply
receiver, and routes each delivered outcome to its recipient: the one-off
content command channel embedded in `ResponseRecipient::ContentProcess`, or
the persistent net→UA channel — the sender end of the net process's own
bootstrap connection — for `ResponseRecipient::UserAgent`. Because routing
lives in the main loop, a backend may deliver a reply at any time after its
fetch method returns: the tokio backend sends it before returning, the
URLSession backend sends it from the data task's completion handler (a
background queue).

## url_session_sys

`net/url_session_sys` is the Apple URLSession client: a safe Rust API (one
session with no shared cache, fetch completions delivered on a background
queue) over a private Objective-C FFI layer. The raw FFI declarations
(`src/ffi.rs`) and the C/ObjC wrapper (`src/url_session_wrapper.m`, compiled
via `cc`, exposing the small C API `fw_url_session_create/fetch/release`)
are crate-private; the public surface — `UrlSession::new`, `UrlSession::fetch`,
and the `FetchResponse` type — is safe. Apple targets only.

## Indexed Database storage

All Indexed Database operations run in the net process
(`net/src/indexeddb/`): the parallel state of
<https://w3c.github.io/IndexedDB/> and the SQLite database files.  The content
process sends requests over the net extension channel and receives database
tasks through its command channel; it never opens a database file.

The net main loop forwards Indexed Database messages to a dedicated manager
thread (`IndexedDbHandle`), which owns the parallel state and never blocks: it
runs the spec algorithms, sends tasks to content, and dispatches blocking
SQLite work to a worker pool (`pool.rs`, `operations.rs`).  Parallel state is
keyed by `IdbStateId` — the content factory's UUID plus an id from the content
process's shared counter — so two realms' open requests, requests, connections
and transactions never collide.  Finished open requests, connections,
transactions and requests are removed from the manager's maps, and connections
of a destroyed document or exited content process are force-closed so their
transactions roll back and the connections can unblock later versionchange or
delete requests.  Worker threads run
one database job at a time and send job completions back to the manager, which
advances its state machine when they arrive.  Transactions on different databases
can execute in parallel; overlapping read-only transactions run concurrently,
while request dispatch and commit completion across overlapping transactions
follow creation order so their events keep that order.

Storage uses `rusqlite` linked against the system SQLite (the default
`libsqlite3-sys` pkg-config build, not the bundled feature).  The schema, key
encoding and database operations follow the SQLite storage design: one SQLite
file per `(storage key, database name)`, ordered key BLOBs, JSON key-path text,
and WAL mode.

The root directory comes from `EmbedderConfig::storage_directory`, passed to
the net process as `--storage-dir`.  `EmbedderConfig::default()` sets the
user's application-data directory for formal-web (`~/Library/Application
Support/formal-web/indexeddb` on macOS, `$LOCALAPPDATA/formal-web/indexeddb`
on Windows, and `$XDG_DATA_HOME/formal-web/indexeddb` or
`~/.local/share/formal-web/indexeddb` elsewhere); `FORMAL_WEB_STORAGE_DIR`
overrides it.  When it is not set the net process uses
`$TMPDIR/formal-web-indexeddb-<pid>`.  Database and storage-key directory names
are hashed with UUIDv5 so arbitrary UTF-16 names stay within filesystem name
limits.
