# content/src/url

Implements the URL Standard: URL records, the basic URL parser state machine,
host parsing (IPv4, IPv6, IDNA through `idna`), percent-encoding, the
`application/x-www-form-urlencoded` parser and serializer, and the `URL` and
`URLSearchParams` platform objects with their Web IDL bindings.  It also
implements the URL Pattern Standard: `URLPattern`, its constructor-string and
pattern-string parsers, `URLPatternInit` processing, and canonicalization.

## Guidance

- New URL-consuming code inside content uses this module (`UrlRecord`,
  `basic_url_parser`, `api_url_parser`) rather than the external `url` crate.
  Existing HTML call sites still import the external crate as `url_crate`.
- The URL object and its `URLSearchParams` query object share one
  `Rc<RefCell<UrlState>>`, so `href`/`search` setters and `searchParams`
  mutations update the same record and list. Never call an
  `ExecutionContext` method while a `RefCell` borrow of that state is live.
- Pair iteration methods (`entries`, `keys`, `values`, `forEach`,
  `%Symbol.iterator%`) come from `webidl::iterable`; every realm that
  registers `URLSearchParams` must call `define_pair_iteration_methods` after
  registration (see `build_context.rs`).
- IDNA goes through `host::domain_parser`: ASCII domains are lowercased
  directly as the spec requires; non-ASCII domains go through ToASCII. Keep
  the forbidden-domain-code-point check after ToASCII.
- `URLPattern` components keep their compiled regular expression as source and
  flags and construct the `RegExp` through the execution context when matching,
  so the domain struct holds no JS object besides its reflector. Compilation
  still constructs the `RegExp` once to reject invalid patterns with a
  `TypeError`.

## Known gaps

- Public suffix and registrable domain are not implemented, and domain to
  Unicode is not exposed.
- Blob URL entries are not modeled; a `blob:` URL's origin is computed by
  re-parsing its path URL.
- The parser's encoding parameter is always UTF-8; legacy document encodings
  are not wired into URL parsing.
- Existing HTML code (anchors, location, navigation) still parses URLs through
  the external `url` crate; migrating those call sites to this module is
  remaining work.
