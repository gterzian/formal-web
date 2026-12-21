//! <https://html.spec.whatwg.org/#sites>

use crate::sandboxing::SandboxingFlagSet;
use serde::{Deserialize, Serialize};
use url::{Origin as UrlOrigin, Url};
use uuid::Uuid;

/// <https://html.spec.whatwg.org/#concept-origin>
///
/// The tuple variant's domain component is always null: `document.domain` is
/// not implemented.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Origin {
    /// <https://url.spec.whatwg.org/#concept-origin-tuple>
    Tuple {
        /// <https://url.spec.whatwg.org/#concept-url-scheme>
        scheme: String,
        /// <https://url.spec.whatwg.org/#concept-url-host>
        host: String,
        /// <https://url.spec.whatwg.org/#concept-url-port>
        port: Option<u16>,
    },
    /// <https://html.spec.whatwg.org/#concept-origin-opaque>
    /// The identifier is the origin's identity: two opaque origins are the
    /// same origin only when they carry the same identifier.
    Opaque(Uuid),
}

impl Origin {
    /// <https://html.spec.whatwg.org/#concept-origin-opaque>
    pub fn opaque() -> Self {
        Self::Opaque(Uuid::new_v4())
    }

    /// <https://url.spec.whatwg.org/#concept-url-origin>
    pub fn from_url(url: &Url) -> Self {
        match url.origin() {
            UrlOrigin::Tuple(scheme, host, _) => Self::Tuple {
                scheme,
                host: host.to_string(),
                port: url.port(),
            },
            UrlOrigin::Opaque(_) => Self::opaque(),
        }
    }

    /// <https://html.spec.whatwg.org/#concept-origin-opaque>
    pub fn is_opaque(&self) -> bool {
        matches!(self, Self::Opaque(_))
    }

    /// <https://html.spec.whatwg.org/#ascii-serialisation-of-an-origin>
    pub fn serialization(&self) -> String {
        // Step 1: "If origin is an opaque origin, then return "null"."
        let Self::Tuple { scheme, host, port } = self else {
            // Steps 2-6 run only for a tuple origin.
            return String::from("null");
        };
        // Step 2: "Otherwise, let result be origin's scheme."
        // Step 3: "Append "://" to result."
        let mut result = format!("{scheme}://");
        // Step 4: "Append origin's host, serialized, to result."
        result.push_str(host);
        // Step 5: "If origin's port is non-null, append a U+003A COLON character (:), and
        //         origin's port, serialized, to result."
        if let Some(port) = port {
            result.push(':');
            result.push_str(&port.to_string());
        }
        // Step 6: "Return result."
        result
    }

    /// <https://html.spec.whatwg.org/#same-origin>
    pub fn same_origin(&self, other: &Self) -> bool {
        // Step 1: "If A and B are the same opaque origin, then return true."
        // Step 2: "If A and B are both tuple origins, their schemes and ports
        //           are identical, and their hosts are equal, then return
        //           true."
        // Step 3: "Return false."
        self == other
    }

    /// <https://html.spec.whatwg.org/#obtain-a-site>
    pub fn site(&self) -> Site {
        // Step 1: "If origin is an opaque origin, then return origin."
        let Self::Tuple { scheme, host, .. } = self else {
            let Self::Opaque(identity) = self else {
                unreachable!("an origin is a tuple origin or an opaque origin");
            };
            return Site::Opaque(*identity);
        };
        // Step 2: "If origin's host's registrable domain is null, then return
        //         (origin's scheme, origin's host)."
        // Step 3: "Return (origin's scheme, origin's host's registrable
        //         domain)."
        let site_host = registrable_domain(host).unwrap_or_else(|| host.clone());
        Site::SchemeAndHost {
            scheme: scheme.clone(),
            host: site_host,
        }
    }

    /// A stable key for the resource partition an origin's fetches belong to:
    /// the serialization, except that every opaque origin gets its own
    /// identifier so opaque-origin documents never share a partition.
    pub fn partition_key(&self) -> String {
        match self {
            Self::Opaque(identity) => format!("opaque:{identity}"),
            Self::Tuple { .. } => self.serialization(),
        }
    }

