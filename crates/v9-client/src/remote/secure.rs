//! End-to-end encryption between two devices of one account. What crosses the platform's relay (and,
//! later, a direct connection) is ciphertext: the platform brokers the keys and the connection, and
//! cannot read or change the conversation.
//!
//! Each device has a long-term X25519 key. The controlling device knows the controlled one's public
//! key (from the platform's directory, checked against what it pinned) and opens a Noise `IK`
//! handshake: one message each way, both sides authenticated by their long-term keys, the session
//! keys made from fresh ephemeral keys (so an old session stays secret if a long-term key leaks later).
//! The handshake is bound to the tunnel and the two devices, so it cannot be replayed elsewhere.
//!
//! Whether the directory's keys are the right ones is for the people to check once, by comparing
//! [`safety_code`] on both screens; after that the keys are pinned (`account::Peer`).

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const PARAMS: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const ONCE_PARAMS: &str = "Noise_X_25519_ChaChaPoly_BLAKE2s";
/// Plaintext bytes per Noise message (the limit is 65535 with the tag).
const CHUNK: usize = 60_000;
/// The largest message a peer may make us assemble.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const MORE: u8 = 0;
const LAST: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<snow::Error> for Error {
    fn from(e: snow::Error) -> Error {
        Error(format!("encryption: {e}"))
    }
}

/// This device's long-term key pair. The private half stays in `account.json` (owner-only).
#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    private: String,
    /// Base64url without padding: what the platform's directory holds.
    pub public: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({})", self.public)
    }
}

impl Identity {
    pub fn generate() -> Identity {
        let pair = snow::Builder::new(params()).generate_keypair().expect("the system has a random source");
        Identity { private: URL_SAFE_NO_PAD.encode(&pair.private), public: URL_SAFE_NO_PAD.encode(&pair.public) }
    }

    /// Whether both halves are well-formed keys (a damaged file must not be used).
    pub fn is_valid(&self) -> bool {
        decode32(&self.private).is_some() && decode32(&self.public).is_some()
    }

    pub fn public_bytes(&self) -> [u8; 32] {
        decode32(&self.public).unwrap_or([0; 32])
    }

    fn private_bytes(&self) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(&self.private).unwrap_or_default()
    }
}

/// The pattern's name is a constant that is known to parse, so this cannot fail.
fn params() -> snow::params::NoiseParams {
    PARAMS.parse().expect("PARAMS is a valid Noise pattern name")
}

fn decode32(b64: &str) -> Option<[u8; 32]> {
    let bytes = URL_SAFE_NO_PAD.decode(b64).ok()?;
    let key: [u8; 32] = bytes.try_into().ok()?;
    key.iter().any(|&b| b != 0).then_some(key)
}

/// A public key as the platform lists it (base64url, 32 bytes, not all zero).
pub fn parse_public(b64: &str) -> Option<[u8; 32]> {
    decode32(b64)
}

/// What the two people compare on the two screens the first time two devices meet: 128 bits of a hash of
/// both public keys, as eight groups of four hex digits. A platform that put another key in the directory
/// would have to find keys whose codes agree on both sides, which takes about 2^64 tries.
pub fn safety_code(a: &[u8; 32], b: &[u8; 32]) -> String {
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    let mut hash = Sha256::new();
    hash.update(b"v9-safety-code-v1");
    hash.update(low);
    hash.update(high);
    let digest = hash.finalize();
    digest[..16].chunks(2).map(|pair| format!("{:02X}{:02X}", pair[0], pair[1])).collect::<Vec<_>>().join(" ")
}

/// What a handshake is bound to, so that it works for this tunnel and these two devices only.
pub struct Binding<'a> {
    pub tunnel: &'a str,
    pub controller: &'a str,
    pub controlled: &'a str,
}

impl Binding<'_> {
    fn prologue(&self) -> Vec<u8> {
        format!("v9-remote-v1\n{}\n{}\n{}", self.tunnel, self.controller, self.controlled).into_bytes()
    }
}

/// The controller's handshake, waiting for the answer.
pub struct Opening {
    state: snow::HandshakeState,
    expected: [u8; 32],
}

/// The controller's first message, for the controlled device whose public key is `peer`.
pub fn open(me: &Identity, peer: &[u8; 32], binding: &Binding) -> Result<(Opening, Vec<u8>), Error> {
    let mut state = snow::Builder::new(params())
        .local_private_key(&me.private_bytes())
        .remote_public_key(peer)
        .prologue(&binding.prologue())
        .build_initiator()?;
    let mut buf = vec![0u8; 512];
    let n = state.write_message(&[], &mut buf)?;
    buf.truncate(n);
    Ok((Opening { state, expected: *peer }, buf))
}

impl Opening {
    /// The controlled device's answer: the session, if it proves to hold the key that was expected.
    pub fn finish(mut self, answer: &[u8]) -> Result<Session, Error> {
        let mut buf = vec![0u8; 512];
        self.state.read_message(answer, &mut buf)?;
        if self.state.get_remote_static() != Some(&self.expected[..]) {
            return Err(Error("the other device is not the one that was asked for".into()));
        }
        Session::new(self.state.into_transport_mode()?, self.expected)
    }
}

