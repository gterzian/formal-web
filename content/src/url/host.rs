//! <https://url.spec.whatwg.org/#hosts-(domains-and-ip-addresses)>

use idna::uts46::{AsciiDenyList, DnsLength, Hyphens, Uts46};

use crate::url::percent_encode::{PercentEncodeSet, percent_decode, utf8_percent_encode};

/// <https://url.spec.whatwg.org/#concept-host>
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Host {
    Domain(String),
    Ipv4(u32),
    Ipv6([u16; 8]),
    Opaque(String),
    Empty,
}

/// <https://url.spec.whatwg.org/#forbidden-host-code-point>
pub(crate) fn is_forbidden_host_code_point(code_point: char) -> bool {
    matches!(
        code_point,
        '\0' | '\t'
            | '\n'
            | '\r'
            | ' '
            | '#'
            | '/'
            | ':'
            | '<'
            | '>'
            | '?'
            | '@'
            | '['
            | '\\'
            | ']'
            | '^'
            | '|'
    )
}

/// <https://url.spec.whatwg.org/#forbidden-domain-code-point>
pub(crate) fn is_forbidden_domain_code_point(code_point: char) -> bool {
    is_forbidden_host_code_point(code_point)
        || code_point <= '\u{001F}'
        || code_point == '%'
        || code_point == '\u{007F}'
}

/// <https://url.spec.whatwg.org/#host-parsing>
pub(crate) fn host_parser(input: &str, is_opaque: bool) -> Option<Host> {
    // Step 1: If input starts with U+005B ([), then:
    if let Some(rest) = input.strip_prefix('[') {
        // Step 1.1: If input does not end with U+005D (]), IPv6-unclosed validation error, return failure.
        let inner = rest.strip_suffix(']')?;
        // Step 1.2: Return the result of IPv6 parsing input with its leading U+005B ([) and trailing U+005D (]) removed.
        return ipv6_parser(inner).map(Host::Ipv6);
    }
    // Step 2: If isOpaque is true, then return the result of opaque-host parsing input.
    if is_opaque {
        return opaque_host_parser(input);
    }
    // Step 3: Assert: input is not the empty string.
    assert!(!input.is_empty(), "special host input is never empty");
    // Step 4: If input contains a percent-encoded byte, domain-percent-encoded validation error.
    // Step 5: Let domain be the result of running UTF-8 decode without BOM on the percent-decoding of input.
    // Note: The spec permits the "UTF-8 decode without BOM or fail" alternative
    // with an early failure return; a host that is not valid UTF-8 fails here.
    let domain = String::from_utf8(percent_decode(input)).ok()?;
    // Step 6: Let asciiDomain be the result of running domain parser with domain and false.
    let ascii_domain = domain_parser(&domain, false)?;
    // Step 7: If asciiDomain is failure, then return failure.
    // Step 8: If asciiDomain ends in a number:
    if ends_in_a_number_checker(&ascii_domain) {
        // Step 8.1: If domain is not an ASCII string, IPv4-non-ASCII-input validation error.
        // Step 8.2: Return the result of IPv4 parsing asciiDomain.
        return ipv4_parser(&ascii_domain).map(Host::Ipv4);
    }
    // Step 9: Return asciiDomain.
    Some(Host::Domain(ascii_domain))
}

/// <https://url.spec.whatwg.org/#ends-in-a-number-checker>
pub(crate) fn ends_in_a_number_checker(input: &str) -> bool {
    // Step 1: Assert: input is not the empty string.
    assert!(!input.is_empty(), "ends-in-a-number input is non-empty");
    // Step 2: Let parts be the result of strictly splitting input on U+002E (.).
    let mut parts: Vec<&str> = input.split('.').collect();
    // Step 3: If the last item in parts is the empty string, then remove the last item from parts.
    if parts.last().is_some_and(|part| part.is_empty()) {
        parts.pop();
    }
    // Step 4: Let last be the last item in parts.
    let Some(last) = parts.last().copied() else {
        return false;
    };
    // Step 5: If last is not the empty string and contains only ASCII digits, then return true.
    if !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    // Step 6: If parsing last as an IPv4 number does not return failure, then return true.
    if ipv4_number_parser(last).is_some() {
        return true;
    }
    // Step 7: Return false.
    false
}

