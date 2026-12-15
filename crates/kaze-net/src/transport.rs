//! Transporte multi-caminho unificado do Kaze Link com fallback automático:
//! 1. LAN direta UDP/QUIC (porta 45891)
//! 2. LAN direta TCP/TLS 1.3 (porta 45892)
//! 3. P2P Internet UDP/QUIC com hole punching
//! 4. Relay WebSocket/HTTPS porta 443 via Cloudflare Workers (atravessa qualquer CGNAT/firewall)

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use kaze_crypto::{
    build_rustls_client_config_ephemeral, build_rustls_server_config, generate_ephemeral_tls,
};
use kaze_proto::{AudioDatagram, ControlMessage, InputAck, InputDatagram, VideoCodec};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
pub use tokio_rustls::TlsAcceptor;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::{
    decode_datagram, recv_control_msg, recv_video_from_uni, send_control_msg, send_video_frame,
    InboundDatagram, LatestVideoRxMailbox, NetError, ReceivedVideoFrame, VideoChunkReassembler,
};

pub const DEFAULT_TCP_TLS_PORT: u16 = 45892;

const TAG_CONTROL: u8 = 0x01;
const TAG_VIDEO: u8 = 0x02;
const TAG_INPUT: u8 = 0x03;
const TAG_INPUT_ACK: u8 = 0x04;
const TAG_AUDIO: u8 = 0x05;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportPath {
    LanQuic,
    LanTcpTls,
    P2pQuic,
    CloudflareWss443,
}

impl TransportPath {
    pub fn label_pt(self) -> &'static str {
        match self {
            Self::LanQuic => "LAN Direta (QUIC)",
            Self::LanTcpTls => "LAN Direta (TCP/TLS)",
            Self::P2pQuic => "P2P Direto (UDP)",
            Self::CloudflareWss443 => "Relay Cloudflare (HTTPS 443)",
        }
    }

    pub fn is_relay(self) -> bool {
        matches!(self, Self::CloudflareWss443)
    }
}

#[derive(Debug, Clone)]
pub enum WireMessage {
    Control(ControlMessage),
    Video(ReceivedVideoFrame),
    Input(InputDatagram),
    InputAck(InputAck),
    Audio(AudioDatagram),
}

pub fn encode_wire(msg: &WireMessage) -> Result<Vec<u8>, NetError> {
    match msg {
        WireMessage::Control(c) => {
            let body = serde_json::to_vec(c)?;
            let mut out = Vec::with_capacity(1 + body.len());
            out.push(TAG_CONTROL);
            out.extend_from_slice(&body);
            Ok(out)
        }
        WireMessage::Video(v) => {
            let mut out = Vec::with_capacity(1 + 22 + v.payload.len());
            out.push(TAG_VIDEO);
            out.extend_from_slice(&v.frame_id.to_be_bytes());
            out.extend_from_slice(&v.capture_ts_us.to_be_bytes());
            out.extend_from_slice(&v.width.to_be_bytes());
            out.extend_from_slice(&v.height.to_be_bytes());
            out.push(v.codec as u8);
            out.push(u8::from(v.keyframe));
            out.extend_from_slice(&v.payload);
            Ok(out)
        }
        WireMessage::Input(i) => {
            let raw = i.encode();
            let mut out = Vec::with_capacity(1 + raw.len());
            out.push(TAG_INPUT);
            out.extend_from_slice(&raw);
            Ok(out)
        }
        WireMessage::InputAck(a) => {
            let raw = a.encode();
            let mut out = Vec::with_capacity(1 + raw.len());
            out.push(TAG_INPUT_ACK);
            out.extend_from_slice(&raw);
            Ok(out)
        }
        WireMessage::Audio(a) => {
            let raw = a.encode()?;
            let mut out = Vec::with_capacity(1 + raw.len());
            out.push(TAG_AUDIO);
            out.extend_from_slice(&raw);
            Ok(out)
        }
    }
}

