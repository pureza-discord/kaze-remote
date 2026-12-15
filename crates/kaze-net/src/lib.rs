//! Transporte QUIC de ultra baixa latência (quinn + TLS 1.3 E2EE) e descoberta LAN.
//!
//! Canais isolados por prioridade:
//! - Input / InputAck: QUIC Unreliable Datagrams (nunca bloqueados por vídeo)
//! - Vídeo delta pequeno: QUIC Unreliable Datagrams com descarte de frames antigos
//! - Keyframes / Vídeo grande: Unidirectional QUIC streams efêmeros
//! - Controle / Permissões: Bidirectional QUIC stream

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kaze_crypto::{
    build_quinn_client_config_pinned_or_e2ee, build_quinn_server_config, generate_ephemeral_tls,
    CryptoError,
};
use kaze_proto::{
    encode_video_chunk, AudioDatagram, ControlMessage, FramePacketHeader, InputAck, InputDatagram,
    ProtoError, VideoCodec, MAX_VIDEO_CHUNK_DATA,
};
use kaze_signaling::HostEndpointInfo;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::net::UdpSocket;

pub mod transport;
pub use transport::*;

pub const DEFAULT_QUIC_PORT: u16 = 45891;
pub const DEFAULT_DISCOVERY_PORT: u16 = 45890;
const DATAGRAM_VIDEO_CHUNK_THRESHOLD: usize = 32;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("erro criptográfico/TLS: {0}")]
    Crypto(#[from] CryptoError),
    #[error("erro de protocolo: {0}")]
    Proto(#[from] ProtoError),
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro QUIC conexão: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("erro QUIC escrita: {0}")]
    Write(#[from] quinn::WriteError),
    #[error("erro QUIC leitura: {0}")]
    ReadExact(#[from] quinn::ReadExactError),
    #[error("erro QUIC stream fechado: {0}")]
    ClosedStream(#[from] quinn::ClosedStream),
    #[error("erro QUIC datagrama: {0}")]
    SendDatagram(#[from] quinn::SendDatagramError),
    #[error("erro ao conectar: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("erro JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("falha no transporte: {0}")]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct ReceivedVideoFrame {
    pub frame_id: u64,
    pub capture_ts_us: u64,
    pub width: u16,
    pub height: u16,
    pub codec: VideoCodec,
    pub keyframe: bool,
    pub payload: Vec<u8>,
}

#[derive(Default)]
struct VideoRxState {
    queue: VecDeque<ReceivedVideoFrame>,
    last_delivered_id: u64,
    last_keyframe_id: u64,
    delivered_any_keyframe: bool,
    awaiting_keyframe: bool,
    keyframe_needed: bool,
}

/// Mailbox de recepção de baixa latência e integridade H.264/Delta-Tile.
/// - Sempre que chega um novo keyframe (IDR), descarta imediatamente todos os frames anteriores (zero fila acumulada).
/// - Nunca descarta um P-frame intermediário isolado deixando o próximo P-frame corromper a imagem:
///   se o decoder atrasar (> 4 frames), esvazia a fila, aguarda o próximo IDR e sinaliza `take_keyframe_needed()`.
pub struct LatestVideoRxMailbox {
    state: std::sync::Mutex<VideoRxState>,
    dropped: std::sync::atomic::AtomicU64,
}

impl Default for LatestVideoRxMailbox {
    fn default() -> Self {
        Self::new()
    }
}

impl LatestVideoRxMailbox {
    pub fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(VideoRxState::default()),
            dropped: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn push_latest(&self, vf: ReceivedVideoFrame) {
        let mut st = self.state.lock().unwrap();
        if vf.keyframe {
            if st.delivered_any_keyframe && vf.frame_id <= st.last_keyframe_id {
                self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            // Keyframe novo descarta apenas frames antigos (<= kf.frame_id) e se posiciona antes dos mais novos (> kf.frame_id)
            let kf_id = vf.frame_id;
            let before = st.queue.len();
            st.queue.retain(|f| f.frame_id > kf_id);
            let removed = (before - st.queue.len()) as u64;
            if removed > 0 {
                self.dropped.fetch_add(removed, std::sync::atomic::Ordering::Relaxed);
            }
            st.awaiting_keyframe = false;
            st.keyframe_needed = false;
            st.queue.push_front(vf);
            return;
        }

        if vf.frame_id <= st.last_delivered_id {
            self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        // Se estamos aguardando um keyframe para recuperar integridade, ignora P-frames órfãos
        if st.awaiting_keyframe {
            self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        // Se um P-frame chegou antes ou com ID menor/igual ao último da fila, ignora fora de ordem
        if st.queue.back().is_some_and(|b| vf.frame_id <= b.frame_id) {
            self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        // Limite estrito de fila (máx 4 frames): se lotar, limpa e pede keyframe imediato ao host
        if st.queue.len() >= 4 {
            let prev = st.queue.len() as u64 + 1;
            st.queue.clear();
            self.dropped.fetch_add(prev, std::sync::atomic::Ordering::Relaxed);
            st.awaiting_keyframe = true;
            st.keyframe_needed = true;
            return;
        }
        st.queue.push_back(vf);
    }

    pub fn take_latest(&self) -> Option<ReceivedVideoFrame> {
        let mut st = self.state.lock().unwrap();
        let f = st.queue.pop_front()?;
        if f.keyframe {
            st.delivered_any_keyframe = true;
            st.last_keyframe_id = st.last_keyframe_id.max(f.frame_id);
        }
        st.last_delivered_id = st.last_delivered_id.max(f.frame_id);
        Some(f)
    }

    /// Retorna `true` (uma vez) quando um overflow exigiu descartar P-frames e o viewer deve pedir IDR ao host.
    pub fn take_keyframe_needed(&self) -> bool {
        let mut st = self.state.lock().unwrap();
        let v = st.keyframe_needed;
        st.keyframe_needed = false;
        v
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[derive(Debug, Clone)]
pub enum InboundDatagram {
    Video(ReceivedVideoFrame),
    Input(InputDatagram),
    InputAck(InputAck),
    Audio(AudioDatagram),
}

/// Remontador zero-queue de chunks de vídeo recebidos via datagramas QUIC.
/// Qualquer frame incompleto mais antigo que `latest_frame_id` é descartado imediatamente.
pub struct VideoChunkReassembler {
    latest_completed_id: u64,
    inflight_id: u64,
    width: u16,
    height: u16,
    capture_ts_us: u64,
    codec: VideoCodec,
    keyframe: bool,
    chunk_count: u16,
    chunks: HashMap<u16, Vec<u8>>,
    pub dropped_incomplete_frames: u64,
}

impl Default for VideoChunkReassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoChunkReassembler {
    pub fn new() -> Self {
        Self {
            latest_completed_id: 0,
            inflight_id: 0,
            width: 0,
            height: 0,
            capture_ts_us: 0,
            codec: VideoCodec::KazeTileLz4,
            keyframe: false,
            chunk_count: 0,
            chunks: HashMap::new(),
            dropped_incomplete_frames: 0,
        }
    }

    pub fn push_chunk(&mut self, header: FramePacketHeader, data: &[u8]) -> Option<ReceivedVideoFrame> {
        if header.chunk_count == 0 || header.chunk_idx >= header.chunk_count {
            return None;
        }
        if header.frame_id <= self.latest_completed_id {
            return None;
        }
        if header.frame_id > self.inflight_id {
            if self.inflight_id > 0 && !self.chunks.is_empty() {
                self.dropped_incomplete_frames += 1;
            }
            self.inflight_id = header.frame_id;
            self.width = header.width;
            self.height = header.height;
            self.capture_ts_us = header.capture_ts_us;
            self.codec = header.codec;
            self.keyframe = header.keyframe;
            self.chunk_count = header.chunk_count;
            self.chunks.clear();
        } else if header.frame_id < self.inflight_id {
            return None;
        }

        self.chunks.entry(header.chunk_idx).or_insert_with(|| data.to_vec());
        if self.chunks.len() == self.chunk_count as usize {
            let mut payload = Vec::new();
            for idx in 0..self.chunk_count {
                if let Some(part) = self.chunks.get(&idx) {
                    payload.extend_from_slice(part);
                }
            }
            self.chunks.clear();
            self.latest_completed_id = self.inflight_id;
            return Some(ReceivedVideoFrame {
                frame_id: self.inflight_id,
                capture_ts_us: self.capture_ts_us,
                width: self.width,
                height: self.height,
                codec: self.codec,
                keyframe: self.keyframe,
                payload,
            });
        }
        None
    }
}

/// Envia um frame codificado pelo canal ideal:
/// - Frames delta pequenos -> QUIC Unreliable Datagrams (latência mínima)
/// - Keyframes ou frames grandes -> QUIC unidirectional stream independente
pub async fn send_video_frame(
    conn: &quinn::Connection,
    frame_id: u64,
    capture_ts_us: u64,
    width: u16,
    height: u16,
    codec: VideoCodec,
    keyframe: bool,
    payload: &[u8],
) -> Result<(), NetError> {
    let max_chunk = conn
        .max_datagram_size()
        .unwrap_or(1150)
        .saturating_sub(kaze_proto::VIDEO_CHUNK_HEADER_SIZE)
        .min(MAX_VIDEO_CHUNK_DATA)
        .max(256);

    let chunk_count = payload.len().div_ceil(max_chunk).max(1);
    if codec == VideoCodec::KazeTileLz4 && !keyframe && chunk_count <= DATAGRAM_VIDEO_CHUNK_THRESHOLD {
        for (idx, slice) in payload.chunks(max_chunk).enumerate() {
            let pkt = encode_video_chunk(
                frame_id,
                capture_ts_us,
                width,
                height,
                codec,
                keyframe,
                idx as u16,
                chunk_count as u16,
                slice,
            )?;
            conn.send_datagram(Bytes::from(pkt))?;
        }
        return Ok(());
    }

    let mut uni = conn.open_uni().await?;
    let mut hdr = Vec::with_capacity(28 + payload.len());
    let fhdr = FramePacketHeader {
        frame_id,
        capture_ts_us,
        width,
        height,
        codec,
        keyframe,
        chunk_idx: 0,
        chunk_count: 1,
        payload_len: 0,
    };
    fhdr.encode_into(&mut hdr);
    hdr.truncate(kaze_proto::VIDEO_CHUNK_HEADER_SIZE);
    let len_bytes = (payload.len() as u32).to_be_bytes();
    uni.write_all(&len_bytes).await?;
    uni.write_all(&hdr).await?;
    uni.write_all(payload).await?;
    uni.finish()?;
    Ok(())
}

pub async fn recv_video_from_uni(mut recv: quinn::RecvStream) -> Result<ReceivedVideoFrame, NetError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let payload_len = u32::from_be_bytes(len_buf) as usize;
    if payload_len > 32 * 1024 * 1024 {
        return Err(NetError::Other("frame stream excede 32 MB".into()));
    }
    let mut hdr_buf = [0u8; kaze_proto::VIDEO_CHUNK_HEADER_SIZE];
    recv.read_exact(&mut hdr_buf).await?;
    let (hdr, _) = FramePacketHeader::decode(&hdr_buf)?;
    let mut payload = vec![0u8; payload_len];
    recv.read_exact(&mut payload).await?;
    Ok(ReceivedVideoFrame {
        frame_id: hdr.frame_id,
        capture_ts_us: hdr.capture_ts_us,
        width: hdr.width,
        height: hdr.height,
        codec: hdr.codec,
        keyframe: hdr.keyframe,
        payload,
    })
}

pub fn decode_datagram(
    bytes: &[u8],
    reassembler: &mut VideoChunkReassembler,
) -> Result<Option<InboundDatagram>, NetError> {
    if bytes.len() < 2 {
        return Ok(None);
    }
    match &bytes[0..2] {
        b"KI" => Ok(Some(InboundDatagram::Input(InputDatagram::decode(bytes)?))),
        b"KA" => Ok(Some(InboundDatagram::InputAck(InputAck::decode(bytes)?))),
        b"KU" => Ok(Some(InboundDatagram::Audio(AudioDatagram::decode(bytes)?))),
        b"KV" => {
            let (hdr, data) = FramePacketHeader::decode(bytes)?;
            Ok(reassembler.push_chunk(hdr, data).map(InboundDatagram::Video))
        }
        _ => Ok(None),
    }
}

pub async fn send_control_msg(
    send: &mut quinn::SendStream,
    msg: &ControlMessage,
) -> Result<(), NetError> {
    let json = serde_json::to_vec(msg)?;
    let len = (json.len() as u32).to_be_bytes();
    send.write_all(&len).await?;
    send.write_all(&json).await?;
    Ok(())
}

pub async fn recv_control_msg(recv: &mut quinn::RecvStream) -> Result<ControlMessage, NetError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > 1024 * 1024 {
        return Err(NetError::Other("mensagem de controle excede 1 MB".into()));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

pub fn create_quic_server(bind_addr: SocketAddr) -> Result<quinn::Endpoint, NetError> {
    let tls = generate_ephemeral_tls("kaze-link-host")?;
    let server_cfg = build_quinn_server_config(&tls)?;
    let endpoint = quinn::Endpoint::server(server_cfg, bind_addr)?;
    Ok(endpoint)
}

/// Cria servidor QUIC reutilizando um `std::net::UdpSocket` já aberto (mesma porta do STUN + hole punching).
pub fn create_quic_server_with_socket(std_sock: StdUdpSocket) -> Result<quinn::Endpoint, NetError> {
    let tls = generate_ephemeral_tls("kaze-link-host")?;
    let server_cfg = build_quinn_server_config(&tls)?;
    let endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        Some(server_cfg),
        std_sock,
        Arc::new(quinn::TokioRuntime),
    )?;
    Ok(endpoint)
}

/// Testa conectividade direta QUIC/UDP para um IP:porta com timeout curto e devolve RTT em ms.
pub async fn probe_direct_quic(remote_addr: SocketAddr, timeout: Duration) -> Result<f64, String> {
    let t0 = std::time::Instant::now();
    match tokio::time::timeout(timeout, connect_quic_client(remote_addr)).await {
        Ok(Ok((ep, conn))) => {
            let rtt_ms = t0.elapsed().as_secs_f64() * 1000.0;
            conn.close(0u32.into(), b"probe");
            drop(ep);
            Ok(rtt_ms)
        }
        Ok(Err(e)) => Err(format!("Conexão recusada ou falhou ({e}). Verifique se o Host está ativo e a porta UDP {} está liberada no firewall.", remote_addr.port())),
        Err(_) => Err(format!("Sem resposta em {} após {} ms — firewall bloqueando UDP {}, host pausado ou roteador sem encaminhamento de porta.", remote_addr, timeout.as_millis(), remote_addr.port())),
    }
}

pub async fn connect_quic_client(remote_addr: SocketAddr) -> Result<(quinn::Endpoint, quinn::Connection), NetError> {
    let client_cfg = build_quinn_client_config_pinned_or_e2ee(None)?;
    let bind: SocketAddr = if remote_addr.is_ipv6() {
        "[::]:0".parse().unwrap()
    } else {
        "0.0.0.0:0".parse().unwrap()
    };
    let mut endpoint = quinn::Endpoint::client(bind)?;
    endpoint.set_default_client_config(client_cfg);
    let conn = endpoint.connect(remote_addr, "kaze-link-host")?.await?;
    Ok((endpoint, conn))
}

/// Realiza UDP hole punching enviando pequenos pacotes no mesmo socket que será usado pelo QUIC.
pub fn punch_udp_hole(sock: &StdUdpSocket, peer_addr: SocketAddr, attempts: usize) {
    for _ in 0..attempts.max(1) {
        let _ = sock.send_to(b"KAZE_PUNCH", peer_addr);
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Conecta via QUIC reaproveitando um `std::net::UdpSocket` já aberto (após STUN + hole punching).
pub async fn connect_quic_with_socket(
    std_sock: StdUdpSocket,
    remote_addr: SocketAddr,
) -> Result<(quinn::Endpoint, quinn::Connection), NetError> {
    let client_cfg = build_quinn_client_config_pinned_or_e2ee(None)?;
    let mut endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        None,
        std_sock,
        Arc::new(quinn::TokioRuntime),
    )?;
    endpoint.set_default_client_config(client_cfg);
    let conn = endpoint.connect(remote_addr, "kaze-link-host")?.await?;
    Ok((endpoint, conn))
}

/// Conexão inteligente com fallback: 1º LAN direta -> 2º P2P público (hole punching).
pub async fn connect_smart(
    info: &HostEndpointInfo,
    per_attempt_timeout: Duration,
) -> Result<(quinn::Endpoint, quinn::Connection, &'static str), NetError> {
    for &addr in &info.local_addrs {
        if let Ok(Ok(res)) = tokio::time::timeout(per_attempt_timeout, connect_quic_client(addr)).await
        {
            return Ok((res.0, res.1, "LAN"));
        }
    }
    if let Some(pub_addr) = info.public_addr {
        let bind: SocketAddr = if pub_addr.is_ipv6() {
            "[::]:0".parse().unwrap()
        } else {
            "0.0.0.0:0".parse().unwrap()
        };
        if let Ok(sock) = StdUdpSocket::bind(bind) {
            punch_udp_hole(&sock, pub_addr, 4);
            if let Ok(Ok(res)) =
                tokio::time::timeout(per_attempt_timeout, connect_quic_with_socket(sock, pub_addr)).await
            {
                return Ok((res.0, res.1, "P2P"));
            }
        }
    }
    Err(NetError::Other(
        "não foi possível alcançar o host via LAN nem P2P direto".into(),
    ))
}

/// Política de reconexão automática rápida em quedas temporárias de rede.
pub struct ReconnectPolicy {
    attempt: u32,
    max_attempts: u32,
}

impl ReconnectPolicy {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            attempt: 0,
            max_attempts,
        }
    }

    pub fn next_delay(&mut self) -> Option<Duration> {
        if self.attempt >= self.max_attempts {
            return None;
        }
        let ms = match self.attempt {
            0 => 500,
            1 => 1000,
            2 => 2000,
            _ => 4000,
        };
        self.attempt += 1;
        Some(Duration::from_millis(ms))
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanBeacon {
    pub magic: String,
    pub device_name: String,
    pub fingerprint: String,
    #[serde(default)]
    pub permanent_id: String,
    pub quic_port: u16,
}

#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    pub addr: SocketAddr,
    pub device_name: String,
    pub fingerprint: String,
    pub permanent_id: String,
    pub quic_port: u16,
}

/// Anuncia presença na LAN para descoberta automática entre Desktop e Notebook.
pub async fn run_lan_beacon_responder(
    device_name: String,
    fingerprint: String,
    quic_port: u16,
    discovery_port: u16,
) -> Result<(), NetError> {
    run_lan_beacon_responder_with_id(device_name, fingerprint, String::new(), quic_port, discovery_port).await
}

/// Anuncia presença na LAN incluindo o ID fixo de 9 dígitos para conexão em 1 clique.
pub async fn run_lan_beacon_responder_with_id(
    device_name: String,
    fingerprint: String,
    permanent_id: String,
    quic_port: u16,
    discovery_port: u16,
) -> Result<(), NetError> {
    let sock = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), discovery_port)).await?;
    sock.set_broadcast(true)?;
    let reply = serde_json::to_vec(&LanBeacon {
        magic: "KAZE_LINK_PONG".into(),
        device_name,
        fingerprint,
        permanent_id,
        quic_port,
    })?;

    let mut buf = [0u8; 512];
    loop {
        if let Ok((n, peer)) = sock.recv_from(&mut buf).await {
            if &buf[..n] == b"KAZE_LINK_PING" {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    }
}

/// Procura hosts Kaze Link ativos na rede local via broadcast direcionado em TODAS as sub-redes físicas.
/// Corrige o problema clássico do Windows onde `255.255.255.255` sai apenas pelo adaptador VirtualBox/WSL.
pub fn scan_lan_peers_with_subnets(
    discovery_port: u16,
    local_ipv4s: &[Ipv4Addr],
    timeout: Duration,
) -> Vec<DiscoveredPeer> {
    let mut sockets: Vec<StdUdpSocket> = Vec::new();

    // 1) Um socket por interface física para broadcast direcionado (ex.: 192.168.0.255 e 192.168.1.255)
    for &ip in local_ipv4s {
        if let Ok(s) = StdUdpSocket::bind(SocketAddr::new(IpAddr::V4(ip), 0)) {
            let _ = s.set_broadcast(true);
            let _ = s.set_nonblocking(true);
            let oct = ip.octets();
            let directed = Ipv4Addr::new(oct[0], oct[1], oct[2], 255);
            let _ = s.send_to(b"KAZE_LINK_PING", SocketAddr::new(IpAddr::V4(directed), discovery_port));
            let _ = s.send_to(b"KAZE_LINK_PING", SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), discovery_port));
            sockets.push(s);
        }
    }

    // 2) Socket genérico 0.0.0.0:0 (cobre broadcast global + localhost)
    if let Ok(s) = StdUdpSocket::bind("0.0.0.0:0") {
        let _ = s.set_broadcast(true);
        let _ = s.set_nonblocking(true);
        let _ = s.send_to(b"KAZE_LINK_PING", SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), discovery_port));
        let _ = s.send_to(b"KAZE_LINK_PING", SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), discovery_port));
        sockets.push(s);
    }

    let mut peers: Vec<DiscoveredPeer> = Vec::new();
    let mut buf = [0u8; 1024];
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        let mut got_any = false;
        for s in &sockets {
            while let Ok((n, src)) = s.recv_from(&mut buf) {
                got_any = true;
                if let Ok(b) = serde_json::from_slice::<LanBeacon>(&buf[..n]) {
                    if b.magic == "KAZE_LINK_PONG" {
                        let quic_addr = SocketAddr::new(src.ip(), b.quic_port);
                        if let Some(existing) = peers.iter_mut().find(|p| p.fingerprint == b.fingerprint) {
                            // Prefere IP real da LAN em vez de 127.0.0.1
                            if existing.addr.ip().is_loopback() && !quic_addr.ip().is_loopback() {
                                existing.addr = quic_addr;
                            }
                        } else {
                            peers.push(DiscoveredPeer {
                                addr: quic_addr,
                                device_name: b.device_name,
                                fingerprint: b.fingerprint,
                                permanent_id: b.permanent_id,
                                quic_port: b.quic_port,
                            });
                        }
                    }
                }
            }
        }
        if !got_any {
            std::thread::sleep(Duration::from_millis(12));
        }
    }
    peers
}

/// Procura hosts Kaze Link ativos na rede local via UDP broadcast.
pub fn scan_lan_peers(discovery_port: u16, timeout: Duration) -> Vec<DiscoveredPeer> {
    scan_lan_peers_with_subnets(discovery_port, &[], timeout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaze_proto::InputEvent;

    #[test]
    fn reassembler_drops_old_incomplete_frames() {
        let mut r = VideoChunkReassembler::new();
        let hdr1 = FramePacketHeader {
            frame_id: 10,
            capture_ts_us: 100,
            width: 1920,
            height: 1080,
            codec: VideoCodec::KazeTileLz4,
            keyframe: false,
            chunk_idx: 0,
            chunk_count: 2,
            payload_len: 4,
        };
        assert!(r.push_chunk(hdr1, b"abcd").is_none());

        // Frame 11 chega antes do chunk 1 do frame 10 -> frame 10 deve ser descartado.
        let hdr11 = FramePacketHeader {
            frame_id: 11,
            chunk_idx: 0,
            chunk_count: 1,
            ..hdr1
        };
        let out = r.push_chunk(hdr11, b"wxyz").unwrap();
        assert_eq!(out.frame_id, 11);
        assert_eq!(out.payload, b"wxyz");
        assert_eq!(r.dropped_incomplete_frames, 1);
    }

    #[tokio::test]
    async fn quic_loopback_video_and_input_latency() {
        let server_ep = create_quic_server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server_ep.local_addr().unwrap();

        let srv_task = tokio::spawn(async move {
            let incoming = server_ep.accept().await.unwrap();
            let conn = incoming.await.unwrap();

            // Envia um delta frame via datagrama e responde a 1 input datagram com ACK.
            send_video_frame(
                &conn,
                1,
                500,
                1280,
                720,
                VideoCodec::KazeTileLz4,
                false,
                &[1, 2, 3, 4, 5],
            )
            .await
            .unwrap();

            let dgram = conn.read_datagram().await.unwrap();
            let mut re = VideoChunkReassembler::new();
            let Some(InboundDatagram::Input(inp)) = decode_datagram(&dgram, &mut re).unwrap() else {
                panic!("esperado input");
            };
            let ack = InputAck {
                seq: inp.seq,
                echo_client_ts_us: inp.client_ts_us,
                host_inject_us: 25,
                control_state: kaze_proto::ControlOwnerState::RemoteActive,
            };
            conn.send_datagram(Bytes::from(ack.encode())).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        });

        let (_cli_ep, cli_conn) = connect_quic_client(addr).await.unwrap();
        let mut re = VideoChunkReassembler::new();
        let dgram = cli_conn.read_datagram().await.unwrap();
        let Some(InboundDatagram::Video(vf)) = decode_datagram(&dgram, &mut re).unwrap() else {
            panic!("esperado frame de vídeo");
        };
        assert_eq!(vf.frame_id, 1);
        assert_eq!(vf.payload, vec![1, 2, 3, 4, 5]);

        let inp = InputDatagram {
            seq: 9,
            client_ts_us: 12345,
            event: InputEvent::Ping,
        };
        cli_conn.send_datagram(Bytes::from(inp.encode())).unwrap();
        let ack_raw = cli_conn.read_datagram().await.unwrap();
        let Some(InboundDatagram::InputAck(ack)) = decode_datagram(&ack_raw, &mut re).unwrap() else {
            panic!("esperado input ack");
        };
        assert_eq!(ack.seq, 9);
        assert_eq!(ack.echo_client_ts_us, 12345);

        srv_task.await.unwrap();
    }

    #[tokio::test]
    async fn uni_stream_video_framing_preserves_exact_payload() {
        let server_ep = create_quic_server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server_ep.local_addr().unwrap();

        let big_tile_payload: Vec<u8> = (0..120_000).map(|i| ((i * 31 + 7) % 251) as u8).collect();
        let h264_payload: Vec<u8> = vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xC0, 0x28, 0xAA, 0xBB];
        let tile_expected = big_tile_payload.clone();
        let h264_expected = h264_payload.clone();

        let srv_task = tokio::spawn(async move {
            let incoming = server_ep.accept().await.unwrap();
            let conn = incoming.await.unwrap();
            send_video_frame(
                &conn,
                42,
                9000,
                1920,
                1080,
                VideoCodec::KazeTileLz4,
                true,
                &big_tile_payload,
            )
            .await
            .unwrap();
            send_video_frame(
                &conn,
                43,
                10000,
                1920,
                1080,
                VideoCodec::H264,
                false,
                &h264_payload,
            )
            .await
            .unwrap();
            let _ = conn.closed().await;
        });

        let (_cli_ep, cli_conn) = connect_quic_client(addr).await.unwrap();
        let mut received = Vec::new();
        for _ in 0..2 {
            let r = cli_conn.accept_uni().await.unwrap();
            received.push(recv_video_from_uni(r).await.unwrap());
        }
        let f1 = received.iter().find(|f| f.frame_id == 42).unwrap();
        assert_eq!(f1.codec, VideoCodec::KazeTileLz4);
        assert_eq!(f1.payload, tile_expected);

        let f2 = received.iter().find(|f| f.frame_id == 43).unwrap();
        assert_eq!(f2.codec, VideoCodec::H264);
        assert_eq!(f2.payload, h264_expected);

        cli_conn.close(0u32.into(), b"ok");
        srv_task.await.unwrap();
    }

    #[test]
    fn video_rx_mailbox_preserves_keyframe_even_out_of_order() {
        let mb = LatestVideoRxMailbox::new();
        let mk = |id: u64, kf: bool| ReceivedVideoFrame {
            frame_id: id,
            capture_ts_us: id * 100,
            width: 1280,
            height: 720,
            codec: VideoCodec::H264,
            keyframe: kf,
            payload: vec![id as u8],
        };

        // 1) P-frame #2 chega antes do Keyframe #1
        mb.push_latest(mk(2, false));
        mb.push_latest(mk(1, true));
        let first = mb.take_latest().unwrap();
        assert_eq!(first.frame_id, 1);
        assert!(first.keyframe);
        let second = mb.take_latest().unwrap();
        assert_eq!(second.frame_id, 2);

        // 2) Keyframe #10 seguido de P-frames #11, #12, #13 -> entrega em ordem contígua (sem corromper cadeia H.264!)
        mb.push_latest(mk(10, true));
        mb.push_latest(mk(11, false));
        mb.push_latest(mk(12, false));
        mb.push_latest(mk(13, false));
        assert_eq!(mb.take_latest().unwrap().frame_id, 10);
        assert_eq!(mb.take_latest().unwrap().frame_id, 11);
        assert_eq!(mb.take_latest().unwrap().frame_id, 12);
        assert_eq!(mb.take_latest().unwrap().frame_id, 13);
        assert!(mb.take_latest().is_none());

        // 3) Overflow (> 4 frames acumulados) limpa fila e sinaliza pedido de novo keyframe IDR
        mb.push_latest(mk(20, true));
        mb.push_latest(mk(21, false));
        mb.push_latest(mk(22, false));
        mb.push_latest(mk(23, false));
        mb.push_latest(mk(24, false)); // 5o item -> overflow controlado
        assert!(mb.take_keyframe_needed());
        assert!(mb.take_latest().is_none());
        // Próximo IDR #30 recupera instantaneamente
        mb.push_latest(mk(30, true));
        assert_eq!(mb.take_latest().unwrap().frame_id, 30);
    }
}
