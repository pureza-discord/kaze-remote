#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Daemon/Host nativo do Kaze Link:
//! - Escuta simultaneamente em 0.0.0.0 e [::] em UDP/QUIC (45891) e TCP/TLS 1.3 (45892)
//! - Fallback automático por Relay WebSocket/HTTPS 443 via Cloudflare Workers (atravessa qualquer CGNAT)
//! - Aprovação visível do dono via janela Win32 sempre-no-topo OU botão na interface Kaze Link
//! - Captura DXGI multi-monitor + H.264 Hardware / KazeTileLz4 + prioridade absoluta do mouse do dono
//! - Sem janela de console em release; logs em %APPDATA%\KazeLink\logs\kaze-host.log

mod host_ui;

use std::net::{IpAddr, Ipv6Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
use kaze_features::social::{app_data_dir, load_state, save_state, TrustedDevice};
use kaze_input::{
    emergency_unhook_and_release_keys, install_input_safety_panic_hook, OwnerPriorityGuard,
    PriorityHookHandle, WindowsInputInjector,
};
use kaze_net::{
    create_quic_server_with_socket, create_tcp_tls_acceptor, punch_udp_hole,
    run_lan_beacon_responder_with_id, ReceivedVideoFrame, SessionLink, TlsAcceptor, TransportPath,
    DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT, DEFAULT_TCP_TLS_PORT,
};
use kaze_proto::{
    ControlMessage, ControlOwnerState, FpsTarget, InputAck, PermissionSet, PriorityMode,
    QualityPreset, PROTOCOL_VERSION,
};
use kaze_signaling::{
    discover_lan_ipv4s, discover_public_addr_and_nat, HttpHeartbeatReq, HttpRegisterReq,
    HttpSignalingClient, DEFAULT_SIGNALING_URL,
};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use host_ui::{
    close_native_approval_popup, spawn_native_approval_popup, ApprovalChoice, HostBannerHandle,
};

struct Args {
    bind: SocketAddr,
    tcp_port: u16,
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

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn parse_args() -> Args {
    let mut args = Args {
        bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_QUIC_PORT)),
        tcp_port: DEFAULT_TCP_TLS_PORT,
        signal_url: std::env::var("KAZE_SIGNALING_URL")
            .unwrap_or_else(|_| DEFAULT_SIGNALING_URL.to_string()),
        access_code: None,
        permanent_id: None,
        data_dir: app_data_dir(),
        fps: 60,
        max_height: None,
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
                    if let Ok(a) = v.parse::<SocketAddr>() {
                        args.bind = a;
                        args.tcp_port = a.port().saturating_add(1);
                    }
                }
            }
            "--tcp-port" => {
                if let Some(v) = it.next() {
                    if let Ok(p) = v.parse() {
                        args.tcp_port = p;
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
    // Segurança crítica: qualquer panic libera hooks WH_KEYBOARD_LL/WH_MOUSE_LL e teclas presas!
    install_input_safety_panic_hook();
    // DPI Awareness Per-Monitor V2: captura e coordenadas sempre em pixels físicos reais (125%/150% ok)
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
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
    let tcp_port = args.tcp_port;

    let session_cfg = SessionCfg {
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

    append_log(
        "kaze-host",
        "INFO",
        &format!(
            "Iniciando Host | device={host_name} | perm_id={perm_id} | code={access_code} | udp={} | tcp=0.0.0.0:{tcp_port} | hw_h264={} ({:?}) | monitors={} | audio={}/{}",
            args.bind,
            hw.h264_hw_available,
            hw.adapter_encoders,
            monitors.len(),
            audio_inv.render_count,
            audio_inv.capture_count
        ),
    );

    // 1) Listener UDP/QUIC IPv4 (0.0.0.0:45891) — mesmo socket usado por STUN + UDP hole punch + QUIC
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
                tcp_port,
                last_event: format!("Porta UDP {quic_port} ocupada ou bloqueada: {e}"),
                updated_at_unix: now_unix(),
                ..Default::default()
            };
            write_host_status(&args.data_dir, &err_snap);
            return Err(e.into());
        }
    };

    // Melhor esforço IPv6 UDP/QUIC ([::]:45891)
    let mut ipv6_ok = false;
    let quic_v6_endpoint = StdUdpSocket::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), quic_port))
        .ok()
        .and_then(|s| create_quic_server_with_socket(s).ok());
    if quic_v6_endpoint.is_some() {
        ipv6_ok = true;
    }

    // 2) Listener TCP/TLS 1.3 (0.0.0.0:45892 + melhor esforço [::]:45892)
    let tls_acceptor = create_tcp_tls_acceptor()?;
    let tcp_v4 = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], tcp_port)))
        .await
        .ok();
    let tcp_v6 = TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), tcp_port))
        .await
        .ok();
    if tcp_v6.is_some() {
        ipv6_ok = true;
    }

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
            "Listeners ativos | udp=0.0.0.0:{quic_port} | tcp_v4={} | ipv6={} | lan={:?} | public={:?} | nat={} | firewall_ok={}",
            tcp_v4.is_some(),
            ipv6_ok,
            lan_addrs,
            nat.public_addr,
            nat.nat_type,
            fw_ok
        ),
    );

    let punch_sock = std_sock.try_clone()?;
    let endpoint_v4 = create_quic_server_with_socket(std_sock)?;

    let status_arc = Arc::new(Mutex::new(HostStatusSnapshot {
        state: "waiting".into(),
        pid: std::process::id(),
        access_code: access_code.clone(),
        permanent_id: perm_id.clone(),
        bind_port: quic_port,
        tcp_port,
        ipv6_listening: ipv6_ok,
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
        last_event: format!("Ouvindo em UDP {quic_port} / TCP {tcp_port} + Relay 443"),
        updated_at_unix: now_unix(),
    }));
    {
        let snap = status_arc.lock().await.clone();
        write_host_status(&args.data_dir, &snap);
    }

    // 3) Beacon de descoberta LAN (UDP 45890) com ID fixo de 9 dígitos
    let fp_beacon = fp.clone();
    let name_beacon = host_name.clone();
    let pid_beacon = perm_id.clone();
    tokio::spawn(async move {
        let _ = run_lan_beacon_responder_with_id(
            name_beacon,
            fp_beacon,
            pid_beacon,
            quic_port,
            DEFAULT_DISCOVERY_PORT,
        )
        .await;
    });

    // 4) Aceitação TCP/TLS IPv4
    if let Some(listener) = tcp_v4 {
        spawn_tcp_accept_loop(
            listener,
            tls_acceptor.clone(),
            fp.clone(),
            monitors.clone(),
            session_cfg,
            status_arc.clone(),
            args.data_dir.clone(),
        );
    }
    // 5) Aceitação TCP/TLS IPv6
    if let Some(listener) = tcp_v6 {
        spawn_tcp_accept_loop(
            listener,
            tls_acceptor.clone(),
            fp.clone(),
            monitors.clone(),
            session_cfg,
            status_arc.clone(),
            args.data_dir.clone(),
        );
    }
    // 6) Aceitação QUIC IPv6
    if let Some(ep6) = quic_v6_endpoint {
        spawn_quic_accept_loop(
            ep6,
            fp.clone(),
            monitors.clone(),
            session_cfg,
            status_arc.clone(),
            args.data_dir.clone(),
        );
    }

    // 7) Sinalização HTTPS Cloudflare + Heartbeat + UDP Hole Punching + Fallback Relay WSS 443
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
        let fp_relay = fp.clone();
        let mons_relay = monitors.clone();

        tokio::spawn(async move {
            let cli = HttpSignalingClient::new(&sig_url);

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
                        st.last_event = format!("Ouvindo (sinalização {lat:.0} ms · Relay 443 pronto)");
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
                tokio::time::sleep(Duration::from_millis(1000)).await;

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
                                "Sinal recebido de {} (public={:?}, lan={:?}, relay='{}')",
                                punch.client_name,
                                punch.client_public_addr,
                                punch.client_local_addrs,
                                punch.relay_session_id
                            ),
                        );
                        {
                            let mut st = status_sig.lock().await;
                            if st.state == "waiting" {
                                st.state = "incoming".into();
                                st.last_event = format!("Tentativa de conexão de {}...", punch.client_name);
                                st.updated_at_unix = now_unix();
                                write_host_status(&data_dir_sig, &st);
                            }
                        }

                        // A) Dispara UDP hole punching bilateral (para P2P direto quando possível)
                        if let Some(ref pub_s) = punch.client_public_addr {
                            if let Ok(addr) = pub_s.parse::<SocketAddr>() {
                                if let Ok(sock) = punch_sock.try_clone() {
                                    tokio::task::spawn_blocking(move || {
                                        punch_udp_hole(&sock, addr, 6);
                                    });
                                }
                            }
                        }
                        for lan_s in &punch.client_local_addrs {
                            if let Ok(addr) = lan_s.parse::<SocketAddr>() {
                                let _ = punch_sock.send_to(b"KAZE_PUNCH", addr);
                            }
                        }

                        // B) Abre em paralelo a sala do Relay Cloudflare WebSocket 443!
                        // Só ativa a sessão se o cliente enviar Hello pelo relay (caso LAN/P2P falhe).
                        if !punch.relay_session_id.is_empty() {
                            let relay_url = sig_url.clone();
                            let relay_sid = punch.relay_session_id.clone();
                            let fp_r = fp_relay.clone();
                            let mons_r = mons_relay.clone();
                            let st_r = status_sig.clone();
                            let dir_r = data_dir_sig.clone();
                            tokio::spawn(async move {
                                match SessionLink::connect_cloudflare_relay(
                                    &relay_url,
                                    &relay_sid,
                                    "host",
                                    Duration::from_secs(10),
                                )
                                .await
                                {
                                    Ok(mut link) => {
                                        append_log(
                                            "kaze-host",
                                            "INFO",
                                            &format!("Relay WSS 443 conectado (sala {relay_sid}); aguardando Hello se cliente precisar de fallback"),
                                        );
                                        match tokio::time::timeout(
                                            Duration::from_secs(25),
                                            link.ctrl_rx.recv(),
                                        )
                                        .await
                                        {
                                            Ok(Some(first_msg)) => {
                                                append_log(
                                                    "kaze-host",
                                                    "INFO",
                                                    &format!("Cliente escolheu Relay Cloudflare 443 (sala {relay_sid})"),
                                                );
                                                run_session_guarded(
                                                    link,
                                                    Some(first_msg),
                                                    fp_r,
                                                    mons_r,
                                                    session_cfg,
                                                    st_r,
                                                    dir_r,
                                                )
                                                .await;
                                            }
                                            _ => {
                                                link.close();
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        append_log(
                                            "kaze-host",
                                            "WARN",
                                            &format!("Falha ao abrir Relay WSS 443 ({relay_sid}): {e}"),
                                        );
                                    }
                                }
                            });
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

    // 8) Loop principal QUIC IPv4
    accept_quic_loop(
        endpoint_v4,
        fp,
        monitors,
        session_cfg,
        status_arc,
        args.data_dir,
    )
    .await;

    Ok(())
}

fn spawn_quic_accept_loop(
    endpoint: quinn::Endpoint,
    fp: String,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    cfg: SessionCfg,
    status_arc: Arc<Mutex<HostStatusSnapshot>>,
    data_dir: PathBuf,
) {
    tokio::spawn(async move {
        accept_quic_loop(endpoint, fp, monitors, cfg, status_arc, data_dir).await;
    });
}

async fn accept_quic_loop(
    endpoint: quinn::Endpoint,
    fp: String,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    cfg: SessionCfg,
    status_arc: Arc<Mutex<HostStatusSnapshot>>,
    data_dir: PathBuf,
) {
    while let Some(incoming) = endpoint.accept().await {
        let fp_conn = fp.clone();
        let monitors_conn = monitors.clone();
        let status_conn = status_arc.clone();
        let data_dir_conn = data_dir.clone();
        tokio::spawn(async move {
            match incoming.await {
                Ok(conn) => {
                    let remote = conn.remote_address();
                    let path = if is_lan_ip(remote.ip()) {
                        TransportPath::LanQuic
                    } else {
                        TransportPath::P2pQuic
                    };
                    append_log(
                        "kaze-host",
                        "INFO",
                        &format!("Conexão {} aceita de {remote}", path.label_pt()),
                    );
                    match SessionLink::from_quic(conn, None, true, path).await {
                        Ok(link) => {
                            run_session_guarded(
                                link,
                                None,
                                fp_conn,
                                monitors_conn,
                                cfg,
                                status_conn,
                                data_dir_conn,
                            )
                            .await;
                        }
                        Err(e) => {
                            append_log("kaze-host", "WARN", &format!("Erro abrindo SessionLink QUIC ({remote}): {e}"));
                        }
                    }
                }
                Err(e) => {
                    append_log("kaze-host", "WARN", &format!("Erro handshake QUIC: {e}"));
                }
            }
        });
    }
}

fn spawn_tcp_accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    fp: String,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    cfg: SessionCfg,
    status_arc: Arc<Mutex<HostStatusSnapshot>>,
    data_dir: PathBuf,
) {
    tokio::spawn(async move {
        while let Ok((tcp, peer)) = listener.accept().await {
            let _ = tcp.set_nodelay(true);
            let acc = acceptor.clone();
            let fp_c = fp.clone();
            let mons_c = monitors.clone();
            let st_c = status_arc.clone();
            let dir_c = data_dir.clone();
            tokio::spawn(async move {
                match acc.accept(tcp).await {
                    Ok(tls) => {
                        append_log(
                            "kaze-host",
                            "INFO",
                            &format!("Conexão LAN Direta (TCP/TLS) aceita de {peer}"),
                        );
                        let link = SessionLink::from_framed_stream(
                            tls,
                            peer.to_string(),
                            TransportPath::LanTcpTls,
                        );
                        run_session_guarded(link, None, fp_c, mons_c, cfg, st_c, dir_c).await;
                    }
                    Err(e) => {
                        append_log("kaze-host", "WARN", &format!("Erro TLS TCP ({peer}): {e}"));
                    }
                }
            });
        }
    });
}

async fn run_session_guarded(
    link: SessionLink,
    first_hello: Option<ControlMessage>,
    fingerprint: String,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    cfg: SessionCfg,
    status_arc: Arc<Mutex<HostStatusSnapshot>>,
    data_dir: PathBuf,
) {
    let peer = link.peer_label.clone();
    let path_label = link.path.label_pt();
    if let Err(e) = handle_session(
        link,
        first_hello,
        fingerprint,
        monitors,
        cfg,
        status_arc.clone(),
        data_dir.clone(),
    )
    .await
    {
        append_log(
            "kaze-host",
            "INFO",
            &format!("Sessão encerrada ({peer} via {path_label}): {e}"),
        );
    }
    let mut st = status_arc.lock().await;
    st.state = "waiting".into();
    st.pending_peer = None;
    st.connected_peer = None;
    st.last_event = "Sessão encerrada — aguardando nova conexão".into();
    st.updated_at_unix = now_unix();
    write_host_status(&data_dir, &st);
}

async fn handle_session(
    mut link: SessionLink,
    first_hello: Option<ControlMessage>,
    fingerprint: String,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    cfg: SessionCfg,
    status_arc: Arc<Mutex<HostStatusSnapshot>>,
    data_dir: PathBuf,
) -> anyhow::Result<()> {
    let path = link.path;
    let path_label = path.label_pt().to_string();
    let peer_addr = link.peer_label.clone();

    let hello = match first_hello {
        Some(m) => m,
        None => tokio::time::timeout(Duration::from_secs(12), link.ctrl_rx.recv())
            .await
            .map_err(|_| anyhow::anyhow!("timeout aguardando Hello do cliente"))?
            .ok_or_else(|| anyhow::anyhow!("canal de controle fechado antes do Hello"))?,
    };

    let (client_name, client_fp) = match &hello {
        ControlMessage::Hello {
            device_name,
            fingerprint,
            ..
        } => (device_name.clone(), fingerprint.clone()),
        _ => ("Cliente".into(), String::new()),
    };

    let guard = Arc::new(OwnerPriorityGuard::new(cfg.owner_hold_ms));

    // Verifica se este PC já está na lista de Dispositivos Confiáveis ("Sempre para este PC")
    let state_path = data_dir.join("state.json");
    let already_trusted = !client_fp.is_empty()
        && load_state(&state_path)
            .trusted_devices
            .iter()
            .any(|t| t.fingerprint == client_fp);

    let mut session_deadline: Option<Instant> = None;
    let mut is_view_only = false;

    // Aprovação explícita estilo AnyDesk (corrida entre pop-up Win32 5-botões e botões na UI web)
    if !cfg.auto_approve && !already_trusted {
        let req_id = format!("req-{}-{}", now_unix(), std::process::id());
        {
            let mut st = status_arc.lock().await;
            st.state = "awaiting_approval".into();
            st.pending_peer = Some(PendingPeerInfo {
                request_id: req_id.clone(),
                device_name: client_name.clone(),
                fingerprint: client_fp.clone(),
                remote_addr: peer_addr.clone(),
                transport_path: path_label.clone(),
                requested_at_unix: now_unix(),
            });
            st.last_event = format!("{client_name} quer conectar ({path_label}) — aguardando aprovação");
            st.updated_at_unix = now_unix();
            write_host_status(&data_dir, &st);
        }
        append_log(
            "kaze-host",
            "INFO",
            &format!("Aguardando aprovação do dono para {client_name} ({peer_addr} via {path_label})"),
        );

        let (popup_tx, mut popup_rx) = tokio::sync::oneshot::channel::<ApprovalChoice>();
        spawn_native_approval_popup(
            client_name.clone(),
            peer_addr.clone(),
            path_label.clone(),
            popup_tx,
        );

        let deadline = Instant::now() + Duration::from_secs(45);
        let mut choice = ApprovalChoice::Reject;
        while Instant::now() < deadline {
            if let Ok(c) = popup_rx.try_recv() {
                choice = c;
                break;
            }
            if let Some(dec) = take_host_decision(&data_dir, &req_id) {
                choice = ApprovalChoice::from_mode_str(&dec.mode, dec.approved, dec.view_only);
                close_native_approval_popup();
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        close_native_approval_popup();

        match choice {
            ApprovalChoice::Reject => {
                append_log(
                    "kaze-host",
                    "WARN",
                    &format!("Conexão recusada ou expirada para {client_name}"),
                );
                let _ = link.sender.send_control(ControlMessage::Disconnect {
                    reason: "Conexão recusada pelo dono do computador ou tempo esgotado.".into(),
                });
                tokio::time::sleep(Duration::from_millis(120)).await;
                link.close();
                return Ok(());
            }
            ApprovalChoice::ViewOnly => {
                is_view_only = true;
            }
            ApprovalChoice::Control => {}
            ApprovalChoice::Timed10Min => {
                session_deadline = Some(Instant::now() + Duration::from_secs(600));
                append_log("kaze-host", "INFO", &format!("Acesso temporário de 10 min aprovado para {client_name}"));
            }
            ApprovalChoice::AlwaysTrust => {
                if !client_fp.is_empty() {
                    let mut st_file = load_state(&state_path);
                    if !st_file.trusted_devices.iter().any(|t| t.fingerprint == client_fp) {
                        st_file.trusted_devices.push(TrustedDevice {
                            id: permanent_device_id(&client_fp),
                            device_name: client_name.clone(),
                            fingerprint: client_fp.clone(),
                            added_at_unix: now_unix(),
                        });
                        let _ = save_state(&state_path, &st_file);
                    }
                    append_log("kaze-host", "INFO", &format!("PC confiável salvo ('Sempre para este PC'): {client_name}"));
                }
            }
        }
        guard.set_view_only(is_view_only);
    } else if already_trusted {
        append_log("kaze-host", "INFO", &format!("Auto-aprovado (dispositivo confiável): {client_name}"));
    }

    // Envia Hello do host + lista de monitores
    link.sender.send_control(ControlMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        device_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Host".into()),
        fingerprint,
    })?;
    link.sender.send_control(ControlMessage::MonitorList(monitors))?;

    {
        let mut st = status_arc.lock().await;
        st.state = "connected".into();
        st.pending_peer = None;
        st.connected_peer = Some(ConnectedPeerInfo {
            device_name: client_name.clone(),
            fingerprint: client_fp,
            remote_addr: peer_addr.clone(),
            transport_path: path_label.clone(),
            connected_at_unix: now_unix(),
            control_state: format!("{:?}", guard.current_state()),
        });
        st.last_event = format!("Conectado com {client_name} via {path_label}");
        st.updated_at_unix = now_unix();
        write_host_status(&data_dir, &st);
    }
    append_log(
        "kaze-host",
        "INFO",
        &format!("Sessão aprovada com {client_name} via {path_label}"),
    );

    let running = Arc::new(AtomicBool::new(true));
    let banner_end_flag = Arc::new(AtomicBool::new(false));
    let _banner = if !cfg.dry_run_input {
        Some(HostBannerHandle::start(
            client_name.clone(),
            is_view_only,
            banner_end_flag.clone(),
        ))
    } else {
        None
    };
    let _hook = if !cfg.no_hook {
        PriorityHookHandle::start(guard.clone()).ok()
    } else {
        None
    };

    let selected_monitor = Arc::new(AtomicU32::new(cfg.monitor_id));
    let keyframe_req = Arc::new(AtomicBool::new(true));
    let perms = Arc::new(Mutex::new(PermissionSet::default()));

    // Etapa 1 (Qualidade > FPS > Delay): em TODAS as rotas (inclusive Relay 443), o padrão é o perfil
    // "Texto/Painel": resolução física NATIVA (nunca reduz para 540p/720p sozinho), 5–30 FPS adaptativos
    // e PriorityMode::Sharpness com refinamento progressivo 4:4:4 ao ficar parado.
    let is_lan = matches!(path, TransportPath::LanQuic | TransportPath::LanTcpTls);
    let init_preset = match cfg.max_height {
        Some(2160) => QualityPreset::Uhd4K,
        Some(1440) => QualityPreset::Qhd2K,
        Some(720) => QualityPreset::Hd720,
        Some(1080) => QualityPreset::Fhd1080,
        _ => QualityPreset::Auto,
    };
    let init_fps_target = if is_lan && cfg.fps >= 60 {
        FpsTarget::Fps60
    } else {
        FpsTarget::Fps30
    };
    let adaptive = Arc::new(Mutex::new(AdaptiveController::new(
        init_preset,
        init_fps_target,
        PriorityMode::Sharpness,
    )));
    let cap_fps_atomic = Arc::new(AtomicU32::new(init_fps_target.as_hz() as u32));
    let refinement_enabled = Arc::new(AtomicBool::new(true));

    // 1) Task de comandos de controle vindos do Viewer
    let sender_ctrl = link.sender.clone();
    let mon_ctrl = selected_monitor.clone();
    let kf_ctrl = keyframe_req.clone();
    let abr_ctrl = adaptive.clone();
    let perm_ctrl = perms.clone();
    let guard_ctrl = guard.clone();
    let run_ctrl = running.clone();
    let cap_fps_ctrl = cap_fps_atomic.clone();
    let ref_ctrl = refinement_enabled.clone();
    let mut ctrl_rx = link.ctrl_rx;
    let ctrl_task = tokio::spawn(async move {
        while run_ctrl.load(Ordering::Relaxed) {
            match ctrl_rx.recv().await {
                Some(ControlMessage::SelectMonitor { monitor_id }) => {
                    mon_ctrl.store(monitor_id, Ordering::Relaxed);
                    kf_ctrl.store(true, Ordering::Relaxed);
                }
                Some(ControlMessage::QualityUpdate {
                    preset,
                    fps,
                    priority,
                }) => {
                    cap_fps_ctrl.store(fps.as_hz().max(15) as u32, Ordering::Relaxed);
                    // Ativa refinamento 4:4:4 em Texto/Painel e Nitidez máxima (Sharpness); desativa apenas em Economia (720p+15fps)
                    let want_ref = priority == PriorityMode::Sharpness
                        || !(preset == QualityPreset::Hd720 && matches!(fps, FpsTarget::Fps15));
                    ref_ctrl.store(want_ref, Ordering::Relaxed);
                    abr_ctrl.lock().await.update_preferences(preset, fps, priority);
                    kf_ctrl.store(true, Ordering::Relaxed);
                    append_log(
                        "kaze-host",
                        "INFO",
                        &format!(
                            "Qualidade atualizada pelo Viewer: preset={preset:?} fps={fps:?} priority={priority:?} ref444={want_ref}"
                        ),
                    );
                }
                Some(ControlMessage::PermissionUpdate(next_p)) => {
                    guard_ctrl.set_view_only(!next_p.control_input);
                    *perm_ctrl.lock().await = next_p;
                    let st = guard_ctrl.current_state();
                    let _ = sender_ctrl.send_control(ControlMessage::OwnerStateChanged(st));
                }
                Some(ControlMessage::RequestKeyframe) => {
                    kf_ctrl.store(true, Ordering::Relaxed);
                }
                Some(ControlMessage::Disconnect { .. }) | None => {
                    run_ctrl.store(false, Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
    });

    // 2) Monitor do estado de prioridade do mouse do dono
    let sender_mon = link.sender.clone();
    let g_mon = guard.clone();
    let r_mon = running.clone();
    let st_mon = status_arc.clone();
    let dir_mon = data_dir.clone();
    let owner_mon_task = tokio::spawn(async move {
        let mut last_state = g_mon.current_state();
        while r_mon.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let cur = g_mon.current_state();
            if cur != last_state {
                last_state = cur;
                let _ = sender_mon.send_control(ControlMessage::OwnerStateChanged(cur));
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

    // 3) Thread de captura DXGI / GDI (obedece FPS dinâmico escolhido pelo usuário)
    let mailbox = Arc::new(LatestFrameMailbox::new());
    let cap_mailbox = mailbox.clone();
    let cap_running = running.clone();
    let cap_monitor = selected_monitor.clone();
    let cap_fps_t = cap_fps_atomic.clone();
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
                let cur_cap_fps = cap_fps_t.load(Ordering::Relaxed).clamp(15, 120);
                match capturer.capture_next(Duration::from_millis(16)) {
                    Ok(CaptureOutcome::Frame(f)) => cap_mailbox.push_latest(f),
                    Ok(CaptureOutcome::Unchanged) => {}
                    Err(e) => {
                        append_log("kaze-host", "WARN", &format!("Erro captura: {e}"));
                        std::thread::sleep(Duration::from_millis(30));
                    }
                }
                let elapsed = tick.elapsed();
                let target_step = Duration::from_secs_f64(1.0 / cur_cap_fps as f64);
                if elapsed < target_step {
                    std::thread::sleep(target_step - elapsed);
                }
            }
        })?;

    // 4) Task de injeção de input (mouse/teclado) prioritária sobre todos os transportes
    let sender_inp = link.sender.clone();
    let input_guard = guard.clone();
    let input_running = running.clone();
    let dry_run_input = cfg.dry_run_input;
    let mut input_rx = link.input_rx;
    let input_task = tokio::spawn(async move {
        let injector = WindowsInputInjector::new(dry_run_input);
        while input_running.load(Ordering::Relaxed) {
            match input_rx.recv().await {
                Some(inp) => {
                    let t0 = Instant::now();
                    let state = injector.inject(inp.event, &input_guard);
                    let inject_us = t0.elapsed().as_micros() as u32;
                    sender_inp.send_input_ack(InputAck {
                        seq: inp.seq,
                        echo_client_ts_us: inp.client_ts_us,
                        host_inject_us: inject_us,
                        control_state: state,
                    });
                    if input_guard.is_emergency_triggered() {
                        input_running.store(false, Ordering::SeqCst);
                        sender_inp.close();
                        break;
                    }
                }
                None => break,
            }
        }
    });

    // 5) Thread de encode de vídeo (Qualidade > FPS > Delay: resolução nativa + VBR generoso + refinamento 4:4:4 estático)
    let mut cur_target = adaptive.lock().await.step(NetworkTelemetry {
        rtt_ms: if path.is_relay() { 45.0 } else if is_lan { 1.5 } else { 25.0 },
        loss_ratio: 0.0,
        encode_ms: 2.0,
    });
    // Nunca reduzir resolução para 540p/720p por padrão — respeita sempre cur_target.max_height (None = nativa)
    let init_mh = cur_target.max_height;
    let init_bps: u32 = if is_lan {
        10_000_000
    } else {
        (cfg.bitrate_kbps * 1000).clamp(5_000_000, 8_000_000)
    };
    let enc_params = Arc::new(std::sync::Mutex::new((
        init_mh,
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
    let enc_sender_busy = link.sender.clone();
    let enc_ref_enabled = refinement_enabled.clone();
    let codec_pref = if matches!(cfg.codec_pref, CodecPreference::Auto) {
        CodecPreference::H264
    } else {
        cfg.codec_pref
    };
    let enc_thread = std::thread::Builder::new()
        .name("kaze-encode".into())
        .spawn(move || {
            let mut encoder = HybridVideoEncoder::new(codec_pref, init_bps);
            let mut logged_backend = false;
            let mut awaiting_idr = false;
            let mut last_idr_req = Instant::now() - Duration::from_secs(5);
            let mut last_static_frame: Option<kaze_capture::CapturedFrame> = None;
            let mut last_motion_at = Instant::now();
            let mut refined_444_sent = true;

            while enc_running.load(Ordering::Relaxed) {
                // Backpressure inteligente: se o transporte ainda está enviando o frame anterior,
                // NÃO codificamos um P-frame condenado ao descarte — evitamos tempestade de IDR e mantemos mouse/teclado livres!
                if enc_sender_busy.is_video_busy() || tx_enc.capacity() == 0 {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                let (mh, tfps, quant, bps) = *enc_params_t.lock().unwrap();
                encoder.set_bitrate_bps(bps);
                if enc_kf.swap(false, Ordering::Relaxed) && last_idr_req.elapsed() >= Duration::from_millis(450) {
                    encoder.request_keyframe();
                    last_idr_req = Instant::now();
                }
                if let Some(frame) = enc_mailbox.take_latest() {
                    let t0 = Instant::now();
                    if let Ok(Some(enc)) = encoder.encode_frame(&frame, mh, tfps as u32, quant) {
                        if !logged_backend {
                            logged_backend = true;
                            append_log(
                                "kaze-host",
                                "INFO",
                                &format!(
                                    "Encoder ativo: {} | {}x{} @ {} fps | {} kbps | rota={}",
                                    encoder.active_backend_name(),
                                    enc.width,
                                    enc.height,
                                    tfps,
                                    bps / 1000,
                                    path.label_pt()
                                ),
                            );
                        }
                        enc_us_t.store(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                        last_static_frame = Some(frame);
                        last_motion_at = Instant::now();
                        refined_444_sent = false;

                        if awaiting_idr {
                            if !enc.keyframe {
                                if last_idr_req.elapsed() >= Duration::from_millis(450) {
                                    encoder.request_keyframe();
                                    last_idr_req = Instant::now();
                                }
                                continue;
                            }
                            awaiting_idr = false;
                        }
                        if tx_enc.try_send(enc).is_err() {
                            awaiting_idr = true;
                            if last_idr_req.elapsed() >= Duration::from_millis(450) {
                                encoder.request_keyframe();
                                last_idr_req = Instant::now();
                            }
                        }
                    }
                } else if !refined_444_sent
                    && !awaiting_idr
                    && enc_ref_enabled.load(Ordering::Relaxed)
                    && last_motion_at.elapsed() >= Duration::from_millis(200)
                {
                    // Seção 2.4 — Refinamento progressivo 4:4:4: após ~200 ms de tela parada,
                    // envia camada sem perda/quase sem perda sobre o H.264 4:2:0 para texto 12 px cristalino!
                    if let Some(ref lf) = last_static_frame {
                        if let Ok(Some(ref_enc)) = encoder.emit_static_refinement_444(lf, mh) {
                            if tx_enc.try_send(ref_enc).is_ok() {
                                refined_444_sent = true;
                            }
                        } else {
                            refined_444_sent = true;
                        }
                    } else {
                        refined_444_sent = true;
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        })?;

    // 6) Loop de envio zero-fila + controle de integridade H.264 (awaiting_idr) + ABR maintain-resolution
    let mut abr_interval = tokio::time::interval(Duration::from_millis(300));
    let mut dropped_streak = 0u32;
    let mut tx_awaiting_idr = false;
    while running.load(Ordering::Relaxed) && !link.sender.is_closed() {
        if guard.is_emergency_triggered() || banner_end_flag.load(Ordering::Relaxed) {
            let reason = if banner_end_flag.load(Ordering::Relaxed) {
                "Sessão encerrada pelo botão 'Encerrar' na faixa do host.".into()
            } else {
                "Sessão cortada pelo atalho de emergência do host.".into()
            };
            let _ = link.sender.send_control(ControlMessage::Disconnect { reason });
            link.sender.close();
            break;
        }
        if let Some(dl) = session_deadline {
            if Instant::now() >= dl {
                let _ = link.sender.send_control(ControlMessage::Disconnect {
                    reason: "Tempo limite da sessão temporária (10 min) concluído.".into(),
                });
                link.sender.close();
                break;
            }
        }
        tokio::select! {
            _ = abr_interval.tick() => {
                let enc_ms = last_enc_us.load(Ordering::Relaxed) as f64 / 1000.0;
                let loss_est = if dropped_streak >= 3 { 0.08 } else { 0.0 };
                let rtt_est = if path.is_relay() { 45.0 } else if is_lan { 2.0 } else { 25.0 };
                cur_target = adaptive.lock().await.step(NetworkTelemetry {
                    rtt_ms: rtt_est,
                    loss_ratio: loss_est,
                    encode_ms: enc_ms,
                });
                // Seção 2.3: teto VBR generoso (3–8 Mbps p/ 1080p; nunca travar em ~1 Mbps!)
                // Em caso de perda sustentada, reduz FPS primeiro e recua bitrate gradualmente sem encolher resolução.
                let base_bps: u32 = match cur_target.max_height {
                    Some(h) if h >= 2160 => 16_000_000,
                    Some(h) if h >= 1440 => 12_000_000,
                    Some(h) if h <= 720 => {
                        if cur_target.target_fps <= 15 {
                            1_800_000 // Perfil Economia explícito
                        } else {
                            3_000_000
                        }
                    }
                    _ => {
                        // Resolução nativa / 1080p
                        if is_lan {
                            10_000_000
                        } else if cur_target.target_fps >= 60 {
                            8_000_000
                        } else {
                            6_000_000
                        }
                    }
                };
                let target_bps = if loss_est > 0.0 {
                    (base_bps as f64 * 0.65) as u32
                } else {
                    base_bps
                }
                .max(1_800_000);
                // Respeita SEMPRE a resolução nativa ou escolhida pelo usuário (nunca força 540p/720p no Relay!)
                let mh = cur_target.max_height;
                let tfps = cur_target.target_fps;
                *enc_params.lock().unwrap() = (
                    mh,
                    tfps,
                    cur_target.quant_step,
                    target_bps,
                );
                dropped_streak = 0;
            }
            maybe_enc = rx_enc.recv() => {
                let Some(enc) = maybe_enc else { break };
                if tx_awaiting_idr {
                    if !enc.keyframe {
                        keyframe_req.store(true, Ordering::Relaxed);
                        continue;
                    }
                    tx_awaiting_idr = false;
                }
                let vf = ReceivedVideoFrame {
                    frame_id: enc.frame_id,
                    capture_ts_us: enc.capture_ts_us,
                    width: enc.width as u16,
                    height: enc.height as u16,
                    codec: enc.codec,
                    keyframe: enc.keyframe,
                    payload: enc.payload,
                };
                if !link.sender.try_send_video(vf) {
                    dropped_streak = dropped_streak.saturating_add(1);
                    tx_awaiting_idr = true;
                    keyframe_req.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    running.store(false, Ordering::SeqCst);
    link.sender.close();
    ctrl_task.abort();
    owner_mon_task.abort();
    input_task.abort();
    drop(_hook);
    emergency_unhook_and_release_keys();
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
