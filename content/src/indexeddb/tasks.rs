use ipc_messages::content::DocumentId;
use ipc_messages::indexeddb::{
    IdbDatabaseDescription, IdbError, IdbName, IdbRequestResult, IdbSource, IdbTask,
    IdbTransactionDurability, IdbTransactionMode, IndexedDbRequest,
};
use js_engine::{Completion, ExecutionContext, JsTypes};
use uuid::Uuid;

use crate::html::event_loop::{Task, TaskQueue};
use crate::indexeddb::cursor::{CursorSourceObject, IdbCursor, IdbCursorWithValue};
use crate::indexeddb::database::IdbDatabase;
use crate::indexeddb::events::{
    dispatch_event_at_target, dispatch_event_at_target_with_parents, event_parents_for_request,
    event_parents_for_transaction, fire_a_version_change_event,
};
use crate::indexeddb::factory::IdbScriptObject;
use crate::indexeddb::key::{convert_key_to_value, serialized_record_to_js_value};
use crate::indexeddb::realm::{
    realm_idb_info, send_indexeddb_request, trace_environment_id, trace_state_id, with_idb_factory,
};
use crate::indexeddb::record::IdbRecord;
use crate::indexeddb::request::{RequestSourceObject, database_value};
use crate::indexeddb::transaction::{
    IdbTransaction, TransactionState, automatically_commit_transactions,
    cleanup_indexed_database_transactions,
};
use crate::js::Types;
use crate::js::platform_objects::log_tla_event;
use crate::webidl::dom_exception::dom_exception_named_value;

type JsValue = <Types as JsTypes>::JsValue;

/// Runs step 5 of <https://html.spec.whatwg.org/#perform-a-microtask-checkpoint> and the automatic commit check of <https://w3c.github.io/IndexedDB/#transaction-lifecycle>.
pub(crate) fn cleanup_indexed_db_transactions(ec: &mut dyn ExecutionContext<Types>) {
    cleanup_indexed_database_transactions(ec);
    automatically_commit_transactions(ec);
}

/// <https://w3c.github.io/IndexedDB/#queue-a-database-task>
pub(crate) fn queue_a_database_task(
    task_queue: &TaskQueue,
    document_id: DocumentId,
    task: IdbTask,
) {
    // To queue a database task, perform queue a task on the database access task source.
    // Note: every task source shares the event loop's single task queue in this implementation.
    task_queue.queue_a_task(Task::RunIndexedDb { document_id, task });
}

/// Runs the steps of one task queued by [`queue_a_database_task`].
pub(crate) fn handle_indexed_db_task(
    task: IdbTask,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    match &task {
        IdbTask::RequestSuccess { request, .. } | IdbTask::RequestError { request, .. } => {
            let runs = with_idb_factory(ec, |factory, ec| {
                let Some(request) = factory.find_request(*request, ec) else {
                    return Ok(false);
                };
                if request.done.get() {
                    return Ok(false);
                }
                let Some(transaction) = request.transaction_object(factory, ec) else {
                    return Ok(true);
                };
                Ok(transaction.state.get() != TransactionState::Finished)
            })
            .unwrap_or(false);
            if !runs {
                return Ok(());
            }
        }
        IdbTask::AbortRequest { request } => {
            let runs = with_idb_factory(ec, |factory, ec| {
                Ok(factory
                    .find_request(*request, ec)
                    .is_some_and(|request| !request.done.get()))
            })
            .unwrap_or(false);
            if !runs {
                return Ok(());
            }
        }
        _ => {}
    }
    match task {
        IdbTask::OpenError {
            open_request,
            error,
        } => handle_open_error(open_request, error, ec),
        IdbTask::OpenSuccess {
            open_request,
            connection,
            description,
        } => handle_open_success(open_request, connection, description, ec),
        IdbTask::UpgradeNeeded {
            open_request,
            connection,
            transaction,
            old_version,
            description,
        } => handle_upgrade_needed(
            open_request,
            connection,
            transaction,
            old_version,
            description,
            ec,
        ),
        IdbTask::VersionChange {
            open_request,
            open_request_factory,
            connection,
            old_version,
            new_version,
        } => handle_version_change(
            open_request,
            open_request_factory,
            connection,
            old_version,
            new_version,
            ec,
        ),
        IdbTask::Blocked {
            open_request,
            old_version,
            new_version,
        } => handle_blocked(open_request, old_version, new_version, ec),
        IdbTask::DeleteSuccess {
            open_request,
            old_version,
        } => handle_delete_success(open_request, old_version, ec),
        IdbTask::RequestSuccess { request, result } => handle_request_success(request, result, ec),
        IdbTask::RequestError { request, error } => handle_request_error(request, error, ec),
        IdbTask::AbortRequest { request } => handle_abort_request(request, ec),
        IdbTask::TransactionAbortFinalize {
            transaction,
            description,
            error,
        } => handle_transaction_abort_finalize(transaction, description, error, ec),
        IdbTask::TransactionAborted { transaction } => handle_transaction_aborted(transaction, ec),
        IdbTask::TransactionComplete { transaction } => {
            handle_transaction_complete(transaction, ec)
        }
        IdbTask::Close { connection } => handle_close_event(connection, ec),
        IdbTask::SettleDatabases { promise, result } => {
            handle_settle_databases(promise, result, ec)
        }
    }
}

