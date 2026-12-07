//! Where a vMix TCP API listens.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;

/// Default vMix TCP API port.
pub const DEFAULT_PORT: u16 = 8099;

/// Host and port of a vMix TCP API.
///
/// The host is a DNS name, an IPv4 address or an IPv6 address with an
/// optional `%zone`; see [`Endpoint::new`] for the rules. An IPv6 address may
/// be written with or without brackets; it is stored without them, and
/// [`Display`](fmt::Display) brackets it so the result is a valid
/// `host:port` string.
///
/// An endpoint parses from `host`, `host:port`, `[ipv6]`, `[ipv6]:port` or a
/// bare IPv6 address; a missing port is [`DEFAULT_PORT`]. It also converts
/// from a `(host, port)` pair and from a [`SocketAddr`], so anything that
/// takes `impl TryInto<Endpoint>` accepts all of these. With the `serde`
/// feature it serializes as the `host:port` string and is validated when
/// read.
///
/// ```
/// use grafton_vmix::Endpoint;
///
/// let endpoint: Endpoint = "[::1]:9000".parse()?;
/// assert_eq!(endpoint.host(), "::1");
/// assert_eq!(endpoint.port(), 9000);
/// # Ok::<(), grafton_vmix::endpoint::EndpointError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS), ts(type = "string"))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    /// Validate and normalize a host and port. Surrounding whitespace and
    /// the brackets around an IPv6 address are removed from the host.
    ///
    /// The host must be one of:
    ///
    /// - an IPv4 address in dotted-decimal form, such as `192.0.2.10`;
    /// - an IPv6 address, such as `2001:db8::7`, optionally in brackets and
    ///   optionally followed by a non-empty `%zone` of letters, digits, `-`,
    ///   `.`, `_` and `~`, such as `fe80::1%eth0`;
    /// - a DNS name of dot-separated labels, as RFC 1123 describes host
    ///   names: each label 1 to 63 letters, digits and hyphens, not starting
    ///   or ending with a hyphen. Underscores are accepted too, because real
    ///   networks use them. The name is at most 253 bytes, and its last label
    ///   is not all digits, so that it cannot be mistaken for an address. A
    ///   trailing dot, marking a fully qualified name, is accepted and kept.
    ///
    /// # Errors
    ///
    /// Fails with [`EndpointError::EmptyHost`] when the host is empty,
    /// [`EndpointError::ZeroPort`] when the port is 0, and
    /// [`EndpointError::InvalidHost`] when the host is none of the above.
    pub fn new(host: &str, port: u16) -> Result<Self, EndpointError> {
        let host = host.trim();
        let (host, bracketed) = match host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
        {
            Some(address) => (address, true),
            None => (host, false),
        };
        if host.is_empty() {
            return Err(EndpointError::EmptyHost);
        }
        if port == 0 {
            return Err(EndpointError::ZeroPort);
        }
        let valid = if bracketed {
            is_ipv6(host)
        } else {
            is_ipv6(host) || host.parse::<Ipv4Addr>().is_ok() || is_dns_name(host)
        };
        if !valid {
            return Err(EndpointError::InvalidHost);
        }
        Ok(Self {
            host: host.to_owned(),
            port,
        })
    }

    /// The host, without surrounding whitespace or IPv6 brackets.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The TCP port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = &self.host;
        if host.contains(':') {
            write!(f, "[{host}]:{}", self.port)
        } else {
            write!(f, "{host}:{}", self.port)
        }
    }
}

impl FromStr for Endpoint {
    type Err = EndpointError;

    /// Parse `host`, `host:port`, `[ipv6]`, `[ipv6]:port` or a bare IPv6
    /// address. Without a port, [`DEFAULT_PORT`] is used.
    ///
    /// # Errors
    ///
    /// Fails with [`EndpointError::InvalidPort`] when the port is not
    /// decimal digits alone (no sign or space) making a number from 0 to
    /// 65535, and otherwise as [`Endpoint::new`] does.
    fn from_str(text: &str) -> Result<Self, EndpointError> {
        let text = text.trim();
        let bracketed = text
            .starts_with('[')
            .then(|| text.rfind(']'))
            .flatten()
            .map(|close| text.split_at(close + 1));
        let (host, port) = match bracketed {
            Some((host, "")) => (host, DEFAULT_PORT),
            Some((host, rest)) => (host, parse_port(rest.strip_prefix(':'))?),
            None if text.matches(':').count() == 1 => {
                let (host, port) = text.split_once(':').unwrap_or((text, ""));
                (host, parse_port(Some(port))?)
            }
            None => (text, DEFAULT_PORT),
        };
        Self::new(host, port)
    }
}

