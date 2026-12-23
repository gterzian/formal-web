//! <https://url.spec.whatwg.org/#urls>

use ipc_messages::origin::Origin;

use crate::infra::{ascii_case_insensitive_match, ascii_lowercase};
use crate::url::host::{Host, host_serializer};
use crate::url::parser::basic_url_parser;
use crate::url::percent_encode::{PercentEncodeSet, utf8_percent_encode};

/// <https://url.spec.whatwg.org/#concept-url-path>
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UrlPath {
    Opaque(String),
    List(Vec<String>),
}

/// <https://url.spec.whatwg.org/#concept-url>
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UrlRecord {
    /// <https://url.spec.whatwg.org/#concept-url-scheme>
    pub(crate) scheme: String,
    /// <https://url.spec.whatwg.org/#concept-url-username>
    pub(crate) username: String,
    /// <https://url.spec.whatwg.org/#concept-url-password>
    pub(crate) password: String,
    /// <https://url.spec.whatwg.org/#concept-url-host>
    pub(crate) host: Option<Host>,
    /// <https://url.spec.whatwg.org/#concept-url-port>
    pub(crate) port: Option<u16>,
    /// <https://url.spec.whatwg.org/#concept-url-path>
    pub(crate) path: UrlPath,
    /// <https://url.spec.whatwg.org/#concept-url-query>
    pub(crate) query: Option<String>,
    /// <https://url.spec.whatwg.org/#concept-url-fragment>
    pub(crate) fragment: Option<String>,
}

impl Default for UrlRecord {
    fn default() -> Self {
        Self {
            scheme: String::new(),
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: UrlPath::List(Vec::new()),
            query: None,
            fragment: None,
        }
    }
}

/// <https://url.spec.whatwg.org/#special-scheme>
pub(crate) fn is_special_scheme(scheme: &str) -> bool {
    matches!(scheme, "ftp" | "file" | "http" | "https" | "ws" | "wss")
}

/// <https://url.spec.whatwg.org/#default-port>
pub(crate) fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "ftp" => Some(21),
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

impl UrlRecord {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// <https://url.spec.whatwg.org/#is-special>
    pub(crate) fn is_special(&self) -> bool {
        // A URL is special if its scheme is a special scheme. A URL is not special if its scheme is not a special scheme.
        is_special_scheme(&self.scheme)
    }

    /// <https://url.spec.whatwg.org/#include-credentials>
    pub(crate) fn includes_credentials(&self) -> bool {
        // A URL includes credentials if its username or password is not the empty string.
        !self.username.is_empty() || !self.password.is_empty()
    }

    /// <https://url.spec.whatwg.org/#url-opaque-path>
    pub(crate) fn has_opaque_path(&self) -> bool {
        // A URL has an opaque path if its path is a URL path segment.
        matches!(self.path, UrlPath::Opaque(_))
    }

    /// <https://url.spec.whatwg.org/#cannot-have-a-username-password-port>
    pub(crate) fn cannot_have_a_username_password_port(&self) -> bool {
        // A URL cannot have a username/password/port if its host is null or the empty string, or its scheme is "file".
        self.host.is_none() || matches!(self.host, Some(Host::Empty)) || self.scheme == "file"
    }

    /// <https://url.spec.whatwg.org/#set-the-username>
    pub(crate) fn set_the_username(&mut self, username: &str) {
        // Step 1: Set url’s username to the result of running UTF-8 percent-encode on the given username using the userinfo percent-encode set.
        self.username = utf8_percent_encode(username, PercentEncodeSet::Userinfo);
    }

    /// <https://url.spec.whatwg.org/#set-the-password>
    pub(crate) fn set_the_password(&mut self, password: &str) {
        // Step 1: Set url’s password to the result of running UTF-8 percent-encode on the given password using the userinfo percent-encode set.
        self.password = utf8_percent_encode(password, PercentEncodeSet::Userinfo);
    }

