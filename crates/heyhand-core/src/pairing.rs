//! The pairing URL that `heyhand-host` prints and `heyhand-cli` takes:
//! `heyhand://HOST:PORT?fp=<sha256 of the host certificate, hex>&token=<hex>`.

use anyhow::{anyhow, bail, Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing {
    pub host: String,
    pub port: u16,
    pub fingerprint: [u8; 32],
    pub token: String,
}

/// Splits an address as people type it, `HOST` or `HOST:PORT`, with an IPv6
/// address in brackets if it has a port.
pub fn parse_address(address: &str) -> Result<(String, u16)> {
    let address = address.trim().trim_end_matches('/');
    let (host, port) = match address.rsplit_once(':') {
        // A bare IPv6 address has colons but no port after its bracket.
        Some((host, port))
            if !port.contains(']') && !host.trim_matches(['[', ']']).contains(':') || host.ends_with(']') =>
        {
            (host, port.parse().with_context(|| format!("bad port {port:?}"))?)
        }
        _ => (address, crate::DEFAULT_PORT),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('/') {
        bail!("{address:?} is not an address: give the IP address the agent shows");
    }
    Ok((host.to_owned(), port))
}

impl Pairing {
    /// The address as `parse_address` takes it.
    pub fn address(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == crate::DEFAULT_PORT && !self.host.contains(':') {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    pub fn parse(url: &str) -> Result<Self> {
        let url = url.trim();
        // The other two are what links were called under the product's earlier names.
        let rest = ["heyhand://", "farhand://", "rcu://"]
            .iter()
            .find_map(|scheme| url.strip_prefix(scheme))
            .ok_or_else(|| anyhow!("a pairing URL starts with heyhand://"))?;
        let (addr, query) = rest.split_once('?').ok_or_else(|| anyhow!("the pairing URL has no fp and token"))?;
        let addr = addr.trim_end_matches('/');
        let (host, port) = match addr.rsplit_once(':') {
            // A bare IPv6 address has colons but no port after its bracket.
            Some((host, port)) if !port.contains(']') => {
                (host, port.parse().with_context(|| format!("bad port {port:?}"))?)
            }
            _ => (addr, crate::DEFAULT_PORT),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() {
            bail!("the pairing URL has no host");
        }

        let (mut fingerprint, mut token) = (None, None);
        for pair in query.split('&') {
            match pair.split_once('=') {
                Some(("fp", v)) => {
                    let bytes = hex::decode(v).context("fp is not hex")?;
                    fingerprint = Some(<[u8; 32]>::try_from(bytes).map_err(|_| anyhow!("fp is not 32 bytes"))?);
                }
                Some(("token", v)) => token = Some(v.to_owned()),
                _ => {}
            }
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            fingerprint: fingerprint.ok_or_else(|| anyhow!("the pairing URL has no fp"))?,
            token: token.ok_or_else(|| anyhow!("the pairing URL has no token"))?,
        })
    }

    pub fn to_url(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        format!("heyhand://{host}:{}?fp={}&token={}", self.port, hex::encode(self.fingerprint), self.token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_typed() {
        assert_eq!(parse_address(" 192.168.1.20 ").unwrap(), ("192.168.1.20".into(), crate::DEFAULT_PORT));
        assert_eq!(parse_address("pc.local:9000").unwrap(), ("pc.local".into(), 9000));
        assert_eq!(parse_address("[fe80::1]:9000").unwrap(), ("fe80::1".into(), 9000));
        assert_eq!(parse_address("fe80::1").unwrap(), ("fe80::1".into(), crate::DEFAULT_PORT));
        assert!(parse_address("").is_err() && parse_address("two words").is_err());
        assert!(parse_address("192.168.1.20:port").is_err());
    }

    #[test]
    fn round_trips() {
        let p = Pairing { host: "10.0.0.5".into(), port: 7890, fingerprint: [7; 32], token: "abcd".into() };
        assert_eq!(Pairing::parse(&p.to_url()).unwrap(), p);
    }

    #[test]
    fn ipv6_and_default_port() {
        let fp = hex::encode([1u8; 32]);
        let p = Pairing::parse(&format!("heyhand://[::1]:9000?fp={fp}&token=t")).unwrap();
        assert_eq!((p.host.as_str(), p.port), ("::1", 9000));
        let p = Pairing::parse(&format!("heyhand://example.org?token=t&fp={fp}")).unwrap();
        assert_eq!((p.host.as_str(), p.port), ("example.org", crate::DEFAULT_PORT));
        // Links from under the product's earlier names.
        assert!(Pairing::parse(&format!("rcu://old.example?fp={fp}&token=t")).is_ok());
        assert!(Pairing::parse(&format!("farhand://old.example?fp={fp}&token=t")).is_ok());
    }

    #[test]
    fn rejects_incomplete() {
        assert!(Pairing::parse("http://x").is_err());
        assert!(Pairing::parse("heyhand://x:1?token=t").is_err());
        assert!(Pairing::parse("heyhand://x:1?fp=zz&token=t").is_err());
    }
}
