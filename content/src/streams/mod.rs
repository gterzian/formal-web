use js_engine::{Completion, ExecutionContext, JsTypes};

mod readablebytestreamcontroller;
mod readablestream;
mod readablestreamasynciterator;
mod readablestreambyobreader;
mod readablestreamdefaultcontroller;
mod readablestreamdefaultreader;
mod readablestreamsupport;
pub mod strategy;
mod transformstream;
mod writablestream;
mod writablestreamdefaultcontroller;
mod writablestreamdefaultwriter;
mod writablestreamsupport;

pub(crate) use readablebytestreamcontroller::{
    ArrayBufferViewDescriptor, set_up_readable_byte_stream_controller,
    set_up_readable_byte_stream_controller_from_underlying_source,
    with_readable_byte_stream_controller_ref, with_readable_stream_byob_request_ref,
};
pub use readablebytestreamcontroller::{ReadableByteStreamController, ReadableStreamBYOBRequest};
pub use readablestream::ReadableStream;
pub(crate) use readablestream::create_readable_byte_stream;
pub(crate) use readablestream::{
    PipeToState, construct_readable_stream, readable_stream_add_read_request,
    readable_stream_close, readable_stream_error, readable_stream_from_iterable,
    readable_stream_fulfill_read_request, readable_stream_get_num_read_requests,
    with_readable_stream_ref,
};
pub use readablestreambyobreader::ReadableStreamBYOBReader;
pub(crate) use readablestreambyobreader::{
    acquire_readable_stream_byob_reader, construct_readable_stream_byob_reader,
    readable_stream_byob_reader_release, with_readable_stream_byob_reader_ref,
};
pub use readablestreamdefaultcontroller::ReadableStreamDefaultController;
pub(crate) use readablestreamdefaultcontroller::{
    CancelAlgorithm, PullAlgorithm, StartAlgorithm, extract_source_method,
    set_up_readable_stream_default_controller,
    set_up_readable_stream_default_controller_from_underlying_source,
};
pub use readablestreamdefaultreader::ReadableStreamDefaultReader;
pub(crate) use readablestreamdefaultreader::{
    ReadableStreamGenericReader, acquire_readable_stream_default_reader,
    construct_readable_stream_default_reader, readable_stream_default_reader_error_read_requests,
    readable_stream_default_reader_release, with_readable_stream_default_reader_ref,
};
pub(crate) use readablestreamsupport::{
    ReadIntoRequest, ReadRequest, ReadableStreamController, ReadableStreamReader,
    ReadableStreamState, SourceMethod, queue_internal_stream_microtask, range_error_value,
    rejected_type_error_promise, type_error_value,
};
pub(crate) use strategy::SizeAlgorithm;
pub use strategy::{ByteLengthQueuingStrategy, CountQueuingStrategy};
pub(crate) use strategy::{
    byte_length_size, count_size, extract_high_water_mark, extract_size_algorithm,
};
pub(crate) use transformstream::{
    FlushAlgorithm, TransformAlgorithm, TransformCancelAlgorithm, construct_transform_stream,
    create_a_transform_stream, with_transform_stream_default_controller_ref,
    with_transform_stream_ref,
};
pub use transformstream::{TransformStream, TransformStreamDefaultController};
pub use writablestream::WritableStream;
pub(crate) use writablestream::{
    construct_writable_stream, create_writable_stream_with_prototype, with_writable_stream_ref,
};

type NativeJsValue = <crate::js::Types as JsTypes>::JsValue;

pub(crate) fn enqueue_chunk_into_readable_stream(
    stream: &ReadableStream,
    chunk: NativeJsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<(), crate::js::Types> {
    let Some(controller) = stream.controller_slot(ec) else {
        return Ok(());
    };
    if let Some(byte) = controller.as_byte_controller() {
        byte.enqueue(chunk, ec)
    } else {
        controller.as_default_controller().enqueue(chunk, ec)
    }
}

pub(crate) fn close_readable_stream_from_native(
    stream: &ReadableStream,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<(), crate::js::Types> {
    let Some(controller) = stream.controller_slot(ec) else {
        return Ok(());
    };
    if let Some(byte) = controller.as_byte_controller() {
        byte.close(ec)
    } else {
        controller.as_default_controller().close(ec)
    }
}

pub(crate) fn error_readable_stream_from_native(
    stream: &ReadableStream,
    error: NativeJsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<(), crate::js::Types> {
    let Some(controller) = stream.controller_slot(ec) else {
        return Ok(());
    };
    if let Some(byte) = controller.as_byte_controller() {
        byte.error(error, ec)
    } else {
        controller.as_default_controller().error(error, ec)
    }
}
pub use writablestreamdefaultcontroller::WritableStreamDefaultController;
pub(crate) use writablestreamdefaultcontroller::{
    AbortAlgorithm, CloseAlgorithm, StartAlgorithm as WritableStartAlgorithm, WriteAlgorithm,
    create_writable_stream_default_controller, set_up_writable_stream_default_controller,
    set_up_writable_stream_default_controller_from_underlying_sink,
    with_writable_stream_default_controller_ref, writable_stream_default_controller_close,
    writable_stream_default_controller_get_chunk_size,
    writable_stream_default_controller_get_desired_size, writable_stream_default_controller_write,
};
pub use writablestreamdefaultwriter::WritableStreamDefaultWriter;
pub(crate) use writablestreamdefaultwriter::{
    acquire_writable_stream_default_writer, construct_writable_stream_default_writer,
    with_writable_stream_default_writer_ref, writable_stream_default_writer_release,
};
pub(crate) use writablestreamsupport::{
    PendingAbortRequest, WritableStreamController, WritableStreamState, WritableStreamWriter,
    WriteRequest,
};
