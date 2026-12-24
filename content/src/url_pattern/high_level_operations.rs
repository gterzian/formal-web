use js_engine::{Completion, ExecutionContext};

use crate::js::Types;
use crate::url::host::host_serializer;
use crate::url::parser::basic_url_parser;
use crate::url::url_record::{UrlRecord, default_port, is_special_scheme};

use super::constructor_string_parser::parse_a_constructor_string;
use super::internals::{
    compile_a_component, create_a_component_match_result, default_options, exec_component_regexp,
    hostname_options, hostname_pattern_is_an_ipv6_address, pathname_options,
    protocol_component_matches_a_special_scheme,
};
use super::pattern_parser::EncodingCallback;
use super::url_pattern_class::{
    UrlPatternData, UrlPatternInput, UrlPatternOptions, UrlPatternResult,
};
use super::url_pattern_init_processing::{ProcessType, process_a_urlpattern_init};

/// <https://urlpattern.spec.whatwg.org/#url-pattern-has-regexp-groups>
pub(super) fn has_regexp_groups(url_pattern: &UrlPatternData) -> bool {
    // Step 1: If urlPattern’s protocol component has regexp groups is true, then return true.
    if url_pattern.protocol.has_regexp_groups {
        return true;
    }
    // Step 2: If urlPattern’s username component has regexp groups is true, then return true.
    if url_pattern.username.has_regexp_groups {
        return true;
    }
    // Step 3: If urlPattern’s password component has regexp groups is true, then return true.
    if url_pattern.password.has_regexp_groups {
        return true;
    }
    // Step 4: If urlPattern’s hostname component has regexp groups is true, then return true.
    if url_pattern.hostname.has_regexp_groups {
        return true;
    }
    // Step 5: If urlPattern’s port component has regexp groups is true, then return true.
    if url_pattern.port.has_regexp_groups {
        return true;
    }
    // Step 6: If urlPattern’s pathname component has regexp groups is true, then return true.
    if url_pattern.pathname.has_regexp_groups {
        return true;
    }
    // Step 7: If urlPattern’s search component has regexp groups is true, then return true.
    if url_pattern.search.has_regexp_groups {
        return true;
    }
    // Step 8: If urlPattern’s hash component has regexp groups is true, then return true.
    if url_pattern.hash.has_regexp_groups {
        return true;
    }
    // Step 9: Return false.
    false
}

