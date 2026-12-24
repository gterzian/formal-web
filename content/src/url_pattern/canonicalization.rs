use js_engine::{Completion, ExecutionContext};

use crate::js::Types;
use crate::url::host::host_serializer;
use crate::url::parser::{State, basic_url_parser, basic_url_parser_in_place};
use crate::url::url_record::UrlPath;

use super::internals::create_a_dummy_url;

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-protocol>
pub(super) fn canonicalize_a_protocol(
    value: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return Ok(value.to_string());
    }
    // Step 2: Let parseResult be the result of running the basic URL parser given value followed by "://dummy.invalid/".
    let input = format!("{value}://dummy.invalid/");
    let parse_result = basic_url_parser(&input, None, None, None, None);
    // Step 3: If parseResult is failure, then throw a TypeError.
    let Some(parse_result) = parse_result else {
        return Err(ec.new_type_error("invalid protocol in URL pattern"));
    };
    // Step 4: Return parseResult’s scheme.
    Ok(parse_result.scheme)
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-username>
pub(super) fn canonicalize_a_username(value: &str) -> String {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return value.to_string();
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: Set the username given dummyURL and value.
    dummy_url.set_the_username(value);
    // Step 4: Return dummyURL’s username.
    dummy_url.username
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-password>
pub(super) fn canonicalize_a_password(value: &str) -> String {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return value.to_string();
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: Set the password given dummyURL and value.
    dummy_url.set_the_password(value);
    // Step 4: Return dummyURL’s password.
    dummy_url.password
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-hostname>
pub(super) fn canonicalize_a_hostname(
    value: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return Ok(value.to_string());
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: Let parseResult be the result of running the basic URL parser given value with dummyURL as url and hostname state as state override.
    let success = basic_url_parser_in_place(value, None, None, &mut dummy_url, State::Hostname);
    // Step 4: If parseResult is failure, then throw a TypeError.
    if !success {
        return Err(ec.new_type_error("invalid hostname in URL pattern"));
    }
    // Step 5: Return dummyURL’s host, serialized, or empty string if it is null.
    Ok(dummy_url
        .host
        .as_ref()
        .map(host_serializer)
        .unwrap_or_default())
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-an-ipv6-hostname>
pub(super) fn canonicalize_an_ipv6_hostname(
    value: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: Let result be the empty string.
    let mut result = String::new();
    // Step 2: For each code point in value interpreted as a list of code points:
    for code_point in value.chars() {
        // Step 2.1: If all of the following are true: code point is not an ASCII hex digit; code point is not U+005B ([); code point is not U+005D (]); and code point is not U+003A (:), then throw a TypeError.
        if !code_point.is_ascii_hexdigit() && !matches!(code_point, '[' | ']' | ':') {
            return Err(ec.new_type_error("invalid IPv6 hostname in URL pattern"));
        }
        // Step 2.2: Append the result of running ASCII lowercase given code point to the end of result.
        result.push(code_point.to_ascii_lowercase());
    }
    // Step 3: Return result.
    Ok(result)
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-port>
pub(super) fn canonicalize_a_port(
    port_value: &str,
    protocol_value: Option<&str>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If portValue is the empty string, return portValue.
    if port_value.is_empty() {
        return Ok(port_value.to_string());
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: If protocolValue was given, then set dummyURL’s scheme to protocolValue.
    if let Some(protocol_value) = protocol_value {
        dummy_url.scheme = protocol_value.to_string();
    } else {
        // Step 4: Otherwise, set dummyURL’s scheme to the empty string.
        dummy_url.scheme = String::new();
    }
    // Step 5: Let parseResult be the result of running basic URL parser given portValue with dummyURL as url and port state as state override.
    let success = basic_url_parser_in_place(port_value, None, None, &mut dummy_url, State::Port);
    // Step 6: If parseResult is failure, then throw a TypeError.
    if !success {
        return Err(ec.new_type_error("invalid port in URL pattern"));
    }
    // Step 7: Return dummyURL’s port, serialized, or empty string if it is null.
    Ok(dummy_url
        .port
        .map(|port| port.to_string())
        .unwrap_or_default())
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-pathname>
pub(super) fn canonicalize_a_pathname(value: &str) -> String {
    // Step 1: If value is the empty string, then return value.
    if value.is_empty() {
        return value.to_string();
    }
    // Step 2: Let leading slash be true if the first code point in value is U+002F (/) and otherwise false.
    let leading_slash = value.starts_with('/');
    // Step 3: Let modified value be "/-" if leading slash is false and otherwise the empty string.
    // Step 4: Append value to the end of modified value.
    let modified_value = if leading_slash {
        value.to_string()
    } else {
        format!("/-{value}")
    };
    // Step 5: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 6: Empty dummyURL’s path.
    dummy_url.path = UrlPath::List(Vec::new());
    // Step 7: Run basic URL parser given modified value with dummyURL as url and path start state as state override.
    let success = basic_url_parser_in_place(
        &modified_value,
        None,
        None,
        &mut dummy_url,
        State::PathStart,
    );
    assert!(success, "path start state override cannot fail");
    // Step 8: Let result be the result of URL path serializing dummyURL.
    let result = dummy_url.path_serializer();
    // Step 9: If leading slash is false, then set result to the code point substring from 2 to the end of the string within result.
    if leading_slash {
        result
    } else {
        result.chars().skip(2).collect()
    }
    // Step 10: Return result.
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-an-opaque-pathname>
pub(super) fn canonicalize_an_opaque_pathname(
    value: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return Ok(value.to_string());
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: Set dummyURL’s path to the empty string.
    dummy_url.path = UrlPath::Opaque(String::new());
    // Step 4: Let parseResult be the result of running URL parsing given value with dummyURL as url and opaque path state as state override.
    let success = basic_url_parser_in_place(value, None, None, &mut dummy_url, State::OpaquePath);
    // Step 5: If parseResult is failure, then throw a TypeError.
    if !success {
        return Err(ec.new_type_error("invalid opaque pathname in URL pattern"));
    }
    // Step 6: Return the result of URL path serializing dummyURL.
    Ok(dummy_url.path_serializer())
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-search>
pub(super) fn canonicalize_a_search(value: &str) -> String {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return value.to_string();
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: Set dummyURL’s query to the empty string.
    dummy_url.query = Some(String::new());
    // Step 4: Run basic URL parser given value with dummyURL as url and query state as state override.
    let success = basic_url_parser_in_place(value, None, None, &mut dummy_url, State::Query);
    assert!(success, "query state override cannot fail");
    // Step 5: Return dummyURL’s query.
    dummy_url.query.unwrap_or_default()
}

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-hash>
pub(super) fn canonicalize_a_hash(value: &str) -> String {
    // Step 1: If value is the empty string, return value.
    if value.is_empty() {
        return value.to_string();
    }
    // Step 2: Let dummyURL be the result of creating a dummy URL.
    let mut dummy_url = create_a_dummy_url();
    // Step 3: Set dummyURL’s fragment to the empty string.
    dummy_url.fragment = Some(String::new());
    // Step 4: Run basic URL parser given value with dummyURL as url and fragment state as state override.
    let success = basic_url_parser_in_place(value, None, None, &mut dummy_url, State::Fragment);
    assert!(success, "fragment state override cannot fail");
    // Step 5: Return dummyURL’s fragment.
    dummy_url.fragment.unwrap_or_default()
}
