//! Core traits: `JsEngine<T>`, `ExecutionContext<T>`, `EcmascriptHost<T>`, `HostHooks<T>`
//!
//! See `js_engine/README.md` for design notes and remaining work.

use std::rc::Rc;

use log::error;

use crate::enums::{
    IntegrityLevel, IteratorKind, PromiseRejectionOperation, SharedMemoryOrder,
    TypedArrayElementType,
};
use crate::gc::{PlatformData, PlatformDataMut};
use crate::records::{
    IteratorRecord, ModuleRequest, PromiseCapability, PromiseResolvers, RealmIntrinsics,
};
use crate::types::{JsTypes, JsTypesWithRealm};
use crate::{Numeric, PreferredType, PropertyDescriptor, RootedPromiseCapability};

/// <https://tc39.es/ecma262/#sec-completion-record-specification-type>
pub type Completion<T, Ty> = Result<T, <Ty as JsTypes>::JsValue>;
pub type RealmJob<T> = Box<dyn FnOnce(&mut dyn ExecutionContext<T>)>;
pub type MapEntries<T> = Vec<(<T as JsTypes>::JsValue, <T as JsTypes>::JsValue)>;
pub type BuiltinFunction<T> = fn(
    &[<T as JsTypes>::JsValue],
    <T as JsTypes>::JsValue,
    &mut dyn ExecutionContext<T>,
) -> Completion<<T as JsTypes>::JsValue, T>;
pub type BuiltinClosure<T> = Box<
    dyn Fn(
        &[<T as JsTypes>::JsValue],
        <T as JsTypes>::JsValue,
        &mut dyn ExecutionContext<T>,
    ) -> Completion<<T as JsTypes>::JsValue, T>,
>;

/// <https://webidl.spec.whatwg.org/#call-a-user-objects-operation>
/// <https://webidl.spec.whatwg.org/#invoke-a-callback-function>
pub trait EcmascriptHost<T: JsTypes> {
    /// <https://tc39.es/ecma262/#sec-get-o-p>
    fn get(&mut self, object: &T::JsObject, property: &str) -> Completion<T::JsValue, T>;

    /// <https://tc39.es/ecma262/#sec-iscallable>
    fn is_callable(&self, value: &T::JsValue) -> bool;

    /// <https://tc39.es/ecma262/#sec-call>
    fn call(
        &mut self,
        callable: &T::JsObject,
        this_arg: &T::JsValue,
        args: &[T::JsValue],
    ) -> Completion<T::JsValue, T>;

    /// <https://html.spec.whatwg.org/#perform-a-microtask-checkpoint>
    fn perform_a_microtask_checkpoint(&mut self) -> Completion<(), T>;

    /// Report an exception thrown from a callback to the host environment.
    fn report_exception(&mut self, error: T::JsValue);

    /// <https://testutils.spec.whatwg.org/#the-testutils-namespace>
    /// Perform implementation-defined garbage collection covering at least
    /// the entry realm.
    fn gc(&mut self);

    // ── Value construction — needed by CreateBuiltinFunction closures ────

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    fn value_undefined(&mut self) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    fn value_null(&mut self) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    fn value_from_bool(&mut self, b: bool) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    fn value_from_number(&mut self, n: f64) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    fn value_from_string(&mut self, s: T::JsString) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    /// Construct a `JsString` value from a `&str`.
    fn js_string_from_str(&self, s: &str) -> T::JsString;

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    /// Construct a `JsString` value from UTF-16 code units, preserving lone
    /// surrogates (a `&str` cannot represent them).
    fn js_string_from_utf16(&self, units: &[u16]) -> T::JsString;
}

// ────────────────────────────────────────────────────────────────────────────
// <https://tc39.es/ecma262/#sec-execution-contexts>
//
// The running execution context.  Provides all ECMA-262 abstract operations
// that implicitly reference the surrounding agent's running execution context.
// This is the type threaded through every binding function, domain method, and
// dispatch call — it IS the HTML spec's "realm execution context".
// ────────────────────────────────────────────────────────────────────────────

/// <https://tc39.es/ecma262/#sec-execution-contexts>
pub trait ExecutionContext<T: JsTypes + JsTypesWithRealm>: EcmascriptHost<T> {
    /// Downcast to `&mut dyn Any` for extracting the concrete engine type.
    fn as_any_mut(&mut self) -> &mut dyn core::any::Any;

    /// Downcast to `&dyn Any` for extracting the concrete engine type.
    fn as_any(&self) -> &dyn core::any::Any;
    // ────────────────────────────────────────────────────────────────────────
    // §7.1 Type Conversion
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-toprimitive>
    fn to_primitive(
        &mut self,
        input: T::JsValue,
        preferred_type: Option<PreferredType>,
    ) -> Completion<T::JsValue, T>;

    /// <https://tc39.es/ecma262/#sec-toboolean>
    fn to_boolean(&self, value: &T::JsValue) -> bool;

    /// <https://tc39.es/ecma262/#sec-tonumber>
    fn to_number(&mut self, value: T::JsValue) -> Completion<f64, T>;

    /// <https://tc39.es/ecma262/#sec-tonumeric>
    fn to_numeric(&mut self, value: T::JsValue) -> Completion<Numeric<T>, T>;

    /// <https://tc39.es/ecma262/#sec-toint32>
    fn to_int32(&mut self, value: T::JsValue) -> Completion<i32, T>;

    /// <https://tc39.es/ecma262/#sec-touint32>
    fn to_uint32(&mut self, value: T::JsValue) -> Completion<u32, T>;

    /// <https://tc39.es/ecma262/#sec-toint16>
    fn to_int16(&mut self, value: T::JsValue) -> Completion<i16, T>;