/// A port in the text of an endpoint: decimal digits only, so no sign;
/// `None` when the text had no `:` where one is needed.
fn parse_port(port: Option<&str>) -> Result<u16, EndpointError> {
    port.filter(|port| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|port| port.parse().ok())
        .ok_or(EndpointError::InvalidPort)
}

/// An IPv6 address, with an optional non-empty `%zone` of RFC 6874's
/// unreserved characters.
fn is_ipv6(host: &str) -> bool {
    let (address, zone) = match host.split_once('%') {
        Some((address, zone)) => (address, Some(zone)),
        None => (host, None),
    };
    let zone_is_valid = zone.is_none_or(|zone| {
        !zone.is_empty()
            && zone
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
    });
    zone_is_valid && address.parse::<Ipv6Addr>().is_ok()
}

/// A DNS name as [`Endpoint::new`] describes it.
fn is_dns_name(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host);
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    };
    let numeric = |label: &str| label.bytes().all(|byte| byte.is_ascii_digit());
    name.len() <= 253
        && name.split('.').all(is_label)
        && !name.rsplit('.').next().is_some_and(numeric)
}

impl TryFrom<&str> for Endpoint {
    type Error = EndpointError;

    /// Parse the text as [`FromStr`] does.
    fn try_from(text: &str) -> Result<Self, EndpointError> {
        text.parse()
    }
}

impl TryFrom<String> for Endpoint {
    type Error = EndpointError;

    /// Parse the text as [`FromStr`] does.
    fn try_from(text: String) -> Result<Self, EndpointError> {
        text.parse()
    }
}

impl TryFrom<(&str, u16)> for Endpoint {
    type Error = EndpointError;

    /// A host and a port, checked as [`Endpoint::new`] checks them.
    fn try_from((host, port): (&str, u16)) -> Result<Self, EndpointError> {
        Self::new(host, port)
    }
}

impl From<&Endpoint> for Endpoint {
    fn from(endpoint: &Endpoint) -> Self {
        endpoint.clone()
    }
}

impl TryFrom<SocketAddr> for Endpoint {
    type Error = EndpointError;

    /// The address's IP and port. A non-zero IPv6 scope id is kept as a
    /// numeric `%zone`.
    ///
    /// # Errors
    ///
    /// Fails with [`EndpointError::ZeroPort`] when the port is 0.
    fn try_from(address: SocketAddr) -> Result<Self, EndpointError> {
        let host = match address {
            SocketAddr::V6(address) if address.scope_id() != 0 => {
                format!("{}%{}", address.ip(), address.scope_id())
            }
            _ => address.ip().to_string(),
        };
        Self::new(&host, address.port())
    }
}

impl From<Endpoint> for String {
    fn from(endpoint: Endpoint) -> Self {
        endpoint.to_string()
    }
}

