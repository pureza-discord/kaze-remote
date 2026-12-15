//! Wake-on-LAN (Magic Packet IEEE 802.3 / UDP broadcast).

use std::net::{SocketAddr, UdpSocket};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WolError {
    #[error("endereço MAC inválido (use AA:BB:CC:DD:EE:FF ou AA-BB-CC-DD-EE-FF)")]
    InvalidMac,
    #[error("erro de socket UDP: {0}")]
    Io(#[from] std::io::Error),
}

pub fn parse_mac(mac: &str) -> Result<[u8; 6], WolError> {
    let cleaned: String = mac
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if cleaned.len() != 12 {
        return Err(WolError::InvalidMac);
    }
    let mut out = [0u8; 6];
    for i in 0..6 {
        out[i] = u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16)
            .map_err(|_| WolError::InvalidMac)?;
    }
    Ok(out)
}

pub fn build_magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut pkt = [0xFFu8; 102];
    for i in 0..16 {
        let start = 6 + i * 6;
        pkt[start..start + 6].copy_from_slice(&mac);
    }
    pkt
}

pub fn send_wake_on_lan(mac: &str, broadcast_addr: SocketAddr) -> Result<(), WolError> {
    let mac_bytes = parse_mac(mac)?;
    let pkt = build_magic_packet(mac_bytes);
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    sock.send_to(&pkt, broadcast_addr)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wol_magic_packet_format() {
        let mac = parse_mac("AA:BB:CC:DD:EE:FF").unwrap();
        assert_eq!(mac, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        let pkt = build_magic_packet(mac);
        assert_eq!(&pkt[0..6], &[0xFF; 6]);
        assert_eq!(&pkt[6..12], &mac);
        assert_eq!(&pkt[96..102], &mac);
        assert!(parse_mac("invalid").is_err());
    }
}
