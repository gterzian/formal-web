# content/src/storage

Implements the storage key algorithms of <https://storage.spec.whatwg.org/>.
Storage keys are the partition identity used by Indexed Database and future
storage endpoints.

## Known discrepancy

The opaque origin of a `file:` document and of its `about:srcdoc` children is
assigned a storage key so local verification pages can use IndexedDB. Other
opaque origins return failure from `obtain a storage key`.
