use super::pattern_parser::{
    FULL_WILDCARD_REGEXP_VALUE, Options, Part, PartModifier, PartType,
    generate_a_segment_wildcard_regexp,
};
use super::pattern_string::convert_a_modifier_to_a_string;

/// <https://urlpattern.spec.whatwg.org/#generate-a-regular-expression-and-name-list>
pub(super) fn generate_a_regular_expression_and_name_list(
    part_list: &[Part],
    options: &Options,
) -> (String, Vec<String>) {
    // Step 1: Let result be "^".
    let mut result = String::from("^");
    // Step 2: Let name list be a new list.
    let mut name_list = Vec::new();
    // Step 3: For each part of part list:
    for part in part_list {
        // Step 3.1: If part’s type is "fixed-text":
        if part.type_ == PartType::FixedText {
            // Step 3.1.1: If part’s modifier is "none", then append the result of running escape a regexp string given part’s value to the end of result.
            if part.modifier == PartModifier::None {
                result.push_str(&escape_a_regexp_string(&part.value));
            } else {
                // Step 3.1.2: Otherwise:
                // Step 3.1.2.1: Append "(?:" to the end of result.
                result.push_str("(?:");
                // Step 3.1.2.2: Append the result of running escape a regexp string given part’s value to the end of result.
                result.push_str(&escape_a_regexp_string(&part.value));
                // Step 3.1.2.3: Append ")" to the end of result.
                result.push(')');
                // Step 3.1.2.4: Append the result of running convert a modifier to a string given part’s modifier to the end of result.
                result.push_str(convert_a_modifier_to_a_string(part.modifier));
            }
            // Step 3.1.3: Continue.
            continue;
        }
        // Step 3.2: Assert: part’s name is not the empty string.
        assert!(
            !part.name.is_empty(),
            "non-fixed part always has a group name"
        );
        // Step 3.3: Append part’s name to name list.
        name_list.push(part.name.clone());
        // Step 3.4: Let regexp value be part’s value.
        let mut regexp_value = part.value.clone();
        // Step 3.5: If part’s type is "segment-wildcard", then set regexp value to the result of running generate a segment wildcard regexp given options.
        if part.type_ == PartType::SegmentWildcard {
            regexp_value = generate_a_segment_wildcard_regexp(options);
        } else if part.type_ == PartType::FullWildcard {
            // Step 3.6: Otherwise if part’s type is "full-wildcard", then set regexp value to full wildcard regexp value.
            regexp_value = FULL_WILDCARD_REGEXP_VALUE.to_string();
        }
        // Step 3.7: If part’s prefix is the empty string and part’s suffix is the empty string:
        if part.prefix.is_empty() && part.suffix.is_empty() {
            // Step 3.7.1: If part’s modifier is "none" or "optional", then:
            if matches!(part.modifier, PartModifier::None | PartModifier::Optional) {
                // Step 3.7.1.1: Append "(" to the end of result.
                result.push('(');
                // Step 3.7.1.2: Append regexp value to the end of result.
                result.push_str(&regexp_value);
                // Step 3.7.1.3: Append ")" to the end of result.
                result.push(')');
                // Step 3.7.1.4: Append the result of running convert a modifier to a string given part’s modifier to the end of result.
                result.push_str(convert_a_modifier_to_a_string(part.modifier));
            } else {
                // Step 3.7.2: Otherwise:
                // Step 3.7.2.1: Append "((?:" to the end of result.
                result.push_str("((?:");
                // Step 3.7.2.2: Append regexp value to the end of result.
                result.push_str(&regexp_value);
                // Step 3.7.2.3: Append ")" to the end of result.
                result.push(')');
                // Step 3.7.2.4: Append the result of running convert a modifier to a string given part’s modifier to the end of result.
                result.push_str(convert_a_modifier_to_a_string(part.modifier));
                // Step 3.7.2.5: Append ")" to the end of result.
                result.push(')');
            }
            // Step 3.7.3: Continue.
            continue;
        }
        // Step 3.8: If part’s modifier is "none" or "optional":
        if matches!(part.modifier, PartModifier::None | PartModifier::Optional) {
            // Step 3.8.1: Append "(?:" to the end of result.
            result.push_str("(?:");
            // Step 3.8.2: Append the result of running escape a regexp string given part’s prefix to the end of result.
            result.push_str(&escape_a_regexp_string(&part.prefix));
            // Step 3.8.3: Append "(" to the end of result.
            result.push('(');
            // Step 3.8.4: Append regexp value to the end of result.
            result.push_str(&regexp_value);
            // Step 3.8.5: Append ")" to the end of result.
            result.push(')');
            // Step 3.8.6: Append the result of running escape a regexp string given part’s suffix to the end of result.
            result.push_str(&escape_a_regexp_string(&part.suffix));
            // Step 3.8.7: Append ")" to the end of result.
            result.push(')');
            // Step 3.8.8: Append the result of running convert a modifier to a string given part’s modifier to the end of result.
            result.push_str(convert_a_modifier_to_a_string(part.modifier));
            // Step 3.8.9: Continue.
            continue;
        }
        // Step 3.9: Assert: part’s modifier is "zero-or-more" or "one-or-more".
        assert!(matches!(
            part.modifier,
            PartModifier::ZeroOrMore | PartModifier::OneOrMore
        ));
        // Step 3.10: Assert: part’s prefix is not the empty string or part’s suffix is not the empty string.
        assert!(
            !part.prefix.is_empty() || !part.suffix.is_empty(),
            "repeating part with no prefix or suffix was handled above"
        );
        // Step 3.11: Append "(?:" to the end of result.
        result.push_str("(?:");
        // Step 3.12: Append the result of running escape a regexp string given part’s prefix to the end of result.
        result.push_str(&escape_a_regexp_string(&part.prefix));
        // Step 3.13: Append "((?:" to the end of result.
        result.push_str("((?:");
        // Step 3.14: Append regexp value to the end of result.
        result.push_str(&regexp_value);
        // Step 3.15: Append ")(?:" to the end of result.
        result.push_str(")(?:");
        // Step 3.16: Append the result of running escape a regexp string given part’s suffix to the end of result.
        result.push_str(&escape_a_regexp_string(&part.suffix));
        // Step 3.17: Append the result of running escape a regexp string given part’s prefix to the end of result.
        result.push_str(&escape_a_regexp_string(&part.prefix));
        // Step 3.18: Append "(?:" to the end of result.
        result.push_str("(?:");
        // Step 3.19: Append regexp value to the end of result.
        result.push_str(&regexp_value);
        // Step 3.20: Append "))*)" to the end of result.
        result.push_str("))*)");
        // Step 3.21: Append the result of running escape a regexp string given part’s suffix to the end of result.
        result.push_str(&escape_a_regexp_string(&part.suffix));
        // Step 3.22: Append ")" to the end of result.
        result.push(')');
        // Step 3.23: If part’s modifier is "zero-or-more" then append "?" to the end of result.
        if part.modifier == PartModifier::ZeroOrMore {
            result.push('?');
        }
    }
    // Step 4: Append "$" to the end of result.
    result.push('$');
    // Step 5: Return (result, name list).
    (result, name_list)
}