    /// <https://tc39.es/ecma262/#sec-touint16>
    fn to_uint16(&mut self, value: T::JsValue) -> Completion<u16, T>;

    /// <https://tc39.es/ecma262/#sec-toint8>
    fn to_int8(&mut self, value: T::JsValue) -> Completion<i8, T>;

    /// <https://tc39.es/ecma262/#sec-touint8>
    fn to_uint8(&mut self, value: T::JsValue) -> Completion<u8, T>;

    /// <https://tc39.es/ecma262/#sec-touint8clamp>
    fn to_uint8_clamp(&mut self, value: T::JsValue) -> Completion<u8, T>;

    /// <https://tc39.es/ecma262/#sec-tobigint>
    fn to_bigint(&mut self, value: T::JsValue) -> Completion<T::JsBigInt, T>;

    /// <https://tc39.es/ecma262/#sec-stringtobigint>
    fn string_to_bigint(&mut self, string: T::JsString) -> Option<T::JsBigInt>;

    /// <https://tc39.es/ecma262/#sec-tostring>
    fn to_js_string(&mut self, value: T::JsValue) -> Completion<T::JsString, T>;

    /// <https://tc39.es/ecma262/#sec-toobject>
    fn to_object(&mut self, value: T::JsValue) -> Completion<T::JsObject, T>;

    /// <https://tc39.es/ecma262/#sec-topropertykey>
    fn to_property_key(&mut self, value: T::JsValue) -> Completion<T::PropertyKey, T>;

    /// <https://tc39.es/ecma262/#sec-tolength>
    fn to_length(&mut self, value: T::JsValue) -> Completion<u64, T>;

    /// <https://tc39.es/ecma262/#sec-canonicalnumericindexstring>
    fn canonical_numeric_index_string(&self, argument: &T::JsString) -> Option<f64>;

    /// <https://tc39.es/ecma262/#sec-toindex>
    fn to_index(&mut self, value: T::JsValue) -> Completion<u64, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §7.2 Testing and Comparison
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-requireobjectcoercible>
    fn require_object_coercible(&mut self, value: T::JsValue) -> Completion<T::JsValue, T>;

    /// <https://tc39.es/ecma262/#sec-isarray>
    fn is_array(&mut self, value: &T::JsValue) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-isconstructor>
    fn is_constructor(&self, value: &T::JsValue) -> bool;

    /// <https://tc39.es/ecma262/#sec-isextensible>
    fn is_extensible(&mut self, object: &T::JsObject) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-isintegralnumber>
    fn is_integral_number(&self, value: &T::JsValue) -> bool;

    /// <https://tc39.es/ecma262/#sec-ispropertykey>
    fn is_property_key(&self, value: &T::JsValue) -> bool;

    /// <https://tc39.es/ecma262/#sec-samevalue>
    fn same_value(&self, x: &T::JsValue, y: &T::JsValue) -> bool;

    /// Whether two object handles denote the same object.  Backends with a
    /// cheap exact identity fast path override this; the default compares the
    /// values through `same_value`.
    fn same_object(&self, left: &T::JsObject, right: &T::JsObject) -> bool {
        self.same_value(
            &T::value_from_object(left.clone()),
            &T::value_from_object(right.clone()),
        )
    }

    /// A stable hash of an object's identity, or 0 when the backend has no
    /// identity hash.  Two handles to one object return the same hash, but a
    /// hash collision is possible: callers must verify with `same_object`.
    fn object_identity_hash(&self, _object: &T::JsObject) -> u32 {
        0
    }

    /// <https://tc39.es/ecma262/#sec-samevaluezero>
    fn same_value_zero(&self, x: &T::JsValue, y: &T::JsValue) -> bool;

    /// <https://tc39.es/ecma262/#sec-islooselyequal>
    fn is_loosely_equal(&mut self, x: T::JsValue, y: T::JsValue) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-isstrictlyequal>
    fn is_strictly_equal(&self, x: &T::JsValue, y: &T::JsValue) -> bool;

    // ────────────────────────────────────────────────────────────────────────
    // §7.3 Operations on Objects
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-get-o-p>
    fn get(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
    ) -> Completion<T::JsValue, T>;

    /// <https://tc39.es/ecma262/#sec-getv>
    fn get_v(
        &mut self,
        value: T::JsValue,
        property_key: T::PropertyKey,
    ) -> Completion<T::JsValue, T>;

    /// <https://tc39.es/ecma262/#sec-set-o-p-v-throw>
    fn set(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
        value: T::JsValue,
        throw: bool,
    ) -> Completion<(), T>;

    /// <https://tc39.es/ecma262/#sec-createdataproperty>
    fn create_data_property(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
        value: T::JsValue,
    ) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-topropertydescriptor>
    fn to_property_descriptor(
        &mut self,
        desc_obj: T::JsObject,
    ) -> Completion<PropertyDescriptor<T>, T>;

    /// <https://tc39.es/ecma262/#sec-definepropertyorthrow>
    fn define_property_or_throw(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
        descriptor: PropertyDescriptor<T>,
    ) -> Completion<(), T>;

    /// <https://tc39.es/ecma262/#sec-deletepropertyorthrow>
    fn delete_property_or_throw(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
    ) -> Completion<(), T>;

    /// <https://tc39.es/ecma262/#sec-getprototypeof>
    fn get_prototype_of(&mut self, object: T::JsObject) -> Completion<Option<T::JsObject>, T>;

    /// <https://tc39.es/ecma262/#sec-setprototypeof>
    fn set_prototype(
        &mut self,
        object: T::JsObject,
        prototype: Option<T::JsObject>,
    ) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-getmethod>
    fn get_method(
        &mut self,
        value: T::JsValue,
        property_key: T::PropertyKey,
    ) -> Completion<Option<T::Function>, T>;

