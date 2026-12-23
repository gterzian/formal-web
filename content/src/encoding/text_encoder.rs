//! <https://encoding.spec.whatwg.org/#interface-textencoder>

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;
use crate::streams::{
    FlushAlgorithm, TransformAlgorithm, TransformCancelAlgorithm, TransformStream,
    create_transform_stream_with_algorithms,
};
use crate::webidl::{USVString, convert_js_to_dom_string, create_uint8_array_from_bytes};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://encoding.spec.whatwg.org/#dictdef-textencoderencodeintoresult>
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TextEncoderEncodeIntoResult {
    pub(crate) read: u64,
    pub(crate) written: u64,
}

/// <https://encoding.spec.whatwg.org/#utf-8-encoder>
#[derive(Debug, Clone, Copy)]
pub(crate) struct Utf8Encoder;

enum Utf8EncoderResult {
    Finished,
    Bytes(Vec<u8>),
}

/// <https://encoding.spec.whatwg.org/#create-a-uint8array-object>
fn create_a_uint8_array_object(
    output: Vec<u8>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 1: Let bytes be the result of converting ioQueue into a byte sequence.
    let bytes = output;
    // Step 2: Return the result of creating a Uint8Array object from bytes in realm.
    create_uint8_array_from_bytes(&bytes, ec)
}

/// <https://encoding.spec.whatwg.org/#scalar-value-from-surrogates>
fn scalar_value_from_surrogates(leading: u16, trailing: u16) -> u32 {
    // To obtain a scalar value from surrogates, given leading (a leading surrogate) and trailing (a trailing surrogate), return 0x10000 + ((leading − 0xD800) << 10) + (trailing − 0xDC00).
    0x10000 + ((u32::from(leading) - 0xD800) << 10) + (u32::from(trailing) - 0xDC00)
}

/// <https://encoding.spec.whatwg.org/#utf-8-encoder>
fn utf_8_encoder_handler(
    _encoder: &Utf8Encoder,
    _io_queue: &mut VecDeque<Option<u32>>,
    code_point: Option<u32>,
) -> Utf8EncoderResult {
    // Step 1: If codePoint is end-of-queue, then return finished.
    let Some(code_point) = code_point else {
        return Utf8EncoderResult::Finished;
    };
    // Step 2: If codePoint is an ASCII code point, then return a byte whose value is codePoint.
    if code_point <= 0x7F {
        return Utf8EncoderResult::Bytes(vec![code_point as u8]);
    }
    // Step 3: Let count and offset be based on the range codePoint is in:
    let (count, offset) = if (0x80..=0x7FF).contains(&code_point) {
        (1, 0xC0)
    } else if (0x800..=0xFFFF).contains(&code_point) {
        (2, 0xE0)
    } else {
        (3, 0xF0)
    };
    // Step 4: Let bytes be a byte sequence whose first byte is (codePoint >> (6 × count)) + offset.
    let mut bytes = vec![((code_point >> (6 * count)) + offset) as u8];
    // Step 5: While count is greater than 0:
    let mut remaining = count;
    while remaining > 0 {
        // Step 5.1: Let temp be codePoint >> (6 × (count − 1)).
        let temp = code_point >> (6 * (remaining - 1));
        // Step 5.2: Append to bytes 0x80 | (temp & 0x3F).
        bytes.push((0x80 | (temp & 0x3F)) as u8);
        // Step 5.3: Decrease count by one.
        remaining -= 1;
    }
    // Step 6: Return bytes bytes, in order.
    Utf8EncoderResult::Bytes(bytes)
}

/// <https://encoding.spec.whatwg.org/#textencoder>
#[gc_struct]
pub struct TextEncoder {}

impl TextEncoder {
    /// <https://encoding.spec.whatwg.org/#dom-textencoder>
    pub(crate) fn constructor() -> Self {
        // The new TextEncoder() constructor steps are to do nothing.
        Self {}
    }

