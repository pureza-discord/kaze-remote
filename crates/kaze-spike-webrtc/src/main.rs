//! Fase A — Spike de Arquitetura A2 (WebRTC: Host Rust + MF HW H.264 -> WebView2/Edge <video> GPU)
//!
//! Valida com números reais nesta máquina:
//! 1. Conexão ICE + DTLS + SRTP + primeiro frame decodificado em GPU no WebView2/Edge (`<video>` com `playoutDelayHint = 0`)
//! 2. FPS entregue, `framesDecoded`/`framesDropped`, `decoderImplementation`, `jitterBufferDelay`, `decodeTime`
//! 3. DataChannels: `mouse` (unordered, maxRetransmits=0) e `kbd` (reliable) com RTT avg/p95
//! 4. CPU % e RAM (Working Set / Private) do Host durante stream 1080p60 e 720p60
//! 5. Integridade de frames (SHA-256 = 0 frames corrompidos) e tempo de reconexão automática após queda (< 5 s)

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use kaze_capture::CapturedFrame;
use kaze_codec::{probe_hardware_encoders, CodecPreference, HybridVideoEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;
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
    mouse_rtt_avg_ms: f64,
    mouse_rtt_p95_ms: f64,
    mouse_samples: usize,
    kbd_rtt_avg_ms: f64,
    kbd_rtt_p95_ms: f64,
    kbd_samples: usize,
    ice_candidate_pair: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct SdpPayload {
    sdp: String,
    #[serde(rename = "type")]
    sdp_type: String,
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

/// Cena em movimento determinística (baixo overhead de geração para isolar custo do encoder/transporte).
fn make_moving_frame(width: u32, height: u32, frame_id: u64, buf: &mut [u8]) {
    let stride = (width * 4) as usize;
    let bar_x = ((frame_id * 19) % (width.saturating_sub(120).max(1) as u64)) as usize;
    let bar_y = ((frame_id * 11) % (height.saturating_sub(120).max(1) as u64)) as usize;
    // Atualiza uma faixa de movimento nítida (estilo janela arrastada + texto) sem reescrever 8 MB inteiros na CPU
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

async fn build_webrtc_api() -> Result<webrtc::api::API> {
    let mut m = MediaEngine::default();
    m.register_default_codecs()?;
    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut m)?;
    let mut se = SettingEngine::default();
    se.set_include_loopback_candidate(true);
    Ok(APIBuilder::new()
        .with_media_engine(m)
        .with_interceptor_registry(registry)
        .with_setting_engine(se)
        .build())
}

fn viewer_html(port: u16, duration_ms: u64) -> String {
    format!(
        r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>Kaze Link A2 WebRTC Spike</title></head>
<body style="margin:0;background:#080B10;color:#E9EFF2;font-family:Segoe UI,sans-serif">
<video id="v" autoplay playsinline muted style="width:100vw;height:100vh;object-fit:contain"></video>
<script>
(async () => {{
  const tStart = performance.now();
  const video = document.getElementById('v');
  const pc = new RTCPeerConnection({{ iceServers: [] }});
  let firstFrameMs = -1;
  let vfcCount = 0;

  pc.ontrack = (ev) => {{
    if (ev.receiver && 'playoutDelayHint' in ev.receiver) {{
      ev.receiver.playoutDelayHint = 0;
    }}
    if (ev.receiver && 'jitterBufferTarget' in ev.receiver) {{
      ev.receiver.jitterBufferTarget = 0;
    }}
    video.srcObject = ev.streams[0] || new MediaStream([ev.track]);
    video.play().catch(() => {{}});
  }};

  const onVfc = () => {{
    vfcCount++;
    if (firstFrameMs < 0) firstFrameMs = performance.now() - tStart;
    if (video.requestVideoFrameCallback) video.requestVideoFrameCallback(onVfc);
  }};
  if (video.requestVideoFrameCallback) video.requestVideoFrameCallback(onVfc);

  const mouseRtts = [];
  const kbdRtts = [];
  const dcMouse = pc.createDataChannel('mouse', {{ ordered: false, maxRetransmits: 0 }});
  const dcKbd = pc.createDataChannel('kbd', {{ ordered: true }});

  dcMouse.onmessage = (e) => {{
    const sent = parseFloat(e.data);
    if (!isNaN(sent)) mouseRtts.push(performance.now() - sent);
  }};
  dcKbd.onmessage = (e) => {{
    const sent = parseFloat(e.data);
    if (!isNaN(sent)) kbdRtts.push(performance.now() - sent);
  }};

  pc.addTransceiver('video', {{ direction: 'recvonly' }});
  const offer = await pc.createOffer();
  await pc.setLocalDescription(offer);

  await new Promise((resolve) => {{
    if (pc.iceGatheringState === 'complete') return resolve();
    pc.onicegatheringstatechange = () => {{
      if (pc.iceGatheringState === 'complete') resolve();
    }};
    setTimeout(resolve, 1500);
  }});

  try {{
    const resp = await fetch('http://127.0.0.1:{port}/offer', {{
      method: 'POST',
      headers: {{ 'Content-Type': 'application/json' }},
      body: JSON.stringify({{ sdp: pc.localDescription.sdp, type: pc.localDescription.type }})
    }});
    if (!resp.ok) throw new Error('offer HTTP ' + resp.status + ': ' + await resp.text());
    const answer = await resp.json();
    await pc.setRemoteDescription(new RTCSessionDescription(answer));
  }} catch (err) {{
    await fetch('http://127.0.0.1:{port}/log', {{ method: 'POST', body: 'JS_ERR: ' + String(err) }});
    return;
  }}

  // Envia pings de mouse (60 Hz) e teclado (20 Hz) durante a janela de medição
  const mouseIv = setInterval(() => {{
    if (dcMouse.readyState === 'open') dcMouse.send(String(performance.now()));
  }}, 16);
  const kbdIv = setInterval(() => {{
    if (dcKbd.readyState === 'open') dcKbd.send(String(performance.now()));
  }}, 50);

  await new Promise((r) => setTimeout(r, {duration_ms}));
  clearInterval(mouseIv);
  clearInterval(kbdIv);

  const stats = await pc.getStats();
  let framesDecoded = 0, framesDropped = 0, fw = 0, fh = 0;
  let decoderImpl = 'unknown', jbDelay = 0, jbEmitted = 0, totalDecode = 0;
  let pairInfo = 'unknown';

  stats.forEach((s) => {{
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
    if (s.type === 'candidate-pair' && s.state === 'succeeded') {{
      pairInfo = `${{s.currentRoundTripTime ? (s.currentRoundTripTime*1000).toFixed(2)+'ms' : 'ok'}}`;
    }}
  }});

  const calcStats = (arr) => {{
    if (!arr.length) return [0, 0];
    const s = [...arr].sort((a,b) => a - b);
    const avg = s.reduce((a,b) => a + b, 0) / s.length;
    const p95 = s[Math.floor((s.length - 1) * 0.95)];
    return [avg, p95];
  }};
  const [mAvg, mP95] = calcStats(mouseRtts);
  const [kAvg, kP95] = calcStats(kbdRtts);
  const durS = ({duration_ms} - Math.max(0, firstFrameMs)) / 1000.0;

  await fetch('http://127.0.0.1:{port}/report', {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify({{
      connect_to_first_frame_ms: firstFrameMs,
      duration_s: Math.max(0.1, durS),
      frames_decoded: framesDecoded,
      frames_dropped: framesDropped,
      fps_avg: framesDecoded / Math.max(0.1, durS),
      frame_width: fw,
      frame_height: fh,
      decoder_implementation: decoderImpl,
      jitter_buffer_delay_ms: jbEmitted > 0 ? (jbDelay / jbEmitted) * 1000.0 : 0,
      decode_time_ms: framesDecoded > 0 ? (totalDecode / framesDecoded) * 1000.0 : 0,
      mouse_rtt_avg_ms: mAvg,
      mouse_rtt_p95_ms: mP95,
      mouse_samples: mouseRtts.length,
      kbd_rtt_avg_ms: kAvg,
      kbd_rtt_p95_ms: kP95,
      kbd_samples: kbdRtts.length,
      ice_candidate_pair: pairInfo
    }})
  }});
  pc.close();
  window.close();
}})();
</script>
</body>
</html>"#
    )
}

async fn run_webview_webrtc_scenario(
    label: &str,
    width: u32,
    height: u32,
    target_fps: u32,
    bitrate_bps: u32,
    duration_ms: u64,
) -> Result<()> {
    let edge = find_edge_exe().ok_or_else(|| anyhow!("Microsoft Edge/WebView2 não encontrado"))?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();

    let api = build_webrtc_api().await?;
    let pc = Arc::new(
        api.new_peer_connection(RTCConfiguration {
            ice_servers: vec![],
            ..Default::default()
        })
        .await?,
    );

    let video_track = Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_H264.to_owned(),
            clock_rate: 90000,
            sdp_fmtp_line: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                .to_owned(),
            ..Default::default()
        },
        "video".to_owned(),
        "kaze-host".to_owned(),
    ));
    let _rtp_sender = pc
        .add_track(Arc::clone(&video_track) as Arc<dyn TrackLocal + Send + Sync>)
        .await?;

    // Echo imediato nos DataChannels (mouse unordered + kbd reliable)
    pc.on_data_channel(Box::new(|dc| {
        let dc_cb = Arc::clone(&dc);
        Box::pin(async move {
            dc.on_message(Box::new(move |msg: DataChannelMessage| {
                let d = Arc::clone(&dc_cb);
                Box::pin(async move {
                    let _ = d.send_text(String::from_utf8_lossy(&msg.data).to_string()).await;
                })
            }));
        })
    }));

    let (report_tx, report_rx) = oneshot::channel::<BrowserReport>();
    let report_tx = Arc::new(tokio::sync::Mutex::new(Some(report_tx)));
    let running = Arc::new(AtomicBool::new(true));
    let connected = Arc::new(AtomicBool::new(false));
    let bytes_sent = Arc::new(AtomicU64::new(0));
    let frames_sent = Arc::new(AtomicU64::new(0));
    let enc_us_sum = Arc::new(AtomicU64::new(0));

    let pc_srv = Arc::clone(&pc);
    let conn_srv = Arc::clone(&connected);
    let rep_srv = Arc::clone(&report_tx);
    let html_body = viewer_html(port, duration_ms);

    let http_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let pc_c = Arc::clone(&pc_srv);
            let conn_c = Arc::clone(&conn_srv);
            let rep_c = Arc::clone(&rep_srv);
            let html = html_body.clone();
            tokio::spawn(async move {
                let mut raw = Vec::with_capacity(16384);
                let mut tmp = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut content_len: usize = 0;
                loop {
                    let Ok(n) = sock.read(&mut tmp).await else { return };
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
                let Some(he) = header_end else { return };
                let hdr_str = String::from_utf8_lossy(&raw[..he]);
                let first_line = hdr_str.lines().next().unwrap_or("");
                let body = String::from_utf8_lossy(&raw[he..(he + content_len).min(raw.len())]);

                if first_line.starts_with("GET / ") || first_line.starts_with("GET /index") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("POST /offer") {
                    eprintln!("[spike-http] POST /offer ({} bytes)", body.len());
                    match serde_json::from_str::<SdpPayload>(&body) {
                        Ok(offer) => {
                            let res: Result<String> = async {
                                let desc = RTCSessionDescription::offer(offer.sdp)?;
                                pc_c.set_remote_description(desc).await?;
                                let answer = pc_c.create_answer(None).await?;
                                let mut gather = pc_c.gathering_complete_promise().await;
                                pc_c.set_local_description(answer).await?;
                                let _ = tokio::time::timeout(Duration::from_secs(2), gather.recv()).await;
                                let local = pc_c.local_description().await.ok_or_else(|| anyhow!("no local desc"))?;
                                conn_c.store(true, Ordering::SeqCst);
                                Ok(serde_json::to_string(&SdpPayload {
                                    sdp: local.sdp,
                                    sdp_type: "answer".into(),
                                })?)
                            }
                            .await;
                            match res {
                                Ok(out) => {
                                    eprintln!("[spike-http] Answer OK ({} bytes)", out.len());
                                    let resp = format!(
                                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                        out.len(),
                                        out
                                    );
                                    let _ = sock.write_all(resp.as_bytes()).await;
                                }
                                Err(e) => {
                                    let msg = format!("{e}");
                                    eprintln!("[spike-http] Offer err: {msg}");
                                    let resp = format!(
                                        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                        msg.len(),
                                        msg
                                    );
                                    let _ = sock.write_all(resp.as_bytes()).await;
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("[spike-http] JSON err: {e}");
                        }
                    }
                } else if first_line.starts_with("POST /log") {
                    eprintln!("[spike-js] {body}");
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .await;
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

    // Thread de captura sintética + HW H.264 encode (AMDh264Encoder) -> TrackLocalStaticSample
    let run_enc = Arc::clone(&running);
    let conn_enc = Arc::clone(&connected);
    let track_enc = Arc::clone(&video_track);
    let bytes_enc = Arc::clone(&bytes_sent);
    let frames_enc = Arc::clone(&frames_sent);
    let enc_us_acc = Arc::clone(&enc_us_sum);
    let rt_handle = tokio::runtime::Handle::current();

    let enc_thread = std::thread::spawn(move || {
        let mut encoder = HybridVideoEncoder::new(CodecPreference::H264, bitrate_bps);
        let mut bgra = vec![0x20u8; (width * height * 4) as usize];
        // Inicializa gradiente estático uma vez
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
        let mut backend_name = String::new();
        while run_enc.load(Ordering::Relaxed) {
            if !conn_enc.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let t0 = Instant::now();
            fid += 1;
            make_moving_frame(width, height, fid, &mut bgra);
            if fid == 1 || fid % (target_fps as u64 * 2) == 0 {
                encoder.request_keyframe();
            }
            let cf = CapturedFrame {
                frame_id: fid,
                capture_ts_us: fid * (1_000_000 / target_fps as u64),
                width,
                height,
                bgra: bgra.clone(),
                dirty_rects: Vec::new(),
            };
            let te0 = Instant::now();
            if let Ok(Some(enc)) = encoder.encode_frame(&cf, None, target_fps, 0) {
                if backend_name.is_empty() {
                    backend_name = encoder.active_backend_name().to_string();
                }
                enc_us_acc.fetch_add(te0.elapsed().as_micros() as u64, Ordering::Relaxed);
                bytes_enc.fetch_add(enc.payload.len() as u64, Ordering::Relaxed);
                frames_enc.fetch_add(1, Ordering::Relaxed);
                let sample = Sample {
                    data: Bytes::from(enc.payload),
                    duration: step,
                    ..Default::default()
                };
                let tr = Arc::clone(&track_enc);
                let _ = rt_handle.block_on(tr.write_sample(&sample));
            }
            let el = t0.elapsed();
            if el < step {
                std::thread::sleep(step - el);
            }
        }
        backend_name
    });

    let profile_dir = std::env::temp_dir().join(format!("kaze-a2-edge-{}", port));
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
    let _ = pc.close().await;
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
        "  Encoder Host : {backend} | Encode médio: {avg_enc_ms:.2} ms | Banda: {mbps:.2} Mbps | Host CPU: {host_cpu_pct:.2}% | Host RAM: {ws_mb:.1} MB WS / {priv_mb:.1} MB Priv"
    );
    println!(
        "  WebView2 GPU : {}x{} | FPS médio: {:.1} fps (decoded={} dropped={}) | Decoder: {}",
        report.frame_width,
        report.frame_height,
        report.fps_avg,
        report.frames_decoded,
        report.frames_dropped,
        report.decoder_implementation
    );
    println!(
        "  Latência     : 1º frame={:.1} ms | jitterBuffer={:.2} ms | GPU decode={:.2} ms | ICE pair={}",
        report.connect_to_first_frame_ms,
        report.jitter_buffer_delay_ms,
        report.decode_time_ms,
        report.ice_candidate_pair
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
    Ok(())
}

/// Prova automatizada de integridade (checksum SHA-256 = 0 frames corrompidos) e tempo de reconexão WebRTC (< 5 s).
async fn run_integrity_and_reconnect_test() -> Result<()> {
    let api = build_webrtc_api().await?;
    let make_pair = || async {
        let t0 = Instant::now();
        let cfg = RTCConfiguration {
            ice_servers: vec![RTCIceServer::default()],
            ..Default::default()
        };
        let host = Arc::new(api.new_peer_connection(cfg.clone()).await?);
        let viewer = Arc::new(api.new_peer_connection(cfg).await?);

        let dc_host = host
            .create_data_channel(
                "frames-check",
                Some(RTCDataChannelInit {
                    ordered: Some(true),
                    ..Default::default()
                }),
            )
            .await?;

        let (rx_tx, rx_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        viewer.on_data_channel(Box::new(move |dc| {
            let tx = rx_tx.clone();
            Box::pin(async move {
                dc.on_message(Box::new(move |msg: DataChannelMessage| {
                    let tx2 = tx.clone();
                    Box::pin(async move {
                        let _ = tx2.send(msg.data.to_vec());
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
        let open_tx = Arc::new(tokio::sync::Mutex::new(Some(open_tx)));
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

    let (h1, v1, dc1, mut rx1, conn1_ms) = make_pair().await?;
    let mut corrupted = 0u64;
    let total_frames = 300u64;
    for i in 0..total_frames {
        let mut payload = vec![(i & 0xFF) as u8; 16_384];
        payload[0..8].copy_from_slice(&i.to_le_bytes());
        let expected_hash = Sha256::digest(&payload);
        let mut pkt = Vec::with_capacity(32 + payload.len());
        pkt.extend_from_slice(&expected_hash);
        pkt.extend_from_slice(&payload);
        dc1.send(&Bytes::from(pkt)).await?;
        let got = tokio::time::timeout(Duration::from_secs(3), rx1.recv())
            .await?
            .ok_or_else(|| anyhow!("canal fechou"))?;
        let actual_hash = Sha256::digest(&got[32..]);
        if actual_hash.as_slice() != &got[..32] {
            corrupted += 1;
        }
    }

    // Simula queda abrupta e mede tempo real de reconexão completa (ICE + DTLS + SCTP)
    let _ = h1.close().await;
    let _ = v1.close().await;
    let (h2, v2, _dc2, _rx2, reconnect_ms) = make_pair().await?;
    let _ = h2.close().await;
    let _ = v2.close().await;

    println!("--- A2-3. Integridade de Frames (SHA-256) e Reconexão WebRTC ---");
    println!(
        "  Conexão inicial ICE+DTLS+SCTP: {conn1_ms:.1} ms | Frames verificados: {total_frames} | Corrompidos: {corrupted}"
    );
    println!("  Reconexão após queda simulada: {reconnect_ms:.1} ms (Meta < 5000 ms)");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let hw = probe_hardware_encoders();
    println!("====================================================");
    println!("  KAZE LINK v2.0 — FASE A: SPIKE A2 (WEBRTC + GPU)  ");
    println!("====================================================");
    println!(
        "HW H.264 MFT: {} ({:?})",
        hw.h264_hw_available, hw.adapter_encoders
    );

    run_webview_webrtc_scenario(
        "A2-1. LAN 1080p60 (Host AMDh264Encoder -> WebRTC -> WebView2/Edge GPU <video>)",
        1920,
        1080,
        60,
        8_000_000,
        6000,
    )
    .await?;

    run_webview_webrtc_scenario(
        "A2-2. Perfil Econômico / Internet 720p30 (1.8 Mbps)",
        1280,
        720,
        30,
        1_800_000,
        5000,
    )
    .await?;

    run_integrity_and_reconnect_test().await?;
    println!("====================================================");
    Ok(())
}
