//! <https://urlpattern.spec.whatwg.org/>

use js_engine::gc_struct;
use js_engine::{Completion, EcmascriptHost, ExecutionContext, JsTypes};

use crate::js::Types;
use crate::url::host::host_serializer;
use crate::url::parser::{State, basic_url_parser, basic_url_parser_in_place};
use crate::url::url_record::{UrlPath, UrlRecord, default_port, is_special_scheme};

type JsObject = <Types as js_engine::JsTypes>::JsObject;

const FULL_WILDCARD_REGEXP_VALUE: &str = ".*";

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatterninit>
#[derive(Debug, Clone, Default)]
pub(crate) struct UrlPatternInit {
    pub(crate) protocol: Option<String>,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<String>,
    pub(crate) hostname: Option<String>,
    pub(crate) port: Option<String>,
    pub(crate) pathname: Option<String>,
    pub(crate) search: Option<String>,
    pub(crate) hash: Option<String>,
    pub(crate) base_url: Option<String>,
}

impl UrlPatternInit {
    fn contains_protocol(&self) -> bool {
        self.protocol.is_some()
    }

    fn contains_username(&self) -> bool {
        self.username.is_some()
    }

    fn contains_password(&self) -> bool {
        self.password.is_some()
    }

    fn contains_hostname(&self) -> bool {
        self.hostname.is_some()
    }

    fn contains_port(&self) -> bool {
        self.port.is_some()
    }

    fn contains_pathname(&self) -> bool {
        self.pathname.is_some()
    }

    fn contains_search(&self) -> bool {
        self.search.is_some()
    }

    fn contains_hash(&self) -> bool {
        self.hash.is_some()
    }
}

/// <https://urlpattern.spec.whatwg.org/#typedefdef-urlpatterninput>
#[derive(Debug, Clone)]
pub(crate) enum UrlPatternInput {
    String(String),
    Init(UrlPatternInit),
}

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatternoptions>
#[derive(Debug, Clone, Default)]
pub(crate) struct UrlPatternOptions {
    pub(crate) ignore_case: bool,
}

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatternresult>
#[derive(Debug, Clone)]
pub(crate) struct UrlPatternMatchResult {
    pub(crate) inputs: Vec<UrlPatternMatchInput>,
    pub(crate) protocol: UrlPatternComponentResult,
    pub(crate) username: UrlPatternComponentResult,
    pub(crate) password: UrlPatternComponentResult,
    pub(crate) hostname: UrlPatternComponentResult,
    pub(crate) port: UrlPatternComponentResult,
    pub(crate) pathname: UrlPatternComponentResult,
    pub(crate) search: UrlPatternComponentResult,
    pub(crate) hash: UrlPatternComponentResult,
}

/// <https://urlpattern.spec.whatwg.org/#typedefdef-urlpatterninput>
#[derive(Debug, Clone)]
pub(crate) enum UrlPatternMatchInput {
    String(String),
    Init(UrlPatternInit),
}

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatterncomponentresult>
#[derive(Debug, Clone)]
pub(crate) struct UrlPatternComponentResult {
    pub(crate) input: String,
    pub(crate) groups: Vec<(String, Option<String>)>,
}

/// <https://urlpattern.spec.whatwg.org/#url-pattern-struct>
#[derive(Debug, Clone)]
struct UrlPatternData {
    protocol: Component,
    username: Component,
    password: Component,
    hostname: Component,
    port: Component,
    pathname: Component,
    search: Component,
    hash: Component,
}

/// <https://urlpattern.spec.whatwg.org/#component>
#[derive(Debug, Clone)]
struct Component {
    /// <https://urlpattern.spec.whatwg.org/#component-pattern-string>
    pattern_string: String,
    /// <https://urlpattern.spec.whatwg.org/#component-regular-expression>
    // Note: The regular expression is stored as its source and flags and
    // constructed in the running realm when it executes, because the domain
    // struct carries no JS object besides its reflector.
    regexp_source: String,
    regexp_flags: String,
    /// <https://urlpattern.spec.whatwg.org/#component-group-name-list>
    group_name_list: Vec<String>,
    /// <https://urlpattern.spec.whatwg.org/#component-has-regexp-groups>
    has_regexp_groups: bool,
}

/// <https://urlpattern.spec.whatwg.org/#urlpattern>
#[gc_struct]
pub(crate) struct UrlPattern {
    /// The JS object implementing this interface, set by the Web IDL layer.
    pub(crate) reflector: Option<JsObject>,
    /// <https://urlpattern.spec.whatwg.org/#urlpattern-associated-url-pattern>
    #[ignore_trace]
    associated_url_pattern: UrlPatternData,
}

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatterninit>
#[derive(Debug, Clone, Default)]
struct ProcessedInit {
    protocol: Option<String>,
    username: Option<String>,
    password: Option<String>,
    hostname: Option<String>,
    port: Option<String>,
    pathname: Option<String>,
    search: Option<String>,
    hash: Option<String>,
}

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatternoptions>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessType {
    Pattern,
    Url,
}

/// <https://urlpattern.spec.whatwg.org/#urlpattern>
impl UrlPattern {
    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-urlpattern>
    pub(crate) fn constructor(
        input: UrlPatternInput,
        base_url: Option<String>,
        options: UrlPatternOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Run initialize given this, input, baseURL, and options.
        Self::initialize(input, base_url, options, ec)
    }

