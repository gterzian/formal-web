//! JS-level tests for the document load lifecycle: "the end", the spins it
//! registers, and the load event delays the document's fetches hold.
//! <https://html.spec.whatwg.org/#the-end>

use crossbeam_channel::Receiver as CrossbeamReceiver;
use ipc::{IpcReceiver, channel};
use ipc_messages::content::{
    Command, DocumentId, Event as ContentEvent, EventLoopId, FrameId, LoadedDocumentResponse,
    NavigableId,
};
use ipc_messages::network::Request as NetworkRequest;
use ipc_messages::origin::Origin;
use ipc_messages::sandboxing::SandboxingFlagSet;
use serde_json::{Value, json};

use crate::ContentProcess;
use crate::dom::document::DocumentReadiness;
use crate::html::spin_the_event_loop::Spin;

/// One content process whose event loop this test drives by hand: a queued
/// task runs before a command, as `run_content_message_loop` selects them.
struct LoadTest {
    process: ContentProcess,
    traversable_id: NavigableId,
    document_id: DocumentId,
    event_receiver: IpcReceiver<ContentEvent>,
    network_receiver: IpcReceiver<NetworkRequest>,
    command_sender: ipc::IpcSender<Command>,
    command_receiver: IpcReceiver<Command>,
    wasm_receiver: CrossbeamReceiver<()>,
    finalized_urls: Vec<String>,
}

impl Drop for LoadTest {
    fn drop(&mut self) {
        while self.event_receiver.try_recv().is_ok() {}
        while self.network_receiver.try_recv().is_ok() {}
        while self.command_receiver.try_recv().is_ok() {}
        while self.wasm_receiver.try_recv().is_ok() {}
    }
}

impl LoadTest {
    fn load(body: &str) -> Self {
        let (event_sender, event_receiver) =
            channel::<ContentEvent>().expect("create content event channel");
        let (network_sender, network_receiver) =
            channel::<NetworkRequest>().expect("create network channel");
        let (command_sender, command_receiver) =
            channel::<Command>().expect("create command channel");
        let (wasm_sender, wasm_receiver) = crossbeam_channel::unbounded();
        let process = ContentProcess::new(
            event_sender,
            wasm_sender,
            EventLoopId::new(),
            network_sender,
            None,
            command_sender.clone(),
            None,
            Vec::new(),
        );
        let traversable_id = NavigableId::new();
        let document_id = DocumentId::new();
        let mut test = Self {
            process,
            traversable_id,
            document_id,
            event_receiver,
            network_receiver,
            command_sender,
            command_receiver,
            wasm_receiver,
            finalized_urls: Vec::new(),
        };
        test.create_loaded_document(body);
        test
    }

    fn create_loaded_document(&mut self, body: &str) {
        let response = LoadedDocumentResponse {
            final_url: String::from("https://example.test/page.html"),
            status: 200,
            content_type: String::from("text/html"),
            body: body.to_owned(),
        };
        self.process
            .create_loaded_document(
                self.traversable_id,
                self.document_id,
                Some(FrameId::new()),
                response,
                None,
                self.traversable_id,
                Vec::new(),
                Origin::opaque(),
                SandboxingFlagSet::default(),
            )
            .expect("create the loaded document");
    }

    /// Runs one event-loop iteration: the queued task if there is one, then a
    /// command, then the events the process sent.
    fn step(&mut self) -> bool {
        self.collect_events();
        if let Ok((_, task)) = self.process.task_queue.receiver().try_recv() {
            self.process.run_task(task).expect("run a queued task");
            self.collect_events();
            return true;
        }
        if let Ok(incoming) = self.command_receiver.try_recv() {
            let keep_running = self
                .process
                .handle_command(incoming.payload)
                .expect("handle a content command");
            assert!(keep_running, "the content process shut down");
            self.collect_events();
            return true;
        }
        false
    }

    fn collect_events(&mut self) {
        while let Ok(incoming) = self.event_receiver.try_recv() {
            if let ContentEvent::FinalizeNavigation(finalized) = incoming.payload {
                self.finalized_urls.push(finalized.url);
            }
        }
    }