/// <https://url.spec.whatwg.org/#concept-ipv4-parser>
pub(crate) fn ipv4_parser(input: &str) -> Option<u32> {
    // Step 1: Let parts be the result of strictly splitting input on U+002E (.).
    let mut parts: Vec<&str> = input.split('.').collect();
    // Step 2: If the last item in parts is the empty string, then:
    if parts.last().is_some_and(|part| part.is_empty()) {
        // Step 2.1: IPv4-empty-part validation error.
        // Step 2.2: If parts’s size is greater than 1, then remove the last item from parts.
        if parts.len() > 1 {
            parts.pop();
        }
    }
    // Step 3: If parts’s size is less than 4, IPv4-too-few-parts validation error.
    // Step 4: If parts’s size is greater than 4, IPv4-too-many-parts validation error, return failure.
    if parts.len() > 4 {
        return None;
    }
    // Step 5: Let numbers be an empty list.
    let mut numbers: Vec<u128> = Vec::with_capacity(parts.len());
    // Step 6: For each part of parts:
    for part in &parts {
        // Step 6.1: Let result be the result of parsing part.
        let result = ipv4_number_parser(part);
        // Step 6.2: If result is failure, IPv4-non-numeric-part validation error, return failure.
        let (number, _validation_error) = result?;
        // Step 6.3: If result[1] is true, IPv4-non-decimal-part validation error.
        // Step 6.4: Append result[0] to numbers.
        numbers.push(number);
    }
    // Step 7: If any item in numbers is greater than 255, IPv4-out-of-range-part validation error.
    // Step 8: If any but the last item in numbers is greater than 255, then return failure.
    if numbers[..numbers.len() - 1]
        .iter()
        .any(|number| *number > 255)
    {
        return None;
    }
    // Step 9: If the last item in numbers is greater than or equal to 256(5 − numbers’s size), then return failure.
    let last = *numbers.last().expect("parts is not empty");
    let limit = 256u128.pow((5 - numbers.len()) as u32);
    if last >= limit {
        return None;
    }
    // Step 10: Let ipv4 be the last item in numbers.
    let mut ipv4 = last;
    // Step 11: Remove the last item from numbers.
    numbers.pop();
    // Step 12: Let counter be 0.
    // Step 13: For each n of numbers:
    for (counter, number) in numbers.iter().enumerate() {
        // Step 13.1: Increment ipv4 by n × 256(3 − counter).
        ipv4 += number * 256u128.pow((3 - counter) as u32);
        // Step 13.2: Increment counter by 1.
    }
    // Step 14: Return ipv4.
    u32::try_from(ipv4).ok()
}

/// <https://url.spec.whatwg.org/#ipv4-number-parser>
pub(crate) fn ipv4_number_parser(input: &str) -> Option<(u128, bool)> {
    // Step 1: If input is the empty string, then return failure.
    if input.is_empty() {
        return None;
    }
    // Step 2: Let validationError be false.
    let mut validation_error = false;
    // Step 3: Let R be 10.
    let radix = 10u32;
    let mut digits = input;
    // Step 4: If input contains at least two code points and the first two code points are either "0X" or "0x", then:
    if digits.len() >= 2 && (digits.starts_with("0X") || digits.starts_with("0x")) {
        // Step 4.1: Set validationError to true.
        validation_error = true;
        // Step 4.2: Remove the first two code points from input.
        digits = &digits[2..];
        // Step 4.3: Set R to 16.
        let radix = 16u32;
        return parse_ipv4_digits(digits, radix, validation_error);
    }
    // Step 5: Otherwise, if input contains at least two code points and the first code point is U+0030 (0), then:
    if digits.len() >= 2 && digits.starts_with('0') {
        // Step 5.1: Set validationError to true.
        validation_error = true;
        // Step 5.2: Remove the first code point from input.
        digits = &digits[1..];
        // Step 5.3: Set R to 8.
        let radix = 8u32;
        return parse_ipv4_digits(digits, radix, validation_error);
    }
    parse_ipv4_digits(digits, radix, validation_error)
}

