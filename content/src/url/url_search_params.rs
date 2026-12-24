//! <https://url.spec.whatwg.org/#interface-urlsearchparams>

use std::cell::RefCell;
use std::rc::Rc;

use js_engine::gc_struct;
use js_engine::{Completion, ExecutionContext};

use crate::encoding::{get_an_output_encoding, utf8_decode_without_bom, utf8_encode};
use crate::infra::{code_unit_less_than, sort_in_ascending_order};
use crate::js::Types;
use crate::url::percent_encode::{
    PercentEncodeSet, percent_decode_bytes, percent_encode_after_encoding,
};
use crate::url::url_record::UrlRecord;
use crate::webidl::{PairIterable, USVString};

type JsObject = <Types as js_engine::JsTypes>::JsObject;

/// Shared URL record and URLSearchParams list state for a URL and its query object.
#[derive(Debug)]
pub(crate) struct UrlState {
    /// <https://url.spec.whatwg.org/#concept-url>
    pub(crate) record: Option<UrlRecord>,
    /// <https://url.spec.whatwg.org/#concept-urlsearchparams-list>
    pub(crate) list: Vec<(String, String)>,
}

/// The URLSearchParams constructor init union type.
pub(crate) enum UrlSearchParamsInit {
    Sequence(Vec<Vec<USVString>>),
    Record(Vec<(USVString, USVString)>),
    String(USVString),
}

/// <https://url.spec.whatwg.org/#interface-urlsearchparams>
#[gc_struct]
pub struct UrlSearchParams {
    /// The JS object implementing this interface, set by the Web IDL layer.
    pub(crate) reflector: Option<JsObject>,
    /// <https://url.spec.whatwg.org/#concept-urlsearchparams-list>
    /// <https://url.spec.whatwg.org/#concept-urlsearchparams-url-object>
    #[ignore_trace]
    pub(crate) state: Rc<RefCell<UrlState>>,
}

