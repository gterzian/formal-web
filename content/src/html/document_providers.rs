//! The service providers one content document hands to `blitz-dom`: its
//! `MutationHooks` (the HTML DOM tree steps in `dom_trees.rs`) and its
//! `ResourceHooks` (the subresource fetches).  The mutation hooks enter the
//! `<img>` processing model in `images_processing_model.rs`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use blitz_dom::resource::{Resource, ResourceLoadResponse};
use blitz_dom::{BaseDocument, DocumentEvent, FontFaceOverrides, ResourceHooks, ResourceRequest};
use blitz_traits::NodeId;
use blitz_traits::net::Bytes;
use ipc_messages::content::{
    Command, DocumentFetchId, DocumentId, Event as ContentEvent, EventLoopId, ImageElementId,
    ImageEvent, NavigableId, ResourcePartitionKey,
};
use ipc_messages::network::Request as NetworkRequest;
use log::error;
use style::stylesheets::Origin;
use url::Url;

use crate::fetch::{FetchContext, InternalFetchRequest, fetch};
use crate::html::document_load::{DocumentLoadState, LoadEventDelayHolder};
use crate::html::images_processing_model::{ImageFetchSink, ImageRegistry, draws_an_embed_layer};
use crate::js::{RealmJob, RealmJobQueue};
use crate::{LocalContentStateRef, PendingNetworkHandler};

/// A subresource fetch the content process started in response to a
/// `blitz-dom` hook or an image mutation.
#[derive(Clone, Debug)]
pub(crate) enum AssetRequest {
    /// A `<link rel=stylesheet>` stylesheet.
    Stylesheet {
        node_id: NodeId,
        url: String,
        request_id: Option<usize>,
    },
    /// An `@import` stylesheet.
    StylesheetImport { url: String },
    /// An `@font-face` font.
    Font {
        overrides: FontFaceOverrides,
        url: String,
    },
    /// An image the document's layout-time loader asked for (a CSS
    /// `background-image`/`mask-image`). Nothing decodes it: the graphics
    /// process owns every image, so the request is answered as failed and
    /// blitz paints nothing.
    DecodedImage { node_id: NodeId, url: String },
}

/// The document's pending paint work.
#[derive(Default)]
pub(crate) struct PaintDirty {
    paint: Cell<bool>,
    restyle: Cell<bool>,
    composition: Cell<bool>,
    embed_only_mutation: Cell<bool>,
    /// A change the resolve pass has not applied yet, so a script that reads
    /// geometry (CSSOM View's `getBoundingClientRect`) must resolve the
    /// document itself before it reads. A synchronous resolve clears it; the
    /// `paint`/`restyle` flags stay set so the next rendering opportunity still
    /// repaints.
    layout: Cell<bool>,
}

impl PaintDirty {
    /// Content changed something the repaint must not skip: a stylesheet or a
    /// font loaded, an embed site appeared, the viewport changed.
    pub(crate) fn note_paint(&self) {
        self.paint.set(true);
        self.layout.set(true);
    }

    /// Blitz asked for a repaint.  The request that follows an `<img>` image
    /// attribute change is the mutator's own: blitz asks for a repaint once per
    /// mutation it performs, while the change is drawn by the image layer the
    /// graphics process composes, so that one request is dropped.  The image
    /// processing model marks the repaint itself when the presentation it
    /// produces can move what the document draws
    /// (`ContentProcess::apply_pending_image_presentation`); when it cannot,
    /// only the composition is rebuilt.
    pub(crate) fn blitz_requested_redraw(&self) {
        if self.embed_only_mutation.replace(false) {
            return;
        }
        self.paint.set(true);
        self.layout.set(true);
    }

    /// An `<img>` image attribute change was observed, so the repaint blitz is
    /// about to request belongs to the embed layer
    /// (`blitz_requested_redraw`).
    pub(crate) fn note_embed_only_mutation(&self) {
        self.embed_only_mutation.set(true);
    }

    /// A change the document's own scene draws was observed (or the operation
    /// that made an embed-only change has ended): the next repaint blitz asks
    /// for covers more than the embed layer and must be kept.
    pub(crate) fn clear_embed_only_mutation(&self) {
        self.embed_only_mutation.set(false);
    }

    /// A restyle may have changed a computed style (`:hover` state, a
    /// selection, an IME update, a DOM mutation a script made). The document is
    /// repainted only when `BaseDocument::resolve` reports that the pass
    /// changed something.
    pub(crate) fn note_restyle(&self) {
        self.restyle.set(true);
        self.layout.set(true);
    }

