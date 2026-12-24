//! <https://urlpattern.spec.whatwg.org/>

mod canonicalization;
mod constructor_string_parser;
mod high_level_operations;
mod internals;
mod pattern_parser;
mod pattern_string;
mod regular_expression;
mod tokenizer;
mod url_pattern_class;
mod url_pattern_init_processing;

pub(crate) use url_pattern_class::{
    UrlPattern, UrlPatternComponentResult, UrlPatternInit, UrlPatternInput, UrlPatternOptions,
    UrlPatternResult,
};
