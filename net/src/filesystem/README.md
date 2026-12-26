# net/src/filesystem — File System queue

Runs the parallel state of <https://fs.spec.whatwg.org/> on one manager thread
(`manager.rs`), which is the file system queue: requests arrive in the order
the content process sent them and are handled one at a time.  Entries are
addressed by a net-signed locator (kind, root, path) and by a signed file
reference (entry id, version).

The signing key is generated from the OS random generator and written
atomically with owner-only permissions to
`<storage-root>/filesystem/signing-key`; locators and file references are
signed with HMAC-SHA256 under separate labels.  A file reference also covers
the entry's storage key and a random per-run value, and reading it checks that
the entry's storage key equals the caller's storage key and is authorized for
the caller.  Locators persist across restarts; file references do not survive
a net restart.

Each storage key gets a directory under `<storage-root>/filesystem/<hash>`
holding `table.json` (entry ids, web-visible names, kinds, versions and
timestamps) and `files/<entry-id>` for file bytes.  Entry ids are allocated
from a persisted global counter, never reused, and stable across restarts, so
web-visible names live only in the table and two names differing only in case
never share a disk file on a case-insensitive filesystem.  File sizes are
capped until storage quotas exist.

Entry locks are open, taken-shared with a count, or taken-exclusive.
Writable streams keep their buffer in a swap file under
`<storage-root>/filesystem/swap`; writes and truncates update the swap file in
place, and closing syncs and atomically renames the swap file over the entry
and increments its version.  Sync access handles use the same entry bytes
through the entry's exclusive lock and reply over the per-request synchronous
IPC channel; `flush()` calls `sync_all()`.

`get stream` reads the whole byte sequence of the blob in one go and sends it
back as one stream chunk task.  A read of a file entry takes a shared lock on
that entry and holds it until the read finishes, errors, or its environment is
released.  File copies — both writing a referenced `File` into a writable
stream and copying a referenced blob for Indexed Database storage — run off the
queue in bounded chunks while holding shared locks on the source entries.  The
Indexed Database copy is asynchronous: the put request waits in the manager's
pending-copy set until the file system manager reports completion.  Indexed
Database copies are ordered with the content's later file system requests by
the net main loop's sequence barriers.  A `blob:` URL fetch's referenced bytes
are read on a `filesystem-blob-read` worker thread; the net main loop keeps the
fetch pending and routes the reply the worker sends back on the fetch reply
channel.

The user agent sends `ReleaseContentProcess` when a content process exits, so
net releases the locks and jobs of every environment in that process.
`assert_invariants` checks only the entries a request touched and names the
`FileSystem.tla` invariants `LocksMatchHolders`, `LockedEntriesArePresent`,
and `ContentsChangeUnderALock`; closed stream and access records are removed
from the manager maps instead of accumulating.

`FileSystemCopyHandle` is a second handle to the manager's command channel.
The Indexed Database manager uses it to copy the file-referenced parts of a
record before storing the record; in-memory byte-sequence parts move through
untouched, a missing or changed reference turns the put into an
`IdbOperation::Fail` with that error, and a value with no file reference is not
copied or cloned.

## Remaining work

- Storage quotas and eviction are not implemented; file sizes are capped at
  64 MiB.
- Directory iteration snapshots the children when an iterator is first used,
  so entries created later during the same iteration are not visited.