    /// <https://tc39.es/ecma262/#sec-hasproperty>
    fn has_property(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
    ) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-hasownproperty>
    fn has_own_property(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
    ) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-ordinaryownpropertykeys>
    fn own_property_keys(&mut self, object: T::JsObject) -> Completion<Vec<T::PropertyKey>, T>;

    /// <https://tc39.es/ecma262/#sec-ordinarygetownproperty>
    fn get_own_property(
        &mut self,
        object: T::JsObject,
        property_key: T::PropertyKey,
    ) -> Completion<Option<PropertyDescriptor<T>>, T>;

    /// <https://tc39.es/ecma262/#sec-construct>
    fn construct(
        &mut self,
        function: T::Constructor,
        args: &[T::JsValue],
        new_target: Option<T::Constructor>,
    ) -> Completion<T::JsObject, T>;

    /// <https://tc39.es/ecma262/#sec-setintegritylevel>
    fn set_integrity_level(
        &mut self,
        object: T::JsObject,
        level: IntegrityLevel,
    ) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-testintegritylevel>
    fn test_integrity_level(
        &mut self,
        object: T::JsObject,
        level: IntegrityLevel,
    ) -> Completion<bool, T>;

    /// <https://tc39.es/ecma262/#sec-speciesconstructor>
    fn species_constructor(
        &mut self,
        object: T::JsObject,
        default_constructor: T::Constructor,
    ) -> Completion<T::Constructor, T>;

    /// <https://tc39.es/ecma262/#sec-getfunctionrealm>
    fn get_function_realm(&mut self, function: &T::JsObject) -> Completion<T::Realm, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §7.4 Iteration
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-getiterator>
    fn get_iterator(
        &mut self,
        object: T::JsValue,
        kind: IteratorKind,
        method: Option<T::Function>,
    ) -> Completion<IteratorRecord<T>, T>;

    /// <https://tc39.es/ecma262/#sec-iteratorstepvalue>
    fn iterator_step_value(
        &mut self,
        iterator: &mut IteratorRecord<T>,
    ) -> Completion<Option<T::JsValue>, T>;

    /// <https://tc39.es/ecma262/#sec-iteratorclose>
    fn iterator_close(
        &mut self,
        iterator: IteratorRecord<T>,
        completion: Completion<T::JsValue, T>,
    ) -> Completion<T::JsValue, T>;

    /// <https://tc39.es/ecma262/#sec-asynciteratorclose>
    fn async_iterator_close(
        &mut self,
        iterator: IteratorRecord<T>,
        completion: Completion<T::JsValue, T>,
    ) -> Completion<T::JsValue, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §9.3 Realm access
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-execution-contexts>
    fn current_realm(&self) -> T::Realm;

    /// <https://html.spec.whatwg.org/#global-object>
    ///
    /// The realm's `[[GlobalObject]]` — the JavaScript global object for
    /// this realm execution context.  Callers downcast to domain types
    /// (e.g. `Window`) via `with_object_any`.
    fn realm_global_object(&self) -> T::JsObject;

    /// <https://tc39.es/ecma262/#sec-completion-record-specification-type>
    fn realm_intrinsics(&self, realm: &T::Realm) -> RealmIntrinsics<T>;

    // ────────────────────────────────────────────────────────────────────────
    // §9.6 / §9.7 Jobs (microtask queue)
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-enqueuejob>
    fn enqueue_job(&mut self, job: Box<dyn FnOnce()>);

    /// Like `enqueue_job` but the job receives access to the execution context.
    /// The closure runs with the given realm restored as the current realm.
    /// <https://tc39.es/ecma262/#sec-enqueuejob>
    fn enqueue_job_with_realm(&mut self, realm: T::Realm, job: RealmJob<T>);

    /// <https://tc39.es/ecma262/#sec-runjobs>
    fn run_jobs(&mut self);

    // ────────────────────────────────────────────────────────────────────────
    // §25.1 ArrayBuffer Abstract Operations — queries
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-isdetachedbuffer>
    fn is_detached_buffer(&self, array_buffer: &T::ArrayBuffer) -> bool;

    /// <https://tc39.es/ecma262/#sec-isfixedlengtharraybuffer>
    fn is_fixed_length_array_buffer(&self, array_buffer: &T::ArrayBuffer) -> bool;

    /// <https://tc39.es/ecma262/#sec-cantransferarraybuffer>
    ///
    /// Whether the ArrayBuffer can be transferred (i.e. is not shared, not
    /// detached, and fixed-length).  WebAssembly memory buffers are not
    /// transferable.
    fn can_transfer_array_buffer(&self, array_buffer: &T::ArrayBuffer) -> bool {
        !self.is_detached_buffer(array_buffer) && self.is_fixed_length_array_buffer(array_buffer)
    }

    /// <https://tc39.es/ecma262/#sec-arraybufferbytelength>
    ///
    /// Returns the [[ArrayBufferByteLength]] of a non-detached ArrayBuffer, or 0
    /// for a detached one.  The default implementation copies the buffer data to
    /// measure it; backends with a cheap length accessor override this.
    fn array_buffer_byte_length(&self, array_buffer: &T::ArrayBuffer) -> u64 {
        self.array_buffer_data(array_buffer)
            .map_or(0, |data| data.len() as u64)
    }

    /// <https://tc39.es/ecma262/#sec-allocatearraybuffer>
    fn allocate_array_buffer(
        &mut self,
        constructor: T::Constructor,
        byte_length: u64,
        max_byte_length: Option<u64>,
    ) -> Completion<T::ArrayBuffer, T>;

    /// <https://tc39.es/ecma262/#sec-clonearraybuffer>
    fn clone_array_buffer(
        &mut self,
        src: T::ArrayBuffer,
        src_byte_offset: u64,
        src_length: u64,
        clone_constructor: T::Constructor,
    ) -> Completion<T::ArrayBuffer, T>;

