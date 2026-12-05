//! <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
//!
//! The identity handed to JavaScript is an ECMAScript Proxy whose target is
//! a [`WindowProxy`] platform object tied to the navigable (one per (realm,
//! navigable), cached on the realm's GlobalScope).  The proxy's `backing`
//! field carries the navigable's active Window when it lives in this content
//! process (same agent cluster): the proxy traps then delegate property
//! access to that Window — the local behavior.  When the navigable's
//! document was created in another content process, the backing is
//! `CrossContentProcess` and the traps resolve the proxy's cross-origin
//! member set instead, while keeping the proxy's identity.  `event.source
//! === iframe.contentWindow` holds because the same proxy is reused per
//! (realm, navigable).

use crate::html::Window;
use crate::html::environment_settings_object::Origin;
use crate::js::create_builtin_fn_with_traced_captures;
use crate::js::platform_objects::with_global_scope;
use crate::webidl::bindings::create_interface_instance;
use crate::webidl::{is_array_index_key, relevant_realm_global_this_value, security_error_value};
use ipc_messages::content::NavigableId;
use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;

/// The shape of a WindowProxy trap: its arguments, its `this` value, and the
/// execution context it runs in.
type ProxyTrapFn = fn(
    &[JsValue],
    JsValue,
    &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types>;

type JsValue = <Types as JsTypes>::JsValue;
type JsObject = <Types as JsTypes>::JsObject;

/// <https://html.spec.whatwg.org/#concept-windowproxy-window>
/// The Window the proxy exposes, when its document lives in this content
/// process; a cross-process window is not backed by a local Window.
#[gc_struct]
pub(crate) enum WindowProxyBacking {
    /// The navigable's active Window lives in this content process; the
    /// proxy traps delegate property access to it.
    SameContentProcess {
        /// <https://html.spec.whatwg.org/#concept-windowproxy-window>
        window: Window,

        /// <https://html.spec.whatwg.org/#concept-windowproxy-window>
        /// The Window's JS object handle.
        js_object: JsObject,

        /// The structured origin of the backing Window's document.
        #[ignore_trace]
        origin: Option<Origin>,
    },

    /// The navigable's active Window was created in another content process;
    /// the proxy traps resolve the proxy's cross-origin member set.
    CrossContentProcess,
}

/// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
#[gc_struct]
pub struct WindowProxy {
    /// <https://html.spec.whatwg.org/#navigable>
    /// The navigable whose active window this proxy exposes.
    #[ignore_trace]
    pub target_navigable_id: NavigableId,

    /// <https://html.spec.whatwg.org/#concept-windowproxy-window>
    /// The proxy's backing, held in a shared cell so every clone of this
    /// struct (the realm's cached copy and the platform object's copy) sees
    /// the same window: navigation commit re-points the cell in place, and
    /// the traps read it.
    pub backing: GcCell<WindowProxyBacking>,
}

impl WindowProxy {
    pub(crate) fn new(
        target_navigable_id: NavigableId,
        backing: WindowProxyBacking,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Self {
        Self {
            target_navigable_id,
            backing: gc_cell_new(backing, ec),
        }
    }

    /// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
    pub(crate) fn target_navigable_id(&self) -> NavigableId {
        self.target_navigable_id
    }

    /// <https://html.spec.whatwg.org/#concept-windowproxy-window>
    /// Clone the backing out of the shared cell, rooting the clone's edges.
    pub(crate) fn backing(&self, ec: &mut dyn ExecutionContext<Types>) -> WindowProxyBacking {
        self.backing.get(ec)
    }

    /// <https://html.spec.whatwg.org/#concept-windowproxy-window>
    pub(crate) fn set_backing(
        &self,
        backing: WindowProxyBacking,
        ec: &mut dyn ExecutionContext<Types>,
    ) {
        self.backing.set(backing, ec);
    }
}

/// The JS object handle of the Window backing the proxy, when it lives in
/// this content process.  `backing` was produced by `WindowProxy::backing`,
/// so the handle is already rooted.
fn window_object_handle(backing: &WindowProxyBacking) -> Option<JsObject> {
    match backing {
        WindowProxyBacking::SameContentProcess { js_object, .. } => Some(js_object.clone()),
        WindowProxyBacking::CrossContentProcess => None,
    }
}

/// <https://html.spec.whatwg.org/#crossoriginpropertyfallback-(-p-)>
fn cross_origin_property_fallback(
    key: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: "If P is 'then', %Symbol.toStringTag%, %Symbol.hasInstance%,
    //           or %Symbol.isConcatSpreadable%, then return
    //           PropertyDescriptor { [[Value]]: undefined, [[Writable]]: false,
    //           [[Enumerable]]: false, [[Configurable]]: true }."
    if is_cross_origin_property_fallback_key(key, ec) {
        let descriptor = ec.create_plain_object(None);
        for (name, value) in [
            ("value", ec.value_undefined()),
            ("writable", ec.value_from_bool(false)),
            ("enumerable", ec.value_from_bool(false)),
            ("configurable", ec.value_from_bool(true)),
        ] {
            ec.set(
                descriptor.clone(),
                ec.property_key_from_str(name),
                value,
                false,
            )?;
        }
        return Ok(<Types as JsTypes>::value_from_object(descriptor));
    }

    // Step 2: "Throw a 'SecurityError' DOMException."
    Err(security_error_value(ec))
}

/// <https://html.spec.whatwg.org/#isplatformobjectsameorigin-(-o-)>
fn is_platform_object_same_origin(
    backing: &WindowProxyBacking,
    ec: &mut dyn ExecutionContext<Types>,
) -> bool {
    // Step 1: "Return true if the current settings object's origin is same
    //           origin-domain with O's relevant settings object's origin, and
    //           false otherwise."
    // Note: Only a locally-backed Window can be same origin-domain; a
    // cross-content-process Window is not. The structured settings-object
    // origins preserve identity for opaque origins, including inherited
    // about:blank origins.
    let WindowProxyBacking::SameContentProcess {
        origin: Some(origin),
        ..
    } = backing
    else {
        return false;
    };
    let Ok(Some(current)) = with_global_scope(ec, |global_scope, _| Ok(global_scope.origin()))
    else {
        return false;
    };
    current.same_origin(origin)
}

/// Whether `P` is one of the keys [CrossOriginPropertyFallback](https://html.spec.whatwg.org/#crossoriginpropertyfallback-(-p-)) answers with a descriptor instead of a "SecurityError" DOMException.
fn is_cross_origin_property_fallback_key(
    key: &JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> bool {
    if key.as_string().is_some_and(|name| name == "then") {
        return true;
    }
    ["toStringTag", "hasInstance", "isConcatSpreadable"]
        .into_iter()
        .any(|name| {
            let property_key = ec.property_key_from_well_known_symbol(name);
            let value = ec.value_from_property_key(property_key);
            ec.same_value(key, &value)
        })
}

/// Whether `P` is a named [cross-origin accessible window property name](https://html.spec.whatwg.org/#cross-origin-accessible-window-property-name).
///
/// Array index property names are also cross-origin accessible by that
/// definition; they are not treated as such here because document-tree child
/// navigables are not tracked (see step 2 of
/// <https://html.spec.whatwg.org/#windowproxy-getownproperty>).
fn is_cross_origin_window_property(key: &JsValue) -> bool {
    key.as_string().is_some_and(|name| {
        [
            "window",
            "self",
            "location",
            "close",
            "closed",
            "focus",
            "blur",
            "frames",
            "length",
            "top",
            "opener",
            "parent",
            "postMessage",
        ]
        .into_iter()
        .any(|candidate| name == candidate)
    })
}

/// Whether `P`'s [CrossOriginProperties](https://html.spec.whatwg.org/#crossoriginproperties-(-o-)) entry has neither `[[NeedsGetter]]` nor `[[NeedsSetter]]`.
fn is_cross_origin_operation_property(key: &JsValue) -> bool {
    key.as_string().is_some_and(|name| {
        ["close", "focus", "blur", "postMessage"]
            .into_iter()
            .any(|candidate| name == candidate)
    })
}

/// <https://html.spec.whatwg.org/#crossorigingetownpropertyhelper-(-o,-p-)>
fn cross_origin_get_own_property_helper(
    proxy_target: &JsObject,
    key: &JsValue,
    receiver: Option<JsObject>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<JsValue>, Types> {
    // Step 1: "Let crossOriginKey be a tuple consisting of the current
    //           settings object, O's relevant settings object, and P."
    // Note: The tuple is not tracked.
    // Step 2: "For each e of CrossOriginProperties(O):"
    // Step 2.1: "If SameValue(e.[[Property]], P) is true:"
    // Note: Only the Window member set is installed on proxy targets, and the
    // membership test is the name dispatch below.
    if !is_cross_origin_window_property(key) {
        // Step 3: "Return undefined."
        return Ok(None);
    }

    // Step 2.1.1: "If the value of the [[CrossOriginPropertyDescriptorMap]]
    //             internal slot of O contains an entry whose key equals
    //             crossOriginKey, then return that entry's value."
    // Note: Not implemented: the descriptor is rebuilt on every access.
    // Step 2.1.2: "Let originalDesc be OrdinaryGetOwnProperty(O, P)."
    // Note: The members are IDL attributes and operations on the Window
    // interface prototype, so the descriptor is read from the proxy target's
    // prototype rather than from the target object itself.
    let prop_key = ec.to_property_key(key.clone())?;
    // Step 2.1.3: "Let crossOriginDesc be undefined."
    let descriptor = ec.create_plain_object(None);
    let receiver = receiver.unwrap_or_else(|| proxy_target.clone());
    if is_cross_origin_operation_property(key) {
        // Step 2.1.4: "If e.[[NeedsGetter]] and e.[[NeedsSetter]] are absent:"
        // Step 2.1.4.1: "Let value be originalDesc.[[Value]]."
        let property_value = ec.get_v(
            <Types as JsTypes>::value_from_object(proxy_target.clone()),
            prop_key,
        )?;
        if !ec.is_callable(&property_value) {
            return Err(ec.new_type_error("cross-origin operation is not callable"));
        }
        // Step 2.1.4.2: "If IsCallable(value) is true, then set value to an
        //               anonymous built-in function, created in the current
        //               realm, that performs the same steps as the IDL
        //               operation P on object O."
        let value = if let Some(wrapped) =
            wrap_callable_result(&property_value, proxy_target.clone(), ec)
        {
            wrapped
        } else {
            property_value
        };
        // Step 2.1.4.3: "Set crossOriginDesc to PropertyDescriptor {
        //               [[Value]]: value, [[Enumerable]]: false,
        //               [[Writable]]: false, [[Configurable]]: true }."
        ec.set(
            descriptor.clone(),
            ec.property_key_from_str("value"),
            value,
            false,
        )?;
        for (name, value) in [
            ("writable", ec.value_from_bool(false)),
            ("enumerable", ec.value_from_bool(false)),
            ("configurable", ec.value_from_bool(true)),
        ] {
            ec.set(
                descriptor.clone(),
                ec.property_key_from_str(name),
                value,
                false,
            )?;
        }
        // Step 2.1.7: "Return crossOriginDesc."
        return Ok(Some(<Types as JsTypes>::value_from_object(descriptor)));
    }

    // Step 2.1.5: "Otherwise:"
    let Some(prototype) = ec.get_prototype_of(proxy_target.clone())? else {
        // Step 3: "Return undefined."
        return Ok(None);
    };
    let Some(original) = ec.get_own_property(prototype, prop_key)? else {
        // Step 3: "Return undefined."
        return Ok(None);
    };
    // Step 2.1.5.1: "Let crossOriginGetter be undefined."
    if let Some(getter) = original.get {
        // Step 2.1.5.2: "If e.[[NeedsGetter]] is true, then set
        //               crossOriginGetter to an anonymous built-in function,
        //               created in the current realm, that performs the same
        //               steps as the getter of the IDL attribute P on object
        //               O."
        let getter_object = <Types as JsTypes>::object_from_function(getter);
        if let Some(wrapped) = wrap_callable_result(
            &<Types as JsTypes>::value_from_object(getter_object),
            receiver.clone(),
            ec,
        ) {
            ec.set(
                descriptor.clone(),
                ec.property_key_from_str("get"),
                wrapped,
                false,
            )?;
        }
    }
    // Step 2.1.5.3: "Let crossOriginSetter be undefined."
    if let Some(setter) = original.set {
        // Step 2.1.5.4: "If e.[[NeedsSetter]] is true, then set
        //               crossOriginSetter to an anonymous built-in function,
        //               created in the current realm, that performs the same
        //               steps as the setter of the IDL attribute P on object
        //               O."
        let setter_object = <Types as JsTypes>::object_from_function(setter);
        if let Some(wrapped) = wrap_callable_result(
            &<Types as JsTypes>::value_from_object(setter_object),
            receiver,
            ec,
        ) {
            ec.set(
                descriptor.clone(),
                ec.property_key_from_str("set"),
                wrapped,
                false,
            )?;
        }
    }
    // Step 2.1.5.5: "Set crossOriginDesc to PropertyDescriptor {
    //               [[Getter]]: crossOriginGetter, [[Setter]]:
    //               crossOriginSetter, [[Enumerable]]: false,
    //               [[Configurable]]: true }."
    for (name, value) in [
        ("enumerable", ec.value_from_bool(false)),
        ("configurable", ec.value_from_bool(true)),
    ] {
        ec.set(
            descriptor.clone(),
            ec.property_key_from_str(name),
            value,
            false,
        )?;
    }
    // Step 2.1.6: "Create an entry in the value of the
    //             [[CrossOriginPropertyDescriptorMap]] internal slot of O with
    //             key crossOriginKey and value crossOriginDesc."
    // Note: Not implemented (see step 2.1.1).
    // Step 2.1.7: "Return crossOriginDesc."
    Ok(Some(<Types as JsTypes>::value_from_object(descriptor)))
}

/// <https://html.spec.whatwg.org/#crossoriginget-(-o,-p,-receiver-)>
fn cross_origin_get(
    proxy_target: &JsObject,
    key: &JsValue,
    receiver: Option<JsObject>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: "Let desc be ? O.[[GetOwnProperty]](P)."
    // Step 2: "Assert: desc is not undefined."
    // Step 3: "If IsDataDescriptor(desc) is true, then return desc.[[Value]]."
    // Step 4: "Assert: IsAccessorDescriptor(desc) is true."
    // Step 5: "Let getter be desc.[[Getter]]."
    // Step 6: "If getter is undefined, then throw a 'SecurityError'
    //           DOMException."
    // Step 7: "Return ? Call(getter, Receiver)."
    // Note: The descriptor is not materialized.  O.[[GetOwnProperty]] is this
    // same WindowProxy's own trap: CrossOriginPropertyFallback gives a data
    // descriptor with an undefined value for `then` and the well-known
    // symbols, and throws a "SecurityError" DOMException for every other
    // unlisted key, so an unlisted key returns undefined here without reading
    // the Window.  Every listed member has either a value or a getter:
    // operation members are data properties, attribute members are accessors
    // on the Window prototype, and their getters run with the proxy target as
    // `this` rather than with Receiver.
    if !is_cross_origin_window_property(key) {
        cross_origin_property_fallback(key, ec)?;
        return Ok(ec.value_undefined());
    }
    let receiver = receiver.unwrap_or_else(|| proxy_target.clone());
    // Note: The self-referencing members return Receiver, the caller's
    // reference to this WindowProxy, rather than the target navigable's
    // WindowProxy object.
    if let Some(name) = key.as_string()
        && ["self", "window", "frames", "top", "parent"]
            .into_iter()
            .any(|candidate| name == candidate)
    {
        return Ok(<Types as JsTypes>::value_from_object(receiver));
    }
    let prop_key = ec.to_property_key(key.clone())?;
    let result = ec.get_v(
        <Types as JsTypes>::value_from_object(proxy_target.clone()),
        prop_key,
    )?;
    if let Some(wrapped) = wrap_callable_result(&result, receiver, ec) {
        return Ok(wrapped);
    }
    Ok(result)
}

/// <https://html.spec.whatwg.org/#crossoriginset-(-o,-p,-v,-receiver-)>
fn cross_origin_set(
    proxy_target: &JsObject,
    key: &JsValue,
    value: JsValue,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: "Let desc be ? O.[[GetOwnProperty]](P)."
    // Step 2: "Assert: desc is not undefined."
    // Step 3: "If desc.[[Setter]] is present and its value is not undefined:"
    // Step 3.1: "Perform ? Call(desc.[[Setter]], Receiver, « V »)."
    // Step 3.2: "Return true."
    if key.as_string().is_some_and(|name| name == "location") {
        let prop_key = ec.to_property_key(key.clone())?;
        ec.set(proxy_target.clone(), prop_key, value, false)?;
        return Ok(ec.value_from_bool(true));
    }
    // Step 4: "Throw a 'SecurityError' DOMException."
    // Note: `location` is the only member whose CrossOriginProperties entry
    // has `[[NeedsSetter]]`; its setter runs with the proxy target as `this`
    // rather than with Receiver, which the engine interface cannot express.
    Err(security_error_value(ec))
}

/// <https://html.spec.whatwg.org/#crossoriginownpropertykeys-(-o-)>
fn cross_origin_own_property_keys(
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Step 1: "Let keys be a new empty List."
    let key_array = ec.create_empty_array();
    // Step 2: "For each e of CrossOriginProperties(O), append e.[[Property]]
    //           to keys."
    for name in [
        "window",
        "self",
        "location",
        "close",
        "closed",
        "focus",
        "blur",
        "frames",
        "length",
        "top",
        "opener",
        "parent",
        "postMessage",
    ] {
        let value = ec.value_from_string(ec.js_string_from_str(name));
        ec.array_push(&key_array, value)?;
    }
    // Step 3: "Return the concatenation of keys and « 'then',
    //           %Symbol.toStringTag%, %Symbol.hasInstance%,
    //           %Symbol.isConcatSpreadable% »."
    let then_key = ec.value_from_property_key(ec.property_key_from_str("then"));
    ec.array_push(&key_array, then_key)?;
    for symbol in ["toStringTag", "hasInstance", "isConcatSpreadable"] {
        let property_key = ec.property_key_from_well_known_symbol(symbol);
        let value = ec.value_from_property_key(property_key);
        ec.array_push(&key_array, value)?;
    }
    Ok(<Types as JsTypes>::value_from_object(key_array))
}

//
// Each trap is called by the Proxy internal methods and receives:
//     fn(args: &[JsValue], _this: JsValue, ec: &mut dyn ExecutionContext<crate::js::Types>)
//         -> Completion<JsValue, crate::js::Types>
//
// Per the ECMAScript Proxy internal methods (10.5), the **target** is always
// the first argument (`args[0]`).  Since the WindowProxy is created with the
// [`WindowProxy`] platform object as the proxy target, `args[0]` is that
// platform object in every trap call.  The traps resolve the proxy's backing
// from the target's `backing` cell and branch on
// [`is_platform_object_same_origin`]: the ordinary operation on the local
// Window, or the cross-origin abstract operations.
//
// These functions are used as built-in function behaviours: each is wrapped
// with `ec.create_builtin_fn()` and set as a property on the handler
// object passed to `ec.create_proxy()`.

/// Resolve the proxy target (the platform object) and its backing.
fn proxy_target_and_backing(
    args: &[JsValue],
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Result<(JsObject, WindowProxyBacking), JsValue> {
    let proxy_target = args
        .first()
        .and_then(<Types as JsTypes>::value_as_object)
        .ok_or_else(|| ec.value_undefined())?;
    let proxy = ec
        .with_object_any(&proxy_target)
        .and_then(|data| data.downcast_ref::<WindowProxy>().cloned());
    let backing = match proxy {
        Some(proxy) => proxy.backing(ec),
        None => WindowProxyBacking::CrossContentProcess,
    };
    Ok((proxy_target, backing))
}

/// <https://html.spec.whatwg.org/#windowproxy-getprototypeof>
fn trap_get_prototype_of(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (_, backing) = proxy_target_and_backing(args, ec)?;

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "If IsPlatformObjectSameOrigin(W) is true, then return !
    //           OrdinaryGetPrototypeOf(W)."
    if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Ok(ec.value_null());
        };
        let Some(proto) = ec.get_prototype_of(window_object)? else {
            // Step 3: "Return null."
            return Ok(ec.value_null());
        };
        return Ok(<crate::js::Types as JsTypes>::value_from_object(proto));
    }

    // Step 3: "Return null."
    Ok(ec.value_null())
}

/// <https://html.spec.whatwg.org/#windowproxy-setprototypeof>
fn trap_set_prototype_of(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (_, backing) = proxy_target_and_backing(args, ec)?;
    let val = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());

    // Step 1: "Return ! SetImmutablePrototype(this, V)."
    // Note: A cross-content-process window has no local Window, so its
    // prototype is null.
    let current = if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Ok(ec.value_from_bool(false));
        };
        ec.get_prototype_of(window_object)?
    } else {
        None
    };
    let same = match (&current, val.as_object()) {
        (Some(current_proto), Some(v)) => *current_proto == v,
        (None, None) => val.is_null(),
        _ => false,
    };
    Ok(ec.value_from_bool(same))
}

