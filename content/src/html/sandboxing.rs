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
    let tokens = input
        .split_ascii_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();

    // Step 2: "Let output be empty."
    let mut output = SandboxingFlagSet::default();

    // Step 3: "Add the following flags to output:"
    output.insert(SandboxingFlag::Navigation);
    if !tokens.contains(&String::from("allow-popups")) {
        output.insert(SandboxingFlag::AuxiliaryNavigation);
    }
    if !tokens.contains(&String::from("allow-top-navigation")) {
        output.insert(SandboxingFlag::TopLevelNavigationWithoutUserActivation);
    }
    if !tokens.contains(&String::from("allow-top-navigation-by-user-activation"))
        && !tokens.contains(&String::from("allow-top-navigation"))
    {
        output.insert(SandboxingFlag::TopLevelNavigationWithUserActivation);
    }
    if !tokens.contains(&String::from("allow-same-origin")) {
        output.insert(SandboxingFlag::Origin);
    }
    if !tokens.contains(&String::from("allow-forms")) {
        output.insert(SandboxingFlag::Forms);
    }
    if !tokens.contains(&String::from("allow-pointer-lock")) {
        output.insert(SandboxingFlag::PointerLock);
    }
    if !tokens.contains(&String::from("allow-scripts")) {
        output.insert(SandboxingFlag::Scripts);
        output.insert(SandboxingFlag::AutomaticFeatures);
    }
    output.insert(SandboxingFlag::DocumentDomain);
    if !tokens.contains(&String::from("allow-popups-to-escape-sandbox")) {
        output.insert(SandboxingFlag::PropagatesToAuxiliary);
    }
    if !tokens.contains(&String::from("allow-modals")) {
        output.insert(SandboxingFlag::Modals);
    }
    if !tokens.contains(&String::from("allow-orientation-lock")) {
        output.insert(SandboxingFlag::OrientationLock);
    }
    if !tokens.contains(&String::from("allow-presentation")) {
        output.insert(SandboxingFlag::Presentation);
    }
    if !tokens.contains(&String::from("allow-downloads")) {
        output.insert(SandboxingFlag::Downloads);
    }
    if !tokens.contains(&String::from("allow-top-navigation-to-custom-protocols"))
        && !tokens.contains(&String::from("allow-popups"))
        && !tokens.contains(&String::from("allow-top-navigation"))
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
