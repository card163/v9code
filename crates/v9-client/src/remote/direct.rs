//! A direct connection between two devices, to carry the tunnel's frames without the platform's relay.
//!
//! Both devices find the addresses they can be reached at: the ones of their network cards (the same
//! network) and the one a STUN server sees (through the router). They swap those over the encrypted
//! channel, send each other a few packets so that both routers let the other's traffic in, and the
//! controlling device opens a QUIC connection to the controlled one. QUIC here is a reliable, ordered
//! pipe, nothing more: whoever else reaches the port fails the certificate pin and the secret token,
//! and everything the pipe carries is Noise ciphertext (see `secure`) that the relay carried before.
//!
//! None of this has to work: when a router refuses, the relay stays the route.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc as tokio_mpsc;

const ALPN: &[u8] = b"v9-direct/1";
/// The largest frame taken from the pipe (a sealed message part is far smaller).
const MAX_FRAME: usize = 1024 * 1024;
const TOKEN_LEN: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Opens the QUIC connection.
    Controller,
    /// Waits for it.
    Controlled,
}

/// What a device tells the other so that they can find each other. It travels inside the encrypted channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub addrs: Vec<String>,
    /// SHA-256 of the device's one-off certificate, hex.
    pub fp: String,
    /// Chosen by the controlling device; the controlled one only lets a connection in that knows it (hex).
    #[serde(default)]
    pub token: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// This device's half of the offer is ready to be sent.
    Local(Offer),
    /// The direct connection works.
    Up(SocketAddr),
    Frame(Vec<u8>),
    /// It stopped working after it was up.
    Down(String),
    /// It could not be made; the relay carries on.
    Failed(String),
}

pub struct Options {
    /// The STUN servers (`host:port`); called on the connection's own thread, so it may block.
    pub stun: Box<dyn FnOnce() -> Vec<String> + Send>,
    /// Offer 127.0.0.1 as an address (tests: one machine).
    pub loopback: bool,
    /// How long to try to connect before giving up.
    pub timeout: Duration,
}

impl Options {
    pub fn new(stun: Box<dyn FnOnce() -> Vec<String> + Send>) -> Options {
        Options { stun, loopback: false, timeout: Duration::from_secs(15) }
    }
}

enum Cmd {
    Peer(Offer),
    Close,
}

pub struct Direct {
    out: tokio_mpsc::UnboundedSender<Vec<u8>>,
    cmd: tokio_mpsc::UnboundedSender<Cmd>,
    rx: mpsc::Receiver<Event>,
}

impl Direct {
    /// Starts finding a way. The controlled device has the controller's offer already; the controller
    /// gives the answer to [`Direct::set_peer`] when it comes.
    pub fn start(role: Role, peer: Option<Offer>, options: Options, repaint: Arc<dyn Fn() + Send + Sync>) -> Direct {
        let (out_tx, out_rx) = tokio_mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        if let Some(peer) = peer {
            let _ = cmd_tx.send(Cmd::Peer(peer));
        }
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let emit: Emit = Arc::new(move |event| {
                let _ = event_tx.send(event);
                repaint();
            });
            if let Err(reason) = runtime.block_on(run(role, options, out_rx, cmd_rx, emit.clone())) {
                emit(Event::Failed(reason));
            }
        });
        Direct { out: out_tx, cmd: cmd_tx, rx: event_rx }
    }

    pub fn set_peer(&self, offer: Offer) {
        let _ = self.cmd.send(Cmd::Peer(offer));
    }

    /// Queues a frame; it is only sent once the connection is up (the caller waits for `Event::Up`).
    pub fn send(&self, frame: Vec<u8>) {
        let _ = self.out.send(frame);
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    pub fn close(&self) {
        let _ = self.cmd.send(Cmd::Close);
    }
}

type Emit = Arc<dyn Fn(Event) + Send + Sync>;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(super::direct_provider())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

fn random_token() -> Result<[u8; TOKEN_LEN], String> {
    let mut token = [0u8; TOKEN_LEN];
    getrandom::fill(&mut token).map_err(|e| format!("no random source: {e}"))?;
    Ok(token)
}

