use js_engine::{Completion, ExecutionContext};

use crate::js::Types;

/// <https://urlpattern.spec.whatwg.org/#token-type>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TokenType {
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
pub(super) struct Token {
    pub(super) type_: TokenType,
    pub(super) index: usize,
    pub(super) value: String,
}

/// <https://urlpattern.spec.whatwg.org/#tokenize-policy>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TokenizePolicy {
    Strict,
    Lenient,
}

/// <https://urlpattern.spec.whatwg.org/#tokenizer>
pub(super) struct Tokenizer {
    input: Vec<char>,
    policy: TokenizePolicy,
    token_list: Vec<Token>,
    pub(super) index: usize,
    next_index: usize,
    code_point: Option<char>,
}

/// <https://urlpattern.spec.whatwg.org/#tokenize>
pub(super) fn tokenize(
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
pub(super) fn get_the_next_code_point(tokenizer: &mut Tokenizer) {
    // Step 1: Set tokenizer’s code point to the Unicode code point in tokenizer’s input at the position indicated by tokenizer’s next index.
    tokenizer.code_point = tokenizer.input.get(tokenizer.next_index).copied();
    // Step 2: Increment tokenizer’s next index by 1.
    tokenizer.next_index += 1;
}

/// <https://urlpattern.spec.whatwg.org/#seek-and-get-the-next-code-point>
pub(super) fn seek_and_get_the_next_code_point(tokenizer: &mut Tokenizer, index: usize) {
    // Step 1: Set tokenizer’s next index to index.
    tokenizer.next_index = index;
    // Step 2: Run get the next code point given tokenizer.
    get_the_next_code_point(tokenizer);
}

/// <https://urlpattern.spec.whatwg.org/#add-a-token>
pub(super) fn add_a_token(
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
pub(super) fn add_a_token_with_default_length(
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
pub(super) fn add_a_token_with_default_position_and_length(
    tokenizer: &mut Tokenizer,
    type_: TokenType,
) {
    // Step 1: Run add a token with default length given tokenizer, type, tokenizer’s next index, and tokenizer’s index.
    add_a_token_with_default_length(tokenizer, type_, tokenizer.next_index, tokenizer.index);
}

/// <https://urlpattern.spec.whatwg.org/#process-a-tokenizing-error>
pub(super) fn process_a_tokenizing_error(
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
pub(super) fn is_a_valid_name_code_point(code_point: char, first: bool) -> bool {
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
