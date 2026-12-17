//! The optional LAN listener shares the loopback server's router and state.
//! Recheck the saved subnet after boot, DHCP renewals and adapter changes.
use crate::{
    invalid,
    web::{listener_app, network::Network, serve_listener},
};
use axum::Router;
use futures_util::future::BoxFuture;
use std::{
    io,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    ptr, slice,
    time::Duration,
};
use tokio::{net::TcpListener, task, time};
use windows_sys::Win32::{
    Foundation::{ERROR_NOT_FOUND, NO_ERROR},
    NetworkManagement::{
        IpHelper::{
            FreeMibTable, GetIfEntry2, GetUnicastIpAddressTable, IF_TYPE_ETHERNET_CSMACD,
            IF_TYPE_IEEE80211, MIB_IF_ROW2, MIB_UNICASTIPADDRESS_ROW, MIB_UNICASTIPADDRESS_TABLE,
        },
        Ndis::{IfOperStatusUp, MediaConnectStateConnected, TUNNEL_TYPE_NONE},
    },
    Networking::WinSock::{IpDadStatePreferred, AF_INET},
};

struct Subnet {
    network: u32,
    mask: u32,
    prefix: u8,
}

impl Subnet {
    fn parse(value: &str) -> io::Result<Self> {
        let bad = || invalid("use a private IPv4 network such as 192.168.1.0/24");
        let (ip, bits) = value.split_once('/').ok_or_else(bad)?;
        let ip: Ipv4Addr = ip.parse().map_err(|_| bad())?;
        let prefix: u8 = bits.parse().map_err(|_| bad())?;
        let min = match ip.octets() {
            [10, ..] => 8,
            [172, 16..=31, ..] => 12,
            [192, 168, ..] => 16,
            _ => return Err(bad()),
        };
        if !(min..=30).contains(&prefix) || value != format!("{ip}/{prefix}") {
            return Err(bad());
        }
        let network = u32::from(ip);
        let mask = u32::MAX << (32 - prefix);
        if network & !mask != 0 {
            return Err(bad());
        }
        Ok(Self {
            network,
            mask,
            prefix,
        })
    }

    fn select(
        &self,
        rows: &[MIB_UNICASTIPADDRESS_ROW],
        interface: impl Fn(&MIB_UNICASTIPADDRESS_ROW) -> io::Result<MIB_IF_ROW2>,
    ) -> io::Result<Option<Ipv4Addr>> {
        let mut selected = None;
        for row in rows {
            if row.DadState != IpDadStatePreferred
                || row.SkipAsSource
                || row.OnLinkPrefixLength != self.prefix
            {
                continue;
            }
            // SAFETY: GetUnicastIpAddressTable(AF_INET) returns IPv4 rows.
            // S_addr's bytes are in network order in memory.
            let ip = Ipv4Addr::from(unsafe { row.Address.Ipv4.sin_addr.S_un.S_addr }.to_ne_bytes());
            let host = u32::from(ip);
            if host & self.mask != self.network
                || host == self.network
                || host == (self.network | !self.mask)
            {
                continue;
            }
            let adapter = interface(row)?;
            // The first bit of InterfaceAndOperStatusFlags is HardwareInterface.
            if adapter.InterfaceAndOperStatusFlags._bitfield & 1 == 0
                || !matches!(adapter.Type, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
                || adapter.TunnelType != TUNNEL_TYPE_NONE
                || adapter.OperStatus != IfOperStatusUp
                || adapter.MediaConnectState != MediaConnectStateConnected
            {
                continue;
            }
            if selected.replace(ip).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    "multiple active addresses match the saved LAN subnet",
                ));
            }
        }
        Ok(selected)
    }
}

pub(super) fn validate(subnet: &str) -> io::Result<()> {
    Subnet::parse(subnet).map(drop)
}