    /// The storage key for a document with this origin and URL, or `None`
    /// when an opaque origin has no non-sandboxed `file:` storage key.
    pub fn storage_key_for_url(&self, url: &str) -> Option<String> {
        if !self.is_opaque() {
            return Some(self.partition_key());
        }
        let mut url = Url::parse(url).ok()?;
        if url.scheme() != "file" {
            return None;
        }
        url.set_fragment(None);
        Some(format!("file:{url}"))
    }
}

/// <https://html.spec.whatwg.org/#determining-the-origin>
pub fn determine_the_origin(
    url: &str,
    sandbox_flags: SandboxingFlagSet,
    source_origin: Option<&Origin>,
) -> Result<Origin, String> {
    // Step 1: "If sandboxFlags has its sandboxed origin browsing context flag set, then return
    // a new opaque origin."
    if sandbox_flags.forces_opaque_origin() {
        return Ok(Origin::opaque());
    }
    // Step 2: "If url is null, then return a new opaque origin."
    // Note: Not performed: a navigation response always has a URL.
    let parsed =
        Url::parse(url).map_err(|error| format!("failed to parse URL {url:?}: {error}"))?;
    // Step 3: "If url is about:srcdoc:"
    // Step 3.1: "Assert: sourceOrigin is non-null."
    // Step 3.2: "Return sourceOrigin."
    if parsed.scheme() == "about" && parsed.path() == "srcdoc" {
        return source_origin.cloned().ok_or_else(|| {
            String::from("an about:srcdoc document was created without a source origin")
        });
    }
    // Step 4: "If url matches about:blank and sourceOrigin is non-null, then return
    // sourceOrigin."
    if parsed.scheme() == "about"
        && parsed.path() == "blank"
        && let Some(source_origin) = source_origin
    {
        return Ok(source_origin.clone());
    }
    // Step 5: "Return url's origin."
    Ok(Origin::from_url(&parsed))
}

/// <https://url.spec.whatwg.org/#concept-host>
fn registrable_domain(host: &str) -> Option<String> {
    // An IP address's registrable domain is null; `psl` reads a numeric label
    // as an unknown suffix and would otherwise return a made-up domain.
    let ip_literal = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'));
    if host.parse::<std::net::IpAddr>().is_ok()
        || ip_literal.is_some_and(|literal| literal.parse::<std::net::IpAddr>().is_ok())
    {
        return None;
    }
    psl::domain_str(host).map(str::to_owned)
}

/// <https://html.spec.whatwg.org/#sites>
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Site {
    /// <https://html.spec.whatwg.org/#concept-origin-opaque>
    /// The identifier is the opaque origin the site is.
    Opaque(Uuid),
    /// <https://html.spec.whatwg.org/#scheme-and-host>
    SchemeAndHost {
        /// <https://html.spec.whatwg.org/#concept-scheme-and-host-scheme>
        scheme: String,
        /// <https://html.spec.whatwg.org/#concept-scheme-and-host-host>
        host: String,
    },
}

impl Site {
    /// <https://html.spec.whatwg.org/#concept-site-same-site>
    pub fn is_same_site(&self, other: &Self) -> bool {
        // Step 1: "If A and B are the same opaque origin, then return true."
        // Step 2: "If A or B is an opaque origin, then return false."
        // Step 3: "If A's and B's scheme values are different, then return
        //           false."
        // Step 4: "If A's and B's host values are not equal, then return
        //           false."
        // Step 5: "Return true."
        match (self, other) {
            (Self::Opaque(identity), Self::Opaque(other_identity)) => identity == other_identity,
            (Self::Opaque(_), Self::SchemeAndHost { .. })
            | (Self::SchemeAndHost { .. }, Self::Opaque(_)) => false,
            (
                Self::SchemeAndHost { scheme, host },
                Self::SchemeAndHost {
                    scheme: other_scheme,
                    host: other_host,
                },
            ) => scheme == other_scheme && host == other_host,
        }
    }

