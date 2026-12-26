# content/src/fileapi — File API

Implements <https://w3c.github.io/FileAPI/>.  A `Blob` is a list of parts:
memory byte ranges live in content, while `FileReference` parts name a
signed version of a file entry whose bytes stay in net.  `slice()` splits the
part list without reading bytes, so slicing a `File` from `getFile()` keeps
the reference and its snapshot version.  Reading a reference in net fails
with `NotReadableError` when the entry is gone or its version changed.

`Blob.stream()` creates a byte `ReadableStream`; memory-only blobs enqueue
their bytes locally, while referenced blobs register the stream id in
`filesystem/realm.rs` and net delivers chunks as `FileSystemTask::StreamChunk`
tasks, one bounded chunk per pull.  Net holds a shared lock on each file entry
the stream reads until the stream ends, errors, is cancelled, or its
environment is released.  `text()`/`arrayBuffer()`/`bytes()` and
`FileReader` go through the same get stream path and collect its chunks;
`FileReaderSync` uses the synchronous request channel because its caller is
blocked on a dedicated worker thread.  Blob and File serialization carries
memory parts as bytes and referenced parts as signed references; Indexed
Database's put copies each referenced range through net's file system manager
so the stored value survives later changes to the file.

`URL.createObjectURL` stores the blob in the realm's blob URL store and
returns `blob:<origin>/<uuid>`; the content fetch path resolves such URLs
(memory blobs directly, referenced blobs through net's asynchronous blob
fetch, which content awaits without blocking), and `revokeObjectURL` removes
the entry.  Worker constructors hand a referenced blob script to the worker
agent, which reads it through the same net fetch.

## Remaining work

- The blob URL store lives on each realm's `GlobalScope`, not in a
  user-agent-wide store, so revoking a URL from another realm does not remove
  the creator's entry.
- `FileList` has no producer: `HTMLInputElement.files` is not implemented.
- `textStream()` pipes through `TextDecoderStream` but the decoder's
  constructor options are not verified by any test.
