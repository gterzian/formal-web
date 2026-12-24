use js_engine::{Completion, ExecutionContext};

use crate::js::Types;
use crate::url::parser::basic_url_parser;
use crate::url::url_record::UrlRecord;

use super::pattern_parser::{EncodingCallback, Options, PartType, parse_a_pattern_string};
use super::pattern_string::generate_a_pattern_string;
use super::regular_expression::generate_a_regular_expression_and_name_list;
use super::url_pattern_class::{Component, UrlPatternComponentResult};

/// <https://urlpattern.spec.whatwg.org/#compile-a-component>
pub(super) fn compile_a_component(
    input: &str,
    encoding_callback: EncodingCallback,
    options: &Options,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Component, Types> {
    // Step 1: Let part list be the result of running parse a pattern string given input, options, and encoding callback.
    let part_list = parse_a_pattern_string(input, options, encoding_callback, ec)?;
    // Step 2: Let (regular expression string, name list) be the result of running generate a regular expression and name list given part list and options.
    let (regular_expression_string, name_list) =
        generate_a_regular_expression_and_name_list(&part_list, options);
    // Step 3: Let flags be an empty string.
    // Step 4: If options’s ignore case is true then set flags to "vi".
    // Step 5: Otherwise set flags to "v"
    let flags = if options.ignore_case {
        "vi".to_string()
    } else {
        "v".to_string()
    };
    // Step 6: Let regular expression be RegExpCreate(regular expression string, flags). If this throws an exception, catch it, and throw a TypeError.
    let pattern = ec.value_from_string(ec.js_string_from_str(&regular_expression_string));
    let flags_string = ec.value_from_string(ec.js_string_from_str(&flags));
    ec.regexp_create(pattern, flags_string)
        .map_err(|_| ec.new_type_error("invalid URL pattern regular expression"))?;
    // Step 7: Let pattern string be the result of running generate a pattern string given part list and options.
    let pattern_string = generate_a_pattern_string(&part_list, options);
    // Step 8: Let has regexp groups be false.
    let mut has_regexp_groups = false;
    // Step 9: For each part of part list:
    for part in &part_list {
        // Step 9.1: If part’s type is "regexp", then set has regexp groups to true.
        if part.type_ == PartType::Regexp {
            has_regexp_groups = true;
        }
    }
    // Step 10: Return a new component whose pattern string is pattern string, regular expression is regular expression, group name list is name list, and has regexp groups is has regexp groups.
    Ok(Component {
        pattern_string,
        regexp_source: regular_expression_string,
        regexp_flags: flags,
        group_name_list: name_list,
        has_regexp_groups,
    })
}

/// <https://urlpattern.spec.whatwg.org/#create-a-component-match-result>
pub(super) fn create_a_component_match_result(
    component: &Component,
    input: &str,
    exec_result: &[Option<String>],
) -> UrlPatternComponentResult {
    // Step 1: Let result be a new URLPatternComponentResult.
    // Step 2: Set result["input"] to input.
    // Step 3: Let groups be a record<USVString, (USVString or undefined)>.
    let mut groups = Vec::with_capacity(component.group_name_list.len());
    // Step 4: Let index be 1.
    // Step 5: While index is less than or equal to component’s group name list’s size:
    for (index, name) in component.group_name_list.iter().enumerate() {
        // Step 5.1: Let name be component’s group name list[index − 1].
        // Step 5.2: Let value be Get(execResult, ToString(index)).
        let value = exec_result.get(index + 1).cloned().flatten();
        // Step 5.3: Set groups[name] to value.
        groups.push((name.clone(), value));
        // Step 5.4: Increment index by 1.
    }
    // Step 6: Set result["groups"] to groups.
    // Step 7: Return result.
    UrlPatternComponentResult {
        input: input.to_string(),
        groups,
    }
}

/// <https://urlpattern.spec.whatwg.org/#url-pattern-create-a-dummy-url>
pub(super) fn create_a_dummy_url() -> UrlRecord {
    // Step 1: Let dummyInput be "https://dummy.invalid/".
    // Step 2: Return the result of running the basic URL parser on dummyInput.
    basic_url_parser("https://dummy.invalid/", None, None, None, None).expect("dummy URL is valid")
}

/// <https://urlpattern.spec.whatwg.org/#protocol-component-matches-a-special-scheme>
pub(super) fn protocol_component_matches_a_special_scheme(
    protocol_component: &Component,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<bool, Types> {
    // Step 1: Let special scheme list be a list populated with all of the special schemes.
    let special_scheme_list = ["ftp", "file", "http", "https", "ws", "wss"];
    // Step 2: For each scheme of special scheme list:
    for scheme in special_scheme_list {
        // Step 2.1: Let test result be RegExpBuiltinExec(protocol component’s regular expression, scheme).
        let test_result = exec_component_regexp(protocol_component, scheme, ec)?;
        // Step 2.2: If test result is not null, then return true.
        if test_result.is_some() {
            return Ok(true);
        }
    }
    // Step 3: Return false.
    Ok(false)
}

/// <https://urlpattern.spec.whatwg.org/#hostname-pattern-is-an-ipv6-address>
pub(super) fn hostname_pattern_is_an_ipv6_address(input: &str) -> bool {
    let chars: Vec<char> = input.chars().collect();
    // Step 1: If input’s code point length is less than 2, then return false.
    if chars.len() < 2 {
        return false;
    }
    // Step 2: Let input code points be input interpreted as a list of code points.
    // Step 3: If input code points[0] is U+005B ([), then return true.
    if chars[0] == '[' {
        return true;
    }
    // Step 4: If input code points[0] is U+007B ({) and input code points[1] is U+005B ([), then return true.
    if chars[0] == '{' && chars[1] == '[' {
        return true;
    }
    // Step 5: If input code points[0] is U+005C (\) and input code points[1] is U+005B ([), then return true.
    if chars[0] == '\\' && chars[1] == '[' {
        return true;
    }
    // Step 6: Return false.
    false
}

/// <https://urlpattern.spec.whatwg.org/#default-options>
pub(super) fn default_options() -> Options {
    // The default options is an options struct with delimiter code point set to the empty string and prefix code point set to the empty string.
    Options {
        delimiter_code_point: String::new(),
        prefix_code_point: String::new(),
        ignore_case: false,
    }
}

/// <https://urlpattern.spec.whatwg.org/#hostname-options>
pub(super) fn hostname_options() -> Options {
    // The hostname options is an options struct with delimiter code point set to "." and prefix code point set to the empty string.
    Options {
        delimiter_code_point: ".".to_string(),
        prefix_code_point: String::new(),
        ignore_case: false,
    }
}

/// <https://urlpattern.spec.whatwg.org/#pathname-options>
pub(super) fn pathname_options() -> Options {
    // The pathname options is an options struct with delimiter code point set to "/" and prefix code point set to "/".
    Options {
        delimiter_code_point: "/".to_string(),
        prefix_code_point: "/".to_string(),
        ignore_case: false,
    }
}

pub(super) fn exec_component_regexp(
    component: &Component,
    input: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<Vec<Option<String>>>, Types> {
    let pattern = ec.value_from_string(ec.js_string_from_str(&component.regexp_source));
    let flags = ec.value_from_string(ec.js_string_from_str(&component.regexp_flags));
    let regexp = ec.regexp_create(pattern, flags)?;
    let input = ec.js_string_from_str(input);
    ec.regexp_builtin_exec(&regexp, input)
}
