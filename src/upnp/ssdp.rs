use crate::state::AppState;
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::{Duration, interval};
use tracing::{debug, info, warn};

const SSDP_MULTICAST: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SSDP_PORT: u16 = 1900;

const ANNOUNCE_TARGETS: &[&str] = &[
    "upnp:rootdevice",
    "urn:schemas-upnp-org:device:MediaServer:1",
    "urn:schemas-upnp-org:service:ContentDirectory:1",
    "urn:schemas-upnp-org:service:ConnectionManager:1",
];

pub async fn run_ssdp(state: Arc<AppState>, mut shutdown: watch::Receiver<bool>) {
    let sock = match create_multicast_socket() {
        Ok(s) => s,
        Err(e) => {
            warn!("SSDP multicast socket unavailable ({e}); UPnP HTTP still serves directly");
            return;
        }
    };
    let udp = match UdpSocket::from_std(sock) {
        Ok(u) => u,
        Err(e) => {
            warn!("SSDP tokio UDP wrap failed: {e}");
            return;
        }
    };

    let mcast_dest = SocketAddr::V4(SocketAddrV4::new(SSDP_MULTICAST, SSDP_PORT));
    info!("SSDP discovery listening on 239.255.255.250:1900");

    // Initial ssdp:alive burst
    send_notify(&udp, mcast_dest, &state, "ssdp:alive").await;

    let mut announce_tick = interval(Duration::from_secs(300));
    announce_tick.tick().await;
    let mut buf = [0u8; 4096];

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    send_notify(&udp, mcast_dest, &state, "ssdp:byebye").await;
                    break;
                }
            }
            _ = announce_tick.tick() => {
                send_notify(&udp, mcast_dest, &state, "ssdp:alive").await;
            }
            recv = udp.recv_from(&mut buf) => {
                if let Ok((len, peer)) = recv {
                    let msg = String::from_utf8_lossy(&buf[..len]);
                    if msg.starts_with("M-SEARCH") {
                        handle_msearch(&udp, peer, &msg, &state).await;
                    }
                }
            }
        }
    }
}

fn create_multicast_socket() -> std::io::Result<std::net::UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, SSDP_PORT);
    socket.bind(&bind_addr.into())?;
    socket.join_multicast_v4(&SSDP_MULTICAST, &Ipv4Addr::UNSPECIFIED)?;
    socket.set_multicast_ttl_v4(4)?;
    Ok(socket.into())
}

async fn send_notify(udp: &UdpSocket, dest: SocketAddr, state: &AppState, nts: &str) {
    let (udn, port) = {
        let cfg = state.config.read().unwrap();
        (cfg.udn.clone(), cfg.upnp_port)
    };
    let location = format!("http://{}:{}/DeviceDescription.xml", state.lan_ip, port);

    let mut targets: Vec<String> = ANNOUNCE_TARGETS.iter().map(|s| (*s).to_string()).collect();
    targets.push(udn.clone());

    for nt in targets {
        let usn = if nt == udn {
            udn.clone()
        } else {
            format!("{udn}::{nt}")
        };
        let packet = format!(
            "NOTIFY * HTTP/1.1\r\n\
             HOST: 239.255.255.250:1900\r\n\
             CACHE-CONTROL: max-age=1800\r\n\
             LOCATION: {location}\r\n\
             NT: {nt}\r\n\
             NTS: {nts}\r\n\
             SERVER: Linux/5.10 UPnP/1.0 SonicUPnP/1.0 DLNADOC/1.50\r\n\
             USN: {usn}\r\n\
             \r\n"
        );
        let _ = udp.send_to(packet.as_bytes(), dest).await;
    }
}

async fn handle_msearch(udp: &UdpSocket, peer: SocketAddr, msg: &str, state: &AppState) {
    let mut st = "";
    for line in msg.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("ST") {
                st = v.trim();
                break;
            }
        }
    }
    if st.is_empty() {
        return;
    }

    let (udn, port) = {
        let cfg = state.config.read().unwrap();
        (cfg.udn.clone(), cfg.upnp_port)
    };
    let location = format!("http://{}:{}/DeviceDescription.xml", state.lan_ip, port);
    let date = chrono::Utc::now()
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();

    let respond_targets: Vec<String> = if st.eq_ignore_ascii_case("ssdp:all") {
        let mut t: Vec<String> = ANNOUNCE_TARGETS.iter().map(|s| (*s).to_string()).collect();
        t.push(udn.clone());
        t
    } else if st == udn || ANNOUNCE_TARGETS.iter().any(|&a| a.eq_ignore_ascii_case(st)) {
        vec![st.to_string()]
    } else {
        return;
    };

    debug!("SSDP M-SEARCH ST={st} from {peer}");
    for target in respond_targets {
        let usn = if target == udn {
            udn.clone()
        } else {
            format!("{udn}::{target}")
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\n\
             CACHE-CONTROL: max-age=1800\r\n\
             DATE: {date}\r\n\
             EXT:\r\n\
             LOCATION: {location}\r\n\
             SERVER: Linux/5.10 UPnP/1.0 SonicUPnP/1.0 DLNADOC/1.50\r\n\
             ST: {target}\r\n\
             USN: {usn}\r\n\
             CONTENT-LENGTH: 0\r\n\
             \r\n"
        );
        let _ = udp.send_to(resp.as_bytes(), peer).await;
    }
}