/// <https://html.spec.whatwg.org/#windowproxy-preventextensions>
fn trap_prevent_extensions(
    _args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    // Step 1: "Return false."
    Ok(ec.value_from_bool(false))
}

/// <https://html.spec.whatwg.org/#windowproxy-isextensible>
fn trap_is_extensible(
    _args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    // Step 1: "Return true."
    Ok(ec.value_from_bool(true))
}

/// <https://html.spec.whatwg.org/#windowproxy-getownproperty>
fn trap_get_own_property_descriptor(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (proxy_target, backing) = proxy_target_and_backing(args, ec)?;
    let key = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "If P is an array index property name: ..."
    // Note: Child navigable support not yet implemented.
    // Step 3: "If IsPlatformObjectSameOrigin(W) is true, then return !
    //           OrdinaryGetOwnProperty(W, P)."
    if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Ok(ec.value_undefined());
        };
        let prop_key = ec.to_property_key(key)?;
        let Some(desc) = ec.get_own_property(window_object, prop_key)? else {
            return Ok(ec.value_undefined());
        };
        let desc_obj = ec.create_plain_object(None);
        if let Some(value) = desc.value {
            let key = ec.property_key_from_str("value");
            ec.set(desc_obj.clone(), key, value, false)?;
        }
        if let Some(writable) = desc.writable {
            let key = ec.property_key_from_str("writable");
            let value = ec.value_from_bool(writable);
            ec.set(desc_obj.clone(), key, value, false)?;
        }
        if let Some(get) = desc.get {
            let key = ec.property_key_from_str("get");
            let value = <crate::js::Types as JsTypes>::value_from_object(
                <crate::js::Types as JsTypes>::object_from_function(get),
            );
            ec.set(desc_obj.clone(), key, value, false)?;
        }
        if let Some(set) = desc.set {
            let key = ec.property_key_from_str("set");
            let value = <crate::js::Types as JsTypes>::value_from_object(
                <crate::js::Types as JsTypes>::object_from_function(set),
            );
            ec.set(desc_obj.clone(), key, value, false)?;
        }
        if let Some(enumerable) = desc.enumerable {
            let key = ec.property_key_from_str("enumerable");
            let value = ec.value_from_bool(enumerable);
            ec.set(desc_obj.clone(), key, value, false)?;
        }
        if let Some(configurable) = desc.configurable {
            let key = ec.property_key_from_str("configurable");
            let value = ec.value_from_bool(configurable);
            ec.set(desc_obj.clone(), key, value, false)?;
        }
        return Ok(<crate::js::Types as JsTypes>::value_from_object(desc_obj));
    }

    // Step 4: "Let property be CrossOriginGetOwnPropertyHelper(W, P)."
    let property = cross_origin_get_own_property_helper(&proxy_target, &key, None, ec)?;

    // Step 5: "If property is not undefined, then return property."
    if let Some(property) = property {
        return Ok(property);
    }

    // Step 6: "If property is undefined and P is in W's document-tree
    //           child navigable target name property set: ..."
    // Note: Child navigable target name properties are not yet implemented.

    // Step 7: "Return ? CrossOriginPropertyFallback(P)."
    cross_origin_property_fallback(&key, ec)
}

