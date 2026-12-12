use log::{error, warn};
use std::{
    borrow::Cow,
    cell::{Cell, Ref, RefCell, RefMut},
};

use blitz_dom::node::Attribute;
use blitz_dom::{BaseDocument, DocumentMutator, HtmlParserProvider, Node};
use blitz_traits::NodeId;
use html5ever::{
    ParseOpts, QualName,
    tendril::{StrTendril, TendrilSink},
    tokenizer::TokenizerOpts,
    tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeBuilderOpts, TreeSink},
};

use crate::html::EnvironmentSettingsObject;

fn html5ever_to_blitz_attr(attr: html5ever::Attribute) -> Attribute {
    Attribute {
        name: attr.name,
        value: attr.value.to_string(),
    }
}

#[derive(Copy, Clone, Default)]
/// <https://html.spec.whatwg.org/#html-parser>
pub struct JsHtmlParserProvider;

impl HtmlParserProvider for JsHtmlParserProvider {
    fn parse_inner_html<'m2, 'doc2>(
        &self,
        mutr: &'m2 mut DocumentMutator<'doc2>,
        element_id: NodeId,
        html: &str,
    ) {
        JsTreeSink::parse_inner_html_into_mutator(mutr, element_id, html);
    }
}

/// <https://html.spec.whatwg.org/#parse-html-from-a-string>
pub struct JsTreeSink<'m, 'doc> {
    document_mutator: RefCell<&'m mut DocumentMutator<'doc>>,
    errors: RefCell<Vec<Cow<'static, str>>>,
    quirks_mode: Cell<QuirksMode>,
}

impl<'m, 'doc> JsTreeSink<'m, 'doc> {
    fn mutr(&self) -> RefMut<'_, &'m mut DocumentMutator<'doc>> {
        self.document_mutator.borrow_mut()
    }

    pub fn new(mutr: &'m mut DocumentMutator<'doc>) -> Self {
        Self {
            document_mutator: RefCell::new(mutr),
            errors: RefCell::new(Vec::new()),
            quirks_mode: Cell::new(QuirksMode::NoQuirks),
        }
    }

    pub fn parse_into_mutator<'a, 'd>(mutr: &'a mut DocumentMutator<'d>, html: &str) {
        let sink = JsTreeSink::new(mutr);
        let opts = ParseOpts {
            tokenizer: TokenizerOpts::default(),
            tree_builder: TreeBuilderOpts {
                exact_errors: false,
                scripting_enabled: true,
                iframe_srcdoc: false,
                drop_doctype: true,
                quirks_mode: QuirksMode::NoQuirks,
            },
        };
        html5ever::parse_document(sink, opts)
            .from_utf8()
            .read_from(&mut html.as_bytes())
            .unwrap();
    }

    pub fn parse_inner_html_into_mutator<'a, 'd>(
        mutr: &'a mut DocumentMutator<'d>,
        element_id: NodeId,
        html: &str,
    ) {
        let sink = JsTreeSink::new(mutr);
        let opts = ParseOpts {
            tokenizer: TokenizerOpts::default(),
            tree_builder: TreeBuilderOpts {
                exact_errors: false,
                scripting_enabled: false,
                iframe_srcdoc: false,
                drop_doctype: true,
                quirks_mode: QuirksMode::NoQuirks,
            },
        };
        html5ever::driver::parse_fragment_for_element(sink, opts, element_id, false, None)
            .from_utf8()
            .read_from(&mut html.as_bytes())
            .unwrap();

        let fragment_root_id = mutr
            .last_child_id(crate::dom::document_node_id(mutr.doc))
            .unwrap();
        let child_ids = mutr.child_ids(fragment_root_id);
        mutr.append_children(element_id, &child_ids);
        mutr.remove_node(fragment_root_id);
        // The fragment root is parser-internal: its children moved to the
        // target element and no wrapper can exist for it, so it is freed here
        // rather than left for the detached-node drain, which only sees nodes
        // recorded with `queue_detached_candidates`.
        mutr.drop_detached_subtree(fragment_root_id);
    }
}

impl<'m, 'doc> TreeSink for JsTreeSink<'m, 'doc> {
    type Output = ();
    type Handle = NodeId;
    type ElemName<'a>
        = Ref<'a, QualName>
    where
        Self: 'a;

    fn finish(self) -> Self::Output {}

    fn parse_error(&self, msg: Cow<'static, str>) {
        self.errors.borrow_mut().push(msg);
    }

