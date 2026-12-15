#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Viewer nativo leve do Kaze Link (Win32, zero console):
//! - Abre IMEDIATAMENTE com estado visual ("Conectando...", erros claros na UI, botão Tentar novamente)
//! - Resolve código via Cloudflare Workers HTTPS + STUN + UDP hole punching bilateral OU IP:porta direto
//! - Barra superior de controles reais (Qualidade, FPS, Monitor, Áudio, Controle, HUD, Desconectar)
//! - Logs gravados em %APPDATA%\KazeLink\logs\kaze-viewer.log

use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kaze_codec::HybridVideoDecoder;
use kaze_crypto::DeviceIdentity;
use kaze_features::runtime_ipc::append_log;
use kaze_features::social::{app_data_dir, load_state, parse_deep_link};
use kaze_input::normalize_abs_coords;
use kaze_net::{
    connect_quic_client, connect_quic_with_socket, decode_datagram, punch_udp_hole,
    recv_control_msg, recv_video_from_uni, scan_lan_peers, send_control_msg, InboundDatagram,
    LatestVideoRxMailbox, VideoChunkReassembler, DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT,
};
use kaze_proto::{
    ControlMessage, ControlOwnerState, FpsTarget, InputDatagram, InputEvent, MonitorDescriptor,
    MouseBtn, PermissionSet, PriorityMode, QualityPreset, PROTOCOL_VERSION,
};
use kaze_signaling::{
    discover_lan_ipv4s, discover_public_addr_and_nat, HttpResolveReq, HttpSignalingClient,
    DEFAULT_SIGNALING_URL,
};
use tokio::sync::mpsc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, StretchDIBits, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, LoadCursorW, LoadIconW,
    PeekMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, ICON_BIG,
    ICON_SMALL, IDC_ARROW, MSG, PM_REMOVE, SW_SHOW, WM_DESTROY, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETICON, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const TOOLBAR_H: i32 = 40;

#[derive(Clone)]
enum UiPhase {
    Connecting { detail: String },
    Connected,
    Error { title: String, detail: String },
}

#[derive(Clone, Copy)]
struct ToolbarButton {
    id: &'static str,
    x0: i32,
    x1: i32,
}

struct ViewerShared {
    target_raw: String,
    signal_url: String,
    phase: Mutex<UiPhase>,
    conn: Mutex<Option<quinn::Connection>>,
    ctrl_tx: Mutex<Option<mpsc::UnboundedSender<ControlMessage>>>,
    retry_requested: AtomicBool,
    running: AtomicBool,
    epoch: Instant,
    seq: AtomicU64,
    framebuffer: Mutex<Option<(u32, u32, Vec<u8>)>>,
    last_rtt_us: AtomicU64,
    fps: AtomicU64,
    control_state: Mutex<ControlOwnerState>,
    monitors: Mutex<Vec<MonitorDescriptor>>,
    selected_monitor: Mutex<u32>,
    quality_idx: Mutex<usize>,
    fps_60: AtomicBool,
    audio_on: AtomicBool,
    control_on: AtomicBool,
    hud_on: AtomicBool,
    remote_name: Mutex<String>,
    buttons: Mutex<Vec<ToolbarButton>>,
    retry_rect: Mutex<RECT>,
    close_rect: Mutex<RECT>,
}

impl ViewerShared {
    fn set_phase(&self, phase: UiPhase, hwnd_raw: isize) {
        *self.phase.lock().unwrap() = phase;
        unsafe {
            let _ = InvalidateRect(HWND(hwnd_raw as _), None, false);
        }
    }

    fn send_input(&self, event: InputEvent) {
        if let Some(conn) = self.conn.lock().unwrap().as_ref() {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            let ts = self.epoch.elapsed().as_micros() as u64;
            let pkt = InputDatagram {
                seq,
                client_ts_us: ts,
                event,
            };
            let _ = conn.send_datagram(Bytes::from(pkt.encode()));
        }
    }

    fn send_control(&self, msg: ControlMessage) {
        if let Some(tx) = self.ctrl_tx.lock().unwrap().as_ref() {
            let _ = tx.send(msg);
        }
    }

    fn current_quality(&self) -> (QualityPreset, &'static str) {
        match *self.quality_idx.lock().unwrap() % 5 {
            0 => (QualityPreset::Auto, "Auto"),
            1 => (QualityPreset::Hd720, "720p"),
            2 => (QualityPreset::Fhd1080, "1080p"),
            3 => (QualityPreset::Qhd2K, "2K"),
            _ => (QualityPreset::Uhd4K, "4K"),
        }
    }
}

fn parse_direct_addr(raw: &str) -> Option<SocketAddr> {
    let s = raw.trim();
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Some(sa);
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, DEFAULT_QUIC_PORT));
    }
    None
}

fn parse_cli() -> (String, String) {
    let mut target = String::new();
    let mut signal_url = std::env::var("KAZE_SIGNALING_URL").unwrap_or_default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--signal-url" {
            if let Some(u) = it.next() {
                signal_url = u;
            }
        } else if target.is_empty() && !a.starts_with("--") {
            target = a;
        }
    }
    if signal_url.trim().is_empty() {
        let st = load_state(&app_data_dir().join("state.json"));
        signal_url = st.settings.signaling_url;
    }
    if signal_url.trim().is_empty() {
        signal_url = DEFAULT_SIGNALING_URL.to_string();
    }
    (target, signal_url)
}