    /// <https://encoding.spec.whatwg.org/#dom-textencoder-encoding>
    pub(crate) fn encoding(&self) -> String {
        // The encoding getter steps are to return "utf-8".
        String::from("utf-8")
    }

    /// <https://encoding.spec.whatwg.org/#dom-textencoder-encode>
    pub(crate) fn encode(
        &self,
        input: USVString,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        let encoder = Utf8Encoder;
        // Step 1: Convert input to an I/O queue of scalar values.
        let mut input_queue: VecDeque<Option<u32>> = input
            .scalar_values()
            .iter()
            .map(|scalar| Some(*scalar as u32))
            .collect();
        input_queue.push_back(None);
        // Step 2: Let output be the I/O queue of bytes « end-of-queue ».
        let mut output: Vec<u8> = Vec::new();
        // Step 3: While true:
        loop {
            // Step 3.1: Let item be the result of reading from input.
            let item = input_queue
                .pop_front()
                .expect("input queue has end-of-queue");
            // Step 3.2: Let result be the result of processing an item with item, an instance of the UTF-8 encoder, input, output, and "fatal".
            let result = utf_8_encoder_handler(&encoder, &mut input_queue, item);
            // Step 3.3: Assert: result is not an error.
            // Note: Utf8EncoderResult has no error variant; the UTF-8 encoder
            // cannot return error.
            match result {
                Utf8EncoderResult::Finished => {
                    // Step 3.4: If result is finished, then return the result of creating a Uint8Array object given output and this’s relevant realm.
                    return create_a_uint8_array_object(output, ec);
                }
                Utf8EncoderResult::Bytes(bytes) => output.extend(bytes),
            }
        }
    }

    /// <https://encoding.spec.whatwg.org/#dom-textencoder-encodeinto>
    pub(crate) fn encode_into(
        &self,
        source: USVString,
        destination: crate::webidl::Uint8Array,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<TextEncoderEncodeIntoResult, Types> {
        // Step 1: Let read be 0.
        let mut read: u64 = 0;
        // Step 2: Let written be 0.
        let mut written: u64 = 0;
        // Step 3: Let encoder be an instance of the UTF-8 encoder.
        let encoder = Utf8Encoder;
        // Step 4: Let unused be the I/O queue of scalar values « end-of-queue ».
        let mut unused: VecDeque<Option<u32>> = VecDeque::from([None]);
        // Step 5: Convert source to an I/O queue of scalar values.
        let mut source_queue: VecDeque<Option<u32>> = source
            .scalar_values()
            .iter()
            .map(|scalar| Some(*scalar as u32))
            .collect();
        source_queue.push_back(None);
        // Step 6: While true:
        loop {
            // Step 6.1: Let item be the result of reading from source.
            let item = source_queue
                .pop_front()
                .expect("source queue has end-of-queue");
            // Step 6.2: Let result be the result of running encoder’s handler on unused and item.
            let result = utf_8_encoder_handler(&encoder, &mut unused, item);
            // Step 6.3: If result is finished, then break.
            let Utf8EncoderResult::Bytes(bytes) = result else {
                break;
            };
            // Step 6.4: Otherwise:
            // Step 6.4.1: If destination’s byte length − written is greater than or equal to the number of bytes in result:
            let destination_length = destination.byte_length(ec)? as u64;
            if destination_length.saturating_sub(written) < bytes.len() as u64 {
                // Step 6.4.2: Otherwise, break.
                break;
            }
            // Step 6.4.1.1: If item is greater than U+FFFF, then increment read by 2.
            // Step 6.4.1.2: Otherwise, increment read by 1.
            if item.is_some_and(|code_point| code_point > 0xFFFF) {
                read += 2;
            } else {
                read += 1;
            }
            // Step 6.4.1.3: Write the bytes in result into destination, with startingOffset set to written.
            destination.write_bytes(written as usize, &bytes, ec)?;
            // Step 6.4.1.4: Increment written by the number of bytes in result.
            written += bytes.len() as u64;
        }
        // Step 7: Return «[ "read" → read, "written" → written ]».
        Ok(TextEncoderEncodeIntoResult { read, written })
    }
}

/// <https://encoding.spec.whatwg.org/#textencoderstream>
#[gc_struct]
pub struct TextEncoderStream {
    /// <https://encoding.spec.whatwg.org/#textencoderstream-encoder>
    #[ignore_trace]
    encoder: Utf8Encoder,

