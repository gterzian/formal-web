//! <https://w3c.github.io/FileAPI/>

pub(crate) mod blob;
pub(crate) mod blob_url;
pub(crate) mod file;
pub(crate) mod filelist;
pub(crate) mod filereader;

pub(crate) use blob::Blob;
pub(crate) use file::{File, create_file_from_reference};
pub(crate) use filelist::FileList;
pub(crate) use filereader::{FileReader, FileReaderSync};
