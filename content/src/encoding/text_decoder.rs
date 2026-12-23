//! <https://encoding.spec.whatwg.org/>

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use encoding_rs::{Decoder, DecoderResult};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::encoding::encoders_and_decoders::{
    ErrorMode, Handler, HandlerOutcome, HandlerResult, ProcessResult, process_an_item,
};
use crate::encoding::encodings::{Encoding, encoding_name_lowercased, get_an_encoding};
use crate::js::Types;
use crate::streams::{
    FlushAlgorithm, TransformAlgorithm, TransformCancelAlgorithm, TransformStream,
    create_a_transform_stream,
};
use crate::webidl::{AllowSharedBufferSource, DOMString, convert_js_to_allow_shared_buffer_source};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://encoding.spec.whatwg.org/#textdecoderoptions>
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TextDecoderOptions {
    pub(crate) fatal: bool,
    pub(crate) ignore_bom: bool,
}

/// <https://encoding.spec.whatwg.org/#textdecodeoptions>
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TextDecodeOptions {
    pub(crate) stream: bool,
}

/// <https://encoding.spec.whatwg.org/#decoder>
struct DecoderHandler {
    decoder: Decoder,
    error_mode: ErrorMode,
    finished: bool,
}

impl DecoderHandler {
    fn new(encoding: Encoding, error_mode: ErrorMode) -> Self {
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
                        result: HandlerResult::Error,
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
}

/// <https://encoding.spec.whatwg.org/#interface-mixin-textdecodercommon>
#[gc_struct]
pub(crate) struct TextDecoderCommon {
    // Note: The I/O queue is a local byte queue built by each decode or
    // decode-and-enqueue call; the encoding_rs decoder retains partial
    // sequences in the decoder instance instead of in a queue field.
    /// <https://encoding.spec.whatwg.org/#textdecoder-encoding>
    #[ignore_trace]
    encoding: Encoding,

    /// <https://encoding.spec.whatwg.org/#textdecodercommon-decoder>
    #[ignore_trace]
    decoder: Rc<RefCell<Option<DecoderHandler>>>,

    /// <https://encoding.spec.whatwg.org/#textdecoder-ignore-bom-flag>
    #[ignore_trace]
    ignore_bom: bool,

    /// <https://encoding.spec.whatwg.org/#textdecoder-bom-seen-flag>
    #[ignore_trace]
    bom_seen: Rc<Cell<bool>>,

    /// <https://encoding.spec.whatwg.org/#textdecoder-error-mode>
    #[ignore_trace]
    error_mode: ErrorMode,
}

impl TextDecoderCommon {
    pub(crate) fn new(encoding: Encoding, error_mode: ErrorMode, ignore_bom: bool) -> Self {
        Self {
            encoding,
            decoder: Rc::new(RefCell::new(None)),
            ignore_bom,
            bom_seen: Rc::new(Cell::new(false)),
            error_mode,
        }
    }

    fn new_default(encoding: Encoding) -> Self {
        Self::new(encoding, ErrorMode::Replacement, false)
    }

    /// <https://encoding.spec.whatwg.org/#dom-textdecoder-encoding>
    pub(crate) fn encoding(&self) -> String {
        // The encoding getter steps are to return this’s encoding’s name, ASCII lowercased.
        encoding_name_lowercased(self.encoding)
    }

    /// <https://encoding.spec.whatwg.org/#dom-textdecoder-fatal>
    pub(crate) fn fatal(&self) -> bool {
        // The fatal getter steps are to return true if this’s error mode is "fatal"; otherwise false.
        self.error_mode == ErrorMode::Fatal
    }

    /// <https://encoding.spec.whatwg.org/#dom-textdecoder-ignorebom>
    pub(crate) fn ignore_bom(&self) -> bool {
        // The ignoreBOM getter steps are to return this’s ignore BOM.
        self.ignore_bom
    }

