//! The way into the phone, from the phone.
//!
//! iOS only lets a paired computer at its media folder. LocalDevVPN makes the phone reachable at an
//! address of its own (10.7.0.1), so that this app can be that computer. What follows is what a Mac
//! does over Wi-Fi: say hello on the remote pairing port, prove who we are with the pairing file,
//! open an encrypted tunnel, and find the services on the other end.
//!
//! The sequence is that of idevice's `tunnel_create_rppairing` (https://github.com/jkcoxson/idevice,
//! MIT, Copyright 2026 Jackson Coxson).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use idevice::heartbeat::HeartbeatClient;
use idevice::remote_pairing::errors::RemotePairingError;
use idevice::remote_pairing::{
    RemotePairingClient, RpPairingFile, RpPairingSocket, connect_tls_psk_tunnel_native,
};
use idevice::rsd::RsdHandshake;
use idevice::services::afc::AfcClient;
use idevice::services::diagnostics_relay::DiagnosticsRelayClient;
use idevice::tcp::adapter::Adapter;
use idevice::tcp::handle::AdapterHandle;
use idevice::{IdeviceError, RsdService};
use tokio::net::TcpStream;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::phone::Phone;
use crate::trouble::{Kind, Result, Trouble, note};

/// Where LocalDevVPN puts the phone.
pub const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 7, 0, 1);
/// The first port iOS hands out after starting up, which is nearly always the pairing service's.
const USUAL_PORT: u16 = 49152;
const NAME: &str = "Load In";

type Client = RemotePairingClient<RpPairingSocket<TcpStream>>;

/// Everything needed to connect.
#[derive(Clone)]
pub struct Way {
    pub address: IpAddr,
    /// Ports the phone said it uses, if any.
    pub ports: Vec<u16>,
    pub pairing: Vec<u8>,
}

/// Where the pairing service was last time, so that a second connection needn't look for it.
static LAST_PORT: AtomicU16 = AtomicU16::new(0);

pub struct Link {
    adapter: AdapterHandle,
    services: RsdHandshake,
    heartbeat: Option<JoinHandle<()>>,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(heartbeat) = &self.heartbeat {
            heartbeat.abort();
        }
    }
}

impl Link {
    pub async fn open(way: &Way) -> Result<Self> {
        let mut file = RpPairingFile::from_bytes(&way.pairing)
            .map_err(|_| Trouble::new(Kind::Pairing, "This app's pairing is damaged. Pair again."))?;
        let started = Instant::now();
        let (mut client, port) = find(way).await?;
        LAST_PORT.store(port, Ordering::Relaxed);

        match timeout(Duration::from_secs(15), client.validate_pairing(&mut file)).await {
            Ok(Ok(())) => {}
            Ok(Err(IdeviceError::RemotePairing(RemotePairingError::PairVerifyFailed))) => {
                return Err(Trouble::new(Kind::Pairing, "Your iPhone no longer knows this app's pairing. Pair again."));
            }
            Ok(Err(e)) => return Err(lost("prove the pairing", &e)),
            Err(_) => return Err(silent("prove the pairing")),
        }

        let tunnel = async {
            let port = client.create_tcp_listener().await?;
            let stream = TcpStream::connect(SocketAddr::new(way.address, port)).await?;
            connect_tls_psk_tunnel_native(stream, client.encryption_key()).await
        };
        let tunnel = match timeout(Duration::from_secs(20), tunnel).await {
            Ok(Ok(tunnel)) => tunnel,
            Ok(Err(e)) => return Err(lost("open the tunnel", &e)),
            Err(_) => return Err(silent("open the tunnel")),
        };
        let info = &tunnel.info;
        let (Ok(ours), Ok(theirs)) = (info.client_address.parse(), info.server_address.parse()) else {
            return Err(Trouble::other("Your iPhone gave the tunnel an address this app can't read."));
        };
        let (mtu, services_port) = (usize::from(info.mtu), info.server_rsd_port);
        let mut adapter = Adapter::new(Box::new(tunnel.into_inner()), ours, theirs);
        adapter.set_mss(mtu.clamp(1280, 8192) - 60);
        let mut adapter = adapter.to_async_handle();

        let services = async {
            let stream = adapter.connect(services_port).await?;
            RsdHandshake::new(stream).await
        };
        let services = match timeout(Duration::from_secs(20), services).await {
            Ok(Ok(services)) => services,
            Ok(Err(e)) => return Err(lost("list the services", &e)),
            Err(_) => return Err(silent("list the services")),
        };
        note(format!(
            "connected through port {port} in {} ms, {} services",
            started.elapsed().as_millis(),
            services.services.len()
        ));

        let mut link = Self { adapter, services, heartbeat: None };
        // Without it iOS may close what's open after a while.
        match link.service::<HeartbeatClient>("heartbeat").await {
            Ok(client) => link.heartbeat = Some(tokio::spawn(beat(client))),
            Err(e) => note(format!("no heartbeat: {e}")),
        }
        Ok(link)
    }

