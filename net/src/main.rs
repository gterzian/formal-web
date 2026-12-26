pub mod backend;
mod filesystem;
mod indexeddb;

use backend::{Backend, FetchReply, NetworkBackend, NetworkPartitionKey};
use ipc_messages::content::{
    Command as ContentCommand, DocumentFetchId, FetchRequest, FetchResponse,
};
use ipc_messages::indexeddb::IndexedDbRequest;
use ipc_messages::network::{Request, Response, ResponseRecipient};
use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use uuid::Uuid;
use verification::TLATracer;

fn net_token_from_args() -> Result<Option<String>, String> {
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--net-token" {
            return args
                .next()
                .map(Some)
                .ok_or_else(|| String::from("missing net token value"));
        }
    }
    Ok(None)
}

/// <https://fetch.spec.whatwg.org/#queue-a-fetch-task>
fn route_response(
    request_id: Uuid,
    reply_to: ResponseRecipient,
    result: Result<FetchResponse, String>,
    ua_sender: &ipc::IpcSender<Response>,
) -> Result<(), String> {
    match reply_to {
        ResponseRecipient::ContentProcess {
            content_command_sender,
            handler_id,
        } => match result {
            Ok(response) => content_command_sender
                .send(ContentCommand::CompleteDocumentFetch {
                    handler_id,
                    response,
                })
                .map_err(|error| format!("failed to route response to content: {error}")),
            Err(error) => {
                log::error!("fetch failed: {error}");
                content_command_sender
                    .send(ContentCommand::FailDocumentFetch { handler_id })
                    .map_err(|error| format!("failed to route fetch failure to content: {error}"))
            }
        },
        ResponseRecipient::UserAgent => ua_sender
            .send(Response { request_id, result })
            .map_err(|error| format!("failed to route response to UA: {error}")),
    }
}

