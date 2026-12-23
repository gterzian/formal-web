# content/src/encoding

Implements the Encoding Standard JavaScript APIs (`TextDecoder`, `TextEncoder`,
`TextDecoderStream`, `TextEncoderStream`) and the label lookup used by them.

The encoding algorithms and lookup tables for the legacy and Unicode codecs are
provided by `encoding_rs`; the domain structs here own the spec-level state
(encoding selection, error mode, BOM filtering, buffering across streaming
calls) and the stream transform algorithms wired through `TransformStream`.

## Known gaps

- The WPT files that decode documents through `document.characterSet`, XML
  resources, HTML forms, `XMLHttpRequest`, or cross-realm iframes are not in
  the default selection in `tests/wpt/include.ini`; the corresponding browser
  features are not implemented yet.
