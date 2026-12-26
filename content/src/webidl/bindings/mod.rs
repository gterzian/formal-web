// Several members and helpers are defined here for completeness but not yet
// wired to call sites.  Acceptable as spec infrastructure scaffolding.
#![allow(dead_code)]

mod attribute;
mod constant;
pub(crate) mod interface;
mod operation;
pub(crate) mod registry;

pub(crate) use attribute::AttributeDef;
pub(crate) use constant::ConstantDef;
pub(crate) use interface::{
    InterfaceDefinition, RealmExposure, WebIdlInterface, WebIdlNamespace,
    create_interface_instance, create_interface_instance_with_prototype,
    register_interface_spec_in_realm_with_secure_context, register_namespace_spec,
};
pub(crate) use operation::OperationDef;
pub(crate) use registry::{
    get_iterator_prototype, get_registry_constructor, get_registry_prototype,
    initialize as initialize_registry, set_iterator_prototype,
    wire_constructor_prototype as wire_registry_constructor_prototype,
    wire_prototype as wire_registry_prototype,
};