    /// <https://tc39.es/ecma262/#sec-detacharraybuffer>
    fn detach_array_buffer(
        &mut self,
        array_buffer: T::ArrayBuffer,
        key: Option<T::JsValue>,
    ) -> Completion<(), T>;

    /// <https://tc39.es/ecma262/#sec-getvaluefrombuffer>
    fn get_value_from_buffer(
        &mut self,
        array_buffer: &T::ArrayBuffer,
        byte_index: u64,
        element_type: TypedArrayElementType,
        is_typed_array: bool,
        order: SharedMemoryOrder,
    ) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-setvalueinbuffer>
    fn set_value_in_buffer(
        &mut self,
        array_buffer: &T::ArrayBuffer,
        byte_index: u64,
        element_type: TypedArrayElementType,
        value: T::JsValue,
        is_typed_array: bool,
        order: SharedMemoryOrder,
    ) -> Completion<(), T>;

    /// Copy `bytes` into the buffer at `byte_offset`.  Bulk form of
    /// `set_value_in_buffer` for Uint8 data (structured clone, byte-stream
    /// copies); backends with a direct backing-store write override it.
    fn set_buffer_bytes(
        &mut self,
        array_buffer: &T::ArrayBuffer,
        byte_offset: u64,
        bytes: &[u8],
    ) -> Completion<(), T> {
        for (index, byte) in bytes.iter().enumerate() {
            let value = self.value_from_number(f64::from(*byte));
            self.set_value_in_buffer(
                array_buffer,
                byte_offset + index as u64,
                TypedArrayElementType::Uint8,
                value,
                false,
                SharedMemoryOrder::Unordered,
            )?;
        }
        Ok(())
    }

    // ────────────────────────────────────────────────────────────────────────
    // §23.2 TypedArray Objects
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-gettypedarraybuffer>
    /// Get the backing ArrayBuffer of a TypedArray.
    fn typed_array_buffer(&mut self, typed_array: &T::TypedArray) -> Completion<T::ArrayBuffer, T>;

    /// <https://tc39.es/ecma262/#sec-gettypedarraybyteoffset>
    /// Get the byte offset of a TypedArray.
    fn typed_array_byte_offset(&mut self, typed_array: &T::TypedArray) -> Completion<u64, T>;

    /// <https://tc39.es/ecma262/#sec-gettypedarraybytelength>
    /// Get the byte length of a TypedArray.
    fn typed_array_byte_length(&mut self, typed_array: &T::TypedArray) -> Completion<u64, T>;

    /// Get the TypedArray element type (e.g., Uint8, Int16).
    /// Returns None if the kind cannot be determined.
    fn typed_array_element_type(
        &self,
        typed_array: &T::TypedArray,
    ) -> Option<TypedArrayElementType>;

    /// Copy the bytes of a TypedArray view into a new byte sequence.
    ///
    /// Returns the empty sequence when the viewed ArrayBuffer is detached.
    fn typed_array_copy_bytes(&mut self, typed_array: &T::TypedArray) -> Completion<Vec<u8>, T>;

    /// <https://tc39.es/ecma262/#sec-typedarraycreate>
    /// Create a new TypedArray view backed by the given ArrayBuffer.
    fn construct_typed_array_view(
        &mut self,
        element_type: TypedArrayElementType,
        buffer: T::ArrayBuffer,
        byte_offset: u64,
        byte_length: u64,
    ) -> Completion<T::TypedArray, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §25.3 DataView Objects
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-getdataviewbuffer>
    /// Get the backing ArrayBuffer of a DataView.
    fn data_view_buffer(&mut self, data_view: &T::DataView) -> Completion<T::ArrayBuffer, T>;

    /// <https://tc39.es/ecma262/#sec-getdataviewbyteoffset>
    /// Get the byte offset of a DataView.
    fn data_view_byte_offset(&mut self, data_view: &T::DataView) -> Completion<u64, T>;

    /// <https://tc39.es/ecma262/#sec-getdataviewbytelength>
    /// Get the byte length of a DataView.
    fn data_view_byte_length(&mut self, data_view: &T::DataView) -> Completion<u64, T>;

    /// Copy the bytes of a DataView into a new byte sequence.
    ///
    /// Returns the empty sequence when the viewed ArrayBuffer is detached.
    fn data_view_copy_bytes(&mut self, data_view: &T::DataView) -> Completion<Vec<u8>, T>;

    /// <https://tc39.es/ecma262/#sec-construct>
    /// Construct a DataView backed by the given ArrayBuffer.
    fn construct_data_view_from_buffer(
        &mut self,
        buffer: T::ArrayBuffer,
        byte_offset: u64,
        byte_length: u64,
    ) -> Completion<T::DataView, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §25.1 ArrayBuffer Abstract Operations — data access
    // ────────────────────────────────────────────────────────────────────────

    /// Get the raw bytes of an ArrayBuffer.
    /// Returns None if the buffer is detached.
    fn array_buffer_data(&self, array_buffer: &T::ArrayBuffer) -> Option<Vec<u8>>;

    // ────────────────────────────────────────────────────────────────────────
    // §22.2 Date Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-date-objects>
    /// Get the [[DateValue]] internal slot (time in ms since epoch).
    fn get_date_value(&mut self, date: &T::JsObject) -> Completion<f64, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §22.3 RegExp Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-regexp-pattern-flags>
    /// Get the [[OriginalSource]] from a RegExp object.
    fn get_regexp_source(&mut self, regexp: &T::JsObject) -> Completion<String, T>;

