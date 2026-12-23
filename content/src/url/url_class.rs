//! <https://url.spec.whatwg.org/#url-class>

use std::cell::RefCell;
use std::rc::Rc;

use js_engine::gc::{GcCell, gc_cell_new};
use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext};

use crate::js::Types;
use crate::url::host::host_serializer;
use crate::url::parser::{
    api_url_parser, basic_url_parser, basic_url_parser_in_place, fragment_state, host_state,
    hostname_state, path_start_state, port_state, query_state, scheme_start_state,
};
use crate::url::percent_encode::{PercentEncodeSet, utf8_percent_encode};
use crate::url::url_record::{UrlPath, UrlRecord};
use crate::url::url_search_params::{UrlSearchParams, UrlState, parse_urlencoded_string};
use crate::webidl::USVString;
use crate::webidl::bindings::create_interface_instance;

type JsObject = <Types as js_engine::JsTypes>::JsObject;

/// <https://url.spec.whatwg.org/#url-class>
#[gc_struct]
pub struct Url {
    /// The JS object implementing this interface, set by the Web IDL layer.
    pub(crate) reflector: Option<JsObject>,
    /// <https://url.spec.whatwg.org/#concept-url>
    /// <https://url.spec.whatwg.org/#concept-urlsearchparams-url-object>
    #[ignore_trace]
    state: Rc<RefCell<UrlState>>,
    /// <https://url.spec.whatwg.org/#concept-url-query-object>
    query_object: GcCell<Option<UrlSearchParams>>,
}

impl Url {
    /// <https://url.spec.whatwg.org/#dom-url-url>
    pub(crate) fn constructor(
        url: USVString,
        base: Option<USVString>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let parsedURL be the result of running the API URL parser on url with base, if given.
        let base_string = base.map(|base| base.to_rust_string());
        let parsed = api_url_parser(&url.to_rust_string(), base_string.as_deref());
        // Step 2: If parsedURL is failure, then throw a TypeError.
        let Some(parsed_url) = parsed else {
            return Err(ec.new_type_error("Invalid URL"));
        };
        // Step 3: Initialize this with parsedURL.
        Self::initialize(parsed_url, ec)
    }

    /// <https://url.spec.whatwg.org/#url-initialize>
    pub(crate) fn initialize(
        url_record: UrlRecord,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: Let query be urlRecord’s query, if that is non-null; otherwise the empty string.
        let query = url_record.query.clone().unwrap_or_default();
        // Step 2: Set url’s URL to urlRecord.
        let list = parse_urlencoded_string(&query);
        let state = Rc::new(RefCell::new(UrlState {
            record: Some(url_record),
            list,
        }));
        // Step 3: Set url’s query object to a new URLSearchParams object.
        let params = UrlSearchParams {
            reflector: None,
            state: Rc::clone(&state),
        };
        let params_object = create_interface_instance::<Types, UrlSearchParams>(params, ec)?;
        let params = ec
            .with_object_any(&params_object)
            .and_then(|data| data.downcast_ref::<UrlSearchParams>().cloned())
            .ok_or_else(|| ec.new_type_error("URLSearchParams object has no platform data"))?;
        // Step 4: Initialize url’s query object with query.
        // Note: The query object shares `state` with this URL, whose list was
        // initialized from query above; its URL object link is the shared
        // record.
        // Step 5: Set url’s query object’s URL object to url.
        let query_object = gc_cell_new(Some(params), ec);
        Ok(Self {
            reflector: None,
            state,
            query_object,
        })
    }

