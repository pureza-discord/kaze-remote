#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Kaze Link Desktop App (`kaze-app.exe`):
//! - Sem janela de console; ícone oficial na bandeja (System Tray) e na barra de tarefas
//! - Servidor IPC/UI local em loopback (127.0.0.1) com assets Svelte 5 embutidos
//! - Gerencia ciclo de vida do host (`kaze-host.exe`), viewer (`kaze-viewer.exe`), dispositivos,
//!   amigos, ID permanente + código efêmero, diagnóstico de rede, firewall, doação Pix e logs locais.

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

mod tray;

use std::net::{IpAddr, SocketAddr};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kaze_audio::probe_audio_devices;
use kaze_capture::list_monitors;
use kaze_codec::probe_hardware_encoders;
use kaze_crypto::{generate_access_code, DeviceIdentity};
use kaze_features::battery::read_battery_status;
use kaze_features::donate::load_donate_info;
use kaze_features::runtime_ipc::{
    append_log, check_firewall_rule_for_host, logs_dir, open_folder_in_explorer,
    permanent_device_id, read_host_status, request_firewall_rule_elevation, write_host_decision,
    HostApprovalDecision, HostStatusSnapshot,
};
use kaze_features::social::{
    app_data_dir, build_share_invite, load_state, parse_deep_link, save_state, AppSettings,
    AppState, FriendEntry, MyDevice,
};
use kaze_features::updater::{
    apply_verified_update_with_rollback, check_for_update, download_and_verify_setup,
    load_update_state, next_check_delay_with_jitter, now_unix, save_update_state, CheckOutcome,
    UpdateChannel, UpdateManifest, UpdateState, WhatsNewEntry, DEFAULT_CHECK_INTERVAL_SECS,
    DEFAULT_JITTER_MAX_SECS,
};
use kaze_features::wol::send_wake_on_lan;
use kaze_net::{probe_direct_quic, scan_lan_peers, DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT};
use kaze_signaling::{HttpResolveReq, HttpSignalingClient};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use windows::core::w;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

static BUNDLED_DONATE_JSON: &[u8] = include_bytes!("../../../resources/donate/donate.json");
static BUNDLED_DONATE_QR: &[u8] = include_bytes!("../../../resources/donate/qr-code.png");
static BUNDLED_FAVICON_ICO: &[u8] = include_bytes!("../../../resources/branding/icon.ico");
static BUNDLED_FAVICON_SVG: &[u8] = include_bytes!("../../../resources/branding/favicon.svg");

struct AppRuntime {
    device_name: String,
    fingerprint: String,
    permanent_id: String,
    access_code: String,
    hw_encoder: String,
    state_path: PathBuf,
    app_state: AppState,
    user_data: PathBuf,
    bundled_donate: PathBuf,
    host_child: Option<Child>,
    started_at: Instant,
    update_state: UpdateState,
    update_manifest_url: Option<String>,
    update_pubkey: Option<String>,
}

#[derive(Serialize)]
struct UpdateStatusDto {
    current_version: &'static str,
    channel: UpdateChannel,
    last_check_unix: u64,
    available: Option<UpdateManifest>,
    downloaded_verified: bool,
    apply_on_exit: bool,
    whats_new: Option<WhatsNewEntry>,
    last_rollback: Option<String>,
    last_error: Option<String>,
    session_active: bool,
}

#[derive(Deserialize)]
struct ChannelReq {
    channel: String,
}

#[derive(Deserialize)]
struct ApplyReq {
    mode: String,
}

#[derive(Serialize)]
struct StatusDto {
    version: &'static str,
    device_name: String,
    fingerprint: String,
    permanent_id: String,
    access_code: String,
    host_running: bool,
    host_port: u16,
    host_status: HostStatusSnapshot,
    firewall_ok: bool,
    logs_dir: String,
    hw_encoder: String,
    ram_mb: f64,
    cpu_pct: f64,
    monitors: Vec<kaze_proto::MonitorDescriptor>,
    battery: kaze_features::battery::BatteryStatus,
    audio_render_count: usize,
    audio_capture_count: usize,
}

#[derive(Deserialize)]
struct ProbeReq {
    target: String,
}

#[derive(Deserialize)]
struct FriendReqDto {
    to_id: String,
}

#[derive(Deserialize)]
struct FriendRespondDto {
    from_id: String,
    from_name: Option<String>,
    accept: bool,
}

#[derive(Deserialize)]
struct NewDeviceReq {
    name: String,
    fingerprint: String,
    host_addr: String,
    mac_addr: Option<String>,
    allow_unattended: bool,
}

#[derive(Deserialize)]
struct NewFriendReq {
    alias: String,
    code_or_fp: String,
    last_addr: Option<String>,
}

#[derive(Deserialize)]
struct WolReq {
    mac: String,
}

#[derive(Deserialize)]
struct ConnectReq {
    target: String,
}

fn process_ram_mb() -> f64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc as *mut _ as *mut _, pmc.cb).is_ok() {
            return pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
        }
    }
    0.0
}

fn sibling_exe(name: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join(name);
            if p.exists() {
                return p;
            }
        }
    }
    PathBuf::from(name)
}