/// <https://urlpattern.spec.whatwg.org/#url-pattern-create>
pub(super) fn create(
    input: UrlPatternInput,
    base_url: Option<String>,
    options: UrlPatternOptions,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternData, Types> {
    // Step 1: Let init be null.
    let mut init;
    // Step 2: If input is a scalar value string then:
    if let UrlPatternInput::String(input_string) = input {
        // Step 2.1: Set init to the result of running parse a constructor string given input.
        init = parse_a_constructor_string(&input_string, ec)?;
        // Step 2.2: If baseURL is null and init["protocol"] does not exist, then throw a TypeError.
        if base_url.is_none() && !init.contains_protocol() {
            return Err(
                ec.new_type_error("relative URLPattern constructor string requires a base URL")
            );
        }
        // Step 2.3: If baseURL is not null, set init["baseURL"] to baseURL.
        if let Some(base_url) = base_url {
            init.base_url = Some(base_url);
        }
    } else {
        // Step 3: Otherwise:
        // Step 3.1: Assert: input is a URLPatternInit.
        let UrlPatternInput::Init(input_init) = input else {
            unreachable!("input is either a string or a URLPatternInit");
        };
        // Step 3.2: If baseURL is not null, then throw a TypeError.
        if base_url.is_some() {
            return Err(
                ec.new_type_error("base URL cannot be combined with a URLPatternInit input")
            );
        }
        // Step 3.3: Set init to input.
        init = input_init;
    }
    // Step 4: Let processedInit be the result of process a URLPatternInit given init, "pattern", null, null, null, null, null, null, null, and null.
    let mut processed_init = process_a_urlpattern_init(
        &init,
        ProcessType::Pattern,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        ec,
    )?;
    // Step 5: For each componentName of « "protocol", "username", "password", "hostname", "port", "pathname", "search", "hash" »:
    // Step 5.1: If processedInit[componentName] does not exist, then set processedInit[componentName] to "*".
    if processed_init.protocol.is_none() {
        processed_init.protocol = Some("*".to_string());
    }
    if processed_init.username.is_none() {
        processed_init.username = Some("*".to_string());
    }
    if processed_init.password.is_none() {
        processed_init.password = Some("*".to_string());
    }
    if processed_init.hostname.is_none() {
        processed_init.hostname = Some("*".to_string());
    }
    if processed_init.port.is_none() {
        processed_init.port = Some("*".to_string());
    }
    if processed_init.pathname.is_none() {
        processed_init.pathname = Some("*".to_string());
    }
    if processed_init.search.is_none() {
        processed_init.search = Some("*".to_string());
    }
    if processed_init.hash.is_none() {
        processed_init.hash = Some("*".to_string());
    }
    // Step 6: If processedInit["protocol"] is a special scheme and processedInit["port"] is a string which represents its corresponding default port in radix-10 using ASCII digits then set processedInit["port"] to the empty string.
    let protocol_string = processed_init.protocol.clone().unwrap_or_default();
    let port_string = processed_init.port.clone().unwrap_or_default();
    if is_special_scheme(&protocol_string)
        && !port_string.is_empty()
        && port_string.bytes().all(|byte| byte.is_ascii_digit())
        && port_string
            .parse::<u16>()
            .ok()
            .is_some_and(|port| Some(port) == default_port(&protocol_string))
    {
        processed_init.port = Some(String::new());
    }
    // Step 7: Let urlPattern be a new URL pattern.
    // Step 8: Set urlPattern’s protocol component to the result of compiling a component given processedInit["protocol"], canonicalize a protocol, and default options.
    let protocol = compile_a_component(
        processed_init.protocol.as_deref().unwrap_or(""),
        EncodingCallback::Protocol,
        &default_options(),
        ec,
    )?;
    // Step 9: Set urlPattern’s username component to the result of compiling a component given processedInit["username"], canonicalize a username, and default options.
    let username = compile_a_component(
        processed_init.username.as_deref().unwrap_or(""),
        EncodingCallback::Username,
        &default_options(),
        ec,
    )?;
    // Step 10: Set urlPattern’s password component to the result of compiling a component given processedInit["password"], canonicalize a password, and default options.
    let password = compile_a_component(
        processed_init.password.as_deref().unwrap_or(""),
        EncodingCallback::Password,
        &default_options(),
        ec,
    )?;
    // Step 11: If the result running hostname pattern is an IPv6 address given processedInit["hostname"] is true, then set urlPattern’s hostname component to the result of compiling a component given processedInit["hostname"], canonicalize an IPv6 hostname, and hostname options.
    let hostname_input = processed_init.hostname.as_deref().unwrap_or("");
    let hostname = if hostname_pattern_is_an_ipv6_address(hostname_input) {
        compile_a_component(
            hostname_input,
            EncodingCallback::Ipv6Hostname,
            &hostname_options(),
            ec,
        )?
    } else {
        // Step 12: Otherwise, set urlPattern’s hostname component to the result of compiling a component given processedInit["hostname"], canonicalize a hostname, and hostname options.
        compile_a_component(
            hostname_input,
            EncodingCallback::Hostname,
            &hostname_options(),
            ec,
        )?
    };
    // Step 13: Set urlPattern’s port component to the result of compiling a component given processedInit["port"], canonicalize a port, and default options.
    let port = compile_a_component(
        processed_init.port.as_deref().unwrap_or(""),
        EncodingCallback::Port,
        &default_options(),
        ec,
    )?;
    // Step 14: Let compileOptions be a copy of the default options with the ignore case property set to options["ignoreCase"].
    let mut compile_options = default_options();
    compile_options.ignore_case = options.ignore_case;
    // Step 15: If the result of running protocol component matches a special scheme given urlPattern’s protocol component is true, then:
    let pathname = if protocol_component_matches_a_special_scheme(&protocol, ec)? {
        // Step 15.1: Let pathCompileOptions be copy of the pathname options with the ignore case property set to options["ignoreCase"].
        let mut path_compile_options = pathname_options();
        path_compile_options.ignore_case = options.ignore_case;
        // Step 15.2: Set urlPattern’s pathname component to the result of compiling a component given processedInit["pathname"], canonicalize a pathname, and pathCompileOptions.
        compile_a_component(
            processed_init.pathname.as_deref().unwrap_or(""),
            EncodingCallback::Pathname,
            &path_compile_options,
            ec,
        )?
    } else {
        // Step 16: Otherwise set urlPattern’s pathname component to the result of compiling a component given processedInit["pathname"], canonicalize an opaque pathname, and compileOptions.
        compile_a_component(
            processed_init.pathname.as_deref().unwrap_or(""),
            EncodingCallback::OpaquePathname,
            &compile_options,
            ec,
        )?
    };
    // Step 17: Set urlPattern’s search component to the result of compiling a component given processedInit["search"], canonicalize a search, and compileOptions.
    let search = compile_a_component(
        processed_init.search.as_deref().unwrap_or(""),
        EncodingCallback::Search,
        &compile_options,
        ec,
    )?;
    // Step 18: Set urlPattern’s hash component to the result of compiling a component given processedInit["hash"], canonicalize a hash, and compileOptions.
    let hash = compile_a_component(
        processed_init.hash.as_deref().unwrap_or(""),
        EncodingCallback::Hash,
        &compile_options,
        ec,
    )?;
    // Step 19: Return urlPattern.
    Ok(UrlPatternData {
        protocol,
        username,
        password,
        hostname,
        port,
        pathname,
        search,
        hash,
    })
}

/// <https://urlpattern.spec.whatwg.org/#url-pattern-match>
pub(super) fn r#match(
    url_pattern: &UrlPatternData,
    input: UrlPatternInput,
    base_url_string: Option<String>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<UrlPatternResult>, Types> {
    // Step 1: Let protocol be the empty string.
    let protocol;
    // Step 2: Let username be the empty string.
    let username;
    // Step 3: Let password be the empty string.
    let password;
    // Step 4: Let hostname be the empty string.
    let hostname;
    // Step 5: Let port be the empty string.
    let port;
    // Step 6: Let pathname be the empty string.
    let pathname;
    // Step 7: Let search be the empty string.
    let search;
    // Step 8: Let hash be the empty string.
    let hash;
    // Step 9: Let inputs be an empty list.
    let mut inputs: Vec<UrlPatternInput> = Vec::new();
    // Step 10: If input is a URL, then append the serialization of input to inputs.
    // Note: Web IDL's URLPatternInput union converts a URL platform object to a URLPatternInit dictionary, so this function only receives strings and URLPatternInit values.
    // Step 11: Otherwise, append input to inputs.
    match &input {
        UrlPatternInput::Init(init) => inputs.push(UrlPatternInput::Init(init.clone())),
        UrlPatternInput::String(input_string) => {
            inputs.push(UrlPatternInput::String(input_string.clone()))
        }
    }
    // Step 12: If input is a URLPatternInit then:
    if let UrlPatternInput::Init(init) = input {
        // Step 12.1: If baseURLString was given, throw a TypeError.
        if base_url_string.is_some() {
            return Err(
                ec.new_type_error("base URL argument cannot be given with a URLPatternInit input")
            );
        }
        // Step 12.2: Let applyResult be the result of process a URLPatternInit given input, "url", protocol, username, password, hostname, port, pathname, search, and hash. If this throws an exception, catch it, and return null.
        let apply_result = process_a_urlpattern_init(
            &init,
            ProcessType::Url,
            Some(""),
            Some(""),
            Some(""),
            Some(""),
            Some(""),
            Some(""),
            Some(""),
            Some(""),
            ec,
        );
        let Ok(apply_result) = apply_result else {
            return Ok(None);
        };
        // Step 12.3: Set protocol to applyResult["protocol"].
        protocol = apply_result.protocol.unwrap_or_default();
        // Step 12.4: Set username to applyResult["username"].
        username = apply_result.username.unwrap_or_default();
        // Step 12.5: Set password to applyResult["password"].
        password = apply_result.password.unwrap_or_default();
        // Step 12.6: Set hostname to applyResult["hostname"].
        hostname = apply_result.hostname.unwrap_or_default();
        // Step 12.7: Set port to applyResult["port"].
        port = apply_result.port.unwrap_or_default();
        // Step 12.8: Set pathname to applyResult["pathname"].
        pathname = apply_result.pathname.unwrap_or_default();
        // Step 12.9: Set search to applyResult["search"].
        search = apply_result.search.unwrap_or_default();
        // Step 12.10: Set hash to applyResult["hash"].
        hash = apply_result.hash.unwrap_or_default();
    } else {
        // Step 13: Otherwise:
        let UrlPatternInput::String(input_string) = input else {
            unreachable!("URLPatternInit handled above");
        };
        // Step 13.1: Let url be input.
        // Step 13.2: If input is a USVString:
        // Step 13.2.1: Let baseURL be null.
        let mut base_url: Option<UrlRecord> = None;
        // Step 13.2.2: If baseURLString was given, then:
        if let Some(base_url_string) = base_url_string {
            // Step 13.2.2.1: Set baseURL to the result of running the basic URL parser on baseURLString.
            let parsed_base = basic_url_parser(&base_url_string, None, None, None, None);
            // Step 13.2.2.2: If baseURL is failure, return null.
            let Some(parsed_base) = parsed_base else {
                return Ok(None);
            };
            // Step 13.2.2.3: Append baseURLString to inputs.
            inputs.push(UrlPatternInput::String(base_url_string));
            base_url = Some(parsed_base);
        }
        // Step 13.2.3: Set url to the result of running the basic URL parser on input with baseURL.
        let Some(url) = basic_url_parser(&input_string, base_url.as_ref(), None, None, None) else {
            // Step 13.2.4: If url is failure, return null.
            return Ok(None);
        };
        // Step 13.3: Assert: url is a URL.
        // Step 13.4: Set protocol to url’s scheme.
        protocol = url.scheme.clone();
        // Step 13.5: Set username to url’s username.
        username = url.username.clone();
        // Step 13.6: Set password to url’s password.
        password = url.password.clone();
        // Step 13.7: Set hostname to url’s host, serialized, or the empty string if the value is null.
        hostname = url.host.as_ref().map(host_serializer).unwrap_or_default();
        // Step 13.8: Set port to url’s port, serialized, or the empty string if the value is null.
        port = url.port.map(|port| port.to_string()).unwrap_or_default();
        // Step 13.9: Set pathname to the result of URL path serializing url.
        pathname = url.path_serializer();
        // Step 13.10: Set search to url’s query or the empty string if the value is null.
        search = url.query.clone().unwrap_or_default();
        // Step 13.11: Set hash to url’s fragment or the empty string if the value is null.
        hash = url.fragment.clone().unwrap_or_default();
    }
    // Step 14: Let protocolExecResult be RegExpBuiltinExec(urlPattern’s protocol component’s regular expression, protocol).
    let protocol_exec = exec_component_regexp(&url_pattern.protocol, &protocol, ec)?;
    // Step 15: Let usernameExecResult be RegExpBuiltinExec(urlPattern’s username component’s regular expression, username).
    let username_exec = exec_component_regexp(&url_pattern.username, &username, ec)?;
    // Step 16: Let passwordExecResult be RegExpBuiltinExec(urlPattern’s password component’s regular expression, password).
    let password_exec = exec_component_regexp(&url_pattern.password, &password, ec)?;
    // Step 17: Let hostnameExecResult be RegExpBuiltinExec(urlPattern’s hostname component’s regular expression, hostname).
    let hostname_exec = exec_component_regexp(&url_pattern.hostname, &hostname, ec)?;
    // Step 18: Let portExecResult be RegExpBuiltinExec(urlPattern’s port component’s regular expression, port).
    let port_exec = exec_component_regexp(&url_pattern.port, &port, ec)?;
    // Step 19: Let pathnameExecResult be RegExpBuiltinExec(urlPattern’s pathname component’s regular expression, pathname).
    let pathname_exec = exec_component_regexp(&url_pattern.pathname, &pathname, ec)?;
    // Step 20: Let searchExecResult be RegExpBuiltinExec(urlPattern’s search component’s regular expression, search).
    let search_exec = exec_component_regexp(&url_pattern.search, &search, ec)?;
    // Step 21: Let hashExecResult be RegExpBuiltinExec(urlPattern’s hash component’s regular expression, hash).
    let hash_exec = exec_component_regexp(&url_pattern.hash, &hash, ec)?;
    // Step 22: If protocolExecResult, usernameExecResult, passwordExecResult, hostnameExecResult, portExecResult, pathnameExecResult, searchExecResult, or hashExecResult are null then return null.
    let (
        Some(protocol_exec),
        Some(username_exec),
        Some(password_exec),
        Some(hostname_exec),
        Some(port_exec),
        Some(pathname_exec),
        Some(search_exec),
        Some(hash_exec),
    ) = (
        protocol_exec,
        username_exec,
        password_exec,
        hostname_exec,
        port_exec,
        pathname_exec,
        search_exec,
        hash_exec,
    )
    else {
        return Ok(None);
    };
    // Step 23: Let result be a new URLPatternResult.
    // Step 24: Set result["inputs"] to inputs.
    // Step 25: Set result["protocol"] to the result of creating a component match result given urlPattern’s protocol component, protocol, and protocolExecResult.
    let protocol_result =
        create_a_component_match_result(&url_pattern.protocol, &protocol, &protocol_exec);
    // Step 26: Set result["username"] to the result of creating a component match result given urlPattern’s username component, username, and usernameExecResult.
    let username_result =
        create_a_component_match_result(&url_pattern.username, &username, &username_exec);
    // Step 27: Set result["password"] to the result of creating a component match result given urlPattern’s password component, password, and passwordExecResult.
    let password_result =
        create_a_component_match_result(&url_pattern.password, &password, &password_exec);
    // Step 28: Set result["hostname"] to the result of creating a component match result given urlPattern’s hostname component, hostname, and hostnameExecResult.
    let hostname_result =
        create_a_component_match_result(&url_pattern.hostname, &hostname, &hostname_exec);
    // Step 29: Set result["port"] to the result of creating a component match result given urlPattern’s port component, port, and portExecResult.
    let port_result = create_a_component_match_result(&url_pattern.port, &port, &port_exec);
    // Step 30: Set result["pathname"] to the result of creating a component match result given urlPattern’s pathname component, pathname, and pathnameExecResult.
    let pathname_result =
        create_a_component_match_result(&url_pattern.pathname, &pathname, &pathname_exec);
    // Step 31: Set result["search"] to the result of creating a component match result given urlPattern’s search component, search, and searchExecResult.
    let search_result = create_a_component_match_result(&url_pattern.search, &search, &search_exec);
    // Step 32: Set result["hash"] to the result of creating a component match result given urlPattern’s hash component, hash, and hashExecResult.
    let hash_result = create_a_component_match_result(&url_pattern.hash, &hash, &hash_exec);
    // Step 33: Return result.
    Ok(Some(UrlPatternResult {
        inputs,
        protocol: protocol_result,
        username: username_result,
        password: password_result,
        hostname: hostname_result,
        port: port_result,
        pathname: pathname_result,
        search: search_result,
        hash: hash_result,
    }))
}
