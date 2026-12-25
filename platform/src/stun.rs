//! A minimal STUN server (RFC 5389 binding requests only). A device sends one datagram and learns the
//! address and port the Internet sees it at; two devices that swap those can open a direct connection
//! through their NATs. Nothing is stored or logged, and it never sees the devices' traffic.

use std::net::{IpAddr, SocketAddr};

const MAGIC: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// The answer to `packet` if it is a binding request from `from`.
pub fn respond(packet: &[u8], from: SocketAddr) -> Option<Vec<u8>> {
    if packet.len() < 20 || u16::from_be_bytes([packet[0], packet[1]]) != BINDING_REQUEST {
        return None;
    }
    if u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]) != MAGIC {
        return None;
    }
    let declared = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    if declared + 20 != packet.len() {
        return None;
    }
    let mut value = vec![0u8, if from.is_ipv4() { 1 } else { 2 }];
    value.extend_from_slice(&(from.port() ^ (MAGIC >> 16) as u16).to_be_bytes());
    let mut mask = MAGIC.to_be_bytes().to_vec();
    mask.extend_from_slice(&packet[8..20]);
    let octets: Vec<u8> = match from.ip() {
        IpAddr::V4(a) => a.octets().to_vec(),
        IpAddr::V6(a) => a.octets().to_vec(),
    };
    value.extend(octets.iter().zip(mask.iter()).map(|(a, m)| a ^ m));

    let mut out = Vec::with_capacity(32 + value.len());
    out.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    out.extend_from_slice(&((4 + value.len()) as u16).to_be_bytes());
    out.extend_from_slice(&packet[4..20]);
    out.extend_from_slice(&XOR_MAPPED_ADDRESS.to_be_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(&value);
    Some(out)
}

/// Answers binding requests on `socket` until the task is dropped.
pub async fn serve(socket: tokio::net::UdpSocket) {
    let mut buf = [0u8; 512];
    loop {
        let Ok((n, from)) = socket.recv_from(&mut buf).await else { continue };
        if let Some(reply) = respond(&buf[..n], from) {
            let _ = socket.send_to(&reply, from).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_with_the_senders_address() {
        let mut request = vec![0, 1, 0, 0, 0x21, 0x12, 0xA4, 0x42];
        request.extend_from_slice(&[7u8; 12]);
        let from: SocketAddr = "203.0.113.9:54321".parse().unwrap();
        let reply = respond(&request, from).unwrap();
        assert_eq!(&reply[0..2], &[0x01, 0x01]);
        assert_eq!(&reply[8..20], &[7u8; 12], "same transaction id");
        // XOR-MAPPED-ADDRESS: family, port and address masked with the magic cookie
        assert_eq!(&reply[20..22], &[0x00, 0x20]);
        let port = u16::from_be_bytes([reply[26], reply[27]]) ^ 0x2112;
        assert_eq!(port, 54321);
        let ip: Vec<u8> = reply[28..32].iter().zip([0x21, 0x12, 0xA4, 0x42]).map(|(a, m)| a ^ m).collect();
        assert_eq!(ip, vec![203, 0, 113, 9]);
    }

    #[test]
    fn ignores_anything_else() {
        let from: SocketAddr = "203.0.113.9:1".parse().unwrap();
        assert!(respond(b"hello", from).is_none());
        let mut wrong_cookie = vec![0, 1, 0, 0, 1, 2, 3, 4];
        wrong_cookie.extend_from_slice(&[0u8; 12]);
        assert!(respond(&wrong_cookie, from).is_none());
    }
}