fn parse_ipv4_digits(input: &str, radix: u32, validation_error: bool) -> Option<(u128, bool)> {
    // Step 6: If input is the empty string, then return (0, true).
    if input.is_empty() {
        return Some((0, true));
    }
    // Step 7: If input contains a code point that is not a radix-R digit, then return failure.
    // Step 8: Let output be the mathematical integer value that is represented by input in radix-R notation, using ASCII hex digits for digits with values 0 through 15.
    let mut output = 0u128;
    let mut overflow = false;
    for byte in input.bytes() {
        let digit = (byte as char).to_digit(radix)?;
        if !overflow {
            if let Some(next) = output
                .checked_mul(u128::from(radix))
                .and_then(|value| value.checked_add(u128::from(digit)))
            {
                output = next;
            } else {
                overflow = true;
                output = u128::MAX;
            }
        }
    }
    // Step 9: Return (output, validationError).
    Some((output, validation_error))
}

/// <https://url.spec.whatwg.org/#concept-ipv6-parser>
pub(crate) fn ipv6_parser(input: &str) -> Option<[u16; 8]> {
    let chars: Vec<char> = input.chars().collect();
    let at = |index: usize| chars.get(index).copied();
    // Step 1: Let address be a new IPv6 address whose pieces are all 0.
    let mut address = [0u16; 8];
    // Step 2: Let pieceIndex be 0.
    let mut piece_index = 0usize;
    // Step 3: Let compress be null.
    let mut compress: Option<usize> = None;
    // Step 4: Let pointer be a pointer for input.
    let mut pointer = 0usize;
    // Step 5: If c is U+003A (:), then:
    if at(pointer) == Some(':') {
        // Step 5.1: If remaining does not start with U+003A (:), IPv6-invalid-compression validation error, return failure.
        if at(pointer + 1) != Some(':') {
            return None;
        }
        // Step 5.2: Increase pointer by 2.
        pointer += 2;
        // Step 5.3: Increase pieceIndex by 1 and then set compress to pieceIndex.
        piece_index += 1;
        compress = Some(piece_index);
    }
    // Step 6: While c is not the EOF code point:
    while let Some(mut c) = at(pointer) {
        // Step 6.1: If pieceIndex is 8, IPv6-too-many-pieces validation error, return failure.
        if piece_index == 8 {
            return None;
        }
        // Step 6.2: If c is U+003A (:), then:
        if c == ':' {
            // Step 6.2.1: If compress is non-null, IPv6-multiple-compression validation error, return failure.
            if compress.is_some() {
                return None;
            }
            // Step 6.2.2: Increase pointer and pieceIndex by 1, set compress to pieceIndex, and then continue.
            pointer += 1;
            piece_index += 1;
            compress = Some(piece_index);
            continue;
        }
        // Step 6.3: Let value and length be 0.
        let mut value = 0u32;
        let mut length = 0u32;
        // Step 6.4: While length is less than 4 and c is an ASCII hex digit, set value to value × 0x10 + c interpreted as a hexadecimal number, and increase pointer and length by 1.
        while length < 4 && c.is_ascii_hexdigit() {
            value = value * 0x10 + c.to_digit(16).expect("hex digit");
            pointer += 1;
            length += 1;
            c = at(pointer).unwrap_or('\0');
            if at(pointer).is_none() {
                break;
            }
        }
        let c_at_pointer = at(pointer);
        // Step 6.5: If c is U+002E (.), then:
        if c_at_pointer == Some('.') {
            // Step 6.5.1: If length is 0, IPv4-in-IPv6-invalid-code-point validation error, return failure.
            if length == 0 {
                return None;
            }
            // Step 6.5.2: Decrease pointer by length.
            pointer -= length as usize;
            // Step 6.5.3: If pieceIndex is greater than 6, IPv4-in-IPv6-too-many-pieces validation error, return failure.
            if piece_index > 6 {
                return None;
            }
            // Step 6.5.4: Let numbersSeen be 0.
            let mut numbers_seen = 0u32;
            // Step 6.5.5: While c is not the EOF code point:
            while let Some(mut piece_c) = at(pointer) {
                // Step 6.5.5.1: Let ipv4Piece be null.
                let mut ipv4_piece: Option<u32> = None;
                // Step 6.5.5.2: If numbersSeen is greater than 0, then:
                if numbers_seen > 0 {
                    // Step 6.5.5.2.1: If c is a U+002E (.) and numbersSeen is less than 4, then increase pointer by 1.
                    if piece_c == '.' && numbers_seen < 4 {
                        pointer += 1;
                        piece_c = at(pointer).unwrap_or('\0');
                        at(pointer)?;
                    } else {
                        // Step 6.5.5.2.2: Otherwise, IPv4-in-IPv6-invalid-code-point validation error, return failure.
                        return None;
                    }
                }
                // Step 6.5.5.3: If c is not an ASCII digit, IPv4-in-IPv6-invalid-code-point validation error, return failure.
                if !piece_c.is_ascii_digit() {
                    return None;
                }
                // Step 6.5.5.4: While c is an ASCII digit:
                while let Some(digit_c) = at(pointer) {
                    if !digit_c.is_ascii_digit() {
                        break;
                    }
                    // Step 6.5.5.4.1: Let number be c interpreted as decimal number.
                    let number = digit_c.to_digit(10).expect("digit");
                    // Step 6.5.5.4.2: If ipv4Piece is null, then set ipv4Piece to number.
                    if ipv4_piece.is_none() {
                        ipv4_piece = Some(number);
                    } else if ipv4_piece == Some(0) {
                        // Step 6.5.5.4.3: Otherwise, if ipv4Piece is 0, IPv4-in-IPv6-invalid-code-point validation error, return failure.
                        return None;
                    } else {
                        // Step 6.5.5.4.4: Otherwise, set ipv4Piece to ipv4Piece × 10 + number.
                        ipv4_piece = ipv4_piece.map(|piece| piece * 10 + number);
                    }
                    // Step 6.5.5.4.5: If ipv4Piece is greater than 255, IPv4-in-IPv6-out-of-range-part validation error, return failure.
                    if ipv4_piece.is_some_and(|piece| piece > 255) {
                        return None;
                    }
                    // Step 6.5.5.4.6: Increase pointer by 1.
                    pointer += 1;
                }
                // Step 6.5.5.5: Set address[pieceIndex] to address[pieceIndex] × 0x100 + ipv4Piece.
                address[piece_index] = (u32::from(address[piece_index]) * 0x100
                    + ipv4_piece.expect("a digit was consumed"))
                    as u16;
                // Step 6.5.5.6: Increase numbersSeen by 1.
                numbers_seen += 1;
                // Step 6.5.5.7: If numbersSeen is 2 or 4, then increase pieceIndex by 1.
                if numbers_seen == 2 || numbers_seen == 4 {
                    piece_index += 1;
                }
            }
            // Step 6.5.6: If numbersSeen is not 4, IPv4-in-IPv6-too-few-parts validation error, return failure.
            if numbers_seen != 4 {
                return None;
            }
            // Step 6.5.7: Break.
            break;
        }
        // Step 6.6: Otherwise, if c is U+003A (:):
        if c_at_pointer == Some(':') {
            // Step 6.6.1: Increase pointer by 1.
            pointer += 1;
            // Step 6.6.2: If c is the EOF code point, IPv6-invalid-code-point validation error, return failure.
            at(pointer)?;
        } else if c_at_pointer.is_some() {
            // Step 6.7: Otherwise, if c is not the EOF code point, IPv6-invalid-code-point validation error, return failure.
            return None;
        }
        // Step 6.8: If length is greater than 1 and value is less than 0x10(length − 1), IPv6-piece-leading-zero validation error.
        // Step 6.9: Set address[pieceIndex] to value.
        address[piece_index] = value as u16;
        // Step 6.10: Increase pieceIndex by 1.
        piece_index += 1;
    }
    // Step 7: If compress is non-null, then:
    if let Some(compress_index) = compress {
        // Step 7.1: Let swaps be pieceIndex − compress.
        let mut swaps = piece_index - compress_index;
        // Step 7.2: Set pieceIndex to 7.
        let mut index = 7usize;
        // Step 7.3: While pieceIndex is not 0 and swaps is greater than 0, swap address[pieceIndex] with address[compress + swaps − 1], and then decrease both pieceIndex and swaps by 1.
        while index != 0 && swaps > 0 {
            let other = compress_index + swaps - 1;
            address.swap(index, other);
            index -= 1;
            swaps -= 1;
        }
    } else if piece_index != 8 {
        // Step 8: Otherwise, if compress is null and pieceIndex is not 8, IPv6-too-few-pieces validation error, return failure.
        return None;
    }
    // Step 9: Return address.
    Some(address)
}

