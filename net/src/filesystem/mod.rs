//! File System Standard (<https://fs.spec.whatwg.org/>) and File API
//! (<https://w3c.github.io/FileAPI/>) in the network process.

mod manager;

pub(crate) use manager::{
    BlobFetchRequest, CopyCompletion, FileSystemCopyHandle, FileSystemHandle,
};
