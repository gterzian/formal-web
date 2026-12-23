# content/src/encoding

Implements the Encoding Standard JavaScript APIs (`TextDecoder`, `TextEncoder`,
`TextDecoderStream`, `TextEncoderStream`) and the label lookup used by them.

The encoding algorithms and lookup tables for the legacy and Unicode codecs are
provided by `encoding_rs`; the domain structs here own the spec-level state
(encoding selection, error mode, BOM filtering, buffering across streaming
calls) and the stream transform algorithms wired through `TransformStream`.

`encoders_and_decoders.rs` implements the spec's process an item algorithm
(`#concept-encoding-process`) and defines the `Handler` trait used by both the
UTF-8 encoder and the `encoding_rs` decoder adapter.  The decoder adapter feeds
`encoding_rs` one I/O-queue item at a time and restores an unconsumed item, so
malformed-sequence errors reach process an item's error-mode handling rather
than using the replacement or fatal decoder API directly from a TextDecoder
algorithm; when `encoding_rs` reports output together with a malformed sequence,
the adapter maps the combined result into one item list.  Add a new codec by
implementing `Handler`, not by calling `encoding_rs` from a decode algorithm.

## Known gaps

- The WPT files that decode documents through `document.characterSet`, XML
  resources, HTML forms, `XMLHttpRequest`, or cross-realm iframes are not in
  the default selection in `tests/wpt/include.ini`; the corresponding browser
  features are not implemented yet.
