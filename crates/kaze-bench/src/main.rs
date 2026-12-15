//! Benchmark completo do Kaze Link (Etapas 1-6 + Validação Real Etapa C):
//! - Modo padrão: suíte completa (Idle, DXGI 1080p60, Carga Pesada H.264 HW vs Tile,
//!   1080p30/720p60/1080p60, Internet Simulada via proxy UDP com RTT/perda, Signaling/STUN/Relay/Áudio)
//! - Modo real entre 2 máquinas:
//!     Host   : kaze-bench.exe --listen 0.0.0.0:45120 [--codec auto|h264|tile]
//!     Cliente: kaze-bench.exe --connect <IP_DO_HOST>:45120

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use kaze_audio::{probe_audio_devices, KazeAudioCodec};
use kaze_capture::{
    list_monitors, CaptureOutcome, CapturedFrame, DirtyRect, DxgiCapturer, GdiCapturer,
    LatestFrameMailbox, ScreenCapturer,
};
use kaze_codec::{
    probe_hardware_encoders, AdaptiveController, CodecPreference, HybridVideoDecoder,
    HybridVideoEncoder, NetworkTelemetry,
};
use kaze_crypto::{AuthDecision, SessionPolicy};
use kaze_input::{OwnerPriorityGuard, WindowsInputInjector};
use kaze_net::{
    connect_quic_client, create_quic_server, decode_datagram, recv_video_from_uni,
    send_video_frame, InboundDatagram, LatestVideoRxMailbox, VideoChunkReassembler,
};
use kaze_proto::{
    AccessLevel, FpsTarget, InputAck, InputDatagram, InputEvent, PriorityMode, QualityPreset,
};
use kaze_signaling::{
    run_stun_server, run_udp_relay, stun_discover_public_addr, SignalRequest, SignalResponse,
    SignalingClient, SignalingServer,
};
use tokio::net::UdpSocket;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

#[derive(Debug, Clone, Copy)]
struct StatsSummary {
    count: usize,
    min_ms: f64,
    avg_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
}

impl StatsSummary {
    fn from_us(samples: &[u64]) -> Self {
        if samples.is_empty() {
            return Self {
                count: 0,
                min_ms: 0.0,
                avg_ms: 0.0,
                p95_ms: 0.0,
                p99_ms: 0.0,
            };
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let sum: u128 = sorted.iter().map(|&v| v as u128).sum();
        let pct = |p: usize| -> f64 {
            let idx = ((sorted.len() - 1) * p) / 100;
            sorted[idx] as f64 / 1000.0
        };
        Self {
            count: sorted.len(),
            min_ms: sorted[0] as f64 / 1000.0,
            avg_ms: (sum as f64 / sorted.len() as f64) / 1000.0,
            p95_ms: pct(95),
            p99_ms: pct(99),
        }
    }
}

fn process_memory_mb() -> (f64, f64) {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc as *mut _ as *mut _, pmc.cb).is_ok() {
            let ws = pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
            let priv_b = pmc.PrivateUsage as f64 / (1024.0 * 1024.0);
            return (ws, priv_b);
        }
    }
    (0.0, 0.0)
}

fn process_cpu_time_us() -> u64 {
    unsafe {
        let mut create = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        if GetProcessTimes(GetCurrentProcess(), &mut create, &mut exit, &mut kernel, &mut user).is_ok()
        {
            let k = ((kernel.dwHighDateTime as u64) << 32) | (kernel.dwLowDateTime as u64);
            let u = ((user.dwHighDateTime as u64) << 32) | (user.dwLowDateTime as u64);
            return (k + u) / 10;
        }
    }
    0
}

/// Gerador determinístico de carga pesada (vídeo em movimento + rolagem contínua + janelas móveis).
/// Mantém apenas 1 textura scrollável pré-alocada (~11 MB) para não distorcer RAM/CPU da medição.
struct HeavyLoadScene {
    width: u32,
    height: u32,
    scroll_height: u32,
    atlas_bgra: Vec<u8>,
}

impl HeavyLoadScene {
    fn new(width: u32, height: u32) -> Self {
        let extra = 360u32;
        let scroll_height = height + extra;
        let mut atlas_bgra = vec![0u8; (width * scroll_height * 4) as usize];
        for y in 0..scroll_height {
            let row = (y * width * 4) as usize;
            let band = ((y / 24) % 4) as u8;
            for x in 0..width {
                let off = row + (x * 4) as usize;
                let grad_r = ((x * 255) / width.max(1)) as u8;
                let grad_g = ((y * 255) / scroll_height.max(1)) as u8;
                let checker = (((x / 32) + (y / 32)) & 1) as u8 * 48;
                atlas_bgra[off] = grad_r.wrapping_add(checker); // B
                atlas_bgra[off + 1] = grad_g.wrapping_add(band * 28); // G
                atlas_bgra[off + 2] = 220u8.saturating_sub(grad_r / 2); // R
                atlas_bgra[off + 3] = 255;
            }
        }
        Self {
            width,
            height,
            scroll_height,
            atlas_bgra,
        }
    }