    /// The document's embed sites changed while its own recorded scene did not:
    /// an `<img>` layer switched to a newly decoded image. The frame is re-sent
    /// with a rebuilt composition and its scene marked unchanged, so the
    /// graphics process re-presents only the embed layer.
    pub(crate) fn note_composition(&self) {
        self.composition.set(true);
    }

    pub(crate) fn needs_paint(&self) -> bool {
        self.paint.get()
    }

    pub(crate) fn needs_restyle(&self) -> bool {
        self.restyle.get()
    }

    pub(crate) fn needs_composition(&self) -> bool {
        self.composition.get()
    }

    pub(crate) fn needs_layout_flush(&self) -> bool {
        self.layout.get()
    }

    pub(crate) fn note_layout_flushed(&self) {
        self.layout.set(false);
    }

    pub(crate) fn clear(&self) {
        self.paint.set(false);
        self.restyle.set(false);
        self.composition.set(false);
        self.layout.set(false);
    }
}

/// One iframe HTML element DOM mutation step observed by the document tree
/// mutation hooks, recorded for the content process to run when it has the
/// document and realm state back.
#[derive(Clone, Copy, Debug)]
pub(crate) enum IframeMutationSteps {
    /// <https://html.spec.whatwg.org/#the-iframe-element:html-element-post-connection-steps>
    PostConnection,
    /// <https://html.spec.whatwg.org/#process-the-iframe-attributes>
    AttributeChange,
    /// <https://html.spec.whatwg.org/#html-element-removing-steps>
    Removing,
}

/// A recorded iframe DOM mutation step, with the document and element it runs
/// for.
pub(crate) struct PendingIframeSteps {
    pub(crate) document_id: DocumentId,
    pub(crate) iframe_node_id: NodeId,
    pub(crate) steps: IframeMutationSteps,
}

/// An `<img>` attribute change whose only effect on the document is the embed
/// layer the image pipeline draws, recorded for the content process to drop the
/// restyle damage blitz inserted for it once the operation has run.
pub(crate) struct PendingEmbedOnlyAttributeChange {
    pub(crate) document_id: DocumentId,
    pub(crate) img_node_id: NodeId,
}

/// The service providers of one content document, handed to `blitz-dom` as
/// its mutation and resource hooks.
pub(crate) struct DocumentProviders {
    document_id: DocumentId,
    navigable_id: NavigableId,
    event_loop_id: EventLoopId,
    /// The document's URL, which subresource URLs are resolved against.  A
    /// `<base>` element's href is not reflected here.
    base_url: Option<Url>,
    partition: ResourcePartitionKey,
    local_state: LocalContentStateRef,
    network_extension_sender: ipc::IpcSender<NetworkRequest>,
    content_command_sender: ipc::IpcSender<Command>,
    event_sender: ipc::IpcSender<ContentEvent>,
    embedder_schemes: Rc<HashSet<String>>,
    image_registry: Rc<RefCell<ImageRegistry>>,
    /// The document's script-blocking style sheets and load event delays,
    /// which the hooks add to and release; shared with the `ContentDocument`,
    /// which owns them for "the end" steps 7 and 10
    /// (<https://html.spec.whatwg.org/#the-end>).
    load_state: Rc<RefCell<DocumentLoadState>>,
    /// The realm's microtask queue, so DOM hooks that run without an
    /// execution context can queue their microtasks
    /// (<https://html.spec.whatwg.org/#queue-a-microtask>).  Set once the
    /// document's realm exists.
    job_queue: RefCell<Option<RealmJobQueue>>,
    paint_dirty: Rc<PaintDirty>,
}