async fn run(
    role: Role,
    options: Options,
    out: tokio_mpsc::UnboundedReceiver<Vec<u8>>,
    mut cmd: tokio_mpsc::UnboundedReceiver<Cmd>,
    emit: Emit,
) -> Result<(), String> {
    let Options { stun, loopback, timeout } = options;
    // the socket that asks STUN is the one QUIC uses: the router gives a socket one public port
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| format!("no UDP socket: {e}"))?;
    let port = socket.local_addr().map_err(|e| e.to_string())?.port();
    let servers = stun();
    let mut addrs = local_addrs(port, loopback);
    for mapped in stun_mapped(&socket, &servers) {
        if !addrs.contains(&mapped) {
            addrs.push(mapped);
        }
    }

    let certified = rcgen::generate_simple_self_signed(vec!["v9".to_string()]).map_err(|e| format!("certificate: {e}"))?;
    let cert = certified.cert.der().clone();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der());
    let fp = hex(&Sha256::digest(cert.as_ref()));
    let my_token = if role == Role::Controller { Some(random_token()?) } else { None };
    emit(Event::Local(Offer { addrs: addrs.iter().map(|a| a.to_string()).collect(), fp: fp.clone(), token: my_token.map(|t| hex(&t)).unwrap_or_default() }));

    // the other's half
    let peer = match tokio::time::timeout(timeout.max(Duration::from_secs(20)), cmd.recv()).await {
        Ok(Some(Cmd::Peer(offer))) => offer,
        Ok(Some(Cmd::Close)) | Ok(None) => return Ok(()),
        Err(_) => return Err("the other device did not answer".into()),
    };
    let targets: Vec<SocketAddr> = peer.addrs.iter().filter_map(|a| a.parse().ok()).filter(|a: &SocketAddr| usable_target(a, loopback)).collect();
    if targets.is_empty() {
        return Err("the other device offered no address".into());
    }
    let peer_fp = unhex(&peer.fp).filter(|f| f.len() == 32).ok_or("the other device sent a bad certificate fingerprint")?;
    let token = match my_token {
        Some(t) => t.to_vec(),
        None => unhex(&peer.token).filter(|t| t.len() == TOKEN_LEN).ok_or("the other device sent no token")?,
    };

    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    let punch = socket.try_clone().map_err(|e| e.to_string())?;
    let endpoint = quinn::Endpoint::new(quinn::EndpointConfig::default(), Some(server_config(cert, key)?), socket, Arc::new(quinn::TokioRuntime))
        .map_err(|e| format!("QUIC: {e}"))?;

    // let the router know that these addresses are talked to, so their answers are let in
    let punching = {
        let targets = targets.clone();
        tokio::spawn(async move {
            for _ in 0..80 {
                for target in &targets {
                    let _ = punch.send_to(b"v9-punch", target);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
    };

    let deadline = Instant::now() + timeout;
    let connected = match role {
        Role::Controller => connect(&endpoint, &targets, &peer_fp, &token, deadline).await,
        Role::Controlled => accept(&endpoint, &token, deadline).await,
    };
    punching.abort();
    let (connection, send, recv) = connected?;
    emit(Event::Up(connection.remote_address()));
    pipe(connection, send, recv, out, cmd, emit).await;
    endpoint.close(0u32.into(), b"done");
    // the goodbye has to leave before the socket goes
    let _ = tokio::time::timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
    Ok(())
}

/// Addresses of the network cards that others on the same network can use.
fn local_addrs(port: u16, loopback: bool) -> Vec<SocketAddr> {
    let mut found = Vec::new();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        let IpAddr::V4(ip) = interface.ip() else { continue };
        if ip.is_unspecified() || ip.is_link_local() || ip.is_multicast() || (ip.is_loopback() && !loopback) {
            continue;
        }
        let addr = SocketAddr::new(IpAddr::V4(ip), port);
        if !found.contains(&addr) {
            found.push(addr);
        }
    }
    found
}

/// What the other device offers is not trusted to point us at anything odd.
fn usable_target(addr: &SocketAddr, loopback: bool) -> bool {
    match addr.ip() {
        IpAddr::V4(ip) => !(ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || ip.is_link_local() || (ip.is_loopback() && !loopback)) && addr.port() != 0,
        IpAddr::V6(_) => false,
    }
}

// ----------------------------------------------------------------------------- STUN

fn stun_request(transaction: &[u8; 12]) -> [u8; 20] {
    let mut packet = [0u8; 20];
    packet[1] = 1; // binding request
    packet[4..8].copy_from_slice(&0x2112_A442u32.to_be_bytes());
    packet[8..].copy_from_slice(transaction);
    packet
}

/// The address a binding response says the request came from.
fn stun_parse(packet: &[u8], transaction: &[u8; 12]) -> Option<SocketAddr> {
    if packet.len() < 20 || packet[0..2] != [0x01, 0x01] || packet[8..20] != transaction[..] {
        return None;
    }
    let end = (20 + u16::from_be_bytes([packet[2], packet[3]]) as usize).min(packet.len());
    let mut at = 20;
    while at + 4 <= end {
        let kind = u16::from_be_bytes([packet[at], packet[at + 1]]);
        let len = u16::from_be_bytes([packet[at + 2], packet[at + 3]]) as usize;
        let value = packet.get(at + 4..at + 4 + len)?;
        let xor = kind == 0x0020;
        if (xor || kind == 0x0001) && len >= 8 && value[1] == 1 {
            let (mut port, mut ip) = (u16::from_be_bytes([value[2], value[3]]), [value[4], value[5], value[6], value[7]]);
            if xor {
                port ^= 0x2112;
                for (b, m) in ip.iter_mut().zip(0x2112_A442u32.to_be_bytes()) {
                    *b ^= m;
                }
            }
            return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port));
        }
        at += 4 + len.div_ceil(4) * 4;
    }
    None
}

