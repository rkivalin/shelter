//! Where a request comes from: the address of its client, and the proxies
//! whose word on it is believed.

use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use axum::http::{HeaderMap, HeaderName};
use serde::{Deserialize, Deserializer, de};

const X_FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// The address a request comes from, which the server adds to the
/// extensions of every request: see [`Proxies::source`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source(pub IpAddr);

/// A range of addresses as CIDR notation has it, such as `10.0.0.0/8` or
/// `fd00::/8`, or a single address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    address: IpAddr,
    prefix: u32,
}

impl Network {
    /// Whether `address` is in the range. An IPv4 range has no IPv6
    /// address, and the other way around.
    pub fn contains(&self, address: IpAddr) -> bool {
        match (self.address, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => {
                let differing = u32::from(network) ^ u32::from(address);
                differing.checked_shr(32 - self.prefix).unwrap_or(0) == 0
            }
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                let differing = u128::from(network) ^ u128::from(address);
                differing.checked_shr(128 - self.prefix).unwrap_or(0) == 0
            }
            _ => false,
        }
    }
}

impl FromStr for Network {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const EXPECTED: &str = "expected an address or a range such as \"10.0.0.0/8\"";
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let address: IpAddr = address.parse().map_err(|_| EXPECTED)?;
        let bits = match address {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        let prefix = match prefix {
            Some(prefix) => {
                let digits = !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit());
                let prefix = digits.then(|| prefix.parse().ok()).flatten();
                prefix.filter(|&prefix| prefix <= bits).ok_or(EXPECTED)?
            }
            None => bits,
        };
        let after_prefix = match address {
            IpAddr::V4(address) => u128::from(u32::from(address).checked_shl(prefix).unwrap_or(0)),
            IpAddr::V6(address) => u128::from(address).checked_shl(prefix).unwrap_or(0),
        };
        if after_prefix != 0 {
            return Err("the range has bits set after its prefix");
        }
        Ok(Self { address, prefix })
    }
}

impl<'de> Deserialize<'de> for Network {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

/// The proxies in front of the registry. What they say about where a
/// request comes from is believed, and nobody else's word is.
#[derive(Clone, Debug, Default)]
pub struct Proxies(Vec<Network>);

impl Proxies {
    /// The proxies whose addresses are in the ranges of `trusted`.
    pub fn new(trusted: Vec<Network>) -> Self {
        Self(trusted)
    }

    /// Whether `address` is the address of a proxy.
    pub fn trusts(&self, address: IpAddr) -> bool {
        let address = address.to_canonical();
        self.0.iter().any(|network| network.contains(address))
    }

