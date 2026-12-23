use std::any::TypeId;
use std::collections::HashMap;

use js_engine::gc::store_host_any_traced;
use js_engine::{ExecutionContext, JsTypes, JsTypesWithRealm};

use super::interface::WebIdlInterface;

/// An entry in the interface registry.
#[cfg_attr(feature = "boa", derive(boa_gc::Finalize, boa_gc::Trace))]
pub(crate) struct InterfaceEntry<T: JsTypes> {
    pub(crate) prototype: T::JsObject,
    pub(crate) constructor: T::JsObject,
    /// <https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface>
    pub(crate) unforgeables: Option<T::JsObject>,
    pub(crate) iterator_prototype: Option<T::JsObject>,
}

/// Registry of Web IDL interfaces.
///
/// Generic over `T: JsTypes` so it can store engine-native object types.
/// Stored in the EC's host-defined data store via `store_host_any_traced`/
/// `get_host_any`.
#[cfg_attr(feature = "boa", derive(boa_gc::Finalize, boa_gc::Trace))]
pub(crate) struct InterfaceRegistry<T: JsTypes> {
    map: HashMap<TypeId, InterfaceEntry<T>>,
}

impl<T: JsTypes> InterfaceRegistry<T> {
    pub(crate) fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    pub(crate) fn register<U: 'static>(
        &mut self,
        prototype: T::JsObject,
        constructor: T::JsObject,
    ) {
        self.map.insert(
            TypeId::of::<U>(),
            InterfaceEntry {
                prototype,
                constructor,
                unforgeables: None,
                iterator_prototype: None,
            },
        );
    }

    pub(crate) fn get_prototype<U: 'static>(&self) -> Option<&T::JsObject> {
        self.map.get(&TypeId::of::<U>()).map(|e| &e.prototype)
    }

    pub(crate) fn get_constructor<U: 'static>(&self) -> Option<&T::JsObject> {
        self.map.get(&TypeId::of::<U>()).map(|e| &e.constructor)
    }

    pub(crate) fn get_unforgeables<U: 'static>(&self) -> Option<&T::JsObject> {
        self.map
            .get(&TypeId::of::<U>())
            .and_then(|e| e.unforgeables.as_ref())
    }

    pub(crate) fn set_unforgeables<U: 'static>(&mut self, unforgeables: T::JsObject) {
        if let Some(entry) = self.map.get_mut(&TypeId::of::<U>()) {
            entry.unforgeables = Some(unforgeables);
        }
    }

    pub(crate) fn get_iterator_prototype<U: 'static>(&self) -> Option<&T::JsObject> {
        self.map
            .get(&TypeId::of::<U>())
            .and_then(|e| e.iterator_prototype.as_ref())
    }

    pub(crate) fn set_iterator_prototype<U: 'static>(&mut self, prototype: T::JsObject) {
        if let Some(entry) = self.map.get_mut(&TypeId::of::<U>()) {
            entry.iterator_prototype = Some(prototype);
        }
    }
}

fn registry_type_id<Ty: 'static + JsTypes>() -> TypeId {
    TypeId::of::<InterfaceRegistry<Ty>>()
}

/// Run `f` with the interface registry of `Ty` read out of the execution
/// context's host-defined data, storing it back afterwards.
fn with_registry_mut<Ty: JsTypes + JsTypesWithRealm, R>(
    ec: &mut dyn ExecutionContext<Ty>,
    f: impl FnOnce(&mut InterfaceRegistry<Ty>) -> R,
) -> R {
    let type_id = registry_type_id::<Ty>();
    let mut registry = ec
        .remove_host_any(&type_id)
        .map(|any| {
            *any.downcast::<InterfaceRegistry<Ty>>()
                .expect("InterfaceRegistry type mismatch")
        })
        .unwrap_or_else(|| InterfaceRegistry::<Ty>::new());
    let result = f(&mut registry);
    store_host_any_traced(ec, type_id, registry);
    result
}

fn with_registry_ref<Ty: JsTypes + JsTypesWithRealm, R>(
    ec: &dyn ExecutionContext<Ty>,
    f: impl FnOnce(&InterfaceRegistry<Ty>) -> R,
) -> R {
    let type_id = registry_type_id::<Ty>();
    let host = ec
        .get_host_any(&type_id)
        .unwrap_or_else(|| panic!("InterfaceRegistry not initialized"));
    let registry = host
        .downcast_ref::<InterfaceRegistry<Ty>>()
        .expect("InterfaceRegistry type mismatch");
    f(registry)
}

/// Ensure the interface registry exists on the context.
pub(crate) fn initialize<Ty: JsTypes + JsTypesWithRealm>(ec: &mut dyn ExecutionContext<Ty>) {
    with_registry_mut::<Ty, _>(ec, |_| {});
}