/// <https://html.spec.whatwg.org/#windowproxy-defineownproperty>
fn trap_define_property(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (_, backing) = proxy_target_and_backing(args, ec)?;
    let key = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());
    let desc_obj_val = args.get(2).cloned().unwrap_or_else(|| ec.value_undefined());

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "If IsPlatformObjectSameOrigin(W) is true:"
    if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Ok(ec.value_from_bool(false));
        };

        // Step 2.1: "If P is an array index property name, return false."
        if is_array_index_key(&key, ec) {
            return Ok(ec.value_from_bool(false));
        }

        // Step 2.2: "Return ? OrdinaryDefineOwnProperty(W, P, Desc)."
        let desc_obj = ec.to_object(desc_obj_val)?;
        let desc = ec.to_property_descriptor(desc_obj)?;
        let prop_key = ec.to_property_key(key)?;
        match ec.define_property_or_throw(window_object, prop_key, desc) {
            Ok(_) => Ok(ec.value_from_bool(true)),
            Err(_) => Ok(ec.value_from_bool(false)),
        }
    } else {
        // Step 3: "Throw a 'SecurityError' DOMException."
        Err(security_error_value(ec))
    }
}

/// <https://html.spec.whatwg.org/#windowproxy-get>
fn trap_get(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (proxy_target, backing) = proxy_target_and_backing(args, ec)?;
    let key = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "Check if an access between two browsing contexts should be
    //           reported, given the current global object's browsing context,
    //           W's browsing context, P, and the current settings object."
    // Note: Access reporting is not yet implemented.
    // Step 3: "If IsPlatformObjectSameOrigin(W) is true, then return ?
    //           OrdinaryGet(this, P, Receiver)."
    if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Ok(ec.value_undefined());
        };
        let is_post_message = key.as_string().is_some_and(|s| s == "postMessage");
        let prop_key = ec.to_property_key(key)?;
        let result = if is_post_message {
            let proxy_value =
                <crate::js::Types as JsTypes>::value_from_object(proxy_target.clone());
            ec.get_v(proxy_value, prop_key)?
        } else {
            let receiver_value =
                <crate::js::Types as JsTypes>::value_from_object(window_object.clone());
            ec.get_v(receiver_value, prop_key)?
        };
        let receiver = if is_post_message {
            proxy_target.clone()
        } else {
            window_object.clone()
        };
        if let Some(wrapped) = wrap_callable_result(&result, receiver, ec) {
            return Ok(wrapped);
        }
        return Ok(result);
    }

    // Step 4: "Return ? CrossOriginGet(this, P, Receiver)."
    cross_origin_get(
        &proxy_target,
        &key,
        args.get(2).and_then(<Types as JsTypes>::value_as_object),
        ec,
    )
}

