use std::{cell::Cell, collections::VecDeque, rc::Rc};

use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::{Types, create_builtin_fn_with_traced_captures};

use crate::streams::SizeAlgorithm;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::{mark_promise_as_handled, rejected_promise, resolved_promise};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;

use super::readablestream::{
    ByteTeeState, ReadableStreamFromIterableState, TeeState,
    readable_byte_stream_tee_cancel1_algorithm, readable_byte_stream_tee_cancel2_algorithm,
    readable_byte_stream_tee_pull1_algorithm, readable_byte_stream_tee_pull2_algorithm,
    readable_stream_add_read_request, readable_stream_close,
    readable_stream_default_tee_cancel1_algorithm, readable_stream_default_tee_cancel2_algorithm,
    readable_stream_default_tee_pull_algorithm, readable_stream_error,
    readable_stream_from_iterable_cancel_algorithm, readable_stream_from_iterable_pull_algorithm,
    readable_stream_fulfill_read_request, readable_stream_get_num_read_requests,
};
use super::transformstream::{
    transform_stream_default_source_cancel_algorithm,
    transform_stream_default_source_pull_algorithm,
};
use super::{
    ReadRequest, ReadableStream, ReadableStreamController, ReadableStreamState, SourceMethod,
    TransformStream, range_error_value,
};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-pullalgorithm>
#[gc_struct]
pub(crate) enum PullAlgorithm {
    ReturnUndefined,
    JavaScript(SourceMethod),
    ReadableStreamFromIterable(ReadableStreamFromIterableState),
    ReadableStreamDefaultTee {
        tee_state: GcCell<TeeState>,
        clone_for_branch2: bool,
    },
    ReadableByteStreamTeeBranch1(GcCell<ByteTeeState>),
    ReadableByteStreamTeeBranch2(GcCell<ByteTeeState>),
    TransformStreamDefaultSourcePull(TransformStream),
    FileSystemBlob {
        #[ignore_trace]
        stream_id: u64,
    },
}

impl PullAlgorithm {
    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-pullalgorithm>
    pub(crate) fn call(
        &self,
        controller_object: &JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        match self {
            Self::ReturnUndefined => resolved_promise(ec.value_undefined(), ec),
            Self::JavaScript(callback) => {
                let arg = JsValue::from(controller_object.clone());
                let result = callback.call(&[arg], ec)?;
                resolved_promise(result, ec)
            }
            Self::ReadableStreamFromIterable(state) => {
                readable_stream_from_iterable_pull_algorithm(state.clone(), ec)
            }
            Self::ReadableStreamDefaultTee {
                tee_state,
                clone_for_branch2,
            } => {
                let value = readable_stream_default_tee_pull_algorithm(
                    tee_state.clone(),
                    *clone_for_branch2,
                    ec,
                )?;
                resolved_promise(value, ec)
            }
            Self::ReadableByteStreamTeeBranch1(tee_state) => {
                let value = readable_byte_stream_tee_pull1_algorithm(tee_state.clone(), ec)?;
                resolved_promise(value, ec)
            }
            Self::ReadableByteStreamTeeBranch2(tee_state) => {
                let value = readable_byte_stream_tee_pull2_algorithm(tee_state.clone(), ec)?;
                resolved_promise(value, ec)
            }
            Self::TransformStreamDefaultSourcePull(stream) => {
                transform_stream_default_source_pull_algorithm(stream.clone(), ec)
            }
            Self::FileSystemBlob { stream_id } => {
                crate::filesystem::realm::pull_file_system_stream(*stream_id, ec)
            }
        }
    }
}

/// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-cancelalgorithm>
#[gc_struct]
pub(crate) enum CancelAlgorithm {
    ReturnUndefined,
    JavaScript(SourceMethod),
    ReadableStreamFromIterable(ReadableStreamFromIterableState),
    ReadableStreamDefaultTeeBranch1(GcCell<TeeState>),
    ReadableStreamDefaultTeeBranch2(GcCell<TeeState>),
    ReadableByteStreamTeeBranch1(GcCell<ByteTeeState>),
    ReadableByteStreamTeeBranch2(GcCell<ByteTeeState>),
    TransformStreamDefaultSourceCancel(TransformStream),
    FileSystemBlob {
        #[ignore_trace]
        stream_id: u64,
    },
}