/// Register an interface in the registry.
pub(crate) fn register_in_host_defined<Ty, I>(
    ec: &mut dyn ExecutionContext<Ty>,
    prototype: Ty::JsObject,
    constructor: Ty::JsObject,
) where
    Ty: JsTypes + JsTypesWithRealm,
    I: WebIdlInterface<Ty> + 'static,
{
    with_registry_mut::<Ty, _>(ec, |registry| {
        registry.register::<I>(prototype, constructor);
    });
}

/// Set the [[Unforgeables]] slot for an interface in the registry.
pub(crate) fn set_unforgeables_for_interface<Ty, I>(
    ec: &mut dyn ExecutionContext<Ty>,
    unforgeables: Ty::JsObject,
) where
    Ty: JsTypes + JsTypesWithRealm,
    I: 'static,
{
    with_registry_mut::<Ty, _>(ec, |registry| {
        registry.set_unforgeables::<I>(unforgeables);
    });
}

/// Get the [[Unforgeables]] from the registry.
pub(crate) fn get_unforgeables_from_host_defined<Ty, I>(
    ec: &dyn ExecutionContext<Ty>,
) -> Option<Ty::JsObject>
where
    Ty: JsTypes + JsTypesWithRealm,
    I: 'static,
{
    with_registry_ref::<Ty, _>(ec, |registry| registry.get_unforgeables::<I>().cloned())
}

/// Get a prototype from the registry.
pub(crate) fn get_prototype_from_host_defined<Ty, I>(
    ec: &dyn ExecutionContext<Ty>,
) -> Option<Ty::JsObject>
where
    Ty: JsTypes + JsTypesWithRealm,
    I: 'static,
{
    with_registry_ref::<Ty, _>(ec, |registry| registry.get_prototype::<I>().cloned())
}

/// Wire the prototype chain for an interface that inherits from another.
pub(crate) fn wire_prototype<Ty, TChild, TParent>(ec: &mut dyn ExecutionContext<Ty>)
where
    Ty: JsTypes + JsTypesWithRealm,
    TChild: 'static,
    TParent: 'static,
{
    let (child_proto, parent_proto) = {
        with_registry_ref::<Ty, _>(ec, |registry| {
            (
                registry.get_prototype::<TChild>().cloned(),
                registry.get_prototype::<TParent>().cloned(),
            )
        })
    };
    if let (Some(child), Some(parent)) = (child_proto, parent_proto) {
        let _ = ec.set_prototype(child, Some(parent));
    }
}

/// Wire the constructor prototype chain so subclass constructors inherit
/// from their parent interface object (spec Step 3 of
/// <https://webidl.spec.whatwg.org/#create-an-interface-object>).
pub(crate) fn wire_constructor_prototype<Ty, TChild, TParent>(ec: &mut dyn ExecutionContext<Ty>)
where
    Ty: JsTypes + JsTypesWithRealm,
    TChild: 'static,
    TParent: 'static,
{
    let (child_ctor, parent_ctor) = {
        with_registry_ref::<Ty, _>(ec, |registry| {
            (
                registry.get_constructor::<TChild>().cloned(),
                registry.get_constructor::<TParent>().cloned(),
            )
        })
    };
    if let (Some(child), Some(parent)) = (child_ctor, parent_ctor) {
        let _ = ec.set_prototype(child, Some(parent));
    }
}

/// Get a prototype from the registry (generic, takes ExecutionContext).
pub(crate) fn get_registry_prototype<Ty, I>(ec: &dyn ExecutionContext<Ty>) -> Option<Ty::JsObject>
where
    Ty: JsTypes + JsTypesWithRealm,
    I: 'static,
{
    get_prototype_from_host_defined::<Ty, I>(ec)
}

/// Store the default iterator prototype object for an interface with a pair iterator.
pub(crate) fn set_iterator_prototype<Ty, I>(
    ec: &mut dyn ExecutionContext<Ty>,
    prototype: Ty::JsObject,
) where
    Ty: JsTypes + JsTypesWithRealm,
    I: WebIdlInterface<Ty> + 'static,
{
    with_registry_mut::<Ty, _>(ec, |registry| {
        registry.set_iterator_prototype::<I>(prototype);
    });
}

/// Get the default iterator prototype object for an interface with a pair iterator.
pub(crate) fn get_iterator_prototype<Ty, I>(ec: &dyn ExecutionContext<Ty>) -> Option<Ty::JsObject>
where
    Ty: JsTypes + JsTypesWithRealm,
    I: 'static,
{
    with_registry_ref::<Ty, _>(ec, |registry| {
        registry.get_iterator_prototype::<I>().cloned()
    })
}

/// Get an interface constructor from the registry.
pub(crate) fn get_registry_constructor<Ty, I>(ec: &dyn ExecutionContext<Ty>) -> Option<Ty::JsObject>
where
    Ty: JsTypes + JsTypesWithRealm,
    I: 'static,
{
    with_registry_ref::<Ty, _>(ec, |registry| registry.get_constructor::<I>().cloned())
}
