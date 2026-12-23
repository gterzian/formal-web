# content/src/compression

Implements the Compression Standard (`CompressionStream` and
`DecompressionStream`).

`formats.rs` owns the per-format codec state exposed as the spec's opaque
compression context.  `flate2` provides the zlib and raw DEFLATE codecs; gzip
framing (header fields, FHCRC, CRC32/ISIZE trailer, single-member and
trailing-data checks) is parsed in `formats.rs` around a raw DEFLATE stream.
`brotli` provides the brotli codec, with the decoder using strict RFC 7932
mode.  A codec's `decompress` call reports decoded bytes separately from
invalid-data and trailing-data failures: `decompress and enqueue a chunk`
enqueues the decoded bytes before throwing for trailing data (Step 6).

The codec state lives in `Rc<RefCell<..>>` because a platform object clone
shares its transform's context, and the transform algorithms run on clones
captured when the stream is set up.  The gzip header parser asserts its
buffer and state bounds, and the codec loops stop with a failure when a call
makes no progress, so malformed input cannot hang them.  `formats.rs` unit
tests cover gzip header fields and truncations that the WPT suite does not
exercise.

## Known gaps

The WPT compression tests that need browser APIs this build does not expose
are disabled or marked in `tests/wpt/meta/compression/`: `Blob` (the brotli
decompression helper), `fetch()` (media fixtures and the IDL harness),
`crypto.getRandomValues` (the compression detach test), and
`WebAssembly.Memory` (the bad-chunks shared-buffer cases on the Boa build
without the `wasm` feature).
