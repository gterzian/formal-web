//! <https://compression.spec.whatwg.org/>

mod compression_stream;
mod decompression_stream;
mod formats;

pub(crate) use compression_stream::{
    CompressionStream, compress_and_enqueue_a_chunk, compress_flush_and_enqueue,
};
pub(crate) use decompression_stream::{
    DecompressionStream, decompress_and_enqueue_a_chunk, decompress_flush_and_enqueue,
};
pub(crate) use formats::CompressionFormat;