pub fn decode_wire(bytes: &[u8]) -> Result<WireMessage, NetError> {
    let Some((&tag, rest)) = bytes.split_first() else {
        return Err(NetError::Other("mensagem vazia".into()));
    };
    match tag {
        TAG_CONTROL => Ok(WireMessage::Control(serde_json::from_slice(rest)?)),
        TAG_VIDEO => {
            if rest.len() < 22 {
                return Err(NetError::Other("frame video truncado".into()));
            }
            let frame_id = u64::from_be_bytes(rest[0..8].try_into().unwrap());
            let capture_ts_us = u64::from_be_bytes(rest[8..16].try_into().unwrap());
            let width = u16::from_be_bytes(rest[16..18].try_into().unwrap());
            let height = u16::from_be_bytes(rest[18..20].try_into().unwrap());
            let codec = VideoCodec::try_from(rest[20])?;
            let keyframe = rest[21] != 0;
            let payload = rest[22..].to_vec();
            Ok(WireMessage::Video(ReceivedVideoFrame {
                frame_id,
                capture_ts_us,
                width,
                height,
                codec,
                keyframe,
                payload,
            }))
        }
        TAG_INPUT => Ok(WireMessage::Input(InputDatagram::decode(rest)?)),
        TAG_INPUT_ACK => Ok(WireMessage::InputAck(InputAck::decode(rest)?)),
        TAG_AUDIO => Ok(WireMessage::Audio(AudioDatagram::decode(rest)?)),
        other => Err(NetError::Other(format!("tag desconhecida: {other}"))),
    }
}

/// Handle clonável para envio prioritário (controle/input/ack) e vídeo zero-queue.
#[derive(Clone)]
pub struct SessionSender {
    pub path: TransportPath,
    high_tx: mpsc::UnboundedSender<WireMessage>,
    video_tx: mpsc::Sender<ReceivedVideoFrame>,
    closed: Arc<AtomicBool>,
}

impl SessionSender {
    pub fn send_control(&self, msg: ControlMessage) -> Result<(), NetError> {
        self.high_tx
            .send(WireMessage::Control(msg))
            .map_err(|_| NetError::Other("canal fechado".into()))
    }

    pub fn send_input(&self, inp: InputDatagram) {
        let _ = self.high_tx.send(WireMessage::Input(inp));
    }

    pub fn send_input_ack(&self, ack: InputAck) {
        let _ = self.high_tx.send(WireMessage::InputAck(ack));
    }

