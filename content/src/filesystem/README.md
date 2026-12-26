# content/src/filesystem — File System Standard

Implements the script-handle side of <https://fs.spec.whatwg.org/>.  Handles
hold a net-signed locator (kind, root and path); `kind` and `name` are read
from it, and every request sends the signed copy back to net, which verifies
the signature before locating the entry.  Net-issued stream ids and access
handle ids are owned per environment (event loop); a request that names an id
the sender does not own is rejected.

`realm.rs` keeps per-realm pendings keyed by a call id: promise resolvers,
Blob byte streams, and FileReader reads.  A `Command::FileSystemTask` queues
one `Task::RunFileSystem`; net never settles a promise except through that
task.  A `StreamChunk` task delivers the whole byte sequence for a Blob stream
or FileReader read and is removed when it arrives.  While net reads a file
entry it holds a shared lock on that entry until the read finishes or the
environment is released.

`FileSystemWritableFileStream` is a `WritableStream` platform object with this
interface's prototype and native streams sink algorithms
(`WriteAlgorithm::FileSystemWritable` and friends); its `write`/`seek`/
`truncate` methods go through a writer as the standard requires, and all
stream state lives in the Streams implementation.  Trace tokens for written
bytes are computed only when a trace sender is installed.

Each realm gets a file system environment id distinct from its event loop id,
so destroying one document releases only that document's locks.  Locks are
released when the writable stream closes, aborts or fails, when an access
handle closes, and on document destroy or worker exit: content sends
`ReleaseEnvironment` with that environment id; the user agent sends
`ReleaseContentProcess` to net when a content process exits.  Net's
per-request assertions name the `FileSystem.tla` invariants
(`LocksMatchHolders`, `LockedEntriesArePresent`,
`ContentsChangeUnderALock`).

## Remaining work

- Directory iteration order is sorted by name rather than filesystem order;
  the standard leaves the order implementation-defined.