impl DocumentProviders {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        document_id: DocumentId,
        navigable_id: NavigableId,
        event_loop_id: EventLoopId,
        base_url: Option<Url>,
        partition: ResourcePartitionKey,
        local_state: LocalContentStateRef,
        network_extension_sender: ipc::IpcSender<NetworkRequest>,
        content_command_sender: ipc::IpcSender<Command>,
        event_sender: ipc::IpcSender<ContentEvent>,
        embedder_schemes: Rc<HashSet<String>>,
        image_registry: Rc<RefCell<ImageRegistry>>,
        load_state: Rc<RefCell<DocumentLoadState>>,
        paint_dirty: Rc<PaintDirty>,
    ) -> Self {
        Self {
            document_id,
            navigable_id,
            event_loop_id,
            base_url,
            partition,
            local_state,
            network_extension_sender,
            content_command_sender,
            event_sender,
            embedder_schemes,
            image_registry,
            load_state,
            job_queue: RefCell::new(None),
            paint_dirty,
        }
    }

    /// Give the DOM hooks the microtask queue of the realm that owns this
    /// document.
    pub(crate) fn set_job_queue(&self, queue: RealmJobQueue) {
        self.job_queue.borrow_mut().replace(queue);
    }

    /// Queue a microtask in the realm that owns this document.
    pub(crate) fn queue_job(&self, job: RealmJob) {
        let queue = self.job_queue.borrow().clone();
        if let Some(queue) = queue {
            queue.queue(job);
        }
    }

    /// The document the providers serve.
    pub(crate) fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// The document's base URL, which the image processing model resolves
    /// selected sources against.
    pub(crate) fn base_url(&self) -> Option<&Url> {
        self.base_url.as_ref()
    }

    /// The partition the document's network requests are made in.
    pub(crate) fn partition(&self) -> &ResourcePartitionKey {
        &self.partition
    }

    /// The image processing state shared by every document of the content
    /// process.
    pub(crate) fn image_registry(&self) -> &RefCell<ImageRegistry> {
        &self.image_registry
    }

    /// The document's script-blocking style sheets and load event delays.
    pub(crate) fn load_state(&self) -> Rc<RefCell<DocumentLoadState>> {
        Rc::clone(&self.load_state)
    }

    /// Releases a load event delay from a hook, which cannot reach the content
    /// process: the release is recorded here and the process notifies the
    /// document's spins through a command of its own.
    /// <https://html.spec.whatwg.org/#delay-the-load-event>
    fn release_the_load_event_delay(&self, holder: LoadEventDelayHolder) {
        if !self.load_state.borrow_mut().release_the_load_event(holder) {
            return;
        }
        let command = Command::LoadEventDelayReleased {
            document_id: self.document_id,
        };
        if let Err(error) = self.content_command_sender.send(command) {
            error!("failed to notify a released load event delay: {error}");
        }
    }

    /// Mark the document as needing a repaint.  Called for the changes blitz
    /// does not report through `ShellProvider::request_redraw`: the DOM tree
    /// steps this document's own mutation hooks observe (so a script that
    /// mutates a document other than the one it runs in still marks that
    /// document), and the image processing model's redraws.
    pub(crate) fn request_redraw(&self) {
        self.paint_dirty.clear_embed_only_mutation();
        self.paint_dirty.note_paint();
    }

    /// Record an iframe HTML element DOM mutation step for the content process
    /// to run as soon as it regains the document and realm it needs.  A DOM hook
    /// runs while blitz holds the document (and, during script execution, the
    /// realm) mutably borrowed, so the hook records the step and the process runs
    /// it at the end of the current DOM operation (see
    /// `ContentProcess::drain_dom_hook_steps`).
    fn record_iframe_steps(&self, iframe_node_id: NodeId, steps: IframeMutationSteps) {
        self.local_state
            .borrow_mut()
            .pending_iframe_steps
            .push(PendingIframeSteps {
                document_id: self.document_id,
                iframe_node_id,
                steps,
            });
    }

    /// Record the iframe HTML element post-connection steps.
    /// <https://html.spec.whatwg.org/#the-iframe-element:html-element-post-connection-steps>
    pub(crate) fn record_iframe_post_connection_steps(&self, iframe_node_id: NodeId) {
        self.record_iframe_steps(iframe_node_id, IframeMutationSteps::PostConnection);
    }

    /// Record "process the iframe attributes" after an observed `src` or
    /// `srcdoc` attribute change.
    /// <https://html.spec.whatwg.org/#process-the-iframe-attributes>
    pub(crate) fn record_iframe_attribute_change_steps(&self, iframe_node_id: NodeId) {
        self.record_iframe_steps(iframe_node_id, IframeMutationSteps::AttributeChange);
    }

    /// Record the HTML element removing steps for an iframe the mutation hooks
    /// observed being removed.
    /// <https://html.spec.whatwg.org/#html-element-removing-steps>
    pub(crate) fn record_iframe_removing_steps(&self, iframe_node_id: NodeId) {
        self.record_iframe_steps(iframe_node_id, IframeMutationSteps::Removing);
    }

    /// Record an `<img>` attribute change the image processing model runs on
    /// (`is_relevant_attribute_change`), so the content process can drop the
    /// restyle damage blitz inserted for it: whether the document's own scene
    /// changes is decided by the presentation the image's decode produces, not
    /// by the attribute write.
    pub(crate) fn record_embed_only_attribute_change(&self, img_node_id: NodeId) {
        // Arm the repaint suppression only for a connected element that already
        // has an image: blitz requests a repaint for a mutation of a node in the
        // document, so that request is the one the suppression consumes. For a
        // detached element blitz requests nothing, and a token left behind would
        // drop an unrelated repaint.
        let is_embed_layer_change = {
            let registry = self.image_registry.borrow();
            let element = registry.element(self.document_id, img_node_id);
            draws_an_embed_layer(&element)
        };
        if is_embed_layer_change {
            self.paint_dirty.note_embed_only_mutation();
        }
        self.local_state
            .borrow_mut()
            .pending_embed_only_attribute_changes
            .push(PendingEmbedOnlyAttributeChange {
                document_id: self.document_id,
                img_node_id,
            });
    }

    fn start_fetch(
        &self,
        handler_id: DocumentFetchId,
        url: String,
        pending: PendingNetworkHandler,
    ) {
        let context = FetchContext {
            event_loop_id: self.event_loop_id,
            navigable_id: self.navigable_id,
            content_command_sender: &self.content_command_sender,
            event_sender: &self.event_sender,
            network_extension_sender: &self.network_extension_sender,
            embedder_schemes: self.embedder_schemes.as_ref(),
            local_state: &self.local_state,
        };
        if let Err(error) = fetch(
            &context,
            handler_id,
            pending,
            InternalFetchRequest::get(url),
        ) {
            error!("failed to start fetch: {error}");
        }
    }
}

