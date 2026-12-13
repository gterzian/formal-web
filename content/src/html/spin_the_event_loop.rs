//! <https://html.spec.whatwg.org/#spin-the-event-loop>

use std::collections::HashMap;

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

/// The spins the window event loop has registered, in registration order, and
/// the evaluation of step 6.1 of
/// <https://html.spec.whatwg.org/#spin-the-event-loop> against the documents it
/// runs.
pub(crate) struct PendingSpins {
    spins: Vec<Spin>,
}

impl PendingSpins {
    pub(crate) fn new() -> Self {
        Self { spins: Vec::new() }
    }

    /// Registers `spin`, returning whether its condition goal already holds,
    /// in which case the caller queues step 6.2's task instead of leaving the
    /// spin pending.
    pub(crate) fn register(
        &mut self,
        spin: Spin,
        documents: &HashMap<DocumentId, ContentDocument>,
    ) -> bool {
        // Step 6.1: Wait until the condition goal is met.
        if goal_met(spin, documents) {
            return true;
        }
        self.spins.push(spin);
        false
    }

    /// Evaluates every pending spin `event` can wake, removing the ones whose
    /// goal now holds (the caller queues step 6.2's task for each) and the ones
    /// whose document is gone.
    pub(crate) fn notify(
        &mut self,
        event: SpinEvent,
        documents: &HashMap<DocumentId, ContentDocument>,
    ) -> Vec<Spin> {
        let mut resumed = Vec::new();
        let mut index = 0;
        while index < self.spins.len() {
            let spin = self.spins[index];
            if !spin.wakes_on(event) {
                index += 1;
                continue;
            }
            self.spins.remove(index);
            if matches!(event, SpinEvent::DocumentDestroyed { .. }) {
                // The document is gone, so the algorithm the spin would resume
                // has nothing left to run for.
                continue;
            }
            // Step 6.1: Wait until the condition goal is met.
            if !goal_met(spin, documents) {
                self.spins.insert(index, spin);
                index += 1;
                continue;
            }
            resumed.push(spin);
        }
        resumed
    }
}

fn goal_met(spin: Spin, documents: &HashMap<DocumentId, ContentDocument>) -> bool {
    documents
        .get(&spin.document_id())
        .is_some_and(|content_document| spin.goal_met(content_document))
}
