//! Waits for the phone to come and pair.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use idevice::IdeviceError;
use idevice::remote_pairing::errors::RemotePairingError;
use socket2::{Domain, Socket, Type};
use tokio::net::TcpListener;
use tokio::task::JoinSet;

use super::Host;
use crate::trouble::{Kind, Result, Trouble, note};

/// Six digits don't stand up to endless guessing.
const WRONG_CODES: usize = 5;

pub enum Event {
    /// Ready: advertise this, and show the code.
    Ready { code: String, service: String, port: u16, txt: Vec<(String, String)> },
    /// The phone is asking for the code.
    Connected,
    WrongCode,
}

/// Pairs, and writes the pairing file to `save`.
pub async fn pair(name: &str, save: &Path, cancel: &AtomicBool, report: &(dyn Fn(Event) + Send + Sync)) -> Result<()> {
    let host = Arc::new(Host::new(name));
    let listener = listen()?;
    let port = listener.local_addr()?.port();
    note(format!("waiting to be paired on port {port}"));
    report(Event::Ready { code: host.pin().into(), service: host.service_name().into(), port, txt: host.txt() });

    let mut talks = JoinSet::new();
    let mut wrong = 0;
    loop {
        tokio::select! {
            connection = listener.accept() => {
                let (stream, from) = connection?;
                note(format!("a device connected to pair, over IPv{}", if from.ip().to_canonical().is_ipv4() { 4 } else { 6 }));
                _ = stream.set_nodelay(true);
                report(Event::Connected);
                let host = host.clone();
                talks.spawn(async move {
                    tokio::time::timeout(Duration::from_secs(600), host.accept(stream)).await
                });
            }
            Some(result) = talks.join_next() => match result {
                Ok(Ok(Ok(file))) => {
                    std::fs::write(save, file)?;
                    note("paired");
                    return Ok(());
                }
                Ok(Ok(Err(IdeviceError::RemotePairing(RemotePairingError::SrpAuthFailed)))) => {
                    wrong += 1;
                    note(format!("wrong code ({wrong})"));
                    if wrong == WRONG_CODES {
                        return Err(Trouble::new(Kind::Code, "The code was wrong too many times. Start again for a new one."));
                    }
                    report(Event::WrongCode);
                }
                Ok(Ok(Err(e))) => note(format!("pairing broke off: {e}")),
                Ok(Err(_)) => note("pairing took too long"),
                Err(e) => note(format!("pairing failed: {e}")),
            },
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(Trouble::new(Kind::Cancelled, "Pairing was cancelled."));
        }
    }
}

/// On every address the phone may use.
fn listen() -> std::io::Result<TcpListener> {
    let both = || -> std::io::Result<Socket> {
        let socket = Socket::new(Domain::IPV6, Type::STREAM, None)?;
        socket.set_only_v6(false)?;
        socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)).into())?;
        Ok(socket)
    };
    let socket = both().or_else(|_| {
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).into())?;
        std::io::Result::Ok(socket)
    })?;
    socket.listen(16)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}