    /// <https://tc39.es/ecma262/#sec-get-regexp-flags>
    /// Get the [[OriginalFlags]] from a RegExp object.
    fn get_regexp_flags(&mut self, regexp: &T::JsObject) -> Completion<String, T>;

    /// <https://tc39.es/ecma262/#sec-regexpcreate>
    /// Create a RegExp object from pattern and flags.
    fn regexp_create(
        &mut self,
        pattern: T::JsValue,
        flags: T::JsValue,
    ) -> Completion<T::JsObject, T>;

    /// <https://tc39.es/ecma262/#sec-regexpbuiltinexec>
    /// Execute a RegExp on input, returning the capture list or None on no match.
    fn regexp_builtin_exec(
        &mut self,
        regexp: &T::JsObject,
        input: T::JsString,
    ) -> Completion<Option<Vec<Option<String>>>, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §24.1 Map Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-map-objects>
    /// Get all entries from a Map as a Vec of (key, value) pairs.
    fn map_get_entries(&mut self, map: &T::Map) -> Completion<MapEntries<T>, T>;

    /// <https://tc39.es/ecma262/#sec-map.prototype.set>
    /// Add a (key, value) entry to a Map.
    fn map_set_entry(
        &mut self,
        map: &T::Map,
        key: T::JsValue,
        value: T::JsValue,
    ) -> Completion<(), T>;

    // ────────────────────────────────────────────────────────────────────────
    // §24.2 Set Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-set-objects>
    /// Get all values from a Set as a Vec.
    fn set_get_values(&mut self, set: &T::Set) -> Completion<Vec<T::JsValue>, T>;

    /// <https://tc39.es/ecma262/#sec-set.prototype.add>
    /// Add a value to a Set.
    fn set_add_entry(&mut self, set: &T::Set, value: T::JsValue) -> Completion<(), T>;

    // ────────────────────────────────────────────────────────────────────────
    // §27.2 Promise Abstract Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-promise-resolve>
    fn promise_resolve(
        &mut self,
        constructor: T::Constructor,
        x: T::JsValue,
    ) -> Completion<T::Promise, T>;

    /// <https://tc39.es/ecma262/#sec-newpromisecapability>
    fn new_promise_capability(
        &mut self,
        constructor: T::Constructor,
    ) -> Completion<PromiseCapability<T>, T>;

    /// Creates a new pending promise and its resolve/reject functions.
    ///
    /// Returns a GC-safe [`PromiseResolvers<T>`] that can be stored in
    /// domain structs.  The promise is returned as a `T::JsValue`.
    fn new_promise_pending(&mut self) -> Completion<(T::JsValue, PromiseResolvers<T>), T>;

    /// <https://tc39.es/ecma262/#sec-performpromisethen>
    fn perform_promise_then(
        &mut self,
        promise: T::Promise,
        on_fulfilled: Option<T::Function>,
        on_rejected: Option<T::Function>,
        result_capability: Option<PromiseCapability<T>>,
    ) -> Completion<T::JsValue, T>;

    /// Returns the current [[PromiseState]] of a promise object.
    ///
    /// <https://tc39.es/ecma262/#sec-promise-objects>
    fn promise_state(
        &mut self,
        promise: &T::JsObject,
    ) -> Completion<crate::enums::PromiseState<T>, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §27.5 Generator Abstract Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-generatorstart>
    fn generator_start(
        &mut self,
        generator: T::Generator,
        closure: T::Function,
    ) -> Completion<(), T>;

    // ────────────────────────────────────────────────────────────────────────
    // Global Object Access
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-getglobalobject>
    /// Returns the global object of the current realm.
    fn global_object(&self) -> T::JsObject;

    // ────────────────────────────────────────────────────────────────────────
    // Property Key Construction
    // ────────────────────────────────────────────────────────────────────────

    /// Create a `PropertyKey` from a `&str`.  Used by the Web IDL bindings
    /// infrastructure when defining attributes and operations on interface
    /// prototype objects.
    fn property_key_from_str(&self, s: &str) -> T::PropertyKey;

    /// Create a numeric `PropertyKey` from a `u32` index.
    /// Used for array-index access in binding functions (e.g. iterating
    /// a sequence by numeric index).
    fn property_key_from_index(&self, index: u32) -> T::PropertyKey;

    /// Create a `PropertyKey` from a `JsSymbol` reference.
    /// Used for accessing well-known symbol properties (e.g. `@@asyncIterator`,
    /// `@@iterator`) in iterable and async-iterable algorithms.
    fn property_key_from_symbol(&self, sym: &T::JsSymbol) -> T::PropertyKey;

    /// Convert a property key to the corresponding ECMAScript value.
    fn value_from_property_key(&mut self, key: T::PropertyKey) -> T::JsValue;

    /// Create a `PropertyKey` from a well-known Symbol name (e.g. "asyncIterator",
    /// "iterator", "hasInstance", "toPrimitive").
    fn property_key_from_well_known_symbol(&mut self, name: &str) -> T::PropertyKey;

    /// Convert a `PropertyKey` to its string representation.
    /// Returns the string name of the property, or the string form of an index.
    /// Symbols are represented as their `Symbol(name)` string.
    fn property_key_to_rust_string(&self, key: &T::PropertyKey) -> String;

    /// Whether `key` is a Symbol key.  `property_key_to_rust_string` renders a
    /// symbol as text, which is indistinguishable from a string key with that
    /// text; callers that must treat the two differently ask here.
    fn property_key_is_symbol(&self, key: &T::PropertyKey) -> bool;

    /// <https://tc39.es/ecma262/#sec-type-conversion>
    /// The UTF-16 code units of a string `PropertyKey`, preserving lone
    /// surrogates.  Only valid for string and index keys.
    fn property_key_to_utf16(&self, key: &T::PropertyKey) -> Vec<u16>;