    fn render_frame(&self, frame_id: u64, capture_ts_us: u64) -> CapturedFrame {
        let stride = (self.width * 4) as usize;
        let y_scroll = ((frame_id * 7) % (self.scroll_height - self.height) as u64) as usize;
        let start = y_scroll * stride;
        let len = (self.width * self.height * 4) as usize;
        let mut bgra = self.atlas_bgra[start..start + len].to_vec();

        // Duas "janelas" arrastadas pela tela em 60 FPS para exercitar compensação de movimento
        let box_w = 220u32.min(self.width / 4);
        let box_h = 140u32.min(self.height / 4);
        let bx1 = ((frame_id * 11) as u32) % (self.width - box_w).max(1);
        let by1 = ((frame_id * 5) as u32) % (self.height - box_h).max(1);
        for dy in 0..box_h {
            let y = by1 + dy;
            let row = (y * self.width * 4) as usize;
            let is_border = dy < 24 || dy + 3 >= box_h;
            for dx in 0..box_w {
                let x = bx1 + dx;
                let off = row + (x * 4) as usize;
                if is_border || dx < 3 || dx + 3 >= box_w {
                    bgra[off] = 250;
                    bgra[off + 1] = 177;
                    bgra[off + 2] = 122;
                } else {
                    bgra[off] = 24;
                    bgra[off + 1] = 20;
                    bgra[off + 2] = 18;
                }
            }
        }

        CapturedFrame {
            frame_id,
            capture_ts_us,
            width: self.width,
            height: self.height,
            bgra,
            dirty_rects: vec![DirtyRect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            }],
        }
    }
}

/// Proxy UDP local em FIFO para simular rede Internet real com RTT e perda de pacotes sobre QUIC.
struct UdpShapingProxy {
    client_entry: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<()>,
}