fn ensure_bundled_donate(user_data: &PathBuf) -> PathBuf {
    let local_res = sibling_exe("resources").join("donate");
    if local_res.join("donate.json").exists() {
        return local_res;
    }
    let cache = user_data.join("bundled-donate");
    let _ = std::fs::create_dir_all(&cache);
    let dj = cache.join("donate.json");
    let dq = cache.join("qr-code.png");
    if !dj.exists() {
        let _ = std::fs::write(&dj, BUNDLED_DONATE_JSON);
    }
    if !dq.exists() {
        let _ = std::fs::write(&dq, BUNDLED_DONATE_QR);
    }
    cache
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut headless = false;
    let mut no_auto_check = false;
    let mut port: u16 = 0;
    let mut deep_link_target: Option<String> = None;
    let mut update_manifest_url = std::env::var("KAZE_TEST_UPDATE_URL").ok();
    let mut update_pubkey = std::env::var("KAZE_TEST_UPDATE_PUBKEY").ok();

    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--self-check" {
            println!("KAZE_SELF_CHECK_OK={}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        } else if a == "--apply-helper" {
            let setup_path = PathBuf::from(args.next().unwrap_or_default());
            let manifest_path = PathBuf::from(args.next().unwrap_or_default());
            let install_dir = PathBuf::from(args.next().unwrap_or_default());
            let user_data = PathBuf::from(args.next().unwrap_or_default());
            let pk = args.next().filter(|s| !s.is_empty());
            std::thread::sleep(Duration::from_millis(350));
            let raw = std::fs::read_to_string(&manifest_path)?;
            let manifest: UpdateManifest = serde_json::from_str(raw.trim_start_matches('\u{FEFF}'))?;
            if let Err(e) = apply_verified_update_with_rollback(
                &setup_path,
                &manifest,
                &install_dir,
                &user_data,
                pk.as_deref(),
            ) {
                let _ = std::fs::write(user_data.join("update-helper.log"), format!("apply error: {e}\n"));
            }
            return Ok(());
        } else if a == "--headless" {
            headless = true;
        } else if a == "--no-auto-check" {
            no_auto_check = true;
        } else if a == "--port" {
            if let Some(p) = args.next() {
                port = p.parse().unwrap_or(0);
            }
        } else if a == "--update-manifest-url" {
            update_manifest_url = args.next();
        } else if a == "--update-pubkey" {
            update_pubkey = args.next();
        } else if a.starts_with("kazelink://") {
            if let Some(parsed) = parse_deep_link(&a) {
                deep_link_target = parsed.addr.or(Some(parsed.code));
            }
        }
    }

    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("KazeLink.Desktop.App"));
    }

    let user_data = app_data_dir();
    let _ = std::fs::create_dir_all(&user_data);
    let id = DeviceIdentity::load_or_create(&user_data.join("identity.json"))
        .unwrap_or_else(|_| DeviceIdentity::generate());
    let fp = id.fingerprint();
    let perm_id = permanent_device_id(&fp);
    let state_path = user_data.join("state.json");
    let app_state = load_state(&state_path);
    let mut update_state = load_update_state(&user_data);
    update_state.channel = UpdateChannel::from_str_lossy(&app_state.settings.update_channel);
    let hw = probe_hardware_encoders();
    let hw_encoder = hw
        .adapter_encoders
        .first()
        .cloned()
        .unwrap_or_else(|| "KazeTile 4:4:4".into());
    let bundled_donate = ensure_bundled_donate(&user_data);
    append_log("kaze-app", "INFO", &format!("Iniciando Kaze Link v{} | permanent_id={perm_id}", env!("CARGO_PKG_VERSION")));

    let rt = Arc::new(Mutex::new(AppRuntime {
        device_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-PC".into()),
        fingerprint: fp,
        permanent_id: perm_id,
        access_code: generate_access_code(),
        hw_encoder,
        state_path,
        app_state,
        user_data: user_data.clone(),
        bundled_donate,
        host_child: None,
        started_at: Instant::now(),
        update_state,
        update_manifest_url,
        update_pubkey,
    }));

    if !no_auto_check {
        let rt_upd = rt.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            loop {
                let _ = run_update_check_locked(&rt_upd).await;
                let wait = next_check_delay_with_jitter(
                    DEFAULT_CHECK_INTERVAL_SECS,
                    DEFAULT_JITTER_MAX_SECS,
                );
                tokio::time::sleep(wait).await;
            }
        });
    }

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?;
    let bound = listener.local_addr()?;
    let url = format!("http://{bound}/");
    println!("KAZE_APP_URL={url}");

    if let Some(target) = deep_link_target {
        let sig = rt.lock().await.app_state.settings.signaling_url.clone();
        let viewer = sibling_exe("kaze-viewer.exe");
        let _ = Command::new(viewer).arg(&target).arg("--signal-url").arg(&sig).spawn();
    }

    if !headless {
        let rt_exit = rt.clone();
        let profile_dir = user_data.join("ui-profile");
        let profile_open = profile_dir.clone();
        tray::spawn_tray_thread(
            url.clone(),
            logs_dir(),
            Arc::new(move |u| launch_ui_window(u, &profile_open)),
            Arc::new(move || {
                if let Ok(mut g) = rt_exit.try_lock() {
                    if let Some(mut c) = g.host_child.take() {
                        let _ = c.kill();
                    }
                }
            }),
        );
        launch_ui_window(&url, &profile_dir);
    }

    loop {
        let (stream, _) = listener.accept().await?;
        let state_ref = rt.clone();
        tokio::spawn(async move {
            let _ = handle_http(stream, state_ref).await;
        });
    }
}

