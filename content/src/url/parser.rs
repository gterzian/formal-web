//! <https://url.spec.whatwg.org/#parsing>

use crate::encoding::Encoding;
use crate::url::host::{Host, host_parser};
use crate::url::percent_encode::{
    PercentEncodeSet, percent_encode_after_encoding, utf8_percent_encode_char,
};
use crate::url::url_record::{
    UrlPath, UrlRecord, default_port, is_double_dot_path_segment,
    is_normalized_windows_drive_letter, is_single_dot_path_segment, is_special_scheme,
    is_url_code_point, is_windows_drive_letter, starts_with_windows_drive_letter,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

/// <https://url.spec.whatwg.org/#concept-basic-url-parser>
pub(crate) fn basic_url_parser(
    input: &str,
    base: Option<&UrlRecord>,
    encoding: Option<Encoding>,
    existing_url: Option<&mut UrlRecord>,
    state_override: Option<State>,
) -> Option<UrlRecord> {
    // Step 1: If url is not given:
    let (url, trimmed_input) = match existing_url {
        Some(url) => (url.clone(), input),
        None => {
            // Step 1.1: Set url to a new URL.
            let url = UrlRecord::new();
            // Step 1.2: If input contains any leading or trailing C0 control or space, invalid-URL-unit validation error.
            // Step 1.3: Remove any leading and trailing C0 control or space from input.
            let trimmed = input.trim_matches(|c: char| c <= ' ');
            (url, trimmed)
        }
    };
    // Step 2: If input contains any ASCII tab or newline, invalid-URL-unit validation error.
    // Step 3: Remove all ASCII tab or newline from input.
    let cleaned: String = trimmed_input
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    run_basic_url_parser(&cleaned, base, encoding, url, state_override).ok()
}

fn run_basic_url_parser(
    input: &str,
    base: Option<&UrlRecord>,
    encoding: Option<Encoding>,
    mut url: UrlRecord,
    state_override: Option<State>,
) -> Result<UrlRecord, Box<UrlRecord>> {
    let chars: Vec<char> = input.chars().collect();
    // Step 4: Let state be state override if given, or scheme start state otherwise.
    let mut state = state_override.unwrap_or(State::SchemeStart);
    // Step 5: Set encoding to the result of getting an output encoding from encoding.
    let mut encoding = encoding.unwrap_or(encoding_rs::UTF_8).output_encoding();
    // Step 6: Let buffer be the empty string.
    let mut buffer = String::new();
    // Step 7: Let atSignSeen, insideBrackets, and passwordTokenSeen be false.
    let mut at_sign_seen = false;
    let mut inside_brackets = false;
    let mut password_token_seen = false;
    // Step 8: Let pointer be a pointer for input.
    let mut pointer: isize = 0;

    // Step 9: Keep running the following state machine by switching on state. If after a run pointer points to the EOF code point, go to the next step. Otherwise, increase pointer by 1 and continue with the state machine.
    loop {
        let c: Option<char> = if pointer >= 0 && (pointer as usize) < chars.len() {
            Some(chars[pointer as usize])
        } else {
            None
        };
        let remaining_starts_with = |prefix: &str| remaining_starts_with(&chars, pointer, prefix);
        match state {
            State::SchemeStart => {
                // Step 9.1: If c is an ASCII alpha, append c, lowercased, to buffer, and set state to scheme state.
                if c.is_some_and(|ch| ch.is_ascii_alphabetic()) {
                    let ch = c.unwrap();
                    buffer.push(ch.to_ascii_lowercase());
                    state = State::Scheme;
                } else if state_override.is_none() {
                    // Step 9.2: Otherwise, if state override is not given, set state to no scheme state and decrease pointer by 1.
                    state = State::NoScheme;
                    pointer -= 1;
                } else {
                    // Step 9.3: Otherwise, return failure. This indication of failure is used exclusively by the Location object’s protocol setter.
                    return Err(Box::new(url));
                }
            }
            State::Scheme => {
                // Step 9.4: If c is an ASCII alphanumeric, U+002B (+), U+002D (-), or U+002E (.), append c, lowercased, to buffer.
                if c.is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')) {
                    buffer.push(c.unwrap().to_ascii_lowercase());
                } else if c == Some(':') {
                    // Step 9.5: Otherwise, if c is U+003A (:), then:
                    if state_override.is_some() {
                        // Step 9.5.1: If state override is given, then:
                        // Step 9.5.1.1: If url’s scheme is a special scheme and buffer is not a special scheme, then return.
                        if url.is_special() && !is_special_scheme(&buffer) {
                            return Ok(url);
                        }
                        // Step 9.5.1.2: If url’s scheme is not a special scheme and buffer is a special scheme, then return.
                        if !url.is_special() && is_special_scheme(&buffer) {
                            return Ok(url);
                        }
                        // Step 9.5.1.3: If url includes credentials or has a non-null port, and buffer is "file", then return.
                        if (url.includes_credentials() || url.port.is_some()) && buffer == "file" {
                            return Ok(url);
                        }
                        // Step 9.5.1.4: If url’s scheme is "file" and its host is an empty host, then return.
                        if url.scheme == "file" && matches!(url.host, Some(Host::Empty)) {
                            return Ok(url);
                        }
                    }
                    // Step 9.5.2: Set url’s scheme to buffer.
                    url.scheme = buffer.clone();
                    // Step 9.5.3: If state override is given, then:
                    if state_override.is_some() {
                        // Step 9.5.3.1: If url’s port is url’s scheme’s default port, then set url’s port to null.
                        if url.port.is_some() && url.port == default_port(&url.scheme) {
                            url.port = None;
                        }
                        // Step 9.5.3.2: Return.
                        return Ok(url);
                    }
                    // Step 9.5.4: Set buffer to the empty string.
                    buffer.clear();
                    // Step 9.5.5: If url’s scheme is "file", then:
                    if url.scheme == "file" {
                        // Step 9.5.5.1: If remaining does not start with "//", special-scheme-missing-following-solidus validation error.
                        // Step 9.5.5.2: Set state to file state.
                        state = State::File;
                    } else if url.is_special() && base.is_some_and(|base| base.scheme == url.scheme)
                    {
                        // Step 9.5.6: Otherwise, if url is special, base is non-null, and base’s scheme is url’s scheme:
                        // Step 9.5.6.1: Assert: base is special (and therefore does not have an opaque path).
                        // Step 9.5.6.2: Set state to special relative or authority state.
                        state = State::SpecialRelativeOrAuthority;
                    } else if url.is_special() {
                        // Step 9.5.7: Otherwise, if url is special, set state to special authority slashes state.
                        state = State::SpecialAuthoritySlashes;
                    } else if remaining_starts_with("/") {
                        // Step 9.5.8: Otherwise, if remaining starts with an U+002F (/), set state to path or authority state and increase pointer by 1.
                        state = State::PathOrAuthority;
                        pointer += 1;
                    } else {
                        // Step 9.5.9: Otherwise, set url’s path to the empty string and set state to opaque path state.
                        url.path = UrlPath::Opaque(String::new());
                        state = State::OpaquePath;
                    }
                } else if state_override.is_none() {
                    // Step 9.6: Otherwise, if state override is not given, set buffer to the empty string, state to no scheme state, and start over (from the first code point in input).
                    buffer.clear();
                    state = State::NoScheme;
                    pointer = -1;
                } else {
                    // Step 9.7: Otherwise, return failure. This indication of failure is used exclusively by the Location object’s protocol setter. Furthermore, the non-failure termination earlier in this state is an intentional difference for defining that setter.
                    return Err(Box::new(url));
                }
            }
            State::NoScheme => {
                // Step 9.8: If base is null, or base has an opaque path and c is not U+0023 (#), missing-scheme-non-relative-URL validation error, return failure.
                let Some(base) = base else {
                    return Err(Box::new(url));
                };
                if base.has_opaque_path() && c != Some('#') {
                    return Err(Box::new(url));
                }
                // Step 9.9: Otherwise, if base has an opaque path and c is U+0023 (#), set url’s scheme to base’s scheme, url’s path to base’s path, url’s query to base’s query, url’s fragment to the empty string, and set state to fragment state.
                if base.has_opaque_path() && c == Some('#') {
                    url.scheme = base.scheme.clone();
                    url.path = base.path.clone();
                    url.query = base.query.clone();
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if base.scheme != "file" {
                    // Step 9.10: Otherwise, if base’s scheme is not "file", set state to relative state and decrease pointer by 1.
                    state = State::Relative;
                    pointer -= 1;
                } else {
                    // Step 9.11: Otherwise, set state to file state and decrease pointer by 1.
                    state = State::File;
                    pointer -= 1;
                }
            }
            State::SpecialRelativeOrAuthority => {
                // Step 9.12: If c is U+002F (/) and remaining starts with U+002F (/), then set state to special authority ignore slashes state and increase pointer by 1.
                if c == Some('/') && remaining_starts_with("/") {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                } else {
                    // Step 9.13: Otherwise, special-scheme-missing-following-solidus validation error, set state to relative state and decrease pointer by 1.
                    state = State::Relative;
                    pointer -= 1;
                }
            }
            State::PathOrAuthority => {
                // Step 9.14: If c is U+002F (/), then set state to authority state.
                if c == Some('/') {
                    state = State::Authority;
                } else {
                    // Step 9.15: Otherwise, set state to path state, and decrease pointer by 1.
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::Relative => {
                // Step 9.16: Assert: base’s scheme is not "file".
                let base = base.expect("relative state has a base");
                assert!(base.scheme != "file", "relative state base is not file");
                // Step 9.17: Set url’s scheme to base’s scheme.
                url.scheme = base.scheme.clone();
                // Step 9.18: If c is U+002F (/), then set state to relative slash state.
                if c == Some('/') {
                    state = State::RelativeSlash;
                } else if url.is_special() && c == Some('\\') {
                    // Step 9.19: Otherwise, if url is special and c is U+005C (\), invalid-reverse-solidus validation error, set state to relative slash state.
                    state = State::RelativeSlash;
                } else {
                    // Step 9.20: Otherwise:
                    // Step 9.20.1: Set url’s username to base’s username, url’s password to base’s password, url’s host to base’s host, url’s port to base’s port, url’s path to a clone of base’s path, and url’s query to base’s query.
                    url.username = base.username.clone();
                    url.password = base.password.clone();
                    url.host = base.host.clone();
                    url.port = base.port;
                    url.path = base.path.clone();
                    url.query = base.query.clone();
                    // Step 9.20.2: If c is U+003F (?), then set url’s query to the empty string, and state to query state.
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    } else if c == Some('#') {
                        // Step 9.20.3: Otherwise, if c is U+0023 (#), set url’s fragment to the empty string and state to fragment state.
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    } else if c.is_some() {
                        // Step 9.20.4: Otherwise, if c is not the EOF code point:
                        // Step 9.20.4.1: Set url’s query to null.
                        url.query = None;
                        // Step 9.20.4.2: Shorten url’s path.
                        url.shorten_path();
                        // Step 9.20.4.3: Set state to path state and decrease pointer by 1.
                        state = State::Path;
                        pointer -= 1;
                    }
                }
            }
            State::RelativeSlash => {
                let base = base.expect("relative slash state has a base");
                // Step 9.21: If url is special and c is U+002F (/) or U+005C (\), then:
                if url.is_special() && matches!(c, Some('/') | Some('\\')) {
                    // Step 9.21.1: If c is U+005C (\), invalid-reverse-solidus validation error.
                    // Step 9.21.2: Set state to special authority ignore slashes state.
                    state = State::SpecialAuthorityIgnoreSlashes;
                } else if c == Some('/') {
                    // Step 9.22: Otherwise, if c is U+002F (/), then set state to authority state.
                    state = State::Authority;
                } else {
                    // Step 9.23: Otherwise, set url’s username to base’s username, url’s password to base’s password, url’s host to base’s host, url’s port to base’s port, state to path state, and then, decrease pointer by 1.
                    url.username = base.username.clone();
                    url.password = base.password.clone();
                    url.host = base.host.clone();
                    url.port = base.port;
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::SpecialAuthoritySlashes => {
                // Step 9.24: If c is U+002F (/) and remaining starts with U+002F (/), then set state to special authority ignore slashes state and increase pointer by 1.
                if c == Some('/') && remaining_starts_with("/") {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                } else {
                    // Step 9.25: Otherwise, special-scheme-missing-following-solidus validation error, set state to special authority ignore slashes state and decrease pointer by 1.
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer -= 1;
                }
            }
            State::SpecialAuthorityIgnoreSlashes => {
                // Step 9.26: If c is neither U+002F (/) nor U+005C (\), then set state to authority state and decrease pointer by 1.
                if !matches!(c, Some('/') | Some('\\')) {
                    state = State::Authority;
                    pointer -= 1;
                } else {
                    // Step 9.27: Otherwise, special-scheme-missing-following-solidus validation error.
                }
            }
            State::Authority => {
                // Step 9.28: If c is U+0040 (@), then:
                if c == Some('@') {
                    // Step 9.28.1: Invalid-credentials validation error.
                    // Step 9.28.2: If atSignSeen is true, then prepend "%40" to buffer.
                    if at_sign_seen {
                        buffer.insert_str(0, "%40");
                    }
                    // Step 9.28.3: Set atSignSeen to true.
                    at_sign_seen = true;
                    // Step 9.28.4: For each codePoint in buffer:
                    for code_point in buffer.chars() {
                        // Step 9.28.4.1: If codePoint is U+003A (:) and passwordTokenSeen is false, then set passwordTokenSeen to true and continue.
                        if code_point == ':' && !password_token_seen {
                            password_token_seen = true;
                            continue;
                        }
                        // Step 9.28.4.2: Let encodedCodePoints be the result of running UTF-8 percent-encode codePoint using the userinfo percent-encode set.
                        let encoded =
                            utf8_percent_encode_char(code_point, PercentEncodeSet::Userinfo);
                        // Step 9.28.4.3: If passwordTokenSeen is true, then append encodedCodePoints to url’s password.
                        if password_token_seen {
                            url.password.push_str(&encoded);
                        } else {
                            // Step 9.28.4.4: Otherwise, append encodedCodePoints to url’s username.
                            url.username.push_str(&encoded);
                        }
                    }
                    // Step 9.28.5: Set buffer to the empty string.
                    buffer.clear();
                } else if c.is_none()
                    || matches!(c, Some('/') | Some('?') | Some('#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    // Step 9.29: Otherwise, if one of the following is true: c is the EOF code point, U+002F (/), U+003F (?), or U+0023 (#) url is special and c is U+005C (\) then:
                    // Step 9.29.1: If atSignSeen is true and buffer is the empty string, host-missing validation error, return failure.
                    if at_sign_seen && buffer.is_empty() {
                        return Err(Box::new(url));
                    }
                    // Step 9.29.2: Decrease pointer by buffer’s code point length + 1, set buffer to the empty string, and set state to host state.
                    pointer -= buffer.chars().count() as isize + 1;
                    buffer.clear();
                    state = State::Host;
                } else {
                    // Step 9.30: Otherwise, append c to buffer.
                    buffer.push(c.expect("c is not EOF in authority state"));
                }
            }
            State::Host | State::Hostname => {
                // Step 9.31: If state override is given and url’s scheme is "file", then decrease pointer by 1 and set state to file host state.
                if state_override.is_some() && url.scheme == "file" {
                    pointer -= 1;
                    state = State::FileHost;
                } else if c == Some(':') && !inside_brackets {
                    // Step 9.32: Otherwise, if c is U+003A (:) and insideBrackets is false:
                    // Step 9.32.1: If buffer is the empty string, host-missing validation error, return failure.
                    if buffer.is_empty() {
                        return Err(Box::new(url));
                    }
                    // Step 9.32.2: If state override is given and state override is hostname state, then return failure.
                    if state_override == Some(State::Hostname) {
                        return Err(Box::new(url));
                    }
                    // Step 9.32.3: Let host be the result of host parsing buffer with url is not special.
                    let Some(host) = host_parser(&buffer, !url.is_special()) else {
                        return Err(Box::new(url));
                    };
                    // Step 9.32.4: If host is failure, then return failure.
                    // Step 9.32.5: Set url’s host to host, buffer to the empty string, and state to port state.
                    url.host = Some(host);
                    buffer.clear();
                    state = State::Port;
                } else if c.is_none()
                    || matches!(c, Some('/') | Some('?') | Some('#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    // Step 9.33: Otherwise, if one of the following is true: c is the EOF code point, U+002F (/), U+003F (?), or U+0023 (#) url is special and c is U+005C (\) then decrease pointer by 1, and:
                    pointer -= 1;
                    // Step 9.33.1: If url is special and buffer is the empty string, host-missing validation error, return failure.
                    if url.is_special() && buffer.is_empty() {
                        return Err(Box::new(url));
                    }
                    // Step 9.33.2: Otherwise, if state override is given, buffer is the empty string, and either url includes credentials or url’s port is non-null, then return failure.
                    if state_override.is_some()
                        && buffer.is_empty()
                        && (url.includes_credentials() || url.port.is_some())
                    {
                        return Err(Box::new(url));
                    }
                    // Step 9.33.3: Let host be the result of host parsing buffer with url is not special.
                    let Some(host) = host_parser(&buffer, !url.is_special()) else {
                        return Err(Box::new(url));
                    };
                    // Step 9.33.4: If host is failure, then return failure.
                    // Step 9.33.5: Set url’s host to host, buffer to the empty string, and state to path start state.
                    url.host = Some(host);
                    buffer.clear();
                    state = State::PathStart;
                    // Step 9.33.6: If state override is given, then return.
                    if state_override.is_some() {
                        return Ok(url);
                    }
                } else if let Some(ch) = c {
                    // Step 9.34: Otherwise:
                    // Step 9.34.1: If c is U+005B ([), then set insideBrackets to true.
                    if ch == '[' {
                        inside_brackets = true;
                    }
                    // Step 9.34.2: If c is U+005D (]), then set insideBrackets to false.
                    if ch == ']' {
                        inside_brackets = false;
                    }
                    // Step 9.34.3: Append c to buffer.
                    buffer.push(ch);
                }
            }
            State::Port => {
                // Step 9.35: If c is an ASCII digit, append c to buffer.
                if c.is_some_and(|ch| ch.is_ascii_digit()) {
                    buffer.push(c.unwrap());
                } else if c.is_none()
                    || matches!(c, Some('/') | Some('?') | Some('#'))
                    || (url.is_special() && c == Some('\\'))
                    || state_override.is_some()
                {
                    // Step 9.36: Otherwise, if one of the following is true: c is the EOF code point, U+002F (/), U+003F (?), or U+0023 (#); url is special and c is U+005C (\); or state override is given, then:
                    // Step 9.36.1: If buffer is not the empty string:
                    if !buffer.is_empty() {
                        // Step 9.36.1.1: Let port be the mathematical integer value that is represented by buffer in radix-10 using ASCII digits for digits with values 0 through 9.
                        let Some(port) = buffer
                            .parse::<u32>()
                            .ok()
                            .filter(|port| *port <= u32::from(u16::MAX))
                        else {
                            return Err(Box::new(url));
                        };
                        // Step 9.36.1.2: If port is not a 16-bit unsigned integer, port-out-of-range validation error, return failure.
                        // Step 9.36.1.3: Set url’s port to null, if port is url’s scheme’s default port; otherwise to port.
                        let port = port as u16;
                        url.port = if Some(port) == default_port(&url.scheme) {
                            None
                        } else {
                            Some(port)
                        };
                        // Step 9.36.1.4: Set buffer to the empty string.
                        buffer.clear();
                        // Step 9.36.1.5: If state override is given, then return.
                        if state_override.is_some() {
                            return Ok(url);
                        }
                    }
                    // Step 9.36.2: If state override is given, then return failure.
                    if state_override.is_some() {
                        return Err(Box::new(url));
                    }
                    // Step 9.36.3: Set state to path start state and decrease pointer by 1.
                    state = State::PathStart;
                    pointer -= 1;
                } else {
                    // Step 9.37: Otherwise, port-invalid validation error, return failure.
                    return Err(Box::new(url));
                }
            }
            State::File => {
                // Step 9.38: Set url’s scheme to "file".
                url.scheme = String::from("file");
                // Step 9.39: Set url’s host to the empty string.
                url.host = Some(Host::Empty);
                // Step 9.40: If c is U+002F (/) or U+005C (\), then:
                if matches!(c, Some('/') | Some('\\')) {
                    // Step 9.40.1: If c is U+005C (\), invalid-reverse-solidus validation error.
                    // Step 9.40.2: Set state to file slash state.
                    state = State::FileSlash;
                } else if let Some(base) = base.filter(|base| base.scheme == "file") {
                    // Step 9.41: Otherwise, if base is non-null and base’s scheme is "file":
                    // Step 9.41.1: Set url’s host to base’s host, url’s path to a clone of base’s path, and url’s query to base’s query.
                    url.host = base.host.clone();
                    url.path = base.path.clone();
                    url.query = base.query.clone();
                    // Step 9.41.2: If c is U+003F (?), then set url’s query to the empty string and state to query state.
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    } else if c == Some('#') {
                        // Step 9.41.3: Otherwise, if c is U+0023 (#), set url’s fragment to the empty string and state to fragment state.
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    } else if c.is_some() {
                        // Step 9.41.4: Otherwise, if c is not the EOF code point:
                        // Step 9.41.4.1: Set url’s query to null.
                        url.query = None;
                        // Step 9.41.4.2: If the code point substring from pointer to the end of input does not start with a Windows drive letter, then shorten url’s path.
                        if !substring_starts_with_windows_drive_letter(&chars, pointer) {
                            // Step 9.41.4.3: Otherwise: This is a (platform-independent) Windows drive letter quirk.
                            // Step 9.41.4.3.1: File-invalid-Windows-drive-letter validation error.
                            // Step 9.41.4.3.2: Set url’s path to « ».
                            url.shorten_path();
                        } else {
                            url.path = UrlPath::List(Vec::new());
                        }
                        // Step 9.41.4.4: Set state to path state and decrease pointer by 1.
                        state = State::Path;
                        pointer -= 1;
                    }
                } else {
                    // Step 9.42: Otherwise, set state to path state, and decrease pointer by 1.
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileSlash => {
                // Step 9.43: If c is U+002F (/) or U+005C (\), then:
                if matches!(c, Some('/') | Some('\\')) {
                    // Step 9.43.1: If c is U+005C (\), invalid-reverse-solidus validation error.
                    // Step 9.43.2: Set state to file host state.
                    state = State::FileHost;
                } else {
                    // Step 9.44: Otherwise:
                    if let Some(base) = base.filter(|base| base.scheme == "file") {
                        // Step 9.44.1: If base is non-null and base’s scheme is "file", then:
                        // Step 9.44.1.1: Set url’s host to base’s host.
                        url.host = base.host.clone();
                        // Step 9.44.1.2: If the code point substring from pointer to the end of input does not start with a Windows drive letter and base’s path[0] is a normalized Windows drive letter, then append base’s path[0] to url’s path. This is a (platform-independent) Windows drive letter quirk.
                        if !substring_starts_with_windows_drive_letter(&chars, pointer)
                            && let UrlPath::List(base_path) = &base.path
                            && base_path
                                .first()
                                .is_some_and(|first| is_normalized_windows_drive_letter(first))
                            && let UrlPath::List(path) = &mut url.path
                        {
                            path.push(base_path[0].clone());
                        }
                    }
                    // Step 9.44.2: Set state to path state, and decrease pointer by 1.
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileHost => {
                // Step 9.45: If c is the EOF code point, U+002F (/), U+005C (\), U+003F (?), or U+0023 (#), then decrease pointer by 1 and then:
                if c.is_none() || matches!(c, Some('/') | Some('\\') | Some('?') | Some('#')) {
                    pointer -= 1;
                    // Step 9.45.1: If state override is not given and buffer is a Windows drive letter, file-invalid-Windows-drive-letter-host validation error, set state to path state. This is a (platform-independent) Windows drive letter quirk. buffer is not reset here and instead used in the path state.
                    if state_override.is_none() && is_windows_drive_letter(&buffer) {
                        state = State::Path;
                    } else if buffer.is_empty() {
                        // Step 9.45.2: Otherwise, if buffer is the empty string, then:
                        // Step 9.45.2.1: Set url’s host to the empty string.
                        url.host = Some(Host::Empty);
                        // Step 9.45.2.2: If state override is given, then return.
                        if state_override.is_some() {
                            return Ok(url);
                        }
                        // Step 9.45.2.3: Set state to path start state.
                        state = State::PathStart;
                    } else {
                        // Step 9.45.3: Otherwise, run these steps:
                        // Step 9.45.3.1: Let host be the result of host parsing buffer with url is not special.
                        let Some(mut host) = host_parser(&buffer, !url.is_special()) else {
                            return Err(Box::new(url));
                        };
                        // Step 9.45.3.2: If host is failure, then return failure.
                        // Step 9.45.3.3: If host is "localhost", then set host to the empty string.
                        if matches!(&host, Host::Domain(name) if name == "localhost") {
                            host = Host::Empty;
                        }
                        // Step 9.45.3.4: Set url’s host to host.
                        url.host = Some(host);
                        // Step 9.45.3.5: If state override is given, then return.
                        if state_override.is_some() {
                            return Ok(url);
                        }
                        // Step 9.45.3.6: Set buffer to the empty string and state to path start state.
                        buffer.clear();
                        state = State::PathStart;
                    }
                } else if let Some(ch) = c {
                    // Step 9.46: Otherwise, append c to buffer.
                    buffer.push(ch);
                }
            }
            State::PathStart => {
                // Step 9.47: If url is special, then:
                if url.is_special() {
                    // Step 9.47.1: If c is U+005C (\), invalid-reverse-solidus validation error.
                    // Step 9.47.2: Set state to path state.
                    state = State::Path;
                    // Step 9.47.3: If c is neither U+002F (/) nor U+005C (\), then decrease pointer by 1.
                    if !matches!(c, Some('/') | Some('\\')) {
                        pointer -= 1;
                    }
                } else if state_override.is_none() && c == Some('?') {
                    // Step 9.48: Otherwise, if state override is not given and c is U+003F (?), set url’s query to the empty string and state to query state.
                    url.query = Some(String::new());
                    state = State::Query;
                } else if state_override.is_none() && c == Some('#') {
                    // Step 9.49: Otherwise, if state override is not given and c is U+0023 (#), set url’s fragment to the empty string and state to fragment state.
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if c.is_some() {
                    // Step 9.50: Otherwise, if c is not the EOF code point:
                    // Step 9.50.1: Set state to path state.
                    state = State::Path;
                    // Step 9.50.2: If c is not U+002F (/), then decrease pointer by 1.
                    if c != Some('/') {
                        pointer -= 1;
                    }
                } else if state_override.is_some() && url.host.is_none() {
                    // Step 9.51: Otherwise, if state override is given and url’s host is null, append the empty string to url’s path.
                    if let UrlPath::List(path) = &mut url.path {
                        path.push(String::new());
                    }
                }
            }
            State::Path => {
                // Step 9.52: If one of the following is true: c is the EOF code point or U+002F (/) url is special and c is U+005C (\) state override is not given and c is U+003F (?) or U+0023 (#) then:
                if c.is_none()
                    || c == Some('/')
                    || (url.is_special() && c == Some('\\'))
                    || (state_override.is_none() && matches!(c, Some('?') | Some('#')))
                {
                    // Step 9.52.1: If url is special and c is U+005C (\), invalid-reverse-solidus validation error.
                    // Step 9.52.2: If buffer is a double-dot URL path segment, then:
                    if is_double_dot_path_segment(&buffer) {
                        // Step 9.52.2.1: Shorten url’s path.
                        url.shorten_path();
                        // Step 9.52.2.2: If neither c is U+002F (/), nor url is special and c is U+005C (\), append the empty string to url’s path. This means that for input /usr/.. the result is / and not a lack of a path.
                        if !(c == Some('/') || (url.is_special() && c == Some('\\')))
                            && let UrlPath::List(path) = &mut url.path
                        {
                            path.push(String::new());
                        }
                    } else if is_single_dot_path_segment(&buffer) {
                        // Step 9.52.3: Otherwise, if buffer is a single-dot URL path segment and if neither c is U+002F (/), nor url is special and c is U+005C (\), append the empty string to url’s path.
                        if !(c == Some('/') || (url.is_special() && c == Some('\\')))
                            && let UrlPath::List(path) = &mut url.path
                        {
                            path.push(String::new());
                        }
                    } else {
                        // Step 9.52.4: Otherwise, if buffer is not a single-dot URL path segment, then:
                        // Step 9.52.4.1: If url’s scheme is "file", url’s path is empty, and buffer is a Windows drive letter, then replace the second code point in buffer with U+003A (:). This is a (platform-independent) Windows drive letter quirk.
                        if url.scheme == "file"
                            && matches!(&url.path, UrlPath::List(path) if path.is_empty())
                            && is_windows_drive_letter(&buffer)
                        {
                            let mut chars = buffer.chars();
                            let first = chars.next().expect("windows drive letter has two chars");
                            buffer = format!("{first}:");
                        }
                        // Step 9.52.4.2: Append buffer to url’s path.
                        if let UrlPath::List(path) = &mut url.path {
                            path.push(buffer.clone());
                        }
                    }
                    // Step 9.52.5: Set buffer to the empty string.
                    buffer.clear();
                    // Step 9.52.6: If c is U+003F (?), then set url’s query to the empty string and state to query state.
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    }
                    // Step 9.52.7: If c is U+0023 (#), then set url’s fragment to the empty string and state to fragment state.
                    if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(c) = c {
                    // Step 9.53: Otherwise, run these steps:
                    // Step 9.53.1: If c is not a URL code point and not U+0025 (%), invalid-URL-unit validation error.
                    // Step 9.53.2: If c is U+0025 (%) and remaining does not start with two ASCII hex digits, invalid-URL-unit validation error.
                    let _ = is_url_code_point(c);
                    // Step 9.53.3: UTF-8 percent-encode c using the path percent-encode set and append the result to buffer.
                    buffer.push_str(&utf8_percent_encode_char(c, PercentEncodeSet::Path));
                }
            }
            State::OpaquePath => {
                // Step 9.54: If c is U+003F (?), then set url’s query to the empty string and state to query state.
                if c == Some('?') {
                    url.query = Some(String::new());
                    state = State::Query;
                } else if c == Some('#') {
                    // Step 9.55: Otherwise, if c is U+0023 (#), then set url’s fragment to the empty string and state to fragment state.
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if c == Some(' ') {
                    // Step 9.56: Otherwise, if c is U+0020 SPACE:
                    // Step 9.56.1: Invalid-URL-unit validation error.
                    // Step 9.56.2: If remaining starts with U+003F (?) or U+0023 (#), then append "%20" to url’s path.
                    if remaining_starts_with("?") || remaining_starts_with("#") {
                        if let UrlPath::Opaque(path) = &mut url.path {
                            path.push_str("%20");
                        }
                    } else if let UrlPath::Opaque(path) = &mut url.path {
                        // Step 9.56.3: Otherwise, append U+0020 SPACE to url’s path.
                        path.push(' ');
                    }
                } else if let Some(c) = c {
                    // Step 9.57: Otherwise, if c is not the EOF code point:
                    // Step 9.57.1: If c is not a URL code point and not U+0025 (%), invalid-URL-unit validation error.
                    // Step 9.57.2: If c is U+0025 (%) and remaining does not start with two ASCII hex digits, invalid-URL-unit validation error.
                    let _ = is_url_code_point(c);
                    // Step 9.57.3: UTF-8 percent-encode c using the C0 control percent-encode set and append the result to url’s path.
                    if let UrlPath::Opaque(path) = &mut url.path {
                        path.push_str(&utf8_percent_encode_char(c, PercentEncodeSet::C0Control));
                    }
                }
            }
            State::Query => {
                // Step 9.58: If encoding is not UTF-8 and one of the following is true: url is not special url’s scheme is "ws" or "wss" then set encoding to UTF-8.
                if !std::ptr::eq(encoding, encoding_rs::UTF_8)
                    && (!url.is_special() || matches!(url.scheme.as_str(), "ws" | "wss"))
                {
                    encoding = encoding_rs::UTF_8;
                }
                // Step 9.59: If one of the following is true: state override is not given and c is U+0023 (#) c is the EOF code point then:
                if (state_override.is_none() && c == Some('#')) || c.is_none() {
                    // Step 9.59.1: Let queryPercentEncodeSet be the special-query percent-encode set if url is special; otherwise the query percent-encode set.
                    let query_percent_encode_set = if url.is_special() {
                        PercentEncodeSet::SpecialQuery
                    } else {
                        PercentEncodeSet::Query
                    };
                    // Step 9.59.2: Percent-encode after encoding, with encoding, buffer, and queryPercentEncodeSet, and append the result to url’s query. This operation cannot be invoked code-point-for-code-point due to the stateful ISO-2022-JP encoder.
                    let encoded =
                        percent_encode_after_encoding(encoding, &buffer, query_percent_encode_set);
                    if let Some(query) = &mut url.query {
                        query.push_str(&encoded);
                    } else {
                        url.query = Some(encoded);
                    }
                    // Step 9.59.3: Set buffer to the empty string.
                    buffer.clear();
                    // Step 9.59.4: If c is U+0023 (#), then set url’s fragment to the empty string and state to fragment state.
                    if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(c) = c {
                    // Step 9.60: Otherwise, if c is not the EOF code point:
                    // Step 9.60.1: If c is not a URL code point and not U+0025 (%), invalid-URL-unit validation error.
                    // Step 9.60.2: If c is U+0025 (%) and remaining does not start with two ASCII hex digits, invalid-URL-unit validation error.
                    // Step 9.60.3: Append c to buffer.
                    buffer.push(c);
                }
            }
            State::Fragment => {
                // Step 9.61: If c is not the EOF code point, then:
                if let Some(c) = c {
                    // Step 9.61.1: If c is not a URL code point and not U+0025 (%), invalid-URL-unit validation error.
                    // Step 9.61.2: If c is U+0025 (%) and remaining does not start with two ASCII hex digits, invalid-URL-unit validation error.
                    let _ = is_url_code_point(c);
                    // Step 9.61.3: UTF-8 percent-encode c using the fragment percent-encode set and append the result to url’s fragment.
                    let encoded = utf8_percent_encode_char(c, PercentEncodeSet::Fragment);
                    url.fragment
                        .get_or_insert_with(String::new)
                        .push_str(&encoded);
                }
            }
        }
        // Step 9 (continuation): Keep running the following state machine by switching on state. If after a run pointer points to the EOF code point, go to the next step. Otherwise, increase pointer by 1 and continue with the state machine.
        if pointer >= chars.len() as isize {
            break;
        }
        pointer += 1;
    }
    // Step 10: Return url.
    Ok(url)
}

/// <https://url.spec.whatwg.org/#concept-basic-url-parser>
pub(crate) fn basic_url_parser_in_place(
    input: &str,
    base: Option<&UrlRecord>,
    encoding: Option<Encoding>,
    url: &mut UrlRecord,
    state_override: State,
) -> bool {
    let working = url.clone();
    let cleaned = {
        let mut cleaned = String::with_capacity(input.len());
        for c in input.chars() {
            if !matches!(c, '\t' | '\n' | '\r') {
                cleaned.push(c);
            }
        }
        cleaned
    };
    match run_basic_url_parser(&cleaned, base, encoding, working, Some(state_override)) {
        Ok(updated) => {
            *url = updated;
            true
        }
        Err(updated) => {
            *url = *updated;
            false
        }
    }
}

/// <https://url.spec.whatwg.org/#scheme-start-state>
pub(crate) fn scheme_start_state() -> State {
    State::SchemeStart
}

/// <https://url.spec.whatwg.org/#host-state>
pub(crate) fn host_state() -> State {
    State::Host
}

/// <https://url.spec.whatwg.org/#hostname-state>
pub(crate) fn hostname_state() -> State {
    State::Hostname
}

/// <https://url.spec.whatwg.org/#port-state>
pub(crate) fn port_state() -> State {
    State::Port
}

/// <https://url.spec.whatwg.org/#path-start-state>
pub(crate) fn path_start_state() -> State {
    State::PathStart
}

/// <https://url.spec.whatwg.org/#query-state>
pub(crate) fn query_state() -> State {
    State::Query
}

/// <https://url.spec.whatwg.org/#fragment-state>
pub(crate) fn fragment_state() -> State {
    State::Fragment
}

/// <https://url.spec.whatwg.org/#api-url-parser>
pub(crate) fn api_url_parser(input: &str, base: Option<&str>) -> Option<UrlRecord> {
    // Step 1: Let parsedBase be null.
    let mut parsed_base = None;
    // Step 2: If base is non-null:
    if let Some(base) = base {
        // Step 2.1: Set parsedBase to the result of running the basic URL parser on base.
        // Step 2.2: If parsedBase is failure, then return failure.
        parsed_base = Some(basic_url_parser(base, None, None, None, None)?);
    }
    // Step 3: Return the result of running the basic URL parser on url with parsedBase.
    basic_url_parser(input, parsed_base.as_ref(), None, None, None)
}

fn remaining_starts_with(chars: &[char], pointer: isize, prefix: &str) -> bool {
    let start = pointer + 1;
    if start < 0 {
        return false;
    }
    for (index, expected) in (start as usize..).zip(prefix.chars()) {
        if chars.get(index) != Some(&expected) {
            return false;
        }
    }
    true
}

fn substring_starts_with_windows_drive_letter(chars: &[char], pointer: isize) -> bool {
    if pointer < 0 {
        return false;
    }
    starts_with_windows_drive_letter(&chars[pointer as usize..])
}