    fn get_document(&self) -> Self::Handle {
        crate::dom::document_node_id(self.mutr().doc)
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        Ref::map(self.document_mutator.borrow(), |docm| {
            docm.element_name(*target)
                .expect("TreeSink::elem_name requires an element node")
        })
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<html5ever::Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        let attrs = attrs.into_iter().map(html5ever_to_blitz_attr).collect();
        self.mutr().create_element(name, attrs)
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.mutr().create_comment_node(&text)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.mutr().create_comment_node("")
    }

    fn append(&self, parent_id: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(id) => self.mutr().append_children(*parent_id, &[id]),
            NodeOrText::AppendText(text) => {
                let last_child_id = self.mutr().last_child_id(*parent_id);
                let appended = if let Some(last_child_id) = last_child_id {
                    self.mutr()
                        .append_text_to_node(last_child_id, &text)
                        .is_ok()
                } else {
                    false
                };
                if !appended {
                    let child_id = self.mutr().create_text_node(&text);
                    self.mutr().append_children(*parent_id, &[child_id]);
                }
            }
        }
    }

    fn append_before_sibling(&self, sibling_id: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(id) => self.mutr().insert_nodes_before(*sibling_id, &[id]),
            NodeOrText::AppendText(text) => {
                let previous_sibling_id = self.mutr().previous_sibling_id(*sibling_id);
                let appended = if let Some(previous_sibling_id) = previous_sibling_id {
                    self.mutr()
                        .append_text_to_node(previous_sibling_id, &text)
                        .is_ok()
                } else {
                    false
                };
                if !appended {
                    let child_id = self.mutr().create_text_node(&text);
                    self.mutr().insert_nodes_before(*sibling_id, &[child_id]);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        if self.mutr().node_has_parent(*element) {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        *target
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.quirks_mode.set(mode);
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<html5ever::Attribute>) {
        let attrs = attrs.into_iter().map(html5ever_to_blitz_attr).collect();
        self.mutr().add_attrs_if_missing(*target, attrs);
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.mutr().remove_node(*target);
    }

    fn reparent_children(&self, old_parent_id: &Self::Handle, new_parent_id: &Self::Handle) {
        self.mutr()
            .reparent_children(*old_parent_id, *new_parent_id);
    }
}

pub enum PendingParserScript {
    External {
        src: String,
        is_async: bool,
        is_defer: bool,
    },
    Inline {
        source: String,
    },
}

fn normalized_script_type(script_type: &str) -> String {
    script_type
        .split(';')
        .next()
        .unwrap_or(script_type)
        .trim()
        .to_ascii_lowercase()
}

fn is_classic_javascript_type(script_type: &str) -> bool {
    matches!(
        script_type,
        "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "text/ecmascript"
            | "application/x-javascript"
            | "text/jscript"
            | "text/livescript"
    )
}

pub fn parse_html_into_document(
    document: &mut BaseDocument,
    html: &str,
) -> Vec<PendingParserScript> {
    {
        let mut mutator = document.mutate();
        JsTreeSink::parse_into_mutator(&mut mutator, html);
    }

    let mut scripts = Vec::new();
    document.visit(|node_id, node: &Node| {
        if !node
            .data
            .is_element_with_tag_name(&blitz_dom::local_name!("script"))
        {
            return;
        }
        scripts.push(node_id);
    });

    scripts
        .into_iter()
        .filter_map(|node_id| parser_script_for_node(document, node_id))
        .collect()
}

pub fn execute_parser_scripts(
    settings: &mut EnvironmentSettingsObject,
    scripts: Vec<PendingParserScript>,
) -> Result<(), String> {
    for script in scripts {
        match script {
            PendingParserScript::External { src, .. } => {
                warn!("external script fetch is not implemented yet: {src}");
            }
            PendingParserScript::Inline { source } => {
                if let Err(error) = settings.evaluate_script(&source) {
                    error!("[parser script] content error: {error}");
                }
            }
        }
    }

    Ok(())
}

fn parser_script_for_node(document: &BaseDocument, node_id: NodeId) -> Option<PendingParserScript> {
    let node = document.get_node(node_id)?;
    let element = node.element_data()?;
    if let Some(script_type) = element.attr(blitz_dom::local_name!("type")) {
        let script_type = normalized_script_type(script_type);
        if script_type == "module" || !is_classic_javascript_type(&script_type) {
            return None;
        }
    }
    if let Some(src) = element.attr(blitz_dom::local_name!("src")) {
        return Some(PendingParserScript::External {
            src: src.to_owned(),
            is_async: element.attr(blitz_dom::local_name!("async")).is_some(),
            is_defer: element.attr(blitz_dom::local_name!("defer")).is_some(),
        });
    }
    let source = node.text_content();
    if source.trim().is_empty() {
        return None;
    }

    Some(PendingParserScript::Inline { source })
}
