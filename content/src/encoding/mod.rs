//! <https://encoding.spec.whatwg.org/>

pub(crate) mod encoders_and_decoders;
pub(crate) mod encodings;
pub(crate) mod text_decoder;
pub(crate) mod text_encoder;

pub(crate) use encoders_and_decoders::{
    encode_or_fail, get_an_encoder, utf8_decode_without_bom, utf8_encode,
};
pub(crate) use encodings::{Encoding, get_an_output_encoding};
pub(crate) use text_decoder::{
    TextDecodeOptions, TextDecoder, TextDecoderOptions, TextDecoderStream,
};
pub(crate) use text_encoder::{TextEncoder, TextEncoderStream};