impl CancelAlgorithm {
    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-cancelalgorithm>
    pub(crate) fn call(
        &self,
        reason: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        match self {
            Self::ReturnUndefined => resolved_promise(ec.value_undefined(), ec),
            Self::JavaScript(callback) => {
                let result = callback.call(&[reason], ec)?;
                resolved_promise(result, ec)
            }
            Self::ReadableStreamFromIterable(state) => {
                readable_stream_from_iterable_cancel_algorithm(state.clone(), reason, ec)
            }
            Self::ReadableStreamDefaultTeeBranch1(tee_state) => {
                readable_stream_default_tee_cancel1_algorithm(tee_state.clone(), reason, ec)
            }
            Self::ReadableStreamDefaultTeeBranch2(tee_state) => {
                readable_stream_default_tee_cancel2_algorithm(tee_state.clone(), reason, ec)
            }
            Self::ReadableByteStreamTeeBranch1(tee_state) => {
                readable_byte_stream_tee_cancel1_algorithm(tee_state.clone(), reason, ec)
            }
            Self::ReadableByteStreamTeeBranch2(tee_state) => {
                readable_byte_stream_tee_cancel2_algorithm(tee_state.clone(), reason, ec)
            }
            Self::TransformStreamDefaultSourceCancel(stream) => {
                transform_stream_default_source_cancel_algorithm(stream.clone(), reason, ec)
            }
            Self::FileSystemBlob { stream_id } => {
                crate::filesystem::realm::cancel_file_system_stream(*stream_id, ec)
            }
        }
    }
}

/// <https://streams.spec.whatwg.org/#set-up-readable-stream-default-controller-from-underlying-source>
#[gc_struct]
pub(crate) enum StartAlgorithm {
    ReturnUndefined,
    ReturnValue(JsValue),
    JavaScript(SourceMethod),
}

impl StartAlgorithm {
    /// <https://streams.spec.whatwg.org/#set-up-readable-stream-default-controller>
    pub(crate) fn call(
        &self,
        controller_object: &JsObject,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        match self {
            Self::ReturnUndefined => Ok(ec.value_undefined()),
            Self::ReturnValue(value) => Ok(value.clone()),
            Self::JavaScript(callback) => {
                let arg = JsValue::from(controller_object.clone());
                callback.call(&[arg], ec)
            }
        }
    }
}
/// `EnqueueValueWithSize` computes for it.
#[gc_struct]
struct QueueEntry {
    chunk: GcCell<JsValue>,
    #[ignore_trace]
    size: f64,
}

/// <https://streams.spec.whatwg.org/#rs-default-controller-class>
#[gc_struct]
pub struct ReadableStreamDefaultController {
    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-stream>
    stream: GcCell<Option<ReadableStream>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-queue>
    queue: GcCell<VecDeque<QueueEntry>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-queuetotalsize>
    #[ignore_trace]
    queue_total_size: Rc<Cell<f64>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-started>
    #[ignore_trace]
    started: Rc<Cell<bool>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-closerequested>
    #[ignore_trace]
    close_requested: Rc<Cell<bool>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-pullagain>
    #[ignore_trace]
    pull_again: Rc<Cell<bool>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-pulling>
    #[ignore_trace]
    pulling: Rc<Cell<bool>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-strategysizealgorithm>
    strategy_size_algorithm: GcCell<Option<SizeAlgorithm>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-strategyhwm>
    #[ignore_trace]
    strategy_high_water_mark: Rc<Cell<f64>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-pullalgorithm>
    pull_algorithm: GcCell<Option<PullAlgorithm>>,

    /// <https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-cancelalgorithm>
    cancel_algorithm: GcCell<Option<CancelAlgorithm>>,
}

