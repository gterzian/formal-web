use js_engine::{Completion, ExecutionContext};

use crate::js::Types;
use crate::url::host::host_serializer;
use crate::url::parser::basic_url_parser;
use crate::url::url_record::{UrlRecord, is_special_scheme};

use super::canonicalization::{
    canonicalize_a_hash, canonicalize_a_hostname, canonicalize_a_password, canonicalize_a_pathname,
    canonicalize_a_port, canonicalize_a_protocol, canonicalize_a_search, canonicalize_a_username,
    canonicalize_an_opaque_pathname,
};
use super::pattern_string::escape_a_pattern_string;
use super::url_pattern_class::UrlPatternInit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcessType {
    Pattern,
    Url,
}

/// <https://urlpattern.spec.whatwg.org/#process-a-urlpatterninit>
#[allow(clippy::too_many_arguments)]
pub(super) fn process_a_urlpattern_init(
    init: &UrlPatternInit,
    type_: ProcessType,
    protocol: Option<&str>,
    username: Option<&str>,
    password: Option<&str>,
    hostname: Option<&str>,
    port: Option<&str>,
    pathname: Option<&str>,
    search: Option<&str>,
    hash: Option<&str>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInit, Types> {
    // Step 1: Let result be the result of creating a new URLPatternInit.
    let mut result = UrlPatternInit::default();
    // Step 2: If protocol is not null, set result["protocol"] to protocol.
    if let Some(protocol) = protocol {
        result.protocol = Some(protocol.to_string());
    }
    // Step 3: If username is not null, set result["username"] to username.
    if let Some(username) = username {
        result.username = Some(username.to_string());
    }
    // Step 4: If password is not null, set result["password"] to password.
    if let Some(password) = password {
        result.password = Some(password.to_string());
    }
    // Step 5: If hostname is not null, set result["hostname"] to hostname.
    if let Some(hostname) = hostname {
        result.hostname = Some(hostname.to_string());
    }
    // Step 6: If port is not null, set result["port"] to port.
    if let Some(port) = port {
        result.port = Some(port.to_string());
    }
    // Step 7: If pathname is not null, set result["pathname"] to pathname.
    if let Some(pathname) = pathname {
        result.pathname = Some(pathname.to_string());
    }
    // Step 8: If search is not null, set result["search"] to search.
    if let Some(search) = search {
        result.search = Some(search.to_string());
    }
    // Step 9: If hash is not null, set result["hash"] to hash.
    if let Some(hash) = hash {
        result.hash = Some(hash.to_string());
    }
    // Step 10: Let baseURL be null.
    let mut base_url: Option<UrlRecord> = None;
    // Step 11: If init["baseURL"] exists:
    if let Some(init_base_url) = &init.base_url {
        // Step 11.1: Set baseURL to the result of running the basic URL parser on init["baseURL"].
        let parsed_base = basic_url_parser(init_base_url, None, None, None, None);
        // Step 11.2: If baseURL is failure, then throw a TypeError.
        let Some(parsed_base) = parsed_base else {
            return Err(ec.new_type_error("invalid baseURL in URLPatternInit"));
        };
        // Step 11.3: If init["protocol"] does not exist, then set result["protocol"] to the result of processing a base URL string given baseURL’s scheme and type.
        if !init.contains_protocol() {
            result.protocol = Some(process_a_base_url_string(&parsed_base.scheme, type_));
        }
        // Step 11.4: If type is not "pattern" and init contains none of "protocol", "hostname", "port" and "username", then set result["username"] to the result of processing a base URL string given baseURL’s username and type.
        if type_ != ProcessType::Pattern
            && !init.contains_protocol()
            && !init.contains_hostname()
            && !init.contains_port()
            && !init.contains_username()
        {
            result.username = Some(process_a_base_url_string(&parsed_base.username, type_));
        }
        // Step 11.5: If type is not "pattern" and init contains none of "protocol", "hostname", "port", "username" and "password", then set result["password"] to the result of processing a base URL string given baseURL’s password and type.
        if type_ != ProcessType::Pattern
            && !init.contains_protocol()
            && !init.contains_hostname()
            && !init.contains_port()
            && !init.contains_username()
            && !init.contains_password()
        {
            result.password = Some(process_a_base_url_string(&parsed_base.password, type_));
        }
        // Step 11.6: If init contains neither "protocol" nor "hostname", then:
        if !init.contains_protocol() && !init.contains_hostname() {
            // Step 11.6.1: Let baseHost be the empty string.
            let mut base_host = String::new();
            // Step 11.6.2: If baseURL’s host is not null, then set baseHost to its serialization.
            if let Some(host) = &parsed_base.host {
                base_host = host_serializer(host);
            }
            // Step 11.6.3: Set result["hostname"] to the result of processing a base URL string given baseHost and type.
            result.hostname = Some(process_a_base_url_string(&base_host, type_));
        }
        // Step 11.7: If init contains none of "protocol", "hostname", and "port", then:
        if !init.contains_protocol() && !init.contains_hostname() && !init.contains_port() {
            // Step 11.7.1: If baseURL’s port is null, then set result["port"] to the empty string.
            // Step 11.7.2: Otherwise, set result["port"] to baseURL’s port, serialized.
            result.port = Some(
                parsed_base
                    .port
                    .map(|port| port.to_string())
                    .unwrap_or_default(),
            );
        }
        // Step 11.8: If init contains none of "protocol", "hostname", "port", and "pathname", then set result["pathname"] to the result of processing a base URL string given the result of URL path serializing baseURL and type.
        if !init.contains_protocol()
            && !init.contains_hostname()
            && !init.contains_port()
            && !init.contains_pathname()
        {
            result.pathname = Some(process_a_base_url_string(
                &parsed_base.path_serializer(),
                type_,
            ));
        }
        // Step 11.9: If init contains none of "protocol", "hostname", "port", "pathname", and "search", then:
        if !init.contains_protocol()
            && !init.contains_hostname()
            && !init.contains_port()
            && !init.contains_pathname()
            && !init.contains_search()
        {
            // Step 11.9.1: Let baseQuery be baseURL’s query.
            // Step 11.9.2: If baseQuery is null, then set baseQuery to the empty string.
            let base_query = parsed_base.query.clone().unwrap_or_default();
            // Step 11.9.3: Set result["search"] to the result of processing a base URL string given baseQuery and type.
            result.search = Some(process_a_base_url_string(&base_query, type_));
        }
        // Step 11.10: If init contains none of "protocol", "hostname", "port", "pathname", "search", and "hash", then:
        if !init.contains_protocol()
            && !init.contains_hostname()
            && !init.contains_port()
            && !init.contains_pathname()
            && !init.contains_search()
            && !init.contains_hash()
        {
            // Step 11.10.1: Let baseFragment be baseURL’s fragment.
            // Step 11.10.2: If baseFragment is null, then set baseFragment to the empty string.
            let base_fragment = parsed_base.fragment.clone().unwrap_or_default();
            // Step 11.10.3: Set result["hash"] to the result of processing a base URL string given baseFragment and type.
            result.hash = Some(process_a_base_url_string(&base_fragment, type_));
        }
        base_url = Some(parsed_base);
    }
    // Step 12: If init["protocol"] exists, then set result["protocol"] to the result of process protocol for init given init["protocol"] and type.
    if let Some(init_protocol) = &init.protocol {
        result.protocol = Some(process_protocol_for_init(init_protocol, type_, ec)?);
    }
    // Step 13: If init["username"] exists, then set result["username"] to the result of process username for init given init["username"] and type.
    if let Some(init_username) = &init.username {
        result.username = Some(process_username_for_init(init_username, type_));
    }
    // Step 14: If init["password"] exists, then set result["password"] to the result of process password for init given init["password"] and type.
    if let Some(init_password) = &init.password {
        result.password = Some(process_password_for_init(init_password, type_));
    }
    // Step 15: If init["hostname"] exists, then set result["hostname"] to the result of process hostname for init given init["hostname"] and type.
    if let Some(init_hostname) = &init.hostname {
        result.hostname = Some(process_hostname_for_init(init_hostname, type_, ec)?);
    }
    // Step 16: Let resultProtocolString be result["protocol"] if it exists; otherwise the empty string.
    let result_protocol_string = result.protocol.clone().unwrap_or_default();
    // Step 17: If init["port"] exists, then set result["port"] to the result of process port for init given init["port"], resultProtocolString, and type.
    if let Some(init_port) = &init.port {
        result.port = Some(process_port_for_init(
            init_port,
            &result_protocol_string,
            type_,
            ec,
        )?);
    }
    // Step 18: If init["pathname"] exists:
    if let Some(init_pathname) = &init.pathname {
        // Step 18.1: Set result["pathname"] to init["pathname"].
        let mut result_pathname = init_pathname.clone();
        // Step 18.2: If the following are all true: baseURL is not null; baseURL does not have an opaque path; and the result of running is an absolute pathname given result["pathname"] and type is false, then:
        if let Some(base_url) = &base_url
            && !base_url.has_opaque_path()
            && !is_an_absolute_pathname(&result_pathname, type_)
        {
            // Step 18.2.1: Let baseURLPath be the result of running process a base URL string given the result of URL path serializing baseURL and type.
            let base_url_path = process_a_base_url_string(&base_url.path_serializer(), type_);
            // Step 18.2.2: Let slash index be the index of the last U+002F (/) code point found in baseURLPath, interpreted as a sequence of code points, or null if there are no instances of the code point.
            let base_url_path_chars: Vec<char> = base_url_path.chars().collect();
            let slash_index = base_url_path_chars
                .iter()
                .rposition(|code_point| *code_point == '/');
            // Step 18.2.3: If slash index is not null:
            if let Some(slash_index) = slash_index {
                // Step 18.2.3.1: Let new pathname be the code point substring from 0 to slash index + 1 within baseURLPath.
                let mut new_pathname: String =
                    base_url_path_chars.iter().take(slash_index + 1).collect();
                // Step 18.2.3.2: Append result["pathname"] to the end of new pathname.
                new_pathname.push_str(&result_pathname);
                // Step 18.2.3.3: Set result["pathname"] to new pathname.
                result_pathname = new_pathname;
            }
        }
        // Step 18.3: Set result["pathname"] to the result of process pathname for init given result["pathname"], resultProtocolString, and type.
        result.pathname = Some(process_pathname_for_init(
            &result_pathname,
            &result_protocol_string,
            type_,
            ec,
        )?);
    }
    // Step 19: If init["search"] exists then set result["search"] to the result of process search for init given init["search"] and type.
    if let Some(init_search) = &init.search {
        result.search = Some(process_search_for_init(init_search, type_));
    }
    // Step 20: If init["hash"] exists then set result["hash"] to the result of process hash for init given init["hash"] and type.
    if let Some(init_hash) = &init.hash {
        result.hash = Some(process_hash_for_init(init_hash, type_));
    }
    // Step 21: Return result.
    Ok(result)
}

/// <https://urlpattern.spec.whatwg.org/#process-a-base-url-string>
pub(super) fn process_a_base_url_string(input: &str, type_: ProcessType) -> String {
    // Step 1: Assert: input is not null.
    // Step 2: If type is not "pattern" return input.
    if type_ != ProcessType::Pattern {
        return input.to_string();
    }
    // Step 3: Return the result of escaping a pattern string given input.
    escape_a_pattern_string(input)
}

/// <https://urlpattern.spec.whatwg.org/#is-an-absolute-pathname>
pub(super) fn is_an_absolute_pathname(input: &str, type_: ProcessType) -> bool {
    // Step 1: If input is the empty string, then return false.
    if input.is_empty() {
        return false;
    }
    let chars: Vec<char> = input.chars().collect();
    // Step 2: If input[0] is U+002F (/), then return true.
    if chars[0] == '/' {
        return true;
    }
    // Step 3: If type is "url", then return false.
    if type_ == ProcessType::Url {
        return false;
    }
    // Step 4: If input’s code point length is less than 2, then return false.
    if chars.len() < 2 {
        return false;
    }
    // Step 5: If input[0] is U+005C (\) and input[1] is U+002F (/), then return true.
    if chars[0] == '\\' && chars[1] == '/' {
        return true;
    }
    // Step 6: If input[0] is U+007B ({) and input[1] is U+002F (/), then return true.
    if chars[0] == '{' && chars[1] == '/' {
        return true;
    }
    // Step 7: Return false.
    false
}

/// <https://urlpattern.spec.whatwg.org/#process-protocol-for-init>
pub(super) fn process_protocol_for_init(
    value: &str,
    type_: ProcessType,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: Let strippedValue be the given value with a single trailing U+003A (:) removed, if any.
    let stripped_value = value.strip_suffix(':').unwrap_or(value);
    // Step 2: If type is "pattern" then return strippedValue.
    if type_ == ProcessType::Pattern {
        return Ok(stripped_value.to_string());
    }
    // Step 3: Return the result of running canonicalize a protocol given strippedValue.
    canonicalize_a_protocol(stripped_value, ec)
}

/// <https://urlpattern.spec.whatwg.org/#process-username-for-init>
pub(super) fn process_username_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: If type is "pattern" then return value.
    if type_ == ProcessType::Pattern {
        return value.to_string();
    }
    // Step 2: Return the result of running canonicalize a username given value.
    canonicalize_a_username(value)
}