/// <https://html.spec.whatwg.org/#windowproxy-set>
fn trap_set(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (proxy_target, backing) = proxy_target_and_backing(args, ec)?;
    let key = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "Check if an access between two browsing contexts should be
    //           reported, ..."
    // Note: Access reporting is not yet implemented.
    // Step 3: "If IsPlatformObjectSameOrigin(W) is true:"
    if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Ok(ec.value_from_bool(false));
        };

        // Step 3.1: "If P is an array index property name, then return false."
        if is_array_index_key(&key, ec) {
            return Ok(ec.value_from_bool(false));
        }

        // Step 3.2: "Return ? OrdinarySet(W, P, V, Receiver)."
        let value = args.get(2).cloned().unwrap_or_else(|| ec.value_undefined());
        let prop_key = ec.to_property_key(key)?;
        ec.set(window_object, prop_key, value, false)?;
        return Ok(ec.value_from_bool(true));
    }

    // Step 4: "Return ? CrossOriginSet(this, P, V, Receiver)."
    cross_origin_set(
        &proxy_target,
        &key,
        args.get(2).cloned().unwrap_or_else(|| ec.value_undefined()),
        ec,
    )
}

/// <https://html.spec.whatwg.org/#windowproxy-delete>
fn trap_delete_property(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (_, backing) = proxy_target_and_backing(args, ec)?;
    let key = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "If IsPlatformObjectSameOrigin(W) is true:"
    if is_platform_object_same_origin(&backing, ec) {
        let Some(window_object) = window_object_handle(&backing) else {
            return Err(security_error_value(ec));
        };

        // Step 2.1: "If P is an array index property name:"
        if is_array_index_key(&key, ec) {
            let prop_key = ec.to_property_key(key)?;

            // Step 2.1.1: "Let desc be ! this.[[GetOwnProperty]](P)."
            // Uses has_own_property as proxy for "desc is undefined".
            // Step 2.1.2: "If desc is undefined, then return true."
            // Step 2.1.3: "Return false."
            let has = ec.has_own_property(window_object, prop_key)?;
            return Ok(ec.value_from_bool(!has));
        }

        // Step 2.2: "Return ? OrdinaryDelete(W, P)."
        let prop_key = ec.to_property_key(key)?;
        ec.delete_property_or_throw(window_object, prop_key)?;
        return Ok(ec.value_from_bool(true));
    }

    // Step 3: "Throw a 'SecurityError' DOMException."
    Err(security_error_value(ec))
}

