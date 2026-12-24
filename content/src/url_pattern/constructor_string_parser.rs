use js_engine::{Completion, ExecutionContext};

use crate::js::Types;

use super::internals::{
    compile_a_component, default_options, protocol_component_matches_a_special_scheme,
};
use super::pattern_parser::EncodingCallback;
use super::tokenizer::{Token, TokenType, TokenizePolicy, tokenize};
use super::url_pattern_class::UrlPatternInit;

/// <https://urlpattern.spec.whatwg.org/#constructor-string-parser>
pub(super) struct ConstructorStringParser {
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
pub(super) enum ConstructorStringParserState {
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
pub(super) fn parse_a_constructor_string(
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

pub(super) fn add_signed(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value + delta as usize
    } else {
        value.saturating_sub(delta.unsigned_abs())
    }
}

/// <https://urlpattern.spec.whatwg.org/#change-state>
pub(super) fn change_state(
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
pub(super) fn rewind(parser: &mut ConstructorStringParser) {
    // Step 1: Set parser’s token index to parser’s component start.
    parser.token_index = parser.component_start;
    // Step 2: Set parser’s token increment to 0.
    parser.token_increment = 0;
}

/// <https://urlpattern.spec.whatwg.org/#rewind-and-set-state>
pub(super) fn rewind_and_set_state(
    parser: &mut ConstructorStringParser,
    state: ConstructorStringParserState,
) {
    // Step 1: Run rewind given parser.
    rewind(parser);
    // Step 2: Set parser’s state to state.
    parser.state = state;
}

/// <https://urlpattern.spec.whatwg.org/#get-a-safe-token>
pub(super) fn get_a_safe_token(parser: &ConstructorStringParser, index: usize) -> &Token {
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
pub(super) fn is_a_non_special_pattern_char(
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

/// <https://urlpattern.spec.whatwg.org/#is-a-protocol-suffix>
pub(super) fn is_a_protocol_suffix(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and ":".
    is_a_non_special_pattern_char(parser, parser.token_index, ":")
}

/// <https://urlpattern.spec.whatwg.org/#next-is-authority-slashes>
pub(super) fn next_is_authority_slashes(parser: &ConstructorStringParser) -> bool {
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

/// <https://urlpattern.spec.whatwg.org/#is-an-identity-terminator>
pub(super) fn is_an_identity_terminator(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and "@".
    is_a_non_special_pattern_char(parser, parser.token_index, "@")
}

/// <https://urlpattern.spec.whatwg.org/#is-a-password-prefix>
pub(super) fn is_a_password_prefix(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and ":".
    is_a_non_special_pattern_char(parser, parser.token_index, ":")
}

/// <https://urlpattern.spec.whatwg.org/#is-a-port-prefix>
pub(super) fn is_a_port_prefix(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and ":".
    is_a_non_special_pattern_char(parser, parser.token_index, ":")
}

/// <https://urlpattern.spec.whatwg.org/#is-a-pathname-start>
pub(super) fn is_a_pathname_start(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and "/".
    is_a_non_special_pattern_char(parser, parser.token_index, "/")
}

/// <https://urlpattern.spec.whatwg.org/#is-a-search-prefix>
pub(super) fn is_a_search_prefix(parser: &ConstructorStringParser) -> bool {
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

/// <https://urlpattern.spec.whatwg.org/#is-a-hash-prefix>
pub(super) fn is_a_hash_prefix(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and "#".
    is_a_non_special_pattern_char(parser, parser.token_index, "#")
}

/// <https://urlpattern.spec.whatwg.org/#is-a-group-open>
pub(super) fn is_a_group_open(parser: &ConstructorStringParser) -> bool {
    // Step 1: If parser’s token list[parser’s token index]'s type is "open", then return true.
    if parser.token_list[parser.token_index].type_ == TokenType::Open {
        return true;
    }
    // Step 2: Otherwise return false.
    false
}

/// <https://urlpattern.spec.whatwg.org/#is-a-group-close>
pub(super) fn is_a_group_close(parser: &ConstructorStringParser) -> bool {
    // Step 1: If parser’s token list[parser’s token index]'s type is "close", then return true.
    if parser.token_list[parser.token_index].type_ == TokenType::Close {
        return true;
    }
    // Step 2: Otherwise return false.
    false
}

/// <https://urlpattern.spec.whatwg.org/#is-an-ipv6-open>
pub(super) fn is_an_ipv6_open(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and "[".
    is_a_non_special_pattern_char(parser, parser.token_index, "[")
}

/// <https://urlpattern.spec.whatwg.org/#is-an-ipv6-close>
pub(super) fn is_an_ipv6_close(parser: &ConstructorStringParser) -> bool {
    // Step 1: Return the result of running is a non-special pattern char given parser, parser’s token index, and "]".
    is_a_non_special_pattern_char(parser, parser.token_index, "]")
}

/// <https://urlpattern.spec.whatwg.org/#make-a-component-string>
pub(super) fn make_a_component_string(parser: &ConstructorStringParser) -> String {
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
pub(super) fn compute_protocol_matches_a_special_scheme_flag(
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