impl ReadableStreamDefaultController {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>) -> Self {
        Self {
            stream: gc_cell_new(None, ec),
            queue: gc_cell_new(VecDeque::new(), ec),
            queue_total_size: Rc::new(Cell::new(0.0)),
            started: Rc::new(Cell::new(false)),
            close_requested: Rc::new(Cell::new(false)),
            pull_again: Rc::new(Cell::new(false)),
            pulling: Rc::new(Cell::new(false)),
            strategy_size_algorithm: gc_cell_new(None, ec),
            strategy_high_water_mark: Rc::new(Cell::new(0.0)),
            pull_algorithm: gc_cell_new(None, ec),
            cancel_algorithm: gc_cell_new(None, ec),
        }
    }

    fn stream_slot(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<ReadableStream, Types> {
        self.stream.get(ec).ok_or_else(|| {
            ec.new_type_error("ReadableStreamDefaultController is missing its stream")
        })
    }

    fn controller_object(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        self.stream_slot(ec)?
            .controller_object_slot(ec)
            .ok_or_else(|| {
                ec.new_type_error(
                    "ReadableStreamDefaultController is missing its JavaScript object",
                )
            })
    }

    fn queue_is_empty(&self, ec: &mut dyn ExecutionContext<Types>) -> bool {
        self.queue.borrow(ec).is_empty()
    }

    /// <https://streams.spec.whatwg.org/#rs-default-controller-desired-size>
    pub(crate) fn desired_size(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<f64>, Types> {
        // Step 1: "Return ! ReadableStreamDefaultControllerGetDesiredSize(this)."
        self.get_desired_size(ec)
    }

    /// <https://streams.spec.whatwg.org/#rs-default-controller-close>
    pub(crate) fn close(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<(), Types> {
        // Step 1: "If ! ReadableStreamDefaultControllerCanCloseOrEnqueue(this) is false, throw a TypeError exception."
        if !self.can_close_or_enqueue(ec)? {
            return Err(ec.new_type_error("The stream is not in a state that permits close"));
        }

        // Step 2: "Perform ! ReadableStreamDefaultControllerClose(this)."
        self.close_steps(ec)
    }

    /// <https://streams.spec.whatwg.org/#rs-default-controller-enqueue>
    pub(crate) fn enqueue(
        &self,
        chunk: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "If ! ReadableStreamDefaultControllerCanCloseOrEnqueue(this) is false, throw a TypeError exception."
        if !self.can_close_or_enqueue(ec)? {
            return Err(ec.new_type_error("The stream is not in a state that permits enqueue"));
        }

        // Step 2: "Perform ? ReadableStreamDefaultControllerEnqueue(this, chunk)."
        self.enqueue_steps(chunk, ec)
    }

    /// <https://streams.spec.whatwg.org/#rs-default-controller-error>
    pub(crate) fn error(
        &self,
        error: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "Perform ! ReadableStreamDefaultControllerError(this, e)."
        self.error_steps(error, ec)
    }

    /// <https://streams.spec.whatwg.org/#rs-default-controller-private-cancel>
    pub(crate) fn cancel_steps(
        &self,
        reason: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsObject, Types> {
        // Step 1: "Perform ! ResetQueue(this)."
        self.reset_queue(ec);

        let cancel_algorithm = self.cancel_algorithm.borrow(ec).clone();

        // Step 2: "Let result be the result of performing this.[[cancelAlgorithm]], passing reason."
        let result = match cancel_algorithm {
            Some(cancel_algorithm) => match cancel_algorithm.call(reason, ec) {
                Ok(promise) => promise,
                Err(error) => rejected_promise(error, ec)?,
            },
            None => resolved_promise(ec.value_undefined(), ec)?,
        };

        // Step 3: "Perform ! ReadableStreamDefaultControllerClearAlgorithms(this)."
        self.clear_algorithms(ec);

        // Step 4: "Return result."
        Ok(result)
    }

    /// <https://streams.spec.whatwg.org/#rs-default-controller-private-pull>
    pub(crate) fn pull_steps(
        &self,
        read_request: ReadRequest,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "Let stream be this.[[stream]]."
        let stream = self.stream_slot(ec)?;

        // Step 2: "If this.[[queue]] is not empty,"
        if !self.queue_is_empty(ec) {
            let (chunk, should_close_stream) = {
                // Step 2.1: "Let chunk be ! DequeueValue(this)."
                let entry = self
                    .queue
                    .borrow_mut(ec)
                    .pop_front()
                    .expect("queue was checked to be non-empty");
                // The entry has left the queue cell; `get` clones the chunk out
                // of its cell and roots it, so the chunk survives the engine
                // calls below (a `borrow` clone would not).
                let chunk_value = entry.chunk.get(ec);
                {
                    let new_size = self.queue_total_size.get() - entry.size;
                    if new_size <= 0.0 {
                        self.queue_total_size.set(0.0);
                    } else {
                        self.queue_total_size.set(new_size);
                    }
                }

                // Step 2.2: "If this.[[closeRequested]] is true and this.[[queue]] is empty,"
                let should_close_stream =
                    self.close_requested.get() && self.queue.borrow(ec).is_empty();
                (chunk_value, should_close_stream)
            };

            if should_close_stream {
                // Step 2.2.1: "Perform ! ReadableStreamDefaultControllerClearAlgorithms(this)."
                self.clear_algorithms(ec);

                // Step 2.2.2: "Perform ! ReadableStreamClose(stream)."
                readable_stream_close(stream, ec)?;
            } else {
                // Step 2.3: "Otherwise, perform ! ReadableStreamDefaultControllerCallPullIfNeeded(this)."
                self.call_pull_if_needed(ec)?;
            }

            // Step 2.4: "Perform readRequest's chunk steps, given chunk."
            return read_request.chunk_steps(chunk, ec);
        }

        // Step 3.1: "Perform ! ReadableStreamAddReadRequest(stream, readRequest)."
        readable_stream_add_read_request(stream.clone(), read_request, ec)?;

        // Step 3.2: "Perform ! ReadableStreamDefaultControllerCallPullIfNeeded(this)."
        self.call_pull_if_needed(ec)
    }

    /// <https://streams.spec.whatwg.org/#abstract-opdef-readablestreamdefaultcontroller-releasesteps>
    pub(crate) fn release_steps(
        &self,
        _ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "Return."
        Ok(())
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-call-pull-if-needed>
    pub(crate) fn call_pull_if_needed(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "Let shouldPull be ! ReadableStreamDefaultControllerShouldCallPull(controller)."
        let should_pull = self.should_call_pull(ec)?;

        // Step 2: "If shouldPull is false, return."
        if !should_pull {
            return Ok(());
        }

        // Step 3: "If controller.[[pulling]] is true,"
        if self.pulling.get() {
            // Step 3.1: "Set controller.[[pullAgain]] to true."
            self.pull_again.set(true);

            // Step 3.2: "Return."
            return Ok(());
        }

        // Step 4: "Assert: controller.[[pullAgain]] is false."
        debug_assert!(!self.pull_again.get());

        // Step 5: "Set controller.[[pulling]] to true."
        self.pulling.set(true);

        // Step 6: "Let pullPromise be the result of performing controller.[[pullAlgorithm]]."
        let controller_object = self.controller_object(ec)?;
        let pull_algorithm = self.pull_algorithm.borrow(ec).clone();
        let pull_promise: JsObject = match pull_algorithm {
            Some(pull_algorithm) => match pull_algorithm.call(&controller_object, ec) {
                Ok(promise) => promise,
                Err(error) => {
                    // Step 6 (throw -> rejection): "If pullAlgorithm throws, treat it as a
                    // rejected promise. Error the stream immediately (synchronously) rather
                    // than deferring to microtask, so that subsequent reads see the errored
                    // state."
                    self.error_steps(error.clone(), ec)?;
                    rejected_promise(error, ec)?
                }
            },
            None => resolved_promise(ec.value_undefined(), ec)?,
        };

        let pull_js_promise =
            Types::object_as_promise(&pull_promise).ok_or_else(|| ec.value_undefined())?;
        let name_key = ec.property_key_from_str("");
        let on_fulfilled = create_builtin_fn_with_traced_captures(
            ec,
            self.clone(),
            pull_steps_on_fulfilled,
            1,
            name_key.clone(),
            false,
        );
        let on_rejected = create_builtin_fn_with_traced_captures(
            ec,
            self.clone(),
            pull_steps_on_rejected,
            1,
            name_key,
            false,
        );
        let pull_reaction_val =
            ec.perform_promise_then(pull_js_promise, Some(on_fulfilled), Some(on_rejected), None)?;
        let pull_reaction: JsObject = Types::value_as_object(&pull_reaction_val)
            .ok_or_else(|| ec.new_type_error("promise.then returned non-object"))?;
        mark_promise_as_handled(&pull_reaction, ec)?;
        mark_promise_as_handled(&pull_promise, ec)?;
        Ok(())
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-can-close-or-enqueue>
    pub(crate) fn can_close_or_enqueue(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<bool, Types> {
        // Step 1: "Let state be controller.[[stream]].[[state]]."
        let state = self.stream_slot(ec)?.state();

        // Step 2: "If controller.[[closeRequested]] is false and state is \"readable\", return true."
        if !self.close_requested.get() && state == ReadableStreamState::Readable {
            return Ok(true);
        }

        // Step 3: "Otherwise, return false."
        Ok(false)
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-close>
    pub(crate) fn close_steps(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "If ! ReadableStreamDefaultControllerCanCloseOrEnqueue(controller) is false, return."
        if !self.can_close_or_enqueue(ec)? {
            return Ok(());
        }

        // Step 2: "Let stream be controller.[[stream]]."
        let stream = self.stream_slot(ec)?;

        // Step 3: "Set controller.[[closeRequested]] to true."
        self.close_requested.set(true);

        // Step 4: "If controller.[[queue]] is empty,"
        if self.queue_is_empty(ec) {
            // Step 4.1: "Perform ! ReadableStreamDefaultControllerClearAlgorithms(controller)."
            self.clear_algorithms(ec);

            // Step 4.2: "Perform ! ReadableStreamClose(stream)."
            readable_stream_close(stream, ec)?;
        }

        Ok(())
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-enqueue>
    pub(crate) fn enqueue_steps(
        &self,
        chunk: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "If ! ReadableStreamDefaultControllerCanCloseOrEnqueue(controller) is false, return."
        if !self.can_close_or_enqueue(ec)? {
            return Ok(());
        }

        // Step 2: "Let stream be controller.[[stream]]."
        let stream = self.stream_slot(ec)?;

        // Step 3: "If ! IsReadableStreamLocked(stream) is true and ! ReadableStreamGetNumReadRequests(stream) > 0, perform ! ReadableStreamFulfillReadRequest(stream, chunk, false)."
        if stream.is_readable_stream_locked(ec)
            && readable_stream_get_num_read_requests(stream.clone(), ec) > 0
        {
            readable_stream_fulfill_read_request(stream, chunk, false, ec)?;
        } else {
            // Step 4.1: "Let result be the result of performing controller.[[strategySizeAlgorithm]], passing in chunk, and interpreting the result as a completion record."
            let size_algorithm = self.strategy_size_algorithm.get(ec).ok_or_else(|| {
                ec.new_type_error("ReadableStreamDefaultController is missing its size algorithm")
            })?;
            let chunk_size = match size_algorithm.size(&chunk, ec) {
                Ok(chunk_size) => chunk_size,
                Err(error) => {
                    // Step 4.2.1: "Perform ! ReadableStreamDefaultControllerError(controller, result.[[Value]])."
                    self.error_steps(error.clone(), ec)?;

                    // Step 4.2.2: "Return result."
                    return Err(error);
                }
            };

            // Step 4.3: "Let chunkSize be result.[[Value]]."
            // Step 4.4: "Let enqueueResult be EnqueueValueWithSize(controller, chunk, chunkSize)."
            if !chunk_size.is_finite() || chunk_size < 0.0 {
                let error = range_error_value(
                    "queue strategy size must be a finite, non-negative number",
                    ec,
                )?;

                // Step 4.5.1: "Perform ! ReadableStreamDefaultControllerError(controller, enqueueResult.[[Value]])."
                self.error_steps(error.clone(), ec)?;

                // Step 4.5.2: "Return enqueueResult."
                return Err(error);
            }

            self.enqueue_value_with_size(chunk, chunk_size, ec);
        }

        // Step 5: "Perform ! ReadableStreamDefaultControllerCallPullIfNeeded(controller)."
        self.call_pull_if_needed(ec)
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-error>
    pub(crate) fn error_steps(
        &self,
        error: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: "Let stream be controller.[[stream]]."
        let stream = self.stream_slot(ec)?;

        // Step 2: "If stream.[[state]] is not \"readable\", return."
        if stream.state() != ReadableStreamState::Readable {
            return Ok(());
        }

        // Step 3: "Perform ! ResetQueue(controller)."
        self.reset_queue(ec);

        // Step 4: "Perform ! ReadableStreamDefaultControllerClearAlgorithms(controller)."
        self.clear_algorithms(ec);

        // Step 5: "Perform ! ReadableStreamError(stream, e)."
        readable_stream_error(stream, error, ec)?;
        Ok(())
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-get-desired-size>
    pub(crate) fn get_desired_size(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<f64>, Types> {
        // Step 1: "Let state be controller.[[stream]].[[state]]."
        let state = self.stream_slot(ec)?.state();

        // Step 2: "If state is \"errored\", return null."
        if state == ReadableStreamState::Errored {
            return Ok(None);
        }

        // Step 3: "If state is \"closed\", return 0."
        if state == ReadableStreamState::Closed {
            return Ok(Some(0.0));
        }

        // Step 4: "Return controller.[[strategyHWM]] - controller.[[queueTotalSize]]."
        Ok(Some(
            self.strategy_high_water_mark.get() - self.queue_total_size.get(),
        ))
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-has-backpressure>
    pub(crate) fn has_backpressure(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<bool, Types> {
        Ok(!self.should_call_pull(ec)?)
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-should-call-pull>
    fn should_call_pull(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<bool, Types> {
        // Step 1: "Let stream be controller.[[stream]]."
        let stream = self.stream_slot(ec)?;

        // Step 2: "If ! ReadableStreamDefaultControllerCanCloseOrEnqueue(controller) is false, return false."
        if !self.can_close_or_enqueue(ec)? {
            return Ok(false);
        }

        // Step 3: "If controller.[[started]] is false, return false."
        if !self.started.get() {
            return Ok(false);
        }

        // Step 4: "If ! IsReadableStreamLocked(stream) is true and ! ReadableStreamGetNumReadRequests(stream) > 0, return true."
        if stream.is_readable_stream_locked(ec)
            && readable_stream_get_num_read_requests(stream.clone(), ec) > 0
        {
            return Ok(true);
        }

        // Step 5: "Let desiredSize be ! ReadableStreamDefaultControllerGetDesiredSize(controller)."
        let desired_size = self.get_desired_size(ec)?;

        // Step 6: "Assert: desiredSize is not null."
        debug_assert!(desired_size.is_some());

        // Step 7: "If desiredSize > 0, return true."
        if desired_size.unwrap_or(0.0) > 0.0 {
            return Ok(true);
        }

        // Step 8: "Return false."
        Ok(false)
    }

    /// <https://streams.spec.whatwg.org/#readable-stream-default-controller-clear-algorithms>
    fn clear_algorithms(&self, ec: &mut dyn ExecutionContext<Types>) {
        *self.pull_algorithm.borrow_mut(ec) = None;
        *self.cancel_algorithm.borrow_mut(ec) = None;
        *self.strategy_size_algorithm.borrow_mut(ec) = None;
    }

    /// <https://streams.spec.whatwg.org/#enqueue-value-with-size>
    fn enqueue_value_with_size(
        &self,
        chunk: JsValue,
        chunk_size: f64,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        let chunk_cell = gc_cell_new(chunk, ec);
        self.queue.borrow_mut(ec).push_back(QueueEntry {
            chunk: chunk_cell,
            size: chunk_size,
        });
        self.queue_total_size
            .set(self.queue_total_size.get() + chunk_size);
    }

    /// <https://streams.spec.whatwg.org/#reset-queue>
    fn reset_queue(&self, ec: &mut dyn ExecutionContext<Types>) {
        self.queue.borrow_mut(ec).clear();
        self.queue_total_size.set(0.0);
    }
}

/// <https://streams.spec.whatwg.org/#set-up-readable-stream-default-controller>
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_up_readable_stream_default_controller(
    stream: ReadableStream,
    controller: ReadableStreamDefaultController,
    controller_object: &JsObject,
    start_algorithm: StartAlgorithm,
    pull_algorithm: PullAlgorithm,
    cancel_algorithm: CancelAlgorithm,
    high_water_mark: f64,
    size_algorithm: SizeAlgorithm,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: "Assert: stream.[[controller]] is undefined."
    debug_assert!(stream.controller_slot(ec).is_none());

    // Step 2: "Set controller.[[stream]] to stream."
    *controller.stream.borrow_mut(ec) = Some(stream.clone());

    // Step 3: "Perform ! ResetQueue(controller)."
    controller.reset_queue(ec);

    // Step 4: "Set controller.[[started]], controller.[[closeRequested]], controller.[[pullAgain]], and controller.[[pulling]] to false."
    controller.started.set(false);
    controller.close_requested.set(false);
    controller.pull_again.set(false);
    controller.pulling.set(false);

    // Step 5: "Set controller.[[strategySizeAlgorithm]] to sizeAlgorithm and controller.[[strategyHWM]] to highWaterMark."
    *controller.strategy_size_algorithm.borrow_mut(ec) = Some(size_algorithm);
    controller.strategy_high_water_mark.set(high_water_mark);

    // Step 6: "Set controller.[[pullAlgorithm]] to pullAlgorithm."
    *controller.pull_algorithm.borrow_mut(ec) = Some(pull_algorithm);

    // Step 7: "Set controller.[[cancelAlgorithm]] to cancelAlgorithm."
    *controller.cancel_algorithm.borrow_mut(ec) = Some(cancel_algorithm);

    // Step 8: "Set stream.[[controller]] to controller."
    stream.set_controller_slot(
        Some(ReadableStreamController::Default(controller.clone())),
        ec,
    );
    stream.set_controller_object_slot(Some(controller_object.clone()), ec);

    // Step 9: "Let startResult be the result of performing startAlgorithm. (This might throw an exception.)"
    let start_result = start_algorithm.call(controller_object, ec)?;

    // Step 10: "Let startPromise be a promise resolved with startResult."
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let start_promise = ec.promise_resolve(intrinsics.promise.clone(), start_result)?;
    let name_key = ec.property_key_from_str("");
    let on_fulfilled = create_builtin_fn_with_traced_captures(
        ec,
        controller.clone(),
        setup_on_fulfilled,
        1,
        name_key.clone(),
        false,
    );
    let on_rejected = create_builtin_fn_with_traced_captures(
        ec,
        controller,
        setup_on_rejected,
        1,
        name_key,
        false,
    );
    let start_reaction_val = ec.perform_promise_then(
        start_promise.clone(),
        Some(on_fulfilled),
        Some(on_rejected),
        None,
    )?;
    let start_reaction: JsObject = Types::value_as_object(&start_reaction_val)
        .ok_or_else(|| ec.new_type_error("promise.then returned non-object"))?;
    mark_promise_as_handled(&start_reaction, ec)?;
    mark_promise_as_handled(&JsObject::from(start_promise), ec)?;
    Ok(())
}

/// <https://streams.spec.whatwg.org/#set-up-readable-stream-default-controller-from-underlying-source>
pub(crate) fn set_up_readable_stream_default_controller_from_underlying_source(
    stream: ReadableStream,
    underlying_source_object: Option<JsObject>,
    high_water_mark: f64,
    size_algorithm: SizeAlgorithm,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: "Let controller be a new ReadableStreamDefaultController."
    let controller = ReadableStreamDefaultController::new(ec);
    let controller_object = create_interface_instance::<Types, ReadableStreamDefaultController>(
        controller.clone(),
        ec,
    )?;

    // Step 2: "Let startAlgorithm be an algorithm that returns undefined."
    let mut start_algorithm = StartAlgorithm::ReturnUndefined;

    // Step 3: "Let pullAlgorithm be an algorithm that returns a promise resolved with undefined."
    let mut pull_algorithm = PullAlgorithm::ReturnUndefined;

    // Step 4: "Let cancelAlgorithm be an algorithm that returns a promise resolved with undefined."
    let mut cancel_algorithm = CancelAlgorithm::ReturnUndefined;

    // Step 5: "If underlyingSourceDict[\"start\"] exists, then set startAlgorithm to an algorithm which returns the result of invoking underlyingSourceDict[\"start\"] with argument list « controller » and callback this value underlyingSource."
    if let Some(start_method) =
        extract_source_method(underlying_source_object.as_ref(), "start", ec)?
    {
        start_algorithm = StartAlgorithm::JavaScript(start_method);
    }

    // Step 6: "If underlyingSourceDict[\"pull\"] exists, then set pullAlgorithm to an algorithm which returns the result of invoking underlyingSourceDict[\"pull\"] with argument list « controller » and callback this value underlyingSource."
    if let Some(pull_method) = extract_source_method(underlying_source_object.as_ref(), "pull", ec)?
    {
        pull_algorithm = PullAlgorithm::JavaScript(pull_method);
    }

    // Step 7: "If underlyingSourceDict[\"cancel\"] exists, then set cancelAlgorithm to an algorithm which takes an argument reason and returns the result of invoking underlyingSourceDict[\"cancel\"] with argument list « reason » and callback this value underlyingSource."
    if let Some(cancel_method) =
        extract_source_method(underlying_source_object.as_ref(), "cancel", ec)?
    {
        cancel_algorithm = CancelAlgorithm::JavaScript(cancel_method);
    }

    // Step 8: "Perform ? SetUpReadableStreamDefaultController(stream, controller, startAlgorithm, pullAlgorithm, cancelAlgorithm, highWaterMark, sizeAlgorithm)."
    set_up_readable_stream_default_controller(
        stream,
        controller,
        &controller_object,
        start_algorithm,
        pull_algorithm,
        cancel_algorithm,
        high_water_mark,
        size_algorithm,
        ec,
    )
}
/// underlying source object as the callback this value required by the Streams setup algorithm.
pub(crate) fn extract_source_method(
    source_object: Option<&JsObject>,
    name: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<SourceMethod>, Types> {
    let Some(source_object) = source_object else {
        return Ok(None);
    };

    let pk = ec.property_key_from_str(name);
    let value = ExecutionContext::get(ec, source_object.clone(), pk)?;
    if value.is_undefined() {
        return Ok(None);
    }

    let callback = value
        .as_object()
        .ok_or_else(|| ec.new_type_error(&format!("underlying source {name} must be callable")))?;

    let callback_val = <Types as JsTypes>::value_from_object(callback.clone());
    if !ec.is_callable(&callback_val) {
        return Err(ec.new_type_error(&format!("underlying source {name} must be callable")));
    }

    Ok(Some(SourceMethod::new(
        source_object.clone(),
        crate::webidl::Callback::from_object(callback, ec),
        ec,
    )))
}

fn pull_steps_on_fulfilled(
    _args: &[JsValue],
    _this: JsValue,
    captures: &ReadableStreamDefaultController,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    captures.pulling.set(false);
    let should_pull_again = captures.pull_again.get();
    if should_pull_again {
        captures.pull_again.set(false);
        captures.call_pull_if_needed(ec)?;
    }
    Ok(ec.value_undefined())
}

fn pull_steps_on_rejected(
    args: &[JsValue],
    _this: JsValue,
    captures: &ReadableStreamDefaultController,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    captures.error_steps(args.first().cloned().unwrap_or(ec.value_undefined()), ec)?;
    Ok(ec.value_undefined())
}

fn setup_on_fulfilled(
    _args: &[JsValue],
    _this: JsValue,
    captures: &ReadableStreamDefaultController,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    captures.started.set(true);
    debug_assert!(!captures.pulling.get());
    debug_assert!(!captures.pull_again.get());
    captures.call_pull_if_needed(ec)?;
    Ok(ec.value_undefined())
}

fn setup_on_rejected(
    args: &[JsValue],
    _this: JsValue,
    captures: &ReadableStreamDefaultController,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    captures.error_steps(args.first().cloned().unwrap_or(ec.value_undefined()), ec)?;
    Ok(ec.value_undefined())
}
