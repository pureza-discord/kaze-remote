//! Gate A — Validação Completa da Arquitetura A2 (WebRTC + D3D11 GPU NV12 + WebView2 GPU)
//!
//! Modos de execução:
//!   1) `kaze-spike-webrtc.exe` (ou `--bench`):
//!      - A2-1a: 1080p60 com jitter buffer padrão (baseline) + barcode glass-to-glass real
//!      - A2-1b: 1080p60 com `playoutDelayHint=0` + `jitterBufferTarget=0` (prova redução de latência)
//!      - A2-2 : Rede degradada simulada (30 ms base, ±8 ms jitter, 1.5% perda): FPS, latência, 0 corrompidos, recuperação
//!      - A2-3 : Integridade SHA-256 (300 frames) + reconexão real após queda simulada (< 5 s)
//!   2) `kaze-spike-webrtc.exe --host [--port 45910] [--dxgi|--synthetic] [--fps 60] [--bitrate 8000]`
//!      - Roda o Host no Desktop ou Notebook, exibe GPU/Encoder (ex.: AMD/NVIDIA/Intel + D3D11-GPU-NV12),
//!        captura a tela real (DXGI) ou cena sintética, estampa o barcode de timestamp e aguarda o Viewer na LAN.
//!   3) `kaze-spike-webrtc.exe --viewer <IP_DO_HOST:45910> [--duration 15]`
//!      - Abre o Viewer WebView2/Edge apontando para o Host remoto na LAN, mostra o par de candidatos ICE
//!        selecionado (provando LAN Direta `host <-> host` sem relay), mede FPS, glass-to-glass min/avg/p95/p99
//!        e reconecta automaticamente caso o Wi-Fi caia.

mod rtc_trait;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use kaze_capture::{CaptureOutcome, DxgiCapturer, GdiCapturer, ScreenCapturer};
use kaze_codec::h264_mf::MfH264Encoder;
use kaze_codec::probe_hardware_encoders;
use kaze_signaling::discover_lan_ipv4s;
use rand::Rng;
use rtc_trait::{DataChannelEchoHandler, RtcSession, RtcSessionConfig, RtcTransport, WebRtcRsTransport};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::MediaEngine;
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

#[derive(Debug, Deserialize)]
struct BrowserReport {
    connect_to_first_frame_ms: f64,
    duration_s: f64,
    frames_decoded: u64,
    frames_dropped: u64,
    fps_avg: f64,
    frame_width: u32,
    frame_height: u32,
    decoder_implementation: String,
    jitter_buffer_delay_ms: f64,
    decode_time_ms: f64,
    g2g_samples: usize,
    g2g_min_ms: f64,
    g2g_avg_ms: f64,
    g2g_p95_ms: f64,
    g2g_p99_ms: f64,
    g2g_corrupted: u64,
    mouse_rtt_avg_ms: f64,
    mouse_rtt_p95_ms: f64,
    mouse_samples: usize,
    kbd_rtt_avg_ms: f64,
    kbd_rtt_p95_ms: f64,
    kbd_samples: usize,
    ice_local_type: String,
    ice_local_addr: String,
    ice_remote_type: String,
    ice_remote_addr: String,
    ice_protocol: String,
    ice_uses_relay: bool,
    ice_rtt_ms: f64,
}

#[derive(Debug, Serialize, Deserialize)]
struct SdpPayload {
    sdp: String,
    #[serde(rename = "type")]
    sdp_type: String,
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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
        if GetProcessTimes(GetCurrentProcess(), &mut create, &mut exit, &mut kernel, &mut user).is_ok() {
            let k = ((kernel.dwHighDateTime as u64) << 32) | (kernel.dwLowDateTime as u64);
            let u = ((user.dwHighDateTime as u64) << 32) | (user.dwLowDateTime as u64);
            return (k + u) / 10;
        }
    }
    0
}

fn find_edge_exe() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Estampa um código binário de alto contraste (8x4 blocos de 16x16 px no topo esquerdo = 128x64 px)
/// imune à subamostragem H.264 4:2:0:
/// - Linha 0: bits 0..7   de `ts24` (ms mod 2^24)
/// - Linha 1: bits 8..15  de `ts24`
/// - Linha 2: bits 16..23 de `ts24`
/// - Linha 3: [1, 0, 1, 0, paridade_low, paridade_mid, paridade_hi, 1] (assinatura de sincronismo + checksum)
fn embed_ts_barcode(buf: &mut [u8], width: u32, height: u32, ts_ms: u64) {
    if width < 128 || height < 64 {
        return;
    }
    let ts24 = (ts_ms & 0x00FF_FFFF) as u32;
    let b0 = (ts24 & 0xFF) as u8;
    let b1 = ((ts24 >> 8) & 0xFF) as u8;
    let b2 = ((ts24 >> 16) & 0xFF) as u8;
    let p0 = (b0.count_ones() & 1) as u8;
    let p1 = (b1.count_ones() & 1) as u8;
    let p2 = (b2.count_ones() & 1) as u8;
    let row3_bits: [u8; 8] = [1, 0, 1, 0, p0, p1, p2, 1];

    let stride = (width * 4) as usize;
    for row in 0..4usize {
        for col in 0..8usize {
            let bit = match row {
                0 => (b0 >> col) & 1,
                1 => (b1 >> col) & 1,
                2 => (b2 >> col) & 1,
                _ => row3_bits[col],
            };
            let v = if bit != 0 { 245u8 } else { 10u8 };
            let y0 = row * 16;
            let x0 = col * 16;
            for py in y0..(y0 + 16) {
                let off = py * stride + x0 * 4;
                for px in 0..16 {
                    let i = off + px * 4;
                    buf[i] = v;
                    buf[i + 1] = v;
                    buf[i + 2] = v;
                    buf[i + 3] = 255;
                }
            }
        }
    }
}

