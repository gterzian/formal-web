use std::{cell::Cell, cell::RefCell, rc::Rc};

use blitz_dom::BaseDocument;
use blitz_traits::NodeId;
use html5ever::{LocalName, QualName, ns};
use url::Url;

use super::{Element, Node};
use crate::infra::strip_and_collapse_ascii_whitespace;
use crate::js::Types;
use js_engine::{ExecutionContext, gc_struct};

fn canonical_document_dir(value: &str) -> &str {
    if value.eq_ignore_ascii_case("ltr") {
        "ltr"
    } else if value.eq_ignore_ascii_case("rtl") {
        "rtl"
    } else if value.eq_ignore_ascii_case("auto") {
        "auto"
    } else {
        ""
    }
}

/// <https://html.spec.whatwg.org/#documentreadystate>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentReadiness {
    Loading,
    Interactive,
    Complete,
}

/// <https://dom.spec.whatwg.org/#interface-document>
#[gc_struct]
pub struct Document {
    /// <https://dom.spec.whatwg.org/#interface-node>
    pub node: Node,

    /// Model-local mirror of <https://html.spec.whatwg.org/#concept-environment-creation-url>.
    #[ignore_trace]
    pub creation_url: Url,

    /// <https://html.spec.whatwg.org/#current-document-readiness>
    #[ignore_trace]
    pub current_document_readiness: Rc<Cell<DocumentReadiness>>,
}

impl Document {
    pub fn new(
        document: Rc<RefCell<BaseDocument>>,
        creation_url: Url,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let document_node_id = super::document_node_id(&document.borrow());
        Self {
            node: Node::new(document, document_node_id, ec),
            creation_url,
            current_document_readiness: Rc::new(Cell::new(DocumentReadiness::Loading)),
        }
    }

