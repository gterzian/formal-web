//! <https://html.spec.whatwg.org/#sandboxing>

use serde::{Deserialize, Serialize};

/// <https://html.spec.whatwg.org/#sandboxing-flag-set>
///
/// A flag set is a bit set, one bit per flag, so it is ordered, hashable and
/// deterministic on the wire.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct SandboxingFlagSet(u16);

/// <https://html.spec.whatwg.org/#sandboxing-flag-set>
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxingFlag {
    /// <https://html.spec.whatwg.org/#sandboxed-navigation-browsing-context-flag>
    Navigation,
    /// <https://html.spec.whatwg.org/#sandboxed-auxiliary-navigation-browsing-context-flag>
    AuxiliaryNavigation,
    /// <https://html.spec.whatwg.org/#sandboxed-top-level-navigation-without-user-activation-browsing-context-flag>
    TopLevelNavigationWithoutUserActivation,
    /// <https://html.spec.whatwg.org/#sandboxed-top-level-navigation-with-user-activation-browsing-context-flag>
    TopLevelNavigationWithUserActivation,
    /// <https://html.spec.whatwg.org/#sandboxed-origin-browsing-context-flag>
    Origin,
    /// <https://html.spec.whatwg.org/#sandboxed-forms-browsing-context-flag>
    Forms,
    /// <https://html.spec.whatwg.org/#sandboxed-pointer-lock-browsing-context-flag>
    PointerLock,
    /// <https://html.spec.whatwg.org/#sandboxed-scripts-browsing-context-flag>
    Scripts,
    /// <https://html.spec.whatwg.org/#sandboxed-automatic-features-browsing-context-flag>
    AutomaticFeatures,
    /// <https://html.spec.whatwg.org/#sandboxed-document-domain-browsing-context-flag>
    DocumentDomain,
    /// <https://html.spec.whatwg.org/#sandbox-propagates-to-auxiliary-browsing-contexts-flag>
    PropagatesToAuxiliary,
    /// <https://html.spec.whatwg.org/#sandboxed-modals-flag>
    Modals,
    /// <https://html.spec.whatwg.org/#sandboxed-orientation-lock-browsing-context-flag>
    OrientationLock,
    /// <https://html.spec.whatwg.org/#sandboxed-presentation-browsing-context-flag>
    Presentation,
    /// <https://html.spec.whatwg.org/#sandboxed-downloads-browsing-context-flag>
    Downloads,
    /// <https://html.spec.whatwg.org/#sandboxed-custom-protocols-navigation-browsing-context-flag>
    CustomProtocolsNavigation,
}

impl SandboxingFlag {
    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

impl SandboxingFlagSet {
    /// <https://html.spec.whatwg.org/#sandboxed-origin-browsing-context-flag>
    pub fn forces_opaque_origin(&self) -> bool {
        self.contains(SandboxingFlag::Origin)
    }

    /// <https://html.spec.whatwg.org/#sandboxed-scripts-browsing-context-flag>
    pub fn allows_scripts(&self) -> bool {
        !self.contains(SandboxingFlag::Scripts)
    }

    /// <https://html.spec.whatwg.org/#sandbox-propagates-to-auxiliary-browsing-contexts-flag>
    pub fn propagates_to_auxiliary_contexts(&self) -> bool {
        self.contains(SandboxingFlag::PropagatesToAuxiliary)
    }

    /// <https://html.spec.whatwg.org/#sandboxing-flag-set>
    pub fn contains(&self, flag: SandboxingFlag) -> bool {
        self.0 & flag.bit() != 0
    }

    /// <https://html.spec.whatwg.org/#sandboxing-flag-set>
    pub fn insert(&mut self, flag: SandboxingFlag) {
        self.0 |= flag.bit();
    }

    /// <https://html.spec.whatwg.org/#sandboxing-flag-set>
    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    /// <https://html.spec.whatwg.org/#sandboxing-flag-set>
    pub fn union(&self, other: &Self) -> Self {
        Self(self.0 | other.0)
    }
}
