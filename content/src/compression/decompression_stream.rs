//! <https://compression.spec.whatwg.org/>

use std::cell::RefCell;
use std::rc::Rc;

use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::compression::formats::{CompressionFormat, DecompressionContext};
use crate::js::Types;
use crate::streams::{
    FlushAlgorithm, TransformAlgorithm, TransformCancelAlgorithm, TransformStream,
    create_a_transform_stream,
};
use crate::webidl::{convert_js_to_buffer_source, create_uint8_array_from_bytes};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://compression.spec.whatwg.org/#decompressionstream>
#[gc_struct]
pub struct DecompressionStream {
    /// <https://compression.spec.whatwg.org/#decompressionstream-format>
    #[ignore_trace]
    format: CompressionFormat,

    /// <https://compression.spec.whatwg.org/#decompressionstream-context>
    #[ignore_trace]
    context: Rc<RefCell<DecompressionContext>>,

    /// <https://streams.spec.whatwg.org/#generictransformstream-transform>
    transform: GcCell<Option<TransformStream>>,
}

impl DecompressionStream {
    /// <https://compression.spec.whatwg.org/#dom-decompressionstream-decompressionstream>
    pub(crate) fn constructor(
        format: CompressionFormat,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: If format is unsupported in DecompressionStream, then throw a TypeError.
        // Note: All CompressionFormat values are supported.
        // Step 2: Set this’s format to format.
        let stream = Self {
            format,
            context: Rc::new(RefCell::new(DecompressionContext::new(format))),
            transform: gc_cell_new(None, ec),
        };
        // Step 3: Let transformAlgorithm be an algorithm which takes a chunk argument and runs the decompress and enqueue a chunk algorithm with this and chunk.
        // Step 4: Let flushAlgorithm be an algorithm which takes no argument and runs the decompress flush and enqueue algorithm with this.
        // Step 5: Set this’s transform to a new TransformStream.
        // Step 6: Set up this’s transform  with transformAlgorithm set to transformAlgorithm and flushAlgorithm set to flushAlgorithm.
        let transform_stream = create_a_transform_stream(
            TransformAlgorithm::DecompressionStream(stream.clone()),
            FlushAlgorithm::DecompressionStream(stream.clone()),
            TransformCancelAlgorithm::ReturnUndefined,
            ec,
        )?;
        *stream.transform.borrow_mut(ec) = Some(transform_stream);
        Ok(stream)
    }

    pub(crate) fn context(&self) -> &Rc<RefCell<DecompressionContext>> {
        &self.context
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
            .ok_or_else(|| ec.new_type_error("DecompressionStream is missing its transform"))?;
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
            .ok_or_else(|| ec.new_type_error("DecompressionStream is missing its transform"))?;
        transform.writable_object(ec)
    }

    pub(crate) fn transform_slot(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<TransformStream, Types> {
        self.transform
            .get(ec)
            .ok_or_else(|| ec.new_type_error("DecompressionStream is missing its transform"))
    }
}

/// <https://compression.spec.whatwg.org/#decompress-and-enqueue-a-chunk>
pub(crate) fn decompress_and_enqueue_a_chunk(
    stream: &DecompressionStream,
    chunk: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: If chunk is not a BufferSource type, then throw a TypeError.
    let buffer_source = convert_js_to_buffer_source(&chunk, ec)?;
    // Step 2: Let buffer be the result of decompressing chunk with ds’s format and context. If this results in an error, then throw a TypeError.
    let input = buffer_source.get_a_copy_of_the_buffer_source(ec)?;
    let result = {
        let mut context = stream.context().borrow_mut();
        context.decompress(&input)
    };
    if result.failed {
        return Err(ec.new_type_error(&format!("{:?} decompression failed", stream.format)));
    }
    // Step 3: If buffer is empty, return.
    if result.bytes.is_empty() {
        return Ok(());
    }
    // Step 4: Let arrays be the result of splitting buffer into one or more non-empty pieces and converting them into Uint8Arrays.
    let arrays = split_into_uint8_arrays(&result.bytes, ec)?;
    // Step 5: For each Uint8Array array of arrays, enqueue array in ds’s transform.
    for array in arrays {
        let transform = stream.transform_slot(ec)?;
        let controller = transform.controller_slot(ec)?;
        controller.enqueue(Types::value_from_object(array), ec)?;
    }
    // Step 6: If the end of the compressed input has been reached, and ds’s context has not fully consumed chunk, then throw a TypeError.
    if result.trailing {
        return Err(ec.new_type_error("decompression input has trailing data"));
    }
    Ok(())
}

/// <https://compression.spec.whatwg.org/#decompress-flush-and-enqueue>
pub(crate) fn decompress_flush_and_enqueue(
    stream: &DecompressionStream,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let buffer be the result of decompressing an empty input with ds’s format and context, with the finish flag.
    let result = {
        let mut context = stream.context().borrow_mut();
        context.finish()
    };
    // Step 2: If buffer is not empty:
    if !result.bytes.is_empty() {
        // Step 2.1: Let arrays be the result of splitting buffer into one or more non-empty pieces and converting them into Uint8Arrays.
        let arrays = split_into_uint8_arrays(&result.bytes, ec)?;
        // Step 2.2: For each Uint8Array array of arrays, enqueue array in ds’s transform.
        for array in arrays {
            let transform = stream.transform_slot(ec)?;
            let controller = transform.controller_slot(ec)?;
            controller.enqueue(Types::value_from_object(array), ec)?;
        }
    }
    // Step 3: If the end of the compressed input has not been reached, then throw a TypeError.
    if !result.ended {
        return Err(ec.new_type_error("decompression input ended early"));
    }
    Ok(())
}

fn split_into_uint8_arrays(
    buffer: &[u8],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<JsObject>, Types> {
    const PIECE_SIZE: usize = 64 * 1024;
    let mut arrays = Vec::new();
    for piece in buffer.chunks(PIECE_SIZE) {
        arrays.push(create_uint8_array_from_bytes(piece, ec)?);
    }
    Ok(arrays)
}