    /// Where a request with `headers` comes from that `peer` sent.
    ///
    /// That is `peer`, unless it is a proxy. A proxy names who it got the
    /// request from as the last address of `X-Forwarded-For`, and when that
    /// is a proxy as well, the address before it says where that one got
    /// it from, and so on. The source is the first address from the end
    /// that isn't a proxy's. What a client put into the header itself
    /// comes before that address and is never looked at. A proxy that
    /// names nobody, or nothing that is an address, is the source itself.
    pub fn source(&self, peer: IpAddr, headers: &HeaderMap) -> Source {
        let mut source = peer.to_canonical();
        let values = headers.get_all(X_FORWARDED_FOR).into_iter().rev();
        let mut forwarded = values.flat_map(|value| value.to_str().unwrap_or("?").rsplit(','));
        while self.trusts(source) {
            match forwarded.next().and_then(address) {
                Some(previous) => source = previous.to_canonical(),
                None => break,
            }
        }
        Source(source)
    }
}

/// The address that an entry of `X-Forwarded-For` names. Some proxies
/// add the port.
fn address(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    let address = entry.parse().ok();
    address.or_else(|| Some(entry.parse::<SocketAddr>().ok()?.ip()))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn network(text: &str) -> Network {
        text.parse().unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    fn proxies(trusted: &[&str]) -> Proxies {
        Proxies::new(trusted.iter().map(|text| network(text)).collect())
    }

    fn source(proxies: &Proxies, peer: &str, forwarded: &[&str]) -> String {
        let mut headers = HeaderMap::new();
        for &value in forwarded {
            headers.append(X_FORWARDED_FOR, HeaderValue::from_str(value).unwrap());
        }
        proxies.source(ip(peer), &headers).0.to_string()
    }

    #[test]
    fn tells_which_addresses_a_range_has() {
        let range = network("10.1.0.0/16");
        assert!(range.contains(ip("10.1.0.0")));
        assert!(range.contains(ip("10.1.255.255")));
        assert!(!range.contains(ip("10.2.0.0")));
        assert!(!range.contains(ip("::ffff:10.1.0.1")));

        let range = network("2001:db8::/33");
        assert!(range.contains(ip("2001:db8:7fff::1")));
        assert!(!range.contains(ip("2001:db8:8000::1")));
        assert!(!range.contains(ip("32.1.13.184")));

        assert!(network("0.0.0.0/0").contains(ip("203.0.113.9")));
        assert!(!network("0.0.0.0/0").contains(ip("::1")));
        assert!(network("::/0").contains(ip("2001:db8::1")));
        assert!(network("192.0.2.7").contains(ip("192.0.2.7")));
        assert!(!network("192.0.2.7").contains(ip("192.0.2.6")));
        assert!(network("::1/128").contains(ip("::1")));
        assert_eq!(network("192.0.2.7"), network("192.0.2.7/32"));
    }

    #[test]
    fn rejects_what_is_not_a_range() {
        for text in [
            "",
            "10.0.0.0/",
            "10.0.0.0/33",
            "10.0.0.0/+8",
            "10.0.0.0/8/8",
            "10.0.0/8",
            "::/129",
            "localhost",
            " 10.0.0.0/8",
        ] {
            let error = text.parse::<Network>().unwrap_err();
            assert!(error.starts_with("expected an address"), "{text}: {error}");
        }
        for text in ["10.0.0.1/8", "192.0.2.7/31", "2001:db8::1/32", "::1/0"] {
            let error = text.parse::<Network>().unwrap_err();
            assert!(error.contains("bits set after its prefix"), "{text}");
        }
    }

    #[test]
    fn takes_the_peer_for_the_source_unless_it_is_a_proxy() {
        let nobody = proxies(&[]);
        assert_eq!(source(&nobody, "203.0.113.9", &[]), "203.0.113.9");
        assert_eq!(
            source(&nobody, "203.0.113.9", &["198.51.100.1"]),
            "203.0.113.9"
        );
        let proxies = proxies(&["10.0.0.0/8"]);
        assert_eq!(
            source(&proxies, "203.0.113.9", &["198.51.100.1"]),
            "203.0.113.9"
        );
        assert_eq!(
            source(&proxies, "::ffff:203.0.113.9", &["198.51.100.1"]),
            "203.0.113.9"
        );
    }

    #[test]
    fn believes_a_proxy_about_the_source() {
        let proxies = proxies(&["10.0.0.0/8", "fd00::/8"]);
        assert_eq!(
            source(&proxies, "10.0.0.1", &["198.51.100.1"]),
            "198.51.100.1"
        );
        assert_eq!(
            source(&proxies, "::ffff:10.0.0.1", &["2001:db8::7"]),
            "2001:db8::7"
        );
        assert_eq!(
            source(&proxies, "fd00::1", &["198.51.100.1 , 10.0.0.2"]),
            "198.51.100.1"
        );
        assert_eq!(
            source(
                &proxies,
                "10.0.0.1",
                &["198.51.100.1", "10.0.0.3, 10.0.0.2"]
            ),
            "198.51.100.1"
        );
        assert_eq!(
            source(&proxies, "10.0.0.1", &["198.51.100.1:4711"]),
            "198.51.100.1"
        );
        assert_eq!(
            source(&proxies, "10.0.0.1", &["[2001:db8::7]:4711"]),
            "2001:db8::7"
        );
        assert_eq!(
            source(&proxies, "10.0.0.1", &["::ffff:198.51.100.1"]),
            "198.51.100.1"
        );
    }

    #[test]
    fn does_not_believe_a_client_about_the_source() {
        let proxies = proxies(&["10.0.0.0/8"]);
        assert_eq!(
            source(&proxies, "10.0.0.1", &["192.0.2.66, 198.51.100.1"]),
            "198.51.100.1"
        );
        assert_eq!(
            source(&proxies, "10.0.0.1", &["10.0.0.9, 198.51.100.1, 10.0.0.2"]),
            "198.51.100.1"
        );
    }

    #[test]
    fn takes_a_proxy_that_names_nobody_for_the_source() {
        let proxies = proxies(&["10.0.0.0/8"]);
        assert_eq!(source(&proxies, "10.0.0.1", &[]), "10.0.0.1");
        assert_eq!(source(&proxies, "10.0.0.1", &["10.0.0.2"]), "10.0.0.2");
        assert_eq!(source(&proxies, "10.0.0.1", &["unknown"]), "10.0.0.1");
        assert_eq!(source(&proxies, "10.0.0.1", &[""]), "10.0.0.1");
        assert_eq!(
            source(&proxies, "10.0.0.1", &["198.51.100.1, unknown, 10.0.0.2"]),
            "10.0.0.2"
        );
    }
}
