# content/src/storage

Implements the storage key algorithms of <https://storage.spec.whatwg.org/>.
Storage keys are the partition identity used by Indexed Database and future
storage endpoints.

## Known discrepancy

The opaque origin of a non-sandboxed `file:` document and of its `about:srcdoc`
children is assigned a stable storage key derived from the file URL so local
verification pages can use IndexedDB and persist across loads. For a sandboxed
`file:` document and every other opaque origin, `obtain a storage key` returns
failure.
