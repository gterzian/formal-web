//! <https://encoding.spec.whatwg.org/#encoders-and-decoders>

use std::collections::VecDeque;

use encoding_rs::{Decoder, DecoderResult, EncoderResult};

use crate::encoding::encodings::Encoding;

/// <https://encoding.spec.whatwg.org/#error-mode>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorMode {
    Replacement,
    Fatal,
    Html,
}

pub(crate) enum HandlerResult<T> {
    Finished,
    Items(Vec<T>),
    Error(Option<u32>),
    Continue,
}

pub(crate) struct HandlerOutcome<T> {
    pub(crate) result: HandlerResult<T>,
    pub(crate) restore_item: bool,
}

/// <https://encoding.spec.whatwg.org/#handler>
pub(crate) trait Handler {
    type Output: Copy + Into<u32>;

    const IS_ENCODER: bool;

    fn handle(&mut self, item: Option<u32>) -> HandlerOutcome<Self::Output>;

    fn replacement_item() -> Self::Output;

    fn from_byte(byte: u8) -> Self::Output;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessResult {
    Continue,
    Finished,
    Error(Option<u32>),
}

/// <https://encoding.spec.whatwg.org/#concept-encoding-process>
pub(crate) fn process_an_item<H: Handler>(
    item: Option<u32>,
    encoder_decoder: &mut H,
    input: &mut VecDeque<Option<u32>>,
    output: &mut Vec<H::Output>,
    mode: ErrorMode,
) -> ProcessResult {
    // Step 1: Assert: encoderDecoder is not an encoder instance or mode is not "replacement".
    assert!(
        !H::IS_ENCODER || mode != ErrorMode::Replacement,
        "an encoder must not use replacement error mode"
    );
    // Step 2: Assert: encoderDecoder is not a decoder instance or mode is not "html".
    assert!(
        H::IS_ENCODER || mode != ErrorMode::Html,
        "a decoder must not use html error mode"
    );
    // Step 3: Assert: encoderDecoder is not an encoder instance or item is not a surrogate.
    assert!(
        !H::IS_ENCODER || item.is_none_or(|code_point| !(0xD800..=0xDFFF).contains(&code_point)),
        "an encoder item must not be a surrogate"
    );
    // Step 4: Let result be the result of running encoderDecoder’s handler on input and item.
    // Note: The handler adapters consume only the current item and report
    // whether the item must be restored to the input queue before Step 5.
    let outcome = encoder_decoder.handle(item);
    if outcome.restore_item
        && let Some(item) = item
    {
        input.push_front(Some(item));
    }
    match outcome.result {
        // Step 5: If result is finished:
        HandlerResult::Finished => {
            // Step 5.1: Push end-of-queue to output.
            // Note: The output queue is a Vec whose end is the end-of-queue
            // position; no separate end-of-queue item is stored.
            // Step 5.2: Return result.
            return ProcessResult::Finished;
        }
        // Step 6: Otherwise, if result is one or more items:
        HandlerResult::Items(items) => {
            // Step 6.1: Assert: encoderDecoder is not a decoder instance or result does not contain any surrogates.
            // Note: Decoder items are stored as UTF-16 code units, so a scalar
            // value above U+FFFF is a surrogate pair; this asserts there is no
            // unpaired surrogate in the result.
            if !H::IS_ENCODER {
                let mut high_surrogate = false;
                for output_item in &items {
                    let value: u32 = (*output_item).into();
                    if high_surrogate {
                        assert!(
                            (0xDC00..=0xDFFF).contains(&value),
                            "a high surrogate must be followed by a low surrogate"
                        );
                        high_surrogate = false;
                    } else if (0xD800..=0xDBFF).contains(&value) {
                        high_surrogate = true;
                    } else {
                        assert!(
                            !(0xDC00..=0xDFFF).contains(&value),
                            "decoder items must not contain an unpaired low surrogate"
                        );
                    }
                }
                assert!(
                    !high_surrogate,
                    "decoder items must not contain an unpaired high surrogate"
                );
            }
            // Step 6.2: Push result to output.
            output.extend(items);
        }
        // Step 7: Otherwise, if result is an error, switch on mode and run the associated steps:
        HandlerResult::Error(code_point) => match mode {
            // "replacement": Push U+FFFD (�) to output.
            ErrorMode::Replacement => output.push(H::replacement_item()),
            // "html": Push 0x26 (&), 0x23 (#), followed by the shortest sequence of 0x30 (0) to 0x39 (9), inclusive, representing result’s code point’s value in base ten, followed by 0x3B (;) to output.
            ErrorMode::Html => {
                let code_point = code_point.expect("an encoder error carries a code point");
                output.push(H::from_byte(b'&'));
                output.push(H::from_byte(b'#'));
                for byte in code_point.to_string().bytes() {
                    output.push(H::from_byte(byte));
                }
                output.push(H::from_byte(b';'));
            }
            // "fatal": Return result.
            ErrorMode::Fatal => return ProcessResult::Error(code_point),
        },
        HandlerResult::Continue => {}
    }
    // Step 8: Return continue.
    ProcessResult::Continue
}

/// <https://encoding.spec.whatwg.org/#concept-encoding-run>
pub(crate) fn process_a_queue<H: Handler>(
    encoder_decoder: &mut H,
    input: &mut VecDeque<Option<u32>>,
    output: &mut Vec<H::Output>,
    mode: ErrorMode,
) -> ProcessResult {
    // Step 1: While true:
    loop {
        // Step 1.1: Let result be the result of processing an item with the result of reading from input, encoderDecoder, input, output, and mode.
        let item = input.pop_front().unwrap_or(None);
        let result = process_an_item(item, encoder_decoder, input, output, mode);
        // Step 1.2: If result is not continue, then return result.
        if result != ProcessResult::Continue {
            return result;
        }
    }
}

/// <https://encoding.spec.whatwg.org/#decoder>
pub(crate) struct DecoderHandler {
    decoder: Decoder,
    error_mode: ErrorMode,
    finished: bool,
}

impl DecoderHandler {
    pub(crate) fn new(encoding: Encoding, error_mode: ErrorMode) -> Self {
        Self {
            decoder: encoding.new_decoder_without_bom_handling(),
            error_mode,
            finished: false,
        }
    }
}

impl Handler for DecoderHandler {
    type Output = u16;