    /// <https://tc39.es/ecma262/#sec-type-conversion>
    /// Build a string `PropertyKey` from UTF-16 code units, preserving lone
    /// surrogates.
    fn property_key_from_utf16(&self, units: &[u16]) -> T::PropertyKey;

    // ────────────────────────────────────────────────────────────────────────
    // Host-Defined Data Store (analogous to boa_engine::Context::get_data/insert_data)
    // ────────────────────────────────────────────────────────────────────────

    /// Store a GC-edge-free value by TypeId.
    ///
    /// Values that contain JavaScript references must go through
    /// `gc::store_host_any_traced` so the active engine can trace them.
    fn store_host_any(&mut self, id: std::any::TypeId, value: Box<dyn std::any::Any>);

    /// Retrieve a reference to a stored value by TypeId.
    fn get_host_any(&self, id: &std::any::TypeId) -> Option<&dyn std::any::Any>;

    /// Remove and return a stored value by TypeId.
    fn remove_host_any(&mut self, id: &std::any::TypeId) -> Option<Box<dyn std::any::Any>>;

    // ── Platform Object Creation ─────────────────────────────────────────

    /// Create a JS object with the given prototype and type-erased Rust data.
    fn create_object_with_any(
        &mut self,
        prototype: T::JsObject,
        data: Box<dyn std::any::Any + 'static>,
    ) -> T::JsObject;

    /// Access data stored via `create_object_with_any` immutably.
    ///
    /// The returned guard borrows both `object` (the data lives in the
    /// object's GC allocation on Boa and is traced by the object's wrapper on
    /// V8) and `ec`, and it holds the backend's borrow of the platform object
    /// for its lifetime: a later mutable borrow of the same object fails
    /// instead of aliasing it, and no engine method can run while it is live.
    /// Clone what is needed into an owned value before calling back into the
    /// engine.
    fn with_object_any<'a>(&'a self, object: &'a T::JsObject) -> Option<PlatformData<'a>>;

