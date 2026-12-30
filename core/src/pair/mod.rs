//! Pairing the iPhone with itself (iOS 27 and later).
//!
//! From iOS 27 the phone starts the pairing: an app advertises a "pairable host" on the local
//! network, the person taps "Pair with …" under Settings > Privacy & Security > Developer Mode,
//! and types the code the host shows. This is that host.
//!
//! Adapted from idevice's `PairableHost` (https://github.com/jkcoxson/idevice, MIT, Copyright 2026
//! Jackson Coxson). The difference that matters: idevice makes up the code only once the phone has
//! connected, when Settings already covers this app. Here the code is chosen up front, so the app
//! can show it before the person leaves for Settings.

mod opack;
mod tlv;
pub mod wait;

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, Key, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use ed25519_dalek::Signer as _;
use hkdf::Hkdf;
use idevice::remote_pairing::errors::RemotePairingError;
use idevice::remote_pairing::{
    PairableHostInfo, RpPairingFile, RpPairingSocket, RpPairingSocketProvider,
};
use idevice::{IdeviceError, ReadWrite};
use idevice_srp::{client::SrpClient, groups::G_3072, server::SrpServer};
use plist::Value;
use plist_macro::{PlistExt, plist};
use rand::{Rng as _, RngExt as _};
use sha2::Sha512;
use tlv::PairingDataComponentType as Tt;

/// Both sides of Apple's pair-setup hash with this user name.
const SRP_USERNAME: &[u8] = b"Pair-Setup";
/// What iOS shows as the host's kind of computer.
const MODEL: &str = "Mac17,7";

/// A new identity for this app, ready to be advertised.
pub struct Host {
    file: RpPairingFile,
    info: PairableHostInfo,
    pin: String,
}

impl Host {
    pub fn new(name: &str) -> Self {
        Self {
            file: RpPairingFile::generate(name),
            info: PairableHostInfo::generate(name, MODEL),
            pin: format!("{:06}", rand::rng().random_range(0..1_000_000)),
        }
    }

    /// The code to type into Settings.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// The Bonjour service's name.
    pub fn service_name(&self) -> &str {
        &self.file.identifier
    }

    /// The Bonjour service's TXT record.
    pub fn txt(&self) -> Vec<(String, String)> {
        self.info.mdns_txt_records(&self.file.identifier)
    }

    /// Pairs with the phone on the other end. Returns the pairing file to save. If the code typed
    /// was wrong, the phone can connect and try again.
    pub async fn accept(&self, stream: impl ReadWrite) -> Result<Vec<u8>, IdeviceError> {
        let mut talk = Conversation {
            socket: RpPairingSocket::new_device(stream),
            sequence: 0,
        };
        self.handshake(&mut talk).await?;
        let file = self.pair_setup(&mut talk).await?;
        // Lets the last message arrive before hanging up.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        Ok(file)
    }

    async fn handshake<R: RpPairingSocketProvider>(
        &self,
        talk: &mut Conversation<R>,
    ) -> Result<(), IdeviceError> {
        let request = talk.socket.recv_plain().await?;
        let handshake = request
            .get_by("request")
            .and_then(|x| x.get_by("_0"))
            .and_then(|x| x.get_by("handshake"))
            .and_then(|x| x.get_by("_0"))
            .ok_or_else(|| unexpected("the phone's first message wasn't a handshake"))?;
        if handshake
            .get_by("hostOptions")
            .and_then(|x| x.get_by("attemptPairVerify"))
            .and_then(|x| x.as_boolean())
            .unwrap_or(false)
        {
            return Err(unexpected("the phone asked to verify an older pairing"));
        }

        let mut peer = plist::Dictionary::new();
        peer.insert("udid".into(), Value::String(self.info.udid.clone()));
        peer.insert("deviceKVSIncludesSensitiveInfo".into(), Value::Boolean(false));
        peer.insert("identifier".into(), Value::String(self.info.identifier.clone()));
        peer.insert("name".into(), Value::String(self.info.name.clone()));
        peer.insert("model".into(), Value::String(self.info.model.clone()));

        talk.send(plist!({
            "response": {
                "forRequestIdentifier": 0,
                "_1": {
                    "handshake": {
                        "_0": {
                            "wireProtocolVersion": Value::Integer(
                                (self.info.wire_protocol_version as i64).into(),
                            ),
                            "minimumSupportedWireProtocolVersion": 8,
                            "deviceOptions": {
                                "allowsPairSetup": true,
                                "allowsPinlessPairing": false,
                                "allowsIncomingTunnelConnections": false,
                                "allowsUpgradeOfLockdownPairings": false,
                                "allowsSharingSensitiveInfo": false
                            },
                            "peerDeviceInfo": Value::Dictionary(peer)
                        }
                    }
                }
            }
        }))
        .await
    }

