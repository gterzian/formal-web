//! <https://html.spec.whatwg.org/#sandboxing>

use std::collections::HashSet;

/// One member of a [sandboxing flag set](https://html.spec.whatwg.org/#sandboxing-flag-set).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum SandboxingFlag {
    Navigation,
    AuxiliaryNavigation,
    TopLevelNavigationWithoutUserActivation,
    TopLevelNavigationWithUserActivation,
    Origin,
    Forms,
    PointerLock,
    Scripts,
    AutomaticFeatures,
    DocumentDomain,
    PropagatesToAuxiliary,
    Modals,
    OrientationLock,
    Presentation,
    Downloads,
    CustomProtocolsNavigation,
}

impl SandboxingFlag {
    /// The name this flag is carried under between the content process and the
    /// user agent.
    fn wire_name(self) -> &'static str {
        match self {
            Self::Navigation => "sandboxed-navigation-browsing-context",
            Self::AuxiliaryNavigation => "sandboxed-auxiliary-navigation-browsing-context",
            Self::TopLevelNavigationWithoutUserActivation => {
                "sandboxed-top-level-navigation-without-user-activation-browsing-context"
            }
            Self::TopLevelNavigationWithUserActivation => {
                "sandboxed-top-level-navigation-with-user-activation-browsing-context"
            }
            Self::Origin => "sandboxed-origin-browsing-context",
            Self::Forms => "sandboxed-forms-browsing-context",
            Self::PointerLock => "sandboxed-pointer-lock-browsing-context",
            Self::Scripts => "sandboxed-scripts-browsing-context",
            Self::AutomaticFeatures => "sandboxed-automatic-features-browsing-context",
            Self::DocumentDomain => "sandboxed-document-domain-browsing-context",
            Self::PropagatesToAuxiliary => "sandbox-propagates-to-auxiliary-browsing-contexts",
            Self::Modals => "sandboxed-modals",
            Self::OrientationLock => "sandboxed-orientation-lock-browsing-context",
            Self::Presentation => "sandboxed-presentation-browsing-context",
            Self::Downloads => "sandboxed-downloads-browsing-context",
            Self::CustomProtocolsNavigation => {
                "sandboxed-custom-protocols-navigation-browsing-context"
            }
        }
    }

    /// The flag a wire name denotes, if any.
    fn from_wire_name(name: &str) -> Option<Self> {
        ALL_FLAGS.into_iter().find(|flag| flag.wire_name() == name)
    }
}

/// Every sandboxing flag, in wire order.
const ALL_FLAGS: [SandboxingFlag; 16] = [
    SandboxingFlag::Navigation,
    SandboxingFlag::AuxiliaryNavigation,
    SandboxingFlag::TopLevelNavigationWithoutUserActivation,
    SandboxingFlag::TopLevelNavigationWithUserActivation,
    SandboxingFlag::Origin,
    SandboxingFlag::Forms,
    SandboxingFlag::PointerLock,
    SandboxingFlag::Scripts,
    SandboxingFlag::AutomaticFeatures,
    SandboxingFlag::DocumentDomain,
    SandboxingFlag::PropagatesToAuxiliary,
    SandboxingFlag::Modals,
    SandboxingFlag::OrientationLock,
    SandboxingFlag::Presentation,
    SandboxingFlag::Downloads,
    SandboxingFlag::CustomProtocolsNavigation,
];

/// <https://html.spec.whatwg.org/#sandboxing-flag-set>
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct SandboxingFlagSet(HashSet<SandboxingFlag>);

impl SandboxingFlagSet {
    /// <https://html.spec.whatwg.org/#sandboxed-origin-browsing-context-flag>
    pub(crate) fn forces_opaque_origin(&self) -> bool {
        self.0.contains(&SandboxingFlag::Origin)
    }

    /// <https://html.spec.whatwg.org/#sandboxed-scripts-browsing-context-flag>
    pub(crate) fn allows_scripts(&self) -> bool {
        !self.0.contains(&SandboxingFlag::Scripts)
    }

    /// <https://html.spec.whatwg.org/#sandbox-propagates-to-auxiliary-browsing-contexts-flag>
    pub(crate) fn propagates_to_auxiliary_contexts(&self) -> bool {
        self.0.contains(&SandboxingFlag::PropagatesToAuxiliary)
    }

    /// The set union of two flag sets.
    pub(crate) fn union(&self, other: &Self) -> Self {
        Self(self.0.union(&other.0).copied().collect())
    }