/// Runs the queued error steps of step 5.3.1 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>.
fn handle_open_error(
    open_request: u64,
    error: IdbError,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireEventAtOpenRequest",
        vec![environment.clone()],
    );
    let request = with_idb_factory(ec, |factory, ec| {
        factory
            .find_open_request(open_request, ec)
            .map(|request| request.request.clone())
            .ok_or_else(|| ec.new_type_error("missing open request"))
    })?;
    // Step 5.3.1.1 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Set request’s result to undefined.
    // Note: deleteDatabase step 4.3.1 shares this continuation and does not set result.
    let undefined = ec.value_undefined();
    request.result.set(undefined, ec);
    // Step 5.3.1.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Set request’s error to result.
    *request.error.borrow_mut() = Some(error);
    // Step 5.3.1.3 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Set request’s done flag to true.
    request.done.set(true);
    // Step 5.3.1.4 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Fire an event named error at request with its bubbles and cancelable attributes initialized to true.
    dispatch_event_at_target(ec, &request.event_target, "error", true, true, &[])?;
    log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
    with_idb_factory(ec, |factory, ec| {
        factory.remove_open_request(open_request, ec);
        Ok(())
    })?;
    Ok(())
}

/// Runs the queued success steps of step 5.3.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>.
fn handle_open_success(
    open_request: u64,
    connection: u64,
    description: IdbDatabaseDescription,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireEventAtOpenRequest",
        vec![environment.clone()],
    );
    let open_request_object = with_idb_factory(ec, |factory, ec| {
        factory
            .find_open_request(open_request, ec)
            .ok_or_else(|| ec.new_type_error("missing open request"))
    })?;
    let request = open_request_object.request.clone();
    let database = with_idb_factory(ec, |factory, ec| {
        if let Some(existing) = factory.find_database(connection, ec) {
            *existing.description.borrow_mut() = description.clone();
            Ok(existing)
        } else {
            IdbDatabase::create(
                connection,
                open_request_object.database_name.clone(),
                description.clone(),
                factory,
                ec,
            )
        }
    })?;
    let database_value = database_value(&database, ec)?;
    // Step 5.3.2.1 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Set request’s result to result.
    request.result.set(database_value, ec);
    // Step 5.3.2.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Set request’s done flag to true.
    request.done.set(true);
    request.transaction.set(0);
    // Step 5.3.2.3 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-open>: Fire an event named success at request.
    dispatch_event_at_target(ec, &request.event_target, "success", false, false, &[])?;
    log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
    with_idb_factory(ec, |factory, ec| {
        factory.remove_open_request(open_request, ec);
        Ok(())
    })?;
    Ok(())
}

/// Runs the queued steps of step 10 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>.
fn handle_upgrade_needed(
    open_request: u64,
    connection: u64,
    transaction_id: u64,
    old_version: u64,
    description: IdbDatabaseDescription,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireUpgradeNeededEvent",
        vec![environment.clone()],
    );
    let open_request_object = with_idb_factory(ec, |factory, ec| {
        factory
            .find_open_request(open_request, ec)
            .ok_or_else(|| ec.new_type_error("missing open request"))
    })?;
    let request = open_request_object.request.clone();
    let database = with_idb_factory(ec, |factory, ec| {
        let old_description = IdbDatabaseDescription {
            version: old_version,
            stores: description.stores.clone(),
        };
        let database = if let Some(existing) = factory.find_database(connection, ec) {
            *existing.description.borrow_mut() = description.clone();
            existing
        } else {
            IdbDatabase::create(
                connection,
                open_request_object.database_name.clone(),
                description.clone(),
                factory,
                ec,
            )?
        };
        database.upgrade_transaction.set(Some(transaction_id));
        // Step 10.4 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set transaction’s state to active.
        let transaction = IdbTransaction::new(
            transaction_id,
            connection,
            IdbTransactionMode::Versionchange,
            description
                .stores
                .iter()
                .map(|store| store.name.clone())
                .collect(),
            IdbTransactionDurability::Default,
            TransactionState::Active,
            false,
            Some(old_description),
            ec,
        );
        let transaction = IdbTransaction::create(transaction, factory, ec)?;
        request.transaction_object.set(Some(transaction), ec);
        Ok(database)
    })?;
    request.upgraded.set(true);
    let database_value = database_value(&database, ec)?;
    // Step 10.1 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set request’s result to connection.
    request.result.set(database_value, ec);
    // Step 10.2 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set request’s transaction to transaction.
    request.transaction.set(transaction_id);
    // Step 10.3 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Set request’s done flag to true.
    request.done.set(true);
    // Step 10.5 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>: Let didThrow be the result of firing a version change event named upgradeneeded at request with old version and version.
    let outcome = fire_a_version_change_event(
        "upgradeneeded",
        &request.event_target,
        &[],
        old_version,
        Some(description.version),
        ec,
    )?;
    log_tla_event(
        ec,
        "IndexedDB",
        "ReturnFromUpgradeNeededHandler",
        vec![environment],
    );
    with_idb_factory(ec, |factory, ec| {
        let Some(transaction) = factory.find_transaction(transaction_id, ec) else {
            return Ok(());
        };
        finish_request_success_handler(&transaction, outcome.threw, true, ec)
    })?;
    Ok(())
}