    /// <https://url.spec.whatwg.org/#shorten-a-urls-path>
    pub(crate) fn shorten_path(&mut self) {
        // Step 1: Assert: url does not have an opaque path.
        assert!(
            !self.has_opaque_path(),
            "shorten a URL's path requires a list path"
        );
        // Step 2: Let path be url’s path.
        let UrlPath::List(path) = &mut self.path else {
            unreachable!("asserted list path");
        };
        // Step 3: If url’s scheme is "file", path’s size is 1, and path[0] is a normalized Windows drive letter, then return.
        if self.scheme == "file" && path.len() == 1 && is_normalized_windows_drive_letter(&path[0])
        {
            return;
        }
        // Step 4: Remove path’s last item, if any.
        path.pop();
    }

    /// <https://url.spec.whatwg.org/#url-path-serializer>
    pub(crate) fn path_serializer(&self) -> String {
        // Step 1: Let path be urlOrPath’s path if urlOrPath is a URL; otherwise urlOrPath.
        // Step 2: If path is a URL path segment, then return path.
        if let UrlPath::Opaque(segment) = &self.path {
            return segment.clone();
        }
        let UrlPath::List(path) = &self.path else {
            unreachable!("opaque handled above");
        };
        // Step 3: Let output be the empty string.
        let mut output = String::new();
        // Step 4: For each segment of path: append U+002F (/) followed by segment to output.
        for segment in path {
            output.push('/');
            output.push_str(segment);
        }
        // Step 5: Return output.
        output
    }

    /// <https://url.spec.whatwg.org/#concept-url-serializer>
    pub(crate) fn serializer(&self, exclude_scheme: bool, exclude_fragment: bool) -> String {
        // Step 1: Let output be the empty string.
        let mut output = String::new();
        // Step 2: If exclude scheme is false, then append url’s scheme, followed by U+003A (:), to output.
        if !exclude_scheme {
            output.push_str(&self.scheme);
            output.push(':');
        }
        // Step 3: If url’s host is non-null:
        if let Some(host) = &self.host {
            // Step 3.1: Append "//" to output.
            output.push_str("//");
            // Step 3.2: If url includes credentials, then:
            if self.includes_credentials() {
                // Step 3.2.1: Append url’s username to output.
                output.push_str(&self.username);
                // Step 3.2.2: If url’s password is not the empty string, then append U+003A (:), followed by url’s password, to output.
                if !self.password.is_empty() {
                    output.push(':');
                    output.push_str(&self.password);
                }
                // Step 3.2.3: Append U+0040 (@) to output.
                output.push('@');
            }
            // Step 3.3: Append url’s host, serialized, to output.
            output.push_str(&host_serializer(host));
            // Step 3.4: If url’s port is non-null, append U+003A (:) followed by url’s port, serialized, to output.
            if let Some(port) = self.port {
                output.push(':');
                output.push_str(&port.to_string());
            }
        }
        // Step 4: If url’s host is null, url does not have an opaque path, url’s path’s size is greater than 1, and url’s path[0] is the empty string, then append U+002F (/) followed by U+002E (.) to output.
        if self.host.is_none()
            && !self.has_opaque_path()
            && let UrlPath::List(path) = &self.path
            && path.len() > 1
            && path[0].is_empty()
        {
            output.push_str("/.");
        }
        // Step 5: Append the result of URL path serializing url to output.
        output.push_str(&self.path_serializer());
        // Step 6: If url’s query is non-null, append U+003F (?), followed by url’s query, to output.
        if let Some(query) = &self.query {
            output.push('?');
            output.push_str(query);
        }
        // Step 7: If exclude fragment is false and url’s fragment is non-null, then append U+0023 (#), followed by url’s fragment, to output.
        if !exclude_fragment && let Some(fragment) = &self.fragment {
            output.push('#');
            output.push_str(fragment);
        }
        // Step 8: Return output.
        output
    }

