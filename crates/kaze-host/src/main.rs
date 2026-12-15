#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Daemon/Host nativo do Kaze Link:
//! - Sem console visível em release; logs gravados em %APPDATA%\KazeLink\logs\kaze-host.log
//! - Captura DXGI multi-monitor com troca ao vivo
//! - H.264 Hardware (AMF / NVENC / QuickSync) por padrão + KazeTileLz4 4:4:4 para LAN
//! - STUN público + UDP hole punching bilateral no MESMO socket do QUIC
//! - Sinalização HTTPS (Cloudflare Workers) + status em tempo real + aprovação do dono

use std::net::{SocketAddr, UdpSocket as StdUdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use kaze_audio::probe_audio_devices;
use kaze_capture::{
    list_monitors, CaptureOutcome, DxgiCapturer, GdiCapturer, LatestFrameMailbox, ScreenCapturer,
    SyntheticCapturer,
};
use kaze_codec::{
    probe_hardware_encoders, AdaptiveController, CodecPreference, HybridVideoEncoder,
    NetworkTelemetry,
};
use kaze_crypto::{generate_access_code, DeviceIdentity};
use kaze_features::runtime_ipc::{
    append_log, check_firewall_rule_for_host, permanent_device_id, take_host_decision,
    write_host_status, ConnectedPeerInfo, HostStatusSnapshot, PendingPeerInfo,
};
use kaze_features::social::app_data_dir;
use kaze_input::{OwnerPriorityGuard, PriorityHookHandle, WindowsInputInjector};
use kaze_net::{
    create_quic_server_with_socket, decode_datagram, punch_udp_hole, recv_control_msg,
    run_lan_beacon_responder, send_control_msg, send_video_frame, InboundDatagram,
    VideoChunkReassembler, DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT,
};
use kaze_proto::{
    ControlMessage, ControlOwnerState, FpsTarget, InputAck, PermissionSet, PriorityMode,
    QualityPreset, PROTOCOL_VERSION,
};
use kaze_signaling::{
    discover_lan_ipv4s, discover_public_addr_and_nat, HttpHeartbeatReq, HttpRegisterReq,
    HttpSignalingClient, DEFAULT_SIGNALING_URL,
};
use tokio::sync::Mutex;

struct Args {
    bind: SocketAddr,
    signal_url: String,
    access_code: Option<String>,
    permanent_id: Option<String>,
    data_dir: PathBuf,
    fps: u32,
    max_height: Option<u32>,
    monitor_id: u32,
    codec_pref: CodecPreference,
    bitrate_kbps: u32,
    owner_hold_ms: u64,
    dry_run_input: bool,
    synthetic: bool,
    no_hook: bool,
    auto_approve: bool,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_args() -> Args {
    let mut args = Args {
        bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_QUIC_PORT)),
        signal_url: std::env::var("KAZE_SIGNALING_URL")
            .unwrap_or_else(|_| DEFAULT_SIGNALING_URL.to_string()),
        access_code: None,
        permanent_id: None,
        data_dir: app_data_dir(),
        fps: 60,
        max_height: Some(1080),
        monitor_id: 0,
        codec_pref: CodecPreference::Auto,
        bitrate_kbps: 6000,
        owner_hold_ms: 2000,
        dry_run_input: false,
        synthetic: false,
        no_hook: false,
        auto_approve: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--bind" => {
                if let Some(v) = it.next() {
                    if let Ok(a) = v.parse() {
                        args.bind = a;
                    }
                }
            }
            "--signal-url" | "--signal" => {
                if let Some(v) = it.next() {
                    if !v.trim().is_empty() {
                        args.signal_url = v.trim().to_string();
                    }
                }
            }
            "--code" => {
                if let Some(v) = it.next() {
                    if !v.trim().is_empty() {
                        args.access_code = Some(v.trim().to_uppercase());
                    }
                }
            }
            "--permanent-id" => {
                if let Some(v) = it.next() {
                    if !v.trim().is_empty() {
                        args.permanent_id = Some(v.trim().to_uppercase());
                    }
                }
            }
            "--data-dir" => {
                if let Some(v) = it.next() {
                    if !v.trim().is_empty() {
                        args.data_dir = PathBuf::from(v);
                    }
                }
            }
            "--fps" => {
                if let Some(v) = it.next() {
                    args.fps = v.parse().unwrap_or(60).clamp(1, 240);
                }
            }
            "--max-height" => {
                if let Some(v) = it.next() {
                    let h: u32 = v.parse().unwrap_or(1080);
                    args.max_height = if h == 0 { None } else { Some(h) };
                }
            }
            "--monitor" => {
                if let Some(v) = it.next() {
                    args.monitor_id = v.parse().unwrap_or(0);
                }
            }
            "--codec" => {
                if let Some(v) = it.next() {
                    args.codec_pref = match v.to_ascii_lowercase().as_str() {
                        "h264" => CodecPreference::H264,
                        "tile" | "lz4" => CodecPreference::TileLz4,
                        _ => CodecPreference::Auto,
                    };
                }
            }
            "--bitrate-kbps" => {
                if let Some(v) = it.next() {
                    args.bitrate_kbps = v.parse().unwrap_or(6000).clamp(400, 50_000);
                }
            }
            "--owner-hold-ms" => {
                if let Some(v) = it.next() {
                    args.owner_hold_ms = v.parse().unwrap_or(2000).clamp(500, 30_000);
                }
            }
            "--dry-run-input" => args.dry_run_input = true,
            "--synthetic" => args.synthetic = true,
            "--no-hook" => args.no_hook = true,
            "--auto-approve" => args.auto_approve = true,
            _ => {}
        }
    }
    args
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = parse_args();
    let _ = std::fs::create_dir_all(&args.data_dir);

    let identity = DeviceIdentity::load_or_create(&args.data_dir.join("identity.json"))
        .unwrap_or_else(|_| DeviceIdentity::generate());
    let fp = identity.fingerprint();
    let perm_id = args
        .permanent_id
        .clone()
        .unwrap_or_else(|| permanent_device_id(&fp));
    let access_code = args
        .access_code
        .clone()
        .unwrap_or_else(generate_access_code);
    let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Host".into());
    let hw = probe_hardware_encoders();
    let audio_inv = probe_audio_devices();
    let monitors = list_monitors();
    let quic_port = args.bind.port();

    append_log(
        "kaze-host",
        "INFO",
        &format!(
            "Iniciando Host | device={host_name} | perm_id={perm_id} | code={access_code} | bind={} | hw_h264={} ({:?}) | monitors={} | audio={}/{}",
            args.bind,
            hw.h264_hw_available,
            hw.adapter_encoders,
            monitors.len(),
            audio_inv.render_count,
            audio_inv.capture_count
        ),
    );

    // 1) Abre o UdpSocket único que servirá para STUN + UDP hole punching + QUIC
    let std_sock = match StdUdpSocket::bind(args.bind) {
        Ok(s) => s,
        Err(e) => {
            append_log("kaze-host", "ERROR", &format!("Falha bind UDP {}: {e}", args.bind));
            let err_snap = HostStatusSnapshot {
                state: "error".into(),
                pid: std::process::id(),
                access_code: access_code.clone(),
                permanent_id: perm_id.clone(),
                bind_port: quic_port,
                last_event: format!("Porta UDP {quic_port} ocupada ou bloqueada: {e}"),
                updated_at_unix: now_unix(),
                ..Default::default()
            };
            write_host_status(&args.data_dir, &err_snap);
            return Err(e.into());
        }
    };

    let lan_ips = discover_lan_ipv4s();
    let lan_addrs: Vec<String> = lan_ips
        .iter()
        .map(|ip| format!("{ip}:{quic_port}"))
        .collect();
    let nat = discover_public_addr_and_nat(&std_sock, Duration::from_millis(1200));
    let fw_ok = check_firewall_rule_for_host(quic_port);

    append_log(
        "kaze-host",
        "INFO",
        &format!(
            "Rede detectada | lan={:?} | public={:?} | nat={} | firewall_ok={}",
            lan_addrs, nat.public_addr, nat.nat_type, fw_ok
        ),
    );

    let punch_sock = std_sock.try_clone()?;
    let endpoint = create_quic_server_with_socket(std_sock)?;

    let status_arc = Arc::new(Mutex::new(HostStatusSnapshot {
        state: "waiting".into(),
        pid: std::process::id(),
        access_code: access_code.clone(),
        permanent_id: perm_id.clone(),
        bind_port: quic_port,
        lan_addrs: lan_addrs.clone(),
        public_addr: nat.public_addr.map(|a| a.to_string()),
        nat_type: nat.nat_type.clone(),
        signaling_url: args.signal_url.clone(),
        signaling_ok: false,
        signaling_latency_ms: None,
        signaling_error: None,
        firewall_rule_ok: fw_ok,
        pending_peer: None,
        connected_peer: None,
        last_event: "Aguardando conexão (LAN / P2P)".into(),
        updated_at_unix: now_unix(),
    }));
    {
        let snap = status_arc.lock().await.clone();
        write_host_status(&args.data_dir, &snap);
    }

    // 2) Beacon de descoberta LAN (UDP 45890)
    let fp_beacon = fp.clone();
    let name_beacon = host_name.clone();
    tokio::spawn(async move {
        let _ = run_lan_beacon_responder(name_beacon, fp_beacon, quic_port, DEFAULT_DISCOVERY_PORT)
            .await;
    });

    // 3) Registro HTTPS no Cloudflare Worker + Heartbeat + Poll de UDP Hole Punching bilateral
    if args.signal_url.starts_with("http://") || args.signal_url.starts_with("https://") {
        let sig_url = args.signal_url.clone();
        let reg_req = HttpRegisterReq {
            access_code: access_code.clone(),
            permanent_id: perm_id.clone(),
            fingerprint: fp.clone(),
            device_name: host_name.clone(),
            local_addrs: lan_addrs.clone(),
            public_addr: nat.public_addr.map(|a| a.to_string()),
            nat_type: nat.nat_type.clone(),
            ttl_secs: 600,
        };
        let status_sig = status_arc.clone();
        let data_dir_sig = args.data_dir.clone();
        let code_poll = access_code.clone();
        let pid_poll = perm_id.clone();

        tokio::spawn(async move {
            let cli = HttpSignalingClient::new(&sig_url);

            // Health + Registro inicial
            let health_res = tokio::task::spawn_blocking({
                let c = cli.clone();
                move || c.health()
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));

            let reg_res = tokio::task::spawn_blocking({
                let c = cli.clone();
                let r = reg_req.clone();
                move || c.register_host(&r)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));

            {
                let mut st = status_sig.lock().await;
                match (health_res, reg_res) {
                    (Ok(lat), Ok(())) => {
                        st.signaling_ok = true;
                        st.signaling_latency_ms = Some((lat * 10.0).round() / 10.0);
                        st.signaling_error = None;
                        st.last_event = format!("Online na sinalização ({:.0} ms) — aguardando conexão", lat);
                        append_log("kaze-host", "INFO", &format!("Registrado na sinalização {sig_url} ({lat:.1} ms)"));
                    }
                    (_, Err(e)) | (Err(e), _) => {
                        st.signaling_ok = false;
                        st.signaling_error = Some(e.clone());
                        st.last_event = format!("Sinalização indisponível ({e}) — modo LAN/IP direto ativo");
                        append_log("kaze-host", "WARN", &format!("Falha sinalização {sig_url}: {e}"));
                    }
                }
                st.updated_at_unix = now_unix();
                write_host_status(&data_dir_sig, &st);
            }

            let mut last_hb = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_millis(1200)).await;

                // Poll de pedidos de hole punching
                let punches = tokio::task::spawn_blocking({
                    let c = cli.clone();
                    let p = pid_poll.clone();
                    let cd = code_poll.clone();
                    move || c.poll_punches(&p, &cd)
                })
                .await
                .unwrap_or_else(|_| Ok(Vec::new()));

                if let Ok(list) = punches {
                    for punch in list {
                        append_log(
                            "kaze-host",
                            "INFO",
                            &format!(
                                "Sinal P2P recebido de {} (public={:?}, lan={:?}) — disparando UDP hole punch",
                                punch.client_name, punch.client_public_addr, punch.client_local_addrs
                            ),
                        );
                        {
                            let mut st = status_sig.lock().await;
                            if st.state == "waiting" {
                                st.state = "incoming".into();
                                st.last_event = format!("Tentativa P2P recebida de {}...", punch.client_name);
                                st.updated_at_unix = now_unix();
                                write_host_status(&data_dir_sig, &st);
                            }
                        }
                        if let Some(ref pub_s) = punch.client_public_addr {
                            if let Ok(addr) = pub_s.parse::<SocketAddr>() {
                                let ps = punch_sock.try_clone();
                                if let Ok(sock) = ps {
                                    let _ = tokio::task::spawn_blocking(move || {
                                        punch_udp_hole(&sock, addr, 6);
                                    })
                                    .await;
                                }
                            }
                        }
                        for lan_s in &punch.client_local_addrs {
                            if let Ok(addr) = lan_s.parse::<SocketAddr>() {
                                let _ = punch_sock.send_to(b"KAZE_PUNCH", addr);
                            }
                        }
                    }
                }

                // Heartbeat a cada 25s
                if last_hb.elapsed() >= Duration::from_secs(25) {
                    last_hb = Instant::now();
                    let hb = HttpHeartbeatReq {
                        access_code: reg_req.access_code.clone(),
                        permanent_id: reg_req.permanent_id.clone(),
                        fingerprint: reg_req.fingerprint.clone(),
                        device_name: reg_req.device_name.clone(),
                        local_addrs: reg_req.local_addrs.clone(),
                        public_addr: reg_req.public_addr.clone(),
                        nat_type: reg_req.nat_type.clone(),
                    };
                    let ok = tokio::task::spawn_blocking({
                        let c = cli.clone();
                        move || c.heartbeat(&hb)
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));

                    let mut st = status_sig.lock().await;
                    st.signaling_ok = ok.is_ok();
                    st.signaling_error = ok.err();
                    st.updated_at_unix = now_unix();
                    write_host_status(&data_dir_sig, &st);
                }
            }
        });
    }

    // 4) Loop principal de aceitação QUIC
    while let Some(incoming) = endpoint.accept().await {
        let fp_conn = fp.clone();
        let monitors_conn = monitors.clone();
        let status_conn = status_arc.clone();
        let data_dir_conn = args.data_dir.clone();
        let cfg = SessionCfg {
            fps: args.fps,
            max_height: args.max_height,
            monitor_id: args.monitor_id,
            codec_pref: args.codec_pref,
            bitrate_kbps: args.bitrate_kbps,
            owner_hold_ms: args.owner_hold_ms,
            dry_run_input: args.dry_run_input,
            synthetic: args.synthetic,
            no_hook: args.no_hook,
            auto_approve: args.auto_approve,
        };
        tokio::spawn(async move {
            match incoming.await {
                Ok(conn) => {
                    let peer_ip = conn.remote_address().to_string();
                    append_log("kaze-host", "INFO", &format!("Conexão QUIC aceita de {peer_ip}"));
                    if let Err(e) =
                        handle_session(conn, fp_conn, monitors_conn, cfg, status_conn.clone(), data_dir_conn.clone()).await
                    {
                        append_log("kaze-host", "INFO", &format!("Sessão encerrada ({peer_ip}): {e}"));
                    }
                    let mut st = status_conn.lock().await;
                    st.state = "waiting".into();
                    st.pending_peer = None;
                    st.connected_peer = None;
                    st.last_event = "Sessão encerrada — aguardando nova conexão".into();
                    st.updated_at_unix = now_unix();
                    write_host_status(&data_dir_conn, &st);
                }
                Err(e) => {
                    append_log("kaze-host", "WARN", &format!("Erro no handshake QUIC: {e}"));
                }
            }
        });
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct SessionCfg {
    fps: u32,
    max_height: Option<u32>,
    monitor_id: u32,
    codec_pref: CodecPreference,
    bitrate_kbps: u32,
    owner_hold_ms: u64,
    dry_run_input: bool,
    synthetic: bool,
    no_hook: bool,
    auto_approve: bool,
}

async fn handle_session(
    conn: quinn::Connection,
    fingerprint: String,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    cfg: SessionCfg,
    status_arc: Arc<Mutex<HostStatusSnapshot>>,
    data_dir: PathBuf,
) -> anyhow::Result<()> {
    let running = Arc::new(AtomicBool::new(true));
    let guard = Arc::new(OwnerPriorityGuard::new(cfg.owner_hold_ms));
    let _hook = if !cfg.no_hook {
        PriorityHookHandle::start(guard.clone()).ok()
    } else {
        None
    };

    let selected_monitor = Arc::new(AtomicU32::new(cfg.monitor_id));
    let keyframe_req = Arc::new(AtomicBool::new(true));
    let perms = Arc::new(Mutex::new(PermissionSet::default()));
    let adaptive = Arc::new(Mutex::new(AdaptiveController::new(
        match cfg.max_height {
            Some(2160) => QualityPreset::Uhd4K,
            Some(1440) => QualityPreset::Qhd2K,
            Some(720) => QualityPreset::Hd720,
            Some(_) => QualityPreset::Fhd1080,
            None => QualityPreset::Auto,
        },
        FpsTarget::Max(cfg.fps as u16),
        PriorityMode::Fluidity,
    )));

    let peer_addr = conn.remote_address().to_string();
    let mut ctrl_send_opt = None;

    if let Ok((mut send, mut recv)) = conn.accept_bi().await {
        let hello = recv_control_msg(&mut recv).await?;
        let (client_name, client_fp) = match &hello {
            ControlMessage::Hello {
                device_name,
                fingerprint,
                ..
            } => (device_name.clone(), fingerprint.clone()),
            _ => ("Cliente".into(), String::new()),
        };

        // Aprovação explícita do dono (a menos que --auto-approve esteja ativo)
        if !cfg.auto_approve {
            let req_id = format!("req-{}-{}", now_unix(), std::process::id());
            {
                let mut st = status_arc.lock().await;
                st.state = "awaiting_approval".into();
                st.pending_peer = Some(PendingPeerInfo {
                    request_id: req_id.clone(),
                    device_name: client_name.clone(),
                    fingerprint: client_fp.clone(),
                    remote_addr: peer_addr.clone(),
                    requested_at_unix: now_unix(),
                });
                st.last_event = format!("Pedindo aprovação para {client_name} ({peer_addr})");
                st.updated_at_unix = now_unix();
                write_host_status(&data_dir, &st);
            }
            append_log("kaze-host", "INFO", &format!("Aguardando aprovação do dono para {client_name} ({peer_addr})"));

            let deadline = Instant::now() + Duration::from_secs(45);
            let mut approved = false;
            let mut view_only = false;
            while Instant::now() < deadline {
                if let Some(dec) = take_host_decision(&data_dir, &req_id) {
                    approved = dec.approved;
                    view_only = dec.view_only;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if !approved {
                append_log("kaze-host", "WARN", &format!("Conexão recusada ou expirada para {client_name}"));
                let _ = send_control_msg(
                    &mut send,
                    &ControlMessage::Disconnect {
                        reason: "Conexão recusada pelo dono do computador ou tempo esgotado.".into(),
                    },
                )
                .await;
                conn.close(1u32.into(), b"rejected");
                return Ok(());
            }
            guard.set_view_only(view_only);
        }

        send_control_msg(
            &mut send,
            &ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                device_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Host".into()),
                fingerprint,
            },
        )
        .await?;
        send_control_msg(&mut send, &ControlMessage::MonitorList(monitors)).await?;

        {
            let mut st = status_arc.lock().await;
            st.state = "connected".into();
            st.pending_peer = None;
            st.connected_peer = Some(ConnectedPeerInfo {
                device_name: client_name.clone(),
                fingerprint: client_fp,
                remote_addr: peer_addr.clone(),
                connected_at_unix: now_unix(),
                control_state: format!("{:?}", guard.current_state()),
            });
            st.last_event = format!("Conectado com {client_name} ({peer_addr})");
            st.updated_at_unix = now_unix();
            write_host_status(&data_dir, &st);
        }

        let send_arc = Arc::new(Mutex::new(send));
        ctrl_send_opt = Some(send_arc.clone());

        let mon_ctrl = selected_monitor.clone();
        let kf_ctrl = keyframe_req.clone();
        let abr_ctrl = adaptive.clone();
        let perm_ctrl = perms.clone();
        let guard_ctrl = guard.clone();
        let run_ctrl = running.clone();
        tokio::spawn(async move {
            while run_ctrl.load(Ordering::Relaxed) {
                match recv_control_msg(&mut recv).await {
                    Ok(ControlMessage::SelectMonitor { monitor_id }) => {
                        mon_ctrl.store(monitor_id, Ordering::Relaxed);
                        kf_ctrl.store(true, Ordering::Relaxed);
                    }
                    Ok(ControlMessage::QualityUpdate {
                        preset,
                        fps,
                        priority,
                    }) => {
                        abr_ctrl.lock().await.update_preferences(preset, fps, priority);
                        kf_ctrl.store(true, Ordering::Relaxed);
                    }
                    Ok(ControlMessage::PermissionUpdate(next_p)) => {
                        guard_ctrl.set_view_only(!next_p.control_input);
                        *perm_ctrl.lock().await = next_p;
                        let st = guard_ctrl.current_state();
                        let mut s = send_arc.lock().await;
                        let _ = send_control_msg(&mut s, &ControlMessage::OwnerStateChanged(st)).await;
                    }
                    Ok(ControlMessage::RequestKeyframe) => {
                        kf_ctrl.store(true, Ordering::Relaxed);
                    }
                    Ok(ControlMessage::Disconnect { .. }) | Err(_) => {
                        run_ctrl.store(false, Ordering::SeqCst);
                        break;
                    }
                    _ => {}
                }
            }
        });
    }

    if let Some(send_arc) = ctrl_send_opt {
        let g_mon = guard.clone();
        let r_mon = running.clone();
        let st_mon = status_arc.clone();
        let dir_mon = data_dir.clone();
        tokio::spawn(async move {
            let mut last_state = g_mon.current_state();
            while r_mon.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(120)).await;
                let cur = g_mon.current_state();
                if cur != last_state {
                    last_state = cur;
                    let mut s = send_arc.lock().await;
                    let _ = send_control_msg(&mut s, &ControlMessage::OwnerStateChanged(cur)).await;
                    let mut snap = st_mon.lock().await;
                    if let Some(cp) = snap.connected_peer.as_mut() {
                        cp.control_state = match cur {
                            ControlOwnerState::RemoteActive => "Remoto ativo".into(),
                            ControlOwnerState::OwnerPriority { .. } => "Dono no controle".into(),
                            ControlOwnerState::ViewOnly => "Somente visualização".into(),
                        };
                    }
                    snap.updated_at_unix = now_unix();
                    write_host_status(&dir_mon, &snap);
                }
            }
        });
    }

    let mailbox = Arc::new(LatestFrameMailbox::new());
    let cap_mailbox = mailbox.clone();
    let cap_running = running.clone();
    let cap_monitor = selected_monitor.clone();
    let init_fps = cfg.fps;
    let synthetic = cfg.synthetic;

    let cap_thread = std::thread::Builder::new()
        .name("kaze-capture".into())
        .spawn(move || {
            let mut active_mon = cap_monitor.load(Ordering::Relaxed);
            let mut capturer: Box<dyn ScreenCapturer> = open_capturer(active_mon, synthetic);

            while cap_running.load(Ordering::Relaxed) {
                let want_mon = cap_monitor.load(Ordering::Relaxed);
                if want_mon != active_mon {
                    active_mon = want_mon;
                    capturer = open_capturer(active_mon, synthetic);
                }

                let tick = Instant::now();
                match capturer.capture_next(Duration::from_millis(16)) {
                    Ok(CaptureOutcome::Frame(f)) => cap_mailbox.push_latest(f),
                    Ok(CaptureOutcome::Unchanged) => {}
                    Err(e) => {
                        append_log("kaze-host", "WARN", &format!("Erro captura: {e}"));
                        std::thread::sleep(Duration::from_millis(30));
                    }
                }
                let elapsed = tick.elapsed();
                let target_step = Duration::from_secs_f64(1.0 / init_fps.max(1) as f64);
                if elapsed < target_step {
                    std::thread::sleep(target_step - elapsed);
                }
            }
        })?;

    let input_conn = conn.clone();
    let input_guard = guard.clone();
    let input_running = running.clone();
    let dry_run_input = cfg.dry_run_input;
    let input_task = tokio::spawn(async move {
        let injector = WindowsInputInjector::new(dry_run_input);
        let mut reassembler = VideoChunkReassembler::new();
        while input_running.load(Ordering::Relaxed) {
            match input_conn.read_datagram().await {
                Ok(bytes) => {
                    if let Ok(Some(InboundDatagram::Input(inp))) =
                        decode_datagram(&bytes, &mut reassembler)
                    {
                        let t0 = Instant::now();
                        let state = injector.inject(inp.event, &input_guard);
                        let inject_us = t0.elapsed().as_micros() as u32;
                        let ack = InputAck {
                            seq: inp.seq,
                            echo_client_ts_us: inp.client_ts_us,
                            host_inject_us: inject_us,
                            control_state: state,
                        };
                        let _ = input_conn.send_datagram(Bytes::from(ack.encode()));
                        if input_guard.is_emergency_triggered() {
                            input_running.store(false, Ordering::SeqCst);
                            input_conn.close(0u32.into(), b"emergency-stop");
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut abr_tick = Instant::now();
    let mut cur_target = adaptive.lock().await.step(NetworkTelemetry {
        rtt_ms: 2.0,
        loss_ratio: 0.0,
        encode_ms: 2.0,
    });
    let init_bps = (cfg.bitrate_kbps * 1000).min(8_000_000);
    let enc_params = Arc::new(std::sync::Mutex::new((
        cur_target.max_height,
        cur_target.target_fps,
        cur_target.quant_step,
        init_bps,
    )));
    let last_enc_us = Arc::new(AtomicU64::new(2_000));
    let (tx_enc, mut rx_enc) = tokio::sync::mpsc::channel::<kaze_codec::EncodedFrame>(2);

    let enc_running = running.clone();
    let enc_mailbox = mailbox.clone();
    let enc_kf = keyframe_req.clone();
    let enc_params_t = enc_params.clone();
    let enc_us_t = last_enc_us.clone();
    let codec_pref = cfg.codec_pref;
    let enc_thread = std::thread::Builder::new()
        .name("kaze-encode".into())
        .spawn(move || {
            let mut encoder = HybridVideoEncoder::new(codec_pref, init_bps);
            while enc_running.load(Ordering::Relaxed) {
                let (mh, tfps, quant, bps) = *enc_params_t.lock().unwrap();
                encoder.set_bitrate_bps(bps);
                if enc_kf.swap(false, Ordering::Relaxed) {
                    encoder.request_keyframe();
                }
                if let Some(frame) = enc_mailbox.take_latest() {
                    let t0 = Instant::now();
                    if let Ok(Some(enc)) = encoder.encode_frame(&frame, mh, tfps as u32, quant) {
                        enc_us_t.store(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                        if tx_enc.try_send(enc).is_err() {
                            encoder.request_keyframe();
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        })?;

    let mut abr_interval = tokio::time::interval(Duration::from_millis(250));
    while running.load(Ordering::Relaxed) {
        if guard.is_emergency_triggered() {
            conn.close(0u32.into(), b"emergency-stop");
            break;
        }
        tokio::select! {
            _ = abr_interval.tick() => {
                if abr_tick.elapsed() >= Duration::from_millis(240) {
                    let stats = conn.stats();
                    let sent = stats.path.sent_packets.max(1) as f32;
                    let loss_ratio = (stats.path.lost_packets as f32 / sent).clamp(0.0, 1.0);
                    let rtt_ms = conn.rtt().as_secs_f64() * 1000.0;
                    let enc_ms = last_enc_us.load(Ordering::Relaxed) as f64 / 1000.0;
                    cur_target = adaptive.lock().await.step(NetworkTelemetry {
                        rtt_ms,
                        loss_ratio,
                        encode_ms: enc_ms,
                    });
                    let target_bps = match (cur_target.max_height.unwrap_or(1080), cur_target.quant_step) {
                        (h, 0) if h >= 2160 => 14_000_000,
                        (h, 0) if h >= 1440 => 9_000_000,
                        (_, 0) => (cfg.bitrate_kbps * 1000).min(8_000_000),
                        (_, 1) => 3_500_000,
                        (_, 2) => 2_000_000,
                        _ => 1_200_000,
                    };
                    *enc_params.lock().unwrap() = (
                        cur_target.max_height,
                        cur_target.target_fps,
                        cur_target.quant_step,
                        target_bps,
                    );
                    abr_tick = Instant::now();
                }
            }
            maybe_enc = rx_enc.recv() => {
                let Some(enc) = maybe_enc else { break };
                if send_video_frame(
                    &conn,
                    enc.frame_id,
                    enc.capture_ts_us,
                    enc.width as u16,
                    enc.height as u16,
                    enc.codec,
                    enc.keyframe,
                    &enc.payload,
                )
                .await
                .is_err()
                {
                    break;
                }
            }
        }
    }

    running.store(false, Ordering::SeqCst);
    input_task.abort();
    let _ = cap_thread.join();
    let _ = enc_thread.join();
    Ok(())
}

fn open_capturer(monitor_id: u32, synthetic: bool) -> Box<dyn ScreenCapturer> {
    if synthetic {
        return Box::new(SyntheticCapturer::new(1920, 1080));
    }
    match DxgiCapturer::new(monitor_id) {
        Ok(c) => Box::new(c),
        Err(e) => {
            append_log("kaze-host", "WARN", &format!("DXGI indisponível ({e}), usando GDI fallback."));
            Box::new(GdiCapturer::primary())
        }
    }
}
