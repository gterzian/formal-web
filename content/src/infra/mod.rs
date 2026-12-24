mod string;

pub(crate) use string::{CodeUnit, InfraString};

/// <https://infra.spec.whatwg.org/#strip-and-collapse-ascii-whitespace>
pub(crate) fn strip_and_collapse_ascii_whitespace(value: &str) -> String {
    // To strip and collapse ASCII whitespace in input (a string), replace any sequence of one or more consecutive code points that are ASCII whitespace in input with a single U+0020 SPACE code point, and then remove any leading and trailing ASCII whitespace from input.
    let mut normalized = String::with_capacity(value.len());
    let mut pending_space = false;

    for character in value.chars() {
        if matches!(
            character,
            '\u{0009}' | '\u{000A}' | '\u{000C}' | '\u{000D}' | ' '
        ) {
            pending_space = !normalized.is_empty();
            continue;
        }

        if pending_space {
            normalized.push(' ');
            pending_space = false;
        }

        normalized.push(character);
    }

    normalized
}

/// <https://infra.spec.whatwg.org/#ascii-lowercase>
pub(crate) fn ascii_lowercase(input: &str) -> String {
    // To ASCII lowercase input (a string), replace all ASCII upper alphas in input with their corresponding code point in ASCII lower alpha.
    input
        .chars()
        .map(|code_point| {
            if code_point.is_ascii_uppercase() {
                code_point.to_ascii_lowercase()
            } else {
                code_point
            }
        })
        .collect()
}

/// <https://infra.spec.whatwg.org/#ascii-case-insensitive>
pub(crate) fn ascii_case_insensitive_match(a: &str, b: &str) -> bool {
    // A string A is an ASCII case-insensitive match for a string B, if the ASCII lowercase of A is the ASCII lowercase of B.
    ascii_lowercase(a) == ascii_lowercase(b)
}

/// <https://infra.spec.whatwg.org/#code-unit-prefix>
pub(crate) fn code_unit_prefix(potential_prefix: &str, input: &str) -> bool {
    // Step 1: Let i be 0.
    let mut i = 0;
    let potential_prefix_code_units: Vec<u16> = potential_prefix.encode_utf16().collect();
    let input_code_units: Vec<u16> = input.encode_utf16().collect();
    // Step 2: While true:
    loop {
        // Step 2.1: If i is greater than or equal to potentialPrefix’s length, then return true.
        if i >= potential_prefix_code_units.len() {
            return true;
        }
        // Step 2.2: If i is greater than or equal to input’s length, then return false.
        if i >= input_code_units.len() {
            return false;
        }
        // Step 2.3: Let potentialPrefixCodeUnit be the ith code unit of potentialPrefix.
        let potential_prefix_code_unit = potential_prefix_code_units[i];
        // Step 2.4: Let inputCodeUnit be the ith code unit of input.
        let input_code_unit = input_code_units[i];
        // Step 2.5: Return false if potentialPrefixCodeUnit is not inputCodeUnit.
        if potential_prefix_code_unit != input_code_unit {
            return false;
        }
        // Step 2.6: Set i to i + 1.
        i += 1;
    }
}

/// <https://infra.spec.whatwg.org/#code-unit-less-than>
pub(crate) fn code_unit_less_than(a: &str, b: &str) -> bool {
    // Step 1: If b is a code unit prefix of a, then return false.
    if code_unit_prefix(b, a) {
        return false;
    }
    // Step 2: If a is a code unit prefix of b, then return true.
    if code_unit_prefix(a, b) {
        return true;
    }
    // Step 3: Let n be the smallest index such that the nth code unit of a is different from the nth code unit of b.
    let a_code_units: Vec<u16> = a.encode_utf16().collect();
    let b_code_units: Vec<u16> = b.encode_utf16().collect();
    let n = a_code_units
        .iter()
        .zip(b_code_units.iter())
        .position(|(a_code_unit, b_code_unit)| a_code_unit != b_code_unit)
        .expect("neither string is a prefix of the other");
    // Step 4: If the nth code unit of a is less than the nth code unit of b, then return true.
    if a_code_units[n] < b_code_units[n] {
        return true;
    }
    // Step 5: Return false.
    false
}

/// <https://infra.spec.whatwg.org/#list-sort-in-ascending-order>
pub(crate) fn sort_in_ascending_order<T: Clone>(
    list: &[T],
    less_than_algo: impl Fn(&T, &T) -> bool,
) -> Vec<T> {
    // To sort in ascending order list (a list), given lessThanAlgo (a less than algorithm), is to create a new list sorted, containing the same items as list but sorted so that according to lessThanAlgo, no item is less than the one preceding it, if any. For items that sort the same (i.e., for which lessThanAlgo returns false for both comparisons), their relative order in sorted must be the same as it was in list.
    let mut sorted = list.to_vec();
    sorted.sort_by(|a, b| {
        if less_than_algo(a, b) {
            std::cmp::Ordering::Less
        } else if less_than_algo(b, a) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    sorted
}