/// Runs the queued versionchange event of step 10.2 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> or step 6 of <https://w3c.github.io/IndexedDB/#delete-a-database>.
fn handle_version_change(
    open_request: u64,
    open_request_factory: Uuid,
    connection: u64,
    old_version: u64,
    new_version: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireVersionChangeEvent",
        vec![environment.clone()],
    );
    let database = with_idb_factory(ec, |factory, ec| Ok(factory.find_database(connection, ec)))?;
    if let Some(database) = database
        && !database.close_pending.get()
    {
        // Step 10.2 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: For each entry of openConnections that does not have its close pending flag set to true, queue a database task to fire a version change event named versionchange at entry with db’s version and version.
        // Step 6 of <https://w3c.github.io/IndexedDB/#delete-a-database>: For each entry of openConnections that does not have its close pending flag set to true, queue a database task to fire a version change event named versionchange at entry with db’s version and null.
        fire_a_version_change_event(
            "versionchange",
            &database.event_target,
            &[],
            old_version,
            new_version,
            ec,
        )?;
        log_tla_event(
            ec,
            "IndexedDB",
            "ReturnFromVersionChangeHandler",
            vec![environment],
        );
        return send_version_change_dispatched(ec, open_request, open_request_factory, connection);
    }
    // Note: the connection closed before the event was fired, so the event is skipped and the wait ends without a handler return.
    send_version_change_dispatched(ec, open_request, open_request_factory, connection)
}

fn send_version_change_dispatched(
    ec: &mut dyn ExecutionContext<Types>,
    open_request: u64,
    open_request_factory: Uuid,
    connection: u64,
) -> Completion<(), Types> {
    let info = realm_idb_info(ec)?;
    send_indexeddb_request(
        ec,
        IndexedDbRequest::VersionChangeDispatched {
            reply: info.reply,
            open_request,
            open_request_factory,
            connection,
        },
    )
}

/// Runs the queued blocked event of step 10.4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection> or step 8 of <https://w3c.github.io/IndexedDB/#delete-a-database>.
fn handle_blocked(
    open_request: u64,
    old_version: u64,
    new_version: Option<u64>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireEventAtOpenRequest",
        vec![environment.clone()],
    );
    let request = with_idb_factory(ec, |factory, ec| {
        Ok(factory
            .find_open_request(open_request, ec)
            .map(|request| request.request.clone()))
    })?;
    if let Some(request) = request {
        // Step 10.4 of <https://w3c.github.io/IndexedDB/#open-a-database-connection>: If any of the connections in openConnections are still not closed, queue a database task to fire a version change event named blocked at request with db’s version and version.
        // Step 8 of <https://w3c.github.io/IndexedDB/#delete-a-database>: If any of the connections in openConnections are still not closed, queue a database task to fire a version change event named blocked at request with db’s version and null.
        fire_a_version_change_event(
            "blocked",
            &request.event_target,
            &[],
            old_version,
            new_version,
            ec,
        )?;
        log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
    }
    Ok(())
}

/// Runs the queued success steps of step 4.3.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>.
fn handle_delete_success(
    open_request: u64,
    old_version: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireEventAtOpenRequest",
        vec![environment.clone()],
    );
    let request = with_idb_factory(ec, |factory, ec| {
        Ok(factory
            .find_open_request(open_request, ec)
            .map(|request| request.request.clone()))
    })?;
    if let Some(request) = request {
        // Step 4.3.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase>: Otherwise, set request’s result to undefined, set request’s done flag to true, and fire a version change event named success at request with result and null.
        request.done.set(true);
        let undefined = ec.value_undefined();
        request.result.set(undefined, ec);
        fire_a_version_change_event("success", &request.event_target, &[], old_version, None, ec)?;
        log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
        with_idb_factory(ec, |factory, ec| {
            factory.remove_open_request(open_request, ec);
            Ok(())
        })?;
    }
    Ok(())
}