fn trap_has(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (proxy_target, backing) = proxy_target_and_backing(args, ec)?;
    let key = args.get(1).cloned().unwrap_or_else(|| ec.value_undefined());

    // Note: The WindowProxy spec does not override [[HasProperty]].  This
    // trap is provided for completeness.  "length" returns true (child
    // frame count); all other keys delegate to the target's [[HasProperty]].
    if let Some(s) = key.as_string()
        && s == "length"
    {
        return Ok(ec.value_from_bool(true));
    }

    if is_platform_object_same_origin(&backing, ec) {
        let prop_key = ec.to_property_key(key)?;
        let result = ec.has_property(
            window_object_handle(&backing).unwrap_or(proxy_target),
            prop_key,
        )?;
        return Ok(ec.value_from_bool(result));
    }
    let has_property =
        is_cross_origin_window_property(&key) || is_cross_origin_property_fallback_key(&key, ec);
    Ok(ec.value_from_bool(has_property))
}

/// <https://html.spec.whatwg.org/#windowproxy-ownpropertykeys>
fn trap_own_keys(
    args: &[JsValue],
    _this: JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let (proxy_target, backing) = proxy_target_and_backing(args, ec)?;

    // Step 1: "Let W be the value of the [[Window]] internal slot of this."
    // Step 2: "Let maxProperties be W's associated Document's document-tree
    //          child navigables's size."
    // Note: Child navigable support not yet implemented — keys is empty.
    // Step 3: "Let keys be the range 0 to maxProperties, exclusive."
    // Step 4: "If IsPlatformObjectSameOrigin(W) is true, then return the
    //           concatenation of keys and OrdinaryOwnPropertyKeys(W)."
    if is_platform_object_same_origin(&backing, ec) {
        let backing_object = window_object_handle(&backing).unwrap_or_else(|| proxy_target.clone());
        let window_keys = ec.own_property_keys(backing_object)?;
        let key_array = ec.create_empty_array();
        for val in window_keys.into_iter() {
            let js_val = ec.value_from_property_key(val);
            ec.array_push(&key_array, js_val)?;
        }
        return Ok(<crate::js::Types as JsTypes>::value_from_object(key_array));
    }

    // Step 5: "Return the concatenation of keys and !
    //           CrossOriginOwnPropertyKeys(W)."
    cross_origin_own_property_keys(ec)
}