async fn spawn_udp_shaping_proxy(
    server_addr: SocketAddr,
    one_way_delay_ms: u64,
    loss_ratio: f64,
) -> anyhow::Result<UdpShapingProxy> {
    let front_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    let back_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    back_sock.connect(server_addr).await?;
    let client_entry = front_sock.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));

    let s2 = stop.clone();
    let handle = tokio::spawn(async move {
        let client_peer: Arc<tokio::sync::Mutex<Option<SocketAddr>>> =
            Arc::new(tokio::sync::Mutex::new(None));
        let delay = Duration::from_millis(one_way_delay_ms);

        // Up: client -> proxy -> server
        let (tx_up, mut rx_up) = tokio::sync::mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        // Down: server -> proxy -> client
        let (tx_dn, mut rx_dn) = tokio::sync::mpsc::unbounded_channel::<(Instant, Vec<u8>)>();

        let back_tx = back_sock.clone();
        tokio::spawn(async move {
            let mut q = VecDeque::new();
            while let Some(item) = rx_up.recv().await {
                q.push_back(item);
                while let Some((due, pkt)) = q.pop_front() {
                    let now = Instant::now();
                    if due > now {
                        tokio::time::sleep(due - now).await;
                    }
                    let _ = back_tx.send(&pkt).await;
                }
            }
        });

        let front_tx = front_sock.clone();
        let peer_dn = client_peer.clone();
        tokio::spawn(async move {
            let mut q = VecDeque::new();
            while let Some(item) = rx_dn.recv().await {
                q.push_back(item);
                while let Some((due, pkt)) = q.pop_front() {
                    let now = Instant::now();
                    if due > now {
                        tokio::time::sleep(due - now).await;
                    }
                    if let Some(addr) = *peer_dn.lock().await {
                        let _ = front_tx.send_to(&pkt, addr).await;
                    }
                }
            }
        });

        let mut prng: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_drop = || {
            prng ^= prng << 13;
            prng ^= prng >> 7;
            prng ^= prng << 17;
            let frac = ((prng & 0xFFFF) as f64) / 65536.0;
            frac < loss_ratio
        };

        let mut buf_up = vec![0u8; 65535];
        let mut buf_dn = vec![0u8; 65535];
        while !s2.load(Ordering::Relaxed) {
            tokio::select! {
                res = front_sock.recv_from(&mut buf_up) => {
                    if let Ok((n, from)) = res {
                        *client_peer.lock().await = Some(from);
                        if !next_drop() {
                            let _ = tx_up.send((Instant::now() + delay, buf_up[..n].to_vec()));
                        }
                    } else {
                        break;
                    }
                }
                res = back_sock.recv(&mut buf_dn) => {
                    if let Ok(n) = res {
                        if !next_drop() {
                            let _ = tx_dn.send((Instant::now() + delay, buf_dn[..n].to_vec()));
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    });

    Ok(UdpShapingProxy {
        client_entry,
        stop,
        handle,
    })
}

#[derive(Debug)]
struct ScenarioReport {
    name: String,
    backend: String,
    connect_ms: f64,
    first_frame_ms: f64,
    tx_frames: u64,
    rx_frames: u64,
    dropped_frames: u64,
    delivered_fps: f64,
    bitrate_mbps: f64,
    cpu_pct: f64,
    ram_ws_mb: f64,
    ram_priv_mb: f64,
    encode_stats: StatsSummary,
    glass_stats: StatsSummary,
    input_stats: StatsSummary,
}

async fn run_heavy_scenario(
    name: &str,
    width: u32,
    height: u32,
    fps: u32,
    codec_pref: CodecPreference,
    bitrate_bps: u32,
    duration_secs: u64,
    net_shaping: Option<(u64, f64)>,
    logical_cpus: f64,
) -> anyhow::Result<ScenarioReport> {
    let server_ep = create_quic_server("127.0.0.1:0".parse()?)?;
    let server_addr = server_ep.local_addr()?;

    let proxy = match net_shaping {
        Some((one_way_ms, loss)) => Some(spawn_udp_shaping_proxy(server_addr, one_way_ms, loss).await?),
        None => None,
    };
    let connect_target = proxy.as_ref().map(|p| p.client_entry).unwrap_or(server_addr);

    let running = Arc::new(AtomicBool::new(true));
    let tx_frames = Arc::new(AtomicU64::new(0));
    let bytes_sent = Arc::new(AtomicU64::new(0));
    let enc_dropped = Arc::new(AtomicU64::new(0));
    let backend_label = Arc::new(std::sync::Mutex::new(String::new()));
    let encode_samples = Arc::new(std::sync::Mutex::new(Vec::<u64>::with_capacity(512)));
    let cap_mailbox = Arc::new(LatestFrameMailbox::<CapturedFrame>::new());
    let epoch = Instant::now();

    // Pre-aquece cena pesada antes da janela de medição
    let scene = Arc::new(HeavyLoadScene::new(width, height));

    let srv_run = running.clone();
    let srv_tx = tx_frames.clone();
    let srv_bytes = bytes_sent.clone();
    let srv_enc_drop = enc_dropped.clone();
    let srv_mb = cap_mailbox.clone();
    let srv_enc_samples = encode_samples.clone();
    let srv_backend = backend_label.clone();
    let srv_scene = scene.clone();
    let srv_task = tokio::spawn(async move {
        let Some(inc) = server_ep.accept().await else {
            return;
        };
        let Ok(conn) = inc.await else {
            return;
        };

        // Canal dedicado prioritário de input (datagrama -> Ack imediato)
        let in_conn = conn.clone();
        let in_run = srv_run.clone();
        let in_task = tokio::spawn(async move {
            let mut re = VideoChunkReassembler::new();
            let guard = OwnerPriorityGuard::new(2000);
            let inj = WindowsInputInjector::new(true);
            while in_run.load(Ordering::Relaxed) {
                match in_conn.read_datagram().await {
                    Ok(b) => {
                        if let Ok(Some(InboundDatagram::Input(d))) = decode_datagram(&b, &mut re) {
                            let t_inj = Instant::now();
                            let state = inj.inject(d.event, &guard);
                            let ack = InputAck {
                                seq: d.seq,
                                echo_client_ts_us: d.client_ts_us,
                                host_inject_us: t_inj.elapsed().as_micros() as u32,
                                control_state: state,
                            };
                            let _ = in_conn.send_datagram(Bytes::from(ack.encode()));
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        // Thread produtora a FPS alvo (simula captura sem travar o loop de rede)
        let cap_run = srv_run.clone();
        let cap_mb = srv_mb.clone();
        let cap_thread = std::thread::spawn(move || {
            let interval = Duration::from_micros(1_000_000 / fps.max(1) as u64);
            let mut fid = 1u64;
            while cap_run.load(Ordering::Relaxed) {
                let tick = Instant::now();
                let ts = epoch.elapsed().as_micros() as u64;
                let frame = srv_scene.render_frame(fid, ts);
                cap_mb.push_latest(frame);
                fid += 1;
                let elapsed = tick.elapsed();
                if elapsed < interval {
                    std::thread::sleep(interval - elapsed);
                }
            }
        });

        // Encoder dedicado em thread de SO separada (nunca bloqueia Tokio / InputDatagram)
        let (tx_enc, mut rx_enc) = tokio::sync::mpsc::channel::<kaze_codec::EncodedFrame>(2);
        let enc_run = srv_run.clone();
        let enc_mb = srv_mb.clone();
        let enc_samples = srv_enc_samples.clone();
        let enc_backend = srv_backend.clone();
        let enc_drop = srv_enc_drop.clone();
        let enc_thread = std::thread::spawn(move || {
            let mut enc = HybridVideoEncoder::new(codec_pref, bitrate_bps);
            let mut recorded_backend = false;
            while enc_run.load(Ordering::Relaxed) {
                if let Some(frame) = enc_mb.take_latest() {
                    let t0 = Instant::now();
                    if let Ok(Some(encoded)) = enc.encode_frame(&frame, Some(height), fps, 1) {
                        let enc_us = t0.elapsed().as_micros() as u64;
                        enc_samples.lock().unwrap().push(enc_us);
                        if !recorded_backend {
                            *enc_backend.lock().unwrap() = enc.active_backend_name();
                            recorded_backend = true;
                        }
                        if tx_enc.try_send(encoded).is_err() {
                            enc_drop.fetch_add(1, Ordering::Relaxed);
                            enc.request_keyframe();
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });

        while srv_run.load(Ordering::Relaxed) {
            match tokio::time::timeout(Duration::from_millis(50), rx_enc.recv()).await {
                Ok(Some(encoded)) => {
                    srv_bytes.fetch_add(encoded.payload.len() as u64, Ordering::Relaxed);
                    srv_tx.fetch_add(1, Ordering::Relaxed);
                    let _ = send_video_frame(
                        &conn,
                        encoded.frame_id,
                        encoded.capture_ts_us,
                        encoded.width as u16,
                        encoded.height as u16,
                        encoded.codec,
                        encoded.keyframe,
                        &encoded.payload,
                    )
                    .await;
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }

        in_task.abort();
        let _ = cap_thread.join();
        let _ = enc_thread.join();
    });

    let t_conn_start = Instant::now();
    let (_cli_ep, cli_conn) = connect_quic_client(connect_target).await?;
    let connect_ms = t_conn_start.elapsed().as_secs_f64() * 1000.0;

    let rx_mailbox = Arc::new(LatestVideoRxMailbox::new());
    let rx_frames = Arc::new(AtomicU64::new(0));
    let dec_errors = Arc::new(AtomicU64::new(0));
    let first_frame_recorded = Arc::new(AtomicBool::new(false));
    let first_frame_ms = Arc::new(AtomicU64::new(0));
    let glass_samples = Arc::new(std::sync::Mutex::new(Vec::<u64>::with_capacity(512)));
    let input_samples = Arc::new(std::sync::Mutex::new(Vec::<u64>::with_capacity(512)));

    let dgram_conn = cli_conn.clone();
    let dgram_mb = rx_mailbox.clone();
    let dgram_rtts = input_samples.clone();
    let dgram_run = running.clone();
    let dgram_task = tokio::spawn(async move {
        let mut re = VideoChunkReassembler::new();
        while dgram_run.load(Ordering::Relaxed) {
            match dgram_conn.read_datagram().await {
                Ok(b) => {
                    if let Ok(Some(msg)) = decode_datagram(&b, &mut re) {
                        match msg {
                            InboundDatagram::Video(vf) => dgram_mb.push_latest(vf),
                            InboundDatagram::InputAck(ack) => {
                                let rtt = (epoch.elapsed().as_micros() as u64)
                                    .saturating_sub(ack.echo_client_ts_us);
                                dgram_rtts.lock().unwrap().push(rtt);
                            }
                            InboundDatagram::Input(_) | InboundDatagram::Audio(_) => {}
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });

    let uni_conn = cli_conn.clone();
    let uni_mb = rx_mailbox.clone();
    let uni_run = running.clone();
    let uni_task = tokio::spawn(async move {
        while uni_run.load(Ordering::Relaxed) {
            match uni_conn.accept_uni().await {
                Ok(r) => {
                    let mb = uni_mb.clone();
                    tokio::spawn(async move {
                        if let Ok(vf) = recv_video_from_uni(r).await {
                            mb.push_latest(vf);
                        }
                    });
                }
                Err(_) => break,
            }
        }
    });

    let dec_mb = rx_mailbox.clone();
    let dec_run = running.clone();
    let dec_cnt = rx_frames.clone();
    let dec_err = dec_errors.clone();
    let dec_ff_flag = first_frame_recorded.clone();
    let dec_ff = first_frame_ms.clone();
    let dec_glass = glass_samples.clone();
    let dec_thread = std::thread::spawn(move || {
        let mut dec = HybridVideoDecoder::new();
        while dec_run.load(Ordering::Relaxed) {
            if let Some(vf) = dec_mb.take_latest() {
                match dec.decode(vf.codec, vf.width as u32, vf.height as u32, &vf.payload) {
                    Ok(Some(_bgra)) => {
                        let now_us = epoch.elapsed().as_micros() as u64;
                        let glass_us = now_us.saturating_sub(vf.capture_ts_us);
                        dec_glass.lock().unwrap().push(glass_us);
                        dec_cnt.fetch_add(1, Ordering::Relaxed);
                        if dec_ff_flag
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
                            .is_ok()
                        {
                            let ms_x100 = (t_conn_start.elapsed().as_secs_f64() * 100_000.0) as u64;
                            dec_ff.store(ms_x100, Ordering::Relaxed);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        dec_err.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });

    // Warmup de 450 ms para estabilizar MFT/QUIC antes da janela exata de medição
    tokio::time::sleep(Duration::from_millis(450)).await;
    tx_frames.store(0, Ordering::Relaxed);
    rx_frames.store(0, Ordering::Relaxed);
    bytes_sent.store(0, Ordering::Relaxed);
    enc_dropped.store(0, Ordering::Relaxed);
    encode_samples.lock().unwrap().clear();
    glass_samples.lock().unwrap().clear();
    input_samples.lock().unwrap().clear();
    let dropped_base = cap_mailbox.dropped_count() + rx_mailbox.dropped_count();

    let cpu_t0 = process_cpu_time_us();
    let wall_t0 = Instant::now();
    let ping_interval = Duration::from_millis(12);
    let total_pings = (duration_secs * 1000) / 12;

    for seq in 1..=total_pings {
        let pkt = InputDatagram {
            seq,
            client_ts_us: epoch.elapsed().as_micros() as u64,
            event: InputEvent::MouseMoveAbs {
                x_norm: ((seq * 131) % 65535) as u16,
                y_norm: ((seq * 79) % 65535) as u16,
            },
        };
        let _ = cli_conn.send_datagram(Bytes::from(pkt.encode()));
        tokio::time::sleep(ping_interval).await;
    }

    let (ram_ws_mb, ram_priv_mb) = process_memory_mb();
    let wall_us = wall_t0.elapsed().as_micros().max(1) as u64;
    let cpu_us = process_cpu_time_us().saturating_sub(cpu_t0);
    let cpu_pct = (cpu_us as f64 / (wall_us as f64 * logical_cpus)) * 100.0;
    let total_wall_s = wall_us as f64 / 1_000_000.0;

    running.store(false, Ordering::SeqCst);
    cli_conn.close(0u32.into(), b"bench-done");
    dgram_task.abort();
    uni_task.abort();
    let _ = srv_task.await;
    let _ = dec_thread.join();
    if let Some(p) = proxy {
        p.stop.store(true, Ordering::SeqCst);
        p.handle.abort();
    }

    let rx_f = rx_frames.load(Ordering::Relaxed);
    let tx_f = tx_frames.load(Ordering::Relaxed);
    let derr = dec_errors.load(Ordering::Relaxed);
    if derr > 0 {
        eprintln!("[{name}] AVISO dec_errors={derr}");
    }
    let bytes = bytes_sent.load(Ordering::Relaxed);
    let dropped = (cap_mailbox.dropped_count() + rx_mailbox.dropped_count())
        .saturating_sub(dropped_base)
        + enc_dropped.load(Ordering::Relaxed);

    let encode_stats = StatsSummary::from_us(&encode_samples.lock().unwrap());
    let glass_stats = StatsSummary::from_us(&glass_samples.lock().unwrap());
    let input_stats = StatsSummary::from_us(&input_samples.lock().unwrap());

    let backend = backend_label.lock().unwrap().clone();
    Ok(ScenarioReport {
        name: name.to_string(),
        backend,
        connect_ms,
        first_frame_ms: first_frame_ms.load(Ordering::Relaxed) as f64 / 100.0,
        tx_frames: tx_f,
        rx_frames: rx_f,
        dropped_frames: dropped,
        delivered_fps: rx_f as f64 / total_wall_s,
        bitrate_mbps: (bytes as f64 * 8.0) / (total_wall_s * 1_000_000.0),
        cpu_pct,
        ram_ws_mb,
        ram_priv_mb,
        encode_stats,
        glass_stats,
        input_stats,
    })
}

fn print_report(r: &ScenarioReport) {
    println!("--- {} ---", r.name);
    println!(
        "  Backend: {} | Conexão: {:.2} ms | 1º frame: {:.2} ms",
        r.backend, r.connect_ms, r.first_frame_ms
    );
    println!(
        "  FPS entregue: {:.1} fps (tx={} rx={} dropped={}) | Banda: {:.2} Mbps",
        r.delivered_fps, r.tx_frames, r.rx_frames, r.dropped_frames, r.bitrate_mbps
    );
    println!(
        "  CPU (Host+Cli no proc): {:.2}% | RAM: {:.2} MB WS / {:.2} MB Priv",
        r.cpu_pct, r.ram_ws_mb, r.ram_priv_mb
    );
    println!(
        "  Encode (ms): min={:.2} avg={:.2} p95={:.2} p99={:.2}",
        r.encode_stats.min_ms,
        r.encode_stats.avg_ms,
        r.encode_stats.p95_ms,
        r.encode_stats.p99_ms
    );
    println!(
        "  Glass-to-glass (ms): min={:.2} avg={:.2} p95={:.2} p99={:.2}",
        r.glass_stats.min_ms, r.glass_stats.avg_ms, r.glass_stats.p95_ms, r.glass_stats.p99_ms
    );
    println!(
        "  Input RTT (n={}): min={:.3} avg={:.3} p95={:.3} p99={:.3} ms",
        r.input_stats.count,
        r.input_stats.min_ms,
        r.input_stats.avg_ms,
        r.input_stats.p95_ms,
        r.input_stats.p99_ms
    );
}

async fn run_listen_peer(bind_addr: SocketAddr, codec_pref: CodecPreference) -> anyhow::Result<()> {
    let ep = create_quic_server(bind_addr)?;
    println!("[kaze-bench --listen] Aguardando peer em {} ...", ep.local_addr()?);
    let Some(inc) = ep.accept().await else {
        return Ok(());
    };
    let conn = inc.await?;
    println!("[kaze-bench --listen] Conectado: {}", conn.remote_address());

    let running = Arc::new(AtomicBool::new(true));
    let epoch = Instant::now();
    let in_conn = conn.clone();
    let in_run = running.clone();
    let in_task = tokio::spawn(async move {
        let mut re = VideoChunkReassembler::new();
        let guard = OwnerPriorityGuard::new(2000);
        let inj = WindowsInputInjector::new(true);
        while in_run.load(Ordering::Relaxed) {
            match in_conn.read_datagram().await {
                Ok(b) => {
                    if let Ok(Some(InboundDatagram::Input(d))) = decode_datagram(&b, &mut re) {
                        let t_inj = Instant::now();
                        let state = inj.inject(d.event, &guard);
                        let ack = InputAck {
                            seq: d.seq,
                            echo_client_ts_us: d.client_ts_us,
                            host_inject_us: t_inj.elapsed().as_micros() as u32,
                            control_state: state,
                        };
                        let _ = in_conn.send_datagram(Bytes::from(ack.encode()));
                    }
                }
                Err(_) => break,
            }
        }
    });

    let scene = HeavyLoadScene::new(1920, 1080);
    let mut enc = HybridVideoEncoder::new(codec_pref, 8_000_000);
    for fid in 1..=300u64 {
        let t0 = Instant::now();
        let frame = scene.render_frame(fid, epoch.elapsed().as_micros() as u64);
        if let Ok(Some(encoded)) = enc.encode_frame(&frame, Some(1080), 60, 1) {
            if send_video_frame(
                &conn,
                encoded.frame_id,
                encoded.capture_ts_us,
                encoded.width as u16,
                encoded.height as u16,
                encoded.codec,
                encoded.keyframe,
                &encoded.payload,
            )
            .await
            .is_err()
            {
                break;
            }
        }
        let el = t0.elapsed();
        if el < Duration::from_millis(16) {
            tokio::time::sleep(Duration::from_millis(16) - el).await;
        }
    }

    running.store(false, Ordering::SeqCst);
    in_task.abort();
    println!("[kaze-bench --listen] Sessão concluída.");
    Ok(())
}

async fn run_connect_peer(remote_addr: SocketAddr) -> anyhow::Result<()> {
    println!("[kaze-bench --connect] Conectando a {} ...", remote_addr);
    let t0 = Instant::now();
    let (_ep, conn) = connect_quic_client(remote_addr).await?;
    let connect_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let epoch = Instant::now();

    let running = Arc::new(AtomicBool::new(true));
    let rx_frames = Arc::new(AtomicU64::new(0));
    let rx_bytes = Arc::new(AtomicU64::new(0));
    let rtts = Arc::new(std::sync::Mutex::new(Vec::<u64>::with_capacity(300)));
    let mb = Arc::new(LatestVideoRxMailbox::new());

    let dc = conn.clone();
    let dr = running.clone();
    let rtt_ref = rtts.clone();
    let dmb = mb.clone();
    let dgram_bytes = rx_bytes.clone();
    let dgram_task = tokio::spawn(async move {
        let mut re = VideoChunkReassembler::new();
        while dr.load(Ordering::Relaxed) {
            match dc.read_datagram().await {
                Ok(b) => {
                    if let Ok(Some(msg)) = decode_datagram(&b, &mut re) {
                        match msg {
                            InboundDatagram::Video(vf) => {
                                dgram_bytes.fetch_add(vf.payload.len() as u64, Ordering::Relaxed);
                                dmb.push_latest(vf);
                            }
                            InboundDatagram::InputAck(ack) => {
                                let rtt = (epoch.elapsed().as_micros() as u64)
                                    .saturating_sub(ack.echo_client_ts_us);
                                rtt_ref.lock().unwrap().push(rtt);
                            }
                            InboundDatagram::Input(_) | InboundDatagram::Audio(_) => {}
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });

    let uc = conn.clone();
    let ur = running.clone();
    let umb = mb.clone();
    let ub = rx_bytes.clone();
    let uni_task = tokio::spawn(async move {
        while ur.load(Ordering::Relaxed) {
            if let Ok(r) = uc.accept_uni().await {
                let m = umb.clone();
                let b_cnt = ub.clone();
                tokio::spawn(async move {
                    if let Ok(vf) = recv_video_from_uni(r).await {
                        b_cnt.fetch_add(vf.payload.len() as u64, Ordering::Relaxed);
                        m.push_latest(vf);
                    }
                });
            } else {
                break;
            }
        }
    });

    let dec_r = running.clone();
    let dec_mb = mb.clone();
    let dec_cnt = rx_frames.clone();
    let dec_thread = std::thread::spawn(move || {
        let mut dec = HybridVideoDecoder::new();
        while dec_r.load(Ordering::Relaxed) {
            if let Some(vf) = dec_mb.take_latest() {
                if dec
                    .decode(vf.codec, vf.width as u32, vf.height as u32, &vf.payload)
                    .is_ok()
                {
                    dec_cnt.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });

    for seq in 1..=300u64 {
        let pkt = InputDatagram {
            seq,
            client_ts_us: epoch.elapsed().as_micros() as u64,
            event: InputEvent::MouseMoveAbs {
                x_norm: ((seq * 200) % 65535) as u16,
                y_norm: ((seq * 120) % 65535) as u16,
            },
        };
        let _ = conn.send_datagram(Bytes::from(pkt.encode()));
        tokio::time::sleep(Duration::from_millis(12)).await;
    }

    running.store(false, Ordering::SeqCst);
    conn.close(0u32.into(), b"peer-done");
    dgram_task.abort();
    uni_task.abort();
    let _ = dec_thread.join();

    let stats = StatsSummary::from_us(&rtts.lock().unwrap());
    let f = rx_frames.load(Ordering::Relaxed);
    let b = rx_bytes.load(Ordering::Relaxed);
    println!("====================================================");
    println!("  KAZE LINK - TESTE REAL ENTRE 2 DISPOSITIVOS");
    println!("====================================================");
    println!("Peer remoto    : {}", remote_addr);
    println!("Tempo conexão  : {:.2} ms", connect_ms);
    println!(
        "Vídeo decodif. : {} frames ({:.2} MB, dropped={})",
        f,
        b as f64 / (1024.0 * 1024.0),
        mb.dropped_count()
    );
    println!(
        "Input RTT (n={}): min={:.3} avg={:.3} p95={:.3} p99={:.3} ms",
        stats.count, stats.min_ms, stats.avg_ms, stats.p95_ms, stats.p99_ms
    );
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--listen") {
        let addr: SocketAddr = args
            .get(pos + 1)
            .map(|s| s.as_str())
            .unwrap_or("0.0.0.0:45120")
            .parse()?;
        return run_listen_peer(addr, CodecPreference::Auto).await;
    }
    if let Some(pos) = args.iter().position(|a| a == "--connect") {
        let addr: SocketAddr = args
            .get(pos + 1)
            .ok_or_else(|| anyhow::anyhow!("uso: --connect <IP:PORT>"))?
            .parse()?;
        return run_connect_peer(addr).await;
    }

    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1) as f64;
    let hw = probe_hardware_encoders();
    let monitors = list_monitors();

    // 1) Idle RAM
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (idle_ws_mb, idle_priv_mb) = process_memory_mb();

    // 2) DXGI Real Desktop Smoke Session (4s)
    let dxgi_ep = create_quic_server("127.0.0.1:0".parse()?)?;
    let dxgi_addr = dxgi_ep.local_addr()?;
    let dxgi_run = Arc::new(AtomicBool::new(true));
    let dxgi_tx = Arc::new(AtomicU64::new(0));
    let dxgi_unchanged = Arc::new(AtomicU64::new(0));

    let r1 = dxgi_run.clone();
    let t1 = dxgi_tx.clone();
    let u1 = dxgi_unchanged.clone();
    let dxgi_srv = tokio::spawn(async move {
        let Some(inc) = dxgi_ep.accept().await else { return };
        let Ok(conn) = inc.await else { return };
        let mb = Arc::new(LatestFrameMailbox::<CapturedFrame>::new());
        let cap_run = r1.clone();
        let cap_mb = mb.clone();
        let cap_unch = u1.clone();
        let cap_thread = std::thread::spawn(move || {
            let mut cap: Box<dyn ScreenCapturer> = match DxgiCapturer::new(0) {
                Ok(c) => Box::new(c),
                Err(_) => Box::new(GdiCapturer::primary()),
            };
            while cap_run.load(Ordering::Relaxed) {
                match cap.capture_next(Duration::from_millis(16)) {
                    Ok(CaptureOutcome::Frame(f)) => cap_mb.push_latest(f),
                    Ok(CaptureOutcome::Unchanged) => {
                        cap_unch.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(4)),
                }
            }
        });
        let mut enc = HybridVideoEncoder::new(CodecPreference::Auto, 8_000_000);
        while r1.load(Ordering::Relaxed) {
            if let Some(frame) = mb.take_latest() {
                if let Ok(Some(encoded)) = enc.encode_frame(&frame, Some(1080), 60, 1) {
                    t1.fetch_add(1, Ordering::Relaxed);
                    let _ = send_video_frame(
                        &conn,
                        encoded.frame_id,
                        encoded.capture_ts_us,
                        encoded.width as u16,
                        encoded.height as u16,
                        encoded.codec,
                        encoded.keyframe,
                        &encoded.payload,
                    )
                    .await;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
        let _ = cap_thread.join();
    });

    let (_dcli_ep, dcli_conn) = connect_quic_client(dxgi_addr).await?;
    let dxgi_rx = Arc::new(AtomicU64::new(0));
    let dxgi_dr = dxgi_run.clone();
    let dxgi_rc = dxgi_rx.clone();
    let dc_uni = dcli_conn.clone();
    let dxgi_uni = tokio::spawn(async move {
        let mut dec = HybridVideoDecoder::new();
        while dxgi_dr.load(Ordering::Relaxed) {
            if let Ok(r) = dc_uni.accept_uni().await {
                if let Ok(vf) = recv_video_from_uni(r).await {
                    if dec
                        .decode(vf.codec, vf.width as u32, vf.height as u32, &vf.payload)
                        .is_ok()
                    {
                        dxgi_rc.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else {
                break;
            }
        }
    });
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (dxgi_ws_mb, dxgi_priv_mb) = process_memory_mb();
    dxgi_run.store(false, Ordering::SeqCst);
    dcli_conn.close(0u32.into(), b"dxgi-done");
    dxgi_uni.abort();
    let _ = dxgi_srv.await;

    // 3) Signaling + STUN + Relay + ABR + WASAPI
    let stun_addr = run_stun_server("127.0.0.1:0".parse()?).await?;
    let relay_addr = run_udp_relay("127.0.0.1:0".parse()?).await?;
    let sig_srv = SignalingServer::bind("127.0.0.1:0".parse()?, Some(relay_addr)).await?;
    let sig_addr = sig_srv.local_addr()?;
    tokio::spawn(async move {
        let _ = sig_srv.run().await;
    });
    let t_sig = Instant::now();
    let sig_cli = SignalingClient::new(sig_addr);
    let _ = sig_cli
        .send(&SignalRequest::RegisterHost {
            access_code: "KAZ-123-456".into(),
            fingerprint: "BENCH-FP".into(),
            device_name: "BenchHost".into(),
            local_addrs: vec![dxgi_addr],
            public_addr: None,
            ttl_secs: 60,
        })
        .await?;
    let SignalResponse::Resolved(_) = sig_cli
        .send(&SignalRequest::ResolveCode {
            access_code: "KAZ-123-456".into(),
        })
        .await?
    else {
        anyhow::bail!("falha resolve");
    };
    let sig_ms = t_sig.elapsed().as_secs_f64() * 1000.0;

    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let t_stun = Instant::now();
    let _mapped = tokio::task::spawn_blocking(move || {
        stun_discover_public_addr(&std_sock, stun_addr, Duration::from_secs(1))
    })
    .await??;
    let stun_ms = t_stun.elapsed().as_secs_f64() * 1000.0;

    let r_host = UdpSocket::bind("127.0.0.1:0").await?;
    let r_cli = UdpSocket::bind("127.0.0.1:0").await?;
    let sid = [9u8; 16];
    let mut hp = Vec::from(&b"KR"[..]);
    hp.extend_from_slice(&sid);
    hp.push(0);
    hp.extend_from_slice(b"h");
    r_host.send_to(&hp, relay_addr).await?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    let mut cp = Vec::from(&b"KR"[..]);
    cp.extend_from_slice(&sid);
    cp.push(1);
    cp.extend_from_slice(b"relay-ping-e2ee");
    let t_rel = Instant::now();
    r_cli.send_to(&cp, relay_addr).await?;
    let mut rbuf = [0u8; 64];
    let _ = r_host.recv_from(&mut rbuf).await?;
    let relay_ms = t_rel.elapsed().as_secs_f64() * 1000.0;

    let mut abr = AdaptiveController::new(QualityPreset::Fhd1080, FpsTarget::Fps60, PriorityMode::Sharpness);
    let _ = abr.step(NetworkTelemetry {
        rtt_ms: 110.0,
        loss_ratio: 0.05,
        encode_ms: 4.0,
    });
    let mut pol = SessionPolicy::new(Duration::from_secs(60));
    let code = pol.access_code.code().to_string();
    let dec = pol.evaluate_request("127.0.0.1", "FP-1", "Desk", AccessLevel::FullAccess, Some(&code), None);
    assert!(matches!(dec, AuthDecision::NeedsInteractiveApproval { .. }));

    let audio_inv = probe_audio_devices();
    let mut pcm = Vec::with_capacity(1920);
    for i in 0..960 {
        let s = ((i as f32 * 0.057).sin() * 10000.0) as i16;
        pcm.push(s);
        pcm.push(s);
    }
    let t_aud_enc = Instant::now();
    let enc_aud = KazeAudioCodec::encode_pcm_i16(&pcm);
    let aud_enc_us = t_aud_enc.elapsed().as_micros();
    let t_aud_dec = Instant::now();
    let _dec_aud = KazeAudioCodec::decode_pcm_i16(&enc_aud)?;
    let aud_dec_us = t_aud_dec.elapsed().as_micros();

    // 4) Suíte Stage C — Carga Pesada + Múltiplas Resoluções + Rede Simulada
    let reports = vec![
        run_heavy_scenario(
            "C1. Carga Pesada 1080p60 — H.264 HW (Loopback/LAN)",
            1920,
            1080,
            60,
            CodecPreference::H264,
            8_000_000,
            3,
            None,
            logical_cpus,
        )
        .await?,
        run_heavy_scenario(
            "C2. Carga Pesada 1080p60 — KazeTileLz4 (Comparativo LAN)",
            1920,
            1080,
            60,
            CodecPreference::TileLz4,
            8_000_000,
            3,
            None,
            logical_cpus,
        )
        .await?,
        run_heavy_scenario(
            "C3. Carga Pesada 1080p30 — H.264 HW (5.0 Mbps)",
            1920,
            1080,
            30,
            CodecPreference::H264,
            5_000_000,
            3,
            None,
            logical_cpus,
        )
        .await?,
        run_heavy_scenario(
            "C4. Carga Pesada 720p60 — H.264 HW (4.5 Mbps)",
            1280,
            720,
            60,
            CodecPreference::H264,
            4_500_000,
            3,
            None,
            logical_cpus,
        )
        .await?,
        run_heavy_scenario(
            "C5. Internet P2P Simulada (RTT base 30ms, perda 1.0%, H.264 HW 2.5 Mbps 720p60)",
            1280,
            720,
            60,
            CodecPreference::H264,
            2_500_000,
            3,
            Some((15, 0.01)),
            logical_cpus,
        )
        .await?,
        run_heavy_scenario(
            "C6. Internet Relay E2EE Simulado (RTT base 50ms, perda 2.0%, H.264 HW 1.5 Mbps 720p30)",
            1280,
            720,
            30,
            CodecPreference::H264,
            1_500_000,
            3,
            Some((25, 0.02)),
            logical_cpus,
        )
        .await?,
    ];

    println!("====================================================");
    println!("       KAZE LINK - BENCHMARK COMPLETO ETAPA C");
    println!("====================================================");
    println!("Monitores detectados : {}", monitors.len());
    println!("HW H.264 MFT probes  : {} ({:?})", hw.h264_hw_available, hw.adapter_encoders);
    println!("Logical CPUs         : {}", logical_cpus as usize);
    println!("RAM Idle (WS / Priv) : {:.2} MB / {:.2} MB (Meta < 60 MB)", idle_ws_mb, idle_priv_mb);
    println!(
        "Sessão DXGI real (3s): tx={} rx={} unchanged={} | RAM {:.2}/{:.2} MB",
        dxgi_tx.load(Ordering::Relaxed),
        dxgi_rx.load(Ordering::Relaxed),
        dxgi_unchanged.load(Ordering::Relaxed),
        dxgi_ws_mb,
        dxgi_priv_mb
    );
    println!("Signaling Reg+Resolve: {:.2} ms | STUN: {:.2} ms | Relay 1-way: {:.2} ms", sig_ms, stun_ms, relay_ms);
    println!(
        "Áudio WASAPI         : render={} capture={} | 20ms encode={}us decode={}us ({}B)",
        audio_inv.render_count,
        audio_inv.capture_count,
        aud_enc_us,
        aud_dec_us,
        enc_aud.len()
    );
    println!("----------------------------------------------------");
    for r in &reports {
        print_report(r);
    }
    println!("====================================================");
    Ok(())
}