/// Runs the queued success steps of step 5.6 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>.
fn handle_request_success(
    request_id: u64,
    result: IdbRequestResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireASuccessEvent",
        vec![environment.clone()],
    );
    let (request, transaction, parents) = with_idb_factory(ec, |factory, ec| {
        let request = factory
            .find_request(request_id, ec)
            .ok_or_else(|| ec.new_type_error("missing request"))?;
        let transaction = if request.transaction.get() == 0 {
            None
        } else {
            request.transaction_object(factory, ec)
        };
        let parents = event_parents_for_request(factory, &request, ec);
        Ok((request, transaction, parents))
    })?;
    if request.done.get() {
        return Ok(());
    }
    if let Some(transaction) = transaction.as_ref() {
        if transaction.state.get() == TransactionState::Finished {
            return Ok(());
        }
        // Step 5.6.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Remove request from transaction’s request list.
        let list = transaction.request_list.borrow().clone();
        if list.contains(&request_id) {
            transaction
                .request_list
                .borrow_mut()
                .retain(|id| *id != request_id);
        }
        // Step 6 of <https://w3c.github.io/IndexedDB/#fire-a-success-event>: If transaction’s state is inactive, then set transaction’s state to active.
        // Note: Runs here as part of firing the success event the request’s done flag update precedes.
        if transaction.state.get() == TransactionState::Inactive {
            transaction.state.set(TransactionState::Active);
        }
    }
    let value = request_result_to_js(request_id, result, ec)?;
    // Step 5.6.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Set request’s done flag to true.
    request.done.set(true);
    // Step 5.6.4.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Set request’s result to result.
    request.result.set(value, ec);
    // Step 5.6.4.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Set request’s error to undefined.
    *request.error.borrow_mut() = None;
    // Step 7 of <https://w3c.github.io/IndexedDB/#fire-a-success-event>: Dispatch event at request with legacyOutputDidListenersThrowFlag.
    let outcome = dispatch_event_at_target_with_parents(
        ec,
        &request.event_target,
        &parents,
        "success",
        false,
        false,
    )?;
    log_tla_event(
        ec,
        "IndexedDB",
        "ReturnFromSuccessHandler",
        vec![environment],
    );
    if let Some(transaction) = transaction {
        finish_request_success_handler(&transaction, outcome.threw, false, ec)?;
    }
    Ok(())
}