fn launch_ui_window(url: &str, profile_dir: &PathBuf) {
    let _ = std::fs::create_dir_all(profile_dir);
    let edge_paths = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    for p in edge_paths {
        if std::path::Path::new(p).exists() {
            if Command::new(p)
                .arg(format!("--app={url}"))
                .arg(format!("--user-data-dir={}", profile_dir.display()))
                .arg("--window-size=1180,760")
                .arg("--no-first-run")
                .spawn()
                .is_ok()
            {
                return;
            }
        }
    }
    let _ = Command::new("explorer.exe").arg(url).spawn();
}

async fn handle_http(mut stream: TcpStream, rt: Arc<Mutex<AppRuntime>>) -> anyhow::Result<()> {
    let mut raw = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > 64 * 1024 {
            return Ok(());
        }
    };

    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut content_length = 0usize;
    let mut expect_100 = false;
    let mut host_hdr: Option<String> = None;
    let mut origin_hdr: Option<String> = None;
    for l in head.lines().skip(1) {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            } else if k.trim().eq_ignore_ascii_case("expect")
                && v.trim().eq_ignore_ascii_case("100-continue")
            {
                expect_100 = true;
            } else if k.trim().eq_ignore_ascii_case("host") {
                host_hdr = Some(v.trim().to_string());
            } else if k.trim().eq_ignore_ascii_case("origin") {
                origin_hdr = Some(v.trim().to_string());
            }
        }
    }

    let body_start = header_end + 4;
    if expect_100 && raw.len() < body_start + content_length {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
    }
    while raw.len() < body_start + content_length && content_length <= 2 * 1024 * 1024 {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&tmp[..n]);
    }
    let body_end = (body_start + content_length).min(raw.len());
    let body_bytes = &raw[body_start..body_end];

    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/");

    let local_port = stream.local_addr().map(|a| a.port()).unwrap_or(0);
    let (status, ctype, body): (&str, &str, Vec<u8>) = if !is_allowed_local_request(
        method,
        host_hdr.as_deref(),
        origin_hdr.as_deref(),
        local_port,
    ) {
        ("403 Forbidden", "text/plain", b"Forbidden: invalid Host or Origin".to_vec())
    } else if path == "/favicon.ico" {
        ("200 OK", "image/x-icon", BUNDLED_FAVICON_ICO.to_vec())
    } else if path == "/favicon.svg" {
        ("200 OK", "image/svg+xml", BUNDLED_FAVICON_SVG.to_vec())
    } else if path.starts_with("/api/") {
        handle_api(method, path, body_bytes, &rt).await
    } else if let Some((mime, bytes)) = lookup_asset(path) {
        ("200 OK", mime, bytes.to_vec())
    } else if let Some((mime, bytes)) = lookup_asset("/") {
        ("200 OK", mime, bytes.to_vec())
    } else {
        ("404 Not Found", "text/plain", b"Not found".to_vec())
    };

    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&body).await?;
    Ok(())
}

