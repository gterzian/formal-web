use js_engine::gc_struct;

use crate::dom::event::{Event, HasEvent};

/// <https://w3c.github.io/IndexedDB/#idbversionchangeevent>
#[gc_struct]
pub(crate) struct IdbVersionChangeEvent {
    /// <https://dom.spec.whatwg.org/#interface-event>
    pub(crate) event: Event,

    /// <https://w3c.github.io/IndexedDB/#dom-idbversionchangeevent-oldversion>
    #[ignore_trace]
    pub(crate) old_version: u64,

    /// <https://w3c.github.io/IndexedDB/#dom-idbversionchangeevent-newversion>
    #[ignore_trace]
    pub(crate) new_version: Option<u64>,
}

impl IdbVersionChangeEvent {
    /// <https://w3c.github.io/IndexedDB/#dom-idbversionchangeevent-oldversion>
    pub(crate) fn old_version(&self) -> u64 {
        // The oldVersion getter steps are to return the value it was initialized to. It represents the previous version of the database.
        self.old_version
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbversionchangeevent-newversion>
    pub(crate) fn new_version(&self) -> Option<u64> {
        // The newVersion getter steps are to return the value it was initialized to. It represents the new version of the database, or null if the database is being deleted. See the steps to upgrade a database.
        self.new_version
    }
}

impl HasEvent for IdbVersionChangeEvent {
    fn event(&self) -> &Event {
        &self.event
    }

    fn event_mut(&mut self) -> &mut Event {
        &mut self.event
    }
}
