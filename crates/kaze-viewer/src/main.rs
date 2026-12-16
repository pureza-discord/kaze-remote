#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Viewer nativo leve do Kaze Link (Win32, DPI-Aware Per-Monitor V2, zero console):
//! - Ordem estrita de rotas: (1) LAN Direta UDP/QUIC + TCP/TLS -> (2) P2P UDP Hole Punching -> (3) Relay Cloudflare 443 (perfil econômico)
//! - Botão "Forçar Direta" + migração automática em segundo plano caso LAN fique disponível durante sessão via Relay
//! - Modos de escala: Ajustar à janela (letterbox preservando proporção, padrão), 100% (1:1 com rolagem) e Tela Cheia (F11)
//! - Filtro HALFTONE de alta nitidez + mapeamento exato de mouse após escala/letterbox/DPI
//! - Barra superior auto-oculta com rota (com cor), FPS, latência, bitrate, codec/encoder, escala, qualidade, monitor, áudio e desconectar

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kaze_codec::HybridVideoDecoder;
use kaze_crypto::DeviceIdentity;
use kaze_features::runtime_ipc::{append_log, logs_dir, normalize_device_id, open_folder_in_explorer};
use kaze_features::social::{app_data_dir, load_state, parse_deep_link};
use kaze_input::normalize_abs_coords;
use kaze_net::{
    connect_quic_client, connect_quic_with_socket, probe_direct_quic, probe_direct_tcp_tls,
    punch_udp_hole, scan_lan_peers, SessionLink, SessionSender, TransportPath,
    DEFAULT_DISCOVERY_PORT, DEFAULT_QUIC_PORT, DEFAULT_TCP_TLS_PORT,
};
use kaze_proto::{
    ControlMessage, ControlOwnerState, FpsTarget, InputDatagram, InputEvent, MonitorDescriptor,
    MouseBtn, PermissionSet, PriorityMode, QualityPreset, VideoCodec, PROTOCOL_VERSION,
};
use kaze_signaling::{
    discover_lan_ipv4s, discover_public_addr_and_nat, same_ipv4_subnet24, HttpResolveReq,
    HttpSignalingClient, DEFAULT_SIGNALING_URL,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetMonitorInfoW,
    InvalidateRect, MonitorFromWindow, SelectObject, SetBkMode, SetBrushOrgEx, SetStretchBltMode,
    SetTextColor, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CENTER,
    DT_LEFT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HALFTONE, HBITMAP, HDC, HGDIOBJ,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F11, VK_LEFT, VK_MENU, VK_RIGHT,
    VK_SHIFT, VK_UP,
};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowLongW, GetWindowRect, KillTimer, LoadCursorW, LoadIconW,
    PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowLongW, SetWindowPos, SetWindowTextW, ShowWindow, TrackPopupMenu,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWL_STYLE, GWLP_USERDATA, HWND_TOP, ICON_BIG,
    ICON_SMALL, IDC_ARROW, MF_CHECKED, MF_STRING, MSG, SWP_FRAMECHANGED, SWP_NOOWNERZORDER,
    SW_SHOW, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_TOPALIGN, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETICON,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

const TOOLBAR_H: i32 = 42;
const RELAY_BANNER_H: i32 = 26;
const TOOLBAR_HIDE_AFTER: Duration = Duration::from_secs(4);
const TIMER_UI_TICK: usize = 1;

/// Offscreen GDI BackBuffer (Double Buffering real — elimina 100% do pisca-pisca preto!).
/// Acessado exclusivamente na thread de UI do Win32 (`wnd_proc`).
#[derive(Default)]
struct GdiBackBuffer {
    hdc_raw: isize,
    hbmp_raw: isize,
    old_bmp_raw: isize,
    font_raw: isize,
    w: i32,
    h: i32,
}

impl GdiBackBuffer {
    unsafe fn ensure(&mut self, screen_dc: HDC, w: i32, h: i32) -> (HDC, HGDIOBJ) {
        if self.font_raw == 0 {
            let f = CreateFontW(-14, 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, 0, 0, w!("Segoe UI"));
            self.font_raw = f.0 as isize;
        }
        if self.hdc_raw == 0 || self.w != w || self.h != h {
            self.destroy_surface();
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmp = CreateCompatibleBitmap(screen_dc, w, h);
            let old = SelectObject(mem_dc, bmp);
            self.hdc_raw = mem_dc.0 as isize;
            self.hbmp_raw = bmp.0 as isize;
            self.old_bmp_raw = old.0 as isize;
            self.w = w;
            self.h = h;
        }
        (HDC(self.hdc_raw as _), HGDIOBJ(self.font_raw as _))
    }

    unsafe fn destroy_surface(&mut self) {
        if self.hdc_raw != 0 {
            let mem_dc = HDC(self.hdc_raw as _);
            if self.old_bmp_raw != 0 {
                SelectObject(mem_dc, HGDIOBJ(self.old_bmp_raw as _));
            }
            if self.hbmp_raw != 0 {
                let _ = DeleteObject(HBITMAP(self.hbmp_raw as _));
            }
            let _ = DeleteDC(mem_dc);
            self.hdc_raw = 0;
            self.hbmp_raw = 0;
            self.old_bmp_raw = 0;
            self.w = 0;
            self.h = 0;
        }
    }