/// <https://urlpattern.spec.whatwg.org/#process-password-for-init>
pub(super) fn process_password_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: If type is "pattern" then return value.
    if type_ == ProcessType::Pattern {
        return value.to_string();
    }
    // Step 2: Return the result of running canonicalize a password given value.
    canonicalize_a_password(value)
}

/// <https://urlpattern.spec.whatwg.org/#process-hostname-for-init>
pub(super) fn process_hostname_for_init(
    value: &str,
    type_: ProcessType,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If type is "pattern" then return value.
    if type_ == ProcessType::Pattern {
        return Ok(value.to_string());
    }
    // Step 2: Return the result of running canonicalize a hostname given value.
    canonicalize_a_hostname(value, ec)
}

/// <https://urlpattern.spec.whatwg.org/#process-port-for-init>
pub(super) fn process_port_for_init(
    port_value: &str,
    protocol_value: &str,
    type_: ProcessType,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If type is "pattern" then return portValue.
    if type_ == ProcessType::Pattern {
        return Ok(port_value.to_string());
    }
    // Step 2: Return the result of running canonicalize a port given portValue and protocolValue.
    canonicalize_a_port(port_value, Some(protocol_value), ec)
}

/// <https://urlpattern.spec.whatwg.org/#process-pathname-for-init>
pub(super) fn process_pathname_for_init(
    pathname_value: &str,
    protocol_value: &str,
    type_: ProcessType,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<String, Types> {
    // Step 1: If type is "pattern" then return pathnameValue.
    if type_ == ProcessType::Pattern {
        return Ok(pathname_value.to_string());
    }
    // Step 2: If protocolValue is a special scheme or the empty string, then return the result of running canonicalize a pathname given pathnameValue.
    if is_special_scheme(protocol_value) || protocol_value.is_empty() {
        return Ok(canonicalize_a_pathname(pathname_value));
    }
    // Step 3: Return the result of running canonicalize an opaque pathname given pathnameValue.
    canonicalize_an_opaque_pathname(pathname_value, ec)
}

/// <https://urlpattern.spec.whatwg.org/#process-search-for-init>
pub(super) fn process_search_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: Let strippedValue be the given value with a single leading U+003F (?) removed, if any.
    let stripped_value = value.strip_prefix('?').unwrap_or(value);
    // Step 2: If type is "pattern" then return strippedValue.
    if type_ == ProcessType::Pattern {
        return stripped_value.to_string();
    }
    // Step 3: Return the result of running canonicalize a search given strippedValue.
    canonicalize_a_search(stripped_value)
}

/// <https://urlpattern.spec.whatwg.org/#process-hash-for-init>
pub(super) fn process_hash_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: Let strippedValue be the given value with a single leading U+0023 (#) removed, if any.
    let stripped_value = value.strip_prefix('#').unwrap_or(value);
    // Step 2: If type is "pattern" then return strippedValue.
    if type_ == ProcessType::Pattern {
        return stripped_value.to_string();
    }
    // Step 3: Return the result of running canonicalize a hash given strippedValue.
    canonicalize_a_hash(stripped_value)
}