/// Why an [`Endpoint`] was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EndpointError {
    /// The host was empty or only whitespace.
    #[error("host must not be empty")]
    EmptyHost,
    /// The port was 0.
    #[error("port must be in the range 1-65535")]
    ZeroPort,
    /// The port in the text was empty, had a character other than a decimal
    /// digit (a sign included), or was above 65535.
    #[error("port must be a number in the range 1-65535")]
    InvalidPort,
    /// The host is not a DNS name, an IPv4 address or an IPv6 address with
    /// an optional zone, as [`Endpoint::new`] describes them; or it is in
    /// brackets but not an IPv6 address.
    #[error("host must be a DNS name or an IP address")]
    InvalidHost,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_formats_host_and_port() {
        let endpoint = Endpoint::new("  vmix.example ", 8099).unwrap();
        assert_eq!(endpoint.host(), "vmix.example");
        assert_eq!(endpoint.port(), 8099);
        assert_eq!(endpoint.to_string(), "vmix.example:8099");
    }

    #[test]
    fn brackets_ipv6_for_display_and_stores_it_without_brackets() {
        for host in ["::1", "[::1]"] {
            let endpoint = Endpoint::new(host, 8099).unwrap();
            assert_eq!(endpoint.host(), "::1");
            assert_eq!(endpoint.to_string(), "[::1]:8099");
        }
    }

    #[test]
    fn refuses_empty_host_and_zero_port() {
        assert_eq!(Endpoint::new("  ", 8099), Err(EndpointError::EmptyHost));
        assert_eq!(Endpoint::new("[]", 8099), Err(EndpointError::EmptyHost));
        assert_eq!(Endpoint::new("vmix", 0), Err(EndpointError::ZeroPort));
    }

    #[test]
    fn refuses_a_host_that_is_not_a_name_or_an_address() {
        let long_label = "a".repeat(64);
        let long_name = ["abcdefghi"; 26].join(".");
        assert_eq!(long_name.len(), 259);
        for host in [
            "vm\nix",
            "vm ix",
            "[a]b",
            "a]",
            "[::1",
            "a:b",
            "[vmix:1]",
            "::g",
            "%eth0",
            "user@host",
            "vmix/path",
            "::1%",
            "fe80::1%eth 0",
            "fe80::1%eth/0",
            "192.0.2.10%eth0",
            "vmix%eth0",
            "-vmix",
            "vmix-",
            "vmix.-a",
            "vmix..example",
            ".vmix",
            "vmix.example..",
            "192.0.2.300",
            "1234",
            "vmix.1",
            "café",
            "[vmix]",
            "[192.0.2.10]",
            &long_label,
            &long_name,
        ] {
            assert_eq!(
                Endpoint::new(host, 8099),
                Err(EndpointError::InvalidHost),
                "{host:?}"
            );
        }
    }

    #[test]
    fn accepts_names_ipv4_and_ipv6_with_a_zone() {
        let longest_label = "a".repeat(63);
        let longest_name = ["abcdefghi"; 25].join(".") + ".abc";
        assert_eq!(longest_name.len(), 253);
        for host in [
            "vmix.example",
            "vmix.example.",
            "VMIX-1",
            "studio_pc",
            "1vmix",
            "a",
            "192.0.2.10",
            "2001:db8::7",
            "::ffff:192.0.2.10",
            "fe80::1%eth0",
            "fe80::1%3",
            "fe80::1%en-0.1_~",
            &longest_label,
            &longest_name,
        ] {
            assert_eq!(Endpoint::new(host, 8099).unwrap().host(), host);
        }
        assert_eq!(
            Endpoint::new("[fe80::1%eth0]", 8099).unwrap().host(),
            "fe80::1%eth0"
        );
    }

    #[test]
    fn default_port_is_8099() {
        assert_eq!(DEFAULT_PORT, 8099);
    }

    fn parsed(text: &str) -> Result<(String, u16), EndpointError> {
        text.parse::<Endpoint>()
            .map(|endpoint| (endpoint.host().to_owned(), endpoint.port()))
    }

    fn pair(host: &str, port: u16) -> Result<(String, u16), EndpointError> {
        Ok((host.to_owned(), port))
    }

    #[test]
    fn parses_a_host_with_or_without_a_port() {
        assert_eq!(parsed("vmix.example"), pair("vmix.example", DEFAULT_PORT));
        assert_eq!(parsed("vmix.example:9000"), pair("vmix.example", 9000));
        assert_eq!(parsed("  192.0.2.10:1 "), pair("192.0.2.10", 1));
    }

    #[test]
    fn parses_bracketed_ipv6_with_or_without_a_port() {
        assert_eq!(parsed("[::1]"), pair("::1", DEFAULT_PORT));
        assert_eq!(parsed("[::1]:9000"), pair("::1", 9000));
        assert_eq!(parsed("[2001:db8::7]:65535"), pair("2001:db8::7", 65535));
    }

    #[test]
    fn parses_a_bare_ipv6_address_with_the_default_port() {
        assert_eq!(parsed("::1"), pair("::1", DEFAULT_PORT));
        assert_eq!(parsed("2001:db8::7"), pair("2001:db8::7", DEFAULT_PORT));
    }

    #[test]
    fn refuses_a_port_that_is_not_a_u16() {
        for text in [
            "vmix:",
            "vmix:abc",
            "vmix:65536",
            "vmix:-1",
            "vmix:+80",
            "vmix: 80",
            "vmix:080000",
            "[::1]:",
            "[::1]:+80",
            "[::1]:x",
            "[::1]x",
        ] {
            assert_eq!(parsed(text), Err(EndpointError::InvalidPort), "{text:?}");
        }
    }

    #[test]
    fn parsing_applies_the_rules_of_new() {
        assert_eq!(parsed("vmix:0"), Err(EndpointError::ZeroPort));
        assert_eq!(parsed(""), Err(EndpointError::EmptyHost));
        assert_eq!(parsed("  "), Err(EndpointError::EmptyHost));
        assert_eq!(parsed(":8099"), Err(EndpointError::EmptyHost));
        assert_eq!(parsed("[]"), Err(EndpointError::EmptyHost));
        assert_eq!(parsed("vm\nix:8099"), Err(EndpointError::InvalidHost));
        assert_eq!(parsed("[a]b"), Err(EndpointError::InvalidPort));
        assert_eq!(parsed("user@host"), Err(EndpointError::InvalidHost));
        assert_eq!(parsed("vmix/path:80"), Err(EndpointError::InvalidHost));
        assert_eq!(parsed("[vmix]:80"), Err(EndpointError::InvalidHost));
        assert_eq!(parsed("[fe80::1%eth0]:80"), pair("fe80::1%eth0", 80));
        assert_eq!(parsed("vmix:0080"), pair("vmix", 80));
        assert_eq!(parsed("vmix:000080"), pair("vmix", 80));
    }

    #[test]
    fn display_and_parse_round_trip() {
        for (host, port) in [
            ("vmix.example", 8099),
            ("192.0.2.10", 1),
            ("::1", 65535),
            ("[2001:db8::7]", 9000),
            ("fe80::1%eth0", 80),
        ] {
            let endpoint = Endpoint::new(host, port).unwrap();
            assert_eq!(endpoint.to_string().parse(), Ok(endpoint.clone()));
            assert_eq!(
                Endpoint::try_from(String::from(endpoint.clone())),
                Ok(endpoint)
            );
        }
    }

    #[test]
    fn converts_from_text_a_pair_and_a_reference() {
        let endpoint = Endpoint::new("vmix.example", 9000).unwrap();
        assert_eq!(
            Endpoint::try_from("vmix.example:9000"),
            Ok(endpoint.clone())
        );
        assert_eq!(
            Endpoint::try_from(("vmix.example", 9000)),
            Ok(endpoint.clone())
        );
        assert_eq!(
            Endpoint::try_from(("vmix.example", 0)),
            Err(EndpointError::ZeroPort)
        );
        assert_eq!(Endpoint::from(&endpoint), endpoint);
    }

    #[test]
    fn converts_from_a_socket_address() {
        use std::net::{Ipv4Addr, SocketAddrV6};

        let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, 8099));
        assert_eq!(
            Endpoint::try_from(v4).unwrap().to_string(),
            "127.0.0.1:8099"
        );
        let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, 9000));
        assert_eq!(Endpoint::try_from(v6).unwrap().to_string(), "[::1]:9000");
        let scoped = SocketAddr::V6(SocketAddrV6::new("fe80::1".parse().unwrap(), 80, 0, 3));
        assert_eq!(Endpoint::try_from(scoped).unwrap().host(), "fe80::1%3");
        let unbound = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        assert_eq!(Endpoint::try_from(unbound), Err(EndpointError::ZeroPort));
    }

    #[test]
    fn invalid_port_text_names_the_range() {
        assert_eq!(
            EndpointError::InvalidPort.to_string(),
            "port must be a number in the range 1-65535"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_uses_the_host_port_string_and_validates() {
        let endpoint = Endpoint::new("::1", 9000).unwrap();
        let json = serde_json::to_string(&endpoint).unwrap();
        assert_eq!(json, "\"[::1]:9000\"");
        assert_eq!(serde_json::from_str::<Endpoint>(&json).unwrap(), endpoint);
        assert_eq!(
            serde_json::from_str::<Endpoint>("\"vmix\"").unwrap(),
            Endpoint::new("vmix", DEFAULT_PORT).unwrap()
        );
        for bad in [
            "\"vmix:0\"",
            "\"\"",
            "\"vmix:\"",
            "\"vmix:99999\"",
            "\"vmix:+80\"",
            "\"user@vmix\"",
        ] {
            assert!(serde_json::from_str::<Endpoint>(bad).is_err(), "{bad}");
        }
    }
}