    /// <https://encoding.spec.whatwg.org/#concept-td-serialize>
    fn serialize_io_queue(&self, decoded: Vec<u16>) -> Vec<u16> {
        // Step 1: Let output be the empty string.
        let mut output = Vec::new();
        let mut io_queue = decoded.into_iter();
        // Step 2: While true:
        loop {
            // Step 2.1: Let item be the result of reading from ioQueue.
            // Note: The decoded Vec ends where the I/O queue's end-of-queue
            // marker sits; iterator exhaustion is the end-of-queue read.
            let Some(item) = io_queue.next() else {
                // Step 2.2: If item is end-of-queue, then return output.
                return output;
            };
            // Step 2.3: If decoder’s encoding is UTF-8 or UTF-16BE/LE, and decoder’s ignore BOM and BOM seen are false:
            if matches!(self.encoding.name(), "UTF-8" | "UTF-16BE" | "UTF-16LE")
                && !self.ignore_bom
                && !self.bom_seen.get()
            {
                // Step 2.3.1: Set decoder’s BOM seen to true.
                self.bom_seen.set(true);
                // Step 2.3.2: If item is U+FEFF BOM, then continue.
                if item == 0xFEFF {
                    continue;
                }
            }
            // Step 2.4: Append item to output.
            output.push(item);
        }
    }
}

/// <https://encoding.spec.whatwg.org/#textdecoder>
#[gc_struct]
pub struct TextDecoder {
    common: TextDecoderCommon,

    /// <https://encoding.spec.whatwg.org/#textdecoder-do-not-flush-flag>
    #[ignore_trace]
    do_not_flush: Rc<Cell<bool>>,

    #[ignore_trace]
    reuse_decoder_after_stream_error: Rc<Cell<bool>>,
}

impl TextDecoder {
    /// <https://encoding.spec.whatwg.org/#dom-textdecoder>
    pub(crate) fn constructor(
        label: DOMString,
        options: TextDecoderOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let encoding be the result of getting an encoding from label.
        let encoding = get_an_encoding(&label);
        // Step 2: If encoding is failure or replacement, then throw a RangeError.
        let Some(encoding) = encoding else {
            return Err(ec.new_range_error("The encoding label is not valid."));
        };
        if encoding == encoding_rs::REPLACEMENT {
            return Err(ec.new_range_error("The replacement encoding is not supported."));
        }
        // Step 3: Set this’s encoding to encoding.
        let mut decoder = Self {
            common: TextDecoderCommon::new_default(encoding),
            do_not_flush: Rc::new(Cell::new(false)),
            reuse_decoder_after_stream_error: Rc::new(Cell::new(false)),
        };
        // Step 4: If options["fatal"] is true, then set this’s error mode to "fatal".
        if options.fatal {
            decoder.common.error_mode = ErrorMode::Fatal;
        }
        // Step 5: Set this’s ignore BOM to options["ignoreBOM"].
        decoder.common.ignore_bom = options.ignore_bom;
        Ok(decoder)
    }

    pub(crate) fn common(&self) -> &TextDecoderCommon {
        &self.common
    }