    /// <https://urlpattern.spec.whatwg.org/#urlpattern-initialize>
    pub(crate) fn initialize(
        input: UrlPatternInput,
        base_url: Option<String>,
        options: UrlPatternOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Set this’s associated URL pattern to the result of create given input, baseURL, and options.
        let associated_url_pattern = create(input, base_url, options, ec)?;
        Ok(Self {
            reflector: None,
            associated_url_pattern,
        })
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-protocol>
    pub(crate) fn protocol(&self) -> String {
        // The protocol getter steps are to return this’s associated URL pattern’s protocol component’s pattern string.
        self.associated_url_pattern.protocol.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-username>
    pub(crate) fn username(&self) -> String {
        // The username getter steps are to return this’s associated URL pattern’s username component’s pattern string.
        self.associated_url_pattern.username.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-password>
    pub(crate) fn password(&self) -> String {
        // The password getter steps are to return this’s associated URL pattern’s password component’s pattern string.
        self.associated_url_pattern.password.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-hostname>
    pub(crate) fn hostname(&self) -> String {
        // The hostname getter steps are to return this’s associated URL pattern’s hostname component’s pattern string.
        self.associated_url_pattern.hostname.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-port>
    pub(crate) fn port(&self) -> String {
        // The port getter steps are to return this’s associated URL pattern’s port component’s pattern string.
        self.associated_url_pattern.port.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-pathname>
    pub(crate) fn pathname(&self) -> String {
        // The pathname getter steps are to return this’s associated URL pattern’s pathname component’s pattern string.
        self.associated_url_pattern.pathname.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-search>
    pub(crate) fn search(&self) -> String {
        // The search getter steps are to return this’s associated URL pattern’s search component’s pattern string.
        self.associated_url_pattern.search.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-hash>
    pub(crate) fn hash(&self) -> String {
        // The hash getter steps are to return this’s associated URL pattern’s hash component’s pattern string.
        self.associated_url_pattern.hash.pattern_string.clone()
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-hasregexpgroups>
    pub(crate) fn has_regexp_groups(&self) -> bool {
        // Step 1: If this’s associated URL pattern’s has regexp groups, then return true.
        if has_regexp_groups(&self.associated_url_pattern) {
            return true;
        }
        // Step 2: Return false.
        false
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-test>
    pub(crate) fn test(
        &self,
        input: UrlPatternInput,
        base_url: Option<String>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<bool, Types> {
        // Step 1: Let result be the result of match given this’s associated URL pattern, input, and baseURL if given.
        let result = match_url_pattern(&self.associated_url_pattern, input, base_url, ec)?;
        // Step 2: If result is null, return false.
        let Some(_) = result else {
            return Ok(false);
        };
        // Step 3: Return true.
        Ok(true)
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-exec>
    pub(crate) fn exec(
        &self,
        input: UrlPatternInput,
        base_url: Option<String>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<UrlPatternMatchResult>, Types> {
        // Step 1: Return the result of match given this’s associated URL pattern, input, and baseURL if given.
        match_url_pattern(&self.associated_url_pattern, input, base_url, ec)
    }
}

/// <https://urlpattern.spec.whatwg.org/#url-pattern-has-regexp-groups>
fn has_regexp_groups(url_pattern: &UrlPatternData) -> bool {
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
fn create(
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
fn match_url_pattern(
    url_pattern: &UrlPatternData,
    input: UrlPatternInput,
    base_url_string: Option<String>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<UrlPatternMatchResult>, Types> {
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
    let mut inputs: Vec<UrlPatternMatchInput> = Vec::new();
    match input {
        UrlPatternInput::Init(init) => {
            // Step 12: If input is a URLPatternInit then:
            // Step 12.1: If baseURLString was given, throw a TypeError.
            if base_url_string.is_some() {
                return Err(ec.new_type_error(
                    "base URL argument cannot be given with a URLPatternInit input",
                ));
            }
            // Step 11: Otherwise, append input to inputs.
            inputs.push(UrlPatternMatchInput::Init(init.clone()));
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
        }
        UrlPatternInput::String(input_string) => {
            // Step 11: Otherwise, append input to inputs.
            inputs.push(UrlPatternMatchInput::String(input_string.clone()));
            // Step 13: Otherwise:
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
                inputs.push(UrlPatternMatchInput::String(base_url_string));
                base_url = Some(parsed_base);
            }
            // Step 13.2.3: Set url to the result of running the basic URL parser on input with baseURL.
            let Some(url) = basic_url_parser(&input_string, base_url.as_ref(), None, None, None)
            else {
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
    Ok(Some(UrlPatternMatchResult {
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

/// <https://urlpattern.spec.whatwg.org/#compile-a-component>
fn compile_a_component(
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
    create_js_regexp(&regular_expression_string, &flags, ec)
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
fn create_a_component_match_result(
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
fn create_a_dummy_url() -> UrlRecord {
    // Step 1: Let dummyInput be "https://dummy.invalid/".
    // Step 2: Return the result of running the basic URL parser on dummyInput.
    basic_url_parser("https://dummy.invalid/", None, None, None, None).expect("dummy URL is valid")
}

/// <https://urlpattern.spec.whatwg.org/#protocol-component-matches-a-special-scheme>
fn protocol_component_matches_a_special_scheme(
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
fn hostname_pattern_is_an_ipv6_address(input: &str) -> bool {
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

fn default_options() -> Options {
    Options {
        delimiter_code_point: String::new(),
        prefix_code_point: String::new(),
        ignore_case: false,
    }
}

fn hostname_options() -> Options {
    Options {
        delimiter_code_point: ".".to_string(),
        prefix_code_point: String::new(),
        ignore_case: false,
    }
}

fn pathname_options() -> Options {
    Options {
        delimiter_code_point: "/".to_string(),
        prefix_code_point: "/".to_string(),
        ignore_case: false,
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Constructor string parsing
// ────────────────────────────────────────────────────────────────────────────

/// <https://urlpattern.spec.whatwg.org/#constructor-string-parser>
struct ConstructorStringParser {
    input: Vec<char>,
    token_list: Vec<Token>,
    result: UrlPatternInit,
    component_start: usize,
    token_index: usize,
    token_increment: isize,
    group_depth: usize,
    hostname_ipv6_bracket_depth: usize,
    protocol_matches_a_special_scheme_flag: bool,
    state: ConstructorStringParserState,
}

/// <https://urlpattern.spec.whatwg.org/#constructor-string-parser-state>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConstructorStringParserState {
    Init,
    Protocol,
    Authority,
    Username,
    Password,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
    Done,
}

impl ConstructorStringParserState {
    fn result_field_mut(self, result: &mut UrlPatternInit) -> Option<&mut Option<String>> {
        match self {
            Self::Protocol => Some(&mut result.protocol),
            Self::Username => Some(&mut result.username),
            Self::Password => Some(&mut result.password),
            Self::Hostname => Some(&mut result.hostname),
            Self::Port => Some(&mut result.port),
            Self::Pathname => Some(&mut result.pathname),
            Self::Search => Some(&mut result.search),
            Self::Hash => Some(&mut result.hash),
            Self::Init | Self::Authority | Self::Done => None,
        }
    }
}

/// <https://urlpattern.spec.whatwg.org/#parse-a-constructor-string>
fn parse_a_constructor_string(
    input: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<UrlPatternInit, Types> {
    // Step 1: Let parser be a new constructor string parser whose input is input and token list is the result of running tokenize given input and "lenient".
    let input_chars: Vec<char> = input.chars().collect();
    let token_list = tokenize(&input_chars, TokenizePolicy::Lenient, ec)?;
    let mut parser = ConstructorStringParser {
        input: input_chars,
        token_list,
        result: UrlPatternInit::default(),
        component_start: 0,
        token_index: 0,
        token_increment: 1,
        group_depth: 0,
        hostname_ipv6_bracket_depth: 0,
        protocol_matches_a_special_scheme_flag: false,
        state: ConstructorStringParserState::Init,
    };
    // Step 2: While parser’s token index is less than parser’s token list size:
    while parser.token_index < parser.token_list.len() {
        // Step 2.1: Set parser’s token increment to 1.
        parser.token_increment = 1;
        // Step 2.2: If parser’s token list[parser’s token index]'s type is "end" then:
        if parser.token_list[parser.token_index].type_ == TokenType::End {
            // Step 2.2.1: If parser’s state is "init":
            if parser.state == ConstructorStringParserState::Init {
                // Step 2.2.1.1: Run rewind given parser.
                rewind(&mut parser);
                // Step 2.2.1.2: If the result of running is a hash prefix given parser is true, then run change state given parser, "hash" and 1.
                if is_a_hash_prefix(&parser) {
                    change_state(&mut parser, ConstructorStringParserState::Hash, 1);
                } else if is_a_search_prefix(&parser) {
                    // Step 2.2.1.3: Otherwise if the result of running is a search prefix given parser is true:
                    // Step 2.2.1.3.1: Run change state given parser, "search" and 1.
                    change_state(&mut parser, ConstructorStringParserState::Search, 1);
                } else {
                    // Step 2.2.1.4: Otherwise:
                    // Step 2.2.1.4.1: Run change state given parser, "pathname" and 0.
                    change_state(&mut parser, ConstructorStringParserState::Pathname, 0);
                }
                // Step 2.2.1.5: Increment parser’s token index by parser’s token increment.
                parser.token_index = add_signed(parser.token_index, parser.token_increment);
                // Step 2.2.1.6: Continue.
                continue;
            }
            // Step 2.2.2: If parser’s state is "authority":
            if parser.state == ConstructorStringParserState::Authority {
                // Step 2.2.2.1: Run rewind and set state given parser, and "hostname".
                rewind_and_set_state(&mut parser, ConstructorStringParserState::Hostname);
                // Step 2.2.2.2: Increment parser’s token index by parser’s token increment.
                parser.token_index = add_signed(parser.token_index, parser.token_increment);
                // Step 2.2.2.3: Continue.
                continue;
            }
            // Step 2.2.3: Run change state given parser, "done" and 0.
            change_state(&mut parser, ConstructorStringParserState::Done, 0);
            // Step 2.2.4: Break.
            break;
        }
        // Step 2.3: If the result of running is a group open given parser is true:
        if is_a_group_open(&parser) {
            // Step 2.3.1: Increment parser’s group depth by 1.
            parser.group_depth += 1;
            // Step 2.3.2: Increment parser’s token index by parser’s token increment.
            parser.token_index = add_signed(parser.token_index, parser.token_increment);
            // Step 2.3.3: Continue.
            continue;
        }
        // Step 2.4: If parser’s group depth is greater than 0:
        if parser.group_depth > 0 {
            // Step 2.4.1: If the result of running is a group close given parser is true, then decrement parser’s group depth by 1.
            if is_a_group_close(&parser) {
                parser.group_depth -= 1;
            } else {
                // Step 2.4.2: Otherwise:
                // Step 2.4.2.1: Increment parser’s token index by parser’s token increment.
                parser.token_index = add_signed(parser.token_index, parser.token_increment);
                // Step 2.4.2.2: Continue.
                continue;
            }
        }
        // Step 2.5: Switch on parser’s state and run the associated steps:
        match parser.state {
            ConstructorStringParserState::Init => {
                // Step 2.5.1: If the result of running is a protocol suffix given parser is true:
                if is_a_protocol_suffix(&parser) {
                    // Step 2.5.1.1: Run rewind and set state given parser and "protocol".
                    rewind_and_set_state(&mut parser, ConstructorStringParserState::Protocol);
                }
            }
            ConstructorStringParserState::Protocol => {
                // Step 2.5.2: If the result of running is a protocol suffix given parser is true:
                if is_a_protocol_suffix(&parser) {
                    // Step 2.5.2.1: Run compute protocol matches a special scheme flag given parser.
                    compute_protocol_matches_a_special_scheme_flag(&mut parser, ec)?;
                    // Step 2.5.2.2: Let next state be "pathname".
                    let mut next_state = ConstructorStringParserState::Pathname;
                    // Step 2.5.2.3: Let skip be 1.
                    let mut skip = 1;
                    // Step 2.5.2.4: If the result of running next is authority slashes given parser is true:
                    if next_is_authority_slashes(&parser) {
                        // Step 2.5.2.4.1: Set next state to "authority".
                        next_state = ConstructorStringParserState::Authority;
                        // Step 2.5.2.4.2: Set skip to 3.
                        skip = 3;
                    } else if parser.protocol_matches_a_special_scheme_flag {
                        // Step 2.5.2.5: Otherwise if parser’s protocol matches a special scheme flag is true, then set next state to "authority".
                        next_state = ConstructorStringParserState::Authority;
                    }
                    // Step 2.5.2.6: Run change state given parser, next state, and skip.
                    change_state(&mut parser, next_state, skip);
                }
            }
            ConstructorStringParserState::Authority => {
                // Step 2.5.3: If the result of running is an identity terminator given parser is true, then run rewind and set state given parser and "username".
                if is_an_identity_terminator(&parser) {
                    rewind_and_set_state(&mut parser, ConstructorStringParserState::Username);
                } else if is_a_pathname_start(&parser)
                    || is_a_search_prefix(&parser)
                    || is_a_hash_prefix(&parser)
                {
                    // Step 2.5.4: Otherwise if any of the following are true:
                    //           the result of running is a pathname start given parser;
                    //           the result of running is a search prefix given parser; or
                    //           the result of running is a hash prefix given parser,
                    //           then run rewind and set state given parser and "hostname".
                    rewind_and_set_state(&mut parser, ConstructorStringParserState::Hostname);
                }
            }
            ConstructorStringParserState::Username => {
                // Step 2.5.5: If the result of running is a password prefix given parser is true, then run change state given parser, "password", and 1.
                if is_a_password_prefix(&parser) {
                    change_state(&mut parser, ConstructorStringParserState::Password, 1);
                } else if is_an_identity_terminator(&parser) {
                    // Step 2.5.6: Otherwise if the result of running is an identity terminator given parser is true, then run change state given parser, "hostname", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Hostname, 1);
                }
            }
            ConstructorStringParserState::Password => {
                // Step 2.5.7: If the result of running is an identity terminator given parser is true, then run change state given parser, "hostname", and 1.
                if is_an_identity_terminator(&parser) {
                    change_state(&mut parser, ConstructorStringParserState::Hostname, 1);
                }
            }
            ConstructorStringParserState::Hostname => {
                // Step 2.5.8: If the result of running is an IPv6 open given parser is true, then increment parser’s hostname IPv6 bracket depth by 1.
                if is_an_ipv6_open(&parser) {
                    parser.hostname_ipv6_bracket_depth += 1;
                } else if is_an_ipv6_close(&parser) {
                    // Step 2.5.9: Otherwise if the result of running is an IPv6 close given parser is true, then decrement parser’s hostname IPv6 bracket depth by 1.
                    parser.hostname_ipv6_bracket_depth =
                        parser.hostname_ipv6_bracket_depth.saturating_sub(1);
                } else if is_a_port_prefix(&parser) && parser.hostname_ipv6_bracket_depth == 0 {
                    // Step 2.5.10: Otherwise if the result of running is a port prefix given parser is true and parser’s hostname IPv6 bracket depth is zero, then run change state given parser, "port", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Port, 1);
                } else if is_a_pathname_start(&parser) {
                    // Step 2.5.11: Otherwise if the result of running is a pathname start given parser is true, then run change state given parser, "pathname", and 0.
                    change_state(&mut parser, ConstructorStringParserState::Pathname, 0);
                } else if is_a_search_prefix(&parser) {
                    // Step 2.5.12: Otherwise if the result of running is a search prefix given parser is true, then run change state given parser, "search", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Search, 1);
                } else if is_a_hash_prefix(&parser) {
                    // Step 2.5.13: Otherwise if the result of running is a hash prefix given parser is true, then run change state given parser, "hash", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Hash, 1);
                }
            }
            ConstructorStringParserState::Port => {
                // Step 2.5.14: If the result of running is a pathname start given parser is true, then run change state given parser, "pathname", and 0.
                if is_a_pathname_start(&parser) {
                    change_state(&mut parser, ConstructorStringParserState::Pathname, 0);
                } else if is_a_search_prefix(&parser) {
                    // Step 2.5.15: Otherwise if the result of running is a search prefix given parser is true, then run change state given parser, "search", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Search, 1);
                } else if is_a_hash_prefix(&parser) {
                    // Step 2.5.16: Otherwise if the result of running is a hash prefix given parser is true, then run change state given parser, "hash", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Hash, 1);
                }
            }
            ConstructorStringParserState::Pathname => {
                // Step 2.5.17: If the result of running is a search prefix given parser is true, then run change state given parser, "search", and 1.
                if is_a_search_prefix(&parser) {
                    change_state(&mut parser, ConstructorStringParserState::Search, 1);
                } else if is_a_hash_prefix(&parser) {
                    // Step 2.5.18: Otherwise if the result of running is a hash prefix given parser is true, then run change state given parser, "hash", and 1.
                    change_state(&mut parser, ConstructorStringParserState::Hash, 1);
                }
            }
            ConstructorStringParserState::Search => {
                // Step 2.5.19: If the result of running is a hash prefix given parser is true, then run change state given parser, "hash", and 1.
                if is_a_hash_prefix(&parser) {
                    change_state(&mut parser, ConstructorStringParserState::Hash, 1);
                }
            }
            ConstructorStringParserState::Hash => {
                // Step 2.5.20: Do nothing.
            }
            ConstructorStringParserState::Done => {
                // Step 2.5.21: Assert: This step is never reached.
                unreachable!("done state exits the parse loop");
            }
        }
        // Step 2.6: Increment parser’s token index by parser’s token increment.
        parser.token_index = add_signed(parser.token_index, parser.token_increment);
    }
    // Step 3: If parser’s result contains "hostname" and not "port", then set parser’s result["port"] to the empty string.
    if parser.result.contains_hostname() && !parser.result.contains_port() {
        parser.result.port = Some(String::new());
    }
    // Step 4: Return parser’s result.
    Ok(parser.result)
}

fn add_signed(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value + delta as usize
    } else {
        value.saturating_sub(delta.unsigned_abs())
    }
}

/// <https://urlpattern.spec.whatwg.org/#change-state>
fn change_state(
    parser: &mut ConstructorStringParser,
    new_state: ConstructorStringParserState,
    skip: usize,
) {
    // Step 1: If parser’s state is not "init", not "authority", and not "done", then set parser’s result[parser’s state] to the result of running make a component string given parser.
    if !matches!(
        parser.state,
        ConstructorStringParserState::Init
            | ConstructorStringParserState::Authority
            | ConstructorStringParserState::Done
    ) {
        let component_string = make_a_component_string(parser);
        if let Some(field) = parser.state.result_field_mut(&mut parser.result) {
            *field = Some(component_string);
        }
    }
    // Step 2: If parser’s state is not "init" and new state is not "done", then:
    if parser.state != ConstructorStringParserState::Init
        && new_state != ConstructorStringParserState::Done
    {
        // Step 2.1: If parser’s state is "protocol", "authority", "username", or "password"; new state is "port", "pathname", "search", or "hash"; and parser’s result["hostname"] does not exist, then set parser’s result["hostname"] to the empty string.
        if matches!(
            parser.state,
            ConstructorStringParserState::Protocol
                | ConstructorStringParserState::Authority
                | ConstructorStringParserState::Username
                | ConstructorStringParserState::Password
        ) && matches!(
            new_state,
            ConstructorStringParserState::Port
                | ConstructorStringParserState::Pathname
                | ConstructorStringParserState::Search
                | ConstructorStringParserState::Hash
        ) && !parser.result.contains_hostname()
        {
            parser.result.hostname = Some(String::new());
        }
        // Step 2.2: If parser’s state is "protocol", "authority", "username", "password", "hostname", or "port"; new state is "search" or "hash"; and parser’s result["pathname"] does not exist, then:
        if matches!(
            parser.state,
            ConstructorStringParserState::Protocol
                | ConstructorStringParserState::Authority
                | ConstructorStringParserState::Username
                | ConstructorStringParserState::Password
                | ConstructorStringParserState::Hostname
                | ConstructorStringParserState::Port
        ) && matches!(
            new_state,
            ConstructorStringParserState::Search | ConstructorStringParserState::Hash
        ) && !parser.result.contains_pathname()
        {
            // Step 2.2.1: If parser’s protocol matches a special scheme flag is true, then set parser’s result["pathname"] to "/".
            if parser.protocol_matches_a_special_scheme_flag {
                parser.result.pathname = Some("/".to_string());
            } else {
                // Step 2.2.2: Otherwise, set parser’s result["pathname"] to the empty string.
                parser.result.pathname = Some(String::new());
            }
        }
        // Step 2.3: If parser’s state is "protocol", "authority", "username", "password", "hostname", "port", or "pathname"; new state is "hash"; and parser’s result["search"] does not exist, then set parser’s result["search"] to the empty string.
        if matches!(
            parser.state,
            ConstructorStringParserState::Protocol
                | ConstructorStringParserState::Authority
                | ConstructorStringParserState::Username
                | ConstructorStringParserState::Password
                | ConstructorStringParserState::Hostname
                | ConstructorStringParserState::Port
                | ConstructorStringParserState::Pathname
        ) && new_state == ConstructorStringParserState::Hash
            && !parser.result.contains_search()
        {
            parser.result.search = Some(String::new());
        }
    }
    // Step 3: Set parser’s state to new state.
    parser.state = new_state;
    // Step 4: Increment parser’s token index by skip.
    parser.token_index += skip;
    // Step 5: Set parser’s component start to parser’s token index.
    parser.component_start = parser.token_index;
    // Step 6: Set parser’s token increment to 0.
    parser.token_increment = 0;
}

/// <https://urlpattern.spec.whatwg.org/#rewind>
fn rewind(parser: &mut ConstructorStringParser) {
    // Step 1: Set parser’s token index to parser’s component start.
    parser.token_index = parser.component_start;
    // Step 2: Set parser’s token increment to 0.
    parser.token_increment = 0;
}

/// <https://urlpattern.spec.whatwg.org/#rewind-and-set-state>
fn rewind_and_set_state(parser: &mut ConstructorStringParser, state: ConstructorStringParserState) {
    // Step 1: Run rewind given parser.
    rewind(parser);
    // Step 2: Set parser’s state to state.
    parser.state = state;
}

/// <https://urlpattern.spec.whatwg.org/#get-a-safe-token>
fn get_a_safe_token(parser: &ConstructorStringParser, index: usize) -> &Token {
    // Step 1: If index is less than parser’s token list’s size, then return parser’s token list[index].
    if index < parser.token_list.len() {
        return &parser.token_list[index];
    }
    // Step 2: Assert: parser’s token list’s size is greater than or equal to 1.
    assert!(!parser.token_list.is_empty(), "token list has an end token");
    // Step 3: Let last index be parser’s token list’s size − 1.
    let last_index = parser.token_list.len() - 1;
    // Step 4: Let token be parser’s token list[last index].
    let token = &parser.token_list[last_index];
    // Step 5: Assert: token’s type is "end".
    assert!(
        token.type_ == TokenType::End,
        "last token in token list is the end token"
    );
    // Step 6: Return token.
    token
}

/// <https://urlpattern.spec.whatwg.org/#is-a-non-special-pattern-char>
fn is_a_non_special_pattern_char(
    parser: &ConstructorStringParser,
    index: usize,
    value: &str,
) -> bool {
    // Step 1: Let token be the result of running get a safe token given parser and index.
    let token = get_a_safe_token(parser, index);
    // Step 2: If token’s value is not value, then return false.
    if token.value != value {
        return false;
    }
    // Step 3: If any of the following are true:
    //     token’s type is "char";
    //     token’s type is "escaped-char"; or
    //     token’s type is "invalid-char",
    //     then return true.
    if matches!(
        token.type_,
        TokenType::Char | TokenType::EscapedChar | TokenType::InvalidChar
    ) {
        return true;
    }
    // Step 4: Return false.
    false
}

fn is_a_protocol_suffix(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, ":")
}

fn next_is_authority_slashes(parser: &ConstructorStringParser) -> bool {
    // Step 1: If the result of running is a non-special pattern char given parser, parser’s token index + 1, and "/" is false, then return false.
    if !is_a_non_special_pattern_char(parser, parser.token_index + 1, "/") {
        return false;
    }
    // Step 2: If the result of running is a non-special pattern char given parser, parser’s token index + 2, and "/" is false, then return false.
    if !is_a_non_special_pattern_char(parser, parser.token_index + 2, "/") {
        return false;
    }
    // Step 3: Return true.
    true
}

fn is_an_identity_terminator(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, "@")
}

fn is_a_password_prefix(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, ":")
}

fn is_a_port_prefix(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, ":")
}

fn is_a_pathname_start(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, "/")
}

/// <https://urlpattern.spec.whatwg.org/#is-a-search-prefix>
fn is_a_search_prefix(parser: &ConstructorStringParser) -> bool {
    // Step 1: If result of running is a non-special pattern char given parser, parser’s token index and "?" is true, then return true.
    if is_a_non_special_pattern_char(parser, parser.token_index, "?") {
        return true;
    }
    // Step 2: If parser’s token list[parser’s token index]'s value is not "?", then return false.
    if parser.token_list[parser.token_index].value != "?" {
        return false;
    }
    // Step 3: Let previous index be parser’s token index − 1.
    if parser.token_index == 0 {
        // Step 4: If previous index is less than 0, then return true.
        return true;
    }
    let previous_index = parser.token_index - 1;
    // Step 5: Let previous token be the result of running get a safe token given parser and previous index.
    let previous_token = get_a_safe_token(parser, previous_index);
    // Step 6: If any of the following are true, then return false:
    //     previous token’s type is "name".
    //     previous token’s type is "regexp".
    //     previous token’s type is "close".
    //     previous token’s type is "asterisk".
    if matches!(
        previous_token.type_,
        TokenType::Name | TokenType::Regexp | TokenType::Close | TokenType::Asterisk
    ) {
        return false;
    }
    // Step 7: Return true.
    true
}

fn is_a_hash_prefix(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, "#")
}

fn is_a_group_open(parser: &ConstructorStringParser) -> bool {
    // Step 1: If parser’s token list[parser’s token index]'s type is "open", then return true.
    if parser.token_list[parser.token_index].type_ == TokenType::Open {
        return true;
    }
    // Step 2: Otherwise return false.
    false
}

fn is_a_group_close(parser: &ConstructorStringParser) -> bool {
    // Step 1: If parser’s token list[parser’s token index]'s type is "close", then return true.
    if parser.token_list[parser.token_index].type_ == TokenType::Close {
        return true;
    }
    // Step 2: Otherwise return false.
    false
}

fn is_an_ipv6_open(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, "[")
}

fn is_an_ipv6_close(parser: &ConstructorStringParser) -> bool {
    is_a_non_special_pattern_char(parser, parser.token_index, "]")
}

/// <https://urlpattern.spec.whatwg.org/#make-a-component-string>
fn make_a_component_string(parser: &ConstructorStringParser) -> String {
    // Step 1: Assert: parser’s token index is less than parser’s token list’s size.
    assert!(
        parser.token_index < parser.token_list.len(),
        "token index is within token list"
    );
    // Step 2: Let token be parser’s token list[parser’s token index].
    let token = &parser.token_list[parser.token_index];
    // Step 3: Let component start token be the result of running get a safe token given parser and parser’s component start.
    let component_start_token = get_a_safe_token(parser, parser.component_start);
    // Step 4: Let component start input index be component start token’s index.
    let start = component_start_token.index;
    // Step 5: Let end index be token’s index.
    let end = token.index;
    // Step 6: Return the code point substring from component start input index to end index within parser’s input.
    parser.input[start..end].iter().collect()
}

/// <https://urlpattern.spec.whatwg.org/#compute-protocol-matches-a-special-scheme-flag>
fn compute_protocol_matches_a_special_scheme_flag(
    parser: &mut ConstructorStringParser,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let protocol string be the result of running make a component string given parser.
    let protocol_string = make_a_component_string(parser);
    // Step 2: Let protocol component be the result of compiling a component given protocol string, canonicalize a protocol, and default options.
    let protocol_component = compile_a_component(
        &protocol_string,
        EncodingCallback::Protocol,
        &default_options(),
        ec,
    )?;
    // Step 3: If the result of running protocol component matches a special scheme given protocol component is true, then set parser’s protocol matches a special scheme flag to true.
    if protocol_component_matches_a_special_scheme(&protocol_component, ec)? {
        parser.protocol_matches_a_special_scheme_flag = true;
    }
    Ok(())
}

// ────────────────────────────────────────────────────────────────────────────
// Pattern strings
// ────────────────────────────────────────────────────────────────────────────

/// <https://urlpattern.spec.whatwg.org/#token-type>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenType {
    Open,
    Close,
    Regexp,
    Name,
    Char,
    EscapedChar,
    OtherModifier,
    Asterisk,
    End,
    InvalidChar,
}

/// <https://urlpattern.spec.whatwg.org/#token>
#[derive(Debug, Clone)]
struct Token {
    type_: TokenType,
    index: usize,
    value: String,
}

/// <https://urlpattern.spec.whatwg.org/#tokenize-policy>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenizePolicy {
    Strict,
    Lenient,
}

/// <https://urlpattern.spec.whatwg.org/#tokenizer>
struct Tokenizer {
    input: Vec<char>,
    policy: TokenizePolicy,
    token_list: Vec<Token>,
    index: usize,
    next_index: usize,
    code_point: Option<char>,
}

/// <https://urlpattern.spec.whatwg.org/#tokenize>
fn tokenize(
    input: &[char],
    policy: TokenizePolicy,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<Token>, Types> {
    // Step 1: Let tokenizer be a new tokenizer.
    let mut tokenizer = Tokenizer {
        input: input.to_vec(),
        policy,
        token_list: Vec::new(),
        index: 0,
        next_index: 0,
        code_point: None,
    };
    // Step 2: Set tokenizer’s input to input.
    // Step 3: Set tokenizer’s policy to policy.
    // Step 4: While tokenizer’s index is less than tokenizer’s input’s code point length:
    while tokenizer.index < tokenizer.input.len() {
        // Step 4.1: Run seek and get the next code point given tokenizer and tokenizer’s index.
        let current_index = tokenizer.index;
        seek_and_get_the_next_code_point(&mut tokenizer, current_index);
        match tokenizer.code_point {
            Some('*') => {
                // Step 4.2: If tokenizer’s code point is U+002A (*):
                // Step 4.2.1: Run add a token with default position and length given tokenizer and "asterisk".
                add_a_token_with_default_position_and_length(&mut tokenizer, TokenType::Asterisk);
                // Step 4.2.2: Continue.
                continue;
            }
            Some('+') | Some('?') => {
                // Step 4.3: If tokenizer’s code point is U+002B (+) or U+003F (?):
                // Step 4.3.1: Run add a token with default position and length given tokenizer and "other-modifier".
                add_a_token_with_default_position_and_length(
                    &mut tokenizer,
                    TokenType::OtherModifier,
                );
                // Step 4.3.2: Continue.
                continue;
            }
            Some('\\') => {
                // Step 4.4: If tokenizer’s code point is U+005C (\):
                if tokenizer.index == tokenizer.input.len() - 1 {
                    // Step 4.4.1: If tokenizer’s index is equal to tokenizer’s input’s code point length − 1:
                    // Step 4.4.1.1: Run process a tokenizing error given tokenizer, tokenizer’s next index, and tokenizer’s index.
                    let next_index = tokenizer.next_index;
                    let index = tokenizer.index;
                    process_a_tokenizing_error(&mut tokenizer, next_index, index, ec)?;
                    // Step 4.4.1.2: Continue.
                    continue;
                }
                // Step 4.4.2: Let escaped index be tokenizer’s next index.
                let escaped_index = tokenizer.next_index;
                // Step 4.4.3: Run get the next code point given tokenizer.
                get_the_next_code_point(&mut tokenizer);
                // Step 4.4.4: Run add a token with default length given tokenizer, "escaped-char", tokenizer’s next index, and escaped index.
                let next_index = tokenizer.next_index;
                add_a_token_with_default_length(
                    &mut tokenizer,
                    TokenType::EscapedChar,
                    next_index,
                    escaped_index,
                );
                // Step 4.4.5: Continue.
                continue;
            }
            Some('{') => {
                // Step 4.5: If tokenizer’s code point is U+007B ({):
                // Step 4.5.1: Run add a token with default position and length given tokenizer and "open".
                add_a_token_with_default_position_and_length(&mut tokenizer, TokenType::Open);
                // Step 4.5.2: Continue.
                continue;
            }
            Some('}') => {
                // Step 4.6: If tokenizer’s code point is U+007D (}):
                // Step 4.6.1: Run add a token with default position and length given tokenizer and "close".
                add_a_token_with_default_position_and_length(&mut tokenizer, TokenType::Close);
                // Step 4.6.2: Continue.
                continue;
            }
            Some(':') => {
                // Step 4.7: If tokenizer’s code point is U+003A (:):
                // Step 4.7.1: Let name position be tokenizer’s next index.
                let mut name_position = tokenizer.next_index;
                // Step 4.7.2: Let name start be name position.
                let name_start = name_position;
                // Step 4.7.3: While name position is less than tokenizer’s input’s code point length:
                while name_position < tokenizer.input.len() {
                    // Step 4.7.3.1: Run seek and get the next code point given tokenizer and name position.
                    seek_and_get_the_next_code_point(&mut tokenizer, name_position);
                    // Step 4.7.3.2: Let first code point be true if name position equals name start and false otherwise.
                    let first_code_point = name_position == name_start;
                    // Step 4.7.3.3: Let valid code point be the result of running is a valid name code point given tokenizer’s code point and first code point.
                    let valid_code_point = is_a_valid_name_code_point(
                        tokenizer.code_point.expect("code point is set"),
                        first_code_point,
                    );
                    // Step 4.7.3.4: If valid code point is false break.
                    if !valid_code_point {
                        break;
                    }
                    // Step 4.7.3.5: Set name position to tokenizer’s next index.
                    name_position = tokenizer.next_index;
                }
                // Step 4.7.4: If name position is less than or equal to name start:
                if name_position <= name_start {
                    // Step 4.7.4.1: Run process a tokenizing error given tokenizer, name start, and tokenizer’s index.
                    let index = tokenizer.index;
                    process_a_tokenizing_error(&mut tokenizer, name_start, index, ec)?;
                    // Step 4.7.4.2: Continue.
                    continue;
                }
                // Step 4.7.5: Run add a token with default length given tokenizer, "name", name position, and name start.
                add_a_token_with_default_length(
                    &mut tokenizer,
                    TokenType::Name,
                    name_position,
                    name_start,
                );
                // Step 4.7.6: Continue.
                continue;
            }
            Some('(') => {
                // Step 4.8: If tokenizer’s code point is U+0028 (():
                // Step 4.8.1: Let depth be 1.
                let mut depth = 1usize;
                // Step 4.8.2: Let regexp position be tokenizer’s next index.
                let mut regexp_position = tokenizer.next_index;
                // Step 4.8.3: Let regexp start be regexp position.
                let regexp_start = regexp_position;
                // Step 4.8.4: Let error be false.
                let mut error = false;
                // Step 4.8.5: While regexp position is less than tokenizer’s input’s code point length:
                while regexp_position < tokenizer.input.len() {
                    // Step 4.8.5.1: Run seek and get the next code point given tokenizer and regexp position.
                    seek_and_get_the_next_code_point(&mut tokenizer, regexp_position);
                    let code_point = tokenizer.code_point.expect("code point is set");
                    // Step 4.8.5.2: If tokenizer’s code point is not an ASCII code point:
                    if !code_point.is_ascii() {
                        // Step 4.8.5.2.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                        let index = tokenizer.index;
                        process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                        // Step 4.8.5.2.2: Set error to true.
                        error = true;
                        // Step 4.8.5.2.3: Break.
                        break;
                    }
                    // Step 4.8.5.3: If regexp position equals regexp start and tokenizer’s code point is U+003F (?):
                    if regexp_position == regexp_start && code_point == '?' {
                        // Step 4.8.5.3.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                        let index = tokenizer.index;
                        process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                        // Step 4.8.5.3.2: Set error to true.
                        error = true;
                        // Step 4.8.5.3.3: Break.
                        break;
                    }
                    // Step 4.8.5.4: If tokenizer’s code point is U+005C (\):
                    if code_point == '\\' {
                        // Step 4.8.5.4.1: If regexp position equals tokenizer’s input’s code point length − 1:
                        if regexp_position == tokenizer.input.len() - 1 {
                            // Step 4.8.5.4.1.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                            let index = tokenizer.index;
                            process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                            // Step 4.8.5.4.1.2: Set error to true.
                            error = true;
                            // Step 4.8.5.4.1.3: Break
                            break;
                        }
                        // Step 4.8.5.4.2: Run get the next code point given tokenizer.
                        get_the_next_code_point(&mut tokenizer);
                        let escaped = tokenizer.code_point.expect("code point is set");
                        // Step 4.8.5.4.3: If tokenizer’s code point is not an ASCII code point:
                        if !escaped.is_ascii() {
                            // Step 4.8.5.4.3.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                            let index = tokenizer.index;
                            process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                            // Step 4.8.5.4.3.2: Set error to true.
                            error = true;
                            // Step 4.8.5.4.3.3: Break.
                            break;
                        }
                        // Step 4.8.5.4.4: Set regexp position to tokenizer’s next index.
                        regexp_position = tokenizer.next_index;
                        // Step 4.8.5.4.5: Continue.
                        continue;
                    }
                    // Step 4.8.5.5: If tokenizer’s code point is U+0029 ()):
                    if code_point == ')' {
                        // Step 4.8.5.5.1: Decrement depth by 1.
                        depth = depth.saturating_sub(1);
                        // Step 4.8.5.5.2: If depth is 0:
                        if depth == 0 {
                            // Step 4.8.5.5.2.1: Set regexp position to tokenizer’s next index.
                            regexp_position = tokenizer.next_index;
                            // Step 4.8.5.5.2.2: Break.
                            break;
                        }
                    } else if code_point == '(' {
                        // Step 4.8.5.6: Otherwise if tokenizer’s code point is U+0028 (():
                        // Step 4.8.5.6.1: Increment depth by 1.
                        depth += 1;
                        // Step 4.8.5.6.2: If regexp position equals tokenizer’s input’s code point length − 1:
                        if regexp_position == tokenizer.input.len() - 1 {
                            // Step 4.8.5.6.2.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                            let index = tokenizer.index;
                            process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                            // Step 4.8.5.6.2.2: Set error to true.
                            error = true;
                            // Step 4.8.5.6.2.3: Break
                            break;
                        }
                        // Step 4.8.5.6.3: Let temporary position be tokenizer’s next index.
                        let temporary_position = tokenizer.next_index;
                        // Step 4.8.5.6.4: Run get the next code point given tokenizer.
                        get_the_next_code_point(&mut tokenizer);
                        // Step 4.8.5.6.5: If tokenizer’s code point is not U+003F (?):
                        if tokenizer.code_point != Some('?') {
                            // Step 4.8.5.6.5.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                            let index = tokenizer.index;
                            process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                            // Step 4.8.5.6.5.2: Set error to true.
                            error = true;
                            // Step 4.8.5.6.5.3: Break.
                            break;
                        }
                        // Step 4.8.5.6.6: Set tokenizer’s next index to temporary position.
                        tokenizer.next_index = temporary_position;
                    }
                    // Step 4.8.5.7: Set regexp position to tokenizer’s next index.
                    regexp_position = tokenizer.next_index;
                }
                // Step 4.8.6: If error is true continue.
                if error {
                    continue;
                }
                // Step 4.8.7: If depth is not zero:
                if depth != 0 {
                    // Step 4.8.7.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                    let index = tokenizer.index;
                    process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                    // Step 4.8.7.2: Continue.
                    continue;
                }
                // Step 4.8.8: Let regexp length be regexp position − regexp start − 1.
                let regexp_length = regexp_position - regexp_start - 1;
                // Step 4.8.9: If regexp length is zero:
                if regexp_length == 0 {
                    // Step 4.8.9.1: Run process a tokenizing error given tokenizer, regexp start, and tokenizer’s index.
                    let index = tokenizer.index;
                    process_a_tokenizing_error(&mut tokenizer, regexp_start, index, ec)?;
                    // Step 4.8.9.2: Continue.
                    continue;
                }
                // Step 4.8.10: Run add a token given tokenizer, "regexp", regexp position, regexp start, and regexp length.
                add_a_token(
                    &mut tokenizer,
                    TokenType::Regexp,
                    regexp_position,
                    regexp_start,
                    regexp_length,
                );
                // Step 4.8.11: Continue.
                continue;
            }
            _ => {
                // Step 4.9: Run add a token with default position and length given tokenizer and "char".
                add_a_token_with_default_position_and_length(&mut tokenizer, TokenType::Char);
            }
        }
    }
    // Step 5: Run add a token with default length given tokenizer, "end", tokenizer’s index, and tokenizer’s index.
    let end_index = tokenizer.index;
    add_a_token_with_default_length(&mut tokenizer, TokenType::End, end_index, end_index);
    // Step 6: Return tokenizer’s token list.
    Ok(tokenizer.token_list)
}

/// <https://urlpattern.spec.whatwg.org/#get-the-next-code-point>
fn get_the_next_code_point(tokenizer: &mut Tokenizer) {
    // Step 1: Set tokenizer’s code point to the Unicode code point in tokenizer’s input at the position indicated by tokenizer’s next index.
    tokenizer.code_point = tokenizer.input.get(tokenizer.next_index).copied();
    // Step 2: Increment tokenizer’s next index by 1.
    tokenizer.next_index += 1;
}

/// <https://urlpattern.spec.whatwg.org/#seek-and-get-the-next-code-point>
fn seek_and_get_the_next_code_point(tokenizer: &mut Tokenizer, index: usize) {
    // Step 1: Set tokenizer’s next index to index.
    tokenizer.next_index = index;
    // Step 2: Run get the next code point given tokenizer.
    get_the_next_code_point(tokenizer);
}

/// <https://urlpattern.spec.whatwg.org/#add-a-token>
fn add_a_token(
    tokenizer: &mut Tokenizer,
    type_: TokenType,
    next_position: usize,
    value_position: usize,
    value_length: usize,
) {
    // Step 1: Let token be a new token.
    // Step 2: Set token’s type to type.
    // Step 3: Set token’s index to tokenizer’s index.
    let index = tokenizer.index;
    // Step 4: Set token’s value to the code point substring from value position with length value length within tokenizer’s input.
    let value: String = tokenizer
        .input
        .iter()
        .skip(value_position)
        .take(value_length)
        .collect();
    // Step 5: Append token to the back of tokenizer’s token list.
    tokenizer.token_list.push(Token {
        type_,
        index,
        value,
    });
    // Step 6: Set tokenizer’s index to next position.
    tokenizer.index = next_position;
}

/// <https://urlpattern.spec.whatwg.org/#add-a-token-with-default-length>
fn add_a_token_with_default_length(
    tokenizer: &mut Tokenizer,
    type_: TokenType,
    next_position: usize,
    value_position: usize,
) {
    // Step 1: Let computed length be next position − value position.
    let computed_length = next_position - value_position;
    // Step 2: Run add a token given tokenizer, type, next position, value position, and computed length.
    add_a_token(
        tokenizer,
        type_,
        next_position,
        value_position,
        computed_length,
    );
}

/// <https://urlpattern.spec.whatwg.org/#add-a-token-with-default-position-and-length>
fn add_a_token_with_default_position_and_length(tokenizer: &mut Tokenizer, type_: TokenType) {
    // Step 1: Run add a token with default length given tokenizer, type, tokenizer’s next index, and tokenizer’s index.
    add_a_token_with_default_length(tokenizer, type_, tokenizer.next_index, tokenizer.index);
}

/// <https://urlpattern.spec.whatwg.org/#process-a-tokenizing-error>
fn process_a_tokenizing_error(
    tokenizer: &mut Tokenizer,
    next_position: usize,
    value_position: usize,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: If tokenizer’s policy is "strict", then throw a TypeError.
    if tokenizer.policy == TokenizePolicy::Strict {
        return Err(ec.new_type_error("invalid character in URL pattern string"));
    }
    // Step 2: Assert: tokenizer’s policy is "lenient".
    assert!(
        tokenizer.policy == TokenizePolicy::Lenient,
        "non-strict tokenizing policy is lenient"
    );
    // Step 3: Run add a token with default length given tokenizer, "invalid-char", next position, and value position.
    add_a_token_with_default_length(
        tokenizer,
        TokenType::InvalidChar,
        next_position,
        value_position,
    );
    Ok(())
}

/// <https://urlpattern.spec.whatwg.org/#is-a-valid-name-code-point>
fn is_a_valid_name_code_point(code_point: char, first: bool) -> bool {
    // Step 1: If first is true return the result of checking if code point is contained in the IdentifierStart set of code points.
    if first {
        code_point == '$' || code_point == '_' || unicode_ident::is_xid_start(code_point)
    } else {
        // Step 2: Otherwise return the result of checking if code point is contained in the IdentifierPart set of code points.
        code_point == '$'
            || code_point == '_'
            || code_point == '\u{200C}'
            || code_point == '\u{200D}'
            || unicode_ident::is_xid_continue(code_point)
    }
}

/// <https://urlpattern.spec.whatwg.org/#encoding-callback>
#[derive(Debug, Clone, Copy)]
enum EncodingCallback {
    Protocol,
    Username,
    Password,
    Hostname,
    Ipv6Hostname,
    Port,
    Pathname,
    OpaquePathname,
    Search,
    Hash,
}

impl EncodingCallback {
    fn apply(self, input: &str, ec: &mut dyn ExecutionContext<Types>) -> Completion<String, Types> {
        match self {
            Self::Protocol => canonicalize_a_protocol(input, ec),
            Self::Username => Ok(canonicalize_a_username(input)),
            Self::Password => Ok(canonicalize_a_password(input)),
            Self::Hostname => canonicalize_a_hostname(input, ec),
            Self::Ipv6Hostname => canonicalize_an_ipv6_hostname(input, ec),
            Self::Port => canonicalize_a_port(input, None, ec),
            Self::Pathname => Ok(canonicalize_a_pathname(input)),
            Self::OpaquePathname => canonicalize_an_opaque_pathname(input, ec),
            Self::Search => Ok(canonicalize_a_search(input)),
            Self::Hash => Ok(canonicalize_a_hash(input)),
        }
    }
}

/// <https://urlpattern.spec.whatwg.org/#part-type>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartType {
    FixedText,
    Regexp,
    SegmentWildcard,
    FullWildcard,
}

/// <https://urlpattern.spec.whatwg.org/#part-modifier>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartModifier {
    None,
    Optional,
    ZeroOrMore,
    OneOrMore,
}

/// <https://urlpattern.spec.whatwg.org/#part>
#[derive(Debug, Clone)]
struct Part {
    type_: PartType,
    value: String,
    modifier: PartModifier,
    name: String,
    prefix: String,
    suffix: String,
}

/// <https://urlpattern.spec.whatwg.org/#options>
#[derive(Debug, Clone)]
struct Options {
    delimiter_code_point: String,
    prefix_code_point: String,
    ignore_case: bool,
}

/// <https://urlpattern.spec.whatwg.org/#pattern-parser>
struct PatternParser {
    token_list: Vec<Token>,
    encoding_callback: EncodingCallback,
    segment_wildcard_regexp: String,
    part_list: Vec<Part>,
    pending_fixed_value: String,
    index: usize,
    next_numeric_name: usize,
}

/// <https://urlpattern.spec.whatwg.org/#parse-a-pattern-string>
fn parse_a_pattern_string(
    input: &str,
    options: &Options,
    encoding_callback: EncodingCallback,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Vec<Part>, Types> {
    // Step 1: Let parser be a new pattern parser whose encoding callback is encoding callback and segment wildcard regexp is the result of running generate a segment wildcard regexp given options.
    let input_chars: Vec<char> = input.chars().collect();
    let mut parser = PatternParser {
        token_list: Vec::new(),
        encoding_callback,
        segment_wildcard_regexp: generate_a_segment_wildcard_regexp(options),
        part_list: Vec::new(),
        pending_fixed_value: String::new(),
        index: 0,
        next_numeric_name: 0,
    };
    // Step 2: Set parser’s token list to the result of running tokenize given input and "strict".
    parser.token_list = tokenize(&input_chars, TokenizePolicy::Strict, ec)?;
    // Step 3: While parser’s index is less than parser’s token list’s size:
    while parser.index < parser.token_list.len() {
        // Step 3.1: Let char token be the result of running try to consume a token given parser and "char".
        let char_token = try_to_consume_a_token(&mut parser, TokenType::Char);
        // Step 3.2: Let name token be the result of running try to consume a token given parser and "name".
        let name_token = try_to_consume_a_token(&mut parser, TokenType::Name);
        // Step 3.3: Let regexp or wildcard token be the result of running try to consume a regexp or wildcard token given parser and name token.
        let regexp_or_wildcard_token =
            try_to_consume_a_regexp_or_wildcard_token(&mut parser, name_token.as_ref());
        // Step 3.4: If name token is not null or regexp or wildcard token is not null:
        if name_token.is_some() || regexp_or_wildcard_token.is_some() {
            // Step 3.4.1: Let prefix be the empty string.
            let mut prefix = String::new();
            // Step 3.4.2: If char token is not null then set prefix to char token’s value.
            if let Some(char_token) = &char_token {
                prefix = char_token.value.clone();
            }
            // Step 3.4.3: If prefix is not the empty string and not options’s prefix code point:
            if !prefix.is_empty() && prefix != options.prefix_code_point {
                // Step 3.4.3.1: Append prefix to the end of parser’s pending fixed value.
                parser.pending_fixed_value.push_str(&prefix);
                // Step 3.4.3.2: Set prefix to the empty string.
                prefix.clear();
            }
            // Step 3.4.4: Run maybe add a part from the pending fixed value given parser.
            maybe_add_a_part_from_the_pending_fixed_value(&mut parser, ec)?;
            // Step 3.4.5: Let modifier token be the result of running try to consume a modifier token given parser.
            let modifier_token = try_to_consume_a_modifier_token(&mut parser);
            // Step 3.4.6: Run add a part given parser, prefix, name token, regexp or wildcard token, the empty string, and modifier token.
            add_a_part(
                &mut parser,
                &prefix,
                name_token.as_ref(),
                regexp_or_wildcard_token.as_ref(),
                "",
                modifier_token.as_ref(),
                ec,
            )?;
            // Step 3.4.7: Continue.
            continue;
        }
        // Step 3.5: Let fixed token be char token.
        let mut fixed_token = char_token;
        // Step 3.6: If fixed token is null, then set fixed token to the result of running try to consume a token given parser and "escaped-char".
        if fixed_token.is_none() {
            fixed_token = try_to_consume_a_token(&mut parser, TokenType::EscapedChar);
        }
        // Step 3.7: If fixed token is not null:
        if let Some(fixed_token) = fixed_token {
            // Step 3.7.1: Append fixed token’s value to parser’s pending fixed value.
            parser.pending_fixed_value.push_str(&fixed_token.value);
            // Step 3.7.2: Continue.
            continue;
        }
        // Step 3.8: Let open token be the result of running try to consume a token given parser and "open".
        let open_token = try_to_consume_a_token(&mut parser, TokenType::Open);
        // Step 3.9: If open token is not null:
        if open_token.is_some() {
            // Step 3.9.1: Let prefix be the result of running consume text given parser.
            let prefix = consume_text(&mut parser);
            // Step 3.9.2: Set name token to the result of running try to consume a token given parser and "name".
            let name_token = try_to_consume_a_token(&mut parser, TokenType::Name);
            // Step 3.9.3: Set regexp or wildcard token to the result of running try to consume a regexp or wildcard token given parser and name token.
            let regexp_or_wildcard_token =
                try_to_consume_a_regexp_or_wildcard_token(&mut parser, name_token.as_ref());
            // Step 3.9.4: Let suffix be the result of running consume text given parser.
            let suffix = consume_text(&mut parser);
            // Step 3.9.5: Run consume a required token given parser and "close".
            consume_a_required_token(&mut parser, TokenType::Close, ec)?;
            // Step 3.9.6: Let modifier token be the result of running try to consume a modifier token given parser.
            let modifier_token = try_to_consume_a_modifier_token(&mut parser);
            // Step 3.9.7: Run add a part given parser, prefix, name token, regexp or wildcard token, suffix, and modifier token.
            add_a_part(
                &mut parser,
                &prefix,
                name_token.as_ref(),
                regexp_or_wildcard_token.as_ref(),
                &suffix,
                modifier_token.as_ref(),
                ec,
            )?;
            // Step 3.9.8: Continue.
            continue;
        }
        // Step 3.10: Run maybe add a part from the pending fixed value given parser.
        maybe_add_a_part_from_the_pending_fixed_value(&mut parser, ec)?;
        // Step 3.11: Run consume a required token given parser and "end".
        consume_a_required_token(&mut parser, TokenType::End, ec)?;
    }
    // Step 4: Return parser’s part list.
    Ok(parser.part_list)
}

/// <https://urlpattern.spec.whatwg.org/#generate-a-segment-wildcard-regexp>
fn generate_a_segment_wildcard_regexp(options: &Options) -> String {
    // Step 1: Let result be "[^".
    let mut result = String::from("[^");
    // Step 2: Append the result of running escape a regexp string given options’s delimiter code point to the end of result.
    result.push_str(&escape_a_regexp_string(&options.delimiter_code_point));
    // Step 3: Append "]+?" to the end of result.
    result.push_str("]+?");
    // Step 4: Return result.
    result
}

/// <https://urlpattern.spec.whatwg.org/#try-to-consume-a-token>
fn try_to_consume_a_token(parser: &mut PatternParser, type_: TokenType) -> Option<Token> {
    // Step 1: Assert: parser’s index is less than parser’s token list size.
    assert!(
        parser.index < parser.token_list.len(),
        "pattern parser index is within token list"
    );
    // Step 2: Let next token be parser’s token list[parser’s index].
    let next_token = &parser.token_list[parser.index];
    // Step 3: If next token’s type is not type return null.
    if next_token.type_ != type_ {
        return None;
    }
    // Step 4: Increment parser’s index by 1.
    parser.index += 1;
    // Step 5: Return next token.
    Some(next_token.clone())
}

/// <https://urlpattern.spec.whatwg.org/#try-to-consume-a-modifier-token>
fn try_to_consume_a_modifier_token(parser: &mut PatternParser) -> Option<Token> {
    // Step 1: Let token be the result of running try to consume a token given parser and "other-modifier".
    let token = try_to_consume_a_token(parser, TokenType::OtherModifier);
    // Step 2: If token is not null, then return token.
    if token.is_some() {
        return token;
    }
    // Step 3: Set token to the result of running try to consume a token given parser and "asterisk".
    try_to_consume_a_token(parser, TokenType::Asterisk)
}

/// <https://urlpattern.spec.whatwg.org/#try-to-consume-a-regexp-or-wildcard-token>
fn try_to_consume_a_regexp_or_wildcard_token(
    parser: &mut PatternParser,
    name_token: Option<&Token>,
) -> Option<Token> {
    // Step 1: Let token be the result of running try to consume a token given parser and "regexp".
    let mut token = try_to_consume_a_token(parser, TokenType::Regexp);
    // Step 2: If name token is null and token is null, then set token to the result of running try to consume a token given parser and "asterisk".
    if name_token.is_none() && token.is_none() {
        token = try_to_consume_a_token(parser, TokenType::Asterisk);
    }
    // Step 3: Return token.
    token
}

/// <https://urlpattern.spec.whatwg.org/#consume-a-required-token>
fn consume_a_required_token(
    parser: &mut PatternParser,
    type_: TokenType,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Token, Types> {
    // Step 1: Let result be the result of running try to consume a token given parser and type.
    let result = try_to_consume_a_token(parser, type_);
    // Step 2: If result is null, then throw a TypeError.
    result.ok_or_else(|| ec.new_type_error("missing required token in URL pattern string"))
    // Step 3: Return result.
}

/// <https://urlpattern.spec.whatwg.org/#consume-text>
fn consume_text(parser: &mut PatternParser) -> String {
    // Step 1: Let result be the empty string.
    let mut result = String::new();
    // Step 2: While true:
    loop {
        // Step 2.1: Let token be the result of running try to consume a token given parser and "char".
        let mut token = try_to_consume_a_token(parser, TokenType::Char);
        // Step 2.2: If token is null, then set token to the result of running try to consume a token given parser and "escaped-char".
        if token.is_none() {
            token = try_to_consume_a_token(parser, TokenType::EscapedChar);
        }
        // Step 2.3: If token is null, then break.
        let Some(token) = token else {
            break;
        };
        // Step 2.4: Append token’s value to the end of result.
        result.push_str(&token.value);
    }
    // Step 3: Return result.
    result
}

/// <https://urlpattern.spec.whatwg.org/#maybe-add-a-part-from-the-pending-fixed-value>
fn maybe_add_a_part_from_the_pending_fixed_value(
    parser: &mut PatternParser,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: If parser’s pending fixed value is the empty string, then return.
    if parser.pending_fixed_value.is_empty() {
        return Ok(());
    }
    // Step 2: Let encoded value be the result of running parser’s encoding callback given parser’s pending fixed value.
    let encoded_value = parser
        .encoding_callback
        .apply(&parser.pending_fixed_value, ec)?;
    // Step 3: Set parser’s pending fixed value to the empty string.
    parser.pending_fixed_value.clear();
    // Step 4: Let part be a new part whose type is "fixed-text", value is encoded value, and modifier is "none".
    // Step 5: Append part to parser’s part list.
    parser.part_list.push(Part {
        type_: PartType::FixedText,
        value: encoded_value,
        modifier: PartModifier::None,
        name: String::new(),
        prefix: String::new(),
        suffix: String::new(),
    });
    Ok(())
}

/// <https://urlpattern.spec.whatwg.org/#add-a-part>
fn add_a_part(
    parser: &mut PatternParser,
    prefix: &str,
    name_token: Option<&Token>,
    regexp_or_wildcard_token: Option<&Token>,
    suffix: &str,
    modifier_token: Option<&Token>,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<(), Types> {
    // Step 1: Let modifier be "none".
    let mut modifier = PartModifier::None;
    // Step 2: If modifier token is not null:
    if let Some(modifier_token) = modifier_token {
        // Step 2.1: If modifier token’s value is "?" then set modifier to "optional".
        if modifier_token.value == "?" {
            modifier = PartModifier::Optional;
        } else if modifier_token.value == "*" {
            // Step 2.2: Otherwise if modifier token’s value is "*" then set modifier to "zero-or-more".
            modifier = PartModifier::ZeroOrMore;
        } else if modifier_token.value == "+" {
            // Step 2.3: Otherwise if modifier token’s value is "+" then set modifier to "one-or-more".
            modifier = PartModifier::OneOrMore;
        }
    }
    // Step 3: If name token is null and regexp or wildcard token is null and modifier is "none":
    if name_token.is_none() && regexp_or_wildcard_token.is_none() && modifier == PartModifier::None
    {
        // Step 3.1: Append prefix to the end of parser’s pending fixed value.
        parser.pending_fixed_value.push_str(prefix);
        // Step 3.2: Return.
        return Ok(());
    }
    // Step 4: Run maybe add a part from the pending fixed value given parser.
    maybe_add_a_part_from_the_pending_fixed_value(parser, ec)?;
    // Step 5: If name token is null and regexp or wildcard token is null:
    if name_token.is_none() && regexp_or_wildcard_token.is_none() {
        // Step 5.1: Assert: suffix is the empty string.
        assert!(suffix.is_empty(), "plain fixed-text part has no suffix");
        // Step 5.2: If prefix is the empty string, then return.
        if prefix.is_empty() {
            return Ok(());
        }
        // Step 5.3: Let encoded value be the result of running parser’s encoding callback given prefix.
        let encoded_value = parser.encoding_callback.apply(prefix, ec)?;
        // Step 5.4: Let part be a new part whose type is "fixed-text", value is encoded value, and modifier is modifier.
        // Step 5.5: Append part to parser’s part list.
        parser.part_list.push(Part {
            type_: PartType::FixedText,
            value: encoded_value,
            modifier,
            name: String::new(),
            prefix: String::new(),
            suffix: String::new(),
        });
        // Step 5.6: Return.
        return Ok(());
    }
    // Step 6: Let regexp value be the empty string.
    // Step 7: If regexp or wildcard token is null, then set regexp value to parser’s segment wildcard regexp.
    // Step 8: Otherwise if regexp or wildcard token’s type is "asterisk", then set regexp value to the full wildcard regexp value.
    // Step 9: Otherwise set regexp value to regexp or wildcard token’s value.
    let mut regexp_value = match regexp_or_wildcard_token {
        None => parser.segment_wildcard_regexp.clone(),
        Some(token) if token.type_ == TokenType::Asterisk => FULL_WILDCARD_REGEXP_VALUE.to_string(),
        Some(token) => token.value.clone(),
    };
    // Step 10: Let type be "regexp".
    let mut type_ = PartType::Regexp;
    // Step 11: If regexp value is parser’s segment wildcard regexp:
    if regexp_value == parser.segment_wildcard_regexp {
        // Step 11.1: Set type to "segment-wildcard".
        type_ = PartType::SegmentWildcard;
        // Step 11.2: Set regexp value to the empty string.
        regexp_value.clear();
    } else if regexp_value == FULL_WILDCARD_REGEXP_VALUE {
        // Step 12: Otherwise if regexp value is the full wildcard regexp value:
        // Step 12.1: Set type to "full-wildcard".
        type_ = PartType::FullWildcard;
        // Step 12.2: Set regexp value to the empty string.
        regexp_value.clear();
    }
    // Step 13: Let name be the empty string.
    let mut name = String::new();
    // Step 14: If name token is not null, then set name to name token’s value.
    if let Some(name_token) = name_token {
        name = name_token.value.clone();
    } else if regexp_or_wildcard_token.is_some() {
        // Step 15: Otherwise if regexp or wildcard token is not null:
        // Step 15.1: Set name to parser’s next numeric name, serialized.
        name = parser.next_numeric_name.to_string();
        // Step 15.2: Increment parser’s next numeric name by 1.
        parser.next_numeric_name += 1;
    }
    // Step 16: If the result of running is a duplicate name given parser and name is true, then throw a TypeError.
    if is_a_duplicate_name(parser, &name) {
        return Err(ec.new_type_error("duplicate group name in URL pattern"));
    }
    // Step 17: Let encoded prefix be the result of running parser’s encoding callback given prefix.
    let encoded_prefix = parser.encoding_callback.apply(prefix, ec)?;
    // Step 18: Let encoded suffix be the result of running parser’s encoding callback given suffix.
    let encoded_suffix = parser.encoding_callback.apply(suffix, ec)?;
    // Step 19: Let part be a new part whose type is type, value is regexp value, modifier is modifier, name is name, prefix is encoded prefix, and suffix is encoded suffix.
    // Step 20: Append part to parser’s part list.
    parser.part_list.push(Part {
        type_,
        value: regexp_value,
        modifier,
        name,
        prefix: encoded_prefix,
        suffix: encoded_suffix,
    });
    Ok(())
}

/// <https://urlpattern.spec.whatwg.org/#is-a-duplicate-name>
fn is_a_duplicate_name(parser: &PatternParser, name: &str) -> bool {
    // Step 1: For each part of parser’s part list:
    for part in &parser.part_list {
        // Step 1.1: If part’s name is name, then return true.
        if part.name == name {
            return true;
        }
    }
    // Step 2: Return false.
    false
}

/// <https://urlpattern.spec.whatwg.org/#generate-a-regular-expression-and-name-list>
fn generate_a_regular_expression_and_name_list(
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
fn escape_a_regexp_string(input: &str) -> String {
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

/// <https://urlpattern.spec.whatwg.org/#generate-a-pattern-string>
fn generate_a_pattern_string(part_list: &[Part], options: &Options) -> String {
    // Step 1: Let result be the empty string.
    let mut result = String::new();
    // Step 2: Let index list be the result of getting the indices for part list.
    // Step 3: For each index of index list:
    for index in 0..part_list.len() {
        // Step 3.1: Let part be part list[index].
        let part = &part_list[index];
        // Step 3.2: Let previous part be part list[index - 1] if index is greater than 0, otherwise let it be null.
        let previous_part = if index > 0 {
            part_list.get(index - 1)
        } else {
            None
        };
        // Step 3.3: Let next part be part list[index + 1] if index is less than index list’s size - 1, otherwise let it be null.
        let next_part = if index < part_list.len().saturating_sub(1) {
            part_list.get(index + 1)
        } else {
            None
        };
        // Step 3.4: If part’s type is "fixed-text" then:
        if part.type_ == PartType::FixedText {
            // Step 3.4.1: If part’s modifier is "none" then:
            if part.modifier == PartModifier::None {
                // Step 3.4.1.1: Append the result of running escape a pattern string given part’s value to the end of result.
                result.push_str(&escape_a_pattern_string(&part.value));
                // Step 3.4.1.2: Continue.
                continue;
            }
            // Step 3.4.2: Append "{" to the end of result.
            result.push('{');
            // Step 3.4.3: Append the result of running escape a pattern string given part’s value to the end of result.
            result.push_str(&escape_a_pattern_string(&part.value));
            // Step 3.4.4: Append "}" to the end of result.
            result.push('}');
            // Step 3.4.5: Append the result of running convert a modifier to a string given part’s modifier to the end of result.
            result.push_str(convert_a_modifier_to_a_string(part.modifier));
            // Step 3.4.6: Continue.
            continue;
        }
        // Step 3.5: Let custom name be true if part’s name[0] is not an ASCII digit; otherwise false.
        let custom_name = part
            .name
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_digit());
        // Step 3.6: Let needs grouping be true if at least one of the following are true, otherwise let it be false: part’s suffix is not the empty string. part’s prefix is not the empty string and is not options’s prefix code point.
        let mut needs_grouping = !part.suffix.is_empty()
            || (!part.prefix.is_empty() && part.prefix != options.prefix_code_point);
        // Step 3.7: If all of the following are true: needs grouping is false; and custom name is true; and part’s type is "segment-wildcard"; and part’s modifier is "none"; and next part is not null; and next part’s prefix is the empty string; and next part’s suffix is the empty string then:
        if !needs_grouping
            && custom_name
            && part.type_ == PartType::SegmentWildcard
            && part.modifier == PartModifier::None
            && next_part.is_some_and(|next| next.prefix.is_empty() && next.suffix.is_empty())
        {
            let next_part = next_part.expect("next part exists");
            if next_part.type_ == PartType::FixedText {
                // Step 3.7.1: If next part’s type is "fixed-text":
                // Step 3.7.1.1: Set needs grouping to true if the result of running is a valid name code point given next part’s value’s first code point and the boolean false is true.
                if let Some(first) = next_part.value.chars().next()
                    && is_a_valid_name_code_point(first, false)
                {
                    needs_grouping = true;
                }
            } else if next_part
                .name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
            {
                // Step 3.7.2: Otherwise:
                // Step 3.7.2.1: Set needs grouping to true if next part’s name[0] is an ASCII digit.
                needs_grouping = true;
            }
        }
        // Step 3.8: If all of the following are true: needs grouping is false; and part’s prefix is the empty string; and previous part is not null; and previous part’s type is "fixed-text"; and previous part’s value’s last code point is options’s prefix code point. then set needs grouping to true.
        if !needs_grouping
            && part.prefix.is_empty()
            && previous_part.is_some_and(|previous| {
                previous.type_ == PartType::FixedText
                    && options
                        .prefix_code_point
                        .chars()
                        .next()
                        .is_some_and(|prefix_char| previous.value.ends_with(prefix_char))
            })
        {
            needs_grouping = true;
        }
        // Step 3.9: Assert: part’s name is not the empty string or null.
        assert!(!part.name.is_empty(), "non-fixed part has a name");
        // Step 3.10: If needs grouping is true, then append "{" to the end of result.
        if needs_grouping {
            result.push('{');
        }
        // Step 3.11: Append the result of running escape a pattern string given part’s prefix to the end of result.
        result.push_str(&escape_a_pattern_string(&part.prefix));
        // Step 3.12: If custom name is true:
        if custom_name {
            // Step 3.12.1: Append ":" to the end of result.
            result.push(':');
            // Step 3.12.2: Append part’s name to the end of result.
            result.push_str(&part.name);
        }
        // Step 3.13: If part’s type is "regexp" then:
        if part.type_ == PartType::Regexp {
            // Step 3.13.1: Append "(" to the end of result.
            result.push('(');
            // Step 3.13.2: Append part’s value to the end of result.
            result.push_str(&part.value);
            // Step 3.13.3: Append ")" to the end of result.
            result.push(')');
        } else if part.type_ == PartType::SegmentWildcard && !custom_name {
            // Step 3.14: Otherwise if part’s type is "segment-wildcard" and custom name is false:
            // Step 3.14.1: Append "(" to the end of result.
            result.push('(');
            // Step 3.14.2: Append the result of running generate a segment wildcard regexp given options to the end of result.
            result.push_str(&generate_a_segment_wildcard_regexp(options));
            // Step 3.14.3: Append ")" to the end of result.
            result.push(')');
        } else if part.type_ == PartType::FullWildcard {
            // Step 3.15: Otherwise if part’s type is "full-wildcard":
            // Step 3.15.1: If custom name is false and one of the following is true: previous part is null; or previous part’s type is "fixed-text"; or previous part’s modifier is not "none"; or needs grouping is true; or part’s prefix is not the empty string then append "*" to the end of result.
            if !custom_name
                && (previous_part.is_none()
                    || previous_part.is_some_and(|previous| {
                        previous.type_ == PartType::FixedText
                            || previous.modifier != PartModifier::None
                    })
                    || needs_grouping
                    || !part.prefix.is_empty())
            {
                result.push('*');
            } else {
                // Step 3.15.2: Otherwise:
                // Step 3.15.2.1: Append "(" to the end of result.
                result.push('(');
                // Step 3.15.2.2: Append full wildcard regexp value to the end of result.
                result.push_str(FULL_WILDCARD_REGEXP_VALUE);
                // Step 3.15.2.3: Append ")" to the end of result.
                result.push(')');
            }
        }
        // Step 3.16: If all of the following are true: part’s type is "segment-wildcard"; and custom name is true; and part’s suffix is not the empty string; and The result of running is a valid name code point given part’s suffix’s first code point and the boolean false is true then append U+005C (\) to the end of result.
        if part.type_ == PartType::SegmentWildcard
            && custom_name
            && !part.suffix.is_empty()
            && part
                .suffix
                .chars()
                .next()
                .is_some_and(|first| is_a_valid_name_code_point(first, false))
        {
            result.push('\\');
        }
        // Step 3.17: Append the result of running escape a pattern string given part’s suffix to the end of result.
        result.push_str(&escape_a_pattern_string(&part.suffix));
        // Step 3.18: If needs grouping is true, then append "}" to the end of result.
        if needs_grouping {
            result.push('}');
        }
        // Step 3.19: Append the result of running convert a modifier to a string given part’s modifier to the end of result.
        result.push_str(convert_a_modifier_to_a_string(part.modifier));
    }
    // Step 4: Return result.
    result
}

/// <https://urlpattern.spec.whatwg.org/#escape-a-pattern-string>
fn escape_a_pattern_string(input: &str) -> String {
    // Step 1: Assert: input is an ASCII string.
    assert!(input.is_ascii(), "pattern string escape input is ASCII");
    // Step 2: Let result be the empty string.
    let mut result = String::new();
    // Step 3: Let index be 0.
    // Step 4: While index is less than input’s length:
    for c in input.chars() {
        // Step 4.1: Let c be input[index].
        // Step 4.2: Increment index by 1.
        // Step 4.3: If c is one of: U+002B (+); U+002A (*); U+003F (?); U+003A (:); U+007B ({); U+007D (}); U+0028 ((); U+0029 ()); or U+005C (\), then append U+005C (\) to the end of result.
        if matches!(c, '+' | '*' | '?' | ':' | '{' | '}' | '(' | ')' | '\\') {
            result.push('\\');
        }
        // Step 4.4: Append c to the end of result.
        result.push(c);
    }
    // Step 5: Return result.
    result
}

/// <https://urlpattern.spec.whatwg.org/#convert-a-modifier-to-a-string>
fn convert_a_modifier_to_a_string(modifier: PartModifier) -> &'static str {
    // Step 1: If modifier is "zero-or-more", then return "*".
    if modifier == PartModifier::ZeroOrMore {
        return "*";
    }
    // Step 2: If modifier is "optional", then return "?".
    if modifier == PartModifier::Optional {
        return "?";
    }
    // Step 3: If modifier is "one-or-more", then return "+".
    if modifier == PartModifier::OneOrMore {
        return "+";
    }
    // Step 4: Return the empty string.
    ""
}

// ────────────────────────────────────────────────────────────────────────────
// Canonicalization
// ────────────────────────────────────────────────────────────────────────────

/// <https://urlpattern.spec.whatwg.org/#canonicalize-a-protocol>
fn canonicalize_a_protocol(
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
fn canonicalize_a_username(value: &str) -> String {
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
fn canonicalize_a_password(value: &str) -> String {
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
fn canonicalize_a_hostname(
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
fn canonicalize_an_ipv6_hostname(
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
fn canonicalize_a_port(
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
fn canonicalize_a_pathname(value: &str) -> String {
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
fn canonicalize_an_opaque_pathname(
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
fn canonicalize_a_search(value: &str) -> String {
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
fn canonicalize_a_hash(value: &str) -> String {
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

/// <https://urlpattern.spec.whatwg.org/#process-a-urlpatterninit>
#[allow(clippy::too_many_arguments)]
fn process_a_urlpattern_init(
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
) -> Completion<ProcessedInit, Types> {
    // Step 1: Let result be the result of creating a new URLPatternInit.
    let mut result = ProcessedInit::default();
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
fn process_a_base_url_string(input: &str, type_: ProcessType) -> String {
    // Step 1: Assert: input is not null.
    // Step 2: If type is not "pattern" return input.
    if type_ != ProcessType::Pattern {
        return input.to_string();
    }
    // Step 3: Return the result of escaping a pattern string given input.
    escape_a_pattern_string(input)
}

/// <https://urlpattern.spec.whatwg.org/#is-an-absolute-pathname>
fn is_an_absolute_pathname(input: &str, type_: ProcessType) -> bool {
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
fn process_protocol_for_init(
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
fn process_username_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: If type is "pattern" then return value.
    if type_ == ProcessType::Pattern {
        return value.to_string();
    }
    // Step 2: Return the result of running canonicalize a username given value.
    canonicalize_a_username(value)
}

/// <https://urlpattern.spec.whatwg.org/#process-password-for-init>
fn process_password_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: If type is "pattern" then return value.
    if type_ == ProcessType::Pattern {
        return value.to_string();
    }
    // Step 2: Return the result of running canonicalize a password given value.
    canonicalize_a_password(value)
}

/// <https://urlpattern.spec.whatwg.org/#process-hostname-for-init>
fn process_hostname_for_init(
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
fn process_port_for_init(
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
fn process_pathname_for_init(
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
fn process_search_for_init(value: &str, type_: ProcessType) -> String {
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
fn process_hash_for_init(value: &str, type_: ProcessType) -> String {
    // Step 1: Let strippedValue be the given value with a single leading U+0023 (#) removed, if any.
    let stripped_value = value.strip_prefix('#').unwrap_or(value);
    // Step 2: If type is "pattern" then return strippedValue.
    if type_ == ProcessType::Pattern {
        return stripped_value.to_string();
    }
    // Step 3: Return the result of running canonicalize a hash given strippedValue.
    canonicalize_a_hash(stripped_value)
}

// ────────────────────────────────────────────────────────────────────────────
// RegExp execution
// ────────────────────────────────────────────────────────────────────────────

fn create_js_regexp(
    source: &str,
    flags: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<JsObject, Types> {
    let realm = ec.current_realm();
    let intrinsics = ec.realm_intrinsics(&realm);
    let source_value = ec.value_from_string(ec.js_string_from_str(source));
    let flags_value = ec.value_from_string(ec.js_string_from_str(flags));
    ec.construct(intrinsics.regexp, &[source_value, flags_value], None)
}

fn exec_component_regexp(
    component: &Component,
    input: &str,
    ec: &mut dyn ExecutionContext<Types>,
) -> Completion<Option<Vec<Option<String>>>, Types> {
    let regexp = create_js_regexp(&component.regexp_source, &component.regexp_flags, ec)?;
    let exec_value = EcmascriptHost::get(ec, &regexp, "exec")?;
    let Some(exec_object) = Types::value_as_object(&exec_value) else {
        return Ok(None);
    };
    let this_value = Types::value_from_object(regexp);
    let input_value = ec.value_from_string(ec.js_string_from_str(input));
    let result = ec.call(&exec_object, &this_value, &[input_value])?;
    if Types::value_is_null(&result) {
        return Ok(None);
    }
    let Some(result_object) = Types::value_as_object(&result) else {
        return Ok(None);
    };
    let mut captures = Vec::with_capacity(component.group_name_list.len() + 1);
    for index in 0..=component.group_name_list.len() {
        let value = EcmascriptHost::get(ec, &result_object, &index.to_string())?;
        if Types::value_is_undefined(&value) {
            captures.push(None);
        } else {
            captures.push(Some(ec.to_rust_string(value)?));
        }
    }
    Ok(Some(captures))
}