fn main() -> anyhow::Result<()> {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("KazeLink.Desktop.App"));
    }

    let (raw_target, signal_url) = parse_cli();
    let clean_target = if let Some(parsed) = parse_deep_link(&raw_target) {
        parsed.addr.unwrap_or(parsed.code)
    } else {
        raw_target.trim().to_string()
    };

    append_log(
        "kaze-viewer",
        "INFO",
        &format!("Abrindo Viewer | target='{clean_target}' | signal='{signal_url}'"),
    );

    let shared = Arc::new(ViewerShared {
        target_raw: clean_target.clone(),
        signal_url,
        phase: Mutex::new(UiPhase::Connecting {
            detail: if clean_target.is_empty() {
                "Procurando hosts Kaze Link na rede local...".into()
            } else {
                format!("Preparando conexão com {clean_target}...")
            },
        }),
        conn: Mutex::new(None),
        ctrl_tx: Mutex::new(None),
        retry_requested: AtomicBool::new(false),
        running: AtomicBool::new(true),
        epoch: Instant::now(),
        seq: AtomicU64::new(0),
        framebuffer: Mutex::new(None),
        last_rtt_us: AtomicU64::new(0),
        fps: AtomicU64::new(0),
        control_state: Mutex::new(ControlOwnerState::RemoteActive),
        monitors: Mutex::new(Vec::new()),
        selected_monitor: Mutex::new(0),
        quality_idx: Mutex::new(0),
        fps_60: AtomicBool::new(true),
        audio_on: AtomicBool::new(true),
        control_on: AtomicBool::new(true),
        hud_on: AtomicBool::new(true),
        remote_name: Mutex::new(clean_target.clone()),
        buttons: Mutex::new(Vec::new()),
        retry_rect: Mutex::new(RECT::default()),
        close_rect: Mutex::new(RECT::default()),
    });

    // 1) Abre a janela IMEDIATAMENTE na tela
    let hwnd = unsafe { create_native_window(shared.clone())? };
    let hwnd_raw = hwnd.0 as isize;

    // 2) Thread de rede/conexão/streaming em segundo plano
    let net_shared = shared.clone();
    std::thread::Builder::new()
        .name("kaze-viewer-net".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread().enable_all().build() else {
                return;
            };
            rt.block_on(async move {
                loop {
                    if !net_shared.running.load(Ordering::Relaxed) {
                        break;
                    }
                    net_shared.retry_requested.store(false, Ordering::SeqCst);
                    run_connection_cycle(net_shared.clone(), hwnd_raw).await;

                    // Aguarda usuário clicar em "Tentar novamente" ou fechar janela
                    while net_shared.running.load(Ordering::Relaxed)
                        && !net_shared.retry_requested.load(Ordering::Relaxed)
                    {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                }
            });
        })?;

    // 3) Loop de mensagens Win32
    unsafe {
        let mut msg = MSG::default();
        let mut title_tick = Instant::now();
        while shared.running.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    shared.running.store(false, Ordering::SeqCst);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if title_tick.elapsed() >= Duration::from_millis(500) {
                let phase = shared.phase.lock().unwrap().clone();
                let title_str = match phase {
                    UiPhase::Connecting { .. } => {
                        format!("Kaze Link Viewer — Conectando ({})...", shared.target_raw)
                    }
                    UiPhase::Error { .. } => "Kaze Link Viewer — Falha na conexão".to_string(),
                    UiPhase::Connected => {
                        let fps = shared.fps.load(Ordering::Relaxed);
                        let rtt_ms = shared.last_rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
                        let rname = shared.remote_name.lock().unwrap().clone();
                        let st_txt = match *shared.control_state.lock().unwrap() {
                            ControlOwnerState::RemoteActive => "Você no controle".to_string(),
                            ControlOwnerState::OwnerPriority { remaining_ms } => {
                                format!("Dono assumiu ({:.1}s)", remaining_ms as f64 / 1000.0)
                            }
                            ControlOwnerState::ViewOnly => "Somente visualização".to_string(),
                        };
                        format!("Kaze Link · {rname} | {fps} FPS | {rtt_ms:.1} ms | {st_txt}")
                    }
                };
                let title_w: Vec<u16> = title_str.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = SetWindowTextW(hwnd, PCWSTR(title_w.as_ptr()));
                title_tick = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    if let Some(c) = shared.conn.lock().unwrap().take() {
        c.close(0u32.into(), b"viewer-closed");
    }
    Ok(())
}

async fn establish_quic_connection(
    shared: &Arc<ViewerShared>,
    hwnd_raw: isize,
    id: &DeviceIdentity,
) -> Result<(quinn::Endpoint, quinn::Connection), (String, String)> {
    let target = shared.target_raw.trim();

    // Caso 1: IP:porta ou IP direto
    if let Some(direct_addr) = parse_direct_addr(target) {
        shared.set_phase(
            UiPhase::Connecting {
                detail: format!("Conectando diretamente em {direct_addr} via QUIC..."),
            },
            hwnd_raw,
        );
        append_log("kaze-viewer", "INFO", &format!("Tentando conexão direta em {direct_addr}"));
        return match tokio::time::timeout(Duration::from_secs(7), connect_quic_client(direct_addr)).await {
            Ok(Ok(res)) => Ok(res),
            Ok(Err(e)) => Err((
                "Conexão direta falhou".into(),
                format!(
                    "Não foi possível conectar em {direct_addr}: {e}\nVerifique se o Host está ativo no outro PC e se o Firewall libera UDP {}.",
                    direct_addr.port()
                ),
            )),
            Err(_) => Err((
                "Tempo esgotado (timeout)".into(),
                format!(
                    "Nenhuma resposta de {direct_addr} após 7 s.\nCausas comuns: Host pausado no outro computador, Firewall do Windows bloqueando UDP {} ou roteador sem encaminhamento de porta.",
                    direct_addr.port()
                ),
            )),
        };
    }

    // Caso 2: Vazio -> descoberta automática na LAN
    if target.is_empty() {
        shared.set_phase(
            UiPhase::Connecting {
                detail: "Procurando hosts Kaze Link na rede local (UDP 45890)...".into(),
            },
            hwnd_raw,
        );
        let peers = tokio::task::spawn_blocking(|| {
            scan_lan_peers(DEFAULT_DISCOVERY_PORT, Duration::from_millis(1200))
        })
        .await
        .unwrap_or_default();
        let Some(p) = peers.first() else {
            return Err((
                "Nenhum host encontrado na rede local".into(),
                "Ative o Host no outro computador ou informe o código de acesso / IP:porta.".into(),
            ));
        };
        return tokio::time::timeout(Duration::from_secs(6), connect_quic_client(p.addr))
            .await
            .map_err(|_| ("Tempo esgotado na LAN".into(), format!("Host {} não respondeu em {}.", p.device_name, p.addr)))?
            .map_err(|e| ("Erro QUIC na LAN".into(), e.to_string()));
    }

    // Caso 3: Código de acesso ou ID permanente -> Sinalização HTTPS + STUN + UDP Hole Punching
    shared.set_phase(
        UiPhase::Connecting {
            detail: format!("Descobrindo NAT/STUN e consultando código {target}..."),
        },
        hwnd_raw,
    );

    let std_sock = StdUdpSocket::bind("0.0.0.0:0").map_err(|e| {
        ("Erro ao abrir porta UDP local".into(), e.to_string())
    })?;
    let local_port = std_sock.local_addr().map(|a| a.port()).unwrap_or(0);
    let lan_addrs: Vec<String> = discover_lan_ipv4s()
        .into_iter()
        .map(|ip| format!("{ip}:{local_port}"))
        .collect();

    let sock_for_stun = std_sock.try_clone().map_err(|e| ("Erro socket".into(), e.to_string()))?;
    let nat = tokio::task::spawn_blocking(move || {
        discover_public_addr_and_nat(&sock_for_stun, Duration::from_millis(1200))
    })
    .await
    .map_err(|e| ("Erro STUN".into(), e.to_string()))?;

    append_log(
        "kaze-viewer",
        "INFO",
        &format!(
            "STUN cliente | public={:?} | nat={} | lan={:?}",
            nat.public_addr, nat.nat_type, lan_addrs
        ),
    );

    let sig_url = shared.signal_url.clone();
    let req = HttpResolveReq {
        code: target.to_uppercase(),
        client_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Viewer".into()),
        client_fingerprint: id.fingerprint(),
        client_local_addrs: lan_addrs,
        client_public_addr: nat.public_addr.map(|a| a.to_string()),
    };

    let resolved = tokio::task::spawn_blocking(move || {
        let cli = HttpSignalingClient::new(&sig_url);
        cli.resolve_code(&req)
    })
    .await
    .map_err(|e| ("Erro interno de sinalização".into(), e.to_string()))?
    .map_err(|e| {
        append_log("kaze-viewer", "ERROR", &format!("Sinalização falhou: {e}"));
        (
            "Servidor de sinalização inacessível".into(),
            format!(
                "Não foi possível consultar {} ({e}).\nVerifique sua internet, publique o Worker Cloudflare (workers/kaze-signaling) ou conecte por IP:porta direto.",
                shared.signal_url
            ),
        )
    })?;

    if !resolved.found {
        let (t, d) = match resolved.reason.as_str() {
            "host_paused" => (
                "Host pausado no computador remoto".into(),
                format!(
                    "O computador {} está online, mas com o Host pausado. Clique em 'Ativar Host' no outro dispositivo.",
                    resolved.device_name.unwrap_or_else(|| target.to_string())
                ),
            ),
            "expired" => (
                "Código expirado".into(),
                "O código de acesso expirou. Clique em 'Renovar' no computador remoto e tente novamente.".into(),
            ),
            _ => (
                "Código inválido ou não encontrado".into(),
                format!("Nenhum host ativo encontrado para o código '{target}'. Confira se o Host está ligado e conectado à mesma URL de sinalização."),
            ),
        };
        return Err((t, d));
    }

    let host = resolved.host.ok_or_else(|| ("Resposta incompleta".into(), "Servidor não retornou dados do host.".into()))?;
    *shared.remote_name.lock().unwrap() = host.device_name.clone();

    append_log(
        "kaze-viewer",
        "INFO",
        &format!(
            "Código resolvido: host={} | lan={:?} | public={:?} | host_nat={}",
            host.device_name, host.local_addrs, host.public_addr, host.nat_type
        ),
    );

    // 1) Tenta endereços LAN primeiro (se estiverem na mesma rede, conecta em < 5 ms!)
    for lan_s in &host.local_addrs {
        if let Ok(addr) = lan_s.parse::<SocketAddr>() {
            shared.set_phase(
                UiPhase::Connecting {
                    detail: format!("Tentando LAN direta com {} ({addr})...", host.device_name),
                },
                hwnd_raw,
            );
            if let Ok(Ok(res)) = tokio::time::timeout(Duration::from_millis(1500), connect_quic_client(addr)).await {
                append_log("kaze-viewer", "INFO", &format!("Conectado via LAN direta em {addr}"));
                return Ok(res);
            }
        }
    }

    // 2) Tenta P2P Internet com UDP Hole Punching bilateral no mesmo socket
    if let Some(ref pub_s) = host.public_addr {
        if let Ok(pub_addr) = pub_s.parse::<SocketAddr>() {
            shared.set_phase(
                UiPhase::Connecting {
                    detail: format!(
                        "Perfurando NAT P2P com {} ({pub_addr})...\nSeu NAT: {} · NAT do Host: {}",
                        host.device_name, nat.nat_type, host.nat_type
                    ),
                },
                hwnd_raw,
            );
            let sock_p = std_sock.try_clone().map_err(|e| ("Erro socket".into(), e.to_string()))?;
            let _ = tokio::task::spawn_blocking(move || {
                // Aguarda um instante para o host receber o poll e disparar de volta
                punch_udp_hole(&sock_p, pub_addr, 8);
            })
            .await;

            match tokio::time::timeout(
                Duration::from_secs(8),
                connect_quic_with_socket(std_sock, pub_addr),
            )
            .await
            {
                Ok(Ok(res)) => {
                    append_log("kaze-viewer", "INFO", &format!("Conectado via P2P Internet em {pub_addr}"));
                    return Ok(res);
                }
                Ok(Err(e)) => {
                    return Err((
                        "Falha P2P pela internet".into(),
                        format!(
                            "Não foi possível estabelecer QUIC P2P com {} ({pub_addr}): {e}\nSeu NAT: {} | NAT do Host: {}.\nSe ambos forem NAT Simétrico/CGNAT, libere UDP 45891 no roteador do host ou use um relay UDP.",
                            host.device_name, nat.nat_type, host.nat_type
                        ),
                    ));
                }
                Err(_) => {
                    return Err((
                        "Timeout P2P (Firewall ou CGNAT bloqueando)".into(),
                        format!(
                            "Host {} encontrado em {pub_addr}, mas os pacotes UDP não atravessaram.\nSeu NAT: {} | NAT do Host: {}.\nVerifique: (1) Regra de Firewall UDP 45891 no host; (2) Se CGNAT simétrico nos dois lados, faça port-forward UDP 45891 no roteador do host.",
                            host.device_name, nat.nat_type, host.nat_type
                        ),
                    ));
                }
            }
        }
    }

    Err((
        "Endereço público do host indisponível".into(),
        "O host não conseguiu descobrir seu IP público via STUN (UDP bloqueado na rede do host).".into(),
    ))
}

async fn run_connection_cycle(shared: Arc<ViewerShared>, hwnd_raw: isize) {
    let id = DeviceIdentity::load_or_create(&app_data_dir().join("identity.json"))
        .unwrap_or_else(|_| DeviceIdentity::generate());

    let (endpoint, conn) = match establish_quic_connection(&shared, hwnd_raw, &id).await {
        Ok(pair) => pair,
        Err((title, detail)) => {
            append_log("kaze-viewer", "ERROR", &format!("{title}: {detail}"));
            shared.set_phase(UiPhase::Error { title, detail }, hwnd_raw);
            return;
        }
    };

    shared.set_phase(
        UiPhase::Connecting {
            detail: "Conectado via QUIC E2EE — aguardando aprovação no computador remoto...".into(),
        },
        hwnd_raw,
    );

    let (mut send, mut recv) = match conn.open_bi().await {
        Ok(s) => s,
        Err(e) => {
            shared.set_phase(
                UiPhase::Error {
                    title: "Erro ao abrir canal de controle".into(),
                    detail: e.to_string(),
                },
                hwnd_raw,
            );
            return;
        }
    };

    let my_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Viewer".into());
    if let Err(e) = send_control_msg(
        &mut send,
        &ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            device_name: my_name,
            fingerprint: id.fingerprint(),
        },
    )
    .await
    {
        shared.set_phase(
            UiPhase::Error {
                title: "Falha no handshake".into(),
                detail: e.to_string(),
            },
            hwnd_raw,
        );
        return;
    }

    match recv_control_msg(&mut recv).await {
        Ok(ControlMessage::Hello { device_name, .. }) => {
            *shared.remote_name.lock().unwrap() = device_name;
        }
        Ok(ControlMessage::Disconnect { reason }) => {
            shared.set_phase(
                UiPhase::Error {
                    title: "Conexão recusada".into(),
                    detail: reason,
                },
                hwnd_raw,
            );
            return;
        }
        Err(e) => {
            shared.set_phase(
                UiPhase::Error {
                    title: "Host encerrou durante aprovação".into(),
                    detail: format!("O computador remoto recusou ou fechou a sessão ({e})."),
                },
                hwnd_raw,
            );
            return;
        }
        _ => {}
    }

    if let Ok(ControlMessage::MonitorList(mons)) = recv_control_msg(&mut recv).await {
        *shared.monitors.lock().unwrap() = mons;
    }

    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<ControlMessage>();
    *shared.conn.lock().unwrap() = Some(conn.clone());
    *shared.ctrl_tx.lock().unwrap() = Some(ctrl_tx);
    shared.set_phase(UiPhase::Connected, hwnd_raw);
    append_log("kaze-viewer", "INFO", "Sessão ativa e aprovada.");

    let session_alive = Arc::new(AtomicBool::new(true));

    // Task de envio de comandos de controle (Qualidade, FPS, Monitor, Permissões, Disconnect)
    let alive_send = session_alive.clone();
    let send_task = tokio::spawn(async move {
        while alive_send.load(Ordering::Relaxed) {
            match ctrl_rx.recv().await {
                Some(msg) => {
                    let is_disc = matches!(msg, ControlMessage::Disconnect { .. });
                    let _ = send_control_msg(&mut send, &msg).await;
                    if is_disc {
                        alive_send.store(false, Ordering::SeqCst);
                        break;
                    }
                }
                None => break,
            }
        }
    });

    // Task de leitura de mensagens de controle vindas do Host (OwnerStateChanged, Disconnect)
    let sh_ctrl = shared.clone();
    let alive_recv = session_alive.clone();
    let recv_task = tokio::spawn(async move {
        while alive_recv.load(Ordering::Relaxed) {
            match recv_control_msg(&mut recv).await {
                Ok(ControlMessage::OwnerStateChanged(st)) => {
                    *sh_ctrl.control_state.lock().unwrap() = st;
                    unsafe {
                        let _ = InvalidateRect(HWND(hwnd_raw as _), None, false);
                    }
                }
                Ok(ControlMessage::Disconnect { reason }) => {
                    alive_recv.store(false, Ordering::SeqCst);
                    sh_ctrl.set_phase(
                        UiPhase::Error {
                            title: "Sessão encerrada pelo host".into(),
                            detail: reason,
                        },
                        hwnd_raw,
                    );
                    break;
                }
                Err(_) => {
                    alive_recv.store(false, Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
    });

    let mailbox = Arc::new(LatestVideoRxMailbox::new());

    // Task de datagramas (InputAck + deltas pequenos KazeTileLz4)
    let conn_d = conn.clone();
    let mb_d = mailbox.clone();
    let sh_d = shared.clone();
    let alive_d = session_alive.clone();
    let dgram_task = tokio::spawn(async move {
        let mut reassembler = VideoChunkReassembler::new();
        while alive_d.load(Ordering::Relaxed) && sh_d.running.load(Ordering::Relaxed) {
            match conn_d.read_datagram().await {
                Ok(bytes) => {
                    if let Ok(Some(msg)) = decode_datagram(&bytes, &mut reassembler) {
                        match msg {
                            InboundDatagram::Video(vf) => mb_d.push_latest(vf),
                            InboundDatagram::InputAck(ack) => {
                                let now = sh_d.epoch.elapsed().as_micros() as u64;
                                let rtt = now.saturating_sub(ack.echo_client_ts_us);
                                sh_d.last_rtt_us.store(rtt, Ordering::Relaxed);
                                *sh_d.control_state.lock().unwrap() = ack.control_state;
                            }
                            InboundDatagram::Input(_) | InboundDatagram::Audio(_) => {}
                        }
                    }
                }
                Err(_) => {
                    alive_d.store(false, Ordering::SeqCst);
                    break;
                }
            }
        }
    });

    // Task de streams unidirecionais (H.264 / keyframes)
    let conn_u = conn.clone();
    let mb_u = mailbox.clone();
    let sh_u = shared.clone();
    let alive_u = session_alive.clone();
    let uni_task = tokio::spawn(async move {
        while alive_u.load(Ordering::Relaxed) && sh_u.running.load(Ordering::Relaxed) {
            match conn_u.accept_uni().await {
                Ok(recv_u) => {
                    let mb_inner = mb_u.clone();
                    tokio::spawn(async move {
                        if let Ok(vf) = recv_video_from_uni(recv_u).await {
                            mb_inner.push_latest(vf);
                        }
                    });
                }
                Err(_) => {
                    alive_u.store(false, Ordering::SeqCst);
                    break;
                }
            }
        }
    });

    // Thread de decodificação de vídeo
    let mb_dec = mailbox.clone();
    let sh_dec = shared.clone();
    let alive_dec = session_alive.clone();
    let dec_handle = std::thread::spawn(move || {
        let mut decoder = HybridVideoDecoder::new();
        let mut frame_counter = 0u64;
        let mut fps_timer = Instant::now();
        while alive_dec.load(Ordering::Relaxed) && sh_dec.running.load(Ordering::Relaxed) {
            if let Some(vf) = mb_dec.take_latest() {
                if let Ok(Some(pixels)) =
                    decoder.decode(vf.codec, vf.width as u32, vf.height as u32, &vf.payload)
                {
                    *sh_dec.framebuffer.lock().unwrap() =
                        Some((vf.width as u32, vf.height as u32, pixels.to_vec()));
                    frame_counter += 1;
                    unsafe {
                        let _ = InvalidateRect(HWND(hwnd_raw as _), None, false);
                    }
                }
                if fps_timer.elapsed() >= Duration::from_secs(1) {
                    sh_dec.fps.store(frame_counter, Ordering::Relaxed);
                    frame_counter = 0;
                    fps_timer = Instant::now();
                }
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    });

    while session_alive.load(Ordering::Relaxed) && shared.running.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    session_alive.store(false, Ordering::SeqCst);
    *shared.conn.lock().unwrap() = None;
    *shared.ctrl_tx.lock().unwrap() = None;
    conn.close(0u32.into(), b"session-end");
    send_task.abort();
    recv_task.abort();
    dgram_task.abort();
    uni_task.abort();
    let _ = dec_handle.join();
    drop(endpoint);

    if shared.running.load(Ordering::Relaxed) {
        let cur = shared.phase.lock().unwrap().clone();
        if matches!(cur, UiPhase::Connected) {
            shared.set_phase(
                UiPhase::Error {
                    title: "Desconectado".into(),
                    detail: "A sessão foi encerrada. Clique em 'Tentar novamente' para reconectar.".into(),
                },
                hwnd_raw,
            );
        }
    }
}

unsafe fn create_native_window(shared: Arc<ViewerShared>) -> anyhow::Result<HWND> {
    let hinstance = GetModuleHandleW(None)?;
    let class_name = w!("KazeLinkViewerClassV2");
    let icon = LoadIconW(hinstance, PCWSTR(1 as _)).ok();
    let cursor = LoadCursorW(None, IDC_ARROW).ok();

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hIcon: icon.unwrap_or_default(),
        hCursor: cursor.unwrap_or_default(),
        lpszClassName: class_name,
        ..Default::default()
    };
    RegisterClassW(&wc);

    let hwnd = CreateWindowExW(
        Default::default(),
        class_name,
        w!("Kaze Link Viewer — Conectando..."),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        100,
        80,
        1280,
        780,
        None,
        None,
        hinstance,
        None,
    )?;

    if let Some(ic) = icon {
        SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(ic.0 as isize));
        SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(ic.0 as isize));
    }

    let raw_ptr = Arc::into_raw(shared) as isize;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr);
    let _ = ShowWindow(hwnd, SW_SHOW);
    Ok(hwnd)
}

unsafe fn draw_box_button(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    rect: RECT,
    bg_rgb: u32,
    fg_rgb: u32,
    label: &str,
) {
    let br = CreateSolidBrush(COLORREF(bg_rgb));
    FillRect(hdc, &rect, br);
    let _ = DeleteObject(br);
    SetTextColor(hdc, COLORREF(fg_rgb));
    let mut r = rect;
    let mut wtxt: Vec<u16> = label.encode_utf16().collect();
    DrawTextW(hdc, &mut wtxt, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
}

fn pt_in_rect(x: i32, y: i32, r: RECT) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        as *const ViewerShared;

    if !ptr.is_null() {
        let shared = &*ptr;
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let win_w = (rc.right - rc.left).max(1);
                let win_h = (rc.bottom - rc.top).max(1);

                // Fundo Obsidian Ink (#080B10 -> BGR 0x00100B08)
                let bg_brush = CreateSolidBrush(COLORREF(0x0010_0B08));
                FillRect(hdc, &rc, bg_brush);
                let _ = DeleteObject(bg_brush);

                SetBkMode(hdc, TRANSPARENT);
                let font = CreateFontW(
                    -14, 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, 0, 0, w!("Segoe UI"),
                );
                let old_font = SelectObject(hdc, font);

                let phase = shared.phase.lock().unwrap().clone();
                match phase {
                    UiPhase::Connecting { detail } => {
                        let card = RECT {
                            left: (win_w / 2 - 280).max(20),
                            top: (win_h / 2 - 90).max(20),
                            right: (win_w / 2 + 280).min(win_w - 20),
                            bottom: (win_h / 2 + 90).min(win_h - 20),
                        };
                        let card_br = CreateSolidBrush(COLORREF(0x001B_120D));
                        FillRect(hdc, &card, card_br);
                        let _ = DeleteObject(card_br);

                        SetTextColor(hdc, COLORREF(0x00E8_C85B)); // --accent #5BC8E8
                        let mut tr = RECT { left: card.left + 20, top: card.top + 22, right: card.right - 20, bottom: card.top + 52 };
                        let mut t: Vec<u16> = "KAZE LINK · CONECTANDO...".encode_utf16().collect();
                        DrawTextW(hdc, &mut t, &mut tr, DT_CENTER | DT_SINGLELINE);

                        SetTextColor(hdc, COLORREF(0x00E9_EFF2));
                        let mut dr = RECT { left: card.left + 24, top: card.top + 64, right: card.right - 24, bottom: card.bottom - 20 };
                        let mut d: Vec<u16> = detail.encode_utf16().collect();
                        DrawTextW(hdc, &mut d, &mut dr, DT_CENTER | DT_WORDBREAK);
                    }
                    UiPhase::Error { title, detail } => {
                        let card = RECT {
                            left: (win_w / 2 - 320).max(20),
                            top: (win_h / 2 - 125).max(20),
                            right: (win_w / 2 + 320).min(win_w - 20),
                            bottom: (win_h / 2 + 125).min(win_h - 20),
                        };
                        let card_br = CreateSolidBrush(COLORREF(0x001B_120D));
                        FillRect(hdc, &card, card_br);
                        let _ = DeleteObject(card_br);

                        SetTextColor(hdc, COLORREF(0x0078_74F2)); // --danger #F27478
                        let mut tr = RECT { left: card.left + 20, top: card.top + 20, right: card.right - 20, bottom: card.top + 50 };
                        let mut t: Vec<u16> = title.encode_utf16().collect();
                        DrawTextW(hdc, &mut t, &mut tr, DT_CENTER | DT_SINGLELINE);

                        SetTextColor(hdc, COLORREF(0x00C8_B4A6));
                        let mut dr = RECT { left: card.left + 24, top: card.top + 58, right: card.right - 24, bottom: card.bottom - 64 };
                        let mut d: Vec<u16> = detail.encode_utf16().collect();
                        DrawTextW(hdc, &mut d, &mut dr, DT_CENTER | DT_WORDBREAK);

                        let r_retry = RECT {
                            left: win_w / 2 - 155,
                            top: card.bottom - 52,
                            right: win_w / 2 - 10,
                            bottom: card.bottom - 18,
                        };
                        let r_close = RECT {
                            left: win_w / 2 + 10,
                            top: card.bottom - 52,
                            right: win_w / 2 + 155,
                            bottom: card.bottom - 18,
                        };
                        *shared.retry_rect.lock().unwrap() = r_retry;
                        *shared.close_rect.lock().unwrap() = r_close;
                        draw_box_button(hdc, r_retry, 0x00E8_C85B, 0x001B_1305, "Tentar novamente");
                        draw_box_button(hdc, r_close, 0x0029_1C14, 0x00E9_EFF2, "Fechar");
                    }
                    UiPhase::Connected => {
                        // Barra superior de controles
                        let bar = RECT { left: 0, top: 0, right: win_w, bottom: TOOLBAR_H };
                        let bar_br = CreateSolidBrush(COLORREF(0x001B_120D));
                        FillRect(hdc, &bar, bar_br);
                        let _ = DeleteObject(bar_br);

                        let (_, q_label) = shared.current_quality();
                        let fps_label = if shared.fps_60.load(Ordering::Relaxed) { "60 FPS" } else { "30 FPS" };
                        let mon_idx = *shared.selected_monitor.lock().unwrap();
                        let mon_cnt = shared.monitors.lock().unwrap().len().max(1);
                        let mon_label = format!("Mon {}/{}", mon_idx + 1, mon_cnt);
                        let aud_label = if shared.audio_on.load(Ordering::Relaxed) { "Áudio: ON" } else { "Áudio: OFF" };
                        let ctl_label = if shared.control_on.load(Ordering::Relaxed) { "Controle: ON" } else { "Só Ver" };
                        let hud_label = if shared.hud_on.load(Ordering::Relaxed) { "HUD: ON" } else { "HUD: OFF" };

                        let specs: [(&str, String, u32, u32); 7] = [
                            ("quality", format!("Qual: {q_label}"), 0x0029_1C14, 0x00E8_C85B),
                            ("fps", fps_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                            ("monitor", mon_label, 0x0029_1C14, 0x00E9_EFF2),
                            ("audio", aud_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                            ("control", ctl_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                            ("hud", hud_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                            ("disconnect", "Desconectar".to_string(), 0x0052_42C8, 0x00FF_FFFF),
                        ];

                        let mut btns = Vec::new();
                        let mut x = 10;
                        for (id, label, bg, fg) in &specs {
                            let w_btn = (label.len() as i32 * 8 + 20).max(76);
                            let r = RECT { left: x, top: 6, right: x + w_btn, bottom: TOOLBAR_H - 6 };
                            draw_box_button(hdc, r, *bg, *fg, label);
                            btns.push(ToolbarButton { id, x0: r.left, x1: r.right });
                            x += w_btn + 8;
                        }
                        *shared.buttons.lock().unwrap() = btns;

                        // Frame remoto abaixo da barra
                        let vid_h = (win_h - TOOLBAR_H).max(1);
                        let fb = shared.framebuffer.lock().unwrap();
                        if let Some((w, h, ref pixels)) = *fb {
                            let bmi = BITMAPINFO {
                                bmiHeader: BITMAPINFOHEADER {
                                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                                    biWidth: w as i32,
                                    biHeight: -(h as i32),
                                    biPlanes: 1,
                                    biBitCount: 32,
                                    biCompression: BI_RGB.0,
                                    ..Default::default()
                                },
                                ..Default::default()
                            };
                            StretchDIBits(
                                hdc,
                                0,
                                TOOLBAR_H,
                                win_w,
                                vid_h,
                                0,
                                0,
                                w as i32,
                                h as i32,
                                Some(pixels.as_ptr() as *const _),
                                &bmi,
                                DIB_RGB_COLORS,
                                SRCCOPY,
                            );

                            if shared.hud_on.load(Ordering::Relaxed) {
                                let hud_r = RECT { left: 12, top: TOOLBAR_H + 10, right: 360, bottom: TOOLBAR_H + 36 };
                                let hud_br = CreateSolidBrush(COLORREF(0x001B_120D));
                                FillRect(hdc, &hud_r, hud_br);
                                let _ = DeleteObject(hud_br);
                                SetTextColor(hdc, COLORREF(0x008C_D63D));
                                let fps = shared.fps.load(Ordering::Relaxed);
                                let rtt = shared.last_rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
                                let mut txt: Vec<u16> = format!(" {w}x{h} · {fps} FPS · Input {rtt:.1} ms ")
                                    .encode_utf16()
                                    .collect();
                                let mut tr = hud_r;
                                DrawTextW(hdc, &mut txt, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                            }
                        } else {
                            SetTextColor(hdc, COLORREF(0x00C8_B4A6));
                            let mut mr = RECT { left: 0, top: TOOLBAR_H, right: win_w, bottom: win_h };
                            let mut t: Vec<u16> = "Conectado! Aguardando primeiro quadro de vídeo...".encode_utf16().collect();
                            DrawTextW(hdc, &mut t, &mut mr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                        }
                    }
                }

                SelectObject(hdc, old_font);
                let _ = DeleteObject(font);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) && y >= TOOLBAR_H {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let w = (rc.right - rc.left).max(1);
                    let h = (rc.bottom - rc.top - TOOLBAR_H).max(1);
                    let (xn, yn) = normalize_abs_coords(x, y - TOOLBAR_H, w, h);
                    shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let phase = shared.phase.lock().unwrap().clone();
                match phase {
                    UiPhase::Error { .. } => {
                        if pt_in_rect(x, y, *shared.retry_rect.lock().unwrap()) {
                            shared.retry_requested.store(true, Ordering::SeqCst);
                            shared.set_phase(
                                UiPhase::Connecting {
                                    detail: format!("Reconectando em {}...", shared.target_raw),
                                },
                                hwnd.0 as isize,
                            );
                        } else if pt_in_rect(x, y, *shared.close_rect.lock().unwrap()) {
                            PostQuitMessage(0);
                        }
                    }
                    UiPhase::Connected if y < TOOLBAR_H => {
                        let clicked = shared
                            .buttons
                            .lock()
                            .unwrap()
                            .iter()
                            .find(|b| x >= b.x0 && x <= b.x1)
                            .map(|b| b.id);
                        if let Some(btn) = clicked {
                            match btn {
                                "quality" => {
                                    let mut qi = shared.quality_idx.lock().unwrap();
                                    *qi = (*qi + 1) % 5;
                                    drop(qi);
                                    let (preset, _) = shared.current_quality();
                                    let fps = if shared.fps_60.load(Ordering::Relaxed) {
                                        FpsTarget::Fps60
                                    } else {
                                        FpsTarget::Fps30
                                    };
                                    shared.send_control(ControlMessage::QualityUpdate {
                                        preset,
                                        fps,
                                        priority: PriorityMode::Fluidity,
                                    });
                                }
                                "fps" => {
                                    let next = !shared.fps_60.load(Ordering::Relaxed);
                                    shared.fps_60.store(next, Ordering::Relaxed);
                                    let (preset, _) = shared.current_quality();
                                    shared.send_control(ControlMessage::QualityUpdate {
                                        preset,
                                        fps: if next { FpsTarget::Fps60 } else { FpsTarget::Fps30 },
                                        priority: PriorityMode::Fluidity,
                                    });
                                }
                                "monitor" => {
                                    let cnt = shared.monitors.lock().unwrap().len().max(1) as u32;
                                    let mut sel = shared.selected_monitor.lock().unwrap();
                                    *sel = (*sel + 1) % cnt;
                                    let id_m = *sel;
                                    drop(sel);
                                    shared.send_control(ControlMessage::SelectMonitor { monitor_id: id_m });
                                }
                                "audio" => {
                                    let next = !shared.audio_on.load(Ordering::Relaxed);
                                    shared.audio_on.store(next, Ordering::Relaxed);
                                    let mut p = PermissionSet::default();
                                    p.audio = next;
                                    p.control_input = shared.control_on.load(Ordering::Relaxed);
                                    shared.send_control(ControlMessage::PermissionUpdate(p));
                                }
                                "control" => {
                                    let next = !shared.control_on.load(Ordering::Relaxed);
                                    shared.control_on.store(next, Ordering::Relaxed);
                                    let mut p = PermissionSet::default();
                                    p.control_input = next;
                                    p.audio = shared.audio_on.load(Ordering::Relaxed);
                                    shared.send_control(ControlMessage::PermissionUpdate(p));
                                }
                                "hud" => {
                                    let next = !shared.hud_on.load(Ordering::Relaxed);
                                    shared.hud_on.store(next, Ordering::Relaxed);
                                }
                                "disconnect" => {
                                    shared.send_control(ControlMessage::Disconnect {
                                        reason: "Usuário desconectou".into(),
                                    });
                                    PostQuitMessage(0);
                                }
                                _ => {}
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    UiPhase::Connected => {
                        shared.send_input(InputEvent::MouseButton { button: MouseBtn::Left, down: true });
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Left, down: false });
                }
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Right, down: true });
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Right, down: false });
                }
                return LRESULT(0);
            }
            WM_MBUTTONDOWN => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Middle, down: true });
                }
                return LRESULT(0);
            }
            WM_MBUTTONUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Middle, down: false });
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                    shared.send_input(InputEvent::MouseWheel { dx: 0, dy: delta });
                }
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    let scan_code = ((lparam.0 >> 16) & 0xFF) as u16;
                    let extended = ((lparam.0 >> 24) & 1) != 0;
                    shared.send_input(InputEvent::Key { scan_code, extended, down: true });
                }
                return LRESULT(0);
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected) {
                    let scan_code = ((lparam.0 >> 16) & 0xFF) as u16;
                    let extended = ((lparam.0 >> 24) & 1) != 0;
                    shared.send_input(InputEvent::Key { scan_code, extended, down: false });
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