    fn run_until_quiescent(&mut self) {
        while self.step() {}
    }

    /// The oldest network request whose URL ends with `path_suffix`, left on
    /// the network channel for the caller to answer.
    fn pending_request(&self, path_suffix: &str) -> Option<ipc::IpcIncoming<NetworkRequest>> {
        while let Ok(incoming) = self.network_receiver.try_recv() {
            if let NetworkRequest::Fetch { request, .. } = &incoming.payload
                && request.url.ends_with(path_suffix)
            {
                return Some(incoming);
            }
        }
        None
    }

    fn complete_fetch(&self, incoming: ipc::IpcIncoming<NetworkRequest>, body: &str) {
        let NetworkRequest::Fetch {
            request, reply_to, ..
        } = incoming.payload
        else {
            panic!("a fetch request was expected");
        };
        let ipc_messages::network::ResponseRecipient::ContentProcess { handler_id, .. } = reply_to
        else {
            panic!("a content-process reply was expected");
        };
        self.command_sender
            .send(Command::CompleteDocumentFetch {
                handler_id,
                response: ipc_messages::content::FetchResponse {
                    final_url: request.url,
                    status: 200,
                    content_type: String::from("text/javascript"),
                    body: body.as_bytes().to_vec(),
                },
            })
            .expect("send a fetch response");
    }

    fn fail_fetch(&self, incoming: ipc::IpcIncoming<NetworkRequest>) {
        let NetworkRequest::Fetch { reply_to, .. } = incoming.payload else {
            panic!("a fetch request was expected");
        };
        let ipc_messages::network::ResponseRecipient::ContentProcess { handler_id, .. } = reply_to
        else {
            panic!("a content-process reply was expected");
        };
        self.command_sender
            .send(Command::FailDocumentFetch { handler_id })
            .expect("send a fetch failure");
    }

    fn document(&self) -> &crate::ContentDocument {
        self.process
            .documents
            .get(&self.document_id)
            .expect("the document exists")
    }

    fn evaluate_json(&mut self, source: &str) -> Value {
        self.process
            .documents
            .get_mut(&self.document_id)
            .expect("the document exists")
            .settings
            .evaluate_script_to_json(source)
            .expect("evaluate script to JSON")
    }

    fn loaded(&self) -> bool {
        !self.finalized_urls.is_empty()
    }
}

