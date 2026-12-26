//! <https://webidl.spec.whatwg.org/#js-buffer-source-types>

use js_engine::{Completion, ExecutionContext, JsTypes, TypedArrayElementType};

use crate::js::Types;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;
type ArrayBuffer = <Types as JsTypes>::ArrayBuffer;
type SharedArrayBuffer = <Types as JsTypes>::SharedArrayBuffer;
type TypedArray = <Types as JsTypes>::TypedArray;

/// <https://webidl.spec.whatwg.org/#AllowSharedBufferSource>
#[derive(Clone)]
pub(crate) enum AllowSharedBufferSource {
    ArrayBuffer(ArrayBuffer),
    SharedArrayBuffer(SharedArrayBuffer),
    TypedArray(TypedArray),
    DataView(<Types as JsTypes>::DataView),
}

/// <https://webidl.spec.whatwg.org/#js-union>
pub(crate) fn convert_js_to_allow_shared_buffer_source(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<AllowSharedBufferSource, Types> {
    // Step 3: Let types be the flattened member types of the union type.
    // Note: AllowSharedBufferSource flattens to ArrayBuffer, SharedArrayBuffer,
    // and the ArrayBufferView member types.
    if let Some(object) = Types::value_as_object(value) {
        // Step 6: If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is false, then:
        if let Some(array_buffer) = Types::object_as_array_buffer(&object) {
            // Step 6.1: If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
            return Ok(AllowSharedBufferSource::ArrayBuffer(array_buffer));
        }
        // Step 7: If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is true, then:
        if let Some(shared_array_buffer) = Types::object_as_shared_array_buffer(&object) {
            // Step 7.1: If types includes SharedArrayBuffer, then return the result of converting V to SharedArrayBuffer.
            return Ok(AllowSharedBufferSource::SharedArrayBuffer(
                shared_array_buffer,
            ));
        }
        // Step 8: If V is an Object and V has a [[DataView]] internal slot, then:
        if let Some(data_view) = Types::object_as_data_view(&object) {
            // Step 8.1: If types includes DataView, then return the result of converting V to DataView.
            // Note: DataView conversion accepts a shared viewed buffer because the
            // AllowSharedBufferSource member carries [AllowShared].
            return Ok(AllowSharedBufferSource::DataView(data_view));
        }
        // Step 9: If V is an Object and V has a [[TypedArrayName]] internal slot, then:
        if let Some(typed_array) = Types::object_as_typed_array(&object) {
            // Step 9.1: If types includes a typed array type whose name is the value of V’s [[TypedArrayName]] internal slot, then return the result of converting V to that type.
            // Note: Typed array conversion accepts a shared viewed buffer because
            // the AllowSharedBufferSource member carries [AllowShared].
            return Ok(AllowSharedBufferSource::TypedArray(typed_array));
        }
    }
    // Step 20: Throw a TypeError.
    Err(ec.new_type_error("argument is not an ArrayBuffer or buffer view"))
}

/// <https://webidl.spec.whatwg.org/#js-union>
pub(crate) fn convert_js_to_buffer_source(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<AllowSharedBufferSource, Types> {
    // Step 3: Let types be the flattened member types of the union type.
    // Note: BufferSource flattens to ArrayBuffer and the ArrayBufferView member types.
    if let Some(object) = Types::value_as_object(value) {
        // Step 6: If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is false, then:
        if let Some(array_buffer) = Types::object_as_array_buffer(&object) {
            // Step 6.1: If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
            return Ok(AllowSharedBufferSource::ArrayBuffer(array_buffer));
        }
        // Step 7: If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is true, then:
        // Note: BufferSource excludes SharedArrayBuffer, so a SharedArrayBuffer falls through to the TypeError in Step 20.
        // Step 8: If V is an Object and V has a [[DataView]] internal slot, then:
        if let Some(data_view) = Types::object_as_data_view(&object) {
            // Step 8.1: If types includes DataView, then return the result of converting V to DataView.
            // Note: DataView is not [AllowShared], so a view over a SharedArrayBuffer is rejected.
            if ec.data_view_buffer(&data_view).is_ok() {
                return Ok(AllowSharedBufferSource::DataView(data_view));
            }
            return Err(ec.new_type_error("shared buffer views are not BufferSource values"));
        }
        // Step 9: If V is an Object and V has a [[TypedArrayName]] internal slot, then:
        if let Some(typed_array) = Types::object_as_typed_array(&object) {
            // Step 9.1: If types includes a typed array type whose name is the value of V’s [[TypedArrayName]] internal slot, then return the result of converting V to that type.
            // Note: TypedArray is not [AllowShared], so a view over a SharedArrayBuffer is rejected.
            if ec.typed_array_buffer(&typed_array).is_ok() {
                return Ok(AllowSharedBufferSource::TypedArray(typed_array));
            }
            return Err(ec.new_type_error("shared buffer views are not BufferSource values"));
        }
    }
    // Step 20: Throw a TypeError.
    Err(ec.new_type_error("argument is not an ArrayBuffer or buffer view"))
}

impl AllowSharedBufferSource {
    /// <https://webidl.spec.whatwg.org/#buffersource-byte-length>
    pub(crate) fn byte_length(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<usize, Types> {
        match self {
            Self::ArrayBuffer(buffer) => Ok(ec.array_buffer_byte_length(buffer) as usize),
            Self::SharedArrayBuffer(buffer) => {
                let object = Types::object_from_shared_array_buffer(buffer.clone());
                let value = Types::value_from_object(object);
                let realm = ec.current_realm();
                let intrinsics = ec.realm_intrinsics(&realm);
                let view = ec.construct(intrinsics.uint8_array, &[value], None)?;
                let typed = Types::object_as_typed_array(&view)
                    .ok_or_else(|| ec.new_type_error("Uint8Array construction failed"))?;
                Ok(ec.typed_array_byte_length(&typed)? as usize)
            }
            Self::TypedArray(view) => Ok(ec.typed_array_byte_length(view)? as usize),
            Self::DataView(view) => Ok(ec.data_view_byte_length(view)? as usize),
        }
    }

    /// <https://webidl.spec.whatwg.org/#arraybuffer-write>
    pub(crate) fn write_bytes(
        &self,
        starting_offset: usize,
        bytes: &[u8],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        match self {
            Self::ArrayBuffer(buffer) => {
                if ec.array_buffer_data(buffer).is_none() {
                    return Ok(());
                }
                ec.set_buffer_bytes(buffer, starting_offset as u64, bytes)
            }
            Self::SharedArrayBuffer(buffer) => {
                let object = Types::object_from_shared_array_buffer(buffer.clone());
                let value = Types::value_from_object(object);
                let realm = ec.current_realm();
                let intrinsics = ec.realm_intrinsics(&realm);
                let view = ec.construct(intrinsics.uint8_array, &[value], None)?;
                let typed = Types::object_as_typed_array(&view)
                    .ok_or_else(|| ec.new_type_error("Uint8Array construction failed"))?;
                let bytes_view = Uint8Array(typed);
                bytes_view.write_bytes(starting_offset, bytes, ec)
            }
            Self::TypedArray(view) => {
                if let Ok(buffer) = ec.typed_array_buffer(view)
                    && ec.array_buffer_data(&buffer).is_some()
                {
                    let byte_offset = ec.typed_array_byte_offset(view)? as usize;
                    return ec.set_buffer_bytes(
                        &buffer,
                        (byte_offset + starting_offset) as u64,
                        bytes,
                    );
                }
                let view_object = Types::object_from_typed_array(view.clone());
                for (index, byte) in bytes.iter().enumerate() {
                    let key = ec.property_key_from_index((starting_offset + index) as u32);
                    let value = ec.value_from_number(f64::from(*byte));
                    ec.set(view_object.clone(), key, value, true)?;
                }
                Ok(())
            }
            Self::DataView(view) => {
                let buffer = ec.data_view_buffer(view)?;
                let byte_offset = ec.data_view_byte_offset(view)? as usize;
                if ec.array_buffer_data(&buffer).is_none() {
                    return Ok(());
                }
                ec.set_buffer_bytes(&buffer, (byte_offset + starting_offset) as u64, bytes)
            }
        }
    }

    /// <https://webidl.spec.whatwg.org/#dfn-get-buffer-source-copy>
    pub(crate) fn get_a_copy_of_the_buffer_source(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Vec<u8>, Types> {
        // Step 1: Let jsBufferSource be the result of converting bufferSource to a JavaScript value.
        // Step 2: Let jsArrayBuffer be jsBufferSource.
        // Step 3: Let offset be 0.
        // Step 4: Let length be 0.
        // Note: The variant holds the JavaScript buffer source; Steps 1–4 are
        // represented by the match below and each view arm reads its offset and length.
        match self {
            Self::TypedArray(typed_array) => {
                // Step 5: If jsBufferSource has a [[ViewedArrayBuffer]] internal slot, then:
                // Step 5.1: Set jsArrayBuffer to jsBufferSource.[[ViewedArrayBuffer]].
                // Step 5.2: Set offset to jsBufferSource.[[ByteOffset]].
                // Step 5.3: Set length to jsBufferSource.[[ByteLength]].
                // Step 7: If IsDetachedBuffer(jsArrayBuffer) is true, then return the empty byte sequence.
                // Step 8: Let bytes be a new byte sequence of length equal to length.
                // Step 9: For i in the range offset to offset + length, exclusive, set bytes[i − offset] to GetValueFromBuffer(jsArrayBuffer, i, Uint8, true, Unordered).
                // Step 10: Return bytes.
                // Note: typed_array_copy_bytes performs Steps 5–10 for the view.
                ec.typed_array_copy_bytes(typed_array)
            }
            Self::DataView(data_view) => {
                // Step 5: If jsBufferSource has a [[ViewedArrayBuffer]] internal slot, then:
                // Step 5.1: Set jsArrayBuffer to jsBufferSource.[[ViewedArrayBuffer]].
                // Step 5.2: Set offset to jsBufferSource.[[ByteOffset]].
                // Step 5.3: Set length to jsBufferSource.[[ByteLength]].
                // Step 7: If IsDetachedBuffer(jsArrayBuffer) is true, then return the empty byte sequence.
                // Step 8: Let bytes be a new byte sequence of length equal to length.
                // Step 9: For i in the range offset to offset + length, exclusive, set bytes[i − offset] to GetValueFromBuffer(jsArrayBuffer, i, Uint8, true, Unordered).
                // Step 10: Return bytes.
                // Note: data_view_copy_bytes performs Steps 5–10 for the view.
                ec.data_view_copy_bytes(data_view)
            }
            Self::ArrayBuffer(array_buffer) => {
                // Step 6: Otherwise:
                // Step 6.1: Assert: jsBufferSource is an ArrayBuffer or SharedArrayBuffer object.
                // Step 6.2: Set length to jsBufferSource.[[ArrayBufferByteLength]].
                // Step 7: If IsDetachedBuffer(jsArrayBuffer) is true, then return the empty byte sequence.
                // Step 8: Let bytes be a new byte sequence of length equal to length.
                // Step 9: For i in the range offset to offset + length, exclusive, set bytes[i − offset] to GetValueFromBuffer(jsArrayBuffer, i, Uint8, true, Unordered).
                // Step 10: Return bytes.
                // Note: `array_buffer_data` returns None when the buffer is detached.
                Ok(ec.array_buffer_data(array_buffer).unwrap_or_default())
            }
            Self::SharedArrayBuffer(shared_array_buffer) => {
                // Step 6: Otherwise:
                // Step 6.1: Assert: jsBufferSource is an ArrayBuffer or SharedArrayBuffer object.
                // Step 6.2: Set length to jsBufferSource.[[ArrayBufferByteLength]].
                // Step 7: If IsDetachedBuffer(jsArrayBuffer) is true, then return the empty byte sequence.
                // Step 8: Let bytes be a new byte sequence of length equal to length.
                // Step 9: For i in the range offset to offset + length, exclusive, set bytes[i − offset] to GetValueFromBuffer(jsArrayBuffer, i, Uint8, true, Unordered).
                // Step 10: Return bytes.
                // Note: The engine traits have no raw SharedArrayBuffer byte accessor,
                // so copy_shared_array_buffer_bytes reads through a Uint8Array view.
                copy_shared_array_buffer_bytes(shared_array_buffer.clone(), ec)
            }
        }
    }
}

fn copy_shared_array_buffer_bytes(
    shared_array_buffer: SharedArrayBuffer,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<u8>, Types> {
    let shared_object = Types::object_from_shared_array_buffer(shared_array_buffer);
    let shared_value = Types::value_from_object(shared_object);
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let view = ec.construct(intrinsics.uint8_array, &[shared_value], None)?;
    let typed_array = Types::object_as_typed_array(&view)
        .ok_or_else(|| ec.new_type_error("Uint8Array construction failed"))?;
    let length = ec.typed_array_byte_length(&typed_array)? as usize;
    copy_uint8_array_properties(&view, length, ec)
}

fn copy_uint8_array_properties(
    view: &JsObject,
    length: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<u8>, Types> {
    let mut bytes = Vec::with_capacity(length);
    for index in 0..length {
        let key = ec.property_key_from_index(index as u32);
        let value = ExecutionContext::get(ec, view.clone(), key)?;
        bytes.push(Types::value_as_number(&value).unwrap_or(0.0) as u8);
    }
    Ok(bytes)
}

/// <https://webidl.spec.whatwg.org/#dfn-get-buffer-source-copy>
#[cfg(all(boa_backend, feature = "wasm"))]
pub(crate) fn get_a_copy_of_the_buffer_source(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<u8>, Types> {
    let source = convert_js_to_allow_shared_buffer_source(value, ec)?;
    source.get_a_copy_of_the_buffer_source(ec)
}

/// <https://webidl.spec.whatwg.org/#dfn-buffer-source-type>
#[cfg(all(boa_backend, feature = "wasm"))]
pub(crate) fn is_buffer_source(value: &JsValue) -> bool {
    let Some(object) = Types::value_as_object(value) else {
        return false;
    };
    <Types as JsTypes>::object_as_array_buffer(&object).is_some()
        || <Types as JsTypes>::object_as_shared_array_buffer(&object).is_some()
        || <Types as JsTypes>::object_as_typed_array(&object).is_some()
        || <Types as JsTypes>::object_as_data_view(&object).is_some()
}

/// <https://webidl.spec.whatwg.org/#idl-Uint8Array>
#[derive(Clone)]
pub(crate) struct Uint8Array(TypedArray);

/// <https://webidl.spec.whatwg.org/#js-buffer-source-types>
pub(crate) fn convert_js_to_uint8_array(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Uint8Array, Types> {
    // Step 1: Let T be the IDL type V is being converted to.
    // Note: T is Uint8Array (with [AllowShared]).
    // Step 2: If V is not an Object, or V does not have a [[TypedArrayName]] internal slot with a value equal to T’s name, then throw a TypeError.
    let Some(object) = Types::value_as_object(value) else {
        return Err(ec.new_type_error("destination is not a Uint8Array"));
    };
    let Some(typed_array) = Types::object_as_typed_array(&object) else {
        return Err(ec.new_type_error("destination is not a Uint8Array"));
    };
    if !matches!(
        ec.typed_array_element_type(&typed_array),
        Some(TypedArrayElementType::Uint8)
    ) {
        return Err(ec.new_type_error("destination is not a Uint8Array"));
    }
    // Step 3: If the conversion is not to an IDL type associated with the [AllowShared] extended attribute, and IsSharedArrayBuffer(V.[[ViewedArrayBuffer]]) is true, then throw a TypeError.
    // Note: The destination parameter is [AllowShared], so a shared viewed buffer is accepted.
    // Step 4: If the conversion is not to an IDL type associated with the [AllowResizable] extended attribute, and IsFixedLengthArrayBuffer(V.[[ViewedArrayBuffer]]) is false, then throw a TypeError.
    // Note: Resizable ArrayBuffer views are not checked.
    // Step 5: Return the IDL value of type T that is a reference to the same object as V.
    Ok(Uint8Array(typed_array))
}

impl Uint8Array {
    /// <https://webidl.spec.whatwg.org/#buffersource-byte-length>
    pub(crate) fn byte_length(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<usize, Types> {
        // Step 1: Let jsBufferSource be the result of converting bufferSource to a JavaScript value.
        // Note: The wrapper already holds the JavaScript Uint8Array view.
        // Step 2: If jsBufferSource has a [[ViewedArrayBuffer]] internal slot, then return jsBufferSource.[[ByteLength]].
        // Note: A Uint8Array always has a [[ViewedArrayBuffer]] internal slot, so Step 3 does not run.
        Ok(ec.typed_array_byte_length(&self.0)? as usize)
    }

    /// <https://webidl.spec.whatwg.org/#arraybufferview-write>
    pub(crate) fn write_bytes(
        &self,
        starting_offset: usize,
        bytes: &[u8],
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: Let jsView be the result of converting view to a JavaScript value.
        // Step 2: Assert: bytes’s length ≤ jsView.[[ByteLength]] − startingOffset.
        let view_byte_length = ec.typed_array_byte_length(&self.0)? as usize;
        assert!(
            bytes.len() <= view_byte_length.saturating_sub(starting_offset),
            "bytes must fit in the Uint8Array view"
        );
        // Step 3: Assert: if view is not a DataView, then bytes’s length modulo the element size of view’s type is 0.
        // Note: A Uint8Array has element size 1, so every byte length satisfies this assertion.
        // Step 4: Let arrayBuffer be the result of converting jsView.[[ViewedArrayBuffer]] to an IDL value of type ArrayBuffer.
        // Step 5: Write bytes into arrayBuffer with startingOffset set to jsView.[[ByteOffset]] + startingOffset.
        // Note: A Uint8Array backed by a SharedArrayBuffer has no IDL ArrayBuffer
        // for Step 4; the fallback below writes each byte through the view.
        if let Ok(array_buffer) = ec.typed_array_buffer(&self.0) {
            if ec.array_buffer_data(&array_buffer).is_none() {
                return Ok(());
            }
            let byte_offset = ec.typed_array_byte_offset(&self.0)? as usize;
            return ec.set_buffer_bytes(
                &array_buffer,
                (byte_offset + starting_offset) as u64,
                bytes,
            );
        }
        let object = Types::object_from_typed_array(self.0.clone());
        for (index, byte) in bytes.iter().enumerate() {
            let key = ec.property_key_from_index((starting_offset + index) as u32);
            let value = ec.value_from_number(f64::from(*byte));
            ec.set(object.clone(), key, value, true)?;
        }
        Ok(())
    }
}

/// <https://webidl.spec.whatwg.org/#arraybuffer-create>
pub(crate) fn create_array_buffer_from_bytes(
    bytes: &[u8],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<ArrayBuffer, Types> {
    // Step 1: Let jsArrayBuffer be ? AllocateArrayBuffer(realm.[[Intrinsics]].[[%ArrayBuffer%]], bytes’s length).
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let array_buffer =
        ec.allocate_array_buffer(intrinsics.array_buffer, bytes.len() as u64, None)?;
    // Step 2: Let arrayBuffer be the result of converting jsArrayBuffer to an IDL value of type ArrayBuffer.
    // Step 3: Write bytes into arrayBuffer.
    array_buffer_write(&array_buffer, 0, bytes, ec)?;
    // Step 4: Return arrayBuffer.
    Ok(array_buffer)
}

/// <https://webidl.spec.whatwg.org/#arraybuffer-write>
pub(crate) fn array_buffer_write(
    array_buffer: &ArrayBuffer,
    starting_offset: usize,
    bytes: &[u8],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let jsArrayBuffer be the result of converting arrayBuffer to a JavaScript value.
    // Step 2: Assert: bytes’s length ≤ jsArrayBuffer.[[ArrayBufferByteLength]] − startingOffset.
    assert!(
        starting_offset + bytes.len() <= ec.array_buffer_byte_length(array_buffer) as usize,
        "bytes must fit in the ArrayBuffer"
    );
    // Step 3: For i in the range startingOffset to startingOffset + bytes’s length, exclusive, perform SetValueInBuffer(jsArrayBuffer, i, Uint8, bytes[i - startingOffset], true, Unordered).
    ec.set_buffer_bytes(array_buffer, starting_offset as u64, bytes)
}

/// <https://webidl.spec.whatwg.org/#arraybufferview-create>
pub(crate) fn create_uint8_array_from_bytes(
    bytes: &[u8],
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    // Step 1: Assert: if the type is not DataView, then bytes’s length modulo the element size of that type is 0.
    // Step 2: Let arrayBuffer be the result of creating an ArrayBuffer from bytes in realm.
    let array_buffer = create_array_buffer_from_bytes(bytes, ec)?;
    // Step 3: Let jsArrayBuffer be the result of converting arrayBuffer to a JavaScript value.
    let js_array_buffer = Types::value_from_object(Types::object_from_array_buffer(array_buffer));
    // Step 4: Let constructor be the appropriate constructor from realm.[[Intrinsics]] for the type of ArrayBufferView being created.
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let constructor = intrinsics.uint8_array;
    // Step 5: Let jsView be ! Construct(constructor, « jsArrayBuffer »).
    let js_view = ec.construct(constructor, &[js_array_buffer], None)?;
    // Step 6: Return the result of converting jsView into the given type.
    Ok(js_view)
}
