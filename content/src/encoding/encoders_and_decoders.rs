//! <https://encoding.spec.whatwg.org/#encoders-and-decoders>

use std::collections::VecDeque;

/// <https://encoding.spec.whatwg.org/#error-mode>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorMode {
    Replacement,
    Fatal,
}

pub(crate) enum HandlerResult<T> {
    Finished,
    Items(Vec<T>),
    Error,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessResult {
    Continue,
    Finished,
    Error,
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
    // Note: The "html" error mode is not modeled: the UTF-8 encoder runs with
    // "fatal" and decoders run with "replacement" or "fatal".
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
        HandlerResult::Error => match mode {
            // "replacement": Push U+FFFD (�) to output.
            ErrorMode::Replacement => output.push(H::replacement_item()),
            // "fatal": Return result.
            ErrorMode::Fatal => return ProcessResult::Error,
        },
        HandlerResult::Continue => {}
    }
    // Step 8: Return continue.
    ProcessResult::Continue
}
