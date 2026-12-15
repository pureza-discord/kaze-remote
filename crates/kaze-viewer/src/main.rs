#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Viewer nativo leve do Kaze Link (Win32, zero console):
//! - Abre IMEDIATAMENTE com etapas visíveis ("Conectando...") e botão Cancelar
//! - Fallback automático em paralelo:
//!   (1) LAN Direta UDP/QUIC (45891)
//!   (2) LAN Direta TCP/TLS (45892)
//!   (3) P2P Internet UDP/QUIC com hole punching
//!   (4) Relay WebSocket/HTTPS porta 443 via Cloudflare Workers (funciona mesmo em CGNAT)
//! - Erros em português simples com botões "Tentar novamente", "Diagnosticar" e "Fechar"
//! - Conectado: barra superior que some sozinha (reaparece ao encostar no topo),
//!   tela cheia (F11), indicador do caminho ativo, qualidade, FPS, monitor, áudio e desconectar.

use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kaze_codec::HybridVideoDecoder;
use kaze_crypto::DeviceIdentity;
use kaze_features::runtime_ipc::{append_log, logs_dir, open_folder_in_explorer};
use kaze_features::social::{app_data_dir, load_state, parse_deep_link};
use kaze_input::normalize_abs_coords;
use kaze_net::{
    connect_quic_client, connect_quic_with_socket, punch_udp_hole, scan_lan_peers, SessionLink,
    SessionSender, TransportPath, DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT, DEFAULT_TCP_TLS_PORT,
};
use kaze_proto::{
    ControlMessage, ControlOwnerState, FpsTarget, InputDatagram, InputEvent, MonitorDescriptor,
    MouseBtn, PermissionSet, PriorityMode, QualityPreset, PROTOCOL_VERSION,
};
use kaze_signaling::{
    discover_lan_ipv4s, discover_public_addr_and_nat, HttpResolveReq, HttpSignalingClient,
    DEFAULT_SIGNALING_URL,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, SelectObject, SetBkMode, SetTextColor,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_LEFT,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_F11};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetWindowLongW,
    GetWindowRect, LoadCursorW, LoadIconW, PeekMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetWindowLongPtrW, SetWindowLongW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWL_STYLE, GWLP_USERDATA, HWND_TOP, ICON_BIG,
    ICON_SMALL, IDC_ARROW, MSG, PM_REMOVE, SWP_FRAMECHANGED, SWP_NOOWNERZORDER, SW_SHOW,
    WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETICON,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

const TOOLBAR_H: i32 = 42;
const TOOLBAR_HIDE_AFTER: Duration = Duration::from_secs(4);

#[derive(Clone)]
enum UiPhase {
    Connecting { steps: Vec<String> },
    Connected { path_label: String },
    Error { title: String, detail: String },
}

#[derive(Clone, Copy)]
struct ToolbarButton {
    id: &'static str,
    x0: i32,
    x1: i32,
}

struct FullscreenRestore {
    active: bool,
    style: i32,
    rect: RECT,
}

struct ViewerShared {
    target_raw: String,
    signal_url: String,
    phase: Mutex<UiPhase>,
    sender: Mutex<Option<SessionSender>>,
    retry_requested: AtomicBool,
    cancel_requested: AtomicBool,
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
    toolbar_visible: AtomicBool,
    toolbar_last_hover: Mutex<Instant>,
    fullscreen: Mutex<FullscreenRestore>,
    buttons: Mutex<Vec<ToolbarButton>>,
    cancel_rect: Mutex<RECT>,
    retry_rect: Mutex<RECT>,
    diag_rect: Mutex<RECT>,
    close_rect: Mutex<RECT>,
}

impl ViewerShared {
    fn set_phase(&self, phase: UiPhase, hwnd_raw: isize) {
        *self.phase.lock().unwrap() = phase;
        unsafe {
            let _ = InvalidateRect(HWND(hwnd_raw as _), None, false);
        }
    }

    fn set_steps(&self, steps: Vec<String>, hwnd_raw: isize) {
        self.set_phase(UiPhase::Connecting { steps }, hwnd_raw);
    }

    fn send_input(&self, event: InputEvent) {
        if let Some(tx) = self.sender.lock().unwrap().as_ref() {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            let ts = self.epoch.elapsed().as_micros() as u64;
            tx.send_input(InputDatagram {
                seq,
                client_ts_us: ts,
                event,
            });
        }
    }