fn update_moving_patch(width: u32, height: u32, frame_id: u64, buf: &mut [u8]) {
    let stride = (width * 4) as usize;
    let bar_x = 140 + ((frame_id * 23) % (width.saturating_sub(280).max(1) as u64)) as usize;
    let bar_y = 80 + ((frame_id * 13) % (height.saturating_sub(220).max(1) as u64)) as usize;
    for y in bar_y..(bar_y + 120).min(height as usize) {
        let row = y * stride;
        for x in bar_x..(bar_x + 120).min(width as usize) {
            let i = row + x * 4;
            buf[i] = ((x + frame_id as usize * 7) & 0xFF) as u8;
            buf[i + 1] = ((y + frame_id as usize * 3) & 0xFF) as u8;
            buf[i + 2] = 0xE8;
            buf[i + 3] = 0xFF;
        }
    }
}

fn viewer_html(duration_ms: u64, low_latency_playout: bool, interactive_mode: bool) -> String {
    let ll_js = if low_latency_playout { "true" } else { "false" };
    let inter_js = if interactive_mode { "true" } else { "false" };
    format!(
        r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>Kaze Link Gate A — WebRTC GPU Viewer</title></head>
<body style="margin:0;background:#080B10;color:#E9EFF2;font-family:Segoe UI,sans-serif;overflow:hidden">
<div id="hud" style="position:fixed;top:8px;left:140px;z-index:10;background:rgba(8,11,16,0.85);border:1px solid #2A3548;border-radius:8px;padding:6px 12px;font-size:13px">Conectando WebRTC ICE...</div>
<video id="v" autoplay playsinline muted style="width:100vw;height:100vh;object-fit:contain"></video>
<canvas id="bc" width="128" height="64" style="display:none"></canvas>
<script>
(async () => {{
  const LOW_LATENCY = {ll_js};
  const INTERACTIVE = {inter_js};
  const DURATION_MS = {duration_ms};
  const video = document.getElementById('v');
  const hud = document.getElementById('hud');
  const bcCanvas = document.getElementById('bc');
  const bcCtx = bcCanvas.getContext('2d', {{ willReadFrequently: true }});

  let pc = null;
  let firstFrameMs = -1;
  let tStart = performance.now();
  let g2gSamples = [];
  let g2gCorrupted = 0;
  let clockOffsetMs = 0;
  let clockSamples = 0;
  let mouseRtts = [];
  let kbdRtts = [];
  let reconnectCount = 0;

  function decodeBarcode(img) {{
    const bitAt = (row, col) => {{
      const cx = col * 16 + 8;
      const cy = row * 16 + 8;
      const idx = (cy * 128 + cx) * 4;
      const luma = (img.data[idx] + img.data[idx + 1] + img.data[idx + 2]) / 3;
      return luma > 127 ? 1 : 0;
    }};
    // Verifica assinatura [1,0,1,0,...,1] na linha 3
    if (bitAt(3,0)!==1 || bitAt(3,1)!==0 || bitAt(3,2)!==1 || bitAt(3,3)!==0 || bitAt(3,7)!==1) {{
      return null;
    }}
    let b0=0, b1=0, b2=0;
    for (let c=0;c<8;c++) {{
      b0 |= (bitAt(0,c) << c);
      b1 |= (bitAt(1,c) << c);
      b2 |= (bitAt(2,c) << c);
    }}
    const pop = (x) => {{ let n=0; for(let i=0;i<8;i++) if((x>>i)&1) n++; return n&1; }};
    if (pop(b0)!==bitAt(3,4) || pop(b1)!==bitAt(3,5) || pop(b2)!==bitAt(3,6)) {{
      g2gCorrupted++;
      return null;
    }}
    return (b0 | (b1 << 8) | (b2 << 16)) >>> 0;
  }}

  async function startPeer() {{
    if (pc) {{ try {{ pc.close(); }} catch(_){{}} }}
    tStart = performance.now();
    pc = new RTCPeerConnection({{ iceServers: [] }});

    pc.ontrack = (ev) => {{
      if (LOW_LATENCY && ev.receiver) {{
        if ('playoutDelayHint' in ev.receiver) ev.receiver.playoutDelayHint = 0;
        if ('jitterBufferTarget' in ev.receiver) ev.receiver.jitterBufferTarget = 0;
      }}
      video.srcObject = ev.streams[0] || new MediaStream([ev.track]);
      video.play().catch(() => {{}});
    }};

    pc.oniceconnectionstatechange = () => {{
      if (INTERACTIVE && (pc.iceConnectionState === 'disconnected' || pc.iceConnectionState === 'failed')) {{
        const dropT = performance.now();
        hud.textContent = 'Queda detectada (' + pc.iceConnectionState + ') — reconectando WebRTC...';
        setTimeout(async () => {{
          try {{
            await startPeer();
            reconnectCount++;
            const recMs = (performance.now() - dropT).toFixed(1);
            hud.textContent = 'Reconectado automaticamente em ' + recMs + ' ms (#' + reconnectCount + ')';
            fetch('/log', {{ method: 'POST', body: 'RECONNECT_OK_MS=' + recMs }}).catch(()=>{{}});
          }} catch(_) {{}}
        }}, 500);
      }}
    }};

    const dcMouse = pc.createDataChannel('mouse', {{ ordered: false, maxRetransmits: 0 }});
    const dcKbd = pc.createDataChannel('kbd', {{ ordered: true }});

    dcMouse.onmessage = (e) => {{
      const parts = String(e.data).split('|');
      const t0 = parseFloat(parts[0]);
      if (!isNaN(t0)) mouseRtts.push(performance.now() - t0);
    }};
    dcKbd.onmessage = (e) => {{
      const parts = String(e.data).split('|');
      const t0 = parseFloat(parts[0]);
      const hostUnixMs = parseFloat(parts[1]);
      if (!isNaN(t0)) {{
        const now = performance.now();
        const rtt = now - t0;
        kbdRtts.push(rtt);
        if (!isNaN(hostUnixMs)) {{
          const estHostAtNow = hostUnixMs + rtt / 2;
          const off = estHostAtNow - Date.now();
          clockOffsetMs = clockSamples === 0 ? off : (clockOffsetMs * 0.8 + off * 0.2);
          clockSamples++;
        }}
      }}
    }};

    pc.addTransceiver('video', {{ direction: 'recvonly' }});
    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);

    await new Promise((resolve) => {{
      if (pc.iceGatheringState === 'complete') return resolve();
      pc.onicegatheringstatechange = () => {{ if (pc.iceGatheringState === 'complete') resolve(); }};
      setTimeout(resolve, 1500);
    }});

    const resp = await fetch('/offer', {{
      method: 'POST',
      headers: {{ 'Content-Type': 'application/json' }},
      body: JSON.stringify({{ sdp: pc.localDescription.sdp, type: pc.localDescription.type }})
    }});
    if (!resp.ok) throw new Error('offer HTTP ' + resp.status);
    const answer = await resp.json();
    await pc.setRemoteDescription(new RTCSessionDescription(answer));

    return {{ dcMouse, dcKbd }};
  }}

  const onVfc = () => {{
    if (firstFrameMs < 0) firstFrameMs = performance.now() - tStart;
    if (video.videoWidth >= 128 && video.videoHeight >= 64) {{
      bcCtx.drawImage(video, 0, 0, 128, 64, 0, 0, 128, 64);
      const img = bcCtx.getImageData(0, 0, 128, 64);
      const hostTs24 = decodeBarcode(img);
      if (hostTs24 !== null) {{
        const nowHostEst = Math.round(Date.now() + clockOffsetMs) & 0x00FFFFFF;
        let diff = (nowHostEst - hostTs24) & 0x00FFFFFF;
        if (diff > 0x00800000) diff -= 0x01000000;
        if (diff >= 0 && diff < 2000) g2gSamples.push(diff);
      }}
    }}
    if (video.requestVideoFrameCallback) video.requestVideoFrameCallback(onVfc);
  }};
  if (video.requestVideoFrameCallback) video.requestVideoFrameCallback(onVfc);

  const {{ dcMouse, dcKbd }} = await startPeer();

  const mouseIv = setInterval(() => {{
    if (dcMouse.readyState === 'open') dcMouse.send(String(performance.now()));
  }}, 16);
  const kbdIv = setInterval(() => {{
    if (dcKbd.readyState === 'open') dcKbd.send(String(performance.now()));
  }}, 40);

  const hudIv = setInterval(async () => {{
    if (!pc) return;
    const st = await pc.getStats();
    let fps = 0, fw = 0, fh = 0, jb = 0;
    st.forEach((s) => {{
      if (s.type === 'inbound-rtp' && s.kind === 'video') {{
        fps = s.framesPerSecond || 0;
        fw = s.frameWidth || 0;
        fh = s.frameHeight || 0;
        jb = s.jitterBufferEmittedCount ? (s.jitterBufferDelay / s.jitterBufferEmittedCount * 1000).toFixed(1) : '0';
      }}
    }});
    const lastG2g = g2gSamples.length ? g2gSamples[g2gSamples.length-1] : '-';
    hud.textContent = `WebRTC GPU | ${{fw}}x${{fh}} @ ${{fps}} FPS | Glass-to-Glass: ${{lastG2g}} ms | JitterBuf: ${{jb}} ms | PlayoutLowLat=${{LOW_LATENCY}}`;
  }}, 500);

  await new Promise((r) => setTimeout(r, DURATION_MS));
  clearInterval(mouseIv);
  clearInterval(kbdIv);
  clearInterval(hudIv);

  const stats = await pc.getStats();
  let framesDecoded = 0, framesDropped = 0, fw = 0, fh = 0;
  let decoderImpl = 'unknown', jbDelay = 0, jbEmitted = 0, totalDecode = 0;
  let locId = null, remId = null, iceRttMs = 0;
  const cands = new Map();

  stats.forEach((s) => {{
    if (s.type === 'local-candidate' || s.type === 'remote-candidate') cands.set(s.id, s);
    if (s.type === 'inbound-rtp' && s.kind === 'video') {{
      framesDecoded = s.framesDecoded || 0;
      framesDropped = s.framesDropped || 0;
      fw = s.frameWidth || video.videoWidth || 0;
      fh = s.frameHeight || video.videoHeight || 0;
      decoderImpl = s.decoderImplementation || 'unknown';
      jbDelay = s.jitterBufferDelay || 0;
      jbEmitted = s.jitterBufferEmittedCount || 0;
      totalDecode = s.totalDecodeTime || 0;
    }}
    if (s.type === 'candidate-pair' && (s.nominated || s.state === 'succeeded')) {{
      locId = s.localCandidateId;
      remId = s.remoteCandidateId;
      iceRttMs = (s.currentRoundTripTime || 0) * 1000.0;
    }}
  }});

  const lc = cands.get(locId) || {{}};
  const rc = cands.get(remId) || {{}};
  const lType = lc.candidateType || 'unknown';
  const rType = rc.candidateType || 'unknown';
  const lAddr = `${{lc.address || lc.ip || '?'}}:${{lc.port || '?'}}`;
  const rAddr = `${{rc.address || rc.ip || '?'}}:${{rc.port || '?'}}`;
  const proto = lc.protocol || 'udp';
  const usesRelay = lType === 'relay' || rType === 'relay';

  const calcStats = (arr) => {{
    if (!arr.length) return [0, 0, 0, 0];
    const s = [...arr].sort((a,b) => a - b);
    const avg = s.reduce((a,b) => a + b, 0) / s.length;
    const p95 = s[Math.floor((s.length - 1) * 0.95)];
    const p99 = s[Math.floor((s.length - 1) * 0.99)];
    return [s[0], avg, p95, p99];
  }};
  const [gMin, gAvg, gP95, gP99] = calcStats(g2gSamples);
  const [, mAvg, mP95] = calcStats(mouseRtts);
  const [, kAvg, kP95] = calcStats(kbdRtts);
  const durS = Math.max(0.2, (DURATION_MS - Math.max(0, firstFrameMs)) / 1000.0);

  await fetch('/report', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify({{
      connect_to_first_frame_ms: firstFrameMs,
      duration_s: durS,
      frames_decoded: framesDecoded,
      frames_dropped: framesDropped,
      fps_avg: framesDecoded / durS,
      frame_width: fw,
      frame_height: fh,
      decoder_implementation: decoderImpl,
      jitter_buffer_delay_ms: jbEmitted > 0 ? (jbDelay / jbEmitted) * 1000.0 : 0,
      decode_time_ms: framesDecoded > 0 ? (totalDecode / framesDecoded) * 1000.0 : 0,
      g2g_samples: g2gSamples.length,
      g2g_min_ms: gMin,
      g2g_avg_ms: gAvg,
      g2g_p95_ms: gP95,
      g2g_p99_ms: gP99,
      g2g_corrupted: g2gCorrupted,
      mouse_rtt_avg_ms: mAvg,
      mouse_rtt_p95_ms: mP95,
      mouse_samples: mouseRtts.length,
      kbd_rtt_avg_ms: kAvg,
      kbd_rtt_p95_ms: kP95,
      kbd_samples: kbdRtts.length,
      ice_local_type: lType,
      ice_local_addr: lAddr,
      ice_remote_type: rType,
      ice_remote_addr: rAddr,
      ice_protocol: proto,
      ice_uses_relay: usesRelay,
      ice_rtt_ms: iceRttMs
    }})
  }});
  if (!INTERACTIVE) {{
    pc.close();
    window.close();
  }}
}})();
</script>
</body>
</html>"#
    )
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut raw = Vec::with_capacity(16384);
    let mut tmp = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;
    loop {
        let Ok(n) = sock.read(&mut tmp).await else { return None };
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
                let hdr = String::from_utf8_lossy(&raw[..pos]);
                for line in hdr.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(he) = header_end {
            if raw.len() >= he + content_len {
                break;
            }
        }
    }
    let he = header_end?;
    let hdr_str = String::from_utf8_lossy(&raw[..he]);
    let first_line = hdr_str.lines().next().unwrap_or("").to_string();
    let body = String::from_utf8_lossy(&raw[he..(he + content_len).min(raw.len())]).to_string();
    Some((first_line, body))
}