async fn handle_api(
    method: &str,
    path: &str,
    body: &[u8],
    rt: &Arc<Mutex<AppRuntime>>,
) -> (&'static str, &'static str, Vec<u8>) {
    let mut g = rt.lock().await;
    let host_running = match g.host_child.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(None) => true,
            _ => {
                g.host_child = None;
                false
            }
        },
        None => false,
    };

    match (method, path) {
        ("GET", "/api/status") => {
            let monitors = list_monitors();
            let battery = read_battery_status();
            let audio = probe_audio_devices();
            let _ = g.started_at.elapsed();
            let mut host_status = if host_running {
                read_host_status(&g.user_data).unwrap_or_default()
            } else {
                HostStatusSnapshot {
                    state: "paused".into(),
                    access_code: g.access_code.clone(),
                    permanent_id: g.permanent_id.clone(),
                    bind_port: DEFAULT_QUIC_PORT,
                    signaling_url: g.app_state.settings.signaling_url.clone(),
                    last_event: "Host pausado — clique em Ativar Host para receber conexões".into(),
                    ..Default::default()
                }
            };
            let firewall_ok = if host_running {
                host_status.firewall_rule_ok
            } else {
                check_firewall_rule_for_host(DEFAULT_QUIC_PORT)
            };
            host_status.firewall_rule_ok = firewall_ok;
            let dto = StatusDto {
                version: env!("CARGO_PKG_VERSION"),
                device_name: g.device_name.clone(),
                fingerprint: g.fingerprint.clone(),
                permanent_id: g.permanent_id.clone(),
                access_code: g.access_code.clone(),
                host_running,
                host_port: DEFAULT_QUIC_PORT,
                host_status,
                firewall_ok,
                logs_dir: logs_dir().to_string_lossy().to_string(),
                hw_encoder: g.hw_encoder.clone(),
                ram_mb: process_ram_mb(),
                cpu_pct: 0.2,
                monitors,
                battery,
                audio_render_count: audio.render_count,
                audio_capture_count: audio.capture_count,
            };
            ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap())
        }
        ("POST", "/api/code/renew") => {
            g.access_code = generate_access_code();
            if host_running {
                if let Some(mut c) = g.host_child.take() {
                    let _ = c.kill();
                }
                g.host_child = spawn_host_child(&g);
            }
            let out = serde_json::json!({ "access_code": g.access_code });
            ("200 OK", "application/json", serde_json::to_vec(&out).unwrap())
        }
        ("GET", "/api/donate") => {
            let info = load_donate_info(&g.user_data, &g.bundled_donate);
            ("200 OK", "application/json", serde_json::to_vec(&info).unwrap())
        }
        ("GET", "/api/state") => (
            "200 OK",
            "application/json",
            serde_json::to_vec(&g.app_state).unwrap(),
        ),
        ("POST", "/api/settings") => {
            if let Ok(settings) = serde_json::from_slice::<AppSettings>(body) {
                g.app_state.settings = settings;
                let _ = save_state(&g.state_path, &g.app_state);
                ("200 OK", "application/json", serde_json::to_vec(&g.app_state).unwrap())
            } else {
                ("400 Bad Request", "text/plain", b"settings invalidos".to_vec())
            }
        }
        ("POST", "/api/devices") => {
            if let Ok(req) = serde_json::from_slice::<NewDeviceReq>(body) {
                let id = generate_access_code();
                g.app_state.devices.push(MyDevice {
                    id,
                    name: req.name,
                    fingerprint: req.fingerprint,
                    host_addr: req.host_addr,
                    mac_addr: req.mac_addr,
                    allow_unattended: req.allow_unattended,
                    online: true,
                });
                let _ = save_state(&g.state_path, &g.app_state);
                ("200 OK", "application/json", serde_json::to_vec(&g.app_state).unwrap())
            } else {
                ("400 Bad Request", "text/plain", b"device invalido".to_vec())
            }
        }
        ("DELETE", p) if p.starts_with("/api/devices/") => {
            let id = &p["/api/devices/".len()..];
            g.app_state.devices.retain(|d| d.id != id);
            let _ = save_state(&g.state_path, &g.app_state);
            ("200 OK", "application/json", serde_json::to_vec(&g.app_state).unwrap())
        }
        ("POST", "/api/friends") => {
            if let Ok(req) = serde_json::from_slice::<NewFriendReq>(body) {
                let id = generate_access_code();
                g.app_state.friends.push(FriendEntry {
                    id,
                    alias: req.alias,
                    code_or_fp: req.code_or_fp,
                    last_addr: req.last_addr,
                    online: false,
                });
                let _ = save_state(&g.state_path, &g.app_state);
                ("200 OK", "application/json", serde_json::to_vec(&g.app_state).unwrap())
            } else {
                ("400 Bad Request", "text/plain", b"friend invalido".to_vec())
            }
        }
        ("DELETE", p) if p.starts_with("/api/friends/") => {
            let id = &p["/api/friends/".len()..];
            g.app_state.friends.retain(|f| f.id != id);
            let _ = save_state(&g.state_path, &g.app_state);
            ("200 OK", "application/json", serde_json::to_vec(&g.app_state).unwrap())
        }
        ("POST", "/api/wol") => {
            if let Ok(req) = serde_json::from_slice::<WolReq>(body) {
                let bcast = SocketAddr::from(([255, 255, 255, 255], 9));
                match send_wake_on_lan(&req.mac, bcast) {
                    Ok(()) => (
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&serde_json::json!({
                            "ok": true,
                            "message": format!("Magic Packet enviado para {}", req.mac)
                        }))
                        .unwrap(),
                    ),
                    Err(e) => ("400 Bad Request", "text/plain", e.to_string().into_bytes()),
                }
            } else {
                ("400 Bad Request", "text/plain", b"mac invalido".to_vec())
            }
        }
        ("POST", "/api/invite") => {
            let inv = build_share_invite(&g.access_code, &g.device_name, None);
            ("200 OK", "application/json", serde_json::to_vec(&inv).unwrap())
        }
        ("POST", "/api/host/start") => {
            if !host_running {
                g.host_child = spawn_host_child(&g);
            }
            let running = g.host_child.is_some();
            (
                "200 OK",
                "application/json",
                serde_json::to_vec(&serde_json::json!({ "running": running })).unwrap(),
            )
        }
        ("POST", "/api/host/stop") => {
            if let Some(mut c) = g.host_child.take() {
                let _ = c.kill();
            }
            (
                "200 OK",
                "application/json",
                serde_json::to_vec(&serde_json::json!({ "running": false })).unwrap(),
            )
        }
        ("POST", "/api/host/decision") => {
            if let Ok(dec) = serde_json::from_slice::<HostApprovalDecision>(body) {
                write_host_decision(&g.user_data, &dec);
                ("200 OK", "application/json", serde_json::to_vec(&serde_json::json!({ "ok": true })).unwrap())
            } else {
                ("400 Bad Request", "text/plain", b"decisao invalida".to_vec())
            }
        }
        ("POST", "/api/firewall/allow") => {
            let host_exe = sibling_exe("kaze-host.exe");
            match request_firewall_rule_elevation(&host_exe, DEFAULT_QUIC_PORT) {
                Ok(()) => (
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&serde_json::json!({
                        "ok": true,
                        "message": "Regra de firewall solicitada com sucesso."
                    }))
                    .unwrap(),
                ),
                Err(e) => ("400 Bad Request", "text/plain", e.into_bytes()),
            }
        }
        ("POST", "/api/logs/open") => {
            open_folder_in_explorer(&logs_dir());
            ("200 OK", "application/json", serde_json::to_vec(&serde_json::json!({ "ok": true })).unwrap())
        }
        ("POST", "/api/lan/scan") => {
            drop(g);
            let peers = tokio::task::spawn_blocking(|| {
                scan_lan_peers(DEFAULT_DISCOVERY_PORT, Duration::from_millis(900))
            })
            .await
            .unwrap_or_default();
            let out: Vec<serde_json::Value> = peers
                .into_iter()
                .map(|p| {
                    serde_json::json!({
                        "device_name": p.device_name,
                        "fingerprint": p.fingerprint,
                        "addr": p.addr.to_string(),
                    })
                })
                .collect();
            ("200 OK", "application/json", serde_json::to_vec(&serde_json::json!({ "peers": out })).unwrap())
        }
        ("POST", "/api/probe") => {
            let Ok(req) = serde_json::from_slice::<ProbeReq>(body) else {
                return ("400 Bad Request", "text/plain", b"alvo invalido".to_vec());
            };
            let sig_url = g.app_state.settings.signaling_url.clone();
            let my_name = g.device_name.clone();
            let my_fp = g.fingerprint.clone();
            drop(g);

            let target = req.target.trim().to_string();
            let parsed_ip: Option<SocketAddr> = target
                .parse::<SocketAddr>()
                .ok()
                .or_else(|| target.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, DEFAULT_QUIC_PORT)));

            if let Some(addr) = parsed_ip {
                match probe_direct_quic(addr, Duration::from_secs(4)).await {
                    Ok(rtt) => (
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&serde_json::json!({
                            "ok": true,
                            "mode": "direct",
                            "message": format!("Porta UDP {} acessível em {} ({:.1} ms)!", addr.port(), addr.ip(), rtt)
                        }))
                        .unwrap(),
                    ),
                    Err(msg) => (
                        "200 OK",
                        "application/json",
                        serde_json::to_vec(&serde_json::json!({
                            "ok": false,
                            "mode": "direct",
                            "message": msg
                        }))
                        .unwrap(),
                    ),
                }
            } else {
                let res = tokio::task::spawn_blocking(move || {
                    let cli = HttpSignalingClient::new(&sig_url);
                    if target.is_empty() {
                        return match cli.health() {
                            Ok(ms) => (true, format!("Sinalização online ({:.0} ms) em {sig_url}", ms)),
                            Err(e) => (false, format!("Sinalização inacessível em {sig_url}: {e}")),
                        };
                    }
                    let req = HttpResolveReq {
                        code: target.to_uppercase(),
                        client_name: my_name,
                        client_fingerprint: my_fp,
                        client_local_addrs: Vec::new(),
                        client_public_addr: None,
                    };
                    match cli.resolve_code(&req) {
                        Ok(r) if r.found => {
                            let h = r.host.unwrap();
                            (
                                true,
                                format!(
                                    "Host encontrado: {} | LAN: {:?} | Público: {:?} | NAT: {}",
                                    h.device_name, h.local_addrs, h.public_addr, h.nat_type
                                ),
                            )
                        }
                        Ok(r) if r.reason == "host_paused" => (
                            false,
                            "Host pausado no outro computador. Peça para clicar em 'Ativar Host'.".into(),
                        ),
                        Ok(r) => (
                            false,
                            format!("Código inválido ou expirado ({}).", r.reason),
                        ),
                        Err(e) => (
                            false,
                            format!("Sinalização inacessível ({e}). Verifique a URL ou use IP:porta direto."),
                        ),
                    }
                })
                .await
                .unwrap_or((false, "Falha interna ao testar sinalização".into()));

                (
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&serde_json::json!({
                        "ok": res.0,
                        "mode": "signaling",
                        "message": res.1
                    }))
                    .unwrap(),
                )
            }
        }
        ("GET", "/api/friends/inbox") => {
            let sig_url = g.app_state.settings.signaling_url.clone();
            let my_id = g.permanent_id.clone();
            drop(g);
            let res = tokio::task::spawn_blocking(move || {
                HttpSignalingClient::new(&sig_url).get_friend_inbox(&my_id)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match res {
                Ok(inbox) => {
                    if !inbox.accepted_outgoing.is_empty() {
                        let mut g2 = rt.lock().await;
                        let mut changed = false;
                        for acc in &inbox.accepted_outgoing {
                            let exists = g2
                                .app_state
                                .friends
                                .iter()
                                .any(|f| f.code_or_fp.eq_ignore_ascii_case(&acc.to_id));
                            if !exists {
                                g2.app_state.friends.push(FriendEntry {
                                    id: generate_access_code(),
                                    alias: acc.to_id.clone(),
                                    code_or_fp: acc.to_id.to_uppercase(),
                                    last_addr: None,
                                    online: true,
                                });
                                changed = true;
                            }
                        }
                        if changed {
                            let _ = save_state(&g2.state_path, &g2.app_state);
                        }
                    }
                    ("200 OK", "application/json", serde_json::to_vec(&inbox).unwrap())
                }
                Err(_) => ("200 OK", "application/json", b"{\"incoming\":[],\"accepted_outgoing\":[]}".to_vec()),
            }
        }
        ("POST", "/api/friends/request") => {
            let Ok(req) = serde_json::from_slice::<FriendReqDto>(body) else {
                return ("400 Bad Request", "text/plain", b"pedido invalido".to_vec());
            };
            let sig_url = g.app_state.settings.signaling_url.clone();
            let my_id = g.permanent_id.clone();
            let my_name = g.device_name.clone();
            drop(g);
            let res = tokio::task::spawn_blocking(move || {
                HttpSignalingClient::new(&sig_url).send_friend_request(&my_id, &my_name, &req.to_id)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match res {
                Ok(()) => ("200 OK", "application/json", b"{\"ok\":true}".to_vec()),
                Err(e) => ("400 Bad Request", "text/plain", e.into_bytes()),
            }
        }
        ("POST", "/api/friends/respond") => {
            let Ok(req) = serde_json::from_slice::<FriendRespondDto>(body) else {
                return ("400 Bad Request", "text/plain", b"resposta invalida".to_vec());
            };
            let sig_url = g.app_state.settings.signaling_url.clone();
            let my_id = g.permanent_id.clone();
            if req.accept {
                let exists = g.app_state.friends.iter().any(|f| f.code_or_fp.eq_ignore_ascii_case(&req.from_id));
                if !exists {
                    g.app_state.friends.push(FriendEntry {
                        id: generate_access_code(),
                        alias: req.from_name.clone().unwrap_or_else(|| req.from_id.clone()),
                        code_or_fp: req.from_id.to_uppercase(),
                        last_addr: None,
                        online: true,
                    });
                    let _ = save_state(&g.state_path, &g.app_state);
                }
            }
            drop(g);
            let _ = tokio::task::spawn_blocking(move || {
                HttpSignalingClient::new(&sig_url).respond_friend_request(&req.from_id, &my_id, req.accept)
            })
            .await;
            ("200 OK", "application/json", b"{\"ok\":true}".to_vec())
        }
        ("POST", "/api/presence/refresh") => {
            let sig_url = g.app_state.settings.signaling_url.clone();
            let mut ids: Vec<String> = g.app_state.friends.iter().map(|f| f.code_or_fp.clone()).collect();
            for d in &g.app_state.devices {
                if !d.fingerprint.is_empty() {
                    ids.push(d.fingerprint.clone());
                }
            }
            drop(g);
            let items = tokio::task::spawn_blocking(move || {
                HttpSignalingClient::new(&sig_url).query_presence(&ids).unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            let mut g2 = rt.lock().await;
            for item in &items {
                for f in &mut g2.app_state.friends {
                    if f.code_or_fp.eq_ignore_ascii_case(&item.permanent_id) {
                        f.online = item.online;
                        if let Some(addr) = item.public_addr.clone().or_else(|| item.local_addrs.first().cloned()) {
                            f.last_addr = Some(addr);
                        }
                    }
                }
                for d in &mut g2.app_state.devices {
                    if d.fingerprint.eq_ignore_ascii_case(&item.permanent_id) {
                        d.online = item.online;
                    }
                }
            }
            let _ = save_state(&g2.state_path, &g2.app_state);
            ("200 OK", "application/json", serde_json::to_vec(&g2.app_state).unwrap())
        }
        ("POST", "/api/viewer/connect") => {
            if let Ok(req) = serde_json::from_slice::<ConnectReq>(body) {
                let target = if let Some(parsed) = parse_deep_link(&req.target) {
                    parsed.addr.unwrap_or(parsed.code)
                } else {
                    req.target
                };
                let sig_url = g.app_state.settings.signaling_url.clone();
                let viewer_exe = sibling_exe("kaze-viewer.exe");
                append_log("kaze-app", "INFO", &format!("Abrindo viewer para '{target}' via '{sig_url}'"));
                let _ = Command::new(viewer_exe)
                    .arg(&target)
                    .arg("--signal-url")
                    .arg(&sig_url)
                    .spawn();
                (
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&serde_json::json!({ "ok": true, "target": target }))
                        .unwrap(),
                )
            } else {
                ("400 Bad Request", "text/plain", b"destino invalido".to_vec())
            }
        }
        ("GET", "/api/logs") => {
            let log_file = g.user_data.join("audit.jsonl");
            let lines: Vec<String> = std::fs::read_to_string(log_file)
                .unwrap_or_default()
                .lines()
                .rev()
                .take(40)
                .map(String::from)
                .collect();
            (
                "200 OK",
                "application/json",
                serde_json::to_vec(&serde_json::json!({ "lines": lines })).unwrap(),
            )
        }
        ("GET", "/api/update/status") => {
            let dto = build_update_dto(&g, host_running);
            ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap())
        }
        ("POST", "/api/update/channel") => {
            if let Ok(req) = serde_json::from_slice::<ChannelReq>(body) {
                let ch = UpdateChannel::from_str_lossy(&req.channel);
                g.update_state.channel = ch;
                g.update_state.etag = None;
                g.app_state.settings.update_channel = match ch {
                    UpdateChannel::Stable => "stable".into(),
                    UpdateChannel::Beta => "beta".into(),
                };
                let _ = save_state(&g.state_path, &g.app_state);
                let _ = save_update_state(&g.user_data, &g.update_state);
                let dto = build_update_dto(&g, host_running);
                ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap())
            } else {
                ("400 Bad Request", "text/plain", b"canal invalido".to_vec())
            }
        }
        ("POST", "/api/update/check") => {
            let ch = g.update_state.channel;
            let etag = g.update_state.etag.clone();
            let url = g.update_manifest_url.clone();
            let pk = g.update_pubkey.clone();
            let user_data = g.user_data.clone();
            drop(g);

            let res = tokio::task::spawn_blocking(move || {
                check_for_update(
                    env!("CARGO_PKG_VERSION"),
                    ch,
                    etag.as_deref(),
                    url.as_deref(),
                    pk.as_deref(),
                )
            })
            .await;

            let mut g2 = rt.lock().await;
            g2.update_state.last_check_unix = now_unix();
            match res {
                Ok(Ok(CheckOutcome::NotModified)) => {
                    g2.update_state.last_error = None;
                }
                Ok(Ok(CheckOutcome::UpToDate)) => {
                    g2.update_state.available = None;
                    g2.update_state.last_error = None;
                }
                Ok(Ok(CheckOutcome::UpdateAvailable { manifest, etag })) => {
                    g2.update_state.available = Some(manifest);
                    if let Some(t) = etag {
                        g2.update_state.etag = Some(t);
                    }
                    g2.update_state.last_error = None;
                }
                Ok(Err(e)) => {
                    g2.update_state.last_error = Some(e.to_string());
                }
                Err(e) => {
                    g2.update_state.last_error = Some(e.to_string());
                }
            }
            let _ = save_update_state(&user_data, &g2.update_state);
            let hr = g2.host_child.is_some();
            let dto = build_update_dto(&g2, hr);
            ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap())
        }
        ("POST", "/api/update/download") => {
            let Some(manifest) = g.update_state.available.clone() else {
                return ("400 Bad Request", "text/plain", b"nenhuma atualizacao disponivel".to_vec());
            };
            let allow_local = g.update_manifest_url.is_some();
            let pk = g.update_pubkey.clone();
            let user_data = g.user_data.clone();
            let updates_dir = user_data.join("updates");
            drop(g);

            let res = tokio::task::spawn_blocking(move || {
                download_and_verify_setup(&manifest, &updates_dir, allow_local, pk.as_deref())
            })
            .await;

            let mut g2 = rt.lock().await;
            match res {
                Ok(Ok(path)) => {
                    g2.update_state.downloaded_setup_path = Some(path.to_string_lossy().into_owned());
                    g2.update_state.verified = true;
                    g2.update_state.last_error = None;
                    let _ = save_update_state(&user_data, &g2.update_state);
                    let hr = g2.host_child.is_some();
                    let dto = build_update_dto(&g2, hr);
                    ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap())
                }
                Ok(Err(e)) => {
                    g2.update_state.downloaded_setup_path = None;
                    g2.update_state.verified = false;
                    g2.update_state.last_error = Some(e.to_string());
                    let _ = save_update_state(&user_data, &g2.update_state);
                    ("422 Unprocessable Entity", "text/plain", e.to_string().into_bytes())
                }
                Err(e) => ("500 Internal Server Error", "text/plain", e.to_string().into_bytes()),
            }
        }
        ("POST", "/api/update/apply") => {
            if host_running {
                return (
                    "409 Conflict",
                    "text/plain",
                    b"Sessao ativa em andamento: aguarde o encerramento ou escolha Aplicar ao fechar.".to_vec(),
                );
            }
            let Ok(req) = serde_json::from_slice::<ApplyReq>(body) else {
                return ("400 Bad Request", "text/plain", b"modo invalido".to_vec());
            };
            if req.mode == "on_exit" {
                g.update_state.apply_on_exit = true;
                let _ = save_update_state(&g.user_data, &g.update_state);
                let dto = build_update_dto(&g, false);
                return ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap());
            }
            let Some(setup_str) = g.update_state.downloaded_setup_path.clone() else {
                return ("400 Bad Request", "text/plain", b"baixe a atualizacao primeiro".to_vec());
            };
            let Some(manifest) = g.update_state.available.clone() else {
                return ("400 Bad Request", "text/plain", b"manifesto ausente".to_vec());
            };
            let install_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_else(|| PathBuf::from("."));
            let user_data = g.user_data.clone();
            let pk = g.update_pubkey.clone().unwrap_or_default();
            let helper_manifest = user_data.join("updates").join("pending-manifest.json");
            let _ = std::fs::write(&helper_manifest, serde_json::to_vec(&manifest).unwrap_or_default());
            let helper_exe = std::env::temp_dir().join("kaze-updater-helper.exe");
            let self_exe = std::env::current_exe().unwrap_or_else(|_| install_dir.join("kaze-app.exe"));
            let copy_ok = std::fs::copy(&self_exe, &helper_exe).is_ok();
            drop(g);

            if copy_ok {
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let spawn_res = Command::new(&helper_exe)
                    .arg("--apply-helper")
                    .arg(&setup_str)
                    .arg(&helper_manifest)
                    .arg(&install_dir)
                    .arg(&user_data)
                    .arg(&pk)
                    .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
                    .spawn();
                if spawn_res.is_ok() {
                    return (
                        "202 Accepted",
                        "application/json",
                        serde_json::to_vec(&serde_json::json!({
                            "applying": true,
                            "message": "Aplicando atualizacao verificada com protecao de rollback..."
                        }))
                        .unwrap(),
                    );
                }
            }
            ("500 Internal Server Error", "text/plain", b"falha ao iniciar helper de atualizacao".to_vec())
        }
        ("POST", "/api/update/dismiss-whats-new") => {
            if let Some(wn) = g.update_state.whats_new.as_mut() {
                wn.dismissed = true;
            }
            let _ = save_update_state(&g.user_data, &g.update_state);
            let dto = build_update_dto(&g, host_running);
            ("200 OK", "application/json", serde_json::to_vec(&dto).unwrap())
        }
        _ => ("404 Not Found", "text/plain", b"Not found".to_vec()),
    }
}

