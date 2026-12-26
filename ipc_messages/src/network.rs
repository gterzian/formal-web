use crate::content::{Command, DocumentFetchId, EventLoopId, FetchRequest, FetchResponse};
use crate::filesystem::{FileSystemRequest, SerializedBlob};
use ipc::IpcSender;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use verification::TraceSender;

/// A navigation fetch request initiated by the user agent.
/// Distinct from content-initiated document fetches (FetchRequest).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationFetchRequest {
    /// <https://fetch.spec.whatwg.org/#concept-request-url>
    pub url: String,
    /// <https://fetch.spec.whatwg.org/#concept-request-method>
    pub method: String,
    /// <https://fetch.spec.whatwg.org/#concept-request-header-list>
    pub header_list: Vec<(String, String)>,
    /// <https://fetch.spec.whatwg.org/#concept-request-body>
    pub body: Option<String>,
    /// <https://fetch.spec.whatwg.org/#concept-request-referrer>
    pub referrer: String,
    /// <https://fetch.spec.whatwg.org/#concept-request-referrer-policy>
    pub referrer_policy: String,
}

/// Specifies how net should route the fetch response back to the caller.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ResponseRecipient {
    /// Net sends Command::CompleteDocumentFetch to the content process's command sender.
    ContentProcess {
        content_command_sender: IpcSender<Command>,
        handler_id: DocumentFetchId,
    },
    /// Net sends Response on its persistent net→UA channel (the sender end
    /// of its own bootstrap connection). Modelled on the fetch spec's
    /// parallel queue: the UA channel is where fetch responses are
    /// delivered.
    /// <https://fetch.spec.whatwg.org/#fetch-useparallelqueue>
    UserAgent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    SetTraceSender(Option<TraceSender>),
    Fetch {
        /// The network partition key of the fetch: the event loop id of
        /// the similar-origin window agent of the agent cluster (content
        /// process) that initiated it.  A dedicated worker shares its
        /// owner cluster's partition, so the id is the host window agent's
        /// event loop, never the worker agent's own.
        event_loop_id: EventLoopId,
        request_id: Uuid,
        request: FetchRequest,
        reply_to: ResponseRecipient,
    },
    NavigationFetch {
        /// The network partition key of the navigation fetch: the event
        /// loop id of the similar-origin window agent of the agent cluster
        /// (content process) that owns the navigable being navigated.
        event_loop_id: EventLoopId,
        request_id: Uuid,
        request: NavigationFetchRequest,
        reply_to: ResponseRecipient,
    },
    /// Fetch a blob: URL whose blob has referenced parts: content resolved
    /// the URL in its blob URL store and sends the serialized blob so net reads
    /// the referenced bytes through its file system queue and delivers the
    /// response through the same pending-request routing as other fetches.
    BlobFetch {
        request_id: Uuid,
        content_process: Uuid,
        storage_key: String,
        blob: SerializedBlob,
        final_url: String,
        content_type: String,
        reply_to: ResponseRecipient,
    },
    /// An Indexed Database request: every database operation runs in the
    /// network process.
    IndexedDb(crate::indexeddb::IndexedDbRequest),
    /// A File System or File API request: entries, locks and file bytes live in
    /// the network process.
    FileSystem(FileSystemRequest),
    /// A content process was spawned with a fresh token; net authorizes the
    /// storage keys the user agent registers for that token.
    RegisterContentProcess {
        content_process: Uuid,
    },
    /// Authorize a content process to use one storage key, as determined by
    /// the user agent from the origins of documents it hosts.
    AuthorizeStorageKey {
        content_process: Uuid,
        storage_key: String,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub request_id: Uuid,
    pub result: Result<FetchResponse, String>,
}
