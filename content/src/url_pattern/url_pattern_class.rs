use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext, JsTypes};

use crate::js::Types;

use super::high_level_operations::{create, has_regexp_groups, r#match};

type JsObject = <Types as JsTypes>::JsObject;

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
    pub(super) fn contains_protocol(&self) -> bool {
        self.protocol.is_some()
    }

    pub(super) fn contains_username(&self) -> bool {
        self.username.is_some()
    }

    pub(super) fn contains_password(&self) -> bool {
        self.password.is_some()
    }

    pub(super) fn contains_hostname(&self) -> bool {
        self.hostname.is_some()
    }

    pub(super) fn contains_port(&self) -> bool {
        self.port.is_some()
    }

    pub(super) fn contains_pathname(&self) -> bool {
        self.pathname.is_some()
    }

    pub(super) fn contains_search(&self) -> bool {
        self.search.is_some()
    }

    pub(super) fn contains_hash(&self) -> bool {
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
pub(crate) struct UrlPatternResult {
    pub(crate) inputs: Vec<UrlPatternInput>,
    pub(crate) protocol: UrlPatternComponentResult,
    pub(crate) username: UrlPatternComponentResult,
    pub(crate) password: UrlPatternComponentResult,
    pub(crate) hostname: UrlPatternComponentResult,
    pub(crate) port: UrlPatternComponentResult,
    pub(crate) pathname: UrlPatternComponentResult,
    pub(crate) search: UrlPatternComponentResult,
    pub(crate) hash: UrlPatternComponentResult,
}

/// <https://urlpattern.spec.whatwg.org/#dictdef-urlpatterncomponentresult>
#[derive(Debug, Clone)]
pub(crate) struct UrlPatternComponentResult {
    pub(crate) input: String,
    pub(crate) groups: Vec<(String, Option<String>)>,
}

/// <https://urlpattern.spec.whatwg.org/#url-pattern-struct>
#[derive(Debug, Clone)]
pub(super) struct UrlPatternData {
    pub(super) protocol: Component,
    pub(super) username: Component,
    pub(super) password: Component,
    pub(super) hostname: Component,
    pub(super) port: Component,
    pub(super) pathname: Component,
    pub(super) search: Component,
    pub(super) hash: Component,
}

/// <https://urlpattern.spec.whatwg.org/#component>
#[derive(Debug, Clone)]
pub(super) struct Component {
    /// <https://urlpattern.spec.whatwg.org/#component-pattern-string>
    pub(super) pattern_string: String,
    /// <https://urlpattern.spec.whatwg.org/#component-regular-expression>
    // Note: The regular expression is stored as its source and flags and
    // constructed in the running realm when it executes, because the domain
    // struct carries no JS object besides its reflector.
    pub(super) regexp_source: String,
    pub(super) regexp_flags: String,
    /// <https://urlpattern.spec.whatwg.org/#component-group-name-list>
    pub(super) group_name_list: Vec<String>,
    /// <https://urlpattern.spec.whatwg.org/#component-has-regexp-groups>
    pub(super) has_regexp_groups: bool,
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

/// <https://urlpattern.spec.whatwg.org/#urlpattern>
impl UrlPattern {
    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-urlpattern>
    pub(crate) fn constructor(
        input: UrlPatternInput,
        base_url: String,
        options: UrlPatternOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Run initialize given this, input, baseURL, and options.
        Self::initialize(input, Some(base_url), options, ec)
    }

    /// <https://urlpattern.spec.whatwg.org/#dom-urlpattern-urlpattern-input-options>
    pub(crate) fn constructor_with_options(
        input: UrlPatternInput,
        options: UrlPatternOptions,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Run initialize given this, input, null, and options.
        Self::initialize(input, None, options, ec)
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
        let result = r#match(&self.associated_url_pattern, input, base_url, ec)?;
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
    ) -> Completion<Option<UrlPatternResult>, Types> {
        // Step 1: Return the result of match given this’s associated URL pattern, input, and baseURL if given.
        r#match(&self.associated_url_pattern, input, base_url, ec)
    }
}