    /// The wire names of the flags in this set, for transport to the user agent.
    pub(crate) fn wire_names(&self) -> Vec<String> {
        ALL_FLAGS
            .into_iter()
            .filter(|flag| self.0.contains(flag))
            .map(|flag| flag.wire_name().to_owned())
            .collect()
    }

    /// Rebuild a flag set from wire names; an unknown name is an error rather
    /// than a silently dropped flag.
    pub(crate) fn from_wire_names(names: &[String]) -> Result<Self, String> {
        let mut flags = HashSet::new();
        for name in names {
            let flag = SandboxingFlag::from_wire_name(name)
                .ok_or_else(|| format!("unknown sandboxing flag: {name}"))?;
            flags.insert(flag);
        }
        Ok(Self(flags))
    }
}

/// <https://html.spec.whatwg.org/#determining-the-creation-sandboxing-flags>
pub(crate) fn determine_the_creation_sandboxing_flags(
    iframe_flags: SandboxingFlagSet,
    node_document_flags: &SandboxingFlagSet,
) -> SandboxingFlagSet {
    iframe_flags.union(node_document_flags)
}

/// <https://html.spec.whatwg.org/#parse-a-sandboxing-directive>
pub(crate) fn parse_a_sandboxing_directive(input: &str) -> SandboxingFlagSet {
    // Step 1: "Split input on ASCII whitespace, to obtain tokens."
    let tokens: HashSet<_> = input
        .split_ascii_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();

    // Step 2: "Let output be empty."
    let mut output = HashSet::new();

    // Step 3: "Add the following flags to output:"
    output.insert(SandboxingFlag::Navigation);
    if !tokens.contains("allow-popups") {
        output.insert(SandboxingFlag::AuxiliaryNavigation);
    }
    if !tokens.contains("allow-top-navigation") {
        output.insert(SandboxingFlag::TopLevelNavigationWithoutUserActivation);
    }
    if !tokens.contains("allow-top-navigation-by-user-activation")
        && !tokens.contains("allow-top-navigation")
    {
        output.insert(SandboxingFlag::TopLevelNavigationWithUserActivation);
    }
    if !tokens.contains("allow-same-origin") {
        output.insert(SandboxingFlag::Origin);
    }
    if !tokens.contains("allow-forms") {
        output.insert(SandboxingFlag::Forms);
    }
    if !tokens.contains("allow-pointer-lock") {
        output.insert(SandboxingFlag::PointerLock);
    }
    if !tokens.contains("allow-scripts") {
        output.insert(SandboxingFlag::Scripts);
        output.insert(SandboxingFlag::AutomaticFeatures);
    }
    output.insert(SandboxingFlag::DocumentDomain);
    if !tokens.contains("allow-popups-to-escape-sandbox") {
        output.insert(SandboxingFlag::PropagatesToAuxiliary);
    }
    if !tokens.contains("allow-modals") {
        output.insert(SandboxingFlag::Modals);
    }
    if !tokens.contains("allow-orientation-lock") {
        output.insert(SandboxingFlag::OrientationLock);
    }
    if !tokens.contains("allow-presentation") {
        output.insert(SandboxingFlag::Presentation);
    }
    if !tokens.contains("allow-downloads") {
        output.insert(SandboxingFlag::Downloads);
    }
    if !tokens.contains("allow-top-navigation-to-custom-protocols")
        && !tokens.contains("allow-popups")
        && !tokens.contains("allow-top-navigation")
    {
        output.insert(SandboxingFlag::CustomProtocolsNavigation);
    }
    SandboxingFlagSet(output)
}

#[cfg(test)]
mod tests {
    use super::{SandboxingFlag, parse_a_sandboxing_directive};

    #[test]
    fn empty_directive_blocks_origin_and_scripts() {
        let flags = parse_a_sandboxing_directive("");
        assert!(flags.0.contains(&SandboxingFlag::Origin));
        assert!(flags.0.contains(&SandboxingFlag::Scripts));
        assert!(!flags.allows_scripts());
        assert!(flags.forces_opaque_origin());
    }

    #[test]
    fn allow_tokens_relax_only_the_matching_flags() {
        let flags = parse_a_sandboxing_directive(
            "allow-scripts allow-same-origin allow-forms allow-popups",
        );
        assert!(!flags.0.contains(&SandboxingFlag::Scripts));
        assert!(!flags.0.contains(&SandboxingFlag::Origin));
        assert!(!flags.0.contains(&SandboxingFlag::Forms));
        assert!(!flags.0.contains(&SandboxingFlag::AuxiliaryNavigation));
        assert!(
            flags
                .0
                .contains(&SandboxingFlag::TopLevelNavigationWithoutUserActivation)
        );
    }
}