    /// SRP pair-setup, messages M1 to M6, as the side that knows the code.
    async fn pair_setup<R: RpPairingSocketProvider>(
        &self,
        talk: &mut Conversation<R>,
    ) -> Result<Vec<u8>, IdeviceError> {
        let m1 = talk.recv_tlv().await?;
        expect_state(&m1, 1)?;

        // M2: our salt and public key.
        let srp_client = SrpClient::<Sha512>::new(&G_3072);
        let srp_server = SrpServer::<Sha512>::new(&G_3072);
        let mut salt = [0u8; 16];
        rand::rng().fill_bytes(&mut salt);
        let verifier = srp_client.compute_verifier(SRP_USERNAME, self.pin.as_bytes(), &salt);
        let (b_priv, b_pub) = loop {
            let mut b = [0u8; 32];
            rand::rng().fill_bytes(&mut b);
            let b_pub = srp_server.compute_public_ephemeral(&b, &verifier);
            if b_pub.len() == 384 {
                break (b, b_pub);
            }
        };
        let mut m2 = vec![entry(Tt::State, [2]), entry(Tt::Salt, salt)];
        m2.extend(chunked(Tt::PublicKey, &b_pub));
        talk.send_tlv(&m2).await?;

        // M3: the phone's public key, and its proof that the person typed our code.
        let m3 = talk.recv_tlv().await?;
        ensure_no_error(&m3)?;
        expect_state(&m3, 3)?;
        let a_pub = tlv::collect_component_data(&m3, Tt::PublicKey);
        let proof = tlv::collect_component_data(&m3, Tt::Proof);
        if a_pub.is_empty() || proof.is_empty() {
            return Err(unexpected("the phone's answer to the code was incomplete"));
        }
        let verifier = srp_server
            .process_reply(&b_priv, &verifier, &a_pub, SRP_USERNAME, &salt)
            .map_err(|_| RemotePairingError::SrpAuthFailed)?;
        if verifier.verify_client(&proof).is_err() {
            // 2 is "authentication failed": Settings then says the code was wrong.
            talk.send_tlv(&[entry(Tt::State, [4]), entry(Tt::ErrorResponse, [2])])
                .await?;
            return Err(RemotePairingError::SrpAuthFailed.into());
        }
        let session_key = verifier.key().to_vec();

        // M4: our own proof.
        talk.send_tlv(&[
            entry(Tt::State, [4]),
            entry(Tt::Proof, verifier.proof()),
        ])
        .await?;

        let cipher = {
            let mut key = [0u8; 32];
            Hkdf::<Sha512>::new(Some(b"Pair-Setup-Encrypt-Salt"), &session_key)
                .expand(b"Pair-Setup-Encrypt-Info", &mut key)
                .expect("32 bytes is a valid HKDF length");
            ChaCha20Poly1305::new(Key::from_slice(&key))
        };

        // M5: the phone's identity.
        let m5 = talk.recv_tlv().await?;
        ensure_no_error(&m5)?;
        expect_state(&m5, 5)?;
        let sealed = tlv::collect_component_data(&m5, Tt::EncryptedData);
        let plain = cipher
            .decrypt(
                Nonce::from_slice(b"\x00\x00\x00\x00PS-Msg05"),
                Payload { msg: &sealed, aad: b"" },
            )
            .map_err(RemotePairingError::ChachaEncryption)?;
        let alt_irk = phone_alt_irk(&tlv::deserialize_tlv8(&plain)?)?;

        // M6: ours.
        let identity = self.identity(&session_key);
        let sealed = cipher
            .encrypt(
                Nonce::from_slice(b"\x00\x00\x00\x00PS-Msg06"),
                Payload { msg: &identity, aad: b"" },
            )
            .map_err(RemotePairingError::ChachaEncryption)?;
        let mut m6 = chunked(Tt::EncryptedData, &sealed);
        m6.push(entry(Tt::State, [6]));
        talk.send_tlv(&m6).await?;

        let mut file = self.file.clone();
        file.alt_irk = Some(alt_irk);
        Ok(file.to_bytes())
    }