pub(super) fn address(subnet: &str) -> io::Result<Option<Ipv4Addr>> {
    let subnet = Subnet::parse(subnet)?;
    let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = ptr::null_mut();
    // SAFETY: Windows allocates an aligned table on success with NumEntries
    // consecutive rows. No borrowed row escapes the call to select.
    let rows = unsafe {
        match GetUnicastIpAddressTable(AF_INET, &mut table) {
            ERROR_NOT_FOUND => return Ok(None),
            NO_ERROR if !table.is_null() => {}
            NO_ERROR => return Err(io::Error::other("missing IPv4 interface table")),
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
        slice::from_raw_parts(
            ptr::addr_of!((*table).Table).cast(),
            (*table).NumEntries as usize,
        )
    };
    let result = subnet.select(rows, |row| {
        let mut adapter = MIB_IF_ROW2 {
            InterfaceLuid: row.InterfaceLuid,
            ..Default::default()
        };
        // SAFETY: the initialized LUID identifies the adapter from this row.
        match unsafe { GetIfEntry2(&mut adapter) } {
            NO_ERROR => Ok(adapter),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    });
    // SAFETY: this is the sole release of the table returned above.
    unsafe { FreeMibTable(table.cast()) };
    result
}

async fn discover(subnet: &str, timer: &mut time::Interval) -> io::Result<Option<Ipv4Addr>> {
    timer.tick().await;
    let subnet = subnet.to_owned();
    task::spawn_blocking(move || address(&subnet)).await?
}

async fn publish(data: &Path, ip: Option<Ipv4Addr>) -> io::Result<()> {
    let path = data.join("lan.addr");
    let text = ip
        .map(|ip| format!("{} {ip}", std::process::id()))
        .unwrap_or_default();
    task::spawn_blocking(move || super::save(&path, text.as_bytes())).await?
}

type Listener = (Ipv4Addr, BoxFuture<'static, io::Result<()>>);

pub(super) async fn serve(
    router: Router,
    port: u16,
    subnet: String,
    data: PathBuf,
) -> io::Result<()> {
    validate(&subnet)?;
    let mut timer = time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut active: Option<Listener> = None;
    let mut notice = String::new();
    let mut published = None;
    let mut write_failed = false;
    loop {
        let next = match &mut active {
            None => discover(&subnet, &mut timer).await,
            Some((_, server)) => tokio::select! {
                address = discover(&subnet, &mut timer) => address,
                result = server => Err(result.err().unwrap_or_else(|| io::Error::other("LAN listener exited"))),
            },
        };
        let same = matches!((&active, &next), (Some((ip, _)), Ok(Some(new))) if ip == new);
        if !same {
            // Dropping the old Axum server closes its listener and signals
            // graceful shutdown to HTTP keep-alive connections.
            if active.take().is_some() && matches!(next, Ok(Some(_))) {
                // Clear the previous address before trying its replacement.
                // The final status below will retry a failed write.
                published = publish(&data, None).await.ok().map(|_| None);
            }
            let message = match next {
                Err(error) => format!("LAN unavailable for {subnet}: {error}"),
                Ok(None) => format!("LAN offline, waiting for Wi-Fi or Ethernet on {subnet}"),
                Ok(Some(ip)) => {
                    let network = Network::new(ip, port, Some(&subnet), true)?;
                    match TcpListener::bind(network.bind).await {
                        Ok(listener) => {
                            let app = listener_app(&router, network);
                            active = Some((ip, Box::pin(serve_listener(listener, app))));
                            format!("LAN listening at http://{ip}:{port}/ for {subnet}")
                        }
                        Err(error) => format!("LAN cannot bind {ip}:{port}: {error}"),
                    }
                }
            };
            if notice != message {
                eprintln!("{message}");
                notice = message;
            }
        }
        let ip = active.as_ref().map(|(ip, _)| *ip);
        if published != Some(ip) {
            match publish(&data, ip).await {
                Ok(()) => {
                    published = Some(ip);
                    write_failed = false;
                }
                Err(error) if !write_failed => {
                    eprintln!("Could not save LAN status: {error}");
                    write_failed = true;
                }
                Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wifi(_: &MIB_UNICASTIPADDRESS_ROW) -> io::Result<MIB_IF_ROW2> {
        let mut adapter = MIB_IF_ROW2 {
            Type: IF_TYPE_IEEE80211,
            OperStatus: IfOperStatusUp,
            MediaConnectState: MediaConnectStateConnected,
            ..Default::default()
        };
        adapter.InterfaceAndOperStatusFlags._bitfield = 1;
        Ok(adapter)
    }

    fn row(ip: [u8; 4]) -> MIB_UNICASTIPADDRESS_ROW {
        let mut row = MIB_UNICASTIPADDRESS_ROW {
            OnLinkPrefixLength: 24,
            DadState: IpDadStatePreferred,
            ..Default::default()
        };
        row.Address.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip);
        row
    }

    #[test]
    fn only_canonical_private_networks_with_usable_hosts() {
        for good in [
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "10.1.2.4/30",
        ] {
            validate(good).unwrap();
        }
        for bad in [
            "0.0.0.0/0",
            "127.0.0.0/8",
            "10.0.0.0/7",
            "172.16.0.0/11",
            "172.32.0.0/16",
            "192.168.0.0/15",
            "192.168.1.1/24",
            "10.0.0.0/024",
            "10.0.0.0/31",
            "10.0.0.0/32",
            "10.0.0.0/99",
        ] {
            assert!(validate(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn follows_dhcp_on_exact_subnet_and_rejects_ambiguity() {
        let subnet = Subnet::parse("192.168.1.0/24").unwrap();
        let first = row([192, 168, 1, 45]);
        let second = row([192, 168, 1, 58]);
        let other = row([192, 168, 2, 45]);
        assert_eq!(
            subnet.select(&[other, first], wifi).unwrap(),
            Some(Ipv4Addr::new(192, 168, 1, 45))
        );
        assert_eq!(
            subnet.select(&[second], wifi).unwrap(),
            Some(Ipv4Addr::new(192, 168, 1, 58))
        );
        assert!(subnet.select(&[first, second], wifi).is_err());
        let mut wrong = first;
        wrong.OnLinkPrefixLength = 23;
        let mut skipped = first;
        skipped.SkipAsSource = true;
        let mut tentative = first;
        tentative.DadState = 0;
        let rows = [
            other,
            wrong,
            skipped,
            tentative,
            row([192, 168, 1, 0]),
            row([192, 168, 1, 255]),
        ];
        assert!(subnet.select(&rows, wifi).unwrap().is_none());
    }

    #[test]
    fn requires_up_physical_wifi_or_ethernet() {
        let subnet = Subnet::parse("192.168.1.0/24").unwrap();
        let entry = row([192, 168, 1, 7]);
        let mut adapter = wifi(&entry).unwrap();
        adapter.Type = IF_TYPE_ETHERNET_CSMACD;
        let select = |adapter| subnet.select(&[entry], |_| Ok(adapter)).unwrap();
        assert!(select(adapter).is_some());
        adapter.InterfaceAndOperStatusFlags._bitfield = 0;
        assert!(select(adapter).is_none());
        adapter.InterfaceAndOperStatusFlags._bitfield = 1;
        adapter.OperStatus = 0;
        assert!(select(adapter).is_none());
        adapter.OperStatus = IfOperStatusUp;
        adapter.TunnelType = 1;
        assert!(select(adapter).is_none());
        adapter.TunnelType = TUNNEL_TYPE_NONE;
        adapter.Type = 131;
        assert!(select(adapter).is_none());
    }
}