/// <https://url.spec.whatwg.org/#concept-opaque-host-parser>
pub(crate) fn opaque_host_parser(input: &str) -> Option<Host> {
    // Step 1: If input contains a forbidden host code point, host-invalid-code-point validation error, return failure.
    if input.chars().any(is_forbidden_host_code_point) {
        return None;
    }
    // Step 2: If input contains a code point that is not a URL code point and not U+0025 (%), invalid-URL-unit validation error.
    // Step 3: If input contains a U+0025 (%) and the two code points following it are not ASCII hex digits, invalid-URL-unit validation error.
    // Step 4: Return the result of running UTF-8 percent-encode on input using the C0 control percent-encode set.
    let encoded = utf8_percent_encode(input, PercentEncodeSet::C0Control);
    if encoded.is_empty() {
        Some(Host::Empty)
    } else {
        Some(Host::Opaque(encoded))
    }
}

/// <https://url.spec.whatwg.org/#concept-domain-to-ascii>
pub(crate) fn domain_parser(domain: &str, be_strict: bool) -> Option<String> {
    // Step 1: Let strictResult be the result of running domain parser ToASCII with domain and true.
    let strict_result = domain_parser_to_ascii(domain, true);
    // Step 2: If strictResult is a failure value, domain-to-ASCII validation error. This step does not return.
    // Step 3: If beStrict is true:
    if be_strict {
        // Step 3.1: If strictResult is a failure value, then return failure.
        // Step 3.2: Return strictResult.
        return strict_result;
    }
    // Step 4: Let result be null.
    // Step 5: If domain is an ASCII string, then set result to domain, lowercased.
    let result = if domain.is_ascii() {
        if strict_result.is_some() {
            domain.to_ascii_lowercase()
        } else {
            // Note: The relaxed parse rejects an invalid punycode label while
            // still allowing ASCII characters outside STD3 rules (such as "_").
            // The idna relaxed CheckHyphens mode skips the decoded-label
            // "xn--" check, so that label validity check is applied here.
            let relaxed = domain_parser_to_ascii(domain, false)?;
            if !relaxed.split('.').all(|label| {
                if !label.starts_with("xn--") {
                    return true;
                }
                let Some(decoded) = idna::punycode::decode(&label[4..]) else {
                    return false;
                };
                !(decoded.len() >= 4
                    && decoded[0] == 'x'
                    && decoded[1] == 'n'
                    && decoded[2] == '-'
                    && decoded[3] == '-')
            }) {
                return None;
            }
            relaxed
        }
    } else {
        // Step 6: Otherwise:
        // Step 6.1: Set result to the result of running domain parser ToASCII with domain and false.
        // Step 6.2: If result is a failure value, then return failure.
        domain_parser_to_ascii(domain, false)?
    };
    // Step 7: If result is the empty string, then return failure.
    if result.is_empty() {
        return None;
    }
    // Step 8: If result contains a forbidden domain code point, then return failure.
    if result.chars().any(is_forbidden_domain_code_point) {
        return None;
    }
    // Step 9: Return result.
    Some(result)
}

