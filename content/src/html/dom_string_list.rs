use js_engine::gc_struct;

use crate::webidl::DOMString;

/// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#domstringlist>
#[gc_struct]
pub(crate) struct DOMStringList {
    #[ignore_trace]
    list: Vec<DOMString>,
}

impl DOMStringList {
    pub(crate) fn new(list: Vec<DOMString>) -> Self {
        Self { list }
    }

    pub(crate) fn values(&self) -> &[DOMString] {
        &self.list
    }

    /// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-length>
    pub(crate) fn length(&self) -> u32 {
        // The length getter steps are to return this's associated list's size.
        self.list.len() as u32
    }

    /// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-item>
    pub(crate) fn item(&self, index: u32) -> Option<&DOMString> {
        // The item(index) method steps are to return the indexth item in this's associated list, or null if index plus one is greater than this's associated list's size.
        self.list.get(index as usize)
    }

    /// <https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-contains>
    pub(crate) fn contains(&self, value: &DOMString) -> bool {
        // The contains(string) method steps are to return true if this's associated list contains string, and false otherwise.
        self.list.iter().any(|item| item == value)
    }
}
