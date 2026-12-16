use ipc_messages::indexeddb::{IdbReplyTarget, Request as NetworkIndexedDbRequest};
use ipc_messages::network::Request as NetworkRequest;
use js_engine::{Completion, ExecutionContext};
use verification::TLATracer;

use crate::indexeddb::IdbFactory;
use crate::js::Types;
use crate::js::platform_objects::with_global_scope;
use crate::storage::obtain_a_storage_key;
use crate::webidl::dom_exception::dom_exception_named_value;

pub(crate) struct RealmIdbInfo {
    pub(crate) reply: IdbReplyTarget,
    pub(crate) env: ipc_messages::content::EventLoopId,
    pub(crate) storage_key: Option<String>,
}

pub(crate) fn realm_idb_info(
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<RealmIdbInfo, Types> {
    let outcome = with_global_scope(ec, |global_scope, _ec| {
        let Some(command_sender) = global_scope.content_command_sender() else {
            return Ok(None);
        };
        let Some(document_id) = global_scope.document_id() else {
            return Ok(None);
        };
        let Some(env) = global_scope.event_loop_id() else {
            return Ok(None);
        };
        Ok(Some(RealmIdbInfo {
            reply: IdbReplyTarget {
                content_command_sender: command_sender,
                document_id,
            },
            env,
            storage_key: obtain_a_storage_key(global_scope),
        }))
    })?;
    outcome.ok_or_else(|| {
        dom_exception_named_value("UnknownError", "IndexedDB is unavailable in this realm", ec)
    })
}

pub(crate) fn log_trace(ec: &mut dyn ExecutionContext<Types>, event: &str, args: Vec<String>) {
    let sender = with_global_scope(ec, |global_scope, _ec| Ok(global_scope.trace_sender()))
        .ok()
        .flatten();
    if let Some(sender) = sender {
        let mut tracer = TLATracer::new("IndexedDB", "formal-web:content", Some(sender));
        tracer.log_with_location(Some("IndexedDB"), event, args, file!(), line!());
    }
}

pub(crate) fn with_idb_factory<R>(
    ec: &mut dyn ExecutionContext<Types>,
    f: impl FnOnce(&IdbFactory, &mut dyn ExecutionContext<Types>) -> Completion<R, Types>,
) -> Completion<R, Types> {
    with_global_scope(ec, |global_scope, ec| {
        let factory = global_scope.indexed_db(ec)?;
        f(&factory, ec)
    })
}

pub(crate) fn send_indexeddb_request(
    ec: &mut dyn ExecutionContext<Types>,
    request: NetworkIndexedDbRequest,
) -> Completion<(), Types> {
    let sender = with_global_scope(ec, |global_scope, _ec| {
        Ok(global_scope.network_extension_sender())
    })?;
    let Some(sender) = sender else {
        return Err(dom_exception_named_value(
            "UnknownError",
            "the network process is unavailable",
            ec,
        ));
    };
    sender
        .send(NetworkRequest::IndexedDb(request))
        .map_err(|error| dom_exception_named_value("UnknownError", &error.to_string(), ec))
}