    unsafe fn destroy_all(&mut self) {
        self.destroy_surface();
        if self.font_raw != 0 {
            let _ = DeleteObject(HGDIOBJ(self.font_raw as _));
            self.font_raw = 0;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScaleMode {
    Fit,
    OneToOne,
    Fill,
}

#[derive(Clone)]
enum UiPhase {
    Connecting { steps: Vec<String> },
    Connected { path: TransportPath },
    Error { title: String, detail: String },
}

#[derive(Clone, Copy)]
struct ToolbarButton {
    id: &'static str,
    x0: i32,
    x1: i32,
}

#[derive(Clone, Copy, Default)]
struct VideoViewport {
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    src_x: i32,
    src_y: i32,
    src_w: i32,
    src_h: i32,
    frame_w: i32,
    frame_h: i32,
}

struct FullscreenRestore {
    active: bool,
    style: i32,
    rect: RECT,
}

struct ViewerShared {
    target_raw: String,
    signal_url: String,
    force_direct_mode: AtomicBool,
    phase: Mutex<UiPhase>,
    sender: Mutex<Option<SessionSender>>,
    retry_requested: AtomicBool,
    reconnect_now: AtomicBool,
    cancel_requested: AtomicBool,
    running: AtomicBool,
    epoch: Instant,
    seq: AtomicU64,
    framebuffer: Mutex<Option<Arc<(u32, u32, Vec<u8>)>>>,
    backbuffer: Mutex<GdiBackBuffer>,
    last_mouse_send: Mutex<Instant>,
    viewport: Mutex<VideoViewport>,
    scale_mode: Mutex<ScaleMode>,
    scroll_x: AtomicI32,
    scroll_y: AtomicI32,
    last_rtt_us: AtomicU64,
    fps: AtomicU64,
    bitrate_kbps: AtomicU64,
    codec_label: Mutex<String>,
    control_state: Mutex<ControlOwnerState>,
    monitors: Mutex<Vec<MonitorDescriptor>>,
    selected_monitor: Mutex<u32>,
    requested_preset: Mutex<QualityPreset>,
    requested_fps: Mutex<FpsTarget>,
    requested_priority: Mutex<PriorityMode>,
    active_profile_label: Mutex<String>,
    audio_on: AtomicBool,
    hud_on: AtomicBool,
    remote_name: Mutex<String>,
    last_direct_fail_reason: Mutex<String>,
    last_lan_candidates: Mutex<Vec<SocketAddr>>,
    toolbar_visible: AtomicBool,
    toolbar_last_hover: Mutex<Instant>,
    fullscreen: Mutex<FullscreenRestore>,
    buttons: Mutex<Vec<ToolbarButton>>,
    cancel_rect: Mutex<RECT>,
    retry_rect: Mutex<RECT>,
    force_direct_rect: Mutex<RECT>,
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

    /// Envia movimento de mouse com coalescência (60 Hz na LAN/P2P, 30 Hz no Relay) para evitar fila/travamento.
    fn send_mouse_move_throttled(&self, x_norm: u16, y_norm: u16, is_relay: bool) {
        let min_iv = if is_relay {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(16)
        };
        let mut last = self.last_mouse_send.lock().unwrap();
        if last.elapsed() < min_iv {
            return;
        }
        *last = Instant::now();
        drop(last);
        self.send_input(InputEvent::MouseMoveAbs { x_norm, y_norm });
    }

    fn send_control(&self, msg: ControlMessage) {
        if let Some(tx) = self.sender.lock().unwrap().as_ref() {
            let _ = tx.send_control(msg);
        }
    }

    fn current_quality_label(&self) -> &'static str {
        match *self.requested_preset.lock().unwrap() {
            QualityPreset::Auto => "Nativa",
            QualityPreset::Uhd4K => "4K",
            QualityPreset::Qhd2K => "2K",
            QualityPreset::Fhd1080 => "1080p",
            QualityPreset::Hd720 => "720p",
        }
    }

    fn current_fps_label(&self) -> &'static str {
        match *self.requested_fps.lock().unwrap() {
            FpsTarget::Fps15 => "15",
            FpsTarget::Fps30 => "30",
            FpsTarget::Fps60 => "60",
            FpsTarget::Max(90) => "90",
            FpsTarget::Max(_) => "90",
        }
    }

    fn current_priority_label(&self) -> String {
        self.active_profile_label.lock().unwrap().clone()
    }

    fn push_quality_update(&self) {
        let preset = *self.requested_preset.lock().unwrap();
        let fps = *self.requested_fps.lock().unwrap();
        let priority = *self.requested_priority.lock().unwrap();
        self.send_control(ControlMessage::QualityUpdate {
            preset,
            fps,
            priority,
        });
    }

    fn format_requested_vs_delivered(&self, path: TransportPath, del_w: u32, del_h: u32, del_fps: u64) -> String {
        let req_p = *self.requested_preset.lock().unwrap();
        let req_f = *self.requested_fps.lock().unwrap();
        let prof = self.current_priority_label();
        let req_lbl = format!("{}{} ({prof})", self.current_quality_label(), self.current_fps_label());
        let del_lbl = format!("{del_w}x{del_h}@{del_fps}fps");
        let target_h = req_p.target_height().unwrap_or(1080);
        let target_fps = req_f.as_hz() as u64;

        let reason = if del_h > 0 && req_p != QualityPreset::Auto && del_h + 40 < target_h {
            Some("resolução física do monitor do host menor que o pedido")
        } else if del_fps > 0 && del_fps + 8 < target_fps {
            if path.is_relay() {
                Some("tela parada ou limite de banda do Relay 443")
            } else {
                Some("tela parada (FPS adaptativo) ou limite do encoder")
            }
        } else {
            None
        };

        if let Some(why) = reason {
            format!("Pedido: {req_lbl} | Entregue: {del_lbl} ({why})")
        } else {
            format!("Pedido: {req_lbl} | Entregue: {del_lbl}")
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

/// Calcula o retângulo exato de desenho mantendo proporção (letterbox) ou modo 1:1 (100%).
fn compute_video_viewport(
    frame_w: u32,
    frame_h: u32,
    area_x: i32,
    area_y: i32,
    area_w: i32,
    area_h: i32,
    mode: ScaleMode,
    scroll_x: i32,
    scroll_y: i32,
) -> VideoViewport {
    let fw = frame_w.max(1) as i32;
    let fh = frame_h.max(1) as i32;
    let aw = area_w.max(1);
    let ah = area_h.max(1);

    match mode {
        ScaleMode::Fit => {
            // Seção 2.1: nunca esticar um stream de resolução menor que a janela (mantém nitidez 1:1 no máximo)!
            let scale = (aw as f64 / fw as f64).min(ah as f64 / fh as f64).min(1.0);
            let dst_w = ((fw as f64 * scale).round() as i32).clamp(1, aw);
            let dst_h = ((fh as f64 * scale).round() as i32).clamp(1, ah);
            let dst_x = area_x + (aw - dst_w) / 2;
            let dst_y = area_y + (ah - dst_h) / 2;
            VideoViewport {
                dst_x,
                dst_y,
                dst_w,
                dst_h,
                src_x: 0,
                src_y: 0,
                src_w: fw,
                src_h: fh,
                frame_w: fw,
                frame_h: fh,
            }
        }
        ScaleMode::OneToOne => {
            let vis_w = fw.min(aw);
            let vis_h = fh.min(ah);
            let max_sx = (fw - vis_w).max(0);
            let max_sy = (fh - vis_h).max(0);
            let sx = scroll_x.clamp(0, max_sx);
            let sy = scroll_y.clamp(0, max_sy);
            let dst_x = area_x + (aw - vis_w) / 2;
            let dst_y = area_y + (ah - vis_h) / 2;
            VideoViewport {
                dst_x,
                dst_y,
                dst_w: vis_w,
                dst_h: vis_h,
                src_x: sx,
                src_y: sy,
                src_w: vis_w,
                src_h: vis_h,
                frame_w: fw,
                frame_h: fh,
            }
        }
        ScaleMode::Fill => {
            // Preenche toda a área sem barras pretas preservando proporção (crop simétrico)
            let scale = (aw as f64 / fw as f64).max(ah as f64 / fh as f64);
            let src_w = ((aw as f64 / scale).round() as i32).clamp(1, fw);
            let src_h = ((ah as f64 / scale).round() as i32).clamp(1, fh);
            let src_x = (fw - src_w) / 2;
            let src_y = (fh - src_h) / 2;
            VideoViewport {
                dst_x: area_x,
                dst_y: area_y,
                dst_w: aw,
                dst_h: ah,
                src_x,
                src_y,
                src_w,
                src_h,
                frame_w: fw,
                frame_h: fh,
            }
        }
    }
}

/// Mapeia posição do mouse na janela do Viewer para coordenadas normalizadas [0..65535] do Host.
fn map_mouse_to_host(x: i32, y: i32, vp: VideoViewport) -> Option<(u16, u16)> {
    if vp.dst_w <= 0 || vp.dst_h <= 0 || vp.frame_w <= 0 || vp.frame_h <= 0 {
        return None;
    }
    let rx = (x - vp.dst_x).clamp(0, vp.dst_w);
    let ry = (y - vp.dst_y).clamp(0, vp.dst_h);
    let host_x = vp.src_x + ((rx as i64 * vp.src_w as i64) / vp.dst_w as i64) as i32;
    let host_y = vp.src_y + ((ry as i64 * vp.src_h as i64) / vp.dst_h as i64) as i32;
    Some(normalize_abs_coords(host_x, host_y, vp.frame_w, vp.frame_h))
}

fn route_colors_bgr(path: TransportPath) -> (u32, u32, &'static str) {
    match path {
        TransportPath::LanQuic => (0x001E_2D1A, 0x008C_D63D, "LAN Direta (UDP)"),
        TransportPath::LanTcpTls => (0x001E_2D1A, 0x008C_D63D, "LAN Direta (TCP)"),
        TransportPath::P2pQuic => (0x002B_2314, 0x00E8_C85B, "P2P Direto (UDP)"),
        TransportPath::CloudflareWss443 => (0x0012_263A, 0x0066_C4F2, "Relay 443 (Econômico)"),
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

fn parse_cli() -> (String, String, bool) {
    let mut target = String::new();
    let mut signal_url = std::env::var("KAZE_SIGNALING_URL").unwrap_or_default();
    let mut force_direct = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--signal-url" {
            if let Some(u) = it.next() {
                signal_url = u;
            }
        } else if a == "--force-direct" {
            force_direct = true;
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
    (target, signal_url, force_direct)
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
    // DPI Awareness Per-Monitor V2: evita zoom/borrão/corte do DWM em telas 125% ou 150%!
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("KazeLink.Desktop.App"));
    }

    let (raw_target, signal_url, force_direct) = parse_cli();
    let clean_target = if let Some(parsed) = parse_deep_link(&raw_target) {
        normalize_device_id(&parsed.addr.unwrap_or(parsed.code))
    } else {
        normalize_device_id(&raw_target)
    };

    append_log(
        "kaze-viewer",
        "INFO",
        &format!(
            "Abrindo Viewer v{} | target='{clean_target}' | signal='{signal_url}' | force_direct={force_direct}",
            env!("CARGO_PKG_VERSION")
        ),
    );

    let shared = Arc::new(ViewerShared {
        target_raw: clean_target.clone(),
        signal_url,
        force_direct_mode: AtomicBool::new(force_direct),
        phase: Mutex::new(UiPhase::Connecting {
            steps: vec![format!("• Preparando conexão com {clean_target}...")],
        }),
        sender: Mutex::new(None),
        retry_requested: AtomicBool::new(false),
        reconnect_now: AtomicBool::new(false),
        cancel_requested: AtomicBool::new(false),
        running: AtomicBool::new(true),
        epoch: Instant::now(),
        seq: AtomicU64::new(0),
        framebuffer: Mutex::new(None),
        backbuffer: Mutex::new(GdiBackBuffer::default()),
        last_mouse_send: Mutex::new(Instant::now() - Duration::from_secs(1)),
        viewport: Mutex::new(VideoViewport::default()),
        scale_mode: Mutex::new(ScaleMode::Fit),
        scroll_x: AtomicI32::new(0),
        scroll_y: AtomicI32::new(0),
        last_rtt_us: AtomicU64::new(0),
        fps: AtomicU64::new(0),
        bitrate_kbps: AtomicU64::new(0),
        codec_label: Mutex::new("H.264".into()),
        control_state: Mutex::new(ControlOwnerState::RemoteActive),
        monitors: Mutex::new(Vec::new()),
        selected_monitor: Mutex::new(0),
        requested_preset: Mutex::new(QualityPreset::Auto),
        requested_fps: Mutex::new(FpsTarget::Fps30),
        requested_priority: Mutex::new(PriorityMode::Sharpness),
        active_profile_label: Mutex::new("Texto/Painel".into()),
        audio_on: AtomicBool::new(true),
        hud_on: AtomicBool::new(true),
        remote_name: Mutex::new(clean_target.clone()),
        last_direct_fail_reason: Mutex::new(String::new()),
        last_lan_candidates: Mutex::new(Vec::new()),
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
        force_direct_rect: Mutex::new(RECT::default()),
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
                    net_shared.reconnect_now.store(false, Ordering::SeqCst);
                    net_shared.cancel_requested.store(false, Ordering::SeqCst);
                    run_connection_cycle(net_shared.clone(), hwnd_raw).await;

                    if net_shared.reconnect_now.swap(false, Ordering::SeqCst) {
                        continue;
                    }

                    while net_shared.running.load(Ordering::Relaxed)
                        && !net_shared.retry_requested.load(Ordering::Relaxed)
                    {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                }
            });
        })?;

    unsafe {
        let _ = SetTimer(hwnd, TIMER_UI_TICK, 250, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        shared.running.store(false, Ordering::SeqCst);
        let _ = KillTimer(hwnd, TIMER_UI_TICK);
    }

    if let Some(tx) = shared.sender.lock().unwrap().take() {
        let _ = tx.send_control(ControlMessage::Disconnect {
            reason: "Viewer fechado".into(),
        });
        tx.close();
    }
    Ok(())
}

/// Tenta conectar em paralelo (UDP/QUIC + TCP/TLS) em um endereço direto na LAN.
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
            .map_err(|_| "timeout UDP/QUIC".to_string())?
            .map_err(|e| e.to_string())?;
        SessionLink::from_quic(conn, Some(ep), false, TransportPath::LanQuic)
            .await
            .map_err(|e| e.to_string())
    };

    let tcp_fut = async move {
        // Pequeno atraso de 100 ms para preferir UDP/QUIC quando ambos respondem
        tokio::time::sleep(Duration::from_millis(100)).await;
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
        "UDP ({}) / TCP ({})",
        q_err.unwrap_or_default(),
        t_err.unwrap_or_default()
    ))
}

