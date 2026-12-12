//! The PROXY protocol, with which a proxy says at the start of a
//! connection whose connection it passes on.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::{self, FromStr};
use std::sync::Arc;
use std::time::Duration;

use axum::serve;
use bytes::{Buf, Bytes, BytesMut};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::warn;

use crate::source::Proxies;

/// How long a proxy gets to send the header of a connection.
const PATIENCE: Duration = Duration::from_secs(5);

/// The most bytes a header of version 1 has, with the line break that
/// ends it.
const V1_MAX_LEN: usize = 107;

/// What a header of version 2 begins with.
const V2_SIGNATURE: &[u8; 12] = b"\r\n\r\n\0\r\nQUIT\n";

/// The bytes of a header of version 2 before its addresses.
const V2_FIXED_LEN: usize = 16;

/// A connection, the bytes of it that were read past the PROXY protocol
/// header, and the address at its other end.
pub type Accepted = (TcpStream, Bytes, SocketAddr);

/// A listener that takes the PROXY protocol header off the connections of
/// proxies.
///
/// Every connection of a proxy has to begin with a header, of version 1 or
/// 2, and the address in it stands for the address of the peer. One that
/// begins with anything else is closed. A connection from any other
/// address is taken as it comes: a header there would let a client pass
/// for another one.
pub struct Listener {
    listener: TcpListener,
    proxies: Option<Arc<Proxies>>,
    opening: JoinSet<Option<Accepted>>,
}

impl Listener {
    /// Wraps `listener`. With `proxies`, their connections begin with a
    /// header, and without, no connection does.
    pub fn new(listener: TcpListener, proxies: Option<Arc<Proxies>>) -> Self {
        Self {
            listener,
            proxies,
            opening: JoinSet::new(),
        }
    }

    /// The next connection that is ready for its first request.
    pub async fn accept(&mut self) -> Accepted {
        loop {
            tokio::select! {
                (stream, peer) = serve::Listener::accept(&mut self.listener) => {
                    let from_proxy = |proxies: &Arc<Proxies>| proxies.trusts(peer.ip());
                    if !self.proxies.as_ref().is_some_and(from_proxy) {
                        return (stream, Bytes::new(), peer);
                    }
                    self.opening.spawn(open(stream, peer));
                }
                Some(opened) = self.opening.join_next() => {
                    if let Ok(Some(accepted)) = opened {
                        return accepted;
                    }
                }
            }
        }
    }

