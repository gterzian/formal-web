//! <https://encoding.spec.whatwg.org/#encodings>

use crate::webidl::DOMString;

pub(crate) type Encoding = &'static encoding_rs::Encoding;

/// <https://encoding.spec.whatwg.org/#concept-encoding-get>
pub(crate) fn get_an_encoding(label: &DOMString) -> Option<Encoding> {
    // Step 1: Remove any leading and trailing ASCII whitespace from label.
    let units = label.code_units();
    let is_ascii_whitespace = |unit: u16| matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20);
    let start = units
        .iter()
        .position(|unit| !is_ascii_whitespace(*unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !is_ascii_whitespace(*unit))
        .map_or(start, |index| index + 1);
    let trimmed = &units[start..end];
    let mut bytes = Vec::with_capacity(trimmed.len());
    for unit in trimmed {
        let Ok(byte) = u8::try_from(*unit) else {
            return None;
        };
        bytes.push(byte);
    }
    // Step 2: If label is an ASCII case-insensitive match for any of the labels listed in the table below, then return the corresponding encoding; otherwise return failure.
    encoding_rs::Encoding::for_label(&bytes)
}

/// <https://encoding.spec.whatwg.org/#get-an-output-encoding>
pub(crate) fn get_an_output_encoding(encoding: Encoding) -> Encoding {
    // If encoding is replacement or UTF-16BE/LE, then return UTF-8.
    if encoding == encoding_rs::REPLACEMENT
        || encoding == encoding_rs::UTF_16BE
        || encoding == encoding_rs::UTF_16LE
    {
        return encoding_rs::UTF_8;
    }
    // Return encoding.
    encoding
}

pub(crate) fn encoding_name_lowercased(encoding: Encoding) -> String {
    encoding.name().to_ascii_lowercase()
}