/// Captures for the wrapper function created by `trap_get`.
///
/// Stores the receiver to use as `this` in the wrapped call and the original
/// callable value to invoke.
#[gc_struct]
struct WindowProxyGetCapture {
    /// The object to use as `this` when calling the wrapped function.
    receiver: JsObject,
    /// The original callable function object to invoke.
    original_fn: JsObject,
}

/// Behaviour function for the wrapper created by `trap_get`.
///
/// Ignores `this` (which is the WindowProxy) and calls the original function
/// with `this` set to the captured receiver.
fn window_proxy_get_wrapper_behaviour(
    args: &[JsValue],
    _this: JsValue,
    captures: &WindowProxyGetCapture,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsValue, crate::js::Types> {
    let this_value = <Types as JsTypes>::value_from_object(captures.receiver.clone());
    ec.call(&captures.original_fn, &this_value, args)
}

/// Wrap a callable result so calls use the resolved receiver as `this`.
fn wrap_callable_result(
    result: &JsValue,
    receiver: JsObject,
    ec: &mut dyn ExecutionContext<Types>,
) -> Option<JsValue> {
    // A constructor is handed back untouched: interface objects (`w.DOMException`)
    // and script functions must keep their identity, and neither downcasts a
    // Window receiver the way a Web IDL operation does.
    if ec.is_constructor(result) {
        return None;
    }
    if let Some(func_obj) = <Types as JsTypes>::value_as_object(result)
        && ec.is_callable(result)
    {
        let name_key = ec.property_key_from_str("wrapped");
        let wrapper_fn = create_builtin_fn_with_traced_captures(
            ec,
            WindowProxyGetCapture {
                receiver,
                original_fn: func_obj,
            },
            window_proxy_get_wrapper_behaviour,
            0,
            name_key,
            false,
        );
        let wrapper_obj = <Types as JsTypes>::object_from_function(wrapper_fn);
        return Some(<Types as JsTypes>::value_from_object(wrapper_obj));
    }
    None
}

/// Build a same-content-process backing, recording the backing Window's
/// document origin for `is_platform_object_same_origin`.
pub(crate) fn same_content_process_backing(
    window: Window,
    js_object: JsObject,
) -> WindowProxyBacking {
    let origin = window.global_scope.origin();
    WindowProxyBacking::SameContentProcess {
        window,
        js_object,
        origin,
    }
}

/// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
pub(crate) fn create_window_proxy(
    navigable_id: NavigableId,
    local_window: Option<(Window, JsObject)>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsValue, Types> {
    // Note: The realm's global object is the identity JavaScript holds for
    // the realm's own navigable (the [[GlobalThisValue]] of a Window realm is
    // that navigable's WindowProxy), so that navigable resolves to the global
    // object rather than to a second proxy — `window.top === window` and
    // `window.open("", "_self") === window`.
    let own_navigable_id =
        with_global_scope(ec, |global_scope, _| Ok(global_scope.source_navigable_id()))?;
    if own_navigable_id == Some(navigable_id) {
        return Ok(relevant_realm_global_this_value(ec));
    }

    let (cached_proxy, cached_object) = with_global_scope(ec, |global_scope, ec| {
        Ok(global_scope.cached_window_proxy_state(navigable_id, ec))
    })?;

    // Seed the backing when a same-process Window is known and the proxy has
    // no backing yet (e.g. the navigable's document was created in this
    // process after the proxy existed without one).
    if let Some(local_window) = local_window.clone()
        && let Some(cached) = cached_proxy.as_ref()
        && matches!(cached.backing(ec), WindowProxyBacking::CrossContentProcess)
    {
        let (window, js_object) = local_window;
        with_global_scope(ec, |global_scope, ec| {
            global_scope.set_window_proxy_backing(
                navigable_id,
                same_content_process_backing(window, js_object),
                ec,
            );
            Ok(())
        })?;
    }

    if let Some(object) = cached_object {
        return Ok(<Types as JsTypes>::value_from_object(object));
    }

    let window_proxy = match cached_proxy {
        Some(window_proxy) => window_proxy,
        None => {
            let backing = match local_window {
                Some((window, js_object)) => same_content_process_backing(window, js_object),
                None => WindowProxyBacking::CrossContentProcess,
            };
            let window_proxy = WindowProxy::new(navigable_id, backing, ec);
            with_global_scope(ec, |global_scope, ec| {
                global_scope.cache_window_proxy(navigable_id, window_proxy.clone(), ec);
                Ok(())
            })?;
            window_proxy
        }
    };

    // The platform object (the proxy's target) holds a clone of the domain
    // WindowProxy; the clone shares the backing cell, so navigation commit
    // re-points the backing the traps read.
    let proxy_target = create_interface_instance::<Types, WindowProxy>(window_proxy, ec)?;
    let proxy = create_ecmascript_proxy(proxy_target, ec)?;
    with_global_scope(ec, |global_scope, ec| {
        global_scope.cache_window_proxy_object(navigable_id, proxy.clone(), ec);
        Ok(())
    })?;
    Ok(<Types as JsTypes>::value_from_object(proxy))
}

/// Wrap the platform object in the ECMAScript Proxy that implements the
/// WindowProxy exotic object's internal methods.
///
/// <https://html.spec.whatwg.org/#the-windowproxy-exotic-object>
fn create_ecmascript_proxy(
    proxy_target: JsObject,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> Completion<JsObject, crate::js::Types> {
    let handler = ec.create_plain_object(None::<&JsObject>);

    let traps: &[(ProxyTrapFn, u32, &str)] = &[
        (trap_get_prototype_of, 1, "getPrototypeOf"),
        (trap_set_prototype_of, 2, "setPrototypeOf"),
        (trap_is_extensible, 1, "isExtensible"),
        (trap_prevent_extensions, 1, "preventExtensions"),
        (
            trap_get_own_property_descriptor,
            2,
            "getOwnPropertyDescriptor",
        ),
        (trap_define_property, 3, "defineProperty"),
        (trap_get, 3, "get"),
        (trap_set, 4, "set"),
        (trap_delete_property, 2, "deleteProperty"),
        (trap_has, 2, "has"),
        (trap_own_keys, 1, "ownKeys"),
    ];
    #[gc_struct]
    struct TrapCapture {
        #[ignore_trace]
        func: ProxyTrapFn,
    }

    fn trap_behaviour(
        args: &[JsValue],
        this: JsValue,
        captures: &TrapCapture,
        ec: &mut dyn ExecutionContext<crate::js::Types>,
    ) -> Completion<JsValue, crate::js::Types> {
        (captures.func)(args, this, ec)
    }

    for &(trap_fn, length, name) in traps.iter() {
        let name_key = ec.property_key_from_str(name);
        let builtin_fn = create_builtin_fn_with_traced_captures(
            ec,
            TrapCapture { func: trap_fn },
            trap_behaviour,
            length,
            name_key,
            false,
        );
        let builtin_fn_jsobj = <crate::js::Types as JsTypes>::object_from_function(builtin_fn);
        ec.set(
            handler.clone(),
            ec.property_key_from_str(name),
            <crate::js::Types as JsTypes>::value_from_object(builtin_fn_jsobj),
            false,
        )?;
    }

    let proxy = ec.create_proxy(proxy_target, handler)?;
    Ok(proxy)
}

/// Create the WindowProxy for a navigable and return the JS object handle
/// (used when the WindowProxy is embedded in another platform object, e.g.
/// MessageEvent's source).
pub(crate) fn window_proxy_object(
    navigable_id: NavigableId,
    local_window: Option<(Window, JsObject)>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    let value = create_window_proxy(navigable_id, local_window, ec)?;
    <Types as JsTypes>::value_as_object(&value)
        .ok_or_else(|| ec.new_type_error("WindowProxy is not an object"))
}

/// Resolve the Window from a value that may be a Window or a WindowProxy
/// platform object.  For a WindowProxy, the local Window is returned when
/// the target navigable lives in this content process; otherwise the
/// caller's global is the only fallback available.
pub(crate) fn resolve_window(
    value: &JsValue,
    ec: &mut dyn ExecutionContext<crate::js::Types>,
) -> JsObject {
    if let Some(object) = value.as_object() {
        if ec
            .with_object_any(&object)
            .is_some_and(|a| a.downcast_ref::<Window>().is_some())
        {
            return object;
        }
        if let Some(window) = ec
            .with_object_any(&object)
            .and_then(|a| a.downcast_ref::<WindowProxy>().cloned())
            .and_then(|proxy| {
                let backing = proxy.backing(ec);
                window_object_handle(&backing)
            })
        {
            return window;
        }
        // For non-Window values, return the global.
        return ec.global_object();
    }

    // For non-object values, fall back to the global object.
    ec.global_object()
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blitz_dom::{BaseDocument, DocumentConfig};
    use url::Url;

    use super::cross_origin_get;
    use crate::html::EnvironmentSettingsObject;

    #[test]
    fn cross_origin_get_rejects_unlisted_window_members() {
        let document = Rc::new(RefCell::new(BaseDocument::new(DocumentConfig::default())));
        let mut settings = EnvironmentSettingsObject::new(
            document,
            Url::parse("https://parent.example").expect("URL must parse"),
        )
        .expect("settings object must build");
        let proxy_target = settings.ec().create_plain_object(None);
        let key_string = settings.ec().js_string_from_str("document");
        let key = settings.ec().value_from_string(key_string);

        let result = cross_origin_get(&proxy_target, &key, None, settings.ec());

        assert!(
            result.is_err(),
            "document must not be readable across origins"
        );
    }
}