    /// Envia frame de vídeo respeitando política zero-fila (descarta se o transporte estiver ocupado).
    pub fn try_send_video(&self, vf: ReceivedVideoFrame) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        self.video_tx.try_send(vf).is_ok()
    }

    /// Indica se o canal de vídeo já está ocupado enviando um frame (evita codificar frames fadados ao descarte).
    pub fn is_video_busy(&self) -> bool {
        self.closed.load(Ordering::Relaxed) || self.video_tx.capacity() == 0
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// Sessão de transporte unificada (funciona igualmente sobre QUIC, TCP/TLS e Cloudflare WSS 443).
pub struct SessionLink {
    pub path: TransportPath,
    pub peer_label: String,
    pub sender: SessionSender,
    pub ctrl_rx: mpsc::UnboundedReceiver<ControlMessage>,
    pub input_rx: mpsc::UnboundedReceiver<InputDatagram>,
    pub ack_rx: mpsc::UnboundedReceiver<InputAck>,
    pub video_mailbox: Arc<LatestVideoRxMailbox>,
    closed: Arc<AtomicBool>,
}

impl SessionLink {
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    /// Constrói `SessionLink` sobre uma conexão QUIC (servidor ou cliente).
    pub async fn from_quic(
        conn: quinn::Connection,
        _endpoint_guard: Option<quinn::Endpoint>,
        is_server: bool,
        path: TransportPath,
    ) -> Result<Self, NetError> {
        let (mut ctrl_send, mut ctrl_recv) = if is_server {
            conn.accept_bi().await?
        } else {
            conn.open_bi().await?
        };

        let peer_label = conn.remote_address().to_string();
        let (high_tx, mut high_rx) = mpsc::unbounded_channel::<WireMessage>();
        let (video_tx, mut video_rx) = mpsc::channel::<ReceivedVideoFrame>(2);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<ControlMessage>();
        let (input_tx, input_rx) = mpsc::unbounded_channel::<InputDatagram>();
        let (ack_tx, ack_rx) = mpsc::unbounded_channel::<InputAck>();
        let video_mailbox = Arc::new(LatestVideoRxMailbox::new());
        let closed = Arc::new(AtomicBool::new(false));

        // Writer de alta prioridade (Control no bi-stream + Input/InputAck em datagramas QUIC)
        let conn_hi = conn.clone();
        let closed_hi = closed.clone();
        tokio::spawn(async move {
            let _keep_ep = _endpoint_guard;
            while !closed_hi.load(Ordering::Relaxed) {
                match high_rx.recv().await {
                    Some(WireMessage::Control(c)) => {
                        if send_control_msg(&mut ctrl_send, &c).await.is_err() {
                            break;
                        }
                    }
                    Some(WireMessage::Input(inp)) => {
                        let _ = conn_hi.send_datagram(Bytes::from(inp.encode()));
                    }
                    Some(WireMessage::InputAck(ack)) => {
                        let _ = conn_hi.send_datagram(Bytes::from(ack.encode()));
                    }
                    Some(WireMessage::Audio(a)) => {
                        if let Ok(raw) = a.encode() {
                            let _ = conn_hi.send_datagram(Bytes::from(raw));
                        }
                    }
                    Some(WireMessage::Video(_)) => {}
                    None => break,
                }
            }
            closed_hi.store(true, Ordering::SeqCst);
            conn_hi.close(0u32.into(), b"closed");
        });

        // Writer de vídeo em streams unidirecionais QUIC (ou datagrama p/ tile pequeno)
        let conn_vid = conn.clone();
        let closed_vid = closed.clone();
        tokio::spawn(async move {
            while !closed_vid.load(Ordering::Relaxed) {
                match video_rx.recv().await {
                    Some(vf) => {
                        if send_video_frame(
                            &conn_vid,
                            vf.frame_id,
                            vf.capture_ts_us,
                            vf.width,
                            vf.height,
                            vf.codec,
                            vf.keyframe,
                            &vf.payload,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    None => break,
                }
            }
        });

        // Reader de controle
        let closed_cr = closed.clone();
        tokio::spawn(async move {
            while !closed_cr.load(Ordering::Relaxed) {
                match recv_control_msg(&mut ctrl_recv).await {
                    Ok(msg) => {
                        if ctrl_tx.send(msg).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            closed_cr.store(true, Ordering::SeqCst);
        });

        // Reader de datagramas (Input, InputAck, Tile delta)
        let conn_dg = conn.clone();
        let mb_dg = video_mailbox.clone();
        let closed_dg = closed.clone();
        tokio::spawn(async move {
            let mut re = VideoChunkReassembler::new();
            while !closed_dg.load(Ordering::Relaxed) {
                match conn_dg.read_datagram().await {
                    Ok(b) => {
                        if let Ok(Some(msg)) = decode_datagram(&b, &mut re) {
                            match msg {
                                InboundDatagram::Video(vf) => mb_dg.push_latest(vf),
                                InboundDatagram::Input(inp) => {
                                    let _ = input_tx.send(inp);
                                }
                                InboundDatagram::InputAck(ack) => {
                                    let _ = ack_tx.send(ack);
                                }
                                InboundDatagram::Audio(_) => {}
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            closed_dg.store(true, Ordering::SeqCst);
        });

        // Reader de streams unidirecionais (H.264 / Keyframes)
        let conn_uni = conn.clone();
        let mb_uni = video_mailbox.clone();
        let closed_uni = closed.clone();
        tokio::spawn(async move {
            while !closed_uni.load(Ordering::Relaxed) {
                match conn_uni.accept_uni().await {
                    Ok(r) => {
                        let m = mb_uni.clone();
                        tokio::spawn(async move {
                            if let Ok(vf) = recv_video_from_uni(r).await {
                                m.push_latest(vf);
                            }
                        });
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            path,
            peer_label,
            sender: SessionSender {
                path,
                high_tx,
                video_tx,
                closed: closed.clone(),
            },
            ctrl_rx,
            input_rx,
            ack_rx,
            video_mailbox,
            closed,
        })
    }

    /// Constrói `SessionLink` sobre qualquer stream TCP/TLS (`tokio::io::AsyncRead + AsyncWrite`).
    pub fn from_framed_stream<S>(
        stream: S,
        peer_label: String,
        path: TransportPath,
    ) -> Self
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (mut rd, mut wr) = tokio::io::split(stream);
        let (high_tx, mut high_rx) = mpsc::unbounded_channel::<WireMessage>();
        let (video_tx, mut video_rx) = mpsc::channel::<ReceivedVideoFrame>(2);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<ControlMessage>();
        let (input_tx, input_rx) = mpsc::unbounded_channel::<InputDatagram>();
        let (ack_tx, ack_rx) = mpsc::unbounded_channel::<InputAck>();
        let video_mailbox = Arc::new(LatestVideoRxMailbox::new());
        let closed = Arc::new(AtomicBool::new(false));

        // Writer com prioridade estrita: sempre envia Control/Input/Ack antes de vídeo
        let closed_w = closed.clone();
        tokio::spawn(async move {
            while !closed_w.load(Ordering::Relaxed) {
                let msg = tokio::select! {
                    biased;
                    hi = high_rx.recv() => match hi { Some(m) => m, None => break },
                    vid = video_rx.recv() => match vid { Some(v) => WireMessage::Video(v), None => break },
                };
                if let Ok(buf) = encode_wire(&msg) {
                    let len = (buf.len() as u32).to_be_bytes();
                    if wr.write_all(&len).await.is_err() || wr.write_all(&buf).await.is_err() {
                        break;
                    }
                }
            }
            closed_w.store(true, Ordering::SeqCst);
        });

        // Reader
        let mb_r = video_mailbox.clone();
        let closed_r = closed.clone();
        tokio::spawn(async move {
            let mut len_buf = [0u8; 4];
            while !closed_r.load(Ordering::Relaxed) {
                if rd.read_exact(&mut len_buf).await.is_err() {
                    break;
                }
                let len = u32::from_be_bytes(len_buf) as usize;
                if len == 0 || len > 16 * 1024 * 1024 {
                    break;
                }
                let mut payload = vec![0u8; len];
                if rd.read_exact(&mut payload).await.is_err() {
                    break;
                }
                if let Ok(msg) = decode_wire(&payload) {
                    match msg {
                        WireMessage::Control(c) => {
                            let _ = ctrl_tx.send(c);
                        }
                        WireMessage::Video(vf) => mb_r.push_latest(vf),
                        WireMessage::Input(inp) => {
                            let _ = input_tx.send(inp);
                        }
                        WireMessage::InputAck(ack) => {
                            let _ = ack_tx.send(ack);
                        }
                        WireMessage::Audio(_) => {}
                    }
                }
            }
            closed_r.store(true, Ordering::SeqCst);
        });

        Self {
            path,
            peer_label,
            sender: SessionSender {
                path,
                high_tx,
                video_tx,
                closed: closed.clone(),
            },
            ctrl_rx,
            input_rx,
            ack_rx,
            video_mailbox,
            closed,
        }
    }

    /// Conecta via TCP/TLS 1.3 direto (LAN fallback caso UDP/QUIC esteja bloqueado).
    pub async fn connect_tcp_tls(
        remote_addr: SocketAddr,
        timeout: Duration,
    ) -> Result<Self, NetError> {
        ensure_crypto_provider();
        let client_cfg = build_rustls_client_config_ephemeral()?;
        let connector = TlsConnector::from(Arc::new(client_cfg));
        let tcp = tokio::time::timeout(timeout, TcpStream::connect(remote_addr))
            .await
            .map_err(|_| NetError::Other("timeout TCP".into()))??;
        let _ = tcp.set_nodelay(true);
        let server_name = ServerName::try_from("kaze-link-host".to_string())
            .map_err(|e| NetError::Other(e.to_string()))?;
        let tls = tokio::time::timeout(timeout, connector.connect(server_name, tcp))
            .await
            .map_err(|_| NetError::Other("timeout TLS".into()))??;
        Ok(Self::from_framed_stream(
            tls,
            remote_addr.to_string(),
            TransportPath::LanTcpTls,
        ))
    }

    /// Conecta ao Relay WebSocket/HTTPS 443 no Cloudflare Worker (atravessa CGNAT e qualquer firewall).
    pub async fn connect_cloudflare_relay(
        signaling_http_url: &str,
        session_id: &str,
        role: &str,
        timeout: Duration,
    ) -> Result<Self, NetError> {
        ensure_crypto_provider();
        let base = signaling_http_url.trim().trim_end_matches('/');
        let ws_base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            format!("wss://{base}")
        };
        let ws_url = format!("{ws_base}/v1/relay?session={session_id}&role={role}");

        let (ws_stream, _) = tokio::time::timeout(timeout, tokio_tungstenite::connect_async(&ws_url))
            .await
            .map_err(|_| NetError::Other("timeout WebSocket Cloudflare 443".into()))?
            .map_err(|e| NetError::Other(format!("falha WebSocket 443: {e}")))?;

        let (mut ws_wr, mut ws_rd) = ws_stream.split();
        let (high_tx, mut high_rx) = mpsc::unbounded_channel::<WireMessage>();
        // Capacidade 1 no Relay: garante zero fila/bufferbloat para que mouse/teclado nunca fiquem presos atrás de vídeo
        let (video_tx, mut video_rx) = mpsc::channel::<ReceivedVideoFrame>(1);
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<ControlMessage>();
        let (input_tx, input_rx) = mpsc::unbounded_channel::<InputDatagram>();
        let (ack_tx, ack_rx) = mpsc::unbounded_channel::<InputAck>();
        let video_mailbox = Arc::new(LatestVideoRxMailbox::new());
        let closed = Arc::new(AtomicBool::new(false));

        let closed_w = closed.clone();
        tokio::spawn(async move {
            let mut ping_iv = tokio::time::interval(Duration::from_secs(15));
            while !closed_w.load(Ordering::Relaxed) {
                tokio::select! {
                    biased;
                    hi = high_rx.recv() => {
                        let Some(m) = hi else { break };
                        if let Ok(buf) = encode_wire(&m) {
                            if ws_wr.send(WsMessage::Binary(buf.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    vid = video_rx.recv() => {
                        let Some(v) = vid else { break };
                        if let Ok(buf) = encode_wire(&WireMessage::Video(v)) {
                            if ws_wr.send(WsMessage::Binary(buf.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ = ping_iv.tick() => {
                        if ws_wr.send(WsMessage::Ping(Bytes::from_static(b"kaze"))).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = ws_wr.close().await;
            closed_w.store(true, Ordering::SeqCst);
        });

        let mb_r = video_mailbox.clone();
        let closed_r = closed.clone();
        tokio::spawn(async move {
            while !closed_r.load(Ordering::Relaxed) {
                match ws_rd.next().await {
                    Some(Ok(WsMessage::Binary(data))) => {
                        if let Ok(msg) = decode_wire(&data) {
                            match msg {
                                WireMessage::Control(c) => {
                                    let _ = ctrl_tx.send(c);
                                }
                                WireMessage::Video(vf) => mb_r.push_latest(vf),
                                WireMessage::Input(inp) => {
                                    let _ = input_tx.send(inp);
                                }
                                WireMessage::InputAck(ack) => {
                                    let _ = ack_tx.send(ack);
                                }
                                WireMessage::Audio(_) => {}
                            }
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
            closed_r.store(true, Ordering::SeqCst);
        });

        Ok(Self {
            path: TransportPath::CloudflareWss443,
            peer_label: format!("Cloudflare Relay 443 ({session_id})"),
            sender: SessionSender {
                path: TransportPath::CloudflareWss443,
                high_tx,
                video_tx,
                closed: closed.clone(),
            },
            ctrl_rx,
            input_rx,
            ack_rx,
            video_mailbox,
            closed,
        })
    }
}

#[allow(deprecated)]
fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub fn create_tcp_tls_acceptor() -> Result<TlsAcceptor, NetError> {
    ensure_crypto_provider();
    let tls = generate_ephemeral_tls("kaze-link-host")?;
    let cfg = build_rustls_server_config(&tls)?;
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

/// Testa conexão TCP/TLS direta em `addr` (usado pelo diagnóstico).
pub async fn probe_direct_tcp_tls(remote_addr: SocketAddr, timeout: Duration) -> Result<f64, String> {
    let t0 = Instant::now();
    match SessionLink::connect_tcp_tls(remote_addr, timeout).await {
        Ok(link) => {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            link.close();
            Ok(ms)
        }
        Err(e) => Err(format!("TCP/TLS falhou em {remote_addr}: {e}")),
    }
}

/// Testa eco ponta-a-ponta do Relay WebSocket 443 na Cloudflare abrindo par host+client efêmero.
pub async fn probe_cloudflare_wss_relay(signaling_http_url: &str, timeout: Duration) -> Result<f64, String> {
    let t0 = Instant::now();
    let sid = format!(
        "diag-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1)
    );
    let mut host = SessionLink::connect_cloudflare_relay(signaling_http_url, &sid, "host", timeout)
        .await
        .map_err(|e| format!("Falha ao abrir WebSocket 443 (host): {e}"))?;
    let client = SessionLink::connect_cloudflare_relay(signaling_http_url, &sid, "client", timeout)
        .await
        .map_err(|e| format!("Falha ao abrir WebSocket 443 (client): {e}"))?;

    client
        .sender
        .send_control(ControlMessage::RequestKeyframe)
        .map_err(|e| e.to_string())?;
    let got = tokio::time::timeout(timeout, host.ctrl_rx.recv())
        .await
        .map_err(|_| "Timeout aguardando eco no Relay WebSocket 443".to_string())?;
    host.close();
    client.close();
    if got.is_some() {
        Ok(t0.elapsed().as_secs_f64() * 1000.0)
    } else {
        Err("Relay WebSocket 443 fechou antes do eco".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_encode_decode_round_trip() {
        let vf = ReceivedVideoFrame {
            frame_id: 99,
            capture_ts_us: 123456,
            width: 1280,
            height: 720,
            codec: VideoCodec::H264,
            keyframe: true,
            payload: vec![0, 0, 0, 1, 0x67, 0x42],
        };
        let enc = encode_wire(&WireMessage::Video(vf.clone())).unwrap();
        let WireMessage::Video(dec) = decode_wire(&enc).unwrap() else {
            panic!("esperado video");
        };
        assert_eq!(dec.frame_id, 99);
        assert_eq!(dec.payload, vf.payload);
        assert!(dec.keyframe);
    }

    #[tokio::test]
    async fn tcp_tls_session_link_round_trip() {
        let acceptor = create_tcp_tls_acceptor().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = tokio::spawn(async move {
            let (tcp, peer) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let mut link = SessionLink::from_framed_stream(tls, peer.to_string(), TransportPath::LanTcpTls);
            let msg = link.ctrl_rx.recv().await.unwrap();
            link.sender.send_control(msg).unwrap();
            let inp = link.input_rx.recv().await.unwrap();
            link.sender.send_input_ack(InputAck {
                seq: inp.seq,
                echo_client_ts_us: inp.client_ts_us,
                host_inject_us: 15,
                control_state: kaze_proto::ControlOwnerState::RemoteActive,
            });
            tokio::time::sleep(Duration::from_millis(80)).await;
        });

        let mut cli = SessionLink::connect_tcp_tls(addr, Duration::from_secs(3)).await.unwrap();
        assert_eq!(cli.path, TransportPath::LanTcpTls);
        cli.sender.send_control(ControlMessage::RequestKeyframe).unwrap();
        assert!(matches!(cli.ctrl_rx.recv().await, Some(ControlMessage::RequestKeyframe)));
        cli.sender.send_input(InputDatagram {
            seq: 7,
            client_ts_us: 4200,
            event: kaze_proto::InputEvent::MouseMoveAbs { x_norm: 1000, y_norm: 2000 },
        });
        let ack = cli.ack_rx.recv().await.unwrap();
        assert_eq!(ack.seq, 7);
        assert_eq!(ack.echo_client_ts_us, 4200);
        cli.close();
        let _ = srv.await;
    }

    #[tokio::test]
    #[ignore]
    async fn live_cloudflare_wss_443_relay_echo() {
        let ms = probe_cloudflare_wss_relay(
            "https://kaze-signaling.filipaocav.workers.dev",
            Duration::from_secs(8),
        )
        .await
        .expect("Cloudflare WSS 443 relay echo deve responder");
        println!("CLOUDFLARE_WSS_443_ECHO_MS={ms:.1}");
        assert!(ms > 0.0 && ms < 8000.0);
    }
}