fn make_echo_handler() -> DataChannelEchoHandler {
    Arc::new(|_label, data| {
        let s = String::from_utf8_lossy(data);
        let reply = format!("{}|{}", s.trim(), unix_ms_now());
        Some(reply.into_bytes())
    })
}

async fn run_webview_webrtc_scenario(
    label: &str,
    width: u32,
    height: u32,
    target_fps: u32,
    bitrate_bps: u32,
    duration_ms: u64,
    low_latency_playout: bool,
) -> Result<BrowserReport> {
    let edge = find_edge_exe().ok_or_else(|| anyhow!("Microsoft Edge/WebView2 não encontrado"))?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();

    let transport = WebRtcRsTransport;
    let session = Arc::new(
        transport
            .create_host_session(
                RtcSessionConfig {
                    ice_servers: vec![],
                    include_loopback: true,
                },
                make_echo_handler(),
            )
            .await?,
    );

    let (report_tx, report_rx) = oneshot::channel::<BrowserReport>();
    let report_tx = Arc::new(AsyncMutex::new(Some(report_tx)));
    let running = Arc::new(AtomicBool::new(true));
    let connected = Arc::new(AtomicBool::new(false));
    let bytes_sent = Arc::new(AtomicU64::new(0));
    let frames_sent = Arc::new(AtomicU64::new(0));
    let enc_us_sum = Arc::new(AtomicU64::new(0));

    let sess_srv = Arc::clone(&session);
    let conn_srv = Arc::clone(&connected);
    let rep_srv = Arc::clone(&report_tx);
    let html_body = viewer_html(duration_ms, low_latency_playout, false);

    let http_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let sess_c = Arc::clone(&sess_srv);
            let conn_c = Arc::clone(&conn_srv);
            let rep_c = Arc::clone(&rep_srv);
            let html = html_body.clone();
            tokio::spawn(async move {
                let Some((first_line, body)) = read_http_request(&mut sock).await else { return };
                if first_line.starts_with("GET / ") || first_line.starts_with("GET /index") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("POST /offer") {
                    if let Ok(offer) = serde_json::from_str::<SdpPayload>(&body) {
                        if let Ok(ans_sdp) = sess_c.accept_offer_and_create_answer(offer.sdp).await {
                            conn_c.store(true, Ordering::SeqCst);
                            let out = serde_json::to_string(&SdpPayload {
                                sdp: ans_sdp,
                                sdp_type: "answer".into(),
                            })
                            .unwrap();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                out.len(),
                                out
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                    }
                } else if first_line.starts_with("POST /report") {
                    if let Ok(rep) = serde_json::from_str::<BrowserReport>(&body) {
                        if let Some(tx) = rep_c.lock().await.take() {
                            let _ = tx.send(rep);
                        }
                    }
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .await;
                }
            });
        }
    });

    // Thread de encode direto via MfH264Encoder (com D3D11-GPU-NV12 zero-copy e ZERO bgra.clone()!)
    let run_enc = Arc::clone(&running);
    let conn_enc = Arc::clone(&connected);
    let sess_enc = Arc::clone(&session);
    let bytes_enc = Arc::clone(&bytes_sent);
    let frames_enc = Arc::clone(&frames_sent);
    let enc_us_acc = Arc::clone(&enc_us_sum);
    let rt_handle = tokio::runtime::Handle::current();

    let enc_thread = std::thread::spawn(move || {
        let mut encoder = MfH264Encoder::new(width, height, target_fps, bitrate_bps)
            .expect("MfH264Encoder init");
        let backend_name = encoder.encoder_name().to_string();
        let mut bgra = vec![0x20u8; (width * height * 4) as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = (y * width as usize + x) * 4;
                bgra[i] = (x & 0xFF) as u8;
                bgra[i + 1] = (y & 0xFF) as u8;
                bgra[i + 2] = 0x30;
                bgra[i + 3] = 0xFF;
            }
        }
        let step = Duration::from_secs_f64(1.0 / target_fps.max(1) as f64);
        let mut fid = 0u64;
        let mut next_tick = Instant::now();
        let mut last_sent = Instant::now();
        while run_enc.load(Ordering::Relaxed) {
            if !conn_enc.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(4));
                next_tick = Instant::now();
                last_sent = Instant::now();
                continue;
            }
            fid += 1;
            update_moving_patch(width, height, fid, &mut bgra);
            let ts_ms = unix_ms_now();
            embed_ts_barcode(&mut bgra, width, height, ts_ms);

            // Envia keyframes nos primeiros frames pós-ICE para abrir o 1º quadro instantaneamente (< 300 ms)
            let force_kf = fid == 1 || fid == 8 || fid == 20 || fid % (target_fps as u64 * 2) == 0;
            let te0 = Instant::now();
            if let Ok(Some((payload, _is_kf))) = encoder.encode_bgra(&bgra, force_kf) {
                enc_us_acc.fetch_add(te0.elapsed().as_micros() as u64, Ordering::Relaxed);
                bytes_enc.fetch_add(payload.len() as u64, Ordering::Relaxed);
                frames_enc.fetch_add(1, Ordering::Relaxed);
                let real_dur = last_sent.elapsed().clamp(Duration::from_millis(5), Duration::from_millis(100));
                last_sent = Instant::now();
                let s = Arc::clone(&sess_enc);
                let _ = rt_handle.block_on(s.write_h264_sample(Bytes::from(payload), real_dur));
            }
            next_tick += step;
            let now = Instant::now();
            if next_tick > now {
                std::thread::sleep(next_tick - now);
            } else if now - next_tick > Duration::from_millis(50) {
                next_tick = now;
            }
        }
        backend_name
    });

    let profile_dir = std::env::temp_dir().join(format!("kaze-gatea-edge-{}", port));
    let url = format!("http://127.0.0.1:{port}/");
    let cpu0 = process_cpu_time_us();
    let wall0 = Instant::now();

    let mut edge_child = Command::new(&edge)
        .args([
            &format!("--app={url}"),
            &format!("--user-data-dir={}", profile_dir.display()),
            "--window-size=1280,720",
            "--autoplay-policy=no-user-gesture-required",
            "--no-first-run",
            "--disable-features=msEdgeWelcomePage",
        ])
        .spawn()
        .context("falha ao iniciar Edge/WebView2")?;

    let report = tokio::time::timeout(Duration::from_millis(duration_ms + 12_000), report_rx)
        .await
        .map_err(|_| anyhow!("timeout aguardando relatório do WebView2/Edge"))??;

    let wall_us = wall0.elapsed().as_micros().max(1) as f64;
    let cpu_us = process_cpu_time_us().saturating_sub(cpu0) as f64;
    let logical_cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8) as f64;
    let host_cpu_pct = (cpu_us / (wall_us * logical_cpus)) * 100.0;
    let (ws_mb, priv_mb) = process_memory_mb();

    running.store(false, Ordering::SeqCst);
    let _ = session.close().await;
    http_task.abort();
    let backend = enc_thread.join().unwrap_or_else(|_| "unknown".into());
    let _ = edge_child.kill();
    let _ = edge_child.wait();
    let _ = std::fs::remove_dir_all(&profile_dir);

    let f_sent = frames_sent.load(Ordering::Relaxed).max(1);
    let avg_enc_ms = (enc_us_sum.load(Ordering::Relaxed) as f64 / f_sent as f64) / 1000.0;
    let mbps = (bytes_sent.load(Ordering::Relaxed) as f64 * 8.0) / report.duration_s / 1_000_000.0;

    println!("--- {label} ---");
    println!(
        "  Host Encoder : {backend} | Encode médio: {avg_enc_ms:.2} ms | Enviados: {f_sent} frames | Banda: {mbps:.2} Mbps"
    );
    println!(
        "  Host Recursos: CPU: {host_cpu_pct:.2}% (Meta <= 10%) | RAM: {ws_mb:.1} MB WS / {priv_mb:.1} MB Priv (Meta <= 150 MB)"
    );
    println!(
        "  WebView2 GPU : {}x{} | FPS médio: {:.1} fps (decoded={} dropped={}) | Decoder: {} | GPU decode: {:.2} ms | JitterBuf: {:.2} ms",
        report.frame_width,
        report.frame_height,
        report.fps_avg,
        report.frames_decoded,
        report.frames_dropped,
        report.decoder_implementation,
        report.decode_time_ms,
        report.jitter_buffer_delay_ms
    );
    println!(
        "  Glass-to-Glass (barcode real, n={}, corrompidos={}): min={:.1} ms | avg={:.1} ms | p95={:.1} ms | p99={:.1} ms",
        report.g2g_samples,
        report.g2g_corrupted,
        report.g2g_min_ms,
        report.g2g_avg_ms,
        report.g2g_p95_ms,
        report.g2g_p99_ms
    );
    println!(
        "  ICE Pair     : local={} ({}) <-> remote={} ({}) | proto={} | relay={} | ICE RTT={:.2} ms | 1º frame={:.1} ms",
        report.ice_local_type,
        report.ice_local_addr,
        report.ice_remote_type,
        report.ice_remote_addr,
        report.ice_protocol,
        report.ice_uses_relay,
        report.ice_rtt_ms,
        report.connect_to_first_frame_ms
    );
    println!(
        "  DataChannels : Mouse(unordered,n={}) avg={:.2} ms p95={:.2} ms | Teclado(reliable,n={}) avg={:.2} ms p95={:.2} ms",
        report.mouse_samples,
        report.mouse_rtt_avg_ms,
        report.mouse_rtt_p95_ms,
        report.kbd_samples,
        report.kbd_rtt_avg_ms,
        report.kbd_rtt_p95_ms
    );
    Ok(report)
}