/// Converts a stored operation result to the JS value assigned to a request result; the cursor branch runs the remaining steps of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>.
fn request_result_to_js(
    request_id: u64,
    result: IdbRequestResult,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    match result {
        IdbRequestResult::Undefined => Ok(ec.value_undefined()),
        IdbRequestResult::Value(record) => match record {
            Some(record) => serialized_record_to_js_value(&record, ec),
            None => Ok(ec.value_undefined()),
        },
        IdbRequestResult::Key(key) => match key {
            Some(key) => convert_key_to_value(&key, ec),
            None => Ok(ec.value_undefined()),
        },
        IdbRequestResult::KeyList(keys) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(keys.len() as f64);
            ec.create_data_property(array.clone(), length_key, length_value)?;
            for (index, key) in keys.iter().enumerate() {
                let value = convert_key_to_value(key, ec)?;
                let property_key = ec.property_key_from_index(index as u32);
                ec.create_data_property(array.clone(), property_key, value)?;
            }
            Ok(Types::value_from_object(array))
        }
        IdbRequestResult::ValueList(values) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(values.len() as f64);
            ec.create_data_property(array.clone(), length_key, length_value)?;
            for (index, item) in values.iter().enumerate() {
                let value = match &item.value {
                    Some(record) => serialized_record_to_js_value(record, ec)?,
                    None => ec.value_undefined(),
                };
                let property_key = ec.property_key_from_index(index as u32);
                ec.create_data_property(array.clone(), property_key, value)?;
            }
            Ok(Types::value_from_object(array))
        }
        IdbRequestResult::RecordList(records) => {
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(records.len() as f64);
            ec.create_data_property(array.clone(), length_key, length_value)?;
            for (index, record) in records.into_iter().enumerate() {
                let value = IdbRecord::create(record, ec)?;
                let property_key = ec.property_key_from_index(index as u32);
                ec.create_data_property(array.clone(), property_key, value)?;
            }
            Ok(Types::value_from_object(array))
        }
        IdbRequestResult::Count(count) => Ok(ec.value_from_number(count as f64)),
        IdbRequestResult::Cursor(data) => {
            let existing =
                with_idb_factory(ec, |factory, ec| Ok(factory.find_cursor(request_id, ec)))?;
            if let Some(cursor) = existing {
                // Step 9.2 of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>: If found record is not defined, then:
                // Step 10 of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>: Set cursor’s position to position.
                // Step 11 of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>: If source is an index, set cursor’s object store position to object store position.
                // Step 12 of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>: Set cursor’s key to found record’s key.
                // Step 13 of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>: If cursor’s key only flag is false, then:
                // Step 14 of <https://w3c.github.io/IndexedDB/#iterate-a-cursor>: Set cursor’s got value flag to true.
                match data {
                    Some(data) => {
                        let value = match &data.value {
                            Some(record) => serialized_record_to_js_value(record, ec)?,
                            None => ec.value_undefined(),
                        };
                        *cursor.key.borrow_mut() = Some(data.key);
                        *cursor.primary_key.borrow_mut() = Some(data.primary_key);
                        cursor.value.set(value, ec);
                        cursor.key_value.set(None, ec);
                        cursor.primary_key_value.set(None, ec);
                        cursor.got_value.set(true);
                        return cursor.object_value(ec);
                    }
                    None => {
                        *cursor.key.borrow_mut() = None;
                        *cursor.primary_key.borrow_mut() = None;
                        cursor.value.set(ec.value_undefined(), ec);
                        cursor.key_value.set(None, ec);
                        cursor.primary_key_value.set(None, ec);
                        cursor.got_value.set(false);
                        return Ok(ec.value_null());
                    }
                }
            }
            let Some(data) = data else {
                return Ok(ec.value_null());
            };
            let (request, source_idb, source_handle, transaction) =
                with_idb_factory(ec, |factory, ec| {
                    let request = factory
                        .find_request(request_id, ec)
                        .ok_or_else(|| ec.new_type_error("missing cursor request"))?;
                    let transaction = request.transaction_object(factory, ec).ok_or_else(|| {
                        dom_exception_named_value("InvalidStateError", "missing transaction", ec)
                    })?;
                    let source_object = request.source.get(ec);
                    let (source_idb, source_handle) = match &source_object {
                        Some(RequestSourceObject::ObjectStore(store)) => (
                            IdbSource::ObjectStore {
                                store: store.name_value(),
                            },
                            CursorSourceObject::ObjectStore(store.clone()),
                        ),
                        Some(RequestSourceObject::Index(index)) => (
                            IdbSource::Index {
                                store: index.store_value(),
                                index: index.name_value(),
                            },
                            CursorSourceObject::Index(index.clone()),
                        ),
                        Some(RequestSourceObject::Cursor(_)) | None => {
                            return Err(
                                ec.new_type_error("cursor request has no store or index source")
                            );
                        }
                    };
                    Ok((request, source_idb, source_handle, transaction))
                })?;
            let key = Some(data.key.clone());
            let primary_key = Some(data.primary_key.clone());
            let value = match &data.value {
                Some(record) => serialized_record_to_js_value(record, ec)?,
                None => ec.value_undefined(),
            };
            let has_value = data.value.is_some();
            let key_only = !has_value;
            let cursor = IdbCursor::new(
                transaction,
                request,
                source_idb,
                source_handle,
                data.direction,
                key,
                primary_key,
                value.clone(),
                key_only,
                ec,
            );
            if has_value {
                let object = IdbCursorWithValue::create(cursor, ec)?;
                let value = object.object_value(ec)?;
                with_idb_factory(ec, |factory, ec| {
                    factory.upsert_script_object(IdbScriptObject::CursorWithValue(object), ec);
                    Ok(())
                })?;
                Ok(value)
            } else {
                let cursor = IdbCursor::create(cursor, ec)?;
                let value = cursor.object_value(ec)?;
                with_idb_factory(ec, |factory, ec| {
                    factory.upsert_script_object(IdbScriptObject::Cursor(cursor), ec);
                    Ok(())
                })?;
                Ok(value)
            }
        }
    }
}

/// Runs step 8 of <https://w3c.github.io/IndexedDB/#fire-a-success-event> and step 10.6 of <https://w3c.github.io/IndexedDB/#upgrade-a-database> after the event handler returns.
fn finish_request_success_handler(
    transaction: &IdbTransaction,
    threw: bool,
    log_automatic_commit: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if transaction.state.get() == TransactionState::Active {
        // Step 8.1 of <https://w3c.github.io/IndexedDB/#fire-a-success-event>: Set transaction’s state to inactive.
        // Note: For an upgradeneeded event, these are step 10.6 of <https://w3c.github.io/IndexedDB/#upgrade-a-database>.
        transaction.state.set(TransactionState::Inactive);
        // Step 8.2 of <https://w3c.github.io/IndexedDB/#fire-a-success-event>: If legacyOutputDidListenersThrowFlag is true, then run abort a transaction with transaction and a newly created "AbortError" DOMException.
        if threw {
            return transaction.abort_a_transaction(
                Some(IdbError::new(
                    "AbortError",
                    "an event handler threw an exception",
                )),
                ec,
            );
        }
        // Step 8.3 of <https://w3c.github.io/IndexedDB/#fire-a-success-event>: If transaction’s request list is empty, then run commit a transaction with transaction.
        if transaction.request_list.borrow().is_empty() {
            if log_automatic_commit {
                let transaction_trace_id = trace_state_id(ec, transaction.id);
                log_tla_event(
                    ec,
                    "IndexedDB",
                    "AutomaticallyCommitATransaction",
                    vec![transaction_trace_id],
                );
            }
            let info = realm_idb_info(ec)?;
            transaction.state.set(TransactionState::Committing);
            send_indexeddb_request(
                ec,
                IndexedDbRequest::CommitTransaction {
                    reply: info.reply,
                    transaction: transaction.id,
                },
            )?;
        }
    }
    Ok(())
}

