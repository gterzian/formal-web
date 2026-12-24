//! <https://webidl.spec.whatwg.org/#js-iterable>

use std::cell::Cell;
use std::rc::Rc;

use js_engine::gc::{Finalize, Trace};
use js_engine::gc_struct;
use js_engine::{
    Completion, ExecutionContext, JsTypes, PropertyDescriptor, create_platform_object,
};

use crate::js::Types;
use crate::webidl::bindings::{WebIdlInterface, get_iterator_prototype, set_iterator_prototype};

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// The value pairs an interface with a pair iterator exposes.
/// <https://webidl.spec.whatwg.org/#dfn-value-pairs-to-iterate-over>
pub(crate) trait PairIterable: Clone + Trace + Finalize + 'static {
    fn value_pairs(&self) -> Vec<(String, String)>;
}

#[derive(Clone, Copy)]
enum PairIterationKind {
    Key,
    Value,
    KeyAndValue,
}

type PairValuesFn =
    fn(&JsObject, &mut dyn ExecutionContext<Types>) -> Completion<Vec<(String, String)>, Types>;

#[gc_struct]
struct DefaultPairIterator {
    target: JsObject,
    #[ignore_trace]
    kind: PairIterationKind,
    #[ignore_trace]
    index: Rc<Cell<u32>>,
    #[ignore_trace]
    pairs_for: PairValuesFn,
}