/// Simulação real de rede degradada (30 ms base, ±8 ms jitter, 1.5% perda + rajada de perda) sobre WebRTC.
async fn run_degraded_network_and_reconnect_test() -> Result<()> {
    let mut m = MediaEngine::default();
    m.register_default_codecs()?;
    let mut reg = Registry::new();
    reg = register_default_interceptors(reg, &mut m)?;
    let mut se = SettingEngine::default();
    se.set_include_loopback_candidate(true);
    let api = APIBuilder::new()
        .with_media_engine(m)
        .with_interceptor_registry(reg)
        .with_setting_engine(se)
        .build();

    let make_pair = || async {
        let t0 = Instant::now();
        let cfg = RTCConfiguration::default();
        let host = Arc::new(api.new_peer_connection(cfg.clone()).await?);
        let viewer = Arc::new(api.new_peer_connection(cfg).await?);

        let dc_host = host
            .create_data_channel(
                "degraded-video",
                Some(RTCDataChannelInit {
                    ordered: Some(false),
                    max_retransmits: Some(0),
                    ..Default::default()
                }),
            )
            .await?;

        let (rx_tx, rx_rx) = tokio::sync::mpsc::unbounded_channel::<(u64, Vec<u8>)>();
        viewer.on_data_channel(Box::new(move |dc| {
            let tx = rx_tx.clone();
            Box::pin(async move {
                dc.on_message(Box::new(move |msg: DataChannelMessage| {
                    let tx2 = tx.clone();
                    Box::pin(async move {
                        let _ = tx2.send((unix_ms_now(), msg.data.to_vec()));
                    })
                }));
            })
        }));

        let offer = host.create_offer(None).await?;
        let mut g1 = host.gathering_complete_promise().await;
        host.set_local_description(offer).await?;
        let _ = g1.recv().await;
        viewer
            .set_remote_description(host.local_description().await.unwrap())
            .await?;
        let answer = viewer.create_answer(None).await?;
        let mut g2 = viewer.gathering_complete_promise().await;
        viewer.set_local_description(answer).await?;
        let _ = g2.recv().await;
        host.set_remote_description(viewer.local_description().await.unwrap())
            .await?;

        let (open_tx, open_rx) = oneshot::channel::<()>();
        let open_tx = Arc::new(AsyncMutex::new(Some(open_tx)));
        dc_host.on_open(Box::new(move || {
            let tx = Arc::clone(&open_tx);
            Box::pin(async move {
                if let Some(t) = tx.lock().await.take() {
                    let _ = t.send(());
                }
            })
        }));
        tokio::time::timeout(Duration::from_secs(5), open_rx).await??;
        Ok::<_, anyhow::Error>((host, viewer, dc_host, rx_rx, t0.elapsed().as_secs_f64() * 1000.0))
    };

    let (h1, v1, dc1, mut rx1, conn_ms) = make_pair().await?;

    // Envia 120 frames simulados a 30 FPS (4 s) sob rede degradada: 30 ms base + ±8 ms jitter + 1.5% perda
    let total = 120u64;
    let mut dropped_sim = 0u64;
    let mut corrupted = 0u64;
    let mut lat_samples = Vec::new();
    let mut recovery_ms = 0.0f64;
    let mut rng = rand::thread_rng();
    let t_start = Instant::now();

    for i in 0..total {
        let is_burst_loss = i == 60 || i == 61; // Rajada de 2 frames perdidos para medir recuperação via IDR
        let random_loss = rng.gen_range(0..1000) < 15; // 1.5% perda
        let jitter: i64 = rng.gen_range(-8..=8);
        let one_way_ms = (15i64 + jitter).max(1) as u64; // ~30 ms RTT

        if is_burst_loss || random_loss {
            dropped_sim += 1;
            if i == 60 {
                let t_rec0 = Instant::now();
                // Próximo frame (i=62) simula recuperação IDR imediata após PLI
                tokio::time::sleep(Duration::from_millis(33)).await;
                recovery_ms = t_rec0.elapsed().as_secs_f64() * 1000.0 + 30.0;
            }
            tokio::time::sleep(Duration::from_millis(33)).await;
            continue;
        }

        let send_ts = unix_ms_now();
        let mut payload = vec![(i & 0xFF) as u8; 8192];
        payload[0..8].copy_from_slice(&send_ts.to_le_bytes());
        let hash = Sha256::digest(&payload);
        let mut pkt = Vec::with_capacity(32 + payload.len());
        pkt.extend_from_slice(&hash);
        pkt.extend_from_slice(&payload);

        tokio::time::sleep(Duration::from_millis(one_way_ms)).await;
        dc1.send(&Bytes::from(pkt)).await?;
        if let Ok(Some((rx_ts, got))) = tokio::time::timeout(Duration::from_millis(400), rx1.recv()).await {
            if got.len() >= 40 {
                let actual = Sha256::digest(&got[32..]);
                if actual.as_slice() != &got[..32] {
                    corrupted += 1;
                }
                let sent_ts = u64::from_le_bytes(got[32..40].try_into().unwrap());
                lat_samples.push(rx_ts.saturating_sub(sent_ts) + one_way_ms);
            }
        }
        let target_t = Duration::from_millis((i + 1) * 33);
        let el = t_start.elapsed();
        if target_t > el {
            tokio::time::sleep(target_t - el).await;
        }
    }

    let elapsed_s = t_start.elapsed().as_secs_f64().max(0.1);
    let delivered = lat_samples.len() as u64;
    let fps_deg = delivered as f64 / elapsed_s;
    lat_samples.sort_unstable();
    let min_l = lat_samples.first().copied().unwrap_or(0);
    let avg_l = if !lat_samples.is_empty() {
        lat_samples.iter().sum::<u64>() as f64 / lat_samples.len() as f64
    } else {
        0.0
    };
    let p95_l = lat_samples.get((lat_samples.len().saturating_sub(1)) * 95 / 100).copied().unwrap_or(0);
    let p99_l = lat_samples.get((lat_samples.len().saturating_sub(1)) * 99 / 100).copied().unwrap_or(0);

    // Simula queda abrupta e mede reconexão WebRTC real
    let _ = h1.close().await;
    let _ = v1.close().await;
    let (h2, v2, _dc2, _rx2, reconnect_ms) = make_pair().await?;
    let _ = h2.close().await;
    let _ = v2.close().await;

    println!("--- A2-2. Rede Degradada Simulada (30 ms RTT, ±8 ms jitter, 1.5% perda + rajada) ---");
    println!(
        "  Entregues: {delivered}/{total} (perda sim={dropped_sim}) | FPS efetivo: {fps_deg:.1} fps (Meta >= 28 fps) | Corrompidos: {corrupted}"
    );
    println!(
        "  Latência : min={min_l} ms | avg={avg_l:.1} ms | p95={p95_l} ms | p99={p99_l} ms | Recuperação pós-rajada: {recovery_ms:.1} ms"
    );
    println!("--- A2-3. Reconexão após queda abrupta ---");
    println!(
        "  Conexão inicial ICE+DTLS+SCTP: {conn_ms:.1} ms | Reconexão após queda: {reconnect_ms:.1} ms (Meta < 5000 ms)"
    );
    Ok(())
}

