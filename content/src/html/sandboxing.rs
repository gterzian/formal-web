//! <https://html.spec.whatwg.org/#sandboxing>

use ipc_messages::sandboxing::{SandboxingFlag, SandboxingFlagSet};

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
    let contains_keyword = |keyword: &str| {
        input
            .split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case(keyword))
    };

    // Step 2: "Let output be empty."
    let mut output = SandboxingFlagSet::default();

    // Step 3: "Add the following flags to output:"
    output.insert(SandboxingFlag::Navigation);
    if !contains_keyword("allow-popups") {
        output.insert(SandboxingFlag::AuxiliaryNavigation);
    }
    if !contains_keyword("allow-top-navigation") {
        output.insert(SandboxingFlag::TopLevelNavigationWithoutUserActivation);
    }
    if !contains_keyword("allow-top-navigation-by-user-activation")
        && !contains_keyword("allow-top-navigation")
    {
        output.insert(SandboxingFlag::TopLevelNavigationWithUserActivation);
    }
    if !contains_keyword("allow-same-origin") {
        output.insert(SandboxingFlag::Origin);
    }
    if !contains_keyword("allow-forms") {
        output.insert(SandboxingFlag::Forms);
    }
    if !contains_keyword("allow-pointer-lock") {
        output.insert(SandboxingFlag::PointerLock);
    }
    if !contains_keyword("allow-scripts") {
        output.insert(SandboxingFlag::Scripts);
        output.insert(SandboxingFlag::AutomaticFeatures);
    }
    output.insert(SandboxingFlag::DocumentDomain);
    if !contains_keyword("allow-popups-to-escape-sandbox") {
        output.insert(SandboxingFlag::PropagatesToAuxiliary);
    }
    if !contains_keyword("allow-modals") {
        output.insert(SandboxingFlag::Modals);
    }
    if !contains_keyword("allow-orientation-lock") {
        output.insert(SandboxingFlag::OrientationLock);
    }
    if !contains_keyword("allow-presentation") {
        output.insert(SandboxingFlag::Presentation);
    }
    if !contains_keyword("allow-downloads") {
        output.insert(SandboxingFlag::Downloads);
    }
    if !contains_keyword("allow-top-navigation-to-custom-protocols")
        && !contains_keyword("allow-popups")
        && !contains_keyword("allow-top-navigation")
    {
        output.insert(SandboxingFlag::CustomProtocolsNavigation);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::parse_a_sandboxing_directive;
    use ipc_messages::sandboxing::SandboxingFlag;

    #[test]
    fn empty_directive_blocks_origin_and_scripts() {
        let flags = parse_a_sandboxing_directive("");
        assert!(flags.contains(SandboxingFlag::Origin));
        assert!(flags.contains(SandboxingFlag::Scripts));
        assert!(!flags.allows_scripts());
        assert!(flags.forces_opaque_origin());
    }

    #[test]
    fn allow_tokens_relax_only_the_matching_flags() {
        let flags = parse_a_sandboxing_directive(
            "allow-scripts allow-same-origin allow-forms allow-popups",
        );
        assert!(!flags.contains(SandboxingFlag::Scripts));
        assert!(!flags.contains(SandboxingFlag::Origin));
        assert!(!flags.contains(SandboxingFlag::Forms));
        assert!(!flags.contains(SandboxingFlag::AuxiliaryNavigation));
        assert!(flags.contains(SandboxingFlag::TopLevelNavigationWithoutUserActivation));
    }
}