    const IS_ENCODER: bool = false;

    fn handle(&mut self, item: Option<u32>) -> HandlerOutcome<u16> {
        if self.finished {
            return HandlerOutcome {
                result: HandlerResult::Finished,
                restore_item: false,
            };
        }
        let input_length = usize::from(item.is_some());
        let buffer_length = self
            .decoder
            .max_utf16_buffer_length(input_length)
            .unwrap_or(64)
            .max(32);
        let mut buffer = vec![0u16; buffer_length];
        let (result, read, written) = match item {
            Some(value) => {
                assert!(
                    value <= u32::from(u8::MAX),
                    "decoder handler item is a byte"
                );
                let byte = value as u8;
                self.decoder
                    .decode_to_utf16_without_replacement(&[byte], &mut buffer, false)
            }
            None => {
                let (result, read, written) =
                    self.decoder
                        .decode_to_utf16_without_replacement(&[], &mut buffer, true);
                // No bytes were in the input slice.
                assert_eq!(read, 0, "the end-of-queue call reads no input bytes");
                (result, read, written)
            }
        };
        let items = buffer[..written].to_vec();
        match result {
            DecoderResult::InputEmpty => {
                if item.is_none() {
                    self.finished = true;
                    if items.is_empty() {
                        HandlerOutcome {
                            result: HandlerResult::Finished,
                            restore_item: false,
                        }
                    } else {
                        HandlerOutcome {
                            result: HandlerResult::Items(items),
                            restore_item: false,
                        }
                    }
                } else if items.is_empty() {
                    HandlerOutcome {
                        result: HandlerResult::Continue,
                        restore_item: false,
                    }
                } else {
                    HandlerOutcome {
                        result: HandlerResult::Items(items),
                        restore_item: false,
                    }
                }
            }
            DecoderResult::Malformed(_, _) => {
                let restore_item = read == 0 && item.is_some();
                // Note: encoding_rs can report output items together with a
                // malformed sequence in one call. Replacement mode appends
                // U+FFFD here so the combined result is one item list; fatal
                // mode returns the error.
                if !items.is_empty() && self.error_mode == ErrorMode::Replacement {
                    let mut items = items;
                    items.push(0xFFFD);
                    HandlerOutcome {
                        result: HandlerResult::Items(items),
                        restore_item,
                    }
                } else {
                    HandlerOutcome {
                        result: HandlerResult::Error(None),
                        restore_item,
                    }
                }
            }
            DecoderResult::OutputFull => {
                panic!("UTF-16 output buffer sized by max_utf16_buffer_length is too small")
            }
        }
    }

    fn replacement_item() -> u16 {
        0xFFFD
    }

