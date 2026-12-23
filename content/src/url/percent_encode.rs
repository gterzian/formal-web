//! <https://url.spec.whatwg.org/#percent-encoded-bytes>

use std::collections::VecDeque;

use crate::encoding::{Encoding, encode_or_fail, get_an_encoder, utf8_encode};

/// <https://url.spec.whatwg.org/#percent-encode-set>
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PercentEncodeSet {
    C0Control,
    Fragment,
    Query,
    SpecialQuery,
    Path,
    Userinfo,
    FormUrlencoded,
}

impl PercentEncodeSet {
    /// <https://url.spec.whatwg.org/#percent-encode-set>
    pub(crate) fn includes(self, code_point: u32) -> bool {
        let c0_control = code_point <= 0x1F || code_point > 0x7E;
        if c0_control {
            return true;
        }
        match self {
            Self::C0Control => false,
            Self::Fragment => matches!(code_point, 0x20 | 0x22 | 0x3C | 0x3E | 0x60),
            Self::Query => matches!(code_point, 0x20 | 0x22 | 0x23 | 0x3C | 0x3E),
            Self::SpecialQuery => {
                matches!(code_point, 0x20 | 0x22 | 0x23 | 0x27 | 0x3C | 0x3E)
            }
            Self::Path => matches!(
                code_point,
                0x20 | 0x22 | 0x23 | 0x3C | 0x3E | 0x3F | 0x5E | 0x60 | 0x7B | 0x7D
            ),
            Self::Userinfo => {
                matches!(
                    code_point,
                    0x20 | 0x22
                        | 0x23
                        | 0x2F
                        | 0x3A
                        | 0x3B
                        | 0x3C
                        | 0x3D
                        | 0x3E
                        | 0x3F
                        | 0x40
                        | 0x5B
                        | 0x5C
                        | 0x5D
                        | 0x5E
                        | 0x60
                        | 0x7B
                        | 0x7C
                        | 0x7D
                )
            }
            Self::FormUrlencoded => {
                matches!(
                    code_point,
                    0x20 | 0x21 | 0x22 | 0x23 | 0x24
                        ..=0x29
                            | 0x2B
                            | 0x2C
                            | 0x2F
                            | 0x3A
                            | 0x3B
                            | 0x3C
                            | 0x3D
                            | 0x3E
                            | 0x3F
                            | 0x40
                            | 0x5B
                            | 0x5C
                            | 0x5D
                            | 0x5E
                            | 0x60
                            | 0x7B
                            | 0x7C
                            | 0x7D
                            | 0x7E
                )
            }
        }
    }
}

/// <https://url.spec.whatwg.org/#percent-encode>
pub(crate) fn percent_encode(byte: u8) -> String {
    // To percent-encode byte (a byte), return a string consisting of U+0025 (%), followed by two ASCII upper hex digits representing byte.
    format!("%{byte:02X}")
}

/// <https://url.spec.whatwg.org/#percent-decode>
pub(crate) fn percent_decode_bytes(input: &[u8]) -> Vec<u8> {
    // Step 1: Let output be an empty byte sequence.
    let mut output = Vec::with_capacity(input.len());
    // Step 2: For each byte byte in input:
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        // Step 2.1: If byte is not 0x25 (%), then append byte to output.
        if byte != 0x25 {
            output.push(byte);
            index += 1;
            continue;
        }
        // Step 2.2: Otherwise, if byte is 0x25 (%) and the next two bytes after byte in input are not in the ranges 0x30 (0) to 0x39 (9), 0x41 (A) to 0x46 (F), and 0x61 (a) to 0x66 (f), all inclusive, append byte to output.
        let next_two = input.get(index + 1..index + 3);
        let valid =
            next_two.is_some_and(|pair| pair[0].is_ascii_hexdigit() && pair[1].is_ascii_hexdigit());
        if !valid {
            output.push(byte);
            index += 1;
            continue;
        }
        let pair = &input[index + 1..index + 3];
        // Step 2.3: Otherwise:
        // Step 2.3.1: Let bytePoint be the two bytes after byte in input, decoded, and then interpreted as a hexadecimal number.
        let high = (pair[0] as char).to_digit(16).expect("validated hex digit");
        let low = (pair[1] as char).to_digit(16).expect("validated hex digit");
        let byte_point = (high * 16 + low) as u8;
        // Step 2.3.2: Append a byte whose value is bytePoint to output.
        output.push(byte_point);
        // Step 2.3.3: Skip the next two bytes in input.
        index += 3;
    }
    // Step 3: Return output.
    output
}

