//! <https://encoding.spec.whatwg.org/>

pub(crate) mod encoders_and_decoders;
pub(crate) mod encodings;
pub(crate) mod text_decoder;
pub(crate) mod text_encoder;

pub(crate) use encodings::Encoding;
pub(crate) use text_decoder::{
    TextDecodeOptions, TextDecoder, TextDecoderOptions, TextDecoderStream,
};
pub(crate) use text_encoder::{TextEncoder, TextEncoderStream};