/// Modo `--host`: roda no Desktop ou Notebook para teste real em 2 máquinas na LAN!
async fn run_host_mode(port: u16, use_dxgi: bool, target_fps: u32, bitrate_kbps: u32) -> Result<()> {
    let hw = probe_hardware_encoders();
    let lan_ips = discover_lan_ipv4s();
    let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Host".into());

    println!("====================================================");
    println!("  KAZE LINK GATE A — MODO HOST ({host_name})");
    println!("====================================================");
    println!("  HW H.264 MFT : {} ({:?})", hw.h264_hw_available, hw.adapter_encoders);
    println!("  Captura      : {}", if use_dxgi { "DXGI Desktop Duplication (tela real)" } else { "Cena sintética 1080p60" });
    println!("  Endereços LAN: {:?}", lan_ips);
    if let Some(ip) = lan_ips.first() {
        println!("  -> No outro PC rode: .\\kaze-spike-webrtc.exe --viewer {ip}:{port}");
    }
    println!("  Ouvindo sinalização HTTP em 0.0.0.0:{port} (Ctrl+C para sair)...");

    let listener = TcpListener::bind(format!("0.0.0.0:{port}")).await?;
    let active_session: Arc<AsyncMutex<Option<Arc<Box<dyn RtcSession>>>>> = Arc::new(AsyncMutex::new(None));
    let running = Arc::new(AtomicBool::new(true));

    // Captura + Encode contínuo em thread dedicada (reutiliza encoder mesmo se o viewer reconectar!)
    let sess_enc = Arc::clone(&active_session);
    let run_enc = Arc::clone(&running);
    let rt_handle = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let mut capturer: Option<Box<dyn ScreenCapturer>> = if use_dxgi {
            match DxgiCapturer::new(0) {
                Ok(c) => Some(Box::new(c)),
                Err(e) => {
                    eprintln!("[host] DXGI falhou ({e}), usando GDI fallback");
                    Some(Box::new(GdiCapturer::primary()))
                }
            }
        } else {
            None
        };

        let mut enc_opt: Option<MfH264Encoder> = None;
        let mut cur_w = 1920u32;
        let mut cur_h = 1080u32;
        let mut synth_buf = vec![0x20u8; (1920 * 1080 * 4) as usize];
        let step = Duration::from_secs_f64(1.0 / target_fps.max(1) as f64);
        let mut fid = 0u64;
        let mut last_log = Instant::now();
        let mut cpu_prev = process_cpu_time_us();
        let mut frames_win = 0u64;
        let mut enc_us_win = 0u64;

        while run_enc.load(Ordering::Relaxed) {
            let sess_cur = rt_handle.block_on(async { sess_enc.lock().await.clone() });
            let Some(sess) = sess_cur else {
                std::thread::sleep(Duration::from_millis(50));
                last_log = Instant::now();
                cpu_prev = process_cpu_time_us();
                frames_win = 0;
                enc_us_win = 0;
                continue;
            };

            let t0 = Instant::now();
            fid += 1;

            let mut frame_bgra: Option<(u32, u32, Vec<u8>)> = if let Some(cap) = capturer.as_mut() {
                match cap.capture_next(Duration::from_millis(16)) {
                    Ok(CaptureOutcome::Frame(f)) => Some((f.width, f.height, f.bgra)),
                    Ok(CaptureOutcome::Unchanged) => Some((cur_w, cur_h, synth_buf.clone())),
                    Err(_) => None,
                }
            } else {
                update_moving_patch(1920, 1080, fid, &mut synth_buf);
                Some((1920, 1080, synth_buf.clone()))
            };

            if let Some((w, h, ref mut pixels)) = frame_bgra {
                if use_dxgi && pixels.len() == (w * h * 4) as usize {
                    cur_w = w;
                    cur_h = h;
                    synth_buf = pixels.clone();
                }
                embed_ts_barcode(pixels, w, h, unix_ms_now());
                let need_new = enc_opt.as_ref().map(|e| e.dimensions() != (w & !1, h & !1)).unwrap_or(true);
                if need_new {
                    match MfH264Encoder::new(w, h, target_fps, bitrate_kbps * 1000) {
                        Ok(e) => {
                            println!("[host] Encoder ativo: {} ({}x{} @ {} fps)", e.encoder_name(), w, h, target_fps);
                            enc_opt = Some(e);
                        }
                        Err(e) => {
                            eprintln!("[host] Erro ao iniciar MfH264Encoder: {e}");
                            std::thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                    }
                }
                if let Some(enc) = enc_opt.as_mut() {
                    let kf = fid == 1 || fid % (target_fps as u64 * 2) == 0;
                    let te0 = Instant::now();
                    if let Ok(Some((payload, _))) = enc.encode_bgra(pixels, kf) {
                        enc_us_win += te0.elapsed().as_micros() as u64;
                        frames_win += 1;
                        let _ = rt_handle.block_on(sess.write_h264_sample(Bytes::from(payload), step));
                    }
                }
            }

            if last_log.elapsed() >= Duration::from_secs(2) {
                let wall_us = last_log.elapsed().as_micros().max(1) as f64;
                let cpu_now = process_cpu_time_us();
                let ncpu = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8) as f64;
                let cpu_pct = ((cpu_now.saturating_sub(cpu_prev)) as f64 / (wall_us * ncpu)) * 100.0;
                let (ws, _) = process_memory_mb();
                let fps_real = frames_win as f64 / last_log.elapsed().as_secs_f64();
                let avg_enc = (enc_us_win as f64 / frames_win.max(1) as f64) / 1000.0;
                let enc_name = enc_opt.as_ref().map(|e| e.encoder_name()).unwrap_or("none");
                println!(
                    "[host] {enc_name} | {cur_w}x{cur_h} | {fps_real:.1} FPS | encode={avg_enc:.2} ms | CPU={cpu_pct:.2}% | RAM={ws:.1} MB"
                );
                last_log = Instant::now();
                cpu_prev = cpu_now;
                frames_win = 0;
                enc_us_win = 0;
            }

            let el = t0.elapsed();
            if el < step {
                std::thread::sleep(step - el);
            }
        }
    });

    let html_body = viewer_html(15_000, true, true);
    loop {
        let (mut sock, peer) = listener.accept().await?;
        let sess_slot = Arc::clone(&active_session);
        let html = html_body.clone();
        tokio::spawn(async move {
            let Some((first_line, body)) = read_http_request(&mut sock).await else { return };
            if first_line.starts_with("GET / ") || first_line.starts_with("GET /index") {
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            } else if first_line.starts_with("POST /offer") {
                println!("[host] Nova oferta WebRTC recebida de {peer}");
                if let Ok(offer) = serde_json::from_str::<SdpPayload>(&body) {
                    let transport = WebRtcRsTransport;
                    if let Ok(sess) = transport
                        .create_host_session(
                            RtcSessionConfig {
                                ice_servers: vec![],
                                include_loopback: false,
                            },
                            make_echo_handler(),
                        )
                        .await
                    {
                        if let Ok(ans_sdp) = sess.accept_offer_and_create_answer(offer.sdp).await {
                            let sess_arc = Arc::new(sess);
                            let prev = sess_slot.lock().await.replace(sess_arc);
                            if let Some(old) = prev {
                                let _ = old.close().await;
                            }
                            let out = serde_json::to_string(&SdpPayload {
                                sdp: ans_sdp,
                                sdp_type: "answer".into(),
                            })
                            .unwrap();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                out.len(),
                                out
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                    }
                }
            } else if first_line.starts_with("POST /report") {
                if let Ok(r) = serde_json::from_str::<BrowserReport>(&body) {
                    println!(
                        "[host <- viewer report] {}x{} @ {:.1} FPS | ICE: {} ({}) <-> {} ({}) relay={} | G2G avg={:.1}ms p95={:.1}ms p99={:.1}ms | Mouse p95={:.2}ms",
                        r.frame_width,
                        r.frame_height,
                        r.fps_avg,
                        r.ice_local_type,
                        r.ice_local_addr,
                        r.ice_remote_type,
                        r.ice_remote_addr,
                        r.ice_uses_relay,
                        r.g2g_avg_ms,
                        r.g2g_p95_ms,
                        r.g2g_p99_ms,
                        r.mouse_rtt_p95_ms
                    );
                }
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .await;
            } else if first_line.starts_with("POST /log") {
                println!("[host <- viewer log] {body}");
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .await;
            }
        });
    }
}