    fn from_byte(byte: u8) -> u16 {
        u16::from(byte)
    }
}

/// <https://encoding.spec.whatwg.org/#utf-8-encoder>
#[derive(Debug, Clone, Copy)]
pub(crate) struct Utf8Encoder;

/// <https://encoding.spec.whatwg.org/#utf-8-encoder>
fn utf_8_encoder_handler(code_point: Option<u32>) -> HandlerResult<u8> {
    // Note: The handler takes an input I/O queue that the UTF-8 encoder does
    // not use, so the queue parameter is omitted.
    // Step 1: If codePoint is end-of-queue, then return finished.
    let Some(code_point) = code_point else {
        return HandlerResult::Finished;
    };
    // Step 2: If codePoint is an ASCII code point, then return a byte whose value is codePoint.
    if code_point <= 0x7F {
        return HandlerResult::Items(vec![code_point as u8]);
    }
    // Step 3: Let count and offset be based on the range codePoint is in:
    let (mut count, offset) = if (0x80..=0x7FF).contains(&code_point) {
        (1, 0xC0)
    } else if (0x800..=0xFFFF).contains(&code_point) {
        (2, 0xE0)
    } else {
        (3, 0xF0)
    };
    // Step 4: Let bytes be a byte sequence whose first byte is (codePoint >> (6 × count)) + offset.
    let mut bytes = vec![((code_point >> (6 * count)) + offset) as u8];
    // Step 5: While count is greater than 0:
    while count > 0 {
        // Step 5.1: Let temp be codePoint >> (6 × (count − 1)).
        let temp = code_point >> (6 * (count - 1));
        // Step 5.2: Append to bytes 0x80 | (temp & 0x3F).
        bytes.push((0x80 | (temp & 0x3F)) as u8);
        // Step 5.3: Decrease count by one.
        count -= 1;
    }
    // Step 6: Return bytes bytes, in order.
    HandlerResult::Items(bytes)
}

impl Handler for Utf8Encoder {
    type Output = u8;

    const IS_ENCODER: bool = true;

    fn handle(&mut self, item: Option<u32>) -> HandlerOutcome<u8> {
        HandlerOutcome {
            result: utf_8_encoder_handler(item),
            restore_item: false,
        }
    }

    fn replacement_item() -> u8 {
        unreachable!("the UTF-8 encoder cannot return error")
    }

    fn from_byte(byte: u8) -> u8 {
        byte
    }
}

pub(crate) struct EncodingRsEncoderHandler {
    encoder: encoding_rs::Encoder,
    finished: bool,
}

impl EncodingRsEncoderHandler {
    fn new(encoding: Encoding) -> Self {
        Self {
            encoder: encoding.new_encoder(),
            finished: false,
        }
    }
}

impl Handler for EncodingRsEncoderHandler {
    type Output = u8;

    const IS_ENCODER: bool = true;

    fn handle(&mut self, item: Option<u32>) -> HandlerOutcome<u8> {
        if self.finished {
            return HandlerOutcome {
                result: HandlerResult::Finished,
                restore_item: false,
            };
        }
        let mut utf8_buffer = [0u8; 4];
        let source = match item {
            Some(code_point) => {
                let scalar = char::from_u32(code_point).expect("encoder input is a scalar value");
                scalar.encode_utf8(&mut utf8_buffer)
            }
            None => "",
        };
        let capacity = self
            .encoder
            .max_buffer_length_from_utf8_without_replacement(source.len())
            .unwrap_or(64)
            .max(32);
        let mut items = Vec::with_capacity(capacity);
        let last = item.is_none();
        let (result, read) = self
            .encoder
            .encode_from_utf8_to_vec_without_replacement(source, &mut items, last);
        match result {
            EncoderResult::InputEmpty => {
                assert_eq!(read, source.len(), "encoder consumed its input");
                if last {
                    self.finished = true;
                    if items.is_empty() {
                        HandlerOutcome {
                            result: HandlerResult::Finished,
                            restore_item: false,
                        }
                    } else {
                        HandlerOutcome {
                            result: HandlerResult::Items(items),
                            restore_item: false,
                        }
                    }
                } else if items.is_empty() {
                    HandlerOutcome {
                        result: HandlerResult::Continue,
                        restore_item: false,
                    }
                } else {
                    HandlerOutcome {
                        result: HandlerResult::Items(items),
                        restore_item: false,
                    }
                }
            }
            EncoderResult::Unmappable(code_point) => {
                assert!(
                    items.is_empty(),
                    "an unmappable scalar produces no output bytes"
                );
                assert!(read <= source.len(), "encoder read no more than its input");
                HandlerOutcome {
                    result: HandlerResult::Error(Some(u32::from(code_point))),
                    restore_item: false,
                }
            }
            EncoderResult::OutputFull => {
                panic!(
                    "encoder output buffer sized by max_buffer_length_from_utf8_without_replacement is too small"
                )
            }
        }
    }

    fn replacement_item() -> u8 {
        unreachable!("an encoder must not use replacement error mode")
    }