    /// Our identifier and long-term public key, signed, with a few facts about "this computer".
    fn identity(&self, session_key: &[u8]) -> Vec<u8> {
        let mut signed = vec![0u8; 32];
        Hkdf::<Sha512>::new(Some(b"Pair-Setup-Accessory-Sign-Salt"), session_key)
            .expand(b"Pair-Setup-Accessory-Sign-Info", &mut signed)
            .expect("32 bytes is a valid HKDF length");
        let public_key = self.file.e_public_key.to_bytes();
        signed.extend_from_slice(self.file.identifier.as_bytes());
        signed.extend_from_slice(&public_key);
        let signature = self.file.e_private_key.sign(&signed);

        let info = opack::plist_to_opack(&plist!({
            "altIRK": self.info.alt_irk.to_vec(),
            "btAddr": "11:22:33:44:55:66",
            "mac": vec![0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66],
            "remotepairing_serial_number": "AAAAAAAAAAAA",
            "accountID": self.file.identifier.as_str(),
            "remotepairing_udid": self.info.udid.as_str(),
            "model": self.info.model.as_str(),
            "name": self.info.name.as_str()
        }));

        let mut entries = vec![
            entry(Tt::Identifier, self.file.identifier.as_bytes()),
            entry(Tt::PublicKey, public_key),
            entry(Tt::Signature, signature.to_bytes()),
        ];
        entries.extend(chunked(Tt::Info, &info));
        tlv::serialize_tlv8(&entries)
    }
}

/// The socket and our own message counter (the phone keeps its own).
struct Conversation<R: RpPairingSocketProvider> {
    socket: R,
    sequence: usize,
}

impl<R: RpPairingSocketProvider> Conversation<R> {
    async fn send(&mut self, value: Value) -> Result<(), IdeviceError> {
        self.socket.send_plain(value, self.sequence).await?;
        self.sequence += 1;
        Ok(())
    }

    async fn send_tlv(&mut self, entries: &[tlv::TLV8Entry]) -> Result<(), IdeviceError> {
        let data = R::serialize_bytes(&tlv::serialize_tlv8(entries));
        self.send(plist!({
            "event": {
                "_0": {
                    "pairingData": {
                        "_0": {
                            "data": data,
                            "startNewSession": false,
                            "kind": "setupManualPairing"
                        }
                    }
                }
            }
        }))
        .await
    }

    async fn recv_tlv(&mut self) -> Result<Vec<tlv::TLV8Entry>, IdeviceError> {
        let message = self.socket.recv_plain().await?;
        let data = message
            .get_by("event")
            .and_then(|x| x.get_by("_0"))
            .and_then(|x| x.get_by("pairingData"))
            .and_then(|x| x.get_by("_0"))
            .and_then(|x| x.get_by("data"))
            .and_then(|x| R::deserialize_bytes(x.to_owned()))
            .ok_or_else(|| unexpected("pairing was cancelled on the phone"))?;
        Ok(tlv::deserialize_tlv8(&data)?)
    }
}

fn entry(tlv_type: Tt, data: impl AsRef<[u8]>) -> tlv::TLV8Entry {
    tlv::TLV8Entry { tlv_type, data: data.as_ref().to_vec() }
}

/// A TLV entry holds 255 bytes at most, so longer values are split.
fn chunked(tlv_type: Tt, data: &[u8]) -> Vec<tlv::TLV8Entry> {
    data.chunks(255).map(|part| entry(tlv_type, part)).collect()
}

fn ensure_no_error(entries: &[tlv::TLV8Entry]) -> Result<(), IdeviceError> {
    if tlv::contains_component(entries, Tt::ErrorResponse) {
        return Err(unexpected("the phone turned the pairing down"));
    }
    Ok(())
}

fn expect_state(entries: &[tlv::TLV8Entry], expected: u8) -> Result<(), IdeviceError> {
    let state = entries.iter().find(|e| e.tlv_type == Tt::State).and_then(|e| e.data.first());
    if state != Some(&expected) {
        return Err(unexpected(&format!("pairing step {expected} came out of order")));
    }
    Ok(())
}

/// The key that lets this app recognise the phone later. The rest of what it says isn't needed.
fn phone_alt_irk(identity: &[tlv::TLV8Entry]) -> Result<Vec<u8>, IdeviceError> {
    let info = tlv::collect_component_data(identity, Tt::Info);
    opack::opack_to_plist(&info)
        .ok()
        .and_then(|info| info.get_by("altIRK").and_then(|x| x.as_data()).map(<[u8]>::to_vec))
        .filter(|key| key.len() == 16)
        .ok_or_else(|| unexpected("the phone didn't send its identity"))
}

