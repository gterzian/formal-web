//! Platform objects of the Indexed Database API.
//!
//! <https://w3c.github.io/IndexedDB/#constructs>

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ipc_messages::indexeddb::{
    IdbCursorDirection, IdbDatabaseDescription, IdbError, IdbKey, IdbKeyPath, IdbName, IdbSource,
    IdbTransactionDurability, IdbTransactionMode,
};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{ExecutionContext, JsTypes, PromiseResolvers};

use crate::dom::event::{Event, EventTarget, EventTargetAccess, HasEvent};
use crate::js::Types;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#transaction-state>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransactionState {
    Active,
    Inactive,
    Committing,
    Finished,
}

/// The source of a request or cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RequestSource {
    None,
    ObjectStore(IdbName),
    Index(IdbName, IdbName),
}

impl RequestSource {
    pub(crate) fn to_idb_source(&self) -> Option<IdbSource> {
        match self {
            Self::None => None,
            Self::ObjectStore(store) => Some(IdbSource::ObjectStore {
                store: store.clone(),
            }),
            Self::Index(store, index) => Some(IdbSource::Index {
                store: store.clone(),
                index: index.clone(),
            }),
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#request-construct>
#[gc_struct]
pub(crate) struct IdbRequestBase {
    pub(crate) event_target: EventTarget,
    pub(crate) result: GcCell<JsValue>,
    #[ignore_trace]
    pub(crate) id: u64,
    #[ignore_trace]
    pub(crate) transaction: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) source: Rc<RefCell<RequestSource>>,
    #[ignore_trace]
    pub(crate) done: Rc<Cell<bool>>,
    #[ignore_trace]
    pub(crate) error: Rc<RefCell<Option<IdbError>>>,
    /// The result of a successful request before conversion (kept so the
    /// request can be re-read when the cursor continues).
    #[ignore_trace]
    pub(crate) database_name: Rc<RefCell<Option<IdbName>>>,
    #[ignore_trace]
    pub(crate) upgraded: Rc<Cell<bool>>,
}

impl IdbRequestBase {
    pub(crate) fn new(
        id: u64,
        transaction: u64,
        source: RequestSource,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let undefined = ec.value_undefined();
        Self {
            event_target: EventTarget::new(ec),
            result: gc_cell_new(undefined, ec),
            id,
            transaction: Rc::new(Cell::new(transaction)),
            source: Rc::new(RefCell::new(source)),
            done: Rc::new(Cell::new(false)),
            error: Rc::new(RefCell::new(None)),
            database_name: Rc::new(RefCell::new(None)),
            upgraded: Rc::new(Cell::new(false)),
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#idbrequest>
#[gc_struct]
pub(crate) struct IdbRequest {
    pub(crate) base: IdbRequestBase,
}

/// <https://w3c.github.io/IndexedDB/#request-open-request>
#[gc_struct]
pub(crate) struct IdbOpenDBRequest {
    pub(crate) base: IdbRequestBase,
}

/// <https://w3c.github.io/IndexedDB/#idbdatabase>
#[gc_struct]
pub(crate) struct IdbDatabase {
    pub(crate) event_target: EventTarget,
    #[ignore_trace]
    pub(crate) connection: u64,
    #[ignore_trace]
    pub(crate) name: IdbName,
    #[ignore_trace]
    pub(crate) description: Rc<RefCell<IdbDatabaseDescription>>,
    #[ignore_trace]
    pub(crate) close_pending: Rc<Cell<bool>>,
    #[ignore_trace]
    pub(crate) upgrade_transaction: Rc<Cell<Option<u64>>>,
}

impl IdbDatabase {
    pub(crate) fn new(
        connection: u64,
        name: IdbName,
        description: IdbDatabaseDescription,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            event_target: EventTarget::new(ec),
            connection,
            name,
            description: Rc::new(RefCell::new(description)),
            close_pending: Rc::new(Cell::new(false)),
            upgrade_transaction: Rc::new(Cell::new(None)),
        }
    }
}

impl EventTargetAccess for IdbDatabase {
    fn get_event_target(&self, _ec: &mut dyn ExecutionContext<Types>) -> EventTarget {
        self.event_target.clone()
    }
}

/// <https://w3c.github.io/IndexedDB/#idbtransaction>
#[gc_struct]
pub(crate) struct IdbTransaction {
    pub(crate) event_target: EventTarget,
    #[ignore_trace]
    pub(crate) id: u64,
    #[ignore_trace]
    pub(crate) connection: u64,
    #[ignore_trace]
    pub(crate) mode: IdbTransactionMode,
    #[ignore_trace]
    pub(crate) scope: Rc<RefCell<Vec<IdbName>>>,
    #[ignore_trace]
    pub(crate) state: Rc<Cell<TransactionState>>,
    #[ignore_trace]
    pub(crate) request_list: Rc<RefCell<Vec<u64>>>,
    #[ignore_trace]
    pub(crate) cleanup_pending: Rc<Cell<bool>>,
    #[ignore_trace]
    pub(crate) durability: IdbTransactionDurability,
    #[ignore_trace]
    pub(crate) error: Rc<RefCell<Option<IdbError>>>,
    /// Cached IDBObjectStore objects for this transaction (SameObject).
    pub(crate) object_stores: GcCell<Vec<(IdbObjectStore, JsObject)>>,
    /// Cached IDBIndex objects for this transaction (SameObject).
    pub(crate) indexes: GcCell<Vec<(IdbIndex, JsObject)>>,
    /// The database's state before an upgrade transaction, restored if the
    /// transaction aborts.
    #[ignore_trace]
    pub(crate) old_description: Rc<RefCell<Option<IdbDatabaseDescription>>>,
}

impl IdbTransaction {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: u64,
        connection: u64,
        mode: IdbTransactionMode,
        scope: Vec<IdbName>,
        durability: IdbTransactionDurability,
        state: TransactionState,
        cleanup_pending: bool,
        old_description: Option<IdbDatabaseDescription>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        let object_stores = gc_cell_new(Vec::new(), ec);
        let indexes = gc_cell_new(Vec::new(), ec);
        Self {
            event_target: EventTarget::new(ec),
            id,
            connection,
            mode,
            scope: Rc::new(RefCell::new(scope)),
            state: Rc::new(Cell::new(state)),
            request_list: Rc::new(RefCell::new(Vec::new())),
            cleanup_pending: Rc::new(Cell::new(cleanup_pending)),
            durability,
            error: Rc::new(RefCell::new(None)),
            object_stores,
            indexes,
            old_description: Rc::new(RefCell::new(old_description)),
        }
    }
}

impl EventTargetAccess for IdbTransaction {
    fn get_event_target(&self, _ec: &mut dyn ExecutionContext<Types>) -> EventTarget {
        self.event_target.clone()
    }
}

/// <https://w3c.github.io/IndexedDB/#idbobjectstore>
#[gc_struct]
pub(crate) struct IdbObjectStore {
    #[ignore_trace]
    pub(crate) transaction: u64,
    #[ignore_trace]
    pub(crate) name: IdbName,
    #[ignore_trace]
    pub(crate) key_path: IdbKeyPath,
    #[ignore_trace]
    pub(crate) auto_increment: bool,
    pub(crate) key_path_cache: GcCell<Option<JsValue>>,
}

/// <https://w3c.github.io/IndexedDB/#idbindex>
#[gc_struct]
pub(crate) struct IdbIndex {
    #[ignore_trace]
    pub(crate) transaction: u64,
    #[ignore_trace]
    pub(crate) store: IdbName,
    #[ignore_trace]
    pub(crate) name: IdbName,
    #[ignore_trace]
    pub(crate) key_path: IdbKeyPath,
    #[ignore_trace]
    pub(crate) unique: bool,
    #[ignore_trace]
    pub(crate) multi_entry: bool,
    pub(crate) key_path_cache: GcCell<Option<JsValue>>,
}

/// <https://w3c.github.io/IndexedDB/#key-range>
#[gc_struct]
pub(crate) struct IdbKeyRange {
    #[ignore_trace]
    pub(crate) range: ipc_messages::indexeddb::IdbKeyRange,
}

/// <https://w3c.github.io/IndexedDB/#idbcursor>
#[gc_struct]
pub(crate) struct IdbCursor {
    #[ignore_trace]
    pub(crate) request: u64,
    #[ignore_trace]
    pub(crate) transaction: u64,
    #[ignore_trace]
    pub(crate) source: IdbSource,
    #[ignore_trace]
    pub(crate) direction: IdbCursorDirection,
    #[ignore_trace]
    pub(crate) key: Rc<RefCell<Option<IdbKey>>>,
    #[ignore_trace]
    pub(crate) primary_key: Rc<RefCell<Option<IdbKey>>>,
    pub(crate) value: GcCell<JsValue>,
    pub(crate) key_value: GcCell<Option<JsValue>>,
    pub(crate) primary_key_value: GcCell<Option<JsValue>>,
    #[ignore_trace]
    pub(crate) got_value: Rc<Cell<bool>>,
}

impl IdbCursor {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        request: u64,
        transaction: u64,
        source: IdbSource,
        direction: IdbCursorDirection,
        key: Option<IdbKey>,
        primary_key: Option<IdbKey>,
        value: JsValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            request,
            transaction,
            source,
            direction,
            key: Rc::new(RefCell::new(key)),
            primary_key: Rc::new(RefCell::new(primary_key)),
            value: gc_cell_new(value, ec),
            key_value: gc_cell_new(None, ec),
            primary_key_value: gc_cell_new(None, ec),
            got_value: Rc::new(Cell::new(true)),
        }
    }
}

/// <https://w3c.github.io/IndexedDB/#idbcursorwithvalue>
#[gc_struct]
pub(crate) struct IdbCursorWithValue {
    pub(crate) cursor: IdbCursor,
}

/// <https://w3c.github.io/IndexedDB/#idbdatabase>
#[gc_struct]
pub(crate) struct IdbFactory {}

/// <https://w3c.github.io/IndexedDB/#idbversionchangeevent>
#[gc_struct]
pub(crate) struct IdbVersionChangeEvent {
    pub(crate) event: Event,
    #[ignore_trace]
    pub(crate) old_version: u64,
    #[ignore_trace]
    pub(crate) new_version: Option<u64>,
}

impl HasEvent for IdbVersionChangeEvent {
    fn event(&self) -> &Event {
        &self.event
    }

