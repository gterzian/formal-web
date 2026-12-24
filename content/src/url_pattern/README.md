# content/src/url_pattern

Implements the URL Pattern Standard: the `URLPattern` platform object, the
constructor string and pattern string parsers, `URLPatternInit` processing,
canonicalization, and Web IDL conversions for its dictionaries and union
types.

## Guidance

- Files correspond to the specification's sections: `url_pattern_class.rs` holds the
  class and structs, `high_level_operations.rs` the high-level operations,
  `internals.rs` the internals, `constructor_string_parser.rs` §1.6,
  `tokenizer.rs` / `pattern_parser.rs` / `regular_expression.rs` /
  `pattern_string.rs` the pattern string sections, `canonicalization.rs` §3.1,
  and `url_pattern_init_processing.rs` §3.2. Add a new algorithm to the file
  owning its spec section.
- A `Component` stores its regular expression as source and flags, not as a
  `RegExp` object. `compile a component` still calls `regexp_create` to reject
  invalid patterns with a `TypeError`, and matching creates the `RegExp` in the
  current realm through `ExecutionContext::regexp_create` and executes it with
  `ExecutionContext::regexp_builtin_exec` (the ECMA-262 operations implemented
  in `js_engine`). Never read `RegExp.prototype.exec` as a property: the spec
  requires `RegExpBuiltinExec`, which bypasses page-patched properties.
- `URLPatternInput`, `URLPatternInit`, and `URLPatternOptions` conversions live
  in `content/src/webidl/dictionary.rs`; dictionary members are read and
  written in lexicographical order per Web IDL.

## Known gaps

- `urlpattern.any.js` and `urlpattern.https.any.js` are disabled in
  `tests/wpt/meta/urlpattern/`: the tests load `urlpatterntestdata.json` with
  `fetch()`, which is not exposed on the window global. The fixture data is
  covered by `tests/formal/tests/urlpattern-fixture.html`, which embeds the
  fixture and harness; the constructor and `hasRegExpGroups` tests run in the
  default WPT selection.