#[test]
fn an_external_script_holds_the_load_event_until_it_settles() {
    let mut test = LoadTest::load(r#"<script src="slow.js"></script>"#);
    test.run_until_quiescent();
    assert!(
        !test.loaded(),
        "the load event waits for the deferred script's fetch"
    );
    assert_eq!(
        test.document()
            .settings
            .document
            .current_document_readiness
            .get(),
        DocumentReadiness::Interactive,
        "the document is interactive while the script fetch is pending"
    );

    let request = test.pending_request("slow.js").expect("the script fetch");
    test.complete_fetch(request, "globalThis.ran = true;");
    test.run_until_quiescent();

    assert!(test.loaded(), "the load event fires once the script ran");
    assert_eq!(
        test.document()
            .settings
            .document
            .current_document_readiness
            .get(),
        DocumentReadiness::Complete,
        "the load event makes the document complete"
    );
    assert_eq!(test.evaluate_json("globalThis.ran"), json!(true));
}

#[test]
fn a_failed_script_fetch_releases_the_load_event() {
    let mut test = LoadTest::load(r#"<script src="missing.js"></script>"#);
    test.run_until_quiescent();
    assert!(!test.loaded());

    let request = test
        .pending_request("missing.js")
        .expect("the script fetch");
    test.fail_fetch(request);
    test.run_until_quiescent();

    assert!(
        test.loaded(),
        "a script fetch failure does not hold the load event back"
    );
    assert_eq!(
        test.evaluate_json(r#"typeof globalThis.ran === "undefined""#),
        json!(true),
        "the failed script never executed"
    );
}

#[test]
fn two_deferred_scripts_run_in_two_tasks_and_a_task_runs_between_them() {
    let mut test = LoadTest::load(
        r#"<script>globalThis.log = "one";</script>
           <script src="two.js"></script>"#,
    );
    test.run_until_quiescent();
    assert_eq!(
        test.evaluate_json("globalThis.log"),
        json!("one"),
        "the inline script ran before the external one settles"
    );

    // A task queued before the second script's fetch settles runs between the
    // two scripts: each script runs in its own task.
    test.process
        .task_queue
        .queue_a_task(crate::html::event_loop::Task::EvaluateScript {
            traversable_id: test.traversable_id,
            request_id: 1,
            source: String::from("globalThis.log += \"-between\";"),
        });
    let request = test.pending_request("two.js").expect("the script fetch");
    test.complete_fetch(request, "globalThis.log += \"-two\";");
    test.run_until_quiescent();

    assert_eq!(
        test.evaluate_json("globalThis.log"),
        json!("one-between-two")
    );
    assert!(test.loaded());
}

#[test]
fn dom_content_loaded_fires_before_load() {
    let mut test = LoadTest::load(
        r#"<script>
             globalThis.order = [];
             document.addEventListener("DOMContentLoaded", () => {
               globalThis.order.push("DOMContentLoaded");
             });
             addEventListener("load", () => { globalThis.order.push("load"); });
           </script>"#,
    );
    test.run_until_quiescent();

    assert_eq!(
        test.evaluate_json("globalThis.order"),
        json!(["DOMContentLoaded", "load"])
    );
    assert!(test.loaded());
}

#[test]
fn a_pending_image_holds_the_load_event_back() {
    let mut test = LoadTest::load(r#"<img src="picture.png">"#);
    test.run_until_quiescent();
    assert!(!test.loaded(), "the image fetch delays the load event");

    let request = test
        .pending_request("picture.png")
        .expect("the image fetch");
    test.fail_fetch(request);
    test.run_until_quiescent();
    assert!(
        test.loaded(),
        "a failed image fetch releases the load event"
    );
}

#[test]
fn a_script_that_clears_a_pending_image_src_lets_the_load_event_fire() {
    let mut test = LoadTest::load(
        r#"<img id="picture" src="picture.png">
           <script>document.getElementById("picture").removeAttribute("src");</script>"#,
    );
    test.run_until_quiescent();

    assert!(
        test.loaded(),
        "the script runs while the image fetch is pending and releases its delay"
    );
    assert!(
        !test.document().load_state.borrow().has_load_event_delay(),
        "every load event delay is released"
    );
}

#[test]
fn destroying_a_document_with_pending_spins_removes_them() {
    let mut test = LoadTest::load(r#"<script src="never-arrives.js"></script>"#);
    test.run_until_quiescent();
    assert!(
        test.process
            .pending_spins
            .iter()
            .any(|spin| spin.document_id() == test.document_id),
        "the script wait is a pending spin"
    );

    test.process
        .destroy_document(test.document_id)
        .expect("destroy the document");
    test.run_until_quiescent();

    assert!(
        test.process
            .pending_spins
            .iter()
            .all(|spin| spin.document_id() != test.document_id),
        "the document's spins are removed"
    );
    assert!(
        test.finalized_urls.is_empty(),
        "a destroyed document reports no completion"
    );
}

#[test]
fn a_spin_whose_goal_already_holds_resumes_through_a_queued_task() {
    let mut test = LoadTest::load(r#"<script>globalThis.ran = true;</script>"#);
    test.run_until_quiescent();

    // The document already completed; registering a spin whose goal holds
    // queues its resumption rather than waiting for an input.
    test.process.register_spin(Spin::AsyncScripts {
        document_id: test.document_id,
    });
    assert!(
        test.process.pending_spins.is_empty(),
        "a spin whose goal holds is not kept pending"
    );
    assert!(
        !test.process.task_queue.is_empty(),
        "the spin resumes through a queued task"
    );
    test.run_until_quiescent();
}