    fn send_control(&self, msg: ControlMessage) {
        if let Some(tx) = self.sender.lock().unwrap().as_ref() {
            let _ = tx.send_control(msg);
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

    fn is_toolbar_shown(&self) -> bool {
        self.toolbar_visible.load(Ordering::Relaxed)
    }

    fn touch_toolbar(&self, hwnd: HWND) {
        *self.toolbar_last_hover.lock().unwrap() = Instant::now();
        if !self.toolbar_visible.swap(true, Ordering::Relaxed) {
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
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

unsafe fn toggle_fullscreen(hwnd: HWND, shared: &ViewerShared) {
    let mut fs = shared.fullscreen.lock().unwrap();
    if !fs.active {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        fs.style = style;
        fs.rect = rect;
        fs.active = true;

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let r = mi.rcMonitor;
            let _ = SetWindowLongW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as i32);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
        }
    } else {
        fs.active = false;
        let _ = SetWindowLongW(hwnd, GWL_STYLE, fs.style);
        let r = fs.rect;
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            r.left,
            r.top,
            (r.right - r.left).max(900),
            (r.bottom - r.top).max(600),
            SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
    }
    let _ = InvalidateRect(hwnd, None, false);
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
            steps: vec![format!("• Preparando conexão com {clean_target}...")],
        }),
        sender: Mutex::new(None),
        retry_requested: AtomicBool::new(false),
        cancel_requested: AtomicBool::new(false),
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
        hud_on: AtomicBool::new(false),
        remote_name: Mutex::new(clean_target.clone()),
        toolbar_visible: AtomicBool::new(true),
        toolbar_last_hover: Mutex::new(Instant::now()),
        fullscreen: Mutex::new(FullscreenRestore {
            active: false,
            style: 0,
            rect: RECT::default(),
        }),
        buttons: Mutex::new(Vec::new()),
        cancel_rect: Mutex::new(RECT::default()),
        retry_rect: Mutex::new(RECT::default()),
        diag_rect: Mutex::new(RECT::default()),
        close_rect: Mutex::new(RECT::default()),
    });

    let hwnd = unsafe { create_native_window(shared.clone())? };
    let hwnd_raw = hwnd.0 as isize;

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
                    net_shared.cancel_requested.store(false, Ordering::SeqCst);
                    run_connection_cycle(net_shared.clone(), hwnd_raw).await;

                    while net_shared.running.load(Ordering::Relaxed)
                        && !net_shared.retry_requested.load(Ordering::Relaxed)
                    {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                }
            });
        })?;

    unsafe {
        let mut msg = MSG::default();
        let mut tick = Instant::now();
        while shared.running.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    shared.running.store(false, Ordering::SeqCst);
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if tick.elapsed() >= Duration::from_millis(400) {
                let phase = shared.phase.lock().unwrap().clone();
                if matches!(phase, UiPhase::Connected { .. }) {
                    let last = *shared.toolbar_last_hover.lock().unwrap();
                    if last.elapsed() >= TOOLBAR_HIDE_AFTER
                        && shared.toolbar_visible.swap(false, Ordering::Relaxed)
                    {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                let title_str = match phase {
                    UiPhase::Connecting { .. } => {
                        format!("Kaze Link — Conectando em {}...", shared.target_raw)
                    }
                    UiPhase::Error { .. } => "Kaze Link — Não foi possível conectar".to_string(),
                    UiPhase::Connected { path_label } => {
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
                        format!("Kaze Link · {rname} | {path_label} | {fps} FPS | {rtt_ms:.0} ms | {st_txt}")
                    }
                };
                let title_w: Vec<u16> = title_str.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = SetWindowTextW(hwnd, PCWSTR(title_w.as_ptr()));
                tick = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    if let Some(tx) = shared.sender.lock().unwrap().take() {
        let _ = tx.send_control(ControlMessage::Disconnect {
            reason: "Viewer fechado".into(),
        });
        tx.close();
    }
    Ok(())
}

/// Tenta conectar em paralelo (UDP/QUIC + TCP/TLS) em um endereço direto.
async fn race_direct_lan_addr(addr: SocketAddr, timeout: Duration) -> Result<SessionLink, String> {
    let tcp_addr = SocketAddr::new(
        addr.ip(),
        if addr.port() == DEFAULT_QUIC_PORT {
            DEFAULT_TCP_TLS_PORT
        } else {
            addr.port().saturating_add(1)
        },
    );

    let quic_fut = async move {
        let (ep, conn) = tokio::time::timeout(timeout, connect_quic_client(addr))
            .await
            .map_err(|_| "timeout QUIC".to_string())?
            .map_err(|e| e.to_string())?;
        SessionLink::from_quic(conn, Some(ep), false, TransportPath::LanQuic)
            .await
            .map_err(|e| e.to_string())
    };

    let tcp_fut = async move {
        // Pequeno atraso de 120 ms para preferir UDP/QUIC quando ambos respondem na LAN
        tokio::time::sleep(Duration::from_millis(120)).await;
        SessionLink::connect_tcp_tls(tcp_addr, timeout)
            .await
            .map_err(|e| e.to_string())
    };

    tokio::pin!(quic_fut);
    tokio::pin!(tcp_fut);

    let mut q_err = None;
    let mut t_err = None;
    loop {
        tokio::select! {
            r = &mut quic_fut, if q_err.is_none() => match r {
                Ok(link) => return Ok(link),
                Err(e) => {
                    q_err = Some(e);
                    if t_err.is_some() { break; }
                }
            },
            r = &mut tcp_fut, if t_err.is_none() => match r {
                Ok(link) => return Ok(link),
                Err(e) => {
                    t_err = Some(e);
                    if q_err.is_some() { break; }
                }
            },
        }
    }
    Err(format!(
        "UDP ({}) e TCP ({})",
        q_err.unwrap_or_default(),
        t_err.unwrap_or_default()
    ))
}

async fn establish_session_link(
    shared: &Arc<ViewerShared>,
    hwnd_raw: isize,
    id: &DeviceIdentity,
) -> Result<SessionLink, (String, String)> {
    let target = shared.target_raw.trim();

    // Caso 1: IP ou IP:porta direto -> corrida UDP/QUIC + TCP/TLS
    if let Some(direct_addr) = parse_direct_addr(target) {
        shared.set_steps(
            vec![
                format!("• Conectando diretamente em {direct_addr}..."),
                "• Testando conexão rápida (UDP) e alternativa segura (TCP/TLS)...".into(),
            ],
            hwnd_raw,
        );
        append_log("kaze-viewer", "INFO", &format!("Conexão direta (UDP+TCP) para {direct_addr}"));
        return race_direct_lan_addr(direct_addr, Duration::from_secs(6))
            .await
            .map_err(|e| {
                (
                    "Computador não respondeu no endereço informado".into(),
                    format!(
                        "Não houve resposta de {direct_addr}.\nVerifique se o outro computador está na mesma rede Wi-Fi/cabo e com 'Permitir acesso' ativado.\n(Detalhe: {e})"
                    ),
                )
            });
    }

    // Caso 2: Vazio -> busca automática na rede local
    if target.is_empty() {
        shared.set_steps(
            vec!["• Procurando computadores Kaze Link na sua rede local...".into()],
            hwnd_raw,
        );
        let peers = tokio::task::spawn_blocking(|| {
            scan_lan_peers(DEFAULT_DISCOVERY_PORT, Duration::from_millis(1200))
        })
        .await
        .unwrap_or_default();
        let Some(p) = peers.first() else {
            return Err((
                "Nenhum computador encontrado na rede local".into(),
                "Ative 'Permitir acesso' no outro PC ou digite o código de acesso dele.".into(),
            ));
        };
        *shared.remote_name.lock().unwrap() = p.device_name.clone();
        return race_direct_lan_addr(p.addr, Duration::from_secs(5))
            .await
            .map_err(|_| {
                (
                    "Não foi possível conectar ao PC da rede local".into(),
                    format!("Encontramos {}, mas a conexão foi bloqueada ou pausada.", p.device_name),
                )
            });
    }

    // Caso 3: Código de acesso ou ID permanente -> Sinalização + Corrida LAN/P2P/Relay 443
    let mut steps = vec![
        "• Verificando rede e contatando servidor Kaze Link...".into(),
    ];
    shared.set_steps(steps.clone(), hwnd_raw);

    let std_sock = StdUdpSocket::bind("0.0.0.0:0")
        .map_err(|e| ("Erro de rede local".into(), e.to_string()))?;
    let local_port = std_sock.local_addr().map(|a| a.port()).unwrap_or(0);
    let lan_addrs: Vec<String> = discover_lan_ipv4s()
        .into_iter()
        .map(|ip| format!("{ip}:{local_port}"))
        .collect();

    let sock_for_stun = std_sock
        .try_clone()
        .map_err(|e| ("Erro de rede local".into(), e.to_string()))?;
    let nat = tokio::task::spawn_blocking(move || {
        discover_public_addr_and_nat(&sock_for_stun, Duration::from_millis(900))
    })
    .await
    .map_err(|e| ("Erro interno".into(), e.to_string()))?;

    if shared.cancel_requested.load(Ordering::Relaxed) {
        return Err(("Conexão cancelada".into(), "Você cancelou a tentativa de conexão.".into()));
    }

    append_log(
        "kaze-viewer",
        "INFO",
        &format!("STUN cliente | public={:?} | nat={} | lan={:?}", nat.public_addr, nat.nat_type, lan_addrs),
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
        HttpSignalingClient::new(&sig_url).resolve_code(&req)
    })
    .await
    .map_err(|e| ("Erro interno".into(), e.to_string()))?
    .map_err(|e| {
        append_log("kaze-viewer", "ERROR", &format!("Sinalização falhou: {e}"));
        (
            "Sem conexão com o servidor Kaze Link".into(),
            "Não foi possível acessar o servidor de conexão. Verifique sua internet ou clique em 'Diagnosticar'.".into(),
        )
    })?;

    if !resolved.found {
        let (t, d) = match resolved.reason.as_str() {
            "host_paused" => (
                "Acesso pausado no outro computador".into(),
                format!(
                    "O computador {} está online, mas ainda não permitiu acesso. Clique em 'Permitir acesso' nele.",
                    resolved.device_name.unwrap_or_else(|| target.to_string())
                ),
            ),
            "expired" => (
                "Código expirado".into(),
                "Esse código expirou. Clique em 'Novo código' no outro computador e tente de novo.".into(),
            ),
            _ => (
                "Código não encontrado".into(),
                format!("Não encontramos nenhum computador ativo com o código '{target}'. Confira se 'Permitir acesso' está ligado no outro PC."),
            ),
        };
        return Err((t, d));
    }

    let host = resolved
        .host
        .ok_or_else(|| ("Resposta inválida".into(), "O servidor não retornou o computador.".into()))?;
    let relay_sid = resolved.relay_session_id.clone().unwrap_or_default();
    *shared.remote_name.lock().unwrap() = host.device_name.clone();

    append_log(
        "kaze-viewer",
        "INFO",
        &format!(
            "Resolvido: host={} | lan={:?} | public={:?} | host_nat={} | relay_sid='{}'",
            host.device_name, host.local_addrs, host.public_addr, host.nat_type, relay_sid
        ),
    );

    steps = vec![
        "✓ Servidor Kaze Link alcançado".into(),
        format!("✓ Computador encontrado: {}", host.device_name),
        "• Tentando conexão direta na rede local...".into(),
    ];
    shared.set_steps(steps.clone(), hwnd_raw);

    // 1) Corrida LAN rápida (UDP/QUIC + TCP/TLS) — só se houver endereços locais
    for lan_s in &host.local_addrs {
        if shared.cancel_requested.load(Ordering::Relaxed) {
            return Err(("Conexão cancelada".into(), "Conexão cancelada pelo usuário.".into()));
        }
        if let Ok(addr) = lan_s.parse::<SocketAddr>() {
            if let Ok(link) = race_direct_lan_addr(addr, Duration::from_millis(900)).await {
                append_log(
                    "kaze-viewer",
                    "INFO",
                    &format!("Conectado via {} em {addr}", link.path.label_pt()),
                );
                return Ok(link);
            }
        }
    }

    // 2) Internet: corrida automática P2P UDP + Relay Cloudflare HTTPS 443!
    let client_is_cgnat = nat.nat_type.to_ascii_lowercase().contains("simetrico")
        || nat.nat_type.to_ascii_lowercase().contains("cgnat");

    steps = vec![
        "✓ Servidor Kaze Link alcançado".into(),
        format!("✓ Computador encontrado: {}", host.device_name),
        "• Tentando conexão direta pela internet (P2P)...".into(),
        "• Preparando caminho alternativo seguro (HTTPS 443)...".into(),
    ];
    shared.set_steps(steps, hwnd_raw);

    let sig_for_relay = shared.signal_url.clone();
    let sid_for_relay = relay_sid.clone();
    let relay_delay = if client_is_cgnat || host.public_addr.is_none() {
        Duration::from_millis(350)
    } else {
        Duration::from_millis(1800)
    };

    let p2p_pub: Option<SocketAddr> = host
        .public_addr
        .as_deref()
        .and_then(|s| s.parse::<SocketAddr>().ok());

    let p2p_fut = async move {
        let Some(pub_addr) = p2p_pub else {
            return Err("sem endereço público".to_string());
        };
        if let Ok(sock_p) = std_sock.try_clone() {
            let _ = tokio::task::spawn_blocking(move || {
                punch_udp_hole(&sock_p, pub_addr, 6);
            })
            .await;
        }
        let (ep, conn) = tokio::time::timeout(
            Duration::from_secs(6),
            connect_quic_with_socket(std_sock, pub_addr),
        )
        .await
        .map_err(|_| "timeout P2P UDP".to_string())?
        .map_err(|e| e.to_string())?;
        SessionLink::from_quic(conn, Some(ep), false, TransportPath::P2pQuic)
            .await
            .map_err(|e| e.to_string())
    };

    let relay_fut = async move {
        if sid_for_relay.is_empty() {
            return Err("relay não oferecido pelo servidor".to_string());
        }
        tokio::time::sleep(relay_delay).await;
        append_log(
            "kaze-viewer",
            "INFO",
            &format!("Ativando fallback Relay Cloudflare HTTPS 443 (sala {sid_for_relay})"),
        );
        SessionLink::connect_cloudflare_relay(
            &sig_for_relay,
            &sid_for_relay,
            "client",
            Duration::from_secs(10),
        )
        .await
        .map_err(|e| e.to_string())
    };

    tokio::pin!(p2p_fut);
    tokio::pin!(relay_fut);

    let mut p2p_err: Option<String> = None;
    let mut relay_err: Option<String> = None;

    loop {
        if shared.cancel_requested.load(Ordering::Relaxed) {
            return Err(("Conexão cancelada".into(), "Você cancelou a conexão.".into()));
        }
        tokio::select! {
            r = &mut p2p_fut, if p2p_err.is_none() => match r {
                Ok(link) => {
                    append_log("kaze-viewer", "INFO", "Venceu corrida: P2P Direto (UDP)");
                    return Ok(link);
                }
                Err(e) => {
                    append_log("kaze-viewer", "INFO", &format!("P2P UDP não atravessou ({e}), seguindo para Relay 443"));
                    p2p_err = Some(e);
                    if relay_err.is_some() { break; }
                }
            },
            r = &mut relay_fut, if relay_err.is_none() => match r {
                Ok(link) => {
                    append_log("kaze-viewer", "INFO", "Venceu corrida: Relay Cloudflare (HTTPS 443)");
                    return Ok(link);
                }
                Err(e) => {
                    append_log("kaze-viewer", "WARN", &format!("Relay 443 falhou: {e}"));
                    relay_err = Some(e);
                    if p2p_err.is_some() { break; }
                }
            },
        }
    }

    Err((
        "Não foi possível conectar ao computador remoto".into(),
        format!(
            "Tentamos conexão local, P2P direto e Relay seguro (porta 443), mas nenhuma respondeu.\nClique em 'Diagnosticar' para abrir os logs e verificar a rede."
        ),
    ))
}

async fn run_connection_cycle(shared: Arc<ViewerShared>, hwnd_raw: isize) {
    let id = DeviceIdentity::load_or_create(&app_data_dir().join("identity.json"))
        .unwrap_or_else(|_| DeviceIdentity::generate());

    let mut link = match establish_session_link(&shared, hwnd_raw, &id).await {
        Ok(l) => l,
        Err((title, detail)) => {
            append_log("kaze-viewer", "ERROR", &format!("{title}: {detail}"));
            shared.set_phase(UiPhase::Error { title, detail }, hwnd_raw);
            return;
        }
    };

    let path_label = link.path.label_pt().to_string();
    let rname = shared.remote_name.lock().unwrap().clone();
    shared.set_steps(
        vec![
            "✓ Servidor Kaze Link alcançado".into(),
            format!("✓ Conectado via {path_label}"),
            format!("• Aguardando aprovação em {rname}... (olhe a janela no outro PC)"),
        ],
        hwnd_raw,
    );

    let my_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Kaze-Viewer".into());
    if let Err(e) = link.sender.send_control(ControlMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        device_name: my_name,
        fingerprint: id.fingerprint(),
    }) {
        shared.set_phase(
            UiPhase::Error {
                title: "Conexão interrompida".into(),
                detail: format!("Não foi possível iniciar a conversa com o outro PC ({e})."),
            },
            hwnd_raw,
        );
        link.close();
        return;
    }

    // Aguarda aprovação do dono no host (até 50 s)
    let wait_hello = tokio::time::timeout(Duration::from_secs(50), async {
        loop {
            if shared.cancel_requested.load(Ordering::Relaxed) {
                return Err(("Conexão cancelada".into(), "Você cancelou antes da aprovação.".into()));
            }
            match tokio::time::timeout(Duration::from_millis(250), link.ctrl_rx.recv()).await {
                Ok(Some(ControlMessage::Hello { device_name, .. })) => {
                    return Ok(device_name);
                }
                Ok(Some(ControlMessage::Disconnect { reason })) => {
                    return Err(("Acesso recusado".into(), reason));
                }
                Ok(None) => {
                    return Err((
                        "Conexão encerrada".into(),
                        "O outro computador fechou a solicitação antes de aprovar.".into(),
                    ));
                }
                Err(_) => continue,
                Ok(Some(_)) => continue,
            }
        }
    })
    .await;

    match wait_hello {
        Ok(Ok(host_name)) => {
            *shared.remote_name.lock().unwrap() = host_name;
        }
        Ok(Err((title, detail))) => {
            shared.set_phase(UiPhase::Error { title, detail }, hwnd_raw);
            link.close();
            return;
        }
        Err(_) => {
            shared.set_phase(
                UiPhase::Error {
                    title: "Tempo de aprovação esgotado".into(),
                    detail: "Ninguém clicou em 'Aceitar' no outro computador dentro de 45 segundos.".into(),
                },
                hwnd_raw,
            );
            link.close();
            return;
        }
    }

    // Recebe lista inicial de monitores (não bloqueia se demorar)
    if let Ok(Some(ControlMessage::MonitorList(mons))) =
        tokio::time::timeout(Duration::from_secs(2), link.ctrl_rx.recv()).await
    {
        *shared.monitors.lock().unwrap() = mons;
    }

    *shared.sender.lock().unwrap() = Some(link.sender.clone());
    *shared.toolbar_last_hover.lock().unwrap() = Instant::now();
    shared.toolbar_visible.store(true, Ordering::Relaxed);
    shared.set_phase(
        UiPhase::Connected {
            path_label: path_label.clone(),
        },
        hwnd_raw,
    );
    append_log(
        "kaze-viewer",
        "INFO",
        &format!("Sessão ativa e aprovada via {path_label}."),
    );

    let session_alive = Arc::new(AtomicBool::new(true));

    // Task de leitura de controle vindo do Host
    let sh_ctrl = shared.clone();
    let alive_ctrl = session_alive.clone();
    let mut ctrl_rx = link.ctrl_rx;
    let ctrl_task = tokio::spawn(async move {
        while alive_ctrl.load(Ordering::Relaxed) {
            match ctrl_rx.recv().await {
                Some(ControlMessage::OwnerStateChanged(st)) => {
                    *sh_ctrl.control_state.lock().unwrap() = st;
                    unsafe {
                        let _ = InvalidateRect(HWND(hwnd_raw as _), None, false);
                    }
                }
                Some(ControlMessage::Disconnect { reason }) => {
                    alive_ctrl.store(false, Ordering::SeqCst);
                    sh_ctrl.set_phase(
                        UiPhase::Error {
                            title: "Sessão encerrada pelo outro PC".into(),
                            detail: reason,
                        },
                        hwnd_raw,
                    );
                    break;
                }
                None => {
                    alive_ctrl.store(false, Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
    });

    // Task de leitura de InputAck (mede latência real em todos os transportes)
    let sh_ack = shared.clone();
    let alive_ack = session_alive.clone();
    let mut ack_rx = link.ack_rx;
    let ack_task = tokio::spawn(async move {
        while alive_ack.load(Ordering::Relaxed) {
            match ack_rx.recv().await {
                Some(ack) => {
                    let now = sh_ack.epoch.elapsed().as_micros() as u64;
                    let rtt = now.saturating_sub(ack.echo_client_ts_us);
                    sh_ack.last_rtt_us.store(rtt, Ordering::Relaxed);
                    *sh_ack.control_state.lock().unwrap() = ack.control_state;
                }
                None => break,
            }
        }
    });

    // Thread de decodificação de vídeo (zero-fila via video_mailbox)
    let mb_dec = link.video_mailbox.clone();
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

    while session_alive.load(Ordering::Relaxed)
        && shared.running.load(Ordering::Relaxed)
        && !link.sender.is_closed()
    {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    session_alive.store(false, Ordering::SeqCst);
    *shared.sender.lock().unwrap() = None;
    link.sender.close();
    ctrl_task.abort();
    ack_task.abort();
    let _ = dec_handle.join();

    if shared.running.load(Ordering::Relaxed) {
        let cur = shared.phase.lock().unwrap().clone();
        if matches!(cur, UiPhase::Connected { .. }) {
            shared.set_phase(
                UiPhase::Error {
                    title: "Conexão encerrada".into(),
                    detail: "A sessão foi finalizada. Clique em 'Tentar novamente' se quiser reconectar.".into(),
                },
                hwnd_raw,
            );
        }
    }
}

unsafe fn create_native_window(shared: Arc<ViewerShared>) -> anyhow::Result<HWND> {
    let hinstance = GetModuleHandleW(None)?;
    let class_name = w!("KazeLinkViewerClassV3");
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
        w!("Kaze Link — Conectando..."),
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
                    UiPhase::Connecting { steps } => {
                        let card = RECT {
                            left: (win_w / 2 - 300).max(20),
                            top: (win_h / 2 - 135).max(20),
                            right: (win_w / 2 + 300).min(win_w - 20),
                            bottom: (win_h / 2 + 135).min(win_h - 20),
                        };
                        let card_br = CreateSolidBrush(COLORREF(0x001B_120D));
                        FillRect(hdc, &card, card_br);
                        let _ = DeleteObject(card_br);

                        SetTextColor(hdc, COLORREF(0x00E8_C85B));
                        let mut tr = RECT {
                            left: card.left + 24,
                            top: card.top + 22,
                            right: card.right - 24,
                            bottom: card.top + 52,
                        };
                        let mut t: Vec<u16> = "KAZE LINK · CONECTANDO...".encode_utf16().collect();
                        DrawTextW(hdc, &mut t, &mut tr, DT_CENTER | DT_SINGLELINE);

                        let mut y_step = card.top + 68;
                        for line in &steps {
                            let color = if line.starts_with('✓') {
                                0x008C_D63D // verde
                            } else if line.starts_with('✗') {
                                0x0078_74F2 // vermelho
                            } else {
                                0x00E9_EFF2 // claro
                            };
                            SetTextColor(hdc, COLORREF(color));
                            let mut sr = RECT {
                                left: card.left + 32,
                                top: y_step,
                                right: card.right - 32,
                                bottom: y_step + 26,
                            };
                            let mut s_w: Vec<u16> = line.encode_utf16().collect();
                            DrawTextW(hdc, &mut s_w, &mut sr, DT_LEFT | DT_SINGLELINE);
                            y_step += 28;
                        }

                        let r_cancel = RECT {
                            left: win_w / 2 - 75,
                            top: card.bottom - 52,
                            right: win_w / 2 + 75,
                            bottom: card.bottom - 18,
                        };
                        *shared.cancel_rect.lock().unwrap() = r_cancel;
                        draw_box_button(hdc, r_cancel, 0x0029_1C14, 0x00E9_EFF2, "Cancelar");
                    }
                    UiPhase::Error { title, detail } => {
                        let card = RECT {
                            left: (win_w / 2 - 340).max(20),
                            top: (win_h / 2 - 135).max(20),
                            right: (win_w / 2 + 340).min(win_w - 20),
                            bottom: (win_h / 2 + 135).min(win_h - 20),
                        };
                        let card_br = CreateSolidBrush(COLORREF(0x001B_120D));
                        FillRect(hdc, &card, card_br);
                        let _ = DeleteObject(card_br);

                        SetTextColor(hdc, COLORREF(0x0078_74F2));
                        let mut tr = RECT {
                            left: card.left + 20,
                            top: card.top + 22,
                            right: card.right - 20,
                            bottom: card.top + 52,
                        };
                        let mut t: Vec<u16> = title.encode_utf16().collect();
                        DrawTextW(hdc, &mut t, &mut tr, DT_CENTER | DT_SINGLELINE);

                        SetTextColor(hdc, COLORREF(0x00C8_B4A6));
                        let mut dr = RECT {
                            left: card.left + 28,
                            top: card.top + 62,
                            right: card.right - 28,
                            bottom: card.bottom - 68,
                        };
                        let mut d: Vec<u16> = detail.encode_utf16().collect();
                        DrawTextW(hdc, &mut d, &mut dr, DT_CENTER | DT_WORDBREAK);

                        let r_retry = RECT {
                            left: win_w / 2 - 220,
                            top: card.bottom - 52,
                            right: win_w / 2 - 65,
                            bottom: card.bottom - 18,
                        };
                        let r_diag = RECT {
                            left: win_w / 2 - 55,
                            top: card.bottom - 52,
                            right: win_w / 2 + 80,
                            bottom: card.bottom - 18,
                        };
                        let r_close = RECT {
                            left: win_w / 2 + 90,
                            top: card.bottom - 52,
                            right: win_w / 2 + 220,
                            bottom: card.bottom - 18,
                        };
                        *shared.retry_rect.lock().unwrap() = r_retry;
                        *shared.diag_rect.lock().unwrap() = r_diag;
                        *shared.close_rect.lock().unwrap() = r_close;
                        draw_box_button(hdc, r_retry, 0x00E8_C85B, 0x001B_1305, "Tentar novamente");
                        draw_box_button(hdc, r_diag, 0x0029_1C14, 0x00E8_C85B, "Diagnosticar");
                        draw_box_button(hdc, r_close, 0x0029_1C14, 0x00E9_EFF2, "Fechar");
                    }
                    UiPhase::Connected { path_label } => {
                        let show_bar = shared.is_toolbar_shown();
                        let top_off = if show_bar { TOOLBAR_H } else { 0 };
                        let vid_h = (win_h - top_off).max(1);

                        // Frame remoto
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
                                top_off,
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
                                let hud_r = RECT {
                                    left: 12,
                                    top: top_off + 10,
                                    right: 460,
                                    bottom: top_off + 36,
                                };
                                let hud_br = CreateSolidBrush(COLORREF(0x001B_120D));
                                FillRect(hdc, &hud_r, hud_br);
                                let _ = DeleteObject(hud_br);
                                SetTextColor(hdc, COLORREF(0x008C_D63D));
                                let fps = shared.fps.load(Ordering::Relaxed);
                                let rtt = shared.last_rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
                                let mut txt: Vec<u16> = format!(
                                    " {path_label} · {w}x{h} · {fps} FPS · {rtt:.0} ms "
                                )
                                .encode_utf16()
                                .collect();
                                let mut tr = hud_r;
                                DrawTextW(hdc, &mut txt, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
                            }
                        } else {
                            SetTextColor(hdc, COLORREF(0x00C8_B4A6));
                            let mut mr = RECT {
                                left: 0,
                                top: top_off,
                                right: win_w,
                                bottom: win_h,
                            };
                            let mut t: Vec<u16> =
                                "Conectado! Recebendo imagem da tela remota..."
                                    .encode_utf16()
                                    .collect();
                            DrawTextW(hdc, &mut t, &mut mr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                        }
                        drop(fb);

                        // Barra superior auto-oculta
                        if show_bar {
                            let bar = RECT { left: 0, top: 0, right: win_w, bottom: TOOLBAR_H };
                            let bar_br = CreateSolidBrush(COLORREF(0x001B_120D));
                            FillRect(hdc, &bar, bar_br);
                            let _ = DeleteObject(bar_br);

                            let (_, q_label) = shared.current_quality();
                            let fps_label = if shared.fps_60.load(Ordering::Relaxed) { "60 FPS" } else { "30 FPS" };
                            let mon_idx = *shared.selected_monitor.lock().unwrap();
                            let mon_cnt = shared.monitors.lock().unwrap().len().max(1);
                            let mon_label = format!("Monitor {}/{}", mon_idx + 1, mon_cnt);
                            let aud_label = if shared.audio_on.load(Ordering::Relaxed) { "Áudio: ON" } else { "Áudio: OFF" };
                            let fs_label = if shared.fullscreen.lock().unwrap().active { "Sair Tela Cheia" } else { "Tela Cheia (F11)" };
                            let hud_label = if shared.hud_on.load(Ordering::Relaxed) { "Métricas: ON" } else { "Métricas" };

                            let specs: [(&str, String, u32, u32); 7] = [
                                ("quality", format!("Qual: {q_label}"), 0x0029_1C14, 0x00E8_C85B),
                                ("fps", fps_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                                ("monitor", mon_label, 0x0029_1C14, 0x00E9_EFF2),
                                ("audio", aud_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                                ("fullscreen", fs_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                                ("hud", hud_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                                ("disconnect", "Desconectar".to_string(), 0x0052_42C8, 0x00FF_FFFF),
                            ];

                            let mut btns = Vec::new();
                            let mut x = 10;
                            for (id, label, bg, fg) in &specs {
                                let w_btn = (label.len() as i32 * 7 + 22).max(80);
                                let r = RECT { left: x, top: 6, right: x + w_btn, bottom: TOOLBAR_H - 6 };
                                draw_box_button(hdc, r, *bg, *fg, label);
                                btns.push(ToolbarButton { id, x0: r.left, x1: r.right });
                                x += w_btn + 8;
                            }
                            *shared.buttons.lock().unwrap() = btns;

                            // Pill do caminho ativo no canto direito da barra
                            if win_w - x > 140 {
                                let badge_r = RECT {
                                    left: (win_w - 230).max(x + 8),
                                    top: 6,
                                    right: win_w - 10,
                                    bottom: TOOLBAR_H - 6,
                                };
                                draw_box_button(hdc, badge_r, 0x001E_2D1A, 0x008C_D63D, &path_label);
                            }
                        } else {
                            // Pequena alça discreta no topo central indicando que a barra volta ao passar o mouse
                            let hint = RECT {
                                left: win_w / 2 - 44,
                                top: 0,
                                right: win_w / 2 + 44,
                                bottom: 6,
                            };
                            let hbr = CreateSolidBrush(COLORREF(0x005B_C8E8));
                            FillRect(hdc, &hint, hbr);
                            let _ = DeleteObject(hbr);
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
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    if y < 14 || (shared.is_toolbar_shown() && y < TOOLBAR_H) {
                        shared.touch_toolbar(hwnd);
                    }
                    let top_off = if shared.is_toolbar_shown() { TOOLBAR_H } else { 0 };
                    if y >= top_off {
                        let mut rc = RECT::default();
                        let _ = GetClientRect(hwnd, &mut rc);
                        let w = (rc.right - rc.left).max(1);
                        let h = (rc.bottom - rc.top - top_off).max(1);
                        let (xn, yn) = normalize_abs_coords(x, y - top_off, w, h);
                        shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let phase = shared.phase.lock().unwrap().clone();
                match phase {
                    UiPhase::Connecting { .. } => {
                        if pt_in_rect(x, y, *shared.cancel_rect.lock().unwrap()) {
                            shared.cancel_requested.store(true, Ordering::SeqCst);
                            PostQuitMessage(0);
                        }
                    }
                    UiPhase::Error { .. } => {
                        if pt_in_rect(x, y, *shared.retry_rect.lock().unwrap()) {
                            shared.retry_requested.store(true, Ordering::SeqCst);
                            shared.set_steps(
                                vec![format!("• Tentando reconectar em {}...", shared.target_raw)],
                                hwnd.0 as isize,
                            );
                        } else if pt_in_rect(x, y, *shared.diag_rect.lock().unwrap()) {
                            open_folder_in_explorer(&logs_dir());
                        } else if pt_in_rect(x, y, *shared.close_rect.lock().unwrap()) {
                            PostQuitMessage(0);
                        }
                    }
                    UiPhase::Connected { .. } if shared.is_toolbar_shown() && y < TOOLBAR_H => {
                        shared.touch_toolbar(hwnd);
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
                                "fullscreen" => {
                                    toggle_fullscreen(hwnd, shared);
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
                    UiPhase::Connected { .. } => {
                        shared.send_input(InputEvent::MouseButton { button: MouseBtn::Left, down: true });
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Left, down: false });
                }
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Right, down: true });
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Right, down: false });
                }
                return LRESULT(0);
            }
            WM_MBUTTONDOWN => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Middle, down: true });
                }
                return LRESULT(0);
            }
            WM_MBUTTONUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Middle, down: false });
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                    shared.send_input(InputEvent::MouseWheel { dx: 0, dy: delta });
                }
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = (wparam.0 & 0xFFFF) as u16;
                if vk == VK_F11.0 {
                    toggle_fullscreen(hwnd, shared);
                    return LRESULT(0);
                }
                if vk == VK_ESCAPE.0 && shared.fullscreen.lock().unwrap().active {
                    toggle_fullscreen(hwnd, shared);
                    return LRESULT(0);
                }
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    let scan_code = ((lparam.0 >> 16) & 0xFF) as u16;
                    let extended = ((lparam.0 >> 24) & 1) != 0;
                    shared.send_input(InputEvent::Key { scan_code, extended, down: true });
                }
                return LRESULT(0);
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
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