/// <https://url.spec.whatwg.org/#string-percent-decode>
pub(crate) fn percent_decode(input: &str) -> Vec<u8> {
    // Step 1: Let bytes be the UTF-8 encoding of input.
    let bytes = utf8_encode(input);
    // Step 2: Return the percent-decoding of bytes.
    percent_decode_bytes(&bytes)
}

/// <https://url.spec.whatwg.org/#string-percent-encode-after-encoding>
pub(crate) fn percent_encode_after_encoding(
    encoding: Encoding,
    input: &str,
    percent_encode_set: PercentEncodeSet,
) -> String {
    // Step 1: Assert: encoding is UTF-8 or percentEncodeSet is special-query percent-encode set or application/x-www-form-urlencoded percent-encode set.
    assert!(
        encoding == encoding_rs::UTF_8
            || matches!(
                percent_encode_set,
                PercentEncodeSet::SpecialQuery | PercentEncodeSet::FormUrlencoded
            ),
        "percent-encode set requires UTF-8"
    );
    // Step 2: Let spaceAsPlus be true if percentEncodeSet is application/x-www-form-urlencoded percent-encode set; otherwise false.
    let space_as_plus = percent_encode_set == PercentEncodeSet::FormUrlencoded;
    // Step 3: Let encoder be the result of getting an encoder from encoding.
    let mut encoder = get_an_encoder(encoding);
    // Step 4: Let inputQueue be input converted to an I/O queue.
    let mut input_queue: VecDeque<Option<u32>> =
        input.chars().map(|scalar| Some(scalar as u32)).collect();
    input_queue.push_back(None);
    // Step 5: Let output be the empty string.
    let mut output = String::new();
    // Step 6: Let potentialError be 0.
    let mut potential_error = Some(0);
    // Step 7: While potentialError is non-null:
    while potential_error.is_some() {
        // Step 7.1: Let encodeOutput be an empty I/O queue.
        let mut encode_output: Vec<u8> = Vec::new();
        // Step 7.2: Set potentialError to the result of running encode or fail with inputQueue, encoder, and encodeOutput.
        potential_error = encode_or_fail(&mut input_queue, &mut encoder, &mut encode_output);
        // Step 7.3: For each byte of encodeOutput converted to a byte sequence:
        for byte in encode_output {
            // Step 7.3.1: If spaceAsPlus is true and byte is 0x20 (SP), then append U+002B (+) to output and continue.
            if space_as_plus && byte == 0x20 {
                output.push('+');
                continue;
            }
            // Step 7.3.2: Let isomorph be a code point whose value is byte’s value.
            let isomorph = u32::from(byte);
            // Step 7.3.3: Assert: percentEncodeSet includes all non-ASCII code points.
            // Step 7.3.4: If isomorph is not in percentEncodeSet, then append isomorph to output.
            if !percent_encode_set.includes(isomorph) {
                output.push(char::from(byte));
                continue;
            }
            // Step 7.3.5: Otherwise, percent-encode byte and append the result to output.
            output.push_str(&percent_encode(byte));
        }
        // Step 7.4: If potentialError is non-null, then append "%26%23", followed by the shortest sequence of ASCII digits representing potentialError in base ten, followed by "%3B", to output.
        if let Some(potential_error) = potential_error {
            output.push_str("%26%23");
            output.push_str(&potential_error.to_string());
            output.push_str("%3B");
        }
    }
    // Step 8: Return output.
    output
}

/// <https://url.spec.whatwg.org/#utf-8-percent-encode>
pub(crate) fn utf8_percent_encode_char(code_point: char, set: PercentEncodeSet) -> String {
    // To UTF-8 percent-encode scalarValue (a scalar value) given percentEncodeSet, return the result of running percent-encode after encoding with UTF-8, scalarValue as a string, and percentEncodeSet.
    let mut buffer = [0u8; 4];
    let encoded = code_point.encode_utf8(&mut buffer);
    percent_encode_after_encoding(encoding_rs::UTF_8, encoded, set)
}

/// <https://url.spec.whatwg.org/#string-utf-8-percent-encode>
pub(crate) fn utf8_percent_encode(input: &str, set: PercentEncodeSet) -> String {
    // To UTF-8 percent-encode input (a scalar value string) given percentEncodeSet, return the result of running percent-encode after encoding with UTF-8, input, and percentEncodeSet.
    percent_encode_after_encoding(encoding_rs::UTF_8, input, set)
}