    fn event_mut(&mut self) -> &mut Event {
        &mut self.event
    }
}

#[gc_struct]
pub(crate) struct PendingPromise {
    #[ignore_trace]
    pub(crate) id: u64,
    pub(crate) resolvers: PromiseResolvers<Types>,
}

/// The post-event steps of an Indexed Database event, run after the
/// microtask checkpoint that follows the event dispatch.
#[derive(Debug, Clone)]
pub(crate) enum HandlerCompletion {
    RequestSuccess {
        transaction: u64,
        threw: bool,
    },
    RequestError {
        transaction: u64,
        error: IdbError,
        canceled: bool,
        threw: bool,
    },
    UpgradeNeeded {
        transaction: u64,
        threw: bool,
    },
    VersionChange {
        open_request: u64,
        connection: u64,
    },
    Other,
}

/// The IndexedDB state of one realm's script objects.
///
/// <https://w3c.github.io/IndexedDB/#constructs>
#[gc_struct]
pub(crate) struct IndexedDbState {
    pub(crate) factory: GcCell<Option<JsObject>>,
    pub(crate) requests: GcCell<Vec<IdbRequest>>,
    pub(crate) open_requests: GcCell<Vec<IdbOpenDBRequest>>,
    pub(crate) databases: GcCell<Vec<IdbDatabase>>,
    pub(crate) transactions: GcCell<Vec<IdbTransaction>>,
    pub(crate) promises: GcCell<Vec<PendingPromise>>,
    pub(crate) cursors: GcCell<Vec<(IdbCursor, JsObject)>>,
    pub(crate) cursors_with_value: GcCell<Vec<(IdbCursorWithValue, JsObject)>>,
    #[ignore_trace]
    pub(crate) next_open: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) next_request: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) next_promise: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) next_transaction: Rc<Cell<u64>>,
    #[ignore_trace]
    pub(crate) pending_handler_completion: Rc<RefCell<Option<HandlerCompletion>>>,
}

impl IndexedDbState {
    pub(crate) fn new(ec: &mut dyn ExecutionContext<Types>) -> Self {
        Self {
            factory: gc_cell_new(None, ec),
            requests: gc_cell_new(Vec::new(), ec),
            open_requests: gc_cell_new(Vec::new(), ec),
            databases: gc_cell_new(Vec::new(), ec),
            transactions: gc_cell_new(Vec::new(), ec),
            promises: gc_cell_new(Vec::new(), ec),
            cursors: gc_cell_new(Vec::new(), ec),
            cursors_with_value: gc_cell_new(Vec::new(), ec),
            next_open: Rc::new(Cell::new(1)),
            next_request: Rc::new(Cell::new(1)),
            next_promise: Rc::new(Cell::new(1)),
            next_transaction: Rc::new(Cell::new(1_000_000)),
            pending_handler_completion: Rc::new(RefCell::new(None)),
        }
    }
}
