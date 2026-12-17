use super::*;
use crate::invalid;
use axum::{extract::ConnectInfo, middleware::Next};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

#[derive(Clone, Copy)]
pub(crate) struct Network {
    pub(crate) bind: SocketAddrV4,
    subnet: u32,
    mask: u32,
}

impl Network {
    pub(crate) fn new(
        host: Ipv4Addr,
        port: u16,
        allow: Option<&str>,
        has_token: bool,
    ) -> io::Result<Self> {
        if !host.is_loopback() && !has_token {
            return Err(invalid("LAN access requires a nonempty ONESVD_TOKEN"));
        }
        Self::bind_to(host, port, allow)
    }

    // Only the Windows service opts into a specific private LAN at install
    // time. Its shared router enforces the optional token on both listeners.
    #[cfg(any(windows, test))]
    pub(crate) fn service_lan(host: Ipv4Addr, port: u16, subnet: &str) -> io::Result<Self> {
        let net = Self::bind_to(host, port, Some(subnet))?;
        if !host.is_private()
            || u32::from(host) & net.mask != net.subnet
            || !Ipv4Addr::from(net.subnet).is_private()
            || !Ipv4Addr::from(net.subnet | !net.mask).is_private()
        {
            return Err(invalid(
                "service LAN address must be on the selected private subnet",
            ));
        }
        Ok(net)
    }

    fn bind_to(host: Ipv4Addr, port: u16, allow: Option<&str>) -> io::Result<Self> {
        if port == 0 {
            return Err(invalid("invalid port"));
        }
        if host.is_unspecified() || host.is_multicast() || host.is_broadcast() {
            return Err(invalid("--host must be a specific local IPv4 address"));
        }
        let cidr = match allow {
            Some(cidr) => cidr,
            None if host.is_loopback() => "127.0.0.0/8",
            None => return Err(invalid("LAN access requires --allow IPv4/prefix")),
        };
        let bad_cidr = || invalid("--allow must be an IPv4 network with prefix length 1 to 32");
        let (ip, bits) = cidr.split_once('/').ok_or_else(bad_cidr)?;
        let ip = ip.parse::<Ipv4Addr>().map_err(|_| bad_cidr())?;
        let bits = bits.parse::<u32>().map_err(|_| bad_cidr())?;
        if !(1..=32).contains(&bits) {
            return Err(bad_cidr());
        }
        let mask = u32::MAX << (32 - bits);
        Ok(Self {
            bind: SocketAddrV4::new(host, port),
            subnet: u32::from(ip) & mask,
            mask,
        })
    }

    fn accepts(&self, peer: SocketAddr, headers: &HeaderMap) -> bool {
        // Trust only the TCP peer. Forwarded addresses are controlled by clients.
        let SocketAddr::V4(peer) = peer else {
            return false;
        };
        if u32::from(*peer.ip()) & self.mask != self.subnet {
            return false;
        }
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            return false;
        };
        if headers.get_all(header::HOST).iter().count() != 1 {
            return false;
        }
        let port = self.bind.port();
        let matches = |name: &str| host == format!("{name}:{port}") || (port == 80 && host == name);
        let local_name = self.bind.ip().is_loopback() && (matches("localhost") || matches("[::1]"));
        if !local_name && !matches(&self.bind.ip().to_string()) {
            return false;
        }
        // Some ordinary GETs omit Origin. If present it must match the entire authority.
        let origins = headers.get_all(header::ORIGIN);
        let mut values = origins.iter();
        match values.next() {
            None => true,
            Some(value) => {
                values.next().is_none() && value.as_bytes() == format!("http://{host}").as_bytes()
            }
        }
    }
}

pub(super) async fn local_origin(
    State(network): State<Network>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    if !network.accepts(peer, req.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(req).await;
    response
        .headers_mut()
        .entry(header::X_FRAME_OPTIONS)
        .or_insert("DENY".parse().unwrap());
    response
        .headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert("no-store".parse().unwrap());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAN: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 10);

    #[test]
    fn lan_requires_explicit_interface_token_and_source_range() {
        let range = Some("192.168.1.0/24");
        assert!(Network::new(Ipv4Addr::UNSPECIFIED, 7777, range, true).is_err());
        assert!(Network::new(LAN, 7777, range, false).is_err());
        assert!(Network::new(LAN, 7777, None, true).is_err());
        for bad in ["192.168.1.0", "0.0.0.0/0", "192.168.1.0/33", "localhost/32"] {
            assert!(Network::new(LAN, 7777, Some(bad), true).is_err());
        }
    }

    #[test]
    fn optional_service_token_preserves_lan_boundaries() {
        let net = Network::service_lan(LAN, 7777, "192.168.1.0/24").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "192.168.1.10:7777".parse().unwrap());
        assert!(net.accepts("192.168.1.32:3000".parse().unwrap(), &headers));
        assert!(!net.accepts("192.168.2.32:3000".parse().unwrap(), &headers));
        headers.insert(header::ORIGIN, "http://other.example".parse().unwrap());
        assert!(!net.accepts("192.168.1.32:3000".parse().unwrap(), &headers));
        for bad in ["0.0.0.0/0", "192.168.2.0/24", "192.168.0.0/15"] {
            assert!(Network::service_lan(LAN, 7777, bad).is_err());
        }
        assert!(Network::service_lan(Ipv4Addr::UNSPECIFIED, 7777, "192.168.1.0/24").is_err());
        assert!(Network::service_lan(Ipv4Addr::new(8, 8, 8, 8), 7777, "8.8.8.0/24").is_err());
    }

    #[test]
    fn lan_checks_actual_peer_host_and_origin() {
        let net = Network::new(LAN, 7777, Some("192.168.1.0/24"), true).unwrap();
        let peer = "192.168.1.15:10999".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "192.168.1.10:7777".parse().unwrap());
        assert!(net.accepts(peer, &h));
        h.insert(header::ORIGIN, "http://192.168.1.10:7777".parse().unwrap());
        assert!(net.accepts(peer, &h));
        h.insert("x-forwarded-for", "192.168.1.15".parse().unwrap());
        assert!(!net.accepts("192.168.2.15:10999".parse().unwrap(), &h));
        h.insert(header::ORIGIN, "http://192.168.1.10:1234".parse().unwrap());
        assert!(!net.accepts(peer, &h));
        h.remove(header::ORIGIN);
        for bad in ["localhost:7777", "192.168.1.10", "192.168.1.10:7778"] {
            h.insert(header::HOST, bad.parse().unwrap());
            assert!(!net.accepts(peer, &h));
        }
    }

    #[test]
    fn loopback_defaults_to_local_clients_without_a_token() {
        let net = Network::new(Ipv4Addr::LOCALHOST, 7777, None, false).unwrap();
        let mut h = HeaderMap::new();
        for host in ["127.0.0.1:7777", "localhost:7777"] {
            h.insert(header::HOST, host.parse().unwrap());
            assert!(net.accepts("127.0.0.1:12345".parse().unwrap(), &h));
            assert!(!net.accepts("192.168.1.15:12345".parse().unwrap(), &h));
        }
    }
}