/// Runs step 8 of <https://w3c.github.io/IndexedDB/#fire-an-error-event> after the event handler returns.
fn finish_request_error_handler(
    transaction: &IdbTransaction,
    error: IdbError,
    canceled: bool,
    threw: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    if transaction.state.get() == TransactionState::Active {
        // Step 8.1 of <https://w3c.github.io/IndexedDB/#fire-an-error-event>: Set transaction’s state to inactive.
        transaction.state.set(TransactionState::Inactive);
        // Step 8.2 of <https://w3c.github.io/IndexedDB/#fire-an-error-event>: If legacyOutputDidListenersThrowFlag is true, then run abort a transaction with transaction and a newly created "AbortError" DOMException and terminate these steps.
        if threw {
            return transaction.abort_a_transaction(
                Some(IdbError::new(
                    "AbortError",
                    "an event handler threw an exception",
                )),
                ec,
            );
        }
        // Step 8.3 of <https://w3c.github.io/IndexedDB/#fire-an-error-event>: If event’s canceled flag is false, then run abort a transaction using transaction and request’s error, and terminate these steps.
        if !canceled {
            return transaction.abort_a_transaction(Some(error), ec);
        }
        // Step 8.4 of <https://w3c.github.io/IndexedDB/#fire-an-error-event>: If transaction’s request list is empty, then run commit a transaction with transaction.
        if transaction.request_list.borrow().is_empty() {
            let info = realm_idb_info(ec)?;
            transaction.state.set(TransactionState::Committing);
            return send_indexeddb_request(
                ec,
                IndexedDbRequest::CommitTransaction {
                    reply: info.reply,
                    transaction: transaction.id,
                },
            );
        }
    }
    Ok(())
}

/// Runs the queued error steps of step 5.6 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>.
fn handle_request_error(
    request_id: u64,
    error: IdbError,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireAnErrorEvent",
        vec![environment.clone()],
    );
    let (request, transaction, parents) = with_idb_factory(ec, |factory, ec| {
        let request = factory
            .find_request(request_id, ec)
            .ok_or_else(|| ec.new_type_error("missing request"))?;
        let transaction = if request.transaction.get() == 0 {
            None
        } else {
            request.transaction_object(factory, ec)
        };
        let parents = event_parents_for_request(factory, &request, ec);
        Ok((request, transaction, parents))
    })?;
    if let Some(transaction) = transaction.as_ref() {
        if transaction.state.get() == TransactionState::Finished {
            return Ok(());
        }
        // Step 5.6.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Remove request from transaction’s request list.
        transaction
            .request_list
            .borrow_mut()
            .retain(|id| *id != request_id);
        // Step 6 of <https://w3c.github.io/IndexedDB/#fire-an-error-event>: If transaction’s state is inactive, then set transaction’s state to active.
        if transaction.state.get() == TransactionState::Inactive {
            transaction.state.set(TransactionState::Active);
        }
    }
    // Step 5.6.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Set request’s done flag to true.
    request.done.set(true);
    // Step 5.6.3.1 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Set request’s result to undefined.
    let undefined = ec.value_undefined();
    request.result.set(undefined, ec);
    // Step 5.6.3.2 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Set request’s error to result.
    *request.error.borrow_mut() = Some(error.clone());
    // Step 5.6.3.3 of <https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request>: Fire an error event at request.
    let outcome = dispatch_event_at_target_with_parents(
        ec,
        &request.event_target,
        &parents,
        "error",
        true,
        true,
    )?;
    log_tla_event(ec, "IndexedDB", "ReturnFromErrorHandler", vec![environment]);
    if let Some(transaction) = transaction {
        finish_request_error_handler(&transaction, error, outcome.canceled, outcome.threw, ec)?;
    }
    Ok(())
}

/// Runs the queued request error steps of step 6 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>.
fn handle_abort_request(
    request_id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireAbortErrorAtRequest",
        vec![environment.clone()],
    );
    let (request, parents) = with_idb_factory(ec, |factory, ec| {
        let request = factory
            .find_request(request_id, ec)
            .ok_or_else(|| ec.new_type_error("missing request"))?;
        let parents = event_parents_for_request(factory, &request, ec);
        Ok((request, parents))
    })?;
    if request.done.get() {
        return Ok(());
    }
    // Step 6.1 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s done flag to true.
    request.done.set(true);
    // Step 6.2 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s result to undefined.
    let undefined = ec.value_undefined();
    request.result.set(undefined, ec);
    // Step 6.3 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s error to a newly created "AbortError" DOMException.
    *request.error.borrow_mut() = Some(IdbError::new("AbortError", "the transaction was aborted"));
    // Step 6.4 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Fire an event named error at request with its bubbles and cancelable attributes initialized to true.
    dispatch_event_at_target_with_parents(
        ec,
        &request.event_target,
        &parents,
        "error",
        true,
        true,
    )?;
    log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
    Ok(())
}