    /// <https://url.spec.whatwg.org/#concept-url-origin>
    pub(crate) fn origin(&self) -> Origin {
        // Switching on url’s scheme:
        match self.scheme.as_str() {
            "blob" => {
                // If url’s blob URL entry is non-null, then return url’s blob URL entry’s environment’s origin.
                // Note: Blob URL entries are not modeled (see content/src/url/README.md).
                // Let pathURL be the result of parsing the result of URL path serializing url.
                let path = self.path_serializer();
                let Some(path_url) = basic_url_parser(&path, None, None, None, None) else {
                    // If pathURL is failure, then return a new opaque origin.
                    return Origin::opaque();
                };
                // If pathURL’s scheme is "http", "https", or "file", then return pathURL’s origin.
                if matches!(path_url.scheme.as_str(), "http" | "https" | "file") {
                    return path_url.origin();
                }
                // Return a new opaque origin.
                Origin::opaque()
            }
            "ftp" | "http" | "https" | "ws" | "wss" => {
                // Return the tuple origin (url’s scheme, url’s host, url’s port, null).
                let host = self
                    .host
                    .as_ref()
                    .map(host_serializer)
                    .expect("a special URL has a host");
                Origin::Tuple {
                    scheme: self.scheme.clone(),
                    host,
                    port: self.port,
                }
            }
            "file" => {
                // Unfortunate as it is, this is left as an exercise to the reader. When in doubt, return a new opaque origin.
                Origin::opaque()
            }
            _ => {
                // Return a new opaque origin.
                Origin::opaque()
            }
        }
    }
}

/// <https://url.spec.whatwg.org/#single-dot-path-segment>
pub(crate) fn is_single_dot_path_segment(segment: &str) -> bool {
    // A single-dot URL path segment is a URL path segment that is "." or an ASCII case-insensitive match for "%2e".
    segment == "." || ascii_case_insensitive_match(segment, "%2e")
}

/// <https://url.spec.whatwg.org/#double-dot-path-segment>
pub(crate) fn is_double_dot_path_segment(segment: &str) -> bool {
    // A double-dot URL path segment is a URL path segment that is ".." or an ASCII case-insensitive match for ".%2e", "%2e.", or "%2e%2e".
    let lower = ascii_lowercase(segment);
    lower == ".." || lower == ".%2e" || lower == "%2e." || lower == "%2e%2e"
}

/// <https://url.spec.whatwg.org/#windows-drive-letter>
pub(crate) fn is_windows_drive_letter(value: &str) -> bool {
    // A Windows drive letter is two code points, of which the first is an ASCII alpha and the second is either U+003A (:) or U+007C (|).
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(second) = chars.next() else {
        return false;
    };
    chars.next().is_none() && first.is_ascii_alphabetic() && matches!(second, ':' | '|')
}

/// <https://url.spec.whatwg.org/#normalized-windows-drive-letter>
pub(crate) fn is_normalized_windows_drive_letter(value: &str) -> bool {
    // A normalized Windows drive letter is a Windows drive letter of which the second code point is U+003A (:).
    let mut chars = value.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(first), Some(':'), None) if first.is_ascii_alphabetic()
    )
}

/// <https://url.spec.whatwg.org/#start-with-a-windows-drive-letter>
pub(crate) fn starts_with_windows_drive_letter(input: &[char]) -> bool {
    // Step 1: its length is greater than or equal to 2
    if input.len() < 2 {
        return false;
    }
    // Step 2: its first two code points are a Windows drive letter
    if !input[0].is_ascii_alphabetic() || !matches!(input[1], ':' | '|') {
        return false;
    }
    // Step 3: its length is 2 or its third code point is U+002F (/), U+005C (\), U+003F (?), or U+0023 (#).
    input.len() == 2 || matches!(input[2], '/' | '\\' | '?' | '#')
}