fn spawn_host_child(g: &AppRuntime) -> Option<Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let host_exe = sibling_exe("kaze-host.exe");
    append_log(
        "kaze-app",
        "INFO",
        &format!(
            "Iniciando kaze-host.exe | code={} | perm_id={} | signal={}",
            g.access_code, g.permanent_id, g.app_state.settings.signaling_url
        ),
    );
    Command::new(host_exe)
        .arg("--code")
        .arg(&g.access_code)
        .arg("--permanent-id")
        .arg(&g.permanent_id)
        .arg("--signal-url")
        .arg(&g.app_state.settings.signaling_url)
        .arg("--data-dir")
        .arg(&g.user_data)
        .arg("--owner-hold-ms")
        .arg(g.app_state.settings.owner_hold_ms.to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()
}

fn build_update_dto(g: &AppRuntime, session_active: bool) -> UpdateStatusDto {
    UpdateStatusDto {
        current_version: env!("CARGO_PKG_VERSION"),
        channel: g.update_state.channel,
        last_check_unix: g.update_state.last_check_unix,
        available: g.update_state.available.clone(),
        downloaded_verified: g.update_state.verified,
        apply_on_exit: g.update_state.apply_on_exit,
        whats_new: g.update_state.whats_new.clone(),
        last_rollback: g.update_state.last_rollback.clone(),
        last_error: g.update_state.last_error.clone(),
        session_active,
    }
}

