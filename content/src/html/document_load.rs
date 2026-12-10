use std::collections::HashSet;
use std::fmt;

use ipc_messages::content::{DocumentId, ImageElementId};
use verification::{TLATracer, TraceSender};

/// <https://html.spec.whatwg.org/#current-document-readiness>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DocumentReadiness {
    #[default]
    Loading,
    Interactive,
    Complete,
}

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

    /// The name the Navigation trace records this spin's kind under.
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::ExecuteDeferredScripts { .. } => "ExecuteDeferredScripts",
            Self::AsyncScripts { .. } => "AsyncScripts",
            Self::LoadEventDelays { .. } => "LoadEventDelays",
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
            // Note: Both async script sets are empty until async scripts are
            // modeled, so only the document's destruction can end this spin.
            Self::AsyncScripts { .. } => matches!(event, SpinEvent::DocumentDestroyed { .. }),
            Self::LoadEventDelays { .. } => matches!(
                event,
                SpinEvent::LoadEventDelayReleased { .. } | SpinEvent::DocumentDestroyed { .. }
            ),
        }
    }
}

/// An input that can satisfy a pending [`Spin`]'s goal, reported by the
/// handler that changed it: a script's fetch, a script-blocking style sheet,
/// a load event delay, or the document's own destruction.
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

/// <https://html.spec.whatwg.org/#delay-the-load-event>
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LoadEventDelayHolder {
    Script { script_id: u64 },
    StyleSheet { request_id: usize },
    Image { element_id: ImageElementId },
}

impl LoadEventDelayHolder {
    /// The holder kind the Navigation trace records.
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::Script { .. } => "Script",
            Self::StyleSheet { .. } => "StyleSheet",
            Self::Image { .. } => "Image",
        }
    }
}

impl fmt::Display for LoadEventDelayHolder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Script { script_id } => write!(formatter, "script-{script_id}"),
            Self::StyleSheet { request_id } => write!(formatter, "style-{request_id}"),
            Self::Image { element_id } => write!(formatter, "image-{element_id}"),
        }
    }
}

/// A document's script-blocking style sheets and load event delays: the two
/// sets "the end" steps 7 and 10 read, which the document's own hooks can also
/// add to and release.  Cloned into the `ContentDocument` and its
/// `DocumentProviders`, which run on the content main thread.
pub(crate) struct DocumentLoadState {
    document_id: DocumentId,
    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    script_blocking_style_sheets: HashSet<LoadEventDelayHolder>,
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    load_event_delays: HashSet<LoadEventDelayHolder>,
    tracer: TLATracer,
}

impl DocumentLoadState {
    pub(crate) fn new(document_id: DocumentId, trace_sender: Option<TraceSender>) -> Self {
        Self {
            document_id,
            script_blocking_style_sheets: HashSet::new(),
            load_event_delays: HashSet::new(),
            tracer: TLATracer::new("Navigation", "formal-web:content", trace_sender),
        }
    }

    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    pub(crate) fn delay_the_load_event(&mut self, holder: LoadEventDelayHolder) {
        if self.load_event_delays.insert(holder) {
            verification::tla_log!(
                self.tracer,
                "DelayTheLoadEvent",
                self.document_id,
                holder.kind(),
                holder
            );
        }
    }

    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    pub(crate) fn add_script_blocking_style_sheet(&mut self, holder: LoadEventDelayHolder) {
        if !self.script_blocking_style_sheets.insert(holder) {
            return;
        }
        // A script-blocking style sheet also delays the load event; the trace
        // records both effects with this one event.
        self.load_event_delays.insert(holder);
        verification::tla_log!(self.tracer, "StyleSheetBlocking", self.document_id, holder);
    }

    /// Releases a script-blocking style sheet the fetch of which settled, and
    /// returns whether it was still delaying the load event.
    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    pub(crate) fn settle_script_blocking_style_sheet(
        &mut self,
        holder: LoadEventDelayHolder,
    ) -> bool {
        if self.script_blocking_style_sheets.remove(&holder) {
            verification::tla_log!(self.tracer, "StyleSheetSettled", self.document_id, holder);
        }
        self.release_the_load_event(holder)
    }

    /// Releases `holder` from both sets.  A holder that is not held (an abort
    /// and a completion path both releasing it) is a no-op.
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    pub(crate) fn release_the_load_event(&mut self, holder: LoadEventDelayHolder) -> bool {
        self.script_blocking_style_sheets.remove(&holder);
        if !self.load_event_delays.remove(&holder) {
            return false;
        }
        verification::tla_log!(
            self.tracer,
            "ReleaseLoadEventDelay",
            self.document_id,
            holder
        );
        true
    }

    /// Whether anything delays the document's load event.
    /// <https://html.spec.whatwg.org/#the-end>
    pub(crate) fn has_load_event_delay(&self) -> bool {
        !self.load_event_delays.is_empty()
    }

    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    pub(crate) fn has_script_blocking_style_sheet(&self) -> bool {
        !self.script_blocking_style_sheets.is_empty()
    }
}