    /// Access data stored via `create_object_with_any` mutably.
    ///
    /// The returned reference borrows from `ec`, so no engine method can run
    /// while it is alive. An operation that must call back into the engine
    /// while mutating the data clones the data out, runs the engine calls on
    /// the owned clone, then writes the clone back under this method. (On V8
    /// a trace triggered by such an engine call would otherwise read the
    /// platform data through a live `&mut`.)
    ///
    /// Like `with_object_any`, the guard borrows `object` and `ec` and holds
    /// the backend's exclusive borrow of the platform object, so no engine
    /// method and no other borrow of the same object can run while it is
    /// alive.
    fn with_object_any_mut<'a>(
        &'a mut self,
        object: &'a T::JsObject,
    ) -> Option<PlatformDataMut<'a>>;

    /// Store a JS object into a traced platform-object slot.
    ///
    /// On V8 the value's rooted handles are converted into cppgc edges before
    /// the slot is written, so the slot participates in the unified heap's
    /// cycle collection; other engines assign directly.
    fn store_js_object(&mut self, slot: &mut Option<T::JsObject>, value: T::JsObject) {
        *slot = Some(value);
    }

    // ── Error Construction ──────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-native-error-types-used-in-this-standard-typeerror>
    /// Create a new TypeError with the given message.
    fn new_type_error(&mut self, msg: &str) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-native-error-types-used-in-this-standard-rangeerror>
    /// Create a new RangeError with the given message.
    fn new_range_error(&mut self, msg: &str) -> T::JsValue;

    /// <https://tc39.es/ecma262/#sec-native-error-types-used-in-this-standard-syntaxerror>
    /// Create a new SyntaxError with the given message.
    fn new_syntax_error(&mut self, msg: &str) -> T::JsValue;

    // ── Built-in Function Construction (§10.3.4) ─────────────────────

    // ── Proxy Creation (§10.5.14) ─────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-proxycreate>
    ///
    /// Creates a Proxy exotic object with the given target and handler.
    /// The handler should have the trap methods already set as properties.
    fn create_proxy(
        &mut self,
        target: T::JsObject,
        handler: T::JsObject,
    ) -> Completion<T::JsObject, T>;

    // ────────────────────────────────────────────────────────────────────────
    // Error Reporting
    // ────────────────────────────────────────────────────────────────────────

    fn report_error(&mut self, message: &str) {
        error!("unhandled exception: {message}");
    }

    // ────────────────────────────────────────────────────────────────────────
    // String Utilities (bridge engine-specific JsString ↔ Rust String)
    // ────────────────────────────────────────────────────────────────────────

    /// Extract a Rust `String` from an engine-native `JsString`.
    /// Pure operation — does not execute JS code.
    fn js_string_to_rust_string(&self, s: &T::JsString) -> String;

    /// <https://tc39.es/ecma262/#sec-thisnumbervalue>
    /// The [[NumberData]] of a Number wrapper object.  The cached slot answers
    /// when the backend recorded it; a backend that can read the slot without
    /// running page code overrides this.
    fn number_wrapper_value(&mut self, object: &T::JsObject) -> Completion<Option<f64>, T> {
        Ok(T::number_wrapper_data(object))
    }

    /// <https://tc39.es/ecma262/#sec-thisbooleanvalue>
    /// The [[BooleanData]] of a Boolean wrapper object, read from the wrapper's
    /// internal slot rather than through a page-visible `valueOf`.
    fn boolean_wrapper_value(&mut self, object: &T::JsObject) -> Completion<Option<bool>, T> {
        Ok(T::boolean_wrapper_data(object))
    }

    /// <https://tc39.es/ecma262/#sec-thisstringvalue>
    /// The [[StringData]] of a String wrapper object, read from the wrapper's
    /// internal slot rather than through a page-visible `valueOf`.
    fn string_wrapper_value(&mut self, object: &T::JsObject) -> Completion<Option<T::JsString>, T> {
        Ok(T::string_wrapper_data(object))
    }

    /// <https://tc39.es/ecma262/#sec-thisbigintvalue>
    /// The [[BigIntData]] of a BigInt wrapper object, read from the wrapper's
    /// internal slot rather than through a page-visible `valueOf`.
    fn bigint_wrapper_value(&mut self, object: &T::JsObject) -> Completion<Option<T::JsBigInt>, T> {
        Ok(T::bigint_wrapper_data(object))
    }

    /// <https://tc39.es/ecma262/#sec-ecmascript-language-types>
    /// The UTF-16 code units of a string, preserving lone surrogates (which
    /// `js_string_to_rust_string` cannot represent).
    fn js_string_to_utf16(&self, s: &T::JsString) -> Vec<u16>;

    /// <https://tc39.es/ecma262/#sec-proxy-object-internal-methods-and-internal-slots>
    /// Whether the value is a Proxy exotic object.  A caller that must reject
    /// a Proxy without running its traps asks here: every slot or property
    /// probe would otherwise invoke one.
    fn value_is_proxy(&self, _value: &T::JsValue) -> bool {
        false
    }

    /// Convenience: apply ECMA-262 `ToString` then extract as Rust `String`.
    /// Combines `to_js_string(value).and_then(|s| Ok(js_string_to_rust_string(&s)))`.
    fn to_rust_string(&mut self, value: T::JsValue) -> Completion<String, T> {
        let js_string = self.to_js_string(value)?;
        Ok(self.js_string_to_rust_string(&js_string))
    }

    // ────────────────────────────────────────────────────────────────────────
    // Array Construction (replaces engine-specific JsArray APIs)
    // ────────────────────────────────────────────────────────────────────────

    /// Create a new, empty JavaScript array.
    fn create_empty_array(&mut self) -> T::JsObject;

    /// Push a value onto a JavaScript array.
    ///
    /// <https://tc39.es/ecma262/#sec-array.prototype.push>
    fn array_push(&mut self, array: &T::JsObject, value: T::JsValue) -> Completion<(), T>;

    // ────────────────────────────────────────────────────────────────────────
    // Object Construction (replaces engine-specific ObjectInitializer)
    // ────────────────────────────────────────────────────────────────────────

    /// Create a plain JavaScript object, optionally inheriting from a prototype.
    fn create_plain_object(&mut self, prototype: Option<&T::JsObject>) -> T::JsObject;

    /// Set a string-keyed property on a JS object.
    /// Convenience wrapping `set` with a `PropertyKey::String`.
    fn object_set_property(
        &mut self,
        object: T::JsObject,
        key: &str,
        value: T::JsValue,
    ) -> Completion<(), T> {
        self.set(object, self.property_key_from_str(key), value, false)
    }

    // ────────────────────────────────────────────────────────────────────────
    // JSON Serialization
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-json.stringify>
    /// Serialize a value to a JSON string.
    fn json_stringify(&mut self, value: T::JsValue) -> Completion<String, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §16 Script and Module Evaluation (realm-free convenience)
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-runtime-semantics-scriptevaluation>
    ///
    /// Evaluate a script source string in the current realm.
    /// Convenience wrapper around [`JsEngine::evaluate_script`] that uses
    /// [`current_realm`](Self::current_realm) automatically.
    fn evaluate_script(&mut self, source: &str) -> Completion<T::JsValue, T>;

    // ────────────────────────────────────────────────────────────────────────
    // BigInt Construction
    // ────────────────────────────────────────────────────────────────────────

    /// Create a `JsValue` from an `i64` BigInt.  Enables exercising `to_bigint`
    /// and `string_to_bigint` without a BigInt constructor on the trait.
    fn value_from_bigint(&mut self, n: i64) -> T::JsValue;

    // ────────────────────────────────────────────────────────────────────────
    // GC Rooting
    // ────────────────────────────────────────────────────────────────────────

    /// Protect a JS value from garbage collection for the lifetime of the
    /// returned handle.  When the handle is dropped, the protection is released.
    ///
    /// Boa: no-op (the GC traces through `#[derive(Trace)]` automatically).
    fn create_root(&mut self, value: &T::JsValue) -> crate::gc::GcRootHandle<T> {
        crate::gc::GcRootHandle::new(value.clone())
    }

    /// <https://tc39.es/ecma262/#sec-createbuiltinfunction>
    ///
    /// Create a built-in function from a stateless function pointer.
    /// The function pointer has no captures, so it is always GC-safe.
    /// `is_constructor` selects a constructable built-in
    /// ([[Construct]] allowed, with a `prototype` property).
    fn create_builtin_fn_static(
        &mut self,
        behaviour: BuiltinFunction<T>,
        length: u32,
        name: T::PropertyKey,
        is_constructor: bool,
    ) -> T::Function;

    /// Root a promise capability so it can be stored across algorithm steps.
    fn root_promise_capability(
        &mut self,
        capability: PromiseCapability<T>,
    ) -> RootedPromiseCapability<T> {
        let resolve_value = T::value_from_object(T::object_from_function(capability.resolve));
        let reject_value = T::value_from_object(T::object_from_function(capability.reject));
        RootedPromiseCapability {
            promise: self.create_root(&capability.promise),
            resolve: self.create_root(&resolve_value),
            reject: self.create_root(&reject_value),
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────
// <https://tc39.es/ecma262/>
//
// Engine factory: creates realms, built-in functions, evaluates scripts.
// Used at initialization time only.
// ────────────────────────────────────────────────────────────────────────────

/// <https://tc39.es/ecma262/>
pub trait JsEngine<T: JsTypes> {
    // ────────────────────────────────────────────────────────────────────────
    // §9.3 Realm — creation
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-createrealm>
    fn create_realm(&mut self) -> T::Realm
    where
        T: JsTypesWithRealm;

    /// <https://tc39.es/ecma262/#sec-setrealmglobalobject>
    fn set_realm_global_object(
        &mut self,
        realm: &T::Realm,
        global: T::JsObject,
        this_value: Option<T::JsObject>,
    ) where
        T: JsTypesWithRealm;

    /// <https://tc39.es/ecma262/#sec-setdefaultglobalbindings>
    fn set_default_global_bindings(&mut self, realm: &T::Realm) -> Completion<(), T>
    where
        T: JsTypesWithRealm;

    // ────────────────────────────────────────────────────────────────────────
    // §16.1 / §16.2 Script and Module evaluation
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-runtime-semantics-scriptevaluation>
    fn evaluate_script(&mut self, source: &str, realm: &T::Realm) -> Completion<T::JsValue, T>
    where
        T: JsTypesWithRealm;

    /// <https://tc39.es/ecma262/#sec-evaluatemodule>
    fn evaluate_module(&mut self, source: &str, realm: &T::Realm) -> Completion<T::JsObject, T>
    where
        T: JsTypesWithRealm;

    // ────────────────────────────────────────────────────────────────────────
    // §25.1 ArrayBuffer Abstract Operations — creation
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-allocatearraybuffer>
    fn allocate_array_buffer(
        &mut self,
        constructor: T::Constructor,
        byte_length: u64,
        max_byte_length: Option<u64>,
    ) -> Completion<T::ArrayBuffer, T>;

    /// <https://tc39.es/ecma262/#sec-detacharraybuffer>
    fn detach_array_buffer(
        &mut self,
        array_buffer: T::ArrayBuffer,
        key: Option<T::JsValue>,
    ) -> Completion<(), T>;

    /// <https://tc39.es/ecma262/#sec-clonearraybuffer>
    fn clone_array_buffer(
        &mut self,
        src: T::ArrayBuffer,
        src_byte_offset: u64,
        src_length: u64,
        clone_constructor: T::Constructor,
    ) -> Completion<T::ArrayBuffer, T>;

    // ────────────────────────────────────────────────────────────────────────
    // §25.2 SharedArrayBuffer Abstract Operations
    // ────────────────────────────────────────────────────────────────────────

    /// <https://tc39.es/ecma262/#sec-allocatesharedarraybuffer>
    fn allocate_shared_array_buffer(
        &mut self,
        constructor: T::Constructor,
        byte_length: u64,
    ) -> Completion<T::SharedArrayBuffer, T>;

    // ────────────────────────────────────────────────────────────────────────
    // HTML host hooks
    // ────────────────────────────────────────────────────────────────────────

    /// <https://html.spec.whatwg.org/#host-hooks>
    fn set_host_hooks(&mut self, hooks: HostHooks<T>)
    where
        T: JsTypesWithRealm;
}

// ────────────────────────────────────────────────────────────────────────────
// HostHooks
// ────────────────────────────────────────────────────────────────────────────

pub type EnsureCanCompileStringsHook<T> =
    Rc<dyn Fn(&<T as JsTypesWithRealm>::Realm) -> Completion<(), T>>;
pub type PromiseRejectionTrackerHook<T> =
    Rc<dyn Fn(<T as JsTypes>::Promise, PromiseRejectionOperation)>;
pub type EnqueuePromiseJobHook<T> =
    Rc<dyn Fn(Box<dyn FnOnce()>, Option<<T as JsTypesWithRealm>::Realm>)>;
pub type LoadImportedModuleHook<T> = Rc<dyn Fn(ModuleRequest<T>, PromiseCapability<T>)>;

/// <https://html.spec.whatwg.org/#javascript-specification-host-hooks>
pub struct HostHooks<T: JsTypesWithRealm> {
    /// <https://html.spec.whatwg.org/#hostensurecancompilestrings>
    pub ensure_can_compile_strings: Option<EnsureCanCompileStringsHook<T>>,

    /// <https://html.spec.whatwg.org/#hostpromiserejectiontracker>
    pub promise_rejection_tracker: Option<PromiseRejectionTrackerHook<T>>,

    /// <https://html.spec.whatwg.org/#hostenqueuepromisejob>
    pub enqueue_promise_job: Option<EnqueuePromiseJobHook<T>>,

    /// <https://html.spec.whatwg.org/#hostloadimportedmodule>
    pub load_imported_module: Option<LoadImportedModuleHook<T>>,
}

impl<T: JsTypesWithRealm> HostHooks<T> {
    pub fn empty() -> Self {
        Self {
            ensure_can_compile_strings: None,
            promise_rejection_tracker: None,
            enqueue_promise_job: None,
            load_imported_module: None,
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Engine construction
// ────────────────────────────────────────────────────────────────────────────

/// Create a new engine with a realm whose global object carries the
/// platform object produced by `factory` (e.g. the Window the content layer
/// is setting up).
///
/// Synchronous on every backend; the content layer calls this once per realm
/// and then runs its shared `setup_realm` path (registering interfaces,
/// wiring prototypes, etc.).
#[cfg(feature = "boa")]
pub fn create_engine<D>(
    factory: impl Fn(&mut dyn ExecutionContext<crate::boa::BoaTypes>) -> D + 'static,
) -> Result<crate::boa::BoaContext, String>
where
    D: std::any::Any + crate::gc::Trace + 'static,
{
    crate::boa::BoaContext::build(factory)
}

/// Create a new engine with a realm whose global object is prepared for
/// platform-data association.
#[cfg(feature = "v8")]
pub fn create_engine() -> Result<crate::v8::V8Engine, String> {
    Ok(crate::v8::V8Engine::new())
}
