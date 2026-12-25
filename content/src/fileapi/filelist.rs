//! <https://w3c.github.io/FileAPI/#filelist-section>

use js_engine::gc::GcCell;
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext};

use crate::fileapi::File;
use crate::js::Types;

/// <https://w3c.github.io/FileAPI/#dfn-filelist>
#[gc_struct]
pub(crate) struct FileList {
    entries: GcCell<Vec<File>>,
}

impl FileList {
    pub(crate) fn length(&self, ec: &mut dyn ExecutionContext<Types>) -> usize {
        self.entries.borrow(ec).len()
    }

    /// <https://w3c.github.io/FileAPI/#dfn-item>
    pub(crate) fn item(
        &self,
        index: u32,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<File>, Types> {
        // must return the indexth File object in the FileList. If there is no
        // indexth File object in the FileList, then this method must return
        // null. index must be treated by user agents as value for the position
        // of a File object in the FileList, with 0 representing the first file.
        Ok(self.entries.borrow(ec).get(index as usize).cloned())
    }
}