/// The controlled device takes the controller's first message. `expected` is the key the platform said the
/// caller has (and, if pinned, the pinned one): a caller with any other key is refused before an answer is made.
pub fn accept(me: &Identity, binding: &Binding, first: &[u8], expected: &[u8; 32]) -> Result<(Session, Vec<u8>), Error> {
    let mut state = snow::Builder::new(params())
        .local_private_key(&me.private_bytes())
        .prologue(&binding.prologue())
        .build_responder()?;
    let mut buf = vec![0u8; 512];
    state.read_message(first, &mut buf)?;
    let caller: [u8; 32] = state.get_remote_static().and_then(|k| k.try_into().ok()).ok_or_else(|| Error("no key in the handshake".into()))?;
    if &caller != expected {
        return Err(Error("the caller's key is not the one the platform listed for it".into()));
    }
    let mut answer = vec![0u8; 512];
    let n = state.write_message(&[], &mut answer)?;
    answer.truncate(n);
    Ok((Session::new(state.into_transport_mode()?, caller)?, answer))
}

/// A message for a device that is not online: sealed in one go with the Noise `X` pattern, so that only the
/// holder of `peer`'s private key can open it, and it proves which long-term key sealed it. `context` (the two
/// devices) is bound in, so that it opens nowhere else. What comes out is the handshake and the frames of the
/// message, each with its length in front.
pub fn seal_once(me: &Identity, peer: &[u8; 32], context: &str, message: &[u8]) -> Result<Vec<u8>, Error> {
    let mut state = snow::Builder::new(once_params())
        .local_private_key(&me.private_bytes())
        .remote_public_key(peer)
        .prologue(context.as_bytes())
        .build_initiator()?;
    let mut first = vec![0u8; 512];
    let n = state.write_message(&[], &mut first)?;
    first.truncate(n);
    let mut session = Session::new(state.into_transport_mode()?, *peer)?;
    let frames = session.seal(message)?;
    let mut out = Vec::new();
    for frame in std::iter::once(first).chain(frames) {
        out.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        out.extend_from_slice(&frame);
    }
    Ok(out)
}

/// Opens what [`seal_once`] made, when it was sealed by the device whose key is `expected`.
pub fn open_once(me: &Identity, expected: &[u8; 32], context: &str, blob: &[u8]) -> Result<Vec<u8>, Error> {
    let mut frames = Vec::new();
    let mut at = 0usize;
    while at < blob.len() {
        let len = blob.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(|| Error("cut short".into()))?;
        let frame = blob.get(at + 4..at + 4 + len).ok_or_else(|| Error("cut short".into()))?;
        frames.push(frame);
        at += 4 + len;
    }
    let Some((first, rest)) = frames.split_first() else { return Err(Error("empty".into())) };
    let mut state = snow::Builder::new(once_params())
        .local_private_key(&me.private_bytes())
        .prologue(context.as_bytes())
        .build_responder()?;
    let mut buf = vec![0u8; 512];
    state.read_message(first, &mut buf)?;
    let sealed_by: [u8; 32] = state.get_remote_static().and_then(|k| k.try_into().ok()).ok_or_else(|| Error("no key in the message".into()))?;
    if &sealed_by != expected {
        return Err(Error("sealed by another key than the one the platform listed".into()));
    }
    let mut session = Session::new(state.into_transport_mode()?, sealed_by)?;
    for frame in rest {
        if let Some(message) = session.open(frame)? {
            return Ok(message);
        }
    }
    Err(Error("the message is not complete".into()))
}

fn once_params() -> snow::params::NoiseParams {
    ONCE_PARAMS.parse().expect("ONCE_PARAMS is a valid Noise pattern name")
}

/// An established session: messages of any size in, frames out, and back.
pub struct Session {
    transport: snow::TransportState,
    peer: [u8; 32],
    partial: Vec<u8>,
}

impl Session {
    fn new(transport: snow::TransportState, peer: [u8; 32]) -> Result<Session, Error> {
        Ok(Session { transport, peer, partial: Vec::new() })
    }

    /// The key the other end proved to hold.
    pub fn peer(&self) -> [u8; 32] {
        self.peer
    }

    /// One message as the frames to send, in order. Every frame is a complete Noise message.
    pub fn seal(&mut self, message: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
        if message.len() > MAX_MESSAGE {
            return Err(Error("message too large".into()));
        }
        let pieces: Vec<&[u8]> = if message.is_empty() { vec![&[][..]] } else { message.chunks(CHUNK).collect() };
        let last = pieces.len() - 1;
        let mut frames = Vec::with_capacity(pieces.len());
        for (i, piece) in pieces.into_iter().enumerate() {
            let mut plain = Vec::with_capacity(piece.len() + 1);
            plain.push(if i == last { LAST } else { MORE });
            plain.extend_from_slice(piece);
            let mut frame = vec![0u8; plain.len() + 16];
            let n = self.transport.write_message(&plain, &mut frame)?;
            frame.truncate(n);
            frames.push(frame);
        }
        Ok(frames)
    }

    /// A frame from the other end: `Some(message)` when it completes one. A frame that does not authenticate, is
    /// out of order, repeated or altered is an error, and the session must be dropped.
    pub fn open(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let mut plain = vec![0u8; frame.len()];
        let n = self.transport.read_message(frame, &mut plain)?;
        plain.truncate(n);
        let Some((&flag, body)) = plain.split_first() else { return Err(Error("empty frame".into())) };
        if self.partial.len() + body.len() > MAX_MESSAGE {
            self.partial.clear();
            return Err(Error("message too large".into()));
        }
        self.partial.extend_from_slice(body);
        match flag {
            LAST => Ok(Some(std::mem::take(&mut self.partial))),
            MORE => Ok(None),
            _ => Err(Error("bad frame".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    include!("secure/tests.rs");
}