    /// <https://encoding.spec.whatwg.org/#textencoderstream-pending-high-surrogate>
    #[ignore_trace]
    leading_surrogate: Rc<Cell<Option<u16>>>,

    /// <https://streams.spec.whatwg.org/#generictransformstream-transform>
    transform: GcCell<Option<TransformStream>>,
}

enum ConvertCodeUnitResult {
    Continue,
    Scalar(u32),
}

impl TextEncoderStream {
    /// <https://encoding.spec.whatwg.org/#dom-textencoderstream>
    pub(crate) fn constructor(ec: &mut dyn ExecutionContext<Types>) -> Completion<Self, Types> {
        // Step 1: Set this’s encoder to an instance of the UTF-8 encoder.
        let stream = Self {
            encoder: Utf8Encoder,
            leading_surrogate: Rc::new(Cell::new(None)),
            transform: gc_cell_new(None, ec),
        };
        // Step 2: Let transformAlgorithm be an algorithm which takes a chunk argument and runs the encode and enqueue a chunk algorithm with this and chunk.
        // Step 3: Let flushAlgorithm be an algorithm which runs the encode and flush algorithm with this.
        // Step 4: Let transformStream be a new TransformStream.
        // Step 5: Set up transformStream with transformAlgorithm set to transformAlgorithm and flushAlgorithm set to flushAlgorithm.
        let transform_stream = create_transform_stream_with_algorithms(
            TransformAlgorithm::TextEncoderStream(stream.clone()),
            FlushAlgorithm::TextEncoderStream(stream.clone()),
            TransformCancelAlgorithm::ReturnUndefined,
            ec,
        )?;
        // Step 6: Set this’s transform to transformStream.
        *stream.transform.borrow_mut(ec) = Some(transform_stream);
        Ok(stream)
    }

    /// <https://encoding.spec.whatwg.org/#dom-textencoder-encoding>
    pub(crate) fn encoding(&self) -> String {
        // The encoding getter steps are to return "utf-8".
        String::from("utf-8")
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
            .ok_or_else(|| ec.new_type_error("TextEncoderStream is missing its transform"))?;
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
            .ok_or_else(|| ec.new_type_error("TextEncoderStream is missing its transform"))?;
        transform.writable_object(ec)
    }

