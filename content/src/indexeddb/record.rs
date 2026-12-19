use ipc_messages::indexeddb::{IdbKey, IdbRecordValue};
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::{Completion, ExecutionContext, JsTypes, gc_struct};

use crate::indexeddb::key::{convert_key_to_value, serialized_record_to_js_value};
use crate::js::Types;
use crate::webidl::bindings::create_interface_instance;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://w3c.github.io/IndexedDB/#idbrecord>
#[gc_struct]
pub(crate) struct IdbRecord {
    /// The `IDBRecord` platform object's JS wrapper (<https://w3c.github.io/IndexedDB/#idbrecord>).
    pub(crate) reflector: Option<JsObject>,

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-key>
    #[ignore_trace]
    pub(crate) key: IdbKey,

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-primarykey>
    #[ignore_trace]
    pub(crate) primary_key: IdbKey,

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-value>
    pub(crate) value: GcCell<JsValue>,

    /// Cached value of the `key` getter (<https://w3c.github.io/IndexedDB/#dom-idbrecord-key>).
    pub(crate) key_value: GcCell<Option<JsValue>>,

    /// Cached value of the `primaryKey` getter (<https://w3c.github.io/IndexedDB/#dom-idbrecord-primarykey>).
    pub(crate) primary_key_value: GcCell<Option<JsValue>>,
}

impl IdbRecord {
    pub(crate) fn create(
        record: IdbRecordValue,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        let value = serialized_record_to_js_value(&record.value, ec)?;
        let record = Self {
            reflector: None,
            key: record.key,
            primary_key: record.primary_key,
            value: gc_cell_new(value, ec),
            key_value: gc_cell_new(None, ec),
            primary_key_value: gc_cell_new(None, ec),
        };
        let object = create_interface_instance::<Types, IdbRecord>(record, ec)?;
        Ok(Types::value_from_object(object))
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-key>
    pub(crate) fn key(&self, ec: &mut dyn ExecutionContext<Types>) -> Completion<JsValue, Types> {
        // The key getter steps are to return the result of converting a key to a value with this’s key.
        if let Some(value) = self.key_value.get(ec) {
            return Ok(value);
        }
        let value = convert_key_to_value(&self.key, ec)?;
        self.key_value.set(Some(value.clone()), ec);
        Ok(value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-primarykey>
    pub(crate) fn primary_key(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<JsValue, Types> {
        // The primaryKey getter steps are to return the result of converting a key to a value with this’s primary key.
        if let Some(value) = self.primary_key_value.get(ec) {
            return Ok(value);
        }
        let value = convert_key_to_value(&self.primary_key, ec)?;
        self.primary_key_value.set(Some(value.clone()), ec);
        Ok(value)
    }

    /// <https://w3c.github.io/IndexedDB/#dom-idbrecord-value>
    pub(crate) fn value(&self, ec: &mut dyn ExecutionContext<Types>) -> JsValue {
        // The value getter steps are to return this’s value.
        self.value.get(ec)
    }
}