/// <https://url.spec.whatwg.org/#concept-domain-to-ascii>
pub(crate) fn domain_parser_to_ascii(domain: &str, be_strict: bool) -> Option<String> {
    let (deny_list, hyphens, dns_length) = if be_strict {
        (AsciiDenyList::STD3, Hyphens::Check, DnsLength::Verify)
    } else {
        (AsciiDenyList::EMPTY, Hyphens::Allow, DnsLength::Ignore)
    };
    Uts46::new()
        .to_ascii(domain.as_bytes(), deny_list, hyphens, dns_length)
        .ok()
        .map(|value| value.into_owned())
}

/// <https://url.spec.whatwg.org/#concept-host-serializer>
pub(crate) fn host_serializer(host: &Host) -> String {
    // Step 1: If host is an IPv4 address, return the result of running the IPv4 serializer on host.
    if let Host::Ipv4(address) = host {
        return ipv4_serializer(*address);
    }
    // Step 2: Otherwise, if host is an IPv6 address, return U+005B ([), followed by the result of running the IPv6 serializer on host, followed by U+005D (]).
    if let Host::Ipv6(pieces) = host {
        return format!("[{}]", ipv6_serializer(pieces));
    }
    // Step 3: Otherwise, host is a domain, opaque host, or empty host, return host.
    match host {
        Host::Domain(value) | Host::Opaque(value) => value.clone(),
        Host::Empty => String::new(),
        Host::Ipv4(_) | Host::Ipv6(_) => unreachable!("handled above"),
    }
}