    pub(crate) fn transform_slot(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<TransformStream, Types> {
        self.transform
            .get(ec)
            .ok_or_else(|| ec.new_type_error("TextEncoderStream is missing its transform"))
    }
}

/// <https://encoding.spec.whatwg.org/#encode-and-enqueue-a-chunk>
pub(crate) fn encode_and_enqueue_a_chunk(
    encoder: &TextEncoderStream,
    chunk: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let input be the result of converting chunk to a DOMString.
    let input = convert_js_to_dom_string(chunk, ec)?;
    // Step 2: Convert input to an I/O queue of code units.
    let mut input_queue: VecDeque<Option<u16>> =
        input.code_units().iter().map(|unit| Some(*unit)).collect();
    input_queue.push_back(None);
    // Step 3: Let output be the I/O queue of bytes « end-of-queue ».
    let mut output: Vec<u8> = Vec::new();
    // Step 4: While true:
    loop {
        // Step 4.1: Let item be the result of reading from input.
        let item = input_queue
            .pop_front()
            .expect("input queue has end-of-queue");
        // Step 4.2: If item is end-of-queue:
        let Some(code_unit) = item else {
            // Step 4.2.1: Convert output into a byte sequence.
            let output_bytes = output;
            // Step 4.2.2: If output is not empty:
            if !output_bytes.is_empty() {
                // Step 4.2.2.1: Let chunk be the result of creating a Uint8Array object given output and encoder’s relevant realm.
                let chunk_object = create_a_uint8_array_object(output_bytes, ec)?;
                // Step 4.2.2.2: Enqueue chunk into encoder’s transform.
                let transform = encoder.transform_slot(ec)?;
                let controller = transform.controller_slot(ec)?;
                controller.enqueue(Types::value_from_object(chunk_object), ec)?;
            }
            // Step 4.2.3: Return.
            return Ok(());
        };
        // Step 4.3: Let result be the result of executing the convert code unit to scalar value algorithm with encoder, item and input.
        let result = convert_code_unit_to_scalar_value(encoder, code_unit, &mut input_queue);
        // Step 4.4: If result is not continue, then process an item with result, encoder’s encoder, input, output, and "fatal".
        if let ConvertCodeUnitResult::Scalar(code_point) = result {
            let mut unused: VecDeque<Option<u32>> = VecDeque::new();
            match utf_8_encoder_handler(&encoder.encoder, &mut unused, Some(code_point)) {
                Utf8EncoderResult::Bytes(bytes) => output.extend(bytes),
                Utf8EncoderResult::Finished => {}
            }
        }
    }
}

/// <https://encoding.spec.whatwg.org/#convert-code-unit-to-scalar-value>
fn convert_code_unit_to_scalar_value(
    encoder: &TextEncoderStream,
    item: u16,
    input: &mut VecDeque<Option<u16>>,
) -> ConvertCodeUnitResult {
    // Step 1: If encoder’s leading surrogate is non-null:
    if let Some(leading_surrogate) = encoder.leading_surrogate.get() {
        // Step 1.1: Let leadingSurrogate be encoder’s leading surrogate.
        // Step 1.2: Set encoder’s leading surrogate to null.
        encoder.leading_surrogate.set(None);
        // Step 1.3: If item is a trailing surrogate, then return a scalar value from surrogates given leadingSurrogate and item.
        if (0xDC00..=0xDFFF).contains(&item) {
            return ConvertCodeUnitResult::Scalar(scalar_value_from_surrogates(
                leading_surrogate,
                item,
            ));
        }
        // Step 1.4: Restore item to input.
        input.push_front(Some(item));
        // Step 1.5: Return U+FFFD (�).
        return ConvertCodeUnitResult::Scalar(0xFFFD);
    }
    // Step 2: If item is a leading surrogate, then set encoder’s leading surrogate to item and return continue.
    if (0xD800..=0xDBFF).contains(&item) {
        encoder.leading_surrogate.set(Some(item));
        return ConvertCodeUnitResult::Continue;
    }
    // Step 3: If item is a trailing surrogate, then return U+FFFD (�).
    if (0xDC00..=0xDFFF).contains(&item) {
        return ConvertCodeUnitResult::Scalar(0xFFFD);
    }
    // Step 4: Return item.
    ConvertCodeUnitResult::Scalar(u32::from(item))
}

/// <https://encoding.spec.whatwg.org/#encode-and-flush>
pub(crate) fn encode_and_flush(
    encoder: &TextEncoderStream,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: If encoder’s leading surrogate is non-null:
    if encoder.leading_surrogate.get().is_some() {
        // Step 1.1: Let chunk be the result of creating a Uint8Array object given « 0xEF, 0xBF, 0xBD » and encoder’s relevant realm.
        let chunk_object = create_a_uint8_array_object(vec![0xEF, 0xBF, 0xBD], ec)?;
        // Step 1.2: Enqueue chunk into encoder’s transform.
        let transform = encoder.transform_slot(ec)?;
        let controller = transform.controller_slot(ec)?;
        controller.enqueue(Types::value_from_object(chunk_object), ec)?;
    }
    Ok(())
}