    /// Services can take a moment to be ready right after the tunnel opens.
    async fn service<S: RsdService>(&mut self, name: &str) -> Result<S> {
        let mut tries = 0;
        loop {
            let e = match timeout(Duration::from_secs(10), self.services.connect::<S>(&mut self.adapter)).await {
                Ok(Ok(service)) => return Ok(service),
                Ok(Err(IdeviceError::ServiceNotFound)) => {
                    return Err(Trouble::new(Kind::Closed, format!("Your iPhone doesn't offer its {name} service. Restart it and try again.")));
                }
                Ok(Err(e)) => lost(&format!("reach the {name} service"), &e),
                Err(_) => silent(&format!("reach the {name} service")),
            };
            tries += 1;
            if tries == 5 {
                return Err(e);
            }
            tokio::time::sleep(Duration::from_millis(200 * tries)).await;
        }
    }

    pub async fn phone(&mut self) -> Result<Phone> {
        Ok(Phone::new(self.service::<AfcClient>("files").await?))
    }

    /// Restarts the iPhone.
    pub async fn restart(&mut self) -> Result<()> {
        let mut client = self.service::<DiagnosticsRelayClient>("restart").await?;
        match timeout(Duration::from_secs(15), client.restart()).await {
            Ok(Ok(())) => Ok(()),
            // It can go down before it has answered.
            Ok(Err(IdeviceError::Socket(_))) => Ok(()),
            Ok(Err(e)) => Err(lost("restart", &e)),
            Err(_) => Err(silent("restart")),
        }
    }
}

async fn beat(mut client: HeartbeatClient) {
    let mut interval = 15;
    loop {
        match client.get_marco(interval + 5).await {
            Ok(next) => interval = next,
            Err(_) => return,
        }
        if client.send_polo().await.is_err() {
            return;
        }
    }
}

fn lost(what: &str, e: &IdeviceError) -> Trouble {
    note(format!("couldn't {what}: {e:?}"));
    Trouble::new(Kind::Lost, format!("The connection to your iPhone dropped (couldn't {what}: {e})."))
}

fn silent(what: &str) -> Trouble {
    note(format!("couldn't {what}: no answer"));
    Trouble::new(Kind::Lost, format!("Your iPhone stopped answering (couldn't {what})."))
}

// ---- finding the port

enum Knock {
    /// The pairing service, which has said hello back.
    Found(Box<Client>),
    Refused,
    /// Something else is there.
    Stranger,
    /// Nobody home at all.
    Nothing,
    /// Too many connections at once.
    Busy,
}

/// Says the pairing service's own hello, which nothing else answers.
async fn knock(to: SocketAddr, connect: Duration, answer: Duration) -> Knock {
    let stream = match timeout(connect, TcpStream::connect(to)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => {
            use std::io::ErrorKind as E;
            return match e.kind() {
                E::ConnectionRefused | E::ConnectionReset => Knock::Refused,
                E::HostUnreachable | E::NetworkUnreachable | E::NetworkDown => Knock::Nothing,
                _ => Knock::Busy,
            };
        }
        Err(_) => return Knock::Nothing,
    };
    _ = stream.set_nodelay(true);
    let mut client = Client::new(RpPairingSocket::new(stream), NAME);
    match timeout(answer, client.attempt_pair_verify()).await {
        Ok(Ok(_)) => Knock::Found(Box::new(client)),
        // iOS accepts, then hangs up, on ports it won't talk on.
        Ok(Err(IdeviceError::Socket(_))) => Knock::Refused,
        _ => Knock::Stranger,
    }
}