impl UrlSearchParams {
    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-urlsearchparams>
    pub(crate) fn constructor(
        init: UrlSearchParamsInit,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<Self, Types> {
        // Step 1: If init is a string and starts with U+003F (?), then remove the first code point from init.
        let init = match init {
            UrlSearchParamsInit::String(value) => {
                let text = value.to_rust_string();
                if let Some(rest) = text.strip_prefix('?') {
                    UrlSearchParamsInit::String(USVString::from_str(rest))
                } else {
                    UrlSearchParamsInit::String(USVString::from_str(&text))
                }
            }
            other => other,
        };
        let mut params = Self::new_unlinked();
        // Step 2: Initialize this with init.
        params.initialize(init, ec)?;
        Ok(params)
    }

    /// <https://url.spec.whatwg.org/#urlsearchparams-initialize>
    pub(crate) fn initialize(
        &mut self,
        init: UrlSearchParamsInit,
        ec: &mut dyn ExecutionContext<Types>,
    ) -> Completion<(), Types> {
        // Step 1: If init is a sequence, then for each innerSequence of init:
        match init {
            UrlSearchParamsInit::Sequence(inner_sequences) => {
                let mut pairs = Vec::with_capacity(inner_sequences.len());
                for inner_sequence in inner_sequences {
                    // Step 1.1: If innerSequence’s size is not 2, then throw a TypeError.
                    if inner_sequence.len() != 2 {
                        return Err(ec.new_type_error(
                            "URLSearchParams sequence element must contain two strings",
                        ));
                    }
                    // Step 1.2: Append (innerSequence[0], innerSequence[1]) to query’s list.
                    pairs.push((
                        inner_sequence[0].to_rust_string(),
                        inner_sequence[1].to_rust_string(),
                    ));
                }
                self.state.borrow_mut().list.extend(pairs);
            }
            // Step 2: Otherwise, if init is a record, then for each name → value of init, append (name, value) to query’s list.
            UrlSearchParamsInit::Record(pairs) => {
                let mut state = self.state.borrow_mut();
                for (name, value) in pairs {
                    state
                        .list
                        .push((name.to_rust_string(), value.to_rust_string()));
                }
            }
            // Step 3: Otherwise:
            UrlSearchParamsInit::String(value) => {
                // Step 3.1: Assert: init is a string.
                // Step 3.2: Set query’s list to the result of parsing init.
                let mut state = self.state.borrow_mut();
                state.list = parse_urlencoded_string(&value.to_rust_string());
            }
        }
        Ok(())
    }

    pub(crate) fn new_unlinked() -> Self {
        Self {
            reflector: None,
            state: Rc::new(RefCell::new(UrlState {
                record: None,
                list: Vec::new(),
            })),
        }
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-size>
    pub(crate) fn size(&self) -> u32 {
        // The size getter steps are to return this’s list’s size.
        self.state.borrow().list.len() as u32
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-append>
    pub(crate) fn append(&self, name: USVString, value: USVString) {
        // Step 1: Append (name, value) to this’s list.
        self.state
            .borrow_mut()
            .list
            .push((name.to_rust_string(), value.to_rust_string()));
        // Step 2: Update this.
        self.update();
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-delete>
    pub(crate) fn delete(&self, name: USVString, value: Option<USVString>) {
        let name = name.to_rust_string();
        let value = value.map(|value| value.to_rust_string());
        // Step 1: If value is given, then remove all tuples whose name is name and value is value from this’s list.
        // Step 2: Otherwise, remove all tuples whose name is name from this’s list.
        {
            let mut state = self.state.borrow_mut();
            match value {
                Some(value) => state.list.retain(|(tuple_name, tuple_value)| {
                    !(*tuple_name == name && *tuple_value == value)
                }),
                None => state.list.retain(|(tuple_name, _)| *tuple_name != name),
            }
        }
        // Step 3: Update this.
        self.update();
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-get>
    pub(crate) fn get(&self, name: USVString) -> Option<String> {
        // The get(name) method steps are to return the value of the first tuple whose name is name in this’s list, if there is such a tuple; otherwise null.
        let name = name.to_rust_string();
        self.state
            .borrow()
            .list
            .iter()
            .find(|(tuple_name, _)| *tuple_name == name)
            .map(|(_, tuple_value)| tuple_value.clone())
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-getall>
    pub(crate) fn get_all(&self, name: USVString) -> Vec<String> {
        // The getAll(name) method steps are to return the values of all tuples whose name is name in this’s list, in list order; otherwise the empty sequence.
        let name = name.to_rust_string();
        self.state
            .borrow()
            .list
            .iter()
            .filter(|(tuple_name, _)| *tuple_name == name)
            .map(|(_, tuple_value)| tuple_value.clone())
            .collect()
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-has>
    pub(crate) fn has(&self, name: USVString, value: Option<USVString>) -> bool {
        let name = name.to_rust_string();
        let value = value.map(|value| value.to_rust_string());
        // Step 1: If value is given and there is a tuple whose name is name and value is value in this’s list, then return true.
        if let Some(value) = &value {
            if self
                .state
                .borrow()
                .list
                .iter()
                .any(|(tuple_name, tuple_value)| *tuple_name == name && *tuple_value == *value)
            {
                return true;
            }
        } else if self
            .state
            .borrow()
            .list
            .iter()
            .any(|(tuple_name, _)| *tuple_name == name)
        {
            // Step 2: If value is not given and there is a tuple whose name is name in this’s list, then return true.
            return true;
        }
        // Step 3: Return false.
        false
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-set>
    pub(crate) fn set(&self, name: USVString, value: USVString) {
        let name = name.to_rust_string();
        let value = value.to_rust_string();
        {
            let mut state = self.state.borrow_mut();
            // Step 1: If this’s list contains any tuples whose name is name, then set the value of the first such tuple to value and remove the others.
            let mut found = false;
            let mut new_list = Vec::with_capacity(state.list.len());
            for (tuple_name, tuple_value) in state.list.drain(..) {
                if tuple_name == name {
                    if !found {
                        new_list.push((tuple_name, value.clone()));
                        found = true;
                    }
                } else {
                    new_list.push((tuple_name, tuple_value));
                }
            }
            state.list = new_list;
            // Step 2: Otherwise, append (name, value) to this’s list.
            if !found {
                state.list.push((name, value));
            }
        }
        // Step 3: Update this.
        self.update();
    }

    /// <https://url.spec.whatwg.org/#dom-urlsearchparams-sort>
    pub(crate) fn sort(&self) {
        {
            let mut state = self.state.borrow_mut();
            // Step 1: Set this’s list to the result of sorting in ascending order this’s list, with a being less than b if a’s name is code unit less than b’s name.
            state.list = sort_in_ascending_order(&state.list, |(name_a, _), (name_b, _)| {
                code_unit_less_than(name_a, name_b)
            });
        }
        // Step 2: Update this.
        self.update();
    }

    /// <https://url.spec.whatwg.org/#urlsearchparams-stringification-behavior>
    pub(crate) fn serialize(&self) -> String {
        // The stringification behavior steps are to return the serialization of this’s list.
        let list = self.state.borrow().list.clone();
        urlencoded_serializer(&list)
    }

    /// <https://url.spec.whatwg.org/#concept-urlsearchparams-update>
    pub(crate) fn update(&self) {
        // Step 1: If query’s URL object is null, then return.
        let mut state = self.state.borrow_mut();
        if state.record.is_none() {
            return;
        }
        // Step 2: Let serializedQuery be the serialization of query’s list.
        let serialized_query = urlencoded_serializer(&state.list);
        // Step 3: If serializedQuery is the empty string, then set serializedQuery to null.
        // Step 4: Set query’s URL object’s URL’s query to serializedQuery.
        let query = if serialized_query.is_empty() {
            None
        } else {
            Some(serialized_query)
        };
        if let Some(record) = state.record.as_mut() {
            record.query = query;
        }
    }

    pub(crate) fn list_snapshot(&self) -> Vec<(String, String)> {
        self.state.borrow().list.clone()
    }
}

/// <https://url.spec.whatwg.org/#concept-urlencoded-parser>
pub(crate) fn urlencoded_parser(input: &[u8]) -> Vec<(String, String)> {
    // Step 1: Let sequences be the result of splitting input on 0x26 (&).
    let sequences: Vec<&[u8]> = input.split(|byte| *byte == b'&').collect();
    // Step 2: Let output be an initially empty list of name-value tuples where both name and value hold a string.
    let mut output = Vec::new();
    // Step 3: For each byte sequence bytes in sequences:
    for bytes in sequences {
        // Step 3.1: If bytes is the empty byte sequence, then continue.
        if bytes.is_empty() {
            continue;
        }
        // Step 3.2: If bytes contains a 0x3D (=), then let name be the bytes from the start of bytes up to but excluding its first 0x3D (=), and let value be the bytes, if any, after the first 0x3D (=) up to the end of bytes. If 0x3D (=) is the first byte, then name will be the empty byte sequence. If it is the last, then value will be the empty byte sequence.
        let (name, value) = match bytes.iter().position(|byte| *byte == b'=') {
            Some(index) => (&bytes[..index], &bytes[index + 1..]),
            // Step 3.3: Otherwise, let name have the value of bytes and let value be the empty byte sequence.
            None => (bytes, &[][..]),
        };
        // Step 3.4: Replace any 0x2B (+) in name and value with 0x20 (SP).
        let replace_plus = |bytes: &[u8]| -> Vec<u8> {
            bytes
                .iter()
                .map(|byte| if *byte == b'+' { b' ' } else { *byte })
                .collect()
        };
        let name = replace_plus(name);
        let value = replace_plus(value);
        // Step 3.5: Let nameString and valueString be the result of running UTF-8 decode without BOM on the percent-decoding of name and value, respectively.
        let name_string = utf8_decode_without_bom(&percent_decode_bytes(&name));
        let value_string = utf8_decode_without_bom(&percent_decode_bytes(&value));
        // Step 3.6: Append (nameString, valueString) to output.
        output.push((name_string, value_string));
    }
    // Step 4: Return output.
    output
}

/// <https://url.spec.whatwg.org/#concept-urlencoded-string-parser>
pub(crate) fn parse_urlencoded_string(input: &str) -> Vec<(String, String)> {
    // The application/x-www-form-urlencoded string parser, given input (a scalar value string), UTF-8 encodes it and then returns the result of application/x-www-form-urlencoded parsing it.
    let bytes = utf8_encode(input);
    urlencoded_parser(&bytes)
}

/// <https://url.spec.whatwg.org/#concept-urlencoded-serializer>
pub(crate) fn urlencoded_serializer(tuples: &[(String, String)]) -> String {
    // Step 1: Set encoding to the result of getting an output encoding from encoding.
    let encoding = get_an_output_encoding(encoding_rs::UTF_8);
    // Step 2: Let output be the empty string.
    let mut output = String::new();
    // Step 3: For each tuple of tuples:
    for (name, value) in tuples {
        // Step 3.1: Assert: tuple’s name and tuple’s value are scalar value strings.
        // Step 3.2: Let name be the result of running percent-encode after encoding with encoding, tuple’s name, and the application/x-www-form-urlencoded percent-encode set.
        let name = percent_encode_after_encoding(encoding, name, PercentEncodeSet::FormUrlencoded);
        // Step 3.3: Let value be the result of running percent-encode after encoding with encoding, tuple’s value, and the application/x-www-form-urlencoded percent-encode set.
        let value =
            percent_encode_after_encoding(encoding, value, PercentEncodeSet::FormUrlencoded);
        // Step 3.4: If output is not the empty string, then append U+0026 (&) to output.
        if !output.is_empty() {
            output.push('&');
        }
        // Step 3.5: Append name, followed by U+003D (=), followed by value, to output.
        output.push_str(&name);
        output.push('=');
        output.push_str(&value);
    }
    // Step 4: Return output.
    output
}

impl PairIterable for UrlSearchParams {
    fn value_pairs(&self) -> Vec<(String, String)> {
        self.list_snapshot()
    }
}
