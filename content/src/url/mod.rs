//! <https://url.spec.whatwg.org/>

pub(crate) mod host;
pub(crate) mod parser;
pub(crate) mod percent_encode;
pub(crate) mod url_class;
pub(crate) mod url_pattern;
pub(crate) mod url_record;
pub(crate) mod url_search_params;

pub(crate) use url_class::Url;
pub(crate) use url_pattern::{
    UrlPattern, UrlPatternComponentResult, UrlPatternInit, UrlPatternInput, UrlPatternMatchInput,
    UrlPatternMatchResult, UrlPatternOptions,
};
pub(crate) use url_search_params::{UrlSearchParams, UrlSearchParamsInit};