    /// The address the listener is bound to.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// Reads the header that proxy `peer` begins `stream` with. A connection
/// without one is dropped.
async fn open(mut stream: TcpStream, peer: SocketAddr) -> Option<Accepted> {
    let header = timeout(PATIENCE, read(&mut stream)).await;
    match header.unwrap_or_else(|elapsed| Err(elapsed.into())) {
        Ok((source, rest)) => Some((stream, rest, source.unwrap_or(peer))),
        Err(error) => {
            warn!(%peer, %error, "a proxy sent no PROXY protocol header");
            None
        }
    }
}

/// Reads a header from `stream`. Returns the source address it names, if
/// it names one, and what was read of the bytes that follow it.
async fn read(stream: &mut TcpStream) -> io::Result<(Option<SocketAddr>, Bytes)> {
    let mut buffer = BytesMut::with_capacity(512);
    loop {
        match parse(&buffer) {
            Parsed::Header { len, source } => {
                buffer.advance(len);
                return Ok((source, buffer.freeze()));
            }
            Parsed::Incomplete => {
                if stream.read_buf(&mut buffer).await? == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            Parsed::Invalid => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

/// What the first bytes of a connection are.
#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    /// A header of `len` bytes. `source` is the address the proxy got the
    /// connection from, or nothing for a connection of the proxy's own,
    /// such as a health check.
    Header {
        len: usize,
        source: Option<SocketAddr>,
    },
    /// The beginning of a header.
    Incomplete,
    /// Not a header.
    Invalid,
}

fn parse(bytes: &[u8]) -> Parsed {
    const V1_START: &[u8] = b"PROXY ";
    if bytes.starts_with(V2_SIGNATURE) {
        parse_v2(bytes)
    } else if bytes.starts_with(V1_START) {
        parse_v1(bytes)
    } else if V2_SIGNATURE.starts_with(bytes) || V1_START.starts_with(bytes) {
        Parsed::Incomplete
    } else {
        Parsed::Invalid
    }
}

/// `PROXY TCP4 <source> <destination> <source port> <destination port>`,
/// `TCP6` likewise or `PROXY UNKNOWN` and anything, up to a line break.
fn parse_v1(bytes: &[u8]) -> Parsed {
    let line = &bytes[..bytes.len().min(V1_MAX_LEN)];
    let Some(end) = line.windows(2).position(|pair| pair == b"\r\n") else {
        return match bytes.len() < V1_MAX_LEN {
            true => Parsed::Incomplete,
            false => Parsed::Invalid,
        };
    };
    let Ok(line) = str::from_utf8(&line[..end]) else {
        return Parsed::Invalid;
    };
    let fields: Vec<&str> = line.split(' ').collect();
    let source = match fields[..] {
        ["PROXY", "UNKNOWN", ..] => Some(None),
        [
            "PROXY",
            "TCP4",
            source,
            destination,
            source_port,
            destination_port,
        ] => endpoint::<Ipv4Addr>(destination, destination_port)
            .and_then(|_| endpoint::<Ipv4Addr>(source, source_port))
            .map(Some),
        [
            "PROXY",
            "TCP6",
            source,
            destination,
            source_port,
            destination_port,
        ] => endpoint::<Ipv6Addr>(destination, destination_port)
            .and_then(|_| endpoint::<Ipv6Addr>(source, source_port))
            .map(Some),
        _ => None,
    };
    match source {
        Some(source) => Parsed::Header {
            len: end + 2,
            source,
        },
        None => Parsed::Invalid,
    }
}

fn endpoint<A: FromStr + Into<IpAddr>>(address: &str, port: &str) -> Option<SocketAddr> {
    let digits = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
    let port = digits.then(|| port.parse().ok()).flatten()?;
    Some(SocketAddr::new(address.parse::<A>().ok()?.into(), port))
}

/// The signature, the version with the command, the address family with
/// the transport, the length of the rest, and in the rest the addresses
/// and the ports of the source and the destination. What follows them is
/// skipped.
fn parse_v2(bytes: &[u8]) -> Parsed {
    let Some(&[version_command, family_transport, high, low]) =
        bytes.get(V2_SIGNATURE.len()..V2_FIXED_LEN)
    else {
        return Parsed::Incomplete;
    };
    if version_command >> 4 != 2 {
        return Parsed::Invalid;
    }
    let len = V2_FIXED_LEN + usize::from(u16::from_be_bytes([high, low]));
    let Some(rest) = bytes.get(V2_FIXED_LEN..len) else {
        return Parsed::Incomplete;
    };
    const LOCAL: u8 = 0;
    const PROXY: u8 = 1;
    const INET: u8 = 1;
    const INET6: u8 = 2;
    let source = match (version_command & 0x0f, family_transport >> 4) {
        (LOCAL, _) => Some(None),
        (PROXY, INET) => rest
            .first_chunk()
            .map(|&[a, b, c, d, _, _, _, _, high, low, _, _]| {
                let port = u16::from_be_bytes([high, low]);
                Some(SocketAddr::from(([a, b, c, d], port)))
            }),
        (PROXY, INET6) => rest.first_chunk::<36>().map(|chunk| {
            let address: [u8; 16] = *chunk.first_chunk().expect("the chunk has 36 bytes");
            let port = u16::from_be_bytes([chunk[32], chunk[33]]);
            Some(SocketAddr::from((address, port)))
        }),
        (PROXY, _) => Some(None),
        _ => None,
    };
    match source {
        Some(source) => Parsed::Header { len, source },
        None => Parsed::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;
    use crate::source::Network;

    fn header(len: usize, source: Option<&str>) -> Parsed {
        let source = source.map(|source| source.parse().unwrap());
        Parsed::Header { len, source }
    }

    /// A header of version 2.
    fn v2(command: u8, family: u8, rest: &[u8]) -> Vec<u8> {
        let mut bytes = V2_SIGNATURE.to_vec();
        bytes.extend([0x20 | command, family << 4 | 1]);
        bytes.extend((rest.len() as u16).to_be_bytes());
        bytes.extend(rest);
        bytes
    }

    const V4_ADDRESSES: [u8; 12] = [203, 0, 113, 9, 192, 0, 2, 1, 0xd4, 0x31, 0x13, 0x88];

    fn v6_addresses() -> Vec<u8> {
        let source: Ipv6Addr = "2001:db8::9".parse().unwrap();
        let destination: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let mut bytes = source.octets().to_vec();
        bytes.extend(destination.octets());
        bytes.extend([0xd4, 0x31, 0x13, 0x88]);
        bytes
    }

    #[test]
    fn reads_a_header_of_version_1() {
        let line = b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 5000\r\nGET /v2/ HTTP/1.1\r\n";
        assert_eq!(parse(line), header(45, Some("203.0.113.9:54321")));
        let line = b"PROXY TCP6 2001:db8::9 2001:db8::1 54321 5000\r\n";
        assert_eq!(parse(line), header(47, Some("[2001:db8::9]:54321")));
        assert_eq!(parse(b"PROXY UNKNOWN\r\n"), header(15, None));
        let line = b"PROXY UNKNOWN ffff::1 ffff::2 65535 65535\r\nGET";
        assert_eq!(parse(line), header(43, None));
    }

    #[test]
    fn waits_for_the_rest_of_a_header_of_version_1() {
        let line = b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 5000\r\n";
        for len in 0..line.len() {
            assert_eq!(parse(&line[..len]), Parsed::Incomplete, "{len}");
        }
        assert_eq!(
            parse(&[b"PROXY ", &[b'x'; 100][..]].concat()),
            Parsed::Incomplete
        );
    }

    #[test]
    fn rejects_what_is_no_header_of_version_1() {
        for line in [
            &b"GET /v2/ HTTP/1.1\r\n"[..],
            b"PROXY\r\n",
            b"PROXY TCP4 203.0.113.9 192.0.2.1 54321\r\n",
            b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 5000 1\r\n",
            b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 65536\r\n",
            b"PROXY TCP4 203.0.113.9 192.0.2.1 +54321 5000\r\n",
            b"PROXY TCP4 2001:db8::9 2001:db8::1 54321 5000\r\n",
            b"PROXY TCP6 203.0.113.9 192.0.2.1 54321 5000\r\n",
            b"PROXY TCP4  203.0.113.9 192.0.2.1 54321 5000\r\n",
            b"PROXY UDP4 203.0.113.9 192.0.2.1 54321 5000\r\n",
            b"proxy TCP4 203.0.113.9 192.0.2.1 54321 5000\r\n",
        ] {
            assert_eq!(parse(line), Parsed::Invalid, "{:?}", str::from_utf8(line));
        }
        let long = [b"PROXY UNKNOWN ", &[b'x'; 92][..], b"\r\n"].concat();
        assert_eq!(long.len(), V1_MAX_LEN + 1);
        assert_eq!(parse(&long), Parsed::Invalid);
        let longest = [b"PROXY UNKNOWN ", &[b'x'; 91][..], b"\r\n"].concat();
        assert_eq!(parse(&longest), header(V1_MAX_LEN, None));
    }

    #[test]
    fn reads_a_header_of_version_2() {
        let bytes = [v2(1, 1, &V4_ADDRESSES), b"GET /v2/".to_vec()].concat();
        assert_eq!(parse(&bytes), header(28, Some("203.0.113.9:54321")));
        let bytes = v2(1, 2, &v6_addresses());
        assert_eq!(parse(&bytes), header(52, Some("[2001:db8::9]:54321")));
        let with_more = [&V4_ADDRESSES[..], &[4, 0, 2, 0, 0]].concat();
        assert_eq!(
            parse(&v2(1, 1, &with_more)),
            header(33, Some("203.0.113.9:54321"))
        );
    }

    #[test]
    fn takes_the_peer_when_a_header_of_version_2_names_no_source() {
        assert_eq!(parse(&v2(0, 0, &[])), header(16, None));
        assert_eq!(parse(&v2(0, 1, &V4_ADDRESSES)), header(28, None));
        assert_eq!(parse(&v2(1, 0, &[])), header(16, None));
        assert_eq!(parse(&v2(1, 3, &[0; 216])), header(232, None));
    }

    #[test]
    fn waits_for_the_rest_of_a_header_of_version_2() {
        let bytes = v2(1, 1, &V4_ADDRESSES);
        for len in 0..bytes.len() {
            assert_eq!(parse(&bytes[..len]), Parsed::Incomplete, "{len}");
        }
    }

    #[test]
    fn rejects_what_is_no_header_of_version_2() {
        let mut version_1 = v2(1, 1, &V4_ADDRESSES);
        version_1[12] = 0x11;
        assert_eq!(parse(&version_1), Parsed::Invalid);
        assert_eq!(parse(&v2(2, 1, &V4_ADDRESSES)), Parsed::Invalid);
        assert_eq!(parse(&v2(1, 1, &V4_ADDRESSES[..11])), Parsed::Invalid);
        assert_eq!(parse(&v2(1, 2, &v6_addresses()[..35])), Parsed::Invalid);
        assert_eq!(parse(b"\r\n\r\n\0\r\nQUIT\r"), Parsed::Invalid);
    }

    async fn listener(trusted: Option<&str>) -> (Listener, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let proxies = trusted.map(|range| {
            let range: Network = range.parse().unwrap();
            Arc::new(Proxies::new(vec![range]))
        });
        (Listener::new(listener, proxies), address)
    }

    async fn read_all(mut stream: TcpStream, rest: Bytes) -> Vec<u8> {
        let mut bytes = rest.to_vec();
        stream.read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    #[tokio::test]
    async fn takes_the_source_of_a_connection_from_the_header_of_a_proxy() {
        let (mut listener, address) = listener(Some("127.0.0.0/8")).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        let line = b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 5000\r\nGET /v2/ HTTP/1.1\r\n";
        client.write_all(line).await.unwrap();
        client.shutdown().await.unwrap();

        let (stream, rest, source) = listener.accept().await;
        assert_eq!(source, "203.0.113.9:54321".parse().unwrap());
        assert_eq!(read_all(stream, rest).await, b"GET /v2/ HTTP/1.1\r\n");
    }

    #[tokio::test]
    async fn reads_a_header_that_comes_in_pieces() {
        let (mut listener, address) = listener(Some("127.0.0.0/8")).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        client.set_nodelay(true).unwrap();
        let accepted = tokio::spawn(async move { listener.accept().await });
        let bytes = [v2(1, 2, &v6_addresses()), b"GET".to_vec()].concat();
        for piece in bytes.chunks(7) {
            client.write_all(piece).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        client.shutdown().await.unwrap();

        let (stream, rest, source) = accepted.await.unwrap();
        assert_eq!(source, "[2001:db8::9]:54321".parse().unwrap());
        assert_eq!(read_all(stream, rest).await, b"GET");
    }

    #[tokio::test]
    async fn takes_a_connection_of_the_proxy_itself_as_from_its_address() {
        let (mut listener, address) = listener(Some("127.0.0.0/8")).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(&v2(0, 0, &[])).await.unwrap();
        let (_stream, rest, source) = listener.accept().await;
        assert_eq!(source, client.local_addr().unwrap());
        assert!(rest.is_empty());
    }

    #[tokio::test]
    async fn drops_a_connection_of_a_proxy_without_a_header() {
        let (mut listener, address) = listener(Some("127.0.0.0/8")).await;
        let mut refused = TcpStream::connect(address).await.unwrap();
        refused
            .write_all(b"GET /v2/ HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut closed = TcpStream::connect(address).await.unwrap();
        closed.shutdown().await.unwrap();
        let mut taken = TcpStream::connect(address).await.unwrap();
        taken.write_all(b"PROXY UNKNOWN\r\n").await.unwrap();

        let (_stream, _rest, source) = listener.accept().await;
        assert_eq!(source, taken.local_addr().unwrap());
        assert_eq!(refused.read(&mut [0; 16]).await.ok(), Some(0));
    }

    #[tokio::test]
    async fn leaves_the_connection_of_anyone_else_as_it_comes() {
        for trusted in [None, Some("10.0.0.0/8")] {
            let (mut listener, address) = listener(trusted).await;
            let mut client = TcpStream::connect(address).await.unwrap();
            let line = b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 5000\r\n";
            client.write_all(line).await.unwrap();
            client.shutdown().await.unwrap();

            let (stream, rest, source) = listener.accept().await;
            assert_eq!(source, client.local_addr().unwrap());
            assert_eq!(read_all(stream, rest).await, line);
        }
    }
}