async fn run_update_check_locked(rt: &Arc<Mutex<AppRuntime>>) {
    let (ch, etag, url, pk, user_data) = {
        let g = rt.lock().await;
        (
            g.update_state.channel,
            g.update_state.etag.clone(),
            g.update_manifest_url.clone(),
            g.update_pubkey.clone(),
            g.user_data.clone(),
        )
    };
    let res = tokio::task::spawn_blocking(move || {
        check_for_update(
            env!("CARGO_PKG_VERSION"),
            ch,
            etag.as_deref(),
            url.as_deref(),
            pk.as_deref(),
        )
    })
    .await;

    let mut g = rt.lock().await;
    g.update_state.last_check_unix = now_unix();
    if let Ok(Ok(CheckOutcome::UpdateAvailable { manifest, etag })) = res {
        g.update_state.available = Some(manifest);
        if let Some(t) = etag {
            g.update_state.etag = Some(t);
        }
    }
    let _ = save_update_state(&user_data, &g.update_state);
}

#[allow(dead_code)]
fn _unused_dur(_: Duration) {}

/// Proteção contra DNS Rebinding e CSRF na API HTTP local do `kaze-app`.
pub fn is_allowed_local_request(
    method: &str,
    host: Option<&str>,
    origin: Option<&str>,
    port: u16,
) -> bool {
    let valid_h1 = format!("127.0.0.1:{port}");
    let valid_h2 = format!("localhost:{port}");
    if let Some(h) = host {
        if !h.eq_ignore_ascii_case(&valid_h1) && !h.eq_ignore_ascii_case(&valid_h2) {
            return false;
        }
    }
    if method != "GET" && method != "HEAD" {
        if let Some(o) = origin {
            let valid_o1 = format!("http://127.0.0.1:{port}");
            let valid_o2 = format!("http://localhost:{port}");
            if !o.eq_ignore_ascii_case(&valid_o1) && !o.eq_ignore_ascii_case(&valid_o2) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_rejects_dns_rebinding_and_csrf_origins() {
        assert!(is_allowed_local_request(
            "POST",
            Some("127.0.0.1:45950"),
            Some("http://127.0.0.1:45950"),
            45950
        ));
        assert!(!is_allowed_local_request(
            "GET",
            Some("evil.com:45950"),
            None,
            45950
        ));
        assert!(!is_allowed_local_request(
            "POST",
            Some("127.0.0.1:45950"),
            Some("https://evil.com"),
            45950
        ));
    }
}