    fn from_byte(byte: u8) -> u8 {
        byte
    }
}

/// <https://encoding.spec.whatwg.org/#encoder>
pub(crate) enum Encoder {
    Utf8(Utf8Encoder),
    EncodingRs(EncodingRsEncoderHandler),
}

impl Handler for Encoder {
    type Output = u8;

    const IS_ENCODER: bool = true;

    fn handle(&mut self, item: Option<u32>) -> HandlerOutcome<u8> {
        match self {
            Self::Utf8(encoder) => encoder.handle(item),
            Self::EncodingRs(encoder) => encoder.handle(item),
        }
    }

    fn replacement_item() -> u8 {
        unreachable!("an encoder must not use replacement error mode")
    }

    fn from_byte(byte: u8) -> u8 {
        byte
    }
}

/// <https://encoding.spec.whatwg.org/#get-an-encoder>
pub(crate) fn get_an_encoder(encoding: Encoding) -> Encoder {
    // Step 1: Assert: encoding is not replacement or UTF-16BE/LE.
    assert!(
        encoding != encoding_rs::REPLACEMENT
            && encoding != encoding_rs::UTF_16BE
            && encoding != encoding_rs::UTF_16LE,
        "encoding has an encoder"
    );
    // Step 2: Return an instance of encoding’s encoder.
    if encoding == encoding_rs::UTF_8 {
        Encoder::Utf8(Utf8Encoder)
    } else {
        Encoder::EncodingRs(EncodingRsEncoderHandler::new(encoding))
    }
}

/// <https://encoding.spec.whatwg.org/#encode-or-fail>
pub(crate) fn encode_or_fail(
    input: &mut VecDeque<Option<u32>>,
    encoder: &mut Encoder,
    output: &mut Vec<u8>,
) -> Option<u32> {
    // Step 1: Let potentialError be the result of processing a queue with encoder, ioQueue, output, and "fatal".
    let potential_error = process_a_queue(encoder, input, output, ErrorMode::Fatal);
    // Step 2: Push end-of-queue to output.
    // Note: The output queue is a Vec whose end is the end-of-queue position;
    // no separate end-of-queue item is stored.
    // Step 3: If potentialError is an error, then return error’s code point’s value.
    if let ProcessResult::Error(code_point) = potential_error {
        return Some(code_point.expect("an encoder error carries a code point"));
    }
    // Step 4: Return null.
    None
}

/// <https://encoding.spec.whatwg.org/#encode>
fn encode(encoding: Encoding, input: &mut VecDeque<Option<u32>>) -> Vec<u8> {
    let mut output = Vec::new();
    // Step 1: Let encoder be the result of getting an encoder from encoding.
    let mut encoder = get_an_encoder(encoding);
    // Step 2: Process a queue with encoder, ioQueue, output, and "html".
    match process_a_queue(&mut encoder, input, &mut output, ErrorMode::Html) {
        ProcessResult::Finished => {}
        ProcessResult::Continue => {
            unreachable!("process a queue returns when result is not continue")
        }
        ProcessResult::Error(_) => unreachable!("html error mode never returns an error"),
    }
    // Step 3: Return output.
    output
}

/// <https://encoding.spec.whatwg.org/#utf-8-encode>
pub(crate) fn utf8_encode(input: &str) -> Vec<u8> {
    // To UTF-8 encode ioQueue (an I/O queue of scalar values) given output (an I/O queue of bytes) with default « », return the result of encoding ioQueue with encoding UTF-8 and output.
    let mut input_queue: VecDeque<Option<u32>> =
        input.chars().map(|scalar| Some(scalar as u32)).collect();
    input_queue.push_back(None);
    encode(encoding_rs::UTF_8, &mut input_queue)
}

/// <https://encoding.spec.whatwg.org/#utf-8-decode-without-bom>
pub(crate) fn utf8_decode_without_bom(input: &[u8]) -> String {
    // Step 1: Process a queue with an instance of UTF-8’s decoder, ioQueue, output, and "replacement".
    // Note: The decoder handler emits UTF-16 code units for TextDecoder;
    // converting the code unit output to a string yields the output queue of
    // scalar values.
    let mut decoder = DecoderHandler::new(encoding_rs::UTF_8, ErrorMode::Replacement);
    let mut input_queue: VecDeque<Option<u32>> =
        input.iter().map(|byte| Some(u32::from(*byte))).collect();
    input_queue.push_back(None);
    let mut output: Vec<u16> = Vec::new();
    let result = process_a_queue(
        &mut decoder,
        &mut input_queue,
        &mut output,
        ErrorMode::Replacement,
    );
    assert!(
        matches!(result, ProcessResult::Finished),
        "replacement decoding processes to the end of the queue"
    );
    // Step 2: Return output.
    String::from_utf16(&output).expect("decoded output consists of scalar values")
}