    /// <https://url.spec.whatwg.org/#dom-url-parse>
    pub(crate) fn parse(
        url: USVString,
        base: Option<USVString>,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Option<Self>, Types> {
        // Step 1: Let parsedURL be the result of running the API URL parser on url with base, if given.
        let base_string = base.map(|base| base.to_rust_string());
        let parsed = api_url_parser(&url.to_rust_string(), base_string.as_deref());
        // Step 2: If parsedURL is failure, then return null.
        let Some(parsed_url) = parsed else {
            return Ok(None);
        };
        // Step 3: Let url be a new URL object.
        // Step 4: Initialize url with parsedURL.
        let url = Self::initialize(parsed_url, ec)?;
        // Step 5: Return url.
        Ok(Some(url))
    }

    /// <https://url.spec.whatwg.org/#dom-url-canparse>
    pub(crate) fn can_parse(url: USVString, base: Option<USVString>) -> bool {
        // Step 1: Let parsedURL be the result of running the API URL parser on url with base, if given.
        let base_string = base.map(|base| base.to_rust_string());
        let parsed = api_url_parser(&url.to_rust_string(), base_string.as_deref());
        // Step 2: If parsedURL is failure, then return false.
        let Some(_) = parsed else {
            return false;
        };
        // Step 3: Return true.
        true
    }

    fn with_record<R>(&self, f: impl FnOnce(&UrlRecord) -> R) -> R {
        let state = self.state.borrow();
        let record = state.record.as_ref().expect("a URL always has a record");
        f(record)
    }

    /// <https://url.spec.whatwg.org/#dom-url-href>
    pub(crate) fn href(&self) -> String {
        // The href getter steps and the toJSON() method steps are to return the serialization of this’s URL.
        self.with_record(UrlRecord::serializer)
    }

    /// <https://url.spec.whatwg.org/#dom-url-tojson>
    pub(crate) fn to_json(&self) -> String {
        // The href getter steps and the toJSON() method steps are to return the serialization of this’s URL.
        self.with_record(UrlRecord::serializer)
    }

    /// <https://url.spec.whatwg.org/#dom-url-href>
    pub(crate) fn set_href(
        &self,
        value: USVString,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: Let parsedURL be the result of running the basic URL parser on the given value.
        let parsed = basic_url_parser(&value.to_rust_string(), None, None, None, None);
        // Step 2: If parsedURL is failure, then throw a TypeError.
        let Some(parsed_url) = parsed else {
            return Err(ec.new_type_error("Invalid URL"));
        };
        let mut state = self.state.borrow_mut();
        // Step 3: Set this’s URL to parsedURL.
        state.record = Some(parsed_url);
        // Step 4: Empty this’s query object’s list.
        state.list.clear();
        // Step 5: Let query be this’s URL’s query.
        let query = state
            .record
            .as_ref()
            .and_then(|record| record.query.clone());
        // Step 6: If query is non-null, then set this’s query object’s list to the result of parsing query.
        if let Some(query) = query {
            state.list = parse_urlencoded_string(&query);
        }
        Ok(())
    }

    /// <https://url.spec.whatwg.org/#dom-url-origin>
    pub(crate) fn origin(&self) -> String {
        // The origin getter steps are to return the serialization of this’s URL’s origin.
        self.with_record(UrlRecord::origin_serialized)
    }

    /// <https://url.spec.whatwg.org/#dom-url-protocol>
    pub(crate) fn protocol(&self) -> String {
        // The protocol getter steps are to return this’s URL’s scheme, followed by U+003A (:).
        self.with_record(|record| format!("{}:", record.scheme))
    }

    /// <https://url.spec.whatwg.org/#dom-url-protocol>
    pub(crate) fn set_protocol(&self, value: USVString) {
        // The protocol setter steps are to basic URL parse the given value, followed by U+003A (:), with this’s URL as url and scheme start state as state override.
        let mut input = value.to_rust_string();
        input.push(':');
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        let _ = basic_url_parser_in_place(&input, None, None, record, scheme_start_state());
    }

    /// <https://url.spec.whatwg.org/#dom-url-username>
    pub(crate) fn username(&self) -> String {
        // The username getter steps are to return this’s URL’s username.
        self.with_record(|record| record.username.clone())
    }

    /// <https://url.spec.whatwg.org/#dom-url-username>
    pub(crate) fn set_username(&self, value: USVString) {
        // Step 1: If this’s URL cannot have a username/password/port, then return.
        // Step 2: Set the username given this’s URL and the given value.
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        if record.cannot_have_a_username_password_port() {
            return;
        }
        record.username = utf8_percent_encode(&value.to_rust_string(), PercentEncodeSet::Userinfo);
    }

    /// <https://url.spec.whatwg.org/#dom-url-password>
    pub(crate) fn password(&self) -> String {
        // The password getter steps are to return this’s URL’s password.
        self.with_record(|record| record.password.clone())
    }

    /// <https://url.spec.whatwg.org/#dom-url-password>
    pub(crate) fn set_password(&self, value: USVString) {
        // Step 1: If this’s URL cannot have a username/password/port, then return.
        // Step 2: Set the password given this’s URL and the given value.
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        if record.cannot_have_a_username_password_port() {
            return;
        }
        record.password = utf8_percent_encode(&value.to_rust_string(), PercentEncodeSet::Userinfo);
    }

    /// <https://url.spec.whatwg.org/#dom-url-host>
    pub(crate) fn host(&self) -> String {
        self.with_record(|record| {
            // Step 1: Let url be this’s URL.
            // Step 2: If url’s host is null, then return the empty string.
            let Some(host) = &record.host else {
                return String::new();
            };
            let serialized = host_serializer(host);
            // Step 3: If url’s port is null, return url’s host, serialized.
            // Step 4: Return url’s host, serialized, followed by U+003A (:) and url’s port, serialized.
            match record.port {
                Some(port) => format!("{serialized}:{port}"),
                None => serialized,
            }
        })
    }

    /// <https://url.spec.whatwg.org/#dom-url-host>
    pub(crate) fn set_host(&self, value: USVString) {
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        // Step 1: If this’s URL has an opaque path, then return.
        if record.has_opaque_path() {
            return;
        }
        // Step 2: Basic URL parse the given value with this’s URL as url and host state as state override.
        let _ =
            basic_url_parser_in_place(&value.to_rust_string(), None, None, record, host_state());
    }

    /// <https://url.spec.whatwg.org/#dom-url-hostname>
    pub(crate) fn hostname(&self) -> String {
        self.with_record(|record| {
            // Step 1: If this’s URL’s host is null, then return the empty string.
            // Step 2: Return this’s URL’s host, serialized.
            record
                .host
                .as_ref()
                .map(host_serializer)
                .unwrap_or_default()
        })
    }

    /// <https://url.spec.whatwg.org/#dom-url-hostname>
    pub(crate) fn set_hostname(&self, value: USVString) {
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        // Step 1: If this’s URL has an opaque path, then return.
        if record.has_opaque_path() {
            return;
        }
        // Step 2: Basic URL parse the given value with this’s URL as url and hostname state as state override.
        let _ = basic_url_parser_in_place(
            &value.to_rust_string(),
            None,
            None,
            record,
            hostname_state(),
        );
    }

    /// <https://url.spec.whatwg.org/#dom-url-port>
    pub(crate) fn port(&self) -> String {
        self.with_record(|record| {
            // Step 1: If this’s URL’s port is null, then return the empty string.
            // Step 2: Return this’s URL’s port, serialized.
            record.port.map(|port| port.to_string()).unwrap_or_default()
        })
    }

    /// <https://url.spec.whatwg.org/#dom-url-port>
    pub(crate) fn set_port(&self, value: USVString) {
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        // Step 1: If this’s URL cannot have a username/password/port, then return.
        if record.cannot_have_a_username_password_port() {
            return;
        }
        let value = value.to_rust_string();
        // Step 2: If the given value is the empty string, then set this’s URL’s port to null.
        if value.is_empty() {
            record.port = None;
            return;
        }
        // Step 3: Otherwise, basic URL parse the given value with this’s URL as url and port state as state override.
        let _ = basic_url_parser_in_place(&value, None, None, record, port_state());
    }

    /// <https://url.spec.whatwg.org/#dom-url-pathname>
    pub(crate) fn pathname(&self) -> String {
        // The pathname getter steps are to return the result of URL path serializing this’s URL.
        self.with_record(UrlRecord::path_serializer)
    }

    /// <https://url.spec.whatwg.org/#dom-url-pathname>
    pub(crate) fn set_pathname(&self, value: USVString) {
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        // Step 1: If this’s URL has an opaque path, then return.
        if record.has_opaque_path() {
            return;
        }
        // Step 2: Empty this’s URL’s path.
        record.path = UrlPath::List(Vec::new());
        // Step 3: Basic URL parse the given value with this’s URL as url and path start state as state override.
        let _ = basic_url_parser_in_place(
            &value.to_rust_string(),
            None,
            None,
            record,
            path_start_state(),
        );
    }

    /// <https://url.spec.whatwg.org/#dom-url-search>
    pub(crate) fn search(&self) -> String {
        self.with_record(|record| {
            // Step 1: If this’s URL’s query is either null or the empty string, then return the empty string.
            // Step 2: Return U+003F (?), followed by this’s URL’s query.
            match &record.query {
                Some(query) if !query.is_empty() => format!("?{query}"),
                _ => String::new(),
            }
        })
    }

    /// <https://url.spec.whatwg.org/#dom-url-search>
    pub(crate) fn set_search(&self, value: USVString) {
        let value = value.to_rust_string();
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        // Step 1: Let url be this’s URL.
        // Step 2: If the given value is the empty string, then set url’s query to null, empty this’s query object’s list, and return.
        if value.is_empty() {
            record.query = None;
            state.list.clear();
            return;
        }
        // Step 3: Let input be the given value with a single leading U+003F (?) removed, if any.
        let input = value.strip_prefix('?').unwrap_or(&value);
        // Step 4: Set url’s query to the empty string.
        record.query = Some(String::new());
        // Step 5: Basic URL parse input with url as url and query state as state override.
        let _ = basic_url_parser_in_place(input, None, None, record, query_state());
        // Step 6: Set this’s query object’s list to the result of parsing url’s query.
        let query = record.query.clone().unwrap_or_default();
        state.list = parse_urlencoded_string(&query);
    }

    /// <https://url.spec.whatwg.org/#dom-url-searchparams>
    pub(crate) fn search_params(
        &self,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<UrlSearchParams, Types> {
        // The searchParams getter steps are to return this’s query object.
        self.query_object
            .get(ec)
            .ok_or_else(|| ec.new_type_error("URL is missing its query object"))
    }

    /// <https://url.spec.whatwg.org/#dom-url-hash>
    pub(crate) fn hash(&self) -> String {
        self.with_record(|record| {
            // Step 1: If this’s URL’s fragment is either null or the empty string, then return the empty string.
            // Step 2: Return U+0023 (#), followed by this’s URL’s fragment.
            match &record.fragment {
                Some(fragment) if !fragment.is_empty() => format!("#{fragment}"),
                _ => String::new(),
            }
        })
    }

    /// <https://url.spec.whatwg.org/#dom-url-hash>
    pub(crate) fn set_hash(&self, value: USVString) {
        let value = value.to_rust_string();
        let mut state = self.state.borrow_mut();
        let record = state.record.as_mut().expect("a URL always has a record");
        // Step 1: If the given value is the empty string, then set this’s URL’s fragment to null and return.
        if value.is_empty() {
            record.fragment = None;
            return;
        }
        // Step 2: Let input be the given value with a single leading U+0023 (#) removed, if any.
        let input = value.strip_prefix('#').unwrap_or(&value);
        // Step 3: Set this’s URL’s fragment to the empty string.
        record.fragment = Some(String::new());
        // Step 4: Basic URL parse input with this’s URL as url and fragment state as state override.
        let _ = basic_url_parser_in_place(input, None, None, record, fragment_state());
    }
}
