pub(crate) mod compression;
pub(crate) mod dom;
pub(crate) mod encoding;
pub(crate) mod fileapi;
pub(crate) mod filelist;
pub(crate) mod filesystem;
pub(crate) mod html;
pub(crate) mod indexeddb;
pub(crate) mod initialization;
pub(crate) mod response;
pub(crate) mod storage;
pub(crate) mod streams;
pub(crate) mod testutils;
pub(crate) mod ui_events;
pub(crate) mod url;
pub(crate) mod url_pattern;
#[cfg(all(boa_backend, feature = "wasm"))]
pub(crate) mod wasm;

pub(crate) use dom::install_document_property;
#[cfg(all(boa_backend, feature = "wasm"))]
pub(crate) use wasm::install_wasm_namespace;
