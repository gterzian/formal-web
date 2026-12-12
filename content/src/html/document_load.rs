use std::collections::HashSet;

use ipc_messages::content::ImageElementId;

/// <https://html.spec.whatwg.org/#delay-the-load-event>
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LoadEventDelayHolder {
    Script { script_id: u64 },
    StyleSheet { request_id: usize },
    Image { element_id: ImageElementId },
}

/// A document's script-blocking style sheets and load event delays, the two
/// sets "the end" steps 7 and 10 check and the document's own hooks modify.
/// Cloned into the `ContentDocument` and its `DocumentProviders`, both on the
/// content main thread.
pub(crate) struct DocumentLoadState {
    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    script_blocking_style_sheets: HashSet<LoadEventDelayHolder>,
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    load_event_delays: HashSet<LoadEventDelayHolder>,
}

impl DocumentLoadState {
    pub(crate) fn new() -> Self {
        Self {
            script_blocking_style_sheets: HashSet::new(),
            load_event_delays: HashSet::new(),
        }
    }

    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    pub(crate) fn delay_the_load_event(&mut self, holder: LoadEventDelayHolder) {
        self.load_event_delays.insert(holder);
    }

    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    pub(crate) fn add_script_blocking_style_sheet(&mut self, holder: LoadEventDelayHolder) {
        if !self.script_blocking_style_sheets.insert(holder) {
            return;
        }
        // A script-blocking style sheet also delays the load event.
        self.load_event_delays.insert(holder);
    }

    /// Releases a script-blocking style sheet the fetch of which settled, and
    /// returns whether it was still delaying the load event.
    /// <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
    pub(crate) fn settle_script_blocking_style_sheet(
        &mut self,
        holder: LoadEventDelayHolder,
    ) -> bool {
        self.script_blocking_style_sheets.remove(&holder);
        self.release_the_load_event(holder)
    }

    /// Releases `holder` from both sets.  A holder that is not held (an abort
    /// and a completion path both releasing it) is a no-op.
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    pub(crate) fn release_the_load_event(&mut self, holder: LoadEventDelayHolder) -> bool {
        self.script_blocking_style_sheets.remove(&holder);
        self.load_event_delays.remove(&holder)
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