/// <https://urlpattern.spec.whatwg.org/#escape-a-regexp-string>
pub(super) fn escape_a_regexp_string(input: &str) -> String {
    // Step 1: Assert: input is an ASCII string.
    assert!(input.is_ascii(), "regexp escape input is ASCII");
    // Step 2: Let result be the empty string.
    let mut result = String::new();
    // Step 3: Let index be 0.
    // Step 4: While index is less than input’s length:
    for c in input.chars() {
        // Step 4.1: Let c be input[index].
        // Step 4.2: Increment index by 1.
        // Step 4.3: If c is one of: U+002E (.); U+002B (+); U+002A (*); U+003F (?); U+005E (^); U+0024 ($); U+007B ({); U+007D (}); U+0028 ((); U+0029 ()); U+005B ([); U+005D (]); U+007C (|); U+002F (/); or U+005C (\), then append "\" to the end of result.
        if matches!(
            c,
            '.' | '+'
                | '*'
                | '?'
                | '^'
                | '$'
                | '{'
                | '}'
                | '('
                | ')'
                | '['
                | ']'
                | '|'
                | '/'
                | '\\'
        ) {
            result.push('\\');
        }
        // Step 4.4: Append c to the end of result.
        result.push(c);
    }
    // Step 5: Return result.
    result
}