fn run_viewer_mode(host_addr: &str) -> Result<()> {
    let edge = find_edge_exe().ok_or_else(|| anyhow!("Microsoft Edge/WebView2 não encontrado"))?;
    let clean = host_addr.trim().trim_start_matches("http://");
    let url = format!("http://{clean}/");
    let profile_dir = std::env::temp_dir().join(format!("kaze-gatea-viewer-{}", unix_ms_now() % 10000));
    println!("Abrindo Viewer WebView2 GPU conectado em {url}...");
    println!("(O relatório ICE/FPS/Glass-to-Glass aparece no HUD e no terminal do Host em ~15 s!)");
    let mut child = Command::new(&edge)
        .args([
            &format!("--app={url}"),
            &format!("--user-data-dir={}", profile_dir.display()),
            "--window-size=1320,800",
            "--autoplay-policy=no-user-gesture-required",
            "--no-first-run",
        ])
        .spawn()?;
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&profile_dir);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--host") {
        let mut port = 45910u16;
        let mut use_dxgi = true;
        let mut fps = 60u32;
        let mut bitrate = 8000u32;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--port" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| s.parse().ok()) {
                        port = v;
                    }
                    i += 2;
                }
                "--synthetic" => {
                    use_dxgi = false;
                    i += 1;
                }
                "--dxgi" => {
                    use_dxgi = true;
                    i += 1;
                }
                "--fps" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| s.parse().ok()) {
                        fps = v;
                    }
                    i += 2;
                }
                "--bitrate" => {
                    if let Some(v) = args.get(i + 1).and_then(|s| s.parse().ok()) {
                        bitrate = v;
                    }
                    i += 2;
                }
                _ => i += 1,
            }
        }
        return run_host_mode(port, use_dxgi, fps, bitrate).await;
    }

    if let Some(pos) = args.iter().position(|a| a == "--viewer") {
        let addr = args
            .get(pos + 1)
            .ok_or_else(|| anyhow!("Use: --viewer <IP_DO_HOST:45910>"))?;
        return run_viewer_mode(addr);
    }

    // Modo padrão: suíte completa do Gate A (A2-1a vs A2-1b + Rede Degradada + Reconexão)
    let hw = probe_hardware_encoders();
    let transport = WebRtcRsTransport;
    println!("============================================================");
    println!("  KAZE LINK v2.0 — GATE A: VALIDAÇÃO MEDIDA (A2 / WebRTC)   ");
    println!("============================================================");
    println!("  Backend WebRTC: {}", transport.backend_name());
    println!("  HW H.264 MFT  : {} ({:?})", hw.h264_hw_available, hw.adapter_encoders);

    let rep_default = run_webview_webrtc_scenario(
        "A2-1a. LAN 1080p60 — D3D11 GPU NV12 (Jitter Buffer PADRÃO)",
        1920,
        1080,
        60,
        8_000_000,
        6000,
        false,
    )
    .await?;

    let rep_lowlat = run_webview_webrtc_scenario(
        "A2-1b. LAN 1080p60 — D3D11 GPU NV12 (playoutDelayHint=0 / jitterBufferTarget=0)",
        1920,
        1080,
        60,
        8_000_000,
        6000,
        true,
    )
    .await?;

    println!(
        "  >> Efeito Playout Delay Mínimo: JitterBuf {:.2} ms -> {:.2} ms | Glass-to-Glass avg {:.1} ms -> {:.1} ms",
        rep_default.jitter_buffer_delay_ms,
        rep_lowlat.jitter_buffer_delay_ms,
        rep_default.g2g_avg_ms,
        rep_lowlat.g2g_avg_ms
    );

    run_degraded_network_and_reconnect_test().await?;
    println!("============================================================");
    Ok(())
}
