# net/src/filesystem — File System queue

Runs the parallel state of <https://fs.spec.whatwg.org/> on one manager thread
(`manager.rs`), which is the file system queue: requests arrive in the order
the content process sent them and are handled one at a time.  Entries are
addressed by a net-signed locator (kind, root, path) and by a signed file
reference (entry id, version).  The signing key is generated once and stored
at `<storage-root>/filesystem/signing-key`, so handles persisted in Indexed
Database remain valid across restarts; locators themselves are never stored by
net.

Each storage key gets a directory under `<storage-root>/filesystem/<hash>`,
with a lazily scanned in-memory entry table (ids never reused) and lock state:
open, taken-shared with a count, or taken-exclusive.  Writable streams keep
their buffer in a swap file under `<storage-root>/filesystem/swap`; writes and
truncates update the swap file in place, and closing renames the swap file over
the entry atomically and increments its version.  Sync access handles use the
same entry bytes through the entry's exclusive lock and reply over the
per-request synchronous IPC channel.

Every state change ends with `assert_invariants`, which enforces the
`FileSystem.tla` invariants `LocksMatchHolders`, `LockedEntriesArePresent`,
and `ContentsChangeUnderALock`; a violation panics in release builds too.

`FileSystemCopyHandle` is a second handle to the manager's command channel.
The Indexed Database manager uses it to copy blobs and files referenced by a
record on the file system queue before storing the record; a missing or
changed reference turns the put into an `IdbOperation::Fail` with that error.

## Remaining work

- A storage scan loads existing files with version 1 instead of a persisted
  version, so file references stored outside the process lifetime see a
  changed version after a restart.
- Copying a large referenced blob holds the manager thread for the whole
  copy, and `GetStream` reads the whole blob into memory before chunking it;
  the design document's open question about chunked copies is not resolved.
- A content process crash is not observed by net, so its locks remain until
  the net process exits; net releases an environment's locks only when
  content sends `ReleaseEnvironment`.
- Entry name lookup and child enumeration scan the whole entry table
  (`child_named`, `children_of`), so those operations are O(number of entries).
- Each `GetStream` request spawns a detached reader thread with no bound.