/// <https://url.spec.whatwg.org/#concept-ipv4-serializer>
pub(crate) fn ipv4_serializer(address: u32) -> String {
    // Step 1: Let output be the empty string.
    let mut output = String::new();
    // Step 2: Let n be the value of address.
    let mut n = address;
    // Step 3: For each i in the range 1 to 4, inclusive:
    for i in 1..=4 {
        // Step 3.1: Prepend n % 256, serialized, to output.
        output = format!("{}{}", n % 256, output);
        // Step 3.2: If i is not 4, then prepend U+002E (.) to output.
        if i != 4 {
            output.insert(0, '.');
        }
        // Step 3.3: Set n to floor(n / 256).
        n /= 256;
    }
    // Step 4: Return output.
    output
}

/// <https://url.spec.whatwg.org/#concept-ipv6-serializer>
pub(crate) fn ipv6_serializer(address: &[u16; 8]) -> String {
    // Step 1: Let output be the empty string.
    let mut output = String::new();
    // Step 2: Let compress be the result of finding the IPv6 address compressed piece index given address.
    let compress = find_ipv6_compressed_piece_index(address);
    // Step 3: Let ignore0 be false.
    let mut ignore0 = false;
    // Step 4: For each pieceIndex of address’s pieces’s indices:
    for (piece_index, piece) in address.iter().enumerate() {
        // Step 4.1: If ignore0 is true and address[pieceIndex] is 0, then continue.
        if ignore0 && *piece == 0 {
            continue;
        }
        // Step 4.2: Otherwise, if ignore0 is true, set ignore0 to false.
        if ignore0 {
            ignore0 = false;
        }
        // Step 4.3: If compress is pieceIndex, then:
        if compress == Some(piece_index) {
            // Step 4.3.1: Let separator be "::" if pieceIndex is 0; otherwise U+003A (:).
            let separator = if piece_index == 0 { "::" } else { ":" };
            // Step 4.3.2: Append separator to output.
            output.push_str(separator);
            // Step 4.3.3: Set ignore0 to true and continue.
            ignore0 = true;
            continue;
        }
        // Step 4.4: Append address[pieceIndex], represented as the shortest possible lowercase hexadecimal number, to output.
        output.push_str(&format!("{:x}", piece));
        // Step 4.5: If pieceIndex is not 7, then append U+003A (:) to output.
        if piece_index != 7 {
            output.push(':');
        }
    }
    // Step 5: Return output.
    output
}

/// <https://url.spec.whatwg.org/#find-the-ipv6-address-compressed-piece-index>
pub(crate) fn find_ipv6_compressed_piece_index(address: &[u16; 8]) -> Option<usize> {
    // Step 1: Let longestIndex be null.
    let mut longest_index = None;
    // Step 2: Let longestSize be 1.
    let mut longest_size = 1usize;
    // Step 3: Let foundIndex be null.
    let mut found_index = None;
    // Step 4: Let foundSize be 0.
    let mut found_size = 0usize;
    // Step 5: For each pieceIndex of address’s pieces’s indices:
    for (piece_index, piece) in address.iter().enumerate() {
        // Step 5.1: If address’s pieces[pieceIndex] is not 0:
        if *piece != 0 {
            // Step 5.1.1: If foundSize is greater than longestSize, then set longestIndex to foundIndex and longestSize to foundSize.
            if found_size > longest_size {
                longest_index = found_index;
                longest_size = found_size;
            }
            // Step 5.1.2: Set foundIndex to null.
            found_index = None;
            // Step 5.1.3: Set foundSize to 0.
            found_size = 0;
        } else {
            // Step 5.2: Otherwise:
            // Step 5.2.1: If foundIndex is null, then set foundIndex to pieceIndex.
            if found_index.is_none() {
                found_index = Some(piece_index);
            }
            // Step 5.2.2: Increment foundSize by 1.
            found_size += 1;
        }
    }
    // Step 6: If foundSize is greater than longestSize, then return foundIndex.
    if found_size > longest_size {
        return found_index;
    }
    // Step 7: Return longestIndex.
    longest_index
}