fn storage_dir_from_args() -> Option<PathBuf> {
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--storage-dir" {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

pub fn run_net_process_v2(token: String) -> Result<(), String> {
    ipc::run_extension::<Request, Response>(&token, run_net_process_with_server)
}

/// Run the net extension over an already-established connection: the entry
/// point for the in-process transport, where the embedding process
/// registers this function as the net extension's runner instead of
/// launching the `formal-web-net` binary.
pub fn run_net_process_with_server(
    server: ipc::ExtensionServer<Response, Request>,
) -> Result<(), String> {
    // The persistent net→UA channel: navigation fetch responses are
    // delivered on the sender end of this process's own bootstrap
    // connection.
    let ua_sender = server.connection.sender;
    let request_receiver = ipc::crossbeam_proxy(server.connection.receiver);
    let (reply_sender, reply_receiver) = crossbeam_channel::unbounded::<FetchReply>();
    // The reply_to recipient of each in-flight request, keyed by request
    // id, so a backend reply can be routed to its caller.
    let mut pending: HashMap<Uuid, ResponseRecipient> = HashMap::new();
    let mut net_backend = Backend::new();
    let storage_root = storage_dir_from_args().unwrap_or_else(indexeddb::default_storage_root);
    let mut file_system = filesystem::FileSystemHandle::spawn(storage_root.clone());
    let (copy_completion_sender, copy_completion_receiver) =
        crossbeam_channel::unbounded::<filesystem::CopyCompletion>();
    let file_system_copy = file_system.copy_handle(copy_completion_sender);
    let mut indexed_db = indexeddb::IndexedDbHandle::spawn(
        storage_root,
        TLATracer::new("IndexedDB", "formal-web:net", None),
        file_system_copy,
        copy_completion_receiver,
    );

    let mut sequence: u64 = 0;
    let loop_result: Result<(), String> = loop {
        crossbeam_channel::select! {
            recv(request_receiver) -> incoming => {
                match incoming {
                    Ok(incoming) => {
                        sequence += 1;
                        let request = incoming.payload;
                        match request {
                            Request::SetTraceSender(sender) => {
                                indexed_db.set_tracer(TLATracer::new(
                                    "IndexedDB",
                                    "formal-web:net",
                                    sender.clone(),
                                ));
                                file_system.set_tracer(TLATracer::new(
                                    "FileSystem",
                                    "formal-web:net",
                                    sender,
                                ));
                            }
                            Request::Fetch {
                                event_loop_id,
                                request_id,
                                request,
                                reply_to,
                            } => {
                                log::debug!("[net] fetch event_loop={event_loop_id} url={}", request.url);
                                let key = NetworkPartitionKey(event_loop_id);
                                pending.insert(request_id, reply_to);
                                if let Err(error) = net_backend.http_network_or_cache_fetch(
                                    key,
                                    request_id,
                                    &request,
                                    reply_sender.clone(),
                                ) {
                                    pending.remove(&request_id);
                                    log::error!("{error}");
                                    break Ok(());
                                }
                            }
                            Request::NavigationFetch {
                                event_loop_id,
                                request_id,
                                request,
                                reply_to,
                            } => {
                                log::debug!(
                                    "[net] navigation fetch event_loop={event_loop_id} url={}",
                                    request.url
                                );
                                // Convert NavigationFetchRequest to FetchRequest for HTTP transport.
                                let fetch_request = FetchRequest {
                                    handler_id: DocumentFetchId::new(),
                                    url: request.url,
                                    method: request.method,
                                    header_list: request.header_list,
                                    body: request.body.unwrap_or_default(),
                                };
                                let key = NetworkPartitionKey(event_loop_id);
                                pending.insert(request_id, reply_to);
                                if let Err(error) = net_backend.http_network_or_cache_fetch(
                                    key,
                                    request_id,
                                    &fetch_request,
                                    reply_sender.clone(),
                                ) {
                                    pending.remove(&request_id);
                                    log::error!("{error}");
                                    break Ok(());
                                }
                            }
                            Request::BlobFetch {
                                request_id,
                                content_process,
                                storage_key,
                                blob,
                                final_url,
                                content_type,
                                reply_to,
                            } => {
                                log::debug!(
                                    "[net] blob fetch request_id={request_id} url={final_url}"
                                );
                                pending.insert(request_id, reply_to);
                                let request = filesystem::BlobFetchRequest {
                                    request_id,
                                    content_process,
                                    storage_key,
                                    blob,
                                    final_url,
                                    content_type,
                                    reply: reply_sender.clone(),
                                };
                                if let Err(error) = file_system.read_blob_for_fetch(request)
                                    && let Some(reply_to) = pending.remove(&request_id)
                                    && let Err(route_error) = route_response(
                                        request_id,
                                        reply_to,
                                        Err(error),
                                        &ua_sender,
                                    )
                                {
                                    log::error!("{route_error}");
                                }
                            }
                            Request::IndexedDb(indexeddb_request) => {
                                if matches!(
                                    &indexeddb_request,
                                    IndexedDbRequest::ExecuteRequest { .. }
                                ) {
                                    file_system.begin_barrier(sequence);
                                }
                                indexed_db.handle_request(indexeddb_request, sequence);
                            }
                            Request::FileSystem(request) => {
                                file_system.handle_request(request, sequence);
                            }
                            Request::RegisterContentProcess { content_process } => {
                                indexed_db.register_content_process(content_process);
                                file_system.register_content_process(content_process);
                            }
                            Request::AuthorizeStorageKey {
                                content_process,
                                storage_key,
                            } => {
                                indexed_db.authorize_storage_key(content_process, storage_key.clone());
                                file_system.authorize_storage_key(content_process, storage_key);
                            }
                            Request::Shutdown => break Ok(()),
                        }
                    }
                    Err(_) => break Ok(()),
                }
            }
            recv(reply_receiver) -> reply => {
                match reply {
                    Ok((request_id, result)) => {
                        let Some(reply_to) = pending.remove(&request_id) else {
                            continue;
                        };
                        if let Err(error) = route_response(request_id, reply_to, result, &ua_sender) {
                            log::error!("{error}");
                        }
                    }
                    Err(_) => break Ok(()),
                }
            }
        }
    };
    indexed_db.shutdown();
    file_system.shutdown();
    loop_result
}

pub fn run_net_process_from_args() -> Result<(), String> {
    let token = net_token_from_args()?;
    run_net_process_v2(token.unwrap_or_default())
}