impl ImageFetchSink for DocumentProviders {
    fn start_image_fetch(
        &self,
        element_id: ImageElementId,
        document_id: DocumentId,
        handler_id: DocumentFetchId,
        url: &str,
    ) {
        // "When delay load event is true, fetching the image must delay the load
        // event of element's node document until the task that is queued by the
        // networking task source once the resource has been fetched (defined
        // below) has been run."
        // <https://html.spec.whatwg.org/#updating-the-image-data:delay-the-load-event>
        self.load_state
            .borrow_mut()
            .delay_the_load_event(LoadEventDelayHolder::Image { element_id });
        self.start_fetch(
            handler_id,
            url.to_string(),
            PendingNetworkHandler::Image {
                document_id,
                navigable_id: self.navigable_id,
                element_id,
            },
        );
    }

    fn release_the_load_event_holder(&self, holder: LoadEventDelayHolder) {
        self.release_the_load_event_delay(holder);
    }

    fn queue_image_element_task(
        &self,
        document_id: DocumentId,
        node_id: NodeId,
        event: ImageEvent,
        current_url: Option<String>,
    ) {
        let command = Command::RunImageElementTask {
            document_id,
            node_id: node_id.as_u64(),
            event,
            current_url,
        };
        if let Err(error) = self.content_command_sender.send(command) {
            error!("failed to queue an image element task: {error}");
        }
    }

    fn queue_finish_environment_update(
        &self,
        document_id: DocumentId,
        node_id: NodeId,
        instance_id: u64,
        selected_source: String,
        selected_pixel_density: f64,
    ) {
        let command = Command::RunImageEnvironmentUpdate {
            document_id,
            node_id: node_id.as_u64(),
            instance_id,
            selected_source,
            selected_pixel_density,
        };
        if let Err(error) = self.content_command_sender.send(command) {
            error!("failed to queue an image environment update: {error}");
        }
    }
}