    /// <https://html.spec.whatwg.org/#serialization-of-a-site>
    pub fn serialization(&self) -> String {
        // Step 1: "If site is an opaque origin, then return "null"."
        let Self::SchemeAndHost { scheme, host } = self else {
            // Steps 2-5 run only for a scheme-and-host site.
            return String::from("null");
        };
        // Step 2: "Let result be site[0]."
        // Step 3: "Append "://" to result."
        let mut result = format!("{scheme}://");
        // Step 4: "Append site[1], serialized, to result."
        result.push_str(host);
        // Step 5: "Return result."
        result
    }

    /// A distinct string per site: `serialization()` for a scheme-and-host
    /// site, the opaque identity for an opaque site (every opaque site
    /// serializes as "null").
    pub fn identity_key(&self) -> String {
        match self {
            Self::Opaque(identity) => format!("opaque:{identity}"),
            Self::SchemeAndHost { .. } => self.serialization(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Origin, Site};
    use url::Url;

    fn url(input: &str) -> Url {
        Url::parse(input).expect("test URL must parse")
    }

    #[test]
    fn tuple_origin_drops_the_default_port_and_keeps_an_explicit_one() {
        let default_port = Origin::from_url(&url("https://example.com:443/a"));
        assert_eq!(
            default_port,
            Origin::Tuple {
                scheme: String::from("https"),
                host: String::from("example.com"),
                port: None,
            }
        );
        assert_eq!(default_port.serialization(), "https://example.com");

        let explicit_port = Origin::from_url(&url("https://example.com:8443/a"));
        assert_eq!(explicit_port.serialization(), "https://example.com:8443");
    }

    #[test]
    fn opaque_origins_have_distinct_identities_and_serialize_as_null() {
        let first = Origin::from_url(&url("data:text/plain,first"));
        let second = Origin::from_url(&url("data:text/plain,second"));
        assert!(first.is_opaque());
        assert_eq!(first.serialization(), "null");
        assert_eq!(second.serialization(), "null");
        assert!(!first.same_origin(&second));
        assert!(first.same_origin(&first.clone()));
        assert_ne!(first.partition_key(), second.partition_key());
    }

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        let origin = Origin::from_url(&url("https://example.com/a"));
        assert!(origin.same_origin(&Origin::from_url(&url("https://example.com/b"))));
        assert!(!origin.same_origin(&Origin::from_url(&url("http://example.com/a"))));
        assert!(!origin.same_origin(&Origin::from_url(&url("https://example.com:8443/a"))));
    }

    #[test]
    fn a_site_is_the_scheme_and_host_without_the_port() {
        let site = Origin::from_url(&url("https://shop.example.com:8443/a")).site();
        assert_eq!(
            site,
            Site::SchemeAndHost {
                scheme: String::from("https"),
                host: String::from("example.com"),
            }
        );
        assert_eq!(site.serialization(), "https://example.com");
    }

    #[test]
    fn a_registrable_domain_free_host_is_its_own_site_host() {
        let site = Origin::from_url(&url("http://127.0.0.1:8001/a")).site();
        assert_eq!(
            site,
            Site::SchemeAndHost {
                scheme: String::from("http"),
                host: String::from("127.0.0.1"),
            }
        );
    }

    #[test]
    fn opaque_sites_are_same_site_only_with_the_same_opaque_origin() {
        let origin = Origin::from_url(&url("file:///tmp/page.html"));
        let site = origin.site();
        assert_eq!(
            site,
            Site::Opaque(match origin {
                Origin::Opaque(identity) => identity,
                Origin::Tuple { .. } => unreachable!("a file URL has an opaque origin"),
            })
        );
        assert!(site.is_same_site(&origin.site()));
        assert!(!site.is_same_site(&Origin::from_url(&url("file:///tmp/other.html")).site()));
        assert!(!site.is_same_site(&Origin::from_url(&url("https://example.com/")).site()));
    }
}
