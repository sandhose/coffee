//! The provisioned backend URL: `http[s]://host[:port][/prefix]`.
//!
//! Only what the pusher needs is accepted: no user info, query or fragment,
//! and a host that is a DNS name, an IPv4 literal or a bracketed IPv6 literal.
//! The API paths (`/v1/events`, `/v1/cursor`) are appended to the prefix.

/// How to reach the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Scheme {
    /// Plain TCP.
    Http,
    /// TLS over TCP.
    Https,
}

impl Scheme {
    /// The port a URL without one means.
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// A parsed endpoint, borrowing the URL it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint<'a> {
    /// `http` or `https`.
    pub scheme: Scheme,
    /// The host to resolve or connect to, without IPv6 brackets.
    pub host: &'a str,
    /// The host as the URL spells it (with brackets for IPv6), for the `Host`
    /// header.
    pub authority_host: &'a str,
    /// TCP port.
    pub port: u16,
    /// Path prefix without a trailing `/`; empty for none.
    pub prefix: &'a str,
}

/// Why a URL was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum EndpointError {
    /// Not `http://` or `https://`.
    Scheme,
    /// Empty host, or a character no host name may contain.
    Host,
    /// A port that is not a number in 1..=65535.
    Port,
    /// User info, a query, a fragment, or a character a path may not contain.
    Path,
}

impl<'a> Endpoint<'a> {
    /// Parses `url`.
    pub fn parse(url: &'a str) -> Result<Self, EndpointError> {
        let (scheme, rest) = if let Some(rest) = url.strip_prefix("http://") {
            (Scheme::Http, rest)
        } else if let Some(rest) = url.strip_prefix("https://") {
            (Scheme::Https, rest)
        } else {
            return Err(EndpointError::Scheme);
        };

        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        if authority.contains('@') {
            return Err(EndpointError::Path);
        }
        if !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~%".contains(&b))
        {
            return Err(EndpointError::Path);
        }
        let prefix = path.trim_end_matches('/');

        let (authority_host, port) = if let Some(after) = authority.strip_prefix('[') {
            let close = after.find(']').ok_or(EndpointError::Host)?;
            let host_end = close + 2;
            (&authority[..host_end], &authority[host_end..])
        } else {
            match authority.rfind(':') {
                Some(i) => (&authority[..i], &authority[i..]),
                None => (authority, ""),
            }
        };
        let port = match port {
            "" => scheme.default_port(),
            p => {
                let digits = p.strip_prefix(':').ok_or(EndpointError::Host)?;
                if digits.is_empty()
                    || digits.len() > 5
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(EndpointError::Port);
                }
                match digits.parse::<u32>() {
                    Ok(p @ 1..=65535) => p as u16,
                    _ => return Err(EndpointError::Port),
                }
            }
        };

        let host = match authority_host.strip_prefix('[') {
            Some(inner) => {
                let inner = inner.strip_suffix(']').ok_or(EndpointError::Host)?;
                if inner.is_empty()
                    || !inner
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
                {
                    return Err(EndpointError::Host);
                }
                inner
            }
            None => {
                if authority_host.is_empty()
                    || !authority_host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                {
                    return Err(EndpointError::Host);
                }
                authority_host
            }
        };

        Ok(Self {
            scheme,
            host,
            authority_host,
            port,
            prefix,
        })
    }

    /// Whether the `Host` header needs the port spelled out.
    pub fn port_is_default(&self) -> bool {
        self.port == self.scheme.default_port()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deployed_worker_url_parses() {
        let e = Endpoint::parse("https://coffee-log.sandhose.workers.dev").unwrap();
        assert_eq!(e.scheme, Scheme::Https);
        assert_eq!(e.host, "coffee-log.sandhose.workers.dev");
        assert_eq!(e.port, 443);
        assert_eq!(e.prefix, "");
        assert!(e.port_is_default());
    }

    #[test]
    fn a_lan_server_with_port_and_prefix_parses() {
        let e = Endpoint::parse("http://192.168.1.10:8787/coffee/").unwrap();
        assert_eq!(e.scheme, Scheme::Http);
        assert_eq!(e.host, "192.168.1.10");
        assert_eq!(e.authority_host, "192.168.1.10");
        assert_eq!(e.port, 8787);
        assert_eq!(e.prefix, "/coffee");
        assert!(!e.port_is_default());
    }

    #[test]
    fn ipv6_literals_keep_their_brackets_for_the_host_header() {
        let e = Endpoint::parse("http://[2001:db8::1]:8080").unwrap();
        assert_eq!(e.host, "2001:db8::1");
        assert_eq!(e.authority_host, "[2001:db8::1]");
        assert_eq!(e.port, 8080);
        let e = Endpoint::parse("http://[fe80::1]/x").unwrap();
        assert_eq!(e.port, 80);
        assert_eq!(e.prefix, "/x");
    }

    #[test]
    fn malformed_urls_are_refused() {
        use EndpointError::*;
        for (url, err) in [
            ("ftp://x", Scheme),
            ("coffee-log.example", Scheme),
            ("http://", Host),
            ("http://:80", Host),
            ("http://a b", Host),
            ("http://host:0", Port),
            ("http://host:65536", Port),
            ("http://host:", Port),
            ("http://host:8x", Port),
            ("http://user@host", Path),
            ("http://host/a?b=c", Path),
            ("http://host/a#b", Path),
            ("http://[::1", Host),
        ] {
            assert_eq!(Endpoint::parse(url), Err(err), "{url}");
        }
    }
}