/// Runs the steps of <https://w3c.github.io/IndexedDB/#abort-a-transaction> before its step 6 and step 7 tasks when the parallel side aborts a transaction.
fn handle_transaction_abort_finalize(
    transaction_id: u64,
    description: Option<IdbDatabaseDescription>,
    error: Option<IdbError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(ec, "IndexedDB", "AbortTransactionSteps", vec![environment]);
    let transaction = with_idb_factory(ec, |factory, ec| {
        Ok(factory.find_transaction(transaction_id, ec))
    });
    let transaction = match transaction {
        Ok(transaction) => transaction,
        Err(_) => return Ok(()),
    };
    let Some(transaction) = transaction else {
        return Ok(());
    };
    // Step 3 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: If transaction is an upgrade transaction, run the steps to abort an upgrade transaction with transaction.
    if let Some(description) = description {
        transaction.abort_upgrade_transaction(&description, ec)?;
    }
    // Step 4 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set transaction’s state to finished.
    transaction.state.set(TransactionState::Finished);
    // Step 5 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set transaction’s error to error.
    *transaction.error.borrow_mut() = error;
    transaction.request_list.borrow_mut().clear();
    Ok(())
}

/// Runs the queued task of step 7 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>.
fn handle_transaction_aborted(
    transaction_id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(ec, "IndexedDB", "FireAbortEvent", vec![environment.clone()]);
    let transaction = with_idb_factory(ec, |factory, ec| {
        Ok(factory.find_transaction(transaction_id, ec))
    });
    let transaction = match transaction {
        Ok(transaction) => transaction,
        Err(_) => return Ok(()),
    };
    let Some(transaction) = transaction else {
        return Ok(());
    };
    // Step 7 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Queue a database task to run these steps:
    // Step 7.1 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: If transaction is an upgrade transaction, then set transaction’s connection’s associated database’s upgrade transaction to null.
    if transaction.mode == IdbTransactionMode::Versionchange {
        with_idb_factory(ec, |factory, ec| {
            if let Some(database) = factory.find_database(transaction.connection, ec) {
                database.upgrade_transaction.set(None);
            }
            Ok(())
        })?;
    }
    let parents = with_idb_factory(ec, |factory, ec| {
        Ok(event_parents_for_transaction(factory, &transaction, ec))
    })?;
    // Step 7.2 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Fire an event named abort at transaction with its bubbles attribute initialized to true.
    dispatch_event_at_target_with_parents(
        ec,
        &transaction.event_target,
        &parents,
        "abort",
        true,
        false,
    )?;
    // Step 7.3 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: If transaction is an upgrade transaction, then:
    if transaction.mode == IdbTransactionMode::Versionchange {
        with_idb_factory(ec, |factory, ec| {
            for open_request in factory.all_open_requests(ec) {
                let request = open_request.request.clone();
                if request.transaction.get() == transaction_id {
                    // Step 7.3.1 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Let request be the open request associated with transaction.
                    // Step 7.3.2 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s transaction to null.
                    request.transaction.set(0);
                    request.transaction_object.set(None, ec);
                    // Step 7.3.3 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s result to undefined.
                    let undefined = ec.value_undefined();
                    request.result.set(undefined, ec);
                    // Step 7.3.4 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s processed flag to false.
                    // Note: the processed flag lives in the network process; the open error task that follows leaves the request pending until it sets done true.
                    // Step 7.3.5 of <https://w3c.github.io/IndexedDB/#abort-a-transaction>: Set request’s done flag to false.
                    request.done.set(false);
                }
            }
            factory.prune_transaction(transaction_id, ec);
            Ok(())
        })?;
    }
    with_idb_factory(ec, |factory, ec| {
        factory.prune_transaction(transaction_id, ec);
        Ok(())
    })?;
    log_tla_event(ec, "IndexedDB", "ReturnFromAbortHandler", vec![environment]);
    Ok(())
}