    /// <https://encoding.spec.whatwg.org/#dom-textdecoder-decode>
    pub(crate) fn decode(
        &self,
        input: Option<AllowSharedBufferSource>,
        options: TextDecodeOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<DOMString, Types> {
        // Step 1: If this’s do not flush is false, then set this’s decoder to a new instance of this’s encoding’s decoder, this’s I/O queue to the I/O queue of bytes « end-of-queue », and this’s BOM seen to false.
        // Note: A decoder that threw from a streaming call is retained so a
        // stateful decoder's state (ISO-2022-JP's output state) survives the
        // error; this bypasses Step 1 on the next call even though Step 5.5.1
        // sets do not flush to false.
        let reuse_decoder = self.reuse_decoder_after_stream_error.replace(false);
        if !self.do_not_flush.get() && !reuse_decoder {
            *self.common.decoder.borrow_mut() = Some(DecoderHandler::new(
                self.common.encoding,
                self.common.error_mode,
            ));
            self.common.bom_seen.set(false);
        }
        // Step 2: Set this’s do not flush to options["stream"].
        self.do_not_flush.set(options.stream);
        // Step 3: If input is given, then push a copy of input to this’s I/O queue.
        // Note: The I/O queue is a local byte queue for this call that ends
        // with end-of-queue; the encoding_rs decoder keeps partial-sequence
        // state across calls in the decoder instance.
        let input_bytes = match input {
            Some(buffer_source) => Some(buffer_source.get_a_copy_of_the_buffer_source(ec)?),
            None => None,
        };
        let mut input_queue: VecDeque<Option<u32>> = input_bytes
            .unwrap_or_default()
            .into_iter()
            .map(|byte| Some(u32::from(byte)))
            .collect();
        input_queue.push_back(None);
        // Step 4: Let output be the I/O queue of scalar values « end-of-queue ».
        let mut output: Vec<u16> = Vec::new();
        let error_mode = self.common.error_mode;
        // Step 5: While true:
        loop {
            // Step 5.1: Let item be the result of reading from this’s I/O queue.
            let item = input_queue.pop_front().unwrap_or(None);
            // Step 5.2: If item is end-of-queue and this’s do not flush is true, then return the result of running serialize I/O queue with this and output.
            if item.is_none() && self.do_not_flush.get() {
                let serialized = self.common.serialize_io_queue(output);
                return Ok(DOMString::new(serialized));
            }
            // Step 5.3: Let result be the result of processing an item with item, this’s decoder, this’s I/O queue, output, and this’s error mode.
            let result = {
                let mut decoder_borrow = self.common.decoder.borrow_mut();
                let Some(decoder) = decoder_borrow.as_mut() else {
                    panic!("TextDecoder decoder is initialized before processing an item");
                };
                process_an_item(item, decoder, &mut input_queue, &mut output, error_mode)
            };
            // Step 5.4: If result is finished, then return the result of running serialize I/O queue with this and output.
            if result == ProcessResult::Finished {
                let serialized = self.common.serialize_io_queue(output);
                return Ok(DOMString::new(serialized));
            }
            // Step 5.5: If result is error:
            if result == ProcessResult::Error {
                // Step 5.5.1: Set this’s do not flush to false.
                self.do_not_flush.set(false);
                if options.stream {
                    self.reuse_decoder_after_stream_error.set(true);
                }
                // Step 5.5.2: Throw a TypeError.
                return Err(ec.new_type_error("The encoded data was not valid."));
            }
        }
    }
}

/// <https://encoding.spec.whatwg.org/#textdecoderstream>
#[gc_struct]
pub struct TextDecoderStream {
    common: TextDecoderCommon,

    /// <https://streams.spec.whatwg.org/#generictransformstream-transform>
    transform: GcCell<Option<TransformStream>>,
}

impl TextDecoderStream {
    /// <https://encoding.spec.whatwg.org/#dom-textdecoderstream>
    pub(crate) fn constructor(
        label: DOMString,
        options: TextDecoderOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let encoding be the result of getting an encoding from label.
        let encoding = get_an_encoding(&label);
        // Step 2: If encoding is failure or replacement, then throw a RangeError.
        let Some(encoding) = encoding else {
            return Err(ec.new_range_error("The encoding label is not valid."));
        };
        if encoding == encoding_rs::REPLACEMENT {
            return Err(ec.new_range_error("The replacement encoding is not supported."));
        }
        // Step 3: Let errorMode be "fatal" if options["fatal"] is true; otherwise "replacement".
        let error_mode = if options.fatal {
            ErrorMode::Fatal
        } else {
            ErrorMode::Replacement
        };
        // Step 4: Set up a text decoder stream with this, encoding, errorMode, and options["ignoreBOM"].
        let mut stream = Self {
            common: TextDecoderCommon::new_default(encoding),
            transform: gc_cell_new(None, ec),
        };
        set_up_a_text_decoder_stream(&mut stream, encoding, error_mode, options.ignore_bom, ec)?;
        Ok(stream)
    }