fn pair_values_for<I>(
    target: &JsObject,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<(String, String)>, Types>
where
    I: PairIterable,
{
    let target = ec
        .with_object_any(target)
        .and_then(|data| data.downcast_ref::<I>().cloned());
    match target {
        Some(target) => Ok(target.value_pairs()),
        None => Err(ec.new_type_error("object does not implement the iterable interface")),
    }
}

fn define_data_property(
    ec: &mut dyn ExecutionContext<Types>,
    object: JsObject,
    key: <Types as JsTypes>::PropertyKey,
    value: JsValue,
    enumerable: bool,
) -> Completion<(), Types> {
    let descriptor = PropertyDescriptor::<Types> {
        value: Some(value),
        writable: Some(true),
        enumerable: Some(enumerable),
        configurable: Some(true),
        get: None,
        set: None,
    };
    ec.define_property_or_throw(object, key, descriptor)
}

fn create_iterator_result_object(
    value: JsValue,
    done: bool,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    let intrinsics = ec.realm_intrinsics(&ec.current_realm());
    let object = ec.create_plain_object(Some(&intrinsics.object_prototype));
    let value_key = ec.property_key_from_str("value");
    define_data_property(ec, object.clone(), value_key, value, true)?;
    let done_key = ec.property_key_from_str("done");
    let done_value = ec.value_from_bool(done);
    define_data_property(ec, object.clone(), done_key, done_value, true)?;
    Ok(object)
}

/// <https://webidl.spec.whatwg.org/#define-the-iteration-methods>
pub(crate) fn define_pair_iteration_methods<I>(
    ec: &mut dyn ExecutionContext<Types>,
    target_proto: &JsValue,
) -> Completion<(), Types>
where
    I: PairIterable + WebIdlInterface<Types>,
{
    let target_obj = Types::value_as_object(target_proto)
        .ok_or_else(|| ec.new_type_error("interface prototype is not an object"))?;

    // Step 1: If definition has an indexed property getter, then:
    // Note: Only pair-iterator definitions are passed to this function; they
    // have no indexed property getter.
    // Step 2: Otherwise, if definition has a pair iterator, then:
    // Step 2.1: Define the %Symbol.iterator% and entries methods:
    // Create the iterator prototype object for the interface.
    let intrinsics = ec.realm_intrinsics(&ec.current_realm());
    let iterator_prototype = ec.create_plain_object(Some(&intrinsics.iterator_prototype));
    let class_string = format!("{} Iterator", <I as WebIdlInterface<Types>>::NAME);
    let class_string_key = ec.property_key_from_well_known_symbol("toStringTag");
    let class_string_js = ec.js_string_from_str(&class_string);
    let class_string_value = ec.value_from_string(class_string_js);
    let class_string_descriptor = PropertyDescriptor::<Types> {
        value: Some(class_string_value),
        writable: Some(false),
        enumerable: Some(false),
        configurable: Some(true),
        get: None,
        set: None,
    };
    ec.define_property_or_throw(
        iterator_prototype.clone(),
        class_string_key,
        class_string_descriptor,
    )?;
    let next_fn = ec.create_builtin_fn_static(
        pair_iterator_next_method,
        0,
        ec.property_key_from_str("next"),
        false,
    );
    let next_value = Types::value_from_object(Types::object_from_function(next_fn));
    let next_key = ec.property_key_from_str("next");
    define_data_property(ec, iterator_prototype.clone(), next_key, next_value, true)?;
    set_iterator_prototype::<Types, I>(ec, iterator_prototype);

    // Step 2.1.2: Let F be CreateBuiltinFunction(steps, 0, "entries", « », realm).
    let entries_fn = ec.create_builtin_fn_static(
        entries_method::<I>,
        0,
        ec.property_key_from_str("entries"),
        false,
    );
    let entries_value = Types::value_from_object(Types::object_from_function(entries_fn));
    // Step 2.1.3: Perform DefineMethodProperty(target, %Symbol.iterator%, F, false).
    let iterator_key = ec.property_key_from_well_known_symbol("iterator");
    define_data_property(
        ec,
        target_obj.clone(),
        iterator_key,
        entries_value.clone(),
        false,
    )?;
    // Step 2.1.4: Perform ! CreateDataPropertyOrThrow(target, "entries", F).
    let entries_key = ec.property_key_from_str("entries");
    define_data_property(ec, target_obj.clone(), entries_key, entries_value, true)?;
    // Step 2.2: Define the keys method.
    // Step 2.2.2: Let F be CreateBuiltinFunction(steps, 0, "keys", « », realm).
    let keys_fn =
        ec.create_builtin_fn_static(keys_method::<I>, 0, ec.property_key_from_str("keys"), false);
    let keys_value = Types::value_from_object(Types::object_from_function(keys_fn));
    // Step 2.2.3: Perform ! CreateDataPropertyOrThrow(target, "keys", F).
    let keys_key = ec.property_key_from_str("keys");
    define_data_property(ec, target_obj.clone(), keys_key, keys_value, true)?;
    // Step 2.3: Define the values method.
    // Step 2.3.2: Let F be CreateBuiltinFunction(steps, 0, "values", « », realm).
    let values_fn = ec.create_builtin_fn_static(
        values_method::<I>,
        0,
        ec.property_key_from_str("values"),
        false,
    );
    let values_value = Types::value_from_object(Types::object_from_function(values_fn));
    // Step 2.3.3: Perform ! CreateDataPropertyOrThrow(target, "values", F).
    let values_key = ec.property_key_from_str("values");
    define_data_property(ec, target_obj.clone(), values_key, values_value, true)?;
    // Step 2.4: Define the forEach method.
    // Step 2.4.2: Let F be CreateBuiltinFunction(steps, 1, "forEach", « », realm).
    let for_each_fn = ec.create_builtin_fn_static(
        for_each_method::<I>,
        1,
        ec.property_key_from_str("forEach"),
        false,
    );
    let for_each_value = Types::value_from_object(Types::object_from_function(for_each_fn));
    // Step 2.4.3: Perform ! CreateDataPropertyOrThrow(target, "forEach", F).
    let for_each_key = ec.property_key_from_str("forEach");
    define_data_property(ec, target_obj, for_each_key, for_each_value, true)?;
    Ok(())
}

fn create_pair_iterator<I>(
    this: &JsValue,
    kind: PairIterationKind,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types>
where
    I: PairIterable + WebIdlInterface<Types>,
{
    // Step 2.1.1.1: Let jsValue be ? ToObject(this value).
    let js_value = ec.to_object(this.clone())?;
    // Step 2.1.1.2: If jsValue is a platform object, then perform a security check, passing jsValue, "%Symbol.iterator%", and "method".
    // Note: Steps 2.1.1.1–2.1.1.4 here, and the corresponding steps 2.2.1.1–2.2.1.4 and 2.3.1.1–2.3.1.4 for keys and values, share this implementation.
    // Step 2.1.1.3: If jsValue does not implement definition, then throw a TypeError.
    let implements = ec
        .with_object_any(&js_value)
        .and_then(|data| data.downcast_ref::<I>().map(|_| ()))
        .is_some();
    if !implements {
        return Err(ec.new_type_error("object does not implement the iterable interface"));
    }
    // Step 2.1.1.4: Return a newly created default iterator object for definition, with jsValue as its target, "key+value" as its kind, and index set to 0.
    let prototype = get_iterator_prototype::<Types, I>(ec)
        .ok_or_else(|| ec.new_type_error("iterator prototype is missing"))?;
    let iterator = DefaultPairIterator {
        target: js_value,
        kind,
        index: Rc::new(Cell::new(0)),
        pairs_for: pair_values_for::<I>,
    };
    let object = create_platform_object(ec, &prototype, iterator);
    Ok(Types::value_from_object(object))
}

fn entries_method<I>(
    _args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types>
where
    I: PairIterable + WebIdlInterface<Types>,
{
    create_pair_iterator::<I>(&this, PairIterationKind::KeyAndValue, ec)
}

fn keys_method<I>(
    _args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types>
where
    I: PairIterable + WebIdlInterface<Types>,
{
    create_pair_iterator::<I>(&this, PairIterationKind::Key, ec)
}

fn values_method<I>(
    _args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types>
where
    I: PairIterable + WebIdlInterface<Types>,
{
    create_pair_iterator::<I>(&this, PairIterationKind::Value, ec)
}

fn for_each_method<I>(
    args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types>
where
    I: PairIterable + WebIdlInterface<Types>,
{
    // Step 2.4.1.1: Let jsValue be ? ToObject(this value).
    let js_value = ec.to_object(this)?;
    // Step 2.4.1.2: If jsValue is a platform object, then perform a security check, passing jsValue, "forEach", and "method".
    // Step 2.4.1.3: If jsValue does not implement definition, then throw a TypeError.
    let idl_object = ec
        .with_object_any(&js_value)
        .and_then(|data| data.downcast_ref::<I>().cloned())
        .ok_or_else(|| ec.new_type_error("object does not implement the iterable interface"))?;
    // Step 2.4.1.4: Let idlCallback be callback, converted to a Function.
    let callback_value = args
        .first()
        .cloned()
        .unwrap_or_else(|| ec.value_undefined());
    let callback_obj = Types::value_as_object(&callback_value)
        .filter(|_| ec.is_callable(&callback_value))
        .ok_or_else(|| ec.new_type_error("forEach callback is not a function"))?;
    // Step 2.4.1.5: Let idlObject be the IDL interface type value that represents a reference to jsValue.
    // Step 2.4.1.6: Let pairs be idlObject’s list of value pairs to iterate over.
    // Step 2.4.1.7: Let i be 0.
    let mut index = 0u32;
    let this_argument = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
    let target_value = Types::value_from_object(js_value);
    // Step 2.4.1.8: While i < pairs’s size:
    loop {
        let pairs = idl_object.value_pairs();
        if index as usize >= pairs.len() {
            break;
        }
        // Step 2.4.1.8.1: Let pair be pairs[i].
        let (key, value) = pairs[index as usize].clone();
        // Step 2.4.1.8.2: Invoke idlCallback with « pair’s value, pair’s key, idlObject » and with thisArg as the callback this value.
        let key_value = ec.value_from_string(ec.js_string_from_str(&key));
        let value_value = ec.value_from_string(ec.js_string_from_str(&value));
        ec.call(
            &callback_obj,
            &this_argument,
            &[value_value, key_value, target_value.clone()],
        )?;
        // Step 2.4.1.8.3: Set pairs to idlObject’s current list of value pairs to iterate over. (It might have changed.)
        // Step 2.4.1.8.4: Set i to i + 1.
        index += 1;
    }
    Ok(ec.value_undefined())
}

/// <https://webidl.spec.whatwg.org/#js-iterator-prototype-object>
fn pair_iterator_next_method(
    _args: &[JsValue],
    this: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: Let interface be the interface for which the iterator prototype object exists.
    // Step 2: Let thisValue be the this value.
    // Step 3: Let object be ? ToObject(thisValue).
    let object = ec.to_object(this)?;
    // Step 4: If object is a platform object, then perform a security check, passing: the platform object object, the identifier "next", and the type "method".
    // Step 5: If object is not a default iterator object for interface, then throw a TypeError.
    let iterator = ec
        .with_object_any(&object)
        .and_then(|data| data.downcast_ref::<DefaultPairIterator>().cloned())
        .ok_or_else(|| ec.new_type_error("object is not a default iterator object"))?;
    // Step 6: Let index be object’s index.
    let index = iterator.index.get();
    // Step 7: Let kind be object’s kind.
    // Step 8: Let values be object’s target’s value pairs to iterate over.
    let values = (iterator.pairs_for)(&iterator.target, ec)?;
    // Step 9: Let len be the length of values.
    // Step 10: If index is greater than or equal to len, then return CreateIteratorResultObject(undefined, true).
    if index as usize >= values.len() {
        let result = create_iterator_result_object(ec.value_undefined(), true, ec)?;
        return Ok(Types::value_from_object(result));
    }
    // Step 11: Let pair be the entry in values at index index.
    let (key, value) = values[index as usize].clone();
    // Step 12: Set object’s index to index + 1.
    iterator.index.set(index + 1);
    // Step 13: Return the iterator result for pair and kind.
    let result_value = match iterator.kind {
        PairIterationKind::Key => ec.value_from_string(ec.js_string_from_str(&key)),
        PairIterationKind::Value => ec.value_from_string(ec.js_string_from_str(&value)),
        PairIterationKind::KeyAndValue => {
            let array = ec.create_empty_array();
            let key_value = ec.value_from_string(ec.js_string_from_str(&key));
            let value_value = ec.value_from_string(ec.js_string_from_str(&value));
            ec.array_push(&array, key_value)?;
            ec.array_push(&array, value_value)?;
            Types::value_from_object(array)
        }
    };
    let result = create_iterator_result_object(result_value, false, ec)?;
    Ok(Types::value_from_object(result))
}