/// Runs the queued steps of step 2.5 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>.
fn handle_transaction_complete(
    transaction_id: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(
        ec,
        "IndexedDB",
        "FireCompleteEvent",
        vec![environment.clone()],
    );
    let transaction = with_idb_factory(ec, |factory, ec| {
        Ok(factory.find_transaction(transaction_id, ec))
    });
    let transaction = match transaction {
        Ok(transaction) => transaction,
        Err(_) => return Ok(()),
    };
    let Some(transaction) = transaction else {
        return Ok(());
    };
    // Step 2.5.1 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: If transaction is an upgrade transaction, then set transaction’s connection’s associated database’s upgrade transaction to null.
    if transaction.mode == IdbTransactionMode::Versionchange {
        with_idb_factory(ec, |factory, ec| {
            if let Some(database) = factory.find_database(transaction.connection, ec) {
                database.upgrade_transaction.set(None);
            }
            Ok(())
        })?;
    }
    // Step 2.5.2 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Set transaction’s state to finished.
    transaction.state.set(TransactionState::Finished);
    transaction.request_list.borrow_mut().clear();
    // Note: the parallel side marks the transaction committed when step 2.5.2 sets the state to finished, before the event fires, so a complete handler can create a new transaction without the old one still being live there.
    let info = realm_idb_info(ec)?;
    send_indexeddb_request(
        ec,
        IndexedDbRequest::TransactionCommitted {
            reply: info.reply,
            transaction: transaction_id,
        },
    )?;
    let parents = with_idb_factory(ec, |factory, ec| {
        Ok(event_parents_for_transaction(factory, &transaction, ec))
    })?;
    // Step 2.5.3 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: Fire an event named complete at transaction.
    dispatch_event_at_target_with_parents(
        ec,
        &transaction.event_target,
        &parents,
        "complete",
        false,
        false,
    )?;
    // Step 2.5.4 of <https://w3c.github.io/IndexedDB/#commit-a-transaction>: If transaction is an upgrade transaction, then let request be the request associated with transaction and set request’s transaction to null.
    with_idb_factory(ec, |factory, ec| {
        for open_request in factory.all_open_requests(ec) {
            let request = open_request.request.clone();
            if request.transaction.get() == transaction_id {
                request.transaction.set(0);
                request.transaction_object.set(None, ec);
            }
        }
        factory.prune_transaction(transaction_id, ec);
        Ok(())
    })?;
    log_tla_event(
        ec,
        "IndexedDB",
        "ReturnFromCompleteHandler",
        vec![environment],
    );
    Ok(())
}

/// Runs the queued close event of step 4 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>.
fn handle_close_event(
    connection: u64,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(ec, "IndexedDB", "FireCloseEvent", vec![environment.clone()]);
    let database = with_idb_factory(ec, |factory, ec| Ok(factory.find_database(connection, ec)))?;
    if let Some(database) = database {
        // Step 4 of <https://w3c.github.io/IndexedDB/#close-a-database-connection>: If the forced flag is true, then fire an event named close at connection.
        dispatch_event_at_target(ec, &database.event_target, "close", false, false, &[])?;
        log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
    }
    Ok(())
}

/// Runs the queued resolution steps of step 4 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>.
fn handle_settle_databases(
    promise: u64,
    result: Result<Vec<(IdbName, u64)>, IdbError>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    let environment = trace_environment_id(ec);
    log_tla_event(ec, "IndexedDB", "SettlePromise", vec![environment.clone()]);
    let resolvers = with_idb_factory(ec, |factory, ec| {
        Ok(factory.take_pending_promise(promise, ec))
    })?;
    let Some(resolvers) = resolvers else {
        return Ok(());
    };
    match result {
        Ok(databases) => {
            // Step 4.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Let result be a new list.
            let array = ec.create_empty_array();
            let length_key = ec.property_key_from_str("length");
            let length_value = ec.value_from_number(databases.len() as f64);
            ec.create_data_property(array.clone(), length_key, length_value)?;
            // Step 4.3 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: For each db of databases:
            // Note: sqlite::list_databases ran step 4.1 and skipped version 0 for step 4.3.1.
            for (index, (name, version)) in databases.iter().enumerate() {
                // Step 4.3.2 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Let info be a new IDBDatabaseInfo dictionary.
                let info = ec.create_plain_object(None);
                // Step 4.3.3 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Set info’s name dictionary member to db’s name.
                let name_key = ec.property_key_from_str("name");
                let name_value = ec.value_from_string(ec.js_string_from_utf16(&name.0));
                ec.set(info.clone(), name_key, name_value, true)?;
                // Step 4.3.4 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Set info’s version dictionary member to db’s version.
                let version_key = ec.property_key_from_str("version");
                let version_value = ec.value_from_number(*version as f64);
                ec.set(info.clone(), version_key, version_value, true)?;
                // Step 4.3.5 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Append info to result.
                let key = ec.property_key_from_index(index as u32);
                ec.create_data_property(array.clone(), key, Types::value_from_object(info))?;
            }
            // Step 4.4 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Queue a database task to resolve p with result.
            // Note: this handler runs in the queued database task and resolves p with result.
            resolvers.resolve(Types::value_from_object(array), ec)?;
        }
        Err(error) => {
            // Step 4.1 of <https://w3c.github.io/IndexedDB/#dom-idbfactory-databases>: Let databases be the set of databases in storageKey. If this cannot be determined for any reason, then queue a database task to reject p with an appropriate error (e.g. an "UnknownError" DOMException) and terminate these steps.
            let value = dom_exception_named_value(&error.name, &error.message, ec);
            resolvers.reject(value, ec)?;
        }
    }
    log_tla_event(ec, "IndexedDB", "ReturnFromOtherHandler", vec![environment]);
    Ok(())
}