/// Asks up to three STUN servers which address they see this socket at. Blocking, a few seconds at worst.
fn stun_mapped(socket: &UdpSocket, servers: &[String]) -> Vec<SocketAddr> {
    let mut found = Vec::new();
    let _ = socket.set_read_timeout(Some(Duration::from_millis(700)));
    for server in servers.iter().take(3) {
        let Some(target) = server.to_socket_addrs().ok().and_then(|mut a| a.find(|a| a.is_ipv4())) else { continue };
        let mut transaction = [0u8; 12];
        if getrandom::fill(&mut transaction).is_err() {
            continue;
        }
        'tries: for _ in 0..2 {
            if socket.send_to(&stun_request(&transaction), target).is_err() {
                break;
            }
            let until = Instant::now() + Duration::from_millis(700);
            let mut buf = [0u8; 512];
            while Instant::now() < until {
                match socket.recv_from(&mut buf) {
                    Ok((n, from)) if from == target => {
                        if let Some(mapped) = stun_parse(&buf[..n], &transaction) {
                            if !found.contains(&mapped) {
                                found.push(mapped);
                            }
                            break 'tries;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
    }
    let _ = socket.set_read_timeout(None);
    found
}

// ----------------------------------------------------------------------------- QUIC

fn transport() -> Result<Arc<quinn::TransportConfig>, String> {
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(5)));
    transport.max_idle_timeout(Some(quinn::IdleTimeout::try_from(Duration::from_secs(20)).map_err(|e| e.to_string())?));
    Ok(Arc::new(transport))
}

fn server_config(cert: rustls::pki_types::CertificateDer<'static>, key: rustls::pki_types::PrivatePkcs8KeyDer<'static>) -> Result<quinn::ServerConfig, String> {
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .map_err(|e| e.to_string())?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = QuicServerConfig::try_from(tls).map_err(|e| e.to_string())?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(transport()?);
    Ok(config)
}

/// Accepts the one certificate whose hash was agreed on over the encrypted channel.
#[derive(Debug)]
struct Pinned {
    fp: Vec<u8>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if Sha256::digest(end_entity.as_ref()).as_slice() == self.fp.as_slice() {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("this is not the device's certificate".into()))
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &rustls::pki_types::CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(fp: &[u8]) -> Result<quinn::ClientConfig, String> {
    let provider = provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { fp: fp.to_vec(), provider }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = QuicClientConfig::try_from(tls).map_err(|e| e.to_string())?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    config.transport_config(transport()?);
    Ok(config)
}

type Connected = (quinn::Connection, quinn::SendStream, quinn::RecvStream);

/// Tries every address of the other device, again and again, until one answers or time is up.
async fn connect(endpoint: &quinn::Endpoint, targets: &[SocketAddr], fp: &[u8], token: &[u8], deadline: Instant) -> Result<Connected, String> {
    let config = client_config(fp)?;
    while Instant::now() < deadline {
        let mut attempts = tokio::task::JoinSet::new();
        for target in targets {
            let (endpoint, config, token, target) = (endpoint.clone(), config.clone(), token.to_vec(), *target);
            attempts.spawn(async move {
                // Give local candidates a head start over a NAT hairpin.
                if matches!(target.ip(), IpAddr::V4(ip) if !ip.is_private() && !ip.is_loopback()) {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                let connecting = endpoint.connect_with(config, target, "v9").ok()?;
                let connection = tokio::time::timeout(Duration::from_secs(3), connecting).await.ok()?.ok()?;
                let (mut send, mut recv) = connection.open_bi().await.ok()?;
                send.write_all(&token).await.ok()?;
                let mut ack = [0u8; 1];
                tokio::time::timeout(Duration::from_secs(3), recv.read_exact(&mut ack)).await.ok()?.ok()?;
                (ack[0] == 1).then_some((connection, send, recv))
            });
        }
        while let Some(done) = attempts.join_next().await {
            if let Ok(Some(connected)) = done {
                attempts.abort_all();
                return Ok(connected);
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    Err("no direct route to the other device".into())
}

/// Waits for the controller; a caller that does not know the token is turned away.
async fn accept(endpoint: &quinn::Endpoint, token: &[u8], deadline: Instant) -> Result<Connected, String> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let incoming = match tokio::time::timeout(left, endpoint.accept()).await {
            Ok(Some(incoming)) => incoming,
            Ok(None) => return Err("closed".into()),
            Err(_) => return Err("no direct route to the other device".into()),
        };
        let Ok(connecting) = incoming.accept() else { continue };
        let Ok(Ok(connection)) = tokio::time::timeout(Duration::from_secs(5), connecting).await else { continue };
        let checked = async {
            let (mut send, mut recv) = connection.accept_bi().await.ok()?;
            let mut given = [0u8; TOKEN_LEN];
            recv.read_exact(&mut given).await.ok()?;
            // compared without stopping at the first difference
            let same = given.iter().zip(token).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0 && token.len() == TOKEN_LEN;
            if !same {
                return None;
            }
            send.write_all(&[1]).await.ok()?;
            Some((send, recv))
        };
        match tokio::time::timeout(Duration::from_secs(5), checked).await {
            Ok(Some((send, recv))) => return Ok((connection, send, recv)),
            _ => connection.close(1u32.into(), b"refused"),
        }
    }
}

/// Frames in and out of the open connection until either side ends it.
async fn pipe(
    connection: quinn::Connection,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    mut out: tokio_mpsc::UnboundedReceiver<Vec<u8>>,
    mut cmd: tokio_mpsc::UnboundedReceiver<Cmd>,
    emit: Emit,
) {
    let reader = {
        let emit = emit.clone();
        tokio::spawn(async move {
            loop {
                let mut len = [0u8; 4];
                if recv.read_exact(&mut len).await.is_err() {
                    return;
                }
                let len = u32::from_be_bytes(len) as usize;
                if len > MAX_FRAME {
                    return;
                }
                let mut frame = vec![0u8; len];
                if recv.read_exact(&mut frame).await.is_err() {
                    return;
                }
                emit(Event::Frame(frame));
            }
        })
    };
    let reason = loop {
        tokio::select! {
            frame = out.recv() => match frame {
                Some(frame) => {
                    let mut wire = (frame.len() as u32).to_be_bytes().to_vec();
                    wire.extend_from_slice(&frame);
                    if send.write_all(&wire).await.is_err() {
                        break "write failed".to_string();
                    }
                }
                None => break "closed".to_string(),
            },
            command = cmd.recv() => match command {
                Some(Cmd::Close) | None => break "closed".to_string(),
                Some(Cmd::Peer(_)) => {}
            },
            _ = connection.closed() => break "connection closed".to_string(),
            _ = reader_done(&reader) => break "connection closed".to_string(),
        }
    };
    // what was queued before the end still goes out
    let _ = send.finish();
    connection.close(0u32.into(), b"done");
    reader.abort();
    emit(Event::Down(reason));
}

async fn reader_done(handle: &tokio::task::JoinHandle<()>) {
    while !handle.is_finished() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stun_answer_is_read_and_a_foreign_one_is_not() {
        let tx = [3u8; 12];
        let mut reply = vec![0x01, 0x01, 0, 12, 0x21, 0x12, 0xA4, 0x42];
        reply.extend_from_slice(&tx);
        // a SOFTWARE attribute first (padded to 4 bytes), then XOR-MAPPED-ADDRESS 175.160.203.58:61623
        reply.extend_from_slice(&[0x80, 0x22, 0, 3, b'a', b'b', b'c', 0]);
        let port = 61623u16 ^ 0x2112;
        let ip: Vec<u8> = [175u8, 160, 203, 58].iter().zip([0x21, 0x12, 0xA4, 0x42]).map(|(a, m)| a ^ m).collect();
        reply.extend_from_slice(&[0x00, 0x20, 0, 8, 0, 1]);
        reply.extend_from_slice(&port.to_be_bytes());
        reply.extend_from_slice(&ip);
        let len = (reply.len() - 20) as u16;
        reply[2..4].copy_from_slice(&len.to_be_bytes());
        assert_eq!(stun_parse(&reply, &tx), Some("175.160.203.58:61623".parse().unwrap()));
        assert_eq!(stun_parse(&reply, &[4u8; 12]), None, "someone else's transaction");
        assert_eq!(stun_parse(b"junk", &tx), None);
    }

    #[test]
    fn odd_addresses_from_the_other_device_are_not_connected_to() {
        for bad in ["0.0.0.0:5", "224.0.0.1:5", "169.254.1.1:5", "127.0.0.1:5", "10.0.0.1:0"] {
            assert!(!usable_target(&bad.parse().unwrap(), false), "{bad}");
        }
        assert!(usable_target(&"192.168.1.5:5000".parse().unwrap(), false));
        assert!(usable_target(&"127.0.0.1:5".parse().unwrap(), true));
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(unhex(&hex(&[0, 1, 254, 255])), Some(vec![0, 1, 254, 255]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }
}