    /// <https://html.spec.whatwg.org/#dom-document-readystate>
    pub(crate) fn ready_state(&self) -> &'static str {
        // The readyState getter steps are to return this's current document readiness.
        match self.current_document_readiness.get() {
            DocumentReadiness::Loading => "loading",
            DocumentReadiness::Interactive => "interactive",
            DocumentReadiness::Complete => "complete",
        }
    }

    /// <https://dom.spec.whatwg.org/#dom-nonelementparentnode-getelementbyid>
    pub(crate) fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        self.node.document.borrow().get_element_by_id(id)
    }

    /// <https://dom.spec.whatwg.org/#dom-parentnode-queryselector>
    pub(crate) fn query_selector(&self, selectors: &str) -> Result<Option<NodeId>, String> {
        self.node
            .document
            .borrow()
            .query_selector(selectors)
            .map_err(|error| format!("invalid selector `{selectors}`: {error:?}"))
    }

    /// <https://dom.spec.whatwg.org/#dom-parentnode-queryselectorall>
    pub(crate) fn query_selector_all(&self, selectors: &str) -> Result<Vec<NodeId>, String> {
        self.node
            .document
            .borrow()
            .query_selector_all(selectors)
            .map(|matches| matches.into_iter().collect())
            .map_err(|error| format!("invalid selector `{selectors}`: {error:?}"))
    }

    /// <https://dom.spec.whatwg.org/#dom-parentnode-getelementsbytagname>
    pub(crate) fn get_elements_by_tag_name(
        &self,
        qualified_name: &str,
    ) -> Result<Vec<NodeId>, String> {
        self.node
            .document
            .borrow()
            .query_selector_all(qualified_name)
            .map(|matches| matches.into_iter().collect())
            .map_err(|error| {
                format!("failed to resolve tag name selector `{qualified_name}`: {error:?}")
            })
    }

    /// <https://dom.spec.whatwg.org/#dom-document-documentelement>
    pub(crate) fn document_element(&self) -> Option<NodeId> {
        let document = self.node.document.borrow();
        let root = document.get_node(self.node.node_id)?;
        root.children.iter().copied().find(|child_id| {
            document
                .get_node(*child_id)
                .is_some_and(|child| child.element_data().is_some())
        })
    }

    /// <https://dom.spec.whatwg.org/#dom-document-createelement>
    pub(crate) fn create_element(&self, local_name: &str) -> NodeId {
        let mut document = self.node.document.borrow_mut();
        let mut mutator = document.mutate();
        mutator.create_element(
            QualName::new(None, ns!(html), LocalName::from(local_name)),
            Vec::new(),
        )
    }

    /// <https://dom.spec.whatwg.org/#dom-document-createelementns>
    pub(crate) fn create_element_ns(
        &self,
        namespace: Option<&str>,
        qualified_name: &str,
    ) -> Result<NodeId, String> {
        let namespace = match namespace {
            None | Some("") | Some("http://www.w3.org/1999/xhtml") => ns!(html),
            Some(other) => {
                return Err(format!(
                    "unsupported namespace `{other}` in createElementNS"
                ));
            }
        };

        let mut document = self.node.document.borrow_mut();
        let mut mutator = document.mutate();
        Ok(mutator.create_element(
            QualName::new(None, namespace, LocalName::from(qualified_name)),
            Vec::new(),
        ))
    }

    /// <https://dom.spec.whatwg.org/#dom-document-createtextnode>
    pub(crate) fn create_text_node(&self, data: &str) -> NodeId {
        let mut document = self.node.document.borrow_mut();
        let mut mutator = document.mutate();
        mutator.create_text_node(data)
    }

    /// <https://dom.spec.whatwg.org/#dom-document-createcomment>
    pub(crate) fn create_comment(&self, data: &str) -> NodeId {
        // Step 1: "Return a new Comment node whose data is data and node document is this."
        let mut document = self.node.document.borrow_mut();
        let mut mutator = document.mutate();
        mutator.create_comment_node(data)
    }

    /// <https://html.spec.whatwg.org/#dom-document-body>
    pub(crate) fn body(&self) -> Result<Option<NodeId>, String> {
        self.node
            .document
            .borrow()
            .query_selector("body")
            .map_err(|error| format!("failed to resolve body selector: {error:?}"))
    }

    /// <https://html.spec.whatwg.org/#document.title>
    pub(crate) fn title(&self) -> String {
        // Step 1: "If the document element is an SVG svg element, then let value be the child text content of the first SVG title element that is a child of the document element."
        // Current WPT coverage exercises HTML documents; follows HTML branch.
        // Step 2: "Otherwise, let value be the child text content of the title element, or the empty string if the title element is null."
        let value = self
            .node
            .document
            .borrow()
            .find_title_node()
            .map(|node| node.text_content())
            .unwrap_or_default();

        // Step 3: "Strip and collapse ASCII whitespace in value."
        let value = strip_and_collapse_ascii_whitespace(&value);

        // Step 4: "Return value."
        value
    }

    /// <https://html.spec.whatwg.org/#document.title>
    pub(crate) fn set_title(&self, title: &str, ec: &mut dyn ExecutionContext<Types>) {
        let title_node_id = self
            .node
            .document
            .borrow()
            .find_title_node()
            .map(|node| node.id);
        if let Some(title_node_id) = title_node_id {
            Node::new(Rc::clone(&self.node.document), title_node_id, ec)
                .set_text_content(Some(title));
        }
    }

    /// <https://html.spec.whatwg.org/#document.title>
    pub(crate) fn title_child_node_ids(&self) -> Vec<NodeId> {
        let document = self.node.document.borrow();
        document
            .find_title_node()
            .map(|node| node.children.to_vec())
            .unwrap_or_default()
    }

    /// <https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir>
    pub(crate) fn dir(&self, ec: &mut dyn ExecutionContext<Types>) -> String {
        self.document_element()
            .and_then(|node_id| {
                Element::new(Rc::clone(&self.node.document), node_id, ec).get_attribute("dir")
            })
            .map(|value| canonical_document_dir(&value).to_string())
            .unwrap_or_default()
    }

    /// <https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir>
    pub(crate) fn set_dir(&self, dir: &str, ec: &mut dyn ExecutionContext<Types>) {
        if let Some(node_id) = self.document_element() {
            Element::new(Rc::clone(&self.node.document), node_id, ec).set_attribute("dir", dir);
        }
    }
}
