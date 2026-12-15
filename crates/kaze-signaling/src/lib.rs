//! Servidor e cliente de sinalização mínima, STUN RFC 5389 e Relay UDP E2EE do Kaze Link.
//!
//! Filosofia:
//! - Zero armazenamento de conteúdo ou dados pessoais.
//! - Registro em memória com expiração automática por TTL.
//! - Relay apenas encaminha datagramas QUIC/TLS 1.3 já criptografados ponta-a-ponta.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Mutex;

pub mod http_client;
pub use http_client::*;

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

#[derive(Debug, Error)]
pub enum SignalingError {
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("resposta STUN inválida")]
    InvalidStun,
    #[error("código de acesso não encontrado ou expirado")]
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostEndpointInfo {
    pub fingerprint: String,
    pub device_name: String,
    pub local_addrs: Vec<SocketAddr>,
    pub public_addr: Option<SocketAddr>,
    pub relay_addr: Option<SocketAddr>,
    pub relay_session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SignalRequest {
    RegisterHost {
        access_code: String,
        fingerprint: String,
        device_name: String,
        local_addrs: Vec<SocketAddr>,
        public_addr: Option<SocketAddr>,
        ttl_secs: u64,
    },
    ResolveCode {
        access_code: String,
    },
    RenewCode {
        old_code: String,
        new_code: String,
        ttl_secs: u64,
    },
    Unregister {
        access_code: String,
    },
    HeartbeatPresence {
        fingerprint: String,
        device_name: String,
        local_addrs: Vec<SocketAddr>,
        public_addr: Option<SocketAddr>,
    },
    QueryPresence {
        fingerprints: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceInfo {
    pub fingerprint: String,
    pub device_name: String,
    pub online: bool,
    pub local_addrs: Vec<SocketAddr>,
    pub public_addr: Option<SocketAddr>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SignalResponse {
    Registered {
        relay_session_id: String,
    },
    Resolved(HostEndpointInfo),
    Presence(Vec<PresenceInfo>),
    Ok,
    Error(String),
}

struct HostEntry {
    info: HostEndpointInfo,
    expires_at: Instant,
}

struct PresenceEntry {
    device_name: String,
    local_addrs: Vec<SocketAddr>,
    public_addr: Option<SocketAddr>,
    last_seen: Instant,
}

#[derive(Default)]
struct SignalingState {
    by_code: HashMap<String, HostEntry>,
    presence: HashMap<String, PresenceEntry>,
}

impl SignalingState {
    fn purge_expired(&mut self) {
        let now = Instant::now();
        self.by_code.retain(|_, v| v.expires_at > now);
        self.presence
            .retain(|_, v| now.duration_since(v.last_seen) < Duration::from_secs(90));
    }
}

fn normalize_code(c: &str) -> String {
    c.chars()
        .filter(|ch| *ch != '-' && !ch.is_whitespace())
        .flat_map(|ch| ch.to_uppercase())
        .collect()
}

fn random_session_id() -> String {
    let mut buf = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Servidor de sinalização em memória (zero logs de conteúdo).
pub struct SignalingServer {
    listener: TcpListener,
    relay_addr: Option<SocketAddr>,
    state: Arc<Mutex<SignalingState>>,
}

impl SignalingServer {
    pub async fn bind(addr: SocketAddr, relay_addr: Option<SocketAddr>) -> Result<Self, SignalingError> {
        let listener = TcpListener::bind(addr).await?;
        Ok(Self {
            listener,
            relay_addr,
            state: Arc::new(Mutex::new(SignalingState::default())),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, SignalingError> {
        Ok(self.listener.local_addr()?)
    }

    pub async fn run(self) -> Result<(), SignalingError> {
        loop {
            let (stream, peer_addr) = self.listener.accept().await?;
            let state = self.state.clone();
            let relay = self.relay_addr;
            tokio::spawn(async move {
                let _ = handle_signal_conn(stream, peer_addr, state, relay).await;
            });
        }
    }
}

async fn handle_signal_conn(
    stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<Mutex<SignalingState>>,
    relay_addr: Option<SocketAddr>,
) -> Result<(), SignalingError> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    while reader.read_line(&mut line).await? > 0 {
        let resp = match serde_json::from_str::<SignalRequest>(line.trim()) {
            Ok(req) => process_request(req, peer_addr, &state, relay_addr).await,
            Err(e) => SignalResponse::Error(format!("requisição inválida: {e}")),
        };
        let mut out = serde_json::to_vec(&resp)?;
        out.push(b'\n');
        write_half.write_all(&out).await?;
        line.clear();
    }
    Ok(())
}

async fn process_request(
    req: SignalRequest,
    peer_addr: SocketAddr,
    state: &Arc<Mutex<SignalingState>>,
    relay_addr: Option<SocketAddr>,
) -> SignalResponse {
    let mut st = state.lock().await;
    st.purge_expired();
    match req {
        SignalRequest::RegisterHost {
            access_code,
            fingerprint,
            device_name,
            local_addrs,
            public_addr,
            ttl_secs,
        } => {
            let key = normalize_code(&access_code);
            let relay_session_id = random_session_id();
            let observed_pub = public_addr.or(Some(peer_addr));
            let ttl = Duration::from_secs(ttl_secs.clamp(30, 3600));
            st.by_code.insert(
                key,
                HostEntry {
                    info: HostEndpointInfo {
                        fingerprint,
                        device_name,
                        local_addrs,
                        public_addr: observed_pub,
                        relay_addr,
                        relay_session_id: relay_session_id.clone(),
                    },
                    expires_at: Instant::now() + ttl,
                },
            );
            SignalResponse::Registered { relay_session_id }
        }
        SignalRequest::ResolveCode { access_code } => {
            let key = normalize_code(&access_code);
            match st.by_code.get(&key) {
                Some(entry) => SignalResponse::Resolved(entry.info.clone()),
                None => SignalResponse::Error("código não encontrado ou expirado".into()),
            }
        }
        SignalRequest::RenewCode {
            old_code,
            new_code,
            ttl_secs,
        } => {
            let old_key = normalize_code(&old_code);
            let new_key = normalize_code(&new_code);
            if let Some(mut entry) = st.by_code.remove(&old_key) {
                entry.expires_at = Instant::now() + Duration::from_secs(ttl_secs.clamp(30, 3600));
                st.by_code.insert(new_key, entry);
                SignalResponse::Ok
            } else {
                SignalResponse::Error("código anterior não encontrado".into())
            }
        }
        SignalRequest::Unregister { access_code } => {
            st.by_code.remove(&normalize_code(&access_code));
            SignalResponse::Ok
        }
        SignalRequest::HeartbeatPresence {
            fingerprint,
            device_name,
            local_addrs,
            public_addr,
        } => {
            st.presence.insert(
                fingerprint,
                PresenceEntry {
                    device_name,
                    local_addrs,
                    public_addr: public_addr.or(Some(peer_addr)),
                    last_seen: Instant::now(),
                },
            );
            SignalResponse::Ok
        }
        SignalRequest::QueryPresence { fingerprints } => {
            let list = fingerprints
                .into_iter()
                .map(|fp| {
                    if let Some(p) = st.presence.get(&fp) {
                        PresenceInfo {
                            fingerprint: fp,
                            device_name: p.device_name.clone(),
                            online: true,
                            local_addrs: p.local_addrs.clone(),
                            public_addr: p.public_addr,
                        }
                    } else {
                        PresenceInfo {
                            fingerprint: fp,
                            device_name: String::new(),
                            online: false,
                            local_addrs: Vec::new(),
                            public_addr: None,
                        }
                    }
                })
                .collect();
            SignalResponse::Presence(list)
        }
    }
}

pub struct SignalingClient {
    server_addr: SocketAddr,
}

impl SignalingClient {
    pub fn new(server_addr: SocketAddr) -> Self {
        Self { server_addr }
    }

    pub async fn send(&self, req: &SignalRequest) -> Result<SignalResponse, SignalingError> {
        let mut stream = TcpStream::connect(self.server_addr).await?;
        let mut payload = serde_json::to_vec(req)?;
        payload.push(b'\n');
        stream.write_all(&payload).await?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        if line.is_empty() {
            return Err(SignalingError::NotFound);
        }
        Ok(serde_json::from_str(line.trim())?)
    }
}

/// Constrói pacote STUN Binding Request (20 bytes, RFC 5389).
pub fn build_stun_binding_request(tx_id: [u8; 12]) -> [u8; 20] {
    let mut req = [0u8; 20];
    req[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    req[2..4].copy_from_slice(&0u16.to_be_bytes());
    req[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    req[8..20].copy_from_slice(&tx_id);
    req
}

/// Constrói resposta STUN Binding Response com `XOR-MAPPED-ADDRESS` (RFC 5389).
pub fn build_stun_binding_response(tx_id: [u8; 12], peer: SocketAddr) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
    let attr_len: u16 = match peer.ip() {
        IpAddr::V4(_) => 12,
        IpAddr::V6(_) => 24,
    };
    out.extend_from_slice(&attr_len.to_be_bytes());
    out.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    out.extend_from_slice(&tx_id);

    out.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
    match peer {
        SocketAddr::V4(v4) => {
            out.extend_from_slice(&8u16.to_be_bytes());
            out.push(0);
            out.push(0x01);
            let xport = v4.port() ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            out.extend_from_slice(&xport.to_be_bytes());
            let ip_u32 = u32::from_be_bytes(v4.ip().octets()) ^ STUN_MAGIC_COOKIE;
            out.extend_from_slice(&ip_u32.to_be_bytes());
        }
        SocketAddr::V6(v6) => {
            out.extend_from_slice(&20u16.to_be_bytes());
            out.push(0);
            out.push(0x02);
            let xport = v6.port() ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            out.extend_from_slice(&xport.to_be_bytes());
            let mut key = [0u8; 16];
            key[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            key[4..16].copy_from_slice(&tx_id);
            let octets = v6.ip().octets();
            for i in 0..16 {
                out.push(octets[i] ^ key[i]);
            }
        }
    }
    out
}

/// Decodifica `XOR-MAPPED-ADDRESS` ou `MAPPED-ADDRESS` de uma resposta STUN RFC 5389.
pub fn parse_stun_binding_response(buf: &[u8], expected_tx_id: &[u8; 12]) -> Result<SocketAddr, SignalingError> {
    if buf.len() < 20 {
        return Err(SignalingError::InvalidStun);
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let cookie = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if msg_type != STUN_BINDING_RESPONSE || cookie != STUN_MAGIC_COOKIE || &buf[8..20] != expected_tx_id {
        return Err(SignalingError::InvalidStun);
    }
    let attrs_end = (20 + msg_len).min(buf.len());
    let mut idx = 20usize;
    while idx + 4 <= attrs_end {
        let attr_type = u16::from_be_bytes([buf[idx], buf[idx + 1]]);
        let attr_len = u16::from_be_bytes([buf[idx + 2], buf[idx + 3]]) as usize;
        idx += 4;
        if idx + attr_len > attrs_end {
            break;
        }
        let val = &buf[idx..idx + attr_len];
        if attr_type == ATTR_XOR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            let xip = u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
            return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(xip)), xport));
        }
        if attr_type == ATTR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            return Ok(SocketAddr::new(IpAddr::V4(ip), port));
        }
        let padded = (attr_len + 3) & !3;
        idx += padded;
    }
    Err(SignalingError::InvalidStun)
}

/// Descobre IP:porta público usando o próprio socket UDP que será entregue ao QUIC.
pub fn stun_discover_public_addr(
    sock: &StdUdpSocket,
    stun_server: SocketAddr,
    timeout: Duration,
) -> Result<SocketAddr, SignalingError> {
    let mut tx_id = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut tx_id);
    let req = build_stun_binding_request(tx_id);
    let prev_to = sock.read_timeout().ok().flatten();
    sock.set_read_timeout(Some(timeout))?;
    sock.send_to(&req, stun_server)?;

    let mut buf = [0u8; 512];
    let res = match sock.recv_from(&mut buf) {
        Ok((n, _)) => parse_stun_binding_response(&buf[..n], &tx_id),
        Err(e) => Err(SignalingError::Io(e)),
    };
    let _ = sock.set_read_timeout(prev_to);
    res
}

/// Servidor STUN mínimo para testes locais ou auto-hospedagem junto ao signaling.
pub async fn run_stun_server(bind_addr: SocketAddr) -> Result<SocketAddr, SignalingError> {
    let sock = UdpSocket::bind(bind_addr).await?;
    let local = sock.local_addr()?;
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((n, peer)) = sock.recv_from(&mut buf).await {
            if n >= 20 && u16::from_be_bytes([buf[0], buf[1]]) == STUN_BINDING_REQUEST {
                if let Ok(tx) = <[u8; 12]>::try_from(&buf[8..20]) {
                    let resp = build_stun_binding_response(tx, peer);
                    let _ = sock.send_to(&resp, peer).await;
                }
            }
        }
    });
    Ok(local)
}

/// Relay UDP opaco para fallback quando NAT simétrico impede P2P direto.
/// Formato de pacote no relay: `[magic: "KR" (2B)][session_id (16B)][role: 0=host|1=cli (1B)][payload E2EE]`.
pub async fn run_udp_relay(bind_addr: SocketAddr) -> Result<SocketAddr, SignalingError> {
    let sock = UdpSocket::bind(bind_addr).await?;
    let local = sock.local_addr()?;
    tokio::spawn(async move {
        let mut sessions: HashMap<[u8; 16], (Option<SocketAddr>, Option<SocketAddr>, Instant)> =
            HashMap::new();
        let mut buf = vec![0u8; 2048];
        let mut last_purge = Instant::now();

        while let Ok((n, src)) = sock.recv_from(&mut buf).await {
            if n < 19 || &buf[0..2] != b"KR" {
                continue;
            }
            let Ok(sid) = <[u8; 16]>::try_from(&buf[2..18]) else {
                continue;
            };
            let role = buf[18];
            let entry = sessions.entry(sid).or_insert((None, None, Instant::now()));
            entry.2 = Instant::now();
            let dst = if role == 0 {
                entry.0 = Some(src);
                entry.1
            } else {
                entry.1 = Some(src);
                entry.0
            };
            if let Some(target) = dst {
                let _ = sock.send_to(&buf[..n], target).await;
            }
            if last_purge.elapsed() > Duration::from_secs(30) {
                sessions.retain(|_, v| v.2.elapsed() < Duration::from_secs(120));
                last_purge = Instant::now();
            }
        }
    });
    Ok(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_rfc5389_xor_mapped_round_trip() {
        let tx = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let peer: SocketAddr = "177.82.14.99:45891".parse().unwrap();
        let resp = build_stun_binding_response(tx, peer);
        let parsed = parse_stun_binding_response(&resp, &tx).unwrap();
        assert_eq!(parsed, peer);
    }

    #[tokio::test]
    async fn signaling_register_resolve_renew_and_presence() {
        let relay = run_udp_relay("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let srv = SignalingServer::bind("127.0.0.1:0".parse().unwrap(), Some(relay))
            .await
            .unwrap();
        let srv_addr = srv.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = srv.run().await;
        });

        let cli = SignalingClient::new(srv_addr);
        let resp = cli
            .send(&SignalRequest::RegisterHost {
                access_code: "KAZ-482-917".into(),
                fingerprint: "AABB-CCDD-1122-3344".into(),
                device_name: "Notebook-Taki".into(),
                local_addrs: vec!["192.168.1.25:45891".parse().unwrap()],
                public_addr: None,
                ttl_secs: 300,
            })
            .await
            .unwrap();
        assert!(matches!(resp, SignalResponse::Registered { .. }));

        let resolved = cli
            .send(&SignalRequest::ResolveCode {
                access_code: "kaz482917".into(),
            })
            .await
            .unwrap();
        let SignalResponse::Resolved(info) = resolved else {
            panic!("esperado Resolved");
        };
        assert_eq!(info.device_name, "Notebook-Taki");
        assert_eq!(info.relay_addr, Some(relay));

        // Renovar código invalida o antigo
        let _ = cli
            .send(&SignalRequest::RenewCode {
                old_code: "KAZ-482-917".into(),
                new_code: "NEW-999-111".into(),
                ttl_secs: 300,
            })
            .await
            .unwrap();
        let old_res = cli
            .send(&SignalRequest::ResolveCode {
                access_code: "KAZ-482-917".into(),
            })
            .await
            .unwrap();
        assert!(matches!(old_res, SignalResponse::Error(_)));
    }

    #[tokio::test]
    async fn stun_and_opaque_udp_relay_end_to_end() {
        let stun_addr = run_stun_server("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let sock = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        let expected_addr = sock.local_addr().unwrap();
        let mapped = tokio::task::spawn_blocking(move || {
            stun_discover_public_addr(&sock, stun_addr, Duration::from_secs(1))
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(mapped, expected_addr);

        let relay_addr = run_udp_relay("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let host = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let sid = [7u8; 16];
        let mut h_pkt = Vec::from(&b"KR"[..]);
        h_pkt.extend_from_slice(&sid);
        h_pkt.push(0);
        h_pkt.extend_from_slice(b"host-hello");
        host.send_to(&h_pkt, relay_addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;

        let mut c_pkt = Vec::from(&b"KR"[..]);
        c_pkt.extend_from_slice(&sid);
        c_pkt.push(1);
        c_pkt.extend_from_slice(b"e2ee-quic-ciphertext");
        client.send_to(&c_pkt, relay_addr).await.unwrap();

        let mut buf = [0u8; 256];
        let (n, _) = host.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[19..n], b"e2ee-quic-ciphertext");
    }
}
