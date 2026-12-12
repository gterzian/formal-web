//! <https://html.spec.whatwg.org/#spin-the-event-loop>

use ipc_messages::content::DocumentId;

use crate::{ContentDocument, DeferredScriptState};

/// <https://html.spec.whatwg.org/#spin-the-event-loop>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spin {
    ExecuteDeferredScripts { document_id: DocumentId },
    AsyncScripts { document_id: DocumentId },
    LoadEventDelays { document_id: DocumentId },
}

impl Spin {
    pub(crate) fn document_id(self) -> DocumentId {
        match self {
            Self::ExecuteDeferredScripts { document_id }
            | Self::AsyncScripts { document_id }
            | Self::LoadEventDelays { document_id } => document_id,
        }
    }

    /// Whether `event` can change this spin's goal.
    pub(crate) fn wakes_on(self, event: SpinEvent) -> bool {
        if self.document_id() != event.document_id() {
            return false;
        }
        match self {
            Self::ExecuteDeferredScripts { .. } => matches!(
                event,
                SpinEvent::ScriptReady { .. }
                    | SpinEvent::StyleSheetSettled { .. }
                    | SpinEvent::DocumentDestroyed { .. }
            ),
            // Note: The list of scripts that will execute in order as soon as
            // possible is not modeled, so a script's readiness is the only
            // reported input besides the document's destruction.
            Self::AsyncScripts { .. } => matches!(
                event,
                SpinEvent::ScriptReady { .. } | SpinEvent::DocumentDestroyed { .. }
            ),
            Self::LoadEventDelays { .. } => matches!(
                event,
                SpinEvent::LoadEventDelayReleased { .. } | SpinEvent::DocumentDestroyed { .. }
            ),
        }
    }

    /// Whether the condition goal this spin waits on holds in `content_document`.
    pub(crate) fn goal_met(self, content_document: &ContentDocument) -> bool {
        match self {
            Self::ExecuteDeferredScripts { .. } => {
                let head_is_ready =
                    content_document
                        .deferred_scripts
                        .first()
                        .is_some_and(|script| {
                            !matches!(script.state, DeferredScriptState::ExternalPending { .. })
                        });
                head_is_ready
                    && !content_document
                        .load_state
                        .borrow()
                        .has_script_blocking_style_sheet()
            }
            // Note: The list of scripts that will execute in order as soon as
            // possible is not modeled.
            Self::AsyncScripts { .. } => content_document.async_scripts.is_empty(),
            Self::LoadEventDelays { .. } => {
                !content_document.load_state.borrow().has_load_event_delay()
            }
        }
    }
}

/// A change a spinning algorithm waits for, reported by the handler that made
/// it: a script's fetch, a script-blocking style sheet, a load event delay, or
/// the document's own destruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpinEvent {
    ScriptReady { document_id: DocumentId },
    StyleSheetSettled { document_id: DocumentId },
    LoadEventDelayReleased { document_id: DocumentId },
    DocumentDestroyed { document_id: DocumentId },
}

impl SpinEvent {
    pub(crate) fn document_id(self) -> DocumentId {
        match self {
            Self::ScriptReady { document_id }
            | Self::StyleSheetSettled { document_id }
            | Self::LoadEventDelayReleased { document_id }
            | Self::DocumentDestroyed { document_id } => document_id,
        }
    }
}