fn unexpected(what: &str) -> IdeviceError {
    IdeviceError::UnexpectedResponse(what.to_string())
}

/// For tests and logs: the TXT record's tag as iOS computes it.
#[allow(dead_code)]
fn auth_tag(info: &PairableHostInfo, name: &str) -> String {
    B64.encode(idevice::remote_pairing::compute_auth_tag(&info.alt_irk, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use idevice::remote_pairing::RemotePairingClient;
    use tokio::net::{TcpListener, TcpStream};

    /// Plays the phone: the same handshake and SRP client iOS runs, with whatever code was "typed".
    async fn phone(port: u16, typed: String) -> Result<(), IdeviceError> {
        let mut socket = RpPairingSocket::new(TcpStream::connect(("127.0.0.1", port)).await?);
        socket
            .send_plain(
                plist!({"request": {"_0": {"handshake": {"_0": {
                    "hostOptions": {"attemptPairVerify": false},
                    "wireProtocolVersion": 26
                }}}}}),
                0,
            )
            .await?;
        let answer = socket.recv_plain().await?;
        assert!(answer.get_by("response").is_some(), "{answer:?}");
        let mut file = RpPairingFile::generate("phone");
        RemotePairingClient::new(socket, "phone")
            .pair(&mut file, || async { typed.clone() })
            .await
    }

    async fn run(typed: impl Fn(&str) -> String) -> (Result<Vec<u8>, IdeviceError>, bool) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let host = Host::new("Load In");
        assert_eq!(host.pin().len(), 6);
        let phone = tokio::spawn(phone(port, typed(host.pin())));
        let (stream, _) = listener.accept().await.unwrap();
        let result = host.accept(stream).await;
        (result, phone.await.unwrap().is_ok())
    }

    #[tokio::test]
    async fn the_right_code_pairs() {
        let (file, _) = run(|pin| pin.to_string()).await;
        let file = RpPairingFile::from_bytes(&file.unwrap()).unwrap();
        assert_eq!(file.alt_irk().unwrap().len(), 16);
    }

    #[tokio::test]
    async fn a_wrong_code_does_not() {
        let (file, phone_ok) = run(|pin| if pin == "000000" { "111111" } else { "000000" }.into()).await;
        assert!(matches!(
            file,
            Err(IdeviceError::RemotePairing(RemotePairingError::SrpAuthFailed))
        ), "{file:?}");
        assert!(!phone_ok);
    }

    #[tokio::test]
    async fn a_second_try_with_the_right_code_works() {
        use std::sync::{Mutex, atomic::AtomicBool};
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("pairing.plist");
        let events = Mutex::new(vec![]);
        let report = |event| match event {
            wait::Event::Ready { code, port, .. } => {
                events.lock().unwrap().push("ready");
                tokio::spawn(async move {
                    // Something that connects and says nothing doesn't get in the way.
                    let _silent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                    let wrong = if code == "000000" { "111111" } else { "000000" };
                    assert!(phone(port, wrong.into()).await.is_err());
                    _ = phone(port, code).await;
                });
            }
            wait::Event::Connected => {}
            wait::Event::WrongCode => events.lock().unwrap().push("wrong"),
        };
        wait::pair("Load In", &save, &AtomicBool::new(false), &report).await.unwrap();
        assert_eq!(*events.lock().unwrap(), ["ready", "wrong"]);
        RpPairingFile::from_bytes(&std::fs::read(save).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn waiting_can_be_cancelled() {
        use crate::trouble::Kind;
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let e = wait::pair("Load In", std::path::Path::new("/nowhere"), &cancel, &|_| {}).await.unwrap_err();
        assert_eq!(e.kind, Kind::Cancelled);
    }

    #[test]
    fn the_advert_has_what_ios_looks_for() {
        let host = Host::new("Load In");
        let txt: std::collections::HashMap<_, _> = host.txt().into_iter().collect();
        assert_eq!(txt["name"], "Load In");
        assert_eq!(txt["identifier"], host.service_name());
        assert_eq!(txt["authTag"], auth_tag(&host.info, host.service_name()));
        assert_eq!(txt["model"], MODEL);
    }
}