async fn find(way: &Way) -> Result<(Client, u16)> {
    let mut ports = vec![LAST_PORT.load(Ordering::Relaxed), USUAL_PORT];
    ports.extend(&way.ports);
    let mut tried: Vec<u16> = vec![];
    for port in ports {
        if port == 0 || tried.contains(&port) {
            continue;
        }
        tried.push(port);
        let result = knock(SocketAddr::new(way.address, port), Duration::from_secs(5), Duration::from_secs(8)).await;
        match result {
            Knock::Found(client) => return Ok((*client, port)),
            Knock::Refused => note(format!("port {port}: refused")),
            Knock::Stranger => note(format!("port {port}: something else")),
            Knock::Busy => note(format!("port {port}: couldn't try")),
            Knock::Nothing => {
                note(format!("port {port}: no answer from {}", way.address));
                return Err(Trouble::new(Kind::Vpn, "LocalDevVPN isn't on, or another VPN is in its place."));
            }
        }
    }
    let started = Instant::now();
    if let Some(port) = search(way.address, &tried).await {
        note(format!("found the pairing service on port {port} after {} ms", started.elapsed().as_millis()));
        let to = SocketAddr::new(way.address, port);
        if let Knock::Found(client) = knock(to, Duration::from_secs(5), Duration::from_secs(8)).await {
            return Ok((*client, port));
        }
    }
    note(format!("no pairing service on any port ({} ms)", started.elapsed().as_millis()));
    Err(Trouble::new(Kind::Closed, "Your iPhone isn't accepting connections from apps right now."))
}

/// Tries the other ports iOS may have given the pairing service, lowest first since it hands them
/// out in order.
async fn search(address: IpAddr, tried: &[u16]) -> Option<u16> {
    // 62078 is Apple's older service for computers, which isn't what we're after.
    let mut left = (USUAL_PORT..=u16::MAX).filter(|port| *port != 62078 && !tried.contains(port));
    let mut knocks = JoinSet::new();
    // In a row without any answer: the VPN went.
    let nothing = Arc::new(AtomicUsize::new(0));
    let mut width = 32;
    loop {
        while knocks.len() < width
            && let Some(port) = left.next()
        {
            let nothing = nothing.clone();
            knocks.spawn(async move {
                loop {
                    let result = knock(SocketAddr::new(address, port), Duration::from_secs(2), Duration::from_secs(3)).await;
                    match result {
                        Knock::Nothing => _ = nothing.fetch_add(1, Ordering::Relaxed),
                        Knock::Busy => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                        _ => nothing.store(0, Ordering::Relaxed),
                    }
                    return matches!(result, Knock::Found(_)).then_some(port);
                }
            });
        }
        match knocks.join_next().await {
            Some(Ok(Some(port))) => return Some(port),
            Some(Err(_)) => width = (width / 2).max(4),
            Some(Ok(None)) => {}
            None => return None,
        }
        if nothing.load(Ordering::Relaxed) >= 64 {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    /// Answers the first hello the way the phone does.
    async fn pairing_service() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut head = [0; 11];
                    stream.read_exact(&mut head).await.unwrap();
                    assert_eq!(&head[..9], b"RPPairing");
                    let mut body = vec![0; usize::from(u16::from_be_bytes([head[9], head[10]]))];
                    stream.read_exact(&mut body).await.unwrap();
                    assert!(String::from_utf8_lossy(&body).contains("attemptPairVerify"));
                    let answer = br#"{"message":{"plain":{"_0":{"response":{"_1":{"handshake":{"_0":{"wireProtocolVersion":26}}},"forRequestIdentifier":0}}}},"originatedBy":"device","sequenceNumber":0}"#;
                    stream.write_all(b"RPPairing").await.unwrap();
                    stream.write_all(&(answer.len() as u16).to_be_bytes()).await.unwrap();
                    stream.write_all(answer).await.unwrap();
                    // Stays on the line.
                    _ = stream.read(&mut [0; 1]).await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn tells_the_pairing_service_from_other_things() {
        let to = |port| SocketAddr::from(([127, 0, 0, 1], port));
        let short = Duration::from_millis(500);
        assert!(matches!(knock(to(pairing_service().await), short, short).await, Knock::Found(_)));

        let mute = TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert!(matches!(knock(to(mute.local_addr().unwrap().port()), short, short).await, Knock::Stranger));

        let gone = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        assert!(matches!(knock(gone, short, short).await, Knock::Refused));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn finds_the_service_wherever_it_moved() {
        // On a port in the range iOS uses, if this computer lets us have one.
        let listener = (50_000..50_200).find_map(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok()).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let inner = pairing_service().await;
        let listener = TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move {
            while let Ok((mut from, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut to = TcpStream::connect(("127.0.0.1", inner)).await.unwrap();
                    _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
                });
            }
        });
        let found = search(IpAddr::from([127, 0, 0, 1]), &[USUAL_PORT]).await.unwrap();
        assert!(found == port || found == inner, "{found}");
    }
}
