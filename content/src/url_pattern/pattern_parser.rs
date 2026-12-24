use js_engine::{Completion, ExecutionContext};

use crate::js::Types;

use super::canonicalization::{
    canonicalize_a_hash, canonicalize_a_hostname, canonicalize_a_password, canonicalize_a_pathname,
    canonicalize_a_port, canonicalize_a_protocol, canonicalize_a_search, canonicalize_a_username,
    canonicalize_an_ipv6_hostname, canonicalize_an_opaque_pathname,
};
use super::regular_expression::escape_a_regexp_string;
use super::tokenizer::{Token, TokenType, TokenizePolicy, tokenize};

/// <https://urlpattern.spec.whatwg.org/#full-wildcard-regexp-value>
pub(super) const FULL_WILDCARD_REGEXP_VALUE: &str = ".*";

/// <https://urlpattern.spec.whatwg.org/#encoding-callback>
#[derive(Debug, Clone, Copy)]
pub(super) enum EncodingCallback {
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
pub(super) enum PartType {
    FixedText,
    Regexp,
    SegmentWildcard,
    FullWildcard,
}

/// <https://urlpattern.spec.whatwg.org/#part-modifier>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PartModifier {
    None,
    Optional,
    ZeroOrMore,
    OneOrMore,
}

/// <https://urlpattern.spec.whatwg.org/#part>
#[derive(Debug, Clone)]
pub(super) struct Part {
    pub(super) type_: PartType,
    pub(super) value: String,
    pub(super) modifier: PartModifier,
    pub(super) name: String,
    pub(super) prefix: String,
    pub(super) suffix: String,
}

/// <https://urlpattern.spec.whatwg.org/#options>
#[derive(Debug, Clone)]
pub(super) struct Options {
    pub(super) delimiter_code_point: String,
    pub(super) prefix_code_point: String,
    pub(super) ignore_case: bool,
}

/// <https://urlpattern.spec.whatwg.org/#pattern-parser>
pub(super) struct PatternParser {
    token_list: Vec<Token>,
    encoding_callback: EncodingCallback,
    segment_wildcard_regexp: String,
    part_list: Vec<Part>,
    pending_fixed_value: String,
    pub(super) index: usize,
    next_numeric_name: usize,
}

/// <https://urlpattern.spec.whatwg.org/#parse-a-pattern-string>
pub(super) fn parse_a_pattern_string(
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
pub(super) fn generate_a_segment_wildcard_regexp(options: &Options) -> String {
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
pub(super) fn try_to_consume_a_token(
    parser: &mut PatternParser,
    type_: TokenType,
) -> Option<Token> {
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
pub(super) fn try_to_consume_a_modifier_token(parser: &mut PatternParser) -> Option<Token> {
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
pub(super) fn try_to_consume_a_regexp_or_wildcard_token(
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
pub(super) fn consume_a_required_token(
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
pub(super) fn consume_text(parser: &mut PatternParser) -> String {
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
pub(super) fn maybe_add_a_part_from_the_pending_fixed_value(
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
pub(super) fn add_a_part(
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
pub(super) fn is_a_duplicate_name(parser: &PatternParser, name: &str) -> bool {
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