impl ResourceHooks for DocumentProviders {
    fn resource_request(&self, request: ResourceRequest) {
        let (url, asset) = match request {
            ResourceRequest::Stylesheet {
                node_id,
                url,
                request_id,
            } => {
                // A style sheet linked from the document is one of its
                // script-blocking style sheets and delays its load event until
                // its fetch and processing are complete.
                // <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
                // <https://html.spec.whatwg.org/#fetching-and-processing-a-resource-from-a-link-element:delay-the-load-event>
                // Note: Blitz reports a request id only for a style sheet
                // linked from the head, which is the sheet whose settling
                // `complete_asset_fetch`/`fail_asset_fetch` report; a body
                // sheet is not recorded.
                if let Some(request_id) = request_id {
                    self.load_state
                        .borrow_mut()
                        .add_script_blocking_style_sheet(LoadEventDelayHolder::StyleSheet {
                            request_id,
                        });
                }
                (
                    url.to_string(),
                    AssetRequest::Stylesheet {
                        node_id,
                        url: url.to_string(),
                        request_id,
                    },
                )
            }
            ResourceRequest::StylesheetImport { url } => (
                url.to_string(),
                AssetRequest::StylesheetImport {
                    url: url.to_string(),
                },
            ),
            ResourceRequest::Font { overrides, url, .. } => (
                url.to_string(),
                AssetRequest::Font {
                    overrides,
                    url: url.to_string(),
                },
            ),
            ResourceRequest::Image { node_id, url, .. } => (
                url.to_string(),
                AssetRequest::DecodedImage {
                    node_id,
                    url: url.to_string(),
                },
            ),
            // An iframe is a separate navigable rendered by its own content
            // process in this browser; the sub-document blitz would parse into
            // this document is not used, so the request goes unanswered.
            ResourceRequest::SubDocument { .. } => return,
        };
        let handler_id = DocumentFetchId::new();
        self.start_fetch(
            handler_id,
            url,
            PendingNetworkHandler::Asset {
                document_id: self.document_id,
                request: asset,
            },
        );
    }
}

pub(crate) fn install_resource(
    document: &mut BaseDocument,
    request: &AssetRequest,
    response_url: &str,
    body: &[u8],
) -> Result<(), String> {
    match request {
        AssetRequest::Stylesheet {
            node_id,
            url,
            request_id,
        } => {
            let css = std::str::from_utf8(body)
                .map_err(|error| format!("stylesheet {url} is not UTF-8: {error}"))?;
            let sheet = document.make_stylesheet(css, Origin::Author);
            document.handle_message(DocumentEvent::ResourceLoad(ResourceLoadResponse {
                request_id: request_id.unwrap_or(0),
                node_id: Some(*node_id),
                resolved_url: Some(response_url.to_string()),
                result: Ok(Resource::Css(sheet)),
            }));
            Ok(())
        }
        AssetRequest::StylesheetImport { url } => {
            let css = std::str::from_utf8(body)
                .map_err(|error| format!("imported stylesheet {url} is not UTF-8: {error}"))?;
            document.complete_stylesheet_import(url, css);
            Ok(())
        }
        AssetRequest::Font { overrides, url } => {
            let bytes = blitz_dom::decode_font_bytes(body).into_owned();
            document.handle_message(DocumentEvent::ResourceLoad(ResourceLoadResponse {
                request_id: 0,
                node_id: None,
                resolved_url: Some(url.clone()),
                result: Ok(Resource::Font(Bytes::from(bytes), overrides.clone())),
            }));
            Ok(())
        }
        AssetRequest::DecodedImage { node_id, url, .. } => {
            // The graphics process is the only image decoder, and it composites
            // `<img>` elements as their own layers, so this process never hands
            // blitz image pixels. The failed load leaves blitz painting nothing
            // where it asked for one (a CSS `background-image`/`mask-image`).
            document.handle_message(DocumentEvent::ResourceLoad(ResourceLoadResponse {
                request_id: 0,
                node_id: Some(*node_id),
                resolved_url: Some(response_url.to_string()),
                result: Err(format!(
                    "image {url} is composited by the graphics process, not painted by the document"
                )),
            }));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PaintDirty;

    #[test]
    fn unrelated_mutation_in_the_same_batch_keeps_the_repaint() {
        let paint_dirty = PaintDirty::default();
        // The `<img>` attribute hook arms the suppression.
        paint_dirty.note_embed_only_mutation();
        // Another mutation in the same blitz mutator batch runs the non-embed
        // hook, which clears the suppression and marks the paint.
        paint_dirty.clear_embed_only_mutation();
        paint_dirty.note_paint();
        // Blitz then issues the batch's single request.
        paint_dirty.blitz_requested_redraw();
        assert!(paint_dirty.needs_paint());
    }

    #[test]
    fn a_cleared_token_does_not_swallow_a_later_request() {
        let paint_dirty = PaintDirty::default();
        paint_dirty.note_embed_only_mutation();
        paint_dirty.clear_embed_only_mutation();
        paint_dirty.blitz_requested_redraw();
        assert!(paint_dirty.needs_paint());
    }
}