    pub(crate) fn common(&self) -> &TextDecoderCommon {
        &self.common
    }

    /// <https://streams.spec.whatwg.org/#dom-generictransformstream-readable>
    pub(crate) fn readable(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // The readable getter steps are to return this’s transform.[[readable]].
        let transform = self
            .transform
            .get(ec)
            .ok_or_else(|| ec.new_type_error("TextDecoderStream is missing its transform"))?;
        transform.readable_object(ec)
    }

    /// <https://streams.spec.whatwg.org/#dom-generictransformstream-writable>
    pub(crate) fn writable(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // The writable getter steps are to return this’s transform.[[writable]].
        let transform = self
            .transform
            .get(ec)
            .ok_or_else(|| ec.new_type_error("TextDecoderStream is missing its transform"))?;
        transform.writable_object(ec)
    }

    pub(crate) fn transform_slot(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<TransformStream, Types> {
        self.transform
            .get(ec)
            .ok_or_else(|| ec.new_type_error("TextDecoderStream is missing its transform"))
    }
}

/// <https://encoding.spec.whatwg.org/#set-up-a-text-decoder-stream>
fn set_up_a_text_decoder_stream(
    stream: &mut TextDecoderStream,
    encoding: Encoding,
    error_mode: ErrorMode,
    ignore_bom: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Assert: encoding is not replacement.
    assert!(
        encoding != encoding_rs::REPLACEMENT,
        "encoding is not the replacement encoding"
    );
    // Step 2: Set stream’s encoding to encoding.
    stream.common.encoding = encoding;
    // Step 3: Set stream’s error mode to errorMode.
    stream.common.error_mode = error_mode;
    // Step 4: Set stream’s ignore BOM to ignoreBOM.
    stream.common.ignore_bom = ignore_bom;
    // Step 5: Set stream’s decoder to a new instance of encoding’s decoder.
    // Step 6: Set stream’s I/O queue to a new I/O queue.
    // Note: encoding_rs's decoder keeps pending partial sequences in the
    // decoder instance; no separate byte queue field is kept.
    *stream.common.decoder.borrow_mut() = Some(DecoderHandler::new(encoding, error_mode));
    stream.common.bom_seen.set(false);
    // Step 7: Let transformAlgorithm be an algorithm which takes a chunk argument and runs the decode and enqueue a chunk algorithm with stream and chunk.
    // Step 8: Let flushAlgorithm be an algorithm which takes no arguments and runs the flush and enqueue algorithm with stream.
    // Step 9: Let transformStream be a new TransformStream.
    // Step 10: Set up transformStream with transformAlgorithm set to transformAlgorithm and flushAlgorithm set to flushAlgorithm.
    let transform_stream = create_a_transform_stream(
        TransformAlgorithm::TextDecoderStream(stream.clone()),
        FlushAlgorithm::TextDecoderStream(stream.clone()),
        TransformCancelAlgorithm::ReturnUndefined,
        ec,
    )?;
    // Step 11: Set stream’s transform to transformStream.
    *stream.transform.borrow_mut(ec) = Some(transform_stream);
    Ok(())
}

/// <https://encoding.spec.whatwg.org/#decode-and-enqueue-a-chunk>
pub(crate) fn decode_and_enqueue_a_chunk(
    decoder: &TextDecoderStream,
    chunk: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let bufferSource be the result of converting chunk to an AllowSharedBufferSource.
    let buffer_source = convert_js_to_allow_shared_buffer_source(&chunk, ec)?;
    // Step 2: Push a copy of bufferSource to decoder’s I/O queue.
    // Note: The byte queue is local to this call; the encoding_rs decoder
    // retains pending partial sequences in the decoder instance.
    let bytes = buffer_source.get_a_copy_of_the_buffer_source(ec)?;
    let mut input_queue: VecDeque<Option<u32>> = bytes
        .into_iter()
        .map(|byte| Some(u32::from(byte)))
        .collect();
    input_queue.push_back(None);
    // Step 3: Let output be the I/O queue of scalar values « end-of-queue ».
    let mut output: Vec<u16> = Vec::new();
    let error_mode = decoder.common().error_mode;
    // Step 4: While true:
    loop {
        // Step 4.1: Let item be the result of reading from decoder’s I/O queue.
        let item = input_queue.pop_front().unwrap_or(None);
        // Step 4.2: If item is end-of-queue:
        if item.is_none() {
            // Step 4.2.1: Let outputChunk be the result of running serialize I/O queue with decoder and output.
            let output_units = decoder.common().serialize_io_queue(output);
            // Step 4.2.2: If outputChunk is not the empty string, then enqueue outputChunk in decoder’s transform.
            if !output_units.is_empty() {
                let output_value = js_string_value(&output_units, ec);
                let transform = decoder.transform_slot(ec)?;
                let controller = transform.controller_slot(ec)?;
                controller.enqueue(output_value, ec)?;
            }
            // Step 4.2.3: Return.
            return Ok(());
        }
        // Step 4.3: Let result be the result of processing an item with item, decoder’s decoder, decoder’s I/O queue, output, and decoder’s error mode.
        let result = {
            let mut decoder_borrow = decoder.common().decoder.borrow_mut();
            let Some(decoder_instance) = decoder_borrow.as_mut() else {
                panic!("TextDecoderStream decoder is initialized by set up a text decoder stream");
            };
            process_an_item(
                item,
                decoder_instance,
                &mut input_queue,
                &mut output,
                error_mode,
            )
        };
        // Step 4.4: If result is error, then throw a TypeError.
        if result == ProcessResult::Error {
            return Err(ec.new_type_error("The encoded data was not valid."));
        }
    }
}

/// <https://encoding.spec.whatwg.org/#flush-and-enqueue>
pub(crate) fn flush_and_enqueue(
    decoder: &TextDecoderStream,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let output be the I/O queue of scalar values « end-of-queue ».
    let mut output: Vec<u16> = Vec::new();
    let mut input_queue: VecDeque<Option<u32>> = VecDeque::new();
    let error_mode = decoder.common().error_mode;
    // Step 2: While true:
    loop {
        // Step 2.1: Let item be the result of reading from decoder’s I/O queue.
        // Note: Chunk bytes are consumed as they arrive, so the I/O queue holds
        // only end-of-queue here.
        let item = input_queue.pop_front().unwrap_or(None);
        // Step 2.2: Let result be the result of processing an item with item, decoder’s decoder, decoder’s I/O queue, output, and decoder’s error mode.
        let result = {
            let mut decoder_borrow = decoder.common().decoder.borrow_mut();
            let Some(decoder_instance) = decoder_borrow.as_mut() else {
                panic!("TextDecoderStream decoder is initialized by set up a text decoder stream");
            };
            process_an_item(
                item,
                decoder_instance,
                &mut input_queue,
                &mut output,
                error_mode,
            )
        };
        // Step 2.3: If result is finished:
        if result == ProcessResult::Finished {
            // Step 2.3.1: Let outputChunk be the result of running serialize I/O queue with decoder and output.
            let output_units = decoder.common().serialize_io_queue(output);
            // Step 2.3.2: If outputChunk is not the empty string, then enqueue outputChunk in decoder’s transform.
            if !output_units.is_empty() {
                let output_value = js_string_value(&output_units, ec);
                let transform = decoder.transform_slot(ec)?;
                let controller = transform.controller_slot(ec)?;
                controller.enqueue(output_value, ec)?;
            }
            // Step 2.3.3: Return.
            return Ok(());
        }
        // Step 2.4: Otherwise, if result is error, throw a TypeError.
        if result == ProcessResult::Error {
            return Err(ec.new_type_error("The encoded data was not valid."));
        }
    }
}

fn js_string_value(units: &[u16], ec: &mut dyn ExecutionContext<Types>) -> JsValue {
    ec.value_from_string(ec.js_string_from_utf16(units))
}