/// Corre TODOS os candidatos LAN em paralelo (UDP/QUIC + TCP/TLS) retornando o primeiro que conectar.
async fn race_all_lan_candidates(
    candidates: &[SocketAddr],
    timeout: Duration,
) -> Result<SessionLink, Vec<String>> {
    if candidates.is_empty() {
        return Err(vec!["nenhum IP LAN anunciado".into()]);
    }
    let mut join_set = tokio::task::JoinSet::new();
    for &addr in candidates {
        join_set.spawn(async move {
            let r = race_direct_lan_addr(addr, timeout).await;
            (addr, r)
        });
    }
    let mut errors = Vec::new();
    while let Some(res) = join_set.join_next().await {
        match res {
            Ok((addr, Ok(link))) => {
                append_log(
                    "kaze-viewer",
                    "INFO",
                    &format!("LAN Direta venceu em {addr} via {}", link.path.label_pt()),
                );
                join_set.abort_all();
                return Ok(link);
            }
            Ok((addr, Err(e))) => {
                errors.push(format!("{addr}: {e}"));
            }
            Err(_) => {}
        }
    }
    Err(errors)
}

async fn establish_session_link(
    shared: &Arc<ViewerShared>,
    hwnd_raw: isize,
    id: &DeviceIdentity,
) -> Result<SessionLink, (String, String)> {
    let target = shared.target_raw.trim();
    let force_direct = shared.force_direct_mode.load(Ordering::Relaxed);

    // Caso 1: IP ou IP:porta direto -> corrida UDP/QUIC + TCP/TLS
    if let Some(direct_addr) = parse_direct_addr(target) {
        *shared.last_lan_candidates.lock().unwrap() = vec![direct_addr];
        shared.set_steps(
            vec![
                format!("• Conectando diretamente em {direct_addr}..."),
                "• Testando LAN Direta (UDP 45891 e TCP 45892 em paralelo)...".into(),
            ],
            hwnd_raw,
        );
        append_log("kaze-viewer", "INFO", &format!("Conexão direta (UDP+TCP) para {direct_addr}"));
        return race_direct_lan_addr(direct_addr, Duration::from_secs(6))
            .await
            .map_err(|e| {
                (
                    "Computador não respondeu no IP direto".into(),
                    format!(
                        "Sem resposta de {direct_addr}.\nVerifique se os dois PCs estão no mesmo Wi-Fi/roteador e com 'Permitir acesso' ativo.\nDetalhe: {e}"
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
        *shared.last_lan_candidates.lock().unwrap() = vec![p.addr];
        return race_direct_lan_addr(p.addr, Duration::from_secs(5))
            .await
            .map_err(|e| {
                (
                    "Não foi possível conectar ao PC da rede local".into(),
                    format!("Encontramos {}, mas a conexão falhou ({e}).", p.device_name),
                )
            });
    }

    // Caso 3: Código de acesso ou ID permanente -> Sinalização + LAN Direta > P2P > Relay 443
    shared.set_steps(
        vec!["• Verificando interfaces de rede locais e servidor Kaze Link...".into()],
        hwnd_raw,
    );

    let std_sock = StdUdpSocket::bind("0.0.0.0:0")
        .map_err(|e| ("Erro de rede local".into(), e.to_string()))?;
    let local_port = std_sock.local_addr().map(|a| a.port()).unwrap_or(0);
    let my_lan_ips = discover_lan_ipv4s();
    let lan_addrs: Vec<String> = my_lan_ips
        .iter()
        .map(|ip| format!("{ip}:{local_port}"))
        .collect();

    // Em paralelo ao STUN/sinalização, já escaneia beacon LAN (UDP 45890) para descoberta imediata!
    let lan_scan_task = tokio::task::spawn_blocking(|| {
        scan_lan_peers(DEFAULT_DISCOVERY_PORT, Duration::from_millis(900))
    });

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
        &format!(
            "Rede cliente | lan_fisicas={:?} | public={:?} | nat={}",
            my_lan_ips, nat.public_addr, nat.nat_type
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

    // Monta lista deduplicada de candidatos LAN: beacon ao vivo (mesmo fingerprint) + IPs anunciados pela sinalização
    let mut lan_candidates: Vec<SocketAddr> = Vec::new();
    if let Ok(scanned) = lan_scan_task.await {
        for peer in scanned {
            if !host.fingerprint.is_empty() && peer.fingerprint == host.fingerprint {
                if !lan_candidates.contains(&peer.addr) {
                    lan_candidates.push(peer.addr);
                }
            }
        }
    }
    for lan_s in &host.local_addrs {
        if let Ok(addr) = lan_s.parse::<SocketAddr>() {
            if !lan_candidates.contains(&addr) {
                lan_candidates.push(addr);
            }
        }
    }
    // Prioriza IPs da mesma sub-rede /24 primeiro!
    lan_candidates.sort_by_key(|a| match a.ip() {
        IpAddr::V4(v4) if my_lan_ips.iter().any(|&my| same_ipv4_subnet24(my, v4)) => 0u8,
        _ => 1u8,
    });
    *shared.last_lan_candidates.lock().unwrap() = lan_candidates.clone();

    let same_subnet = lan_candidates.iter().any(|a| match a.ip() {
        IpAddr::V4(v4) => my_lan_ips.iter().any(|&my| same_ipv4_subnet24(my, v4)),
        _ => false,
    });

    append_log(
        "kaze-viewer",
        "INFO",
        &format!(
            "Resolvido: host={} | lan_candidates={:?} | same_subnet={} | public={:?} | host_nat={} | force_direct={}",
            host.device_name, lan_candidates, same_subnet, host.public_addr, host.nat_type, force_direct
        ),
    );

    // 1) PRIORIDADE 1: LAN DIRETA (todos os IPs LAN em paralelo, UDP/QUIC + TCP/TLS)
    shared.set_steps(
        vec![
            "✓ Servidor Kaze Link alcançado".into(),
            format!("✓ Computador encontrado: {}", host.device_name),
            format!(
                "• [1/3] Testando LAN Direta ({} candidato(s), UDP + TCP)...",
                lan_candidates.len()
            ),
        ],
        hwnd_raw,
    );

    let lan_timeout = if same_subnet || force_direct {
        Duration::from_millis(2400)
    } else {
        Duration::from_millis(1200)
    };

    let lan_errs = match race_all_lan_candidates(&lan_candidates, lan_timeout).await {
        Ok(link) => return Ok(link),
        Err(errs) => {
            append_log(
                "kaze-viewer",
                "INFO",
                &format!("LAN Direta falhou (same_subnet={same_subnet}): {:?}", errs),
            );
            let reason = if !same_subnet {
                format!(
                    "Sub-redes diferentes (este PC: {:?} vs Host: {:?})",
                    my_lan_ips,
                    lan_candidates.iter().map(|a| a.ip()).collect::<Vec<_>>()
                )
            } else {
                format!(
                    "LAN {} sem resposta (UDP 45891 / TCP 45892 — verifique Firewall ou AP Isolation)",
                    lan_candidates
                        .first()
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| "desconhecida".into())
                )
            };
            *shared.last_direct_fail_reason.lock().unwrap() = reason;
            errs
        }
    };

    if shared.cancel_requested.load(Ordering::Relaxed) {
        return Err(("Conexão cancelada".into(), "Conexão cancelada pelo usuário.".into()));
    }

    // 2) PRIORIDADE 2: P2P Direto pela Internet (UDP hole punching) + PRIORIDADE 3: Relay Cloudflare 443
    let client_is_cgnat = nat.nat_type.to_ascii_lowercase().contains("simetrico")
        || nat.nat_type.to_ascii_lowercase().contains("cgnat");
    let host_is_cgnat = host.nat_type.to_ascii_lowercase().contains("simetrico")
        || host.nat_type.to_ascii_lowercase().contains("cgnat");

    let mut steps = vec![
        "✓ Servidor Kaze Link alcançado".into(),
        format!("✓ Computador encontrado: {}", host.device_name),
        if same_subnet {
            "✗ LAN Direta sem resposta (verifique Firewall UDP 45891 / TCP 45892 no host)".into()
        } else {
            format!(
                "• Sub-redes diferentes (você: {:?} vs host: {:?}) — tentando P2P direto...",
                my_lan_ips,
                lan_candidates
                    .iter()
                    .map(|a| a.ip())
                    .collect::<Vec<_>>()
            )
        },
        "• [2/3] Tentando P2P Direto pela internet (UDP hole punching)...".into(),
    ];
    if !force_direct {
        steps.push("• [3/3] Relay Cloudflare 443 pronto apenas como último recurso...".into());
    }
    shared.set_steps(steps, hwnd_raw);

    let p2p_pub: Option<SocketAddr> = host
        .public_addr
        .as_deref()
        .and_then(|s| s.parse::<SocketAddr>().ok());

    // Dá tempo real para P2P vencer ANTES do Relay (3.5s se pelo menos um lado é Cone; 1.8s se ambos são CGNAT)
    let relay_delay = if p2p_pub.is_none() {
        Duration::from_millis(200)
    } else if client_is_cgnat && host_is_cgnat {
        Duration::from_millis(1800)
    } else {
        Duration::from_millis(3500)
    };

    let p2p_fut = async move {
        let Some(pub_addr) = p2p_pub else {
            return Err("sem endereço público STUN".to_string());
        };
        if let Ok(sock_p) = std_sock.try_clone() {
            let _ = tokio::task::spawn_blocking(move || {
                punch_udp_hole(&sock_p, pub_addr, 8);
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

    if force_direct {
        return match p2p_fut.await {
            Ok(link) => {
                append_log("kaze-viewer", "INFO", "Forçar Direta venceu via P2P Direto (UDP)");
                Ok(link)
            }
            Err(p2p_e) => {
                let my_ip_str = my_lan_ips
                    .first()
                    .map(Ipv4Addr::to_string)
                    .unwrap_or_else(|| "nenhum".into());
                let host_ip_str = lan_candidates
                    .first()
                    .map(|a| a.to_string())
                    .unwrap_or_else(|| "nenhum".into());
                let hint = if !same_subnet {
                    format!(
                        "ATENÇÃO: Os dois PCs estão em redes locais DIFERENTES (Desktop: {my_ip_str} vs Notebook: {host_ip_str}). Conecte os dois no mesmo roteador/Wi-Fi para obter LAN Direta a 60 FPS e < 20 ms!"
                    )
                } else {
                    "Mesma sub-rede detectada, mas o host não respondeu em UDP 45891 nem TCP 45892. Libere o Firewall no host ou desative 'Isolamento de AP (AP Isolation)' no Wi-Fi.".into()
                };
                Err((
                    "Conexão direta (LAN/P2P) indisponível".into(),
                    format!(
                        "{hint}\nLAN: {} | P2P: {p2p_e} (Seu NAT: {} / Host: {})",
                        lan_errs.join("; "),
                        nat.nat_type,
                        host.nat_type
                    ),
                ))
            }
        };
    }

    let sig_for_relay = shared.signal_url.clone();
    let sid_for_relay = relay_sid.clone();
    let relay_fut = async move {
        if sid_for_relay.is_empty() {
            return Err("relay não oferecido".to_string());
        }
        tokio::time::sleep(relay_delay).await;
        append_log(
            "kaze-viewer",
            "INFO",
            &format!("LAN e P2P não responderam em {:?}; ativando Relay Cloudflare 443 (sala {sid_for_relay})", relay_delay),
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
                    append_log("kaze-viewer", "INFO", &format!("P2P UDP falhou ({e}), aguardando Relay 443"));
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
            "Tentamos LAN Direta ({}), P2P ({}) e Relay 443 ({}). Clique em 'Diagnosticar' para abrir os logs.",
            lan_errs.join("; "),
            p2p_err.unwrap_or_default(),
            relay_err.unwrap_or_default()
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

    let active_path = link.path;
    let path_label = active_path.label_pt().to_string();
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
                detail: format!("Não foi possível iniciar a sessão ({e})."),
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

    if let Ok(Some(ControlMessage::MonitorList(mons))) =
        tokio::time::timeout(Duration::from_secs(2), link.ctrl_rx.recv()).await
    {
        *shared.monitors.lock().unwrap() = mons;
    }

    *shared.sender.lock().unwrap() = Some(link.sender.clone());
    *shared.toolbar_last_hover.lock().unwrap() = Instant::now();
    shared.toolbar_visible.store(true, Ordering::Relaxed);
    shared.set_phase(UiPhase::Connected { path: active_path }, hwnd_raw);
    append_log(
        "kaze-viewer",
        "INFO",
        &format!("Sessão ativa e aprovada via {path_label}."),
    );

    let session_alive = Arc::new(AtomicBool::new(true));

    // Task de upgrade automático em segundo plano: se estiver em Relay 443 e LAN direta ficar acessível, migra!
    let upgrade_task = if active_path.is_relay() {
        let sh_up = shared.clone();
        let alive_up = session_alive.clone();
        Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(12)).await;
                if !alive_up.load(Ordering::Relaxed) || !sh_up.running.load(Ordering::Relaxed) {
                    break;
                }
                let cands = sh_up.last_lan_candidates.lock().unwrap().clone();
                for addr in cands {
                    let tcp_addr = SocketAddr::new(
                        addr.ip(),
                        if addr.port() == DEFAULT_QUIC_PORT {
                            DEFAULT_TCP_TLS_PORT
                        } else {
                            addr.port().saturating_add(1)
                        },
                    );
                    let ok = probe_direct_quic(addr, Duration::from_millis(700)).await.is_ok()
                        || probe_direct_tcp_tls(tcp_addr, Duration::from_millis(700)).await.is_ok();
                    if ok {
                        append_log(
                            "kaze-viewer",
                            "INFO",
                            &format!("Rota LAN direta detectada em {addr} durante Relay — migrando automaticamente!"),
                        );
                        sh_up.reconnect_now.store(true, Ordering::SeqCst);
                        alive_up.store(false, Ordering::SeqCst);
                        return;
                    }
                }
            }
        }))
    } else {
        None
    };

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

    // Task de leitura de InputAck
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

    // Thread de decodificação de vídeo com recuperação instantânea de IDR e cálculo real de bitrate
    let mb_dec = link.video_mailbox.clone();
    let sh_dec = shared.clone();
    let alive_dec = session_alive.clone();
    let dec_handle = std::thread::spawn(move || {
        let mut decoder = HybridVideoDecoder::new();
        let mut frame_counter = 0u64;
        let mut bytes_accum = 0u64;
        let mut fps_timer = Instant::now();
        while alive_dec.load(Ordering::Relaxed) && sh_dec.running.load(Ordering::Relaxed) {
            if mb_dec.take_keyframe_needed() {
                sh_dec.send_control(ControlMessage::RequestKeyframe);
            }
            if let Some(vf) = mb_dec.take_latest() {
                bytes_accum += vf.payload.len() as u64;
                let cname = match vf.codec {
                    VideoCodec::H264 => "H.264 BT.709",
                    VideoCodec::Hevc => "HEVC",
                    VideoCodec::KazeTileLz4 => "4:4:4 Nítido",
                };
                {
                    let mut cl = sh_dec.codec_label.lock().unwrap();
                    if cl.as_str() != cname {
                        *cl = cname.to_string();
                    }
                }
                match decoder.decode(vf.codec, vf.width as u32, vf.height as u32, &vf.payload) {
                    Ok(Some(pixels)) => {
                        *sh_dec.framebuffer.lock().unwrap() =
                            Some(Arc::new((vf.width as u32, vf.height as u32, pixels.to_vec())));
                        frame_counter += 1;
                        unsafe {
                            let _ = InvalidateRect(HWND(hwnd_raw as _), None, false);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        sh_dec.send_control(ControlMessage::RequestKeyframe);
                    }
                }
                let el = fps_timer.elapsed();
                if el >= Duration::from_secs(1) {
                    sh_dec.fps.store(frame_counter, Ordering::Relaxed);
                    let kbps = ((bytes_accum as f64 * 8.0) / el.as_secs_f64() / 1000.0) as u64;
                    sh_dec.bitrate_kbps.store(kbps, Ordering::Relaxed);
                    frame_counter = 0;
                    bytes_accum = 0;
                    fps_timer = Instant::now();
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });

    while session_alive.load(Ordering::Relaxed)
        && shared.running.load(Ordering::Relaxed)
        && !shared.reconnect_now.load(Ordering::Relaxed)
        && !link.sender.is_closed()
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    session_alive.store(false, Ordering::SeqCst);
    *shared.sender.lock().unwrap() = None;
    link.sender.close();
    ctrl_task.abort();
    ack_task.abort();
    if let Some(t) = upgrade_task {
        t.abort();
    }
    let _ = dec_handle.join();

    if shared.running.load(Ordering::Relaxed) && !shared.reconnect_now.load(Ordering::Relaxed) {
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
    let class_name = w!("KazeLinkViewerClassV4");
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
        80,
        50,
        1320,
        800,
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

unsafe fn show_popup_menu(
    hwnd: HWND,
    screen_x: i32,
    screen_y: i32,
    items: &[(usize, &str, bool)],
) -> Option<usize> {
    let Ok(menu) = CreatePopupMenu() else {
        return None;
    };
    for &(id, label, checked) in items {
        let mut flags = MF_STRING;
        if checked {
            flags |= MF_CHECKED;
        }
        let wlbl: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = AppendMenuW(menu, flags, id, PCWSTR(wlbl.as_ptr()));
    }
    let _ = SetForegroundWindow(hwnd);
    let chosen = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
        screen_x,
        screen_y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    if chosen.0 > 0 {
        Some(chosen.0 as usize)
    } else {
        None
    }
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
            WM_ERASEBKGND => {
                // Double buffering real no WM_PAINT: nunca deixa o Windows apagar o fundo para preto/branco!
                return LRESULT(1);
            }
            WM_TIMER => {
                if wparam.0 == TIMER_UI_TICK {
                    if !shared.running.load(Ordering::Relaxed) {
                        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                        return LRESULT(0);
                    }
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
                        UiPhase::Connected { path } => {
                            let fps = shared.fps.load(Ordering::Relaxed);
                            let rtt_ms = shared.last_rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
                            let kbps = shared.bitrate_kbps.load(Ordering::Relaxed);
                            let mbps = kbps as f64 / 1000.0;
                            let codec = shared.codec_label.lock().unwrap().clone();
                            let rname = shared.remote_name.lock().unwrap().clone();
                            let (_, _, route_lbl) = route_colors_bgr(path);
                            let st_txt = match *shared.control_state.lock().unwrap() {
                                ControlOwnerState::RemoteActive => "Você no controle".to_string(),
                                ControlOwnerState::OwnerPriority { remaining_ms } => {
                                    format!("Dono assumiu ({:.1}s)", remaining_ms as f64 / 1000.0)
                                }
                                ControlOwnerState::ViewOnly => "Somente visualização".to_string(),
                            };
                            format!(
                                "Kaze Link · {rname} | {route_lbl} | {fps} FPS | {rtt_ms:.0} ms | {mbps:.1} Mbps | {codec} | {st_txt}"
                            )
                        }
                    };
                    let title_w: Vec<u16> = title_str.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = SetWindowTextW(hwnd, PCWSTR(title_w.as_ptr()));
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let screen_dc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let win_w = (rc.right - rc.left).max(1);
                let win_h = (rc.bottom - rc.top).max(1);

                // Desenha TUDO no BackBuffer offscreen (mem_dc) e transfere atomicamente com BitBlt -> ZERO pisca-pisca!
                let mut bb = shared.backbuffer.lock().unwrap();
                let (hdc, font) = bb.ensure(screen_dc, win_w, win_h);

                let bg_brush = CreateSolidBrush(COLORREF(0x0010_0B08));
                FillRect(hdc, &rc, bg_brush);
                let _ = DeleteObject(bg_brush);

                SetBkMode(hdc, TRANSPARENT);
                let old_font = SelectObject(hdc, font);

                let phase = shared.phase.lock().unwrap().clone();
                match phase {
                    UiPhase::Connecting { steps } => {
                        let card = RECT {
                            left: (win_w / 2 - 340).max(20),
                            top: (win_h / 2 - 150).max(20),
                            right: (win_w / 2 + 340).min(win_w - 20),
                            bottom: (win_h / 2 + 150).min(win_h - 20),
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

                        let mut y_step = card.top + 66;
                        for line in &steps {
                            let color = if line.starts_with('✓') {
                                0x008C_D63D
                            } else if line.starts_with('✗') {
                                0x0078_74F2
                            } else {
                                0x00E9_EFF2
                            };
                            SetTextColor(hdc, COLORREF(color));
                            let mut sr = RECT {
                                left: card.left + 28,
                                top: y_step,
                                right: card.right - 28,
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
                            left: (win_w / 2 - 380).max(20),
                            top: (win_h / 2 - 145).max(20),
                            right: (win_w / 2 + 380).min(win_w - 20),
                            bottom: (win_h / 2 + 145).min(win_h - 20),
                        };
                        let card_br = CreateSolidBrush(COLORREF(0x001B_120D));
                        FillRect(hdc, &card, card_br);
                        let _ = DeleteObject(card_br);

                        SetTextColor(hdc, COLORREF(0x0078_74F2));
                        let mut tr = RECT {
                            left: card.left + 20,
                            top: card.top + 20,
                            right: card.right - 20,
                            bottom: card.top + 50,
                        };
                        let mut t: Vec<u16> = title.encode_utf16().collect();
                        DrawTextW(hdc, &mut t, &mut tr, DT_CENTER | DT_SINGLELINE);

                        SetTextColor(hdc, COLORREF(0x00C8_B4A6));
                        let mut dr = RECT {
                            left: card.left + 28,
                            top: card.top + 58,
                            right: card.right - 28,
                            bottom: card.bottom - 68,
                        };
                        let mut d: Vec<u16> = detail.encode_utf16().collect();
                        DrawTextW(hdc, &mut d, &mut dr, DT_CENTER | DT_WORDBREAK);

                        let r_retry = RECT {
                            left: win_w / 2 - 310,
                            top: card.bottom - 52,
                            right: win_w / 2 - 155,
                            bottom: card.bottom - 18,
                        };
                        let r_direct = RECT {
                            left: win_w / 2 - 145,
                            top: card.bottom - 52,
                            right: win_w / 2 + 15,
                            bottom: card.bottom - 18,
                        };
                        let r_diag = RECT {
                            left: win_w / 2 + 25,
                            top: card.bottom - 52,
                            right: win_w / 2 + 160,
                            bottom: card.bottom - 18,
                        };
                        let r_close = RECT {
                            left: win_w / 2 + 170,
                            top: card.bottom - 52,
                            right: win_w / 2 + 310,
                            bottom: card.bottom - 18,
                        };
                        *shared.retry_rect.lock().unwrap() = r_retry;
                        *shared.force_direct_rect.lock().unwrap() = r_direct;
                        *shared.diag_rect.lock().unwrap() = r_diag;
                        *shared.close_rect.lock().unwrap() = r_close;
                        draw_box_button(hdc, r_retry, 0x00E8_C85B, 0x001B_1305, "Tentar novamente");
                        draw_box_button(hdc, r_direct, 0x001E_2D1A, 0x008C_D63D, "Forçar Direta");
                        draw_box_button(hdc, r_diag, 0x0029_1C14, 0x00E8_C85B, "Diagnosticar");
                        draw_box_button(hdc, r_close, 0x0029_1C14, 0x00E9_EFF2, "Fechar");
                    }
                    UiPhase::Connected { path } => {
                        let show_bar = shared.is_toolbar_shown();
                        let relay_h = if path.is_relay() { RELAY_BANNER_H } else { 0 };
                        // Vídeo fica ancorado no topo (logo abaixo do banner de Relay se houver) — barra flutuante NUNCA dá pulo na tela!
                        let top_off = relay_h;
                        let vid_area_h = (win_h - top_off).max(1);

                        // Aviso transparente quando operando via Relay Cloudflare (sem impor 540p/720p!)
                        if path.is_relay() {
                            let r_warn = RECT {
                                left: 0,
                                top: 0,
                                right: win_w,
                                bottom: RELAY_BANNER_H,
                            };
                            let wbr = CreateSolidBrush(COLORREF(0x0012_263A));
                            FillRect(hdc, &r_warn, wbr);
                            let _ = DeleteObject(wbr);
                            SetTextColor(hdc, COLORREF(0x0066_C4F2));
                            let prof = shared.current_priority_label();
                            let msg_txt = format!(
                                "Relay Cloudflare 443 · Resolução Nativa ({prof}) · Passe o mouse no topo p/ trocar qualidade/perfil"
                            );
                            let mut wr = r_warn;
                            let mut wt: Vec<u16> = msg_txt.encode_utf16().collect();
                            DrawTextW(hdc, &mut wt, &mut wr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                        }

                        // Clona Arc em nanossegundos e solta o mutex ANTES do StretchDIBits (zero travamento com decoder!)
                        let frame_arc = shared.framebuffer.lock().unwrap().clone();
                        if let Some(frame_ref) = frame_arc {
                            let (w, h, ref pixels) = *frame_ref;
                            let mode = *shared.scale_mode.lock().unwrap();
                            let sx = shared.scroll_x.load(Ordering::Relaxed);
                            let sy = shared.scroll_y.load(Ordering::Relaxed);
                            let vp = compute_video_viewport(
                                w,
                                h,
                                0,
                                top_off,
                                win_w,
                                vid_area_h,
                                mode,
                                sx,
                                sy,
                            );
                            *shared.viewport.lock().unwrap() = vp;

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
                            let _ = SetStretchBltMode(hdc, HALFTONE);
                            let _ = SetBrushOrgEx(hdc, 0, 0, None);
                            let dib_src_y = (h as i32 - (vp.src_y + vp.src_h)).max(0);
                            StretchDIBits(
                                hdc,
                                vp.dst_x,
                                vp.dst_y,
                                vp.dst_w,
                                vp.dst_h,
                                vp.src_x,
                                dib_src_y,
                                vp.src_w,
                                vp.src_h,
                                Some(pixels.as_ptr() as *const _),
                                &bmi,
                                DIB_RGB_COLORS,
                                SRCCOPY,
                            );

                            if shared.hud_on.load(Ordering::Relaxed) {
                                let (r_bg, r_fg, r_lbl) = route_colors_bgr(path);
                                let fps = shared.fps.load(Ordering::Relaxed);
                                let rtt = shared.last_rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
                                let mbps = shared.bitrate_kbps.load(Ordering::Relaxed) as f64 / 1000.0;
                                let codec = shared.codec_label.lock().unwrap().clone();
                                let rvd = shared.format_requested_vs_delivered(path, w, h, fps);
                                let hud_text = format!(
                                    " {r_lbl} · {rvd} · {rtt:.0} ms · {mbps:.1} Mbps · {codec} "
                                );
                                let hud_w = (hud_text.len() as i32 * 7 + 22).min(win_w - 24);
                                let hud_top = if show_bar { TOOLBAR_H + 8 } else { top_off + 8 };
                                let hud_r = RECT {
                                    left: 12,
                                    top: hud_top,
                                    right: 12 + hud_w,
                                    bottom: hud_top + 26,
                                };
                                let hud_br = CreateSolidBrush(COLORREF(r_bg));
                                FillRect(hdc, &hud_r, hud_br);
                                let _ = DeleteObject(hud_br);
                                SetTextColor(hdc, COLORREF(r_fg));
                                let mut txt: Vec<u16> = hud_text.encode_utf16().collect();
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
                                "Conectado! Recebendo primeiro quadro completo..."
                                    .encode_utf16()
                                    .collect();
                            DrawTextW(hdc, &mut t, &mut mr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                        }

                        // Barra superior auto-oculta
                        if show_bar {
                            let bar = RECT { left: 0, top: 0, right: win_w, bottom: TOOLBAR_H };
                            let bar_br = CreateSolidBrush(COLORREF(0x001B_120D));
                            FillRect(hdc, &bar, bar_br);
                            let _ = DeleteObject(bar_br);

                            let q_label = shared.current_quality_label();
                            let fps_label = shared.current_fps_label();
                            let prio_label = shared.current_priority_label();
                            let scale_label = match *shared.scale_mode.lock().unwrap() {
                                ScaleMode::Fit => "Escala: Ajustar ▾",
                                ScaleMode::OneToOne => "Escala: 100% ▾",
                                ScaleMode::Fill => "Escala: Preencher ▾",
                            };
                            let mon_idx = *shared.selected_monitor.lock().unwrap();
                            let mon_cnt = shared.monitors.lock().unwrap().len().max(1);
                            let mon_label = format!("Mon {}/{} ▾", mon_idx + 1, mon_cnt);
                            let aud_label = if shared.audio_on.load(Ordering::Relaxed) { "Áudio: ON ▾" } else { "Áudio: OFF ▾" };

                            let specs: [(&str, String, u32, u32); 8] = [
                                ("quality", format!("Res: {q_label} ▾"), 0x0029_1C14, 0x00E8_C85B),
                                ("fps", format!("FPS: {fps_label} ▾"), 0x0029_1C14, 0x00E9_EFF2),
                                ("priority", format!("{prio_label} ▾"), 0x0029_1C14, 0x00E9_EFF2),
                                ("scale", scale_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                                ("monitor", mon_label, 0x0029_1C14, 0x00E9_EFF2),
                                ("audio", aud_label.to_string(), 0x0029_1C14, 0x00E9_EFF2),
                                ("force_direct", "Tentar Direta".to_string(), 0x001E_2D1A, 0x008C_D63D),
                                ("disconnect", "Desconectar".to_string(), 0x0052_42C8, 0x00FF_FFFF),
                            ];

                            let mut btns = Vec::new();
                            let mut x = 10;
                            for (id, label, bg, fg) in &specs {
                                let w_btn = (label.len() as i32 * 7 + 18).max(70);
                                let r = RECT { left: x, top: 6, right: x + w_btn, bottom: TOOLBAR_H - 6 };
                                draw_box_button(hdc, r, *bg, *fg, label);
                                btns.push(ToolbarButton { id, x0: r.left, x1: r.right });
                                x += w_btn + 6;
                            }
                            *shared.buttons.lock().unwrap() = btns;

                            let (r_bg, r_fg, r_lbl) = route_colors_bgr(path);
                            if win_w - x > 130 {
                                let badge_r = RECT {
                                    left: (win_w - 210).max(x + 8),
                                    top: 6,
                                    right: win_w - 10,
                                    bottom: TOOLBAR_H - 6,
                                };
                                draw_box_button(hdc, badge_r, r_bg, r_fg, r_lbl);
                            }
                        } else {
                            let hint = RECT {
                                left: win_w / 2 - 44,
                                top: 0,
                                right: win_w / 2 + 44,
                                bottom: 5,
                            };
                            let hbr = CreateSolidBrush(COLORREF(0x00E8_C85B));
                            FillRect(hdc, &hint, hbr);
                            let _ = DeleteObject(hbr);
                        }
                    }
                }

                SelectObject(hdc, old_font);
                // Copia o quadro composto completo atomicamente para a tela -> ZERO flicker preto!
                let _ = BitBlt(screen_dc, 0, 0, win_w, win_h, hdc, 0, 0, SRCCOPY);
                drop(bb);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let connected_path = match *shared.phase.lock().unwrap() {
                    UiPhase::Connected { path } => Some(path),
                    _ => None,
                };
                if let Some(path) = connected_path {
                    if y < 10 || (shared.is_toolbar_shown() && y < TOOLBAR_H) {
                        shared.touch_toolbar(hwnd);
                    }
                    let over_toolbar = shared.is_toolbar_shown() && y < TOOLBAR_H;
                    let vp = *shared.viewport.lock().unwrap();
                    if !over_toolbar && y >= vp.dst_y {
                        if let Some((xn, yn)) = map_mouse_to_host(x, y, vp) {
                            shared.send_mouse_move_throttled(xn, yn, path.is_relay());
                        }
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
                            shared.force_direct_mode.store(false, Ordering::SeqCst);
                            shared.retry_requested.store(true, Ordering::SeqCst);
                            shared.set_steps(
                                vec![format!("• Reconectando em {}...", shared.target_raw)],
                                hwnd.0 as isize,
                            );
                        } else if pt_in_rect(x, y, *shared.force_direct_rect.lock().unwrap()) {
                            shared.force_direct_mode.store(true, Ordering::SeqCst);
                            shared.retry_requested.store(true, Ordering::SeqCst);
                            shared.set_steps(
                                vec![format!("• Forçando conexão direta (LAN/P2P) com {}...", shared.target_raw)],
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
                            .copied();
                        if let Some(btn) = clicked {
                            let mut pt = POINT { x: btn.x0, y: TOOLBAR_H };
                            let _ = ClientToScreen(hwnd, &mut pt);
                            match btn.id {
                                "quality" => {
                                    let cur = *shared.requested_preset.lock().unwrap();
                                    let items = [
                                        (1usize, "Nativa do monitor (Padrão)", cur == QualityPreset::Auto),
                                        (2, "4K Ultra HD (2160p)", cur == QualityPreset::Uhd4K),
                                        (3, "2K / QHD (1440p)", cur == QualityPreset::Qhd2K),
                                        (4, "Full HD (1080p)", cur == QualityPreset::Fhd1080),
                                        (5, "HD (720p)", cur == QualityPreset::Hd720),
                                    ];
                                    if let Some(sel) = show_popup_menu(hwnd, pt.x, pt.y, &items) {
                                        let next = match sel {
                                            2 => QualityPreset::Uhd4K,
                                            3 => QualityPreset::Qhd2K,
                                            4 => QualityPreset::Fhd1080,
                                            5 => QualityPreset::Hd720,
                                            _ => QualityPreset::Auto,
                                        };
                                        *shared.requested_preset.lock().unwrap() = next;
                                        shared.push_quality_update();
                                    }
                                }
                                "fps" => {
                                    let cur = *shared.requested_fps.lock().unwrap();
                                    let items = [
                                        (1usize, "15 FPS", matches!(cur, FpsTarget::Fps15)),
                                        (2, "30 FPS", matches!(cur, FpsTarget::Fps30)),
                                        (3, "60 FPS", matches!(cur, FpsTarget::Fps60)),
                                        (4, "90 FPS", matches!(cur, FpsTarget::Max(90))),
                                    ];
                                    if let Some(sel) = show_popup_menu(hwnd, pt.x, pt.y, &items) {
                                        let next = match sel {
                                            1 => FpsTarget::Fps15,
                                            2 => FpsTarget::Fps30,
                                            3 => FpsTarget::Fps60,
                                            _ => FpsTarget::Max(90),
                                        };
                                        *shared.requested_fps.lock().unwrap() = next;
                                        shared.push_quality_update();
                                    }
                                }
                                "priority" => {
                                    let cur_lbl = shared.current_priority_label();
                                    let items = [
                                        (1usize, "Texto/Painel (Padrão · Nativa · 30 FPS · 4:4:4)", cur_lbl == "Texto/Painel"),
                                        (2, "Fluido (Nativa · 60 FPS · Movimento suave)", cur_lbl == "Fluido"),
                                        (3, "Nitidez máxima (Nativa · 30 FPS · Qualidade máxima)", cur_lbl == "Nitidez máx"),
                                        (4, "Economia (720p · 15 FPS · Baixo consumo)", cur_lbl == "Economia"),
                                    ];
                                    if let Some(sel) = show_popup_menu(hwnd, pt.x, pt.y, &items) {
                                        match sel {
                                            1 => {
                                                *shared.requested_preset.lock().unwrap() = QualityPreset::Auto;
                                                *shared.requested_fps.lock().unwrap() = FpsTarget::Fps30;
                                                *shared.requested_priority.lock().unwrap() = PriorityMode::Sharpness;
                                                *shared.active_profile_label.lock().unwrap() = "Texto/Painel".into();
                                            }
                                            2 => {
                                                *shared.requested_preset.lock().unwrap() = QualityPreset::Auto;
                                                *shared.requested_fps.lock().unwrap() = FpsTarget::Fps60;
                                                *shared.requested_priority.lock().unwrap() = PriorityMode::Fluidity;
                                                *shared.active_profile_label.lock().unwrap() = "Fluido".into();
                                            }
                                            3 => {
                                                *shared.requested_preset.lock().unwrap() = QualityPreset::Auto;
                                                *shared.requested_fps.lock().unwrap() = FpsTarget::Fps30;
                                                *shared.requested_priority.lock().unwrap() = PriorityMode::Sharpness;
                                                *shared.active_profile_label.lock().unwrap() = "Nitidez máx".into();
                                            }
                                            4 => {
                                                *shared.requested_preset.lock().unwrap() = QualityPreset::Hd720;
                                                *shared.requested_fps.lock().unwrap() = FpsTarget::Fps15;
                                                *shared.requested_priority.lock().unwrap() = PriorityMode::Fluidity;
                                                *shared.active_profile_label.lock().unwrap() = "Economia".into();
                                            }
                                            _ => {}
                                        }
                                        shared.push_quality_update();
                                    }
                                }
                                "scale" => {
                                    let cur = *shared.scale_mode.lock().unwrap();
                                    let is_fs = shared.fullscreen.lock().unwrap().active;
                                    let items = [
                                        (1usize, "Ajustar à janela (Proporção)", cur == ScaleMode::Fit && !is_fs),
                                        (2, "100% (1:1 com rolagem por setas)", cur == ScaleMode::OneToOne && !is_fs),
                                        (5, "Preencher tela (sem barras pretas)", cur == ScaleMode::Fill && !is_fs),
                                        (3, if is_fs { "Sair da Tela Cheia (F11)" } else { "Tela Cheia (F11)" }, is_fs),
                                        (4, if shared.hud_on.load(Ordering::Relaxed) { "Ocultar Métricas (Ctrl+Shift+M)" } else { "Mostrar Métricas (Ctrl+Shift+M)" }, shared.hud_on.load(Ordering::Relaxed)),
                                    ];
                                    if let Some(sel) = show_popup_menu(hwnd, pt.x, pt.y, &items) {
                                        match sel {
                                            1 => {
                                                *shared.scale_mode.lock().unwrap() = ScaleMode::Fit;
                                                shared.scroll_x.store(0, Ordering::Relaxed);
                                                shared.scroll_y.store(0, Ordering::Relaxed);
                                            }
                                            2 => {
                                                *shared.scale_mode.lock().unwrap() = ScaleMode::OneToOne;
                                                shared.scroll_x.store(0, Ordering::Relaxed);
                                                shared.scroll_y.store(0, Ordering::Relaxed);
                                            }
                                            5 => {
                                                *shared.scale_mode.lock().unwrap() = ScaleMode::Fill;
                                                shared.scroll_x.store(0, Ordering::Relaxed);
                                                shared.scroll_y.store(0, Ordering::Relaxed);
                                            }
                                            3 => toggle_fullscreen(hwnd, shared),
                                            4 => {
                                                let n = !shared.hud_on.load(Ordering::Relaxed);
                                                shared.hud_on.store(n, Ordering::Relaxed);
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                "monitor" => {
                                    let mons = shared.monitors.lock().unwrap().clone();
                                    let cur = *shared.selected_monitor.lock().unwrap();
                                    let mut owned: Vec<(usize, String, bool)> = Vec::new();
                                    if mons.is_empty() {
                                        owned.push((1, "Monitor 1 (Principal)".into(), cur == 0));
                                    } else {
                                        for (idx, m) in mons.iter().enumerate() {
                                            owned.push((
                                                idx + 1,
                                                format!("Monitor {} ({}x{})", idx + 1, m.width, m.height),
                                                cur == m.id,
                                            ));
                                        }
                                    }
                                    let refs: Vec<(usize, &str, bool)> = owned
                                        .iter()
                                        .map(|(id, s, ck)| (*id, s.as_str(), *ck))
                                        .collect();
                                    if let Some(sel) = show_popup_menu(hwnd, pt.x, pt.y, &refs) {
                                        let mon_id = mons.get(sel - 1).map(|m| m.id).unwrap_or((sel - 1) as u32);
                                        *shared.selected_monitor.lock().unwrap() = mon_id;
                                        shared.send_control(ControlMessage::SelectMonitor { monitor_id: mon_id });
                                    }
                                }
                                "audio" => {
                                    let on = shared.audio_on.load(Ordering::Relaxed);
                                    let items = [
                                        (1usize, "Áudio do PC remoto: Ativado", on),
                                        (2, "Áudio do PC remoto: Desativado", !on),
                                    ];
                                    if let Some(sel) = show_popup_menu(hwnd, pt.x, pt.y, &items) {
                                        let next = sel == 1;
                                        shared.audio_on.store(next, Ordering::Relaxed);
                                        let mut p = PermissionSet::default();
                                        p.audio = next;
                                        shared.send_control(ControlMessage::PermissionUpdate(p));
                                    }
                                }
                                "force_direct" => {
                                    shared.force_direct_mode.store(true, Ordering::SeqCst);
                                    shared.reconnect_now.store(true, Ordering::SeqCst);
                                    shared.set_steps(
                                        vec![format!("• Tentando conexão direta (LAN/P2P) com {}...", shared.target_raw)],
                                        hwnd.0 as isize,
                                    );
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
                    UiPhase::Connected { path } if !shared.is_toolbar_shown() && path.is_relay() && y < RELAY_BANNER_H => {
                        shared.touch_toolbar(hwnd);
                    }
                    UiPhase::Connected { .. } => {
                        let vp = *shared.viewport.lock().unwrap();
                        if let Some((xn, yn)) = map_mouse_to_host(x, y, vp) {
                            shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                        }
                        shared.send_input(InputEvent::MouseButton { button: MouseBtn::Left, down: true });
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let over_toolbar = shared.is_toolbar_shown() && y < TOOLBAR_H;
                if !over_toolbar && matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    let vp = *shared.viewport.lock().unwrap();
                    if let Some((xn, yn)) = map_mouse_to_host(x, y, vp) {
                        shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                    }
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Left, down: false });
                }
                return LRESULT(0);
            }
            WM_RBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    let vp = *shared.viewport.lock().unwrap();
                    if let Some((xn, yn)) = map_mouse_to_host(x, y, vp) {
                        shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                    }
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Right, down: true });
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    let vp = *shared.viewport.lock().unwrap();
                    if let Some((xn, yn)) = map_mouse_to_host(x, y, vp) {
                        shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                    }
                    shared.send_input(InputEvent::MouseButton { button: MouseBtn::Right, down: false });
                }
                return LRESULT(0);
            }
            WM_MBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if matches!(*shared.phase.lock().unwrap(), UiPhase::Connected { .. }) {
                    let vp = *shared.viewport.lock().unwrap();
                    if let Some((xn, yn)) = map_mouse_to_host(x, y, vp) {
                        shared.send_input(InputEvent::MouseMoveAbs { x_norm: xn, y_norm: yn });
                    }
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
                    // No modo 100% (1:1), Alt/Ctrl + roda faz scroll local se necessário; padrão envia roda ao host
                    shared.send_input(InputEvent::MouseWheel { dx: 0, dy: delta });
                }
                return LRESULT(0);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = (wparam.0 & 0xFFFF) as u16;
                let ctrl_down = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                let shift_down = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                let alt_down = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                // Ctrl+Shift+M: alterna overlay de métricas em tempo real
                if ctrl_down && shift_down && !alt_down && vk == ('M' as u16) {
                    let next = !shared.hud_on.load(Ordering::Relaxed);
                    shared.hud_on.store(next, Ordering::Relaxed);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if vk == VK_F11.0 {
                    toggle_fullscreen(hwnd, shared);
                    return LRESULT(0);
                }
                if vk == VK_ESCAPE.0 && shared.fullscreen.lock().unwrap().active {
                    toggle_fullscreen(hwnd, shared);
                    return LRESULT(0);
                }
                // No modo 100% (1:1), Shift+Setas rola a visualização local sem perder controle
                if *shared.scale_mode.lock().unwrap() == ScaleMode::OneToOne
                    && (vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_UP.0 || vk == VK_DOWN.0)
                {
                    let step = 80;
                    if vk == VK_LEFT.0 {
                        shared.scroll_x.fetch_sub(step, Ordering::Relaxed);
                    } else if vk == VK_RIGHT.0 {
                        shared.scroll_x.fetch_add(step, Ordering::Relaxed);
                    } else if vk == VK_UP.0 {
                        shared.scroll_y.fetch_sub(step, Ordering::Relaxed);
                    } else if vk == VK_DOWN.0 {
                        shared.scroll_y.fetch_add(step, Ordering::Relaxed);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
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
                shared.backbuffer.lock().unwrap().destroy_all();
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_fit_preserves_aspect_and_maps_mouse_accurately() {
        // Tela remota 1920x1080 (16:9) numa janela 1200x900 (4:3) -> deve ter barras pretas em cima e embaixo
        let vp = compute_video_viewport(1920, 1080, 0, 42, 1200, 858, ScaleMode::Fit, 0, 0);
        assert_eq!(vp.dst_w, 1200);
        assert_eq!(vp.dst_h, 675);
        assert_eq!(vp.dst_x, 0);
        assert_eq!(vp.dst_y, 42 + (858 - 675) / 2);

        // Centro exato do retângulo desenhado deve mapear para ~32767, 32767
        let (xn, yn) = map_mouse_to_host(vp.dst_x + vp.dst_w / 2, vp.dst_y + vp.dst_h / 2, vp).unwrap();
        assert!((xn as i32 - 32767).abs() < 80);
        assert!((yn as i32 - 32767).abs() < 80);
    }
}
