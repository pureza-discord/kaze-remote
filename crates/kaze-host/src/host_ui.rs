//! Diálogos nativos Win32 do Host (visíveis mesmo com o app minimizado na bandeja):
//! 1) Pop-up de aprovação estilo AnyDesk ("X quer conectar"):
//!    - Só ver | Controlar | Por 10 min | Sempre para este PC | Recusar
//! 2) Faixa fixa sempre-no-topo durante sessão ativa:
//!    - "Alguém está controlando este PC (Nome)" + botão "Encerrar" + atalho de emergência.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::Arc;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, MSG,
    SM_CXSCREEN, SW_SHOW, SW_SHOWNOACTIVATE, WM_CLOSE, WM_DESTROY, WM_LBUTTONDOWN, WM_PAINT,
    WNDCLASSW, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_SYSMENU, WS_VISIBLE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalChoice {
    Reject,
    ViewOnly,
    Control,
    Timed10Min,
    AlwaysTrust,
}

impl ApprovalChoice {
    pub fn from_mode_str(mode: &str, approved: bool, view_only: bool) -> Self {
        match mode {
            "view_only" => Self::ViewOnly,
            "control" => Self::Control,
            "timed_10m" => Self::Timed10Min,
            "always_trust" => Self::AlwaysTrust,
            "reject" => Self::Reject,
            _ => {
                if !approved {
                    Self::Reject
                } else if view_only {
                    Self::ViewOnly
                } else {
                    Self::Control
                }
            }
        }
    }
}

struct PopupState {
    client_name: String,
    peer_addr: String,
    path_label: String,
    result: AtomicI32, // 0=Reject, 1=ViewOnly, 2=Control, 3=Timed10m, 4=AlwaysTrust
    btn_rects: [(RECT, i32, &'static str, u32, u32); 5],
}

static ACTIVE_APPROVAL_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn close_native_approval_popup() {
    let raw = ACTIVE_APPROVAL_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Abre pop-up nativo sempre-no-topo estilo AnyDesk com as 5 opções de aprovação.
pub fn spawn_native_approval_popup(
    client_name: String,
    peer_addr: String,
    path_label: String,
    tx: tokio::sync::oneshot::Sender<ApprovalChoice>,
) {
    let _ = std::thread::Builder::new()
        .name("kaze-approve-popup".into())
        .spawn(move || {
            let choice = run_approval_popup_blocking(client_name, peer_addr, path_label);
            let _ = tx.send(choice);
        });
}

fn pt_in(x: i32, y: i32, r: RECT) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn run_approval_popup_blocking(
    client_name: String,
    peer_addr: String,
    path_label: String,
) -> ApprovalChoice {
    unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => return ApprovalChoice::Reject,
        };
        let cls = w!("KazeLinkApprovalPopupV2");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(approval_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let w_win = 540;
        let h_win = 235;
        let sx = (GetSystemMetrics(SM_CXSCREEN) - w_win) / 2;
        let sy = 140;

        // 5 botões nítidos estilo AnyDesk
        let y_row1 = 112;
        let y_row2 = 158;
        let state = Box::new(PopupState {
            client_name,
            peer_addr,
            path_label,
            result: AtomicI32::new(0),
            btn_rects: [
                (RECT { left: 20, top: y_row1, right: 185, bottom: y_row1 + 36 }, 2, "Controlar", 0x00E8_C85B, 0x0015_0E06),
                (RECT { left: 195, top: y_row1, right: 345, bottom: y_row1 + 36 }, 1, "Só ver", 0x002B_2018, 0x00F0_F4F8),
                (RECT { left: 355, top: y_row1, right: 505, bottom: y_row1 + 36 }, 3, "Por 10 min", 0x002B_2018, 0x008C_D63D),
                (RECT { left: 20, top: y_row2, right: 275, bottom: y_row2 + 36 }, 4, "Sempre para este PC", 0x001E_2D1A, 0x008C_D63D),
                (RECT { left: 285, top: y_row2, right: 505, bottom: y_row2 + 36 }, 0, "Recusar", 0x0046_35B8, 0x00FF_FFFF),
            ],
        });
        let state_ptr = Box::into_raw(state);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST,
            cls,
            w!("Kaze Link — Pedido de Conexão"),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            sx.max(20),
            sy,
            w_win,
            h_win,
            None,
            None,
            hinst,
            None,
        ) else {
            drop(Box::from_raw(state_ptr));
            return ApprovalChoice::Reject;
        };

        ACTIVE_APPROVAL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        ACTIVE_APPROVAL_HWND.store(0, Ordering::SeqCst);
        let boxed = Box::from_raw(state_ptr);
        match boxed.result.load(Ordering::SeqCst) {
            1 => ApprovalChoice::ViewOnly,
            2 => ApprovalChoice::Control,
            3 => ApprovalChoice::Timed10Min,
            4 => ApprovalChoice::AlwaysTrust,
            _ => ApprovalChoice::Reject,
        }
    }
}

unsafe extern "system" fn approval_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        as *const PopupState;
    if !ptr.is_null() {
        let st = &*ptr;
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let bg = CreateSolidBrush(COLORREF(0x0015_0F0B));
                FillRect(hdc, &rc, bg);
                let _ = DeleteObject(bg);

                SetBkMode(hdc, TRANSPARENT);
                let f_title = CreateFontW(-18, 0, 0, 0, 700, 0, 0, 0, 0, 0, 0, 0, 0, w!("Segoe UI"));
                let f_body = CreateFontW(-14, 0, 0, 0, 500, 0, 0, 0, 0, 0, 0, 0, 0, w!("Segoe UI"));
                let old = SelectObject(hdc, f_title);

                SetTextColor(hdc, COLORREF(0x00F2_F5F8));
                let mut tr = RECT { left: 20, top: 16, right: rc.right - 20, bottom: 44 };
                let mut t: Vec<u16> = format!("{} quer conectar a este PC", st.client_name)
                    .encode_utf16()
                    .collect();
                DrawTextW(hdc, &mut t, &mut tr, DT_LEFT | DT_SINGLELINE);

                SelectObject(hdc, f_body);
                SetTextColor(hdc, COLORREF(0x00B8_C2CC));
                let mut sr = RECT { left: 20, top: 48, right: rc.right - 20, bottom: 96 };
                let mut sub: Vec<u16> = format!("Origem: {} · Rota: {}\nEscolha o nível de acesso:", st.peer_addr, st.path_label)
                    .encode_utf16()
                    .collect();
                DrawTextW(hdc, &mut sub, &mut sr, DT_LEFT);

                for (r, _code, label, bg_c, fg_c) in &st.btn_rects {
                    let br = CreateSolidBrush(COLORREF(*bg_c));
                    FillRect(hdc, r, br);
                    let _ = DeleteObject(br);
                    SetTextColor(hdc, COLORREF(*fg_c));
                    let mut rr = *r;
                    let mut lbl: Vec<u16> = label.encode_utf16().collect();
                    DrawTextW(hdc, &mut lbl, &mut rr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }

                SelectObject(hdc, old);
                let _ = DeleteObject(f_title);
                let _ = DeleteObject(f_body);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                for (r, code, _, _, _) in &st.btn_rects {
                    if pt_in(x, y, *r) {
                        st.result.store(*code, Ordering::SeqCst);
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                }
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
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

/// Handle da faixa fixa sempre-no-topo exibida no Host enquanto alguém está conectado.
pub struct HostBannerHandle {
    hwnd_raw: Arc<AtomicIsize>,
}

impl HostBannerHandle {
    pub fn start(peer_name: String, view_only: bool, cancel_flag: Arc<AtomicBool>) -> Self {
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let hwnd_t = Arc::clone(&hwnd_raw);
        let _ = std::thread::Builder::new()
            .name("kaze-host-banner".into())
            .spawn(move || {
                run_session_banner(peer_name, view_only, cancel_flag, hwnd_t);
            });
        Self { hwnd_raw }
    }
}

impl Drop for HostBannerHandle {
    fn drop(&mut self) {
        let raw = self.hwnd_raw.swap(0, Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(HWND(raw as _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct BannerState {
    text: String,
    end_btn: RECT,
    cancel_flag: Arc<AtomicBool>,
}

fn run_session_banner(
    peer_name: String,
    view_only: bool,
    cancel_flag: Arc<AtomicBool>,
    hwnd_slot: Arc<AtomicIsize>,
) {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let cls = w!("KazeLinkHostBannerV2");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(banner_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let w_bar = 620;
        let h_bar = 36;
        let x_bar = (GetSystemMetrics(SM_CXSCREEN) - w_bar) / 2;

        let text = if view_only {
            format!("● {peer_name} está visualizando este PC · Emergência: Ctrl+Alt+Shift+End")
        } else {
            format!("● Alguém está controlando este PC ({peer_name}) · Ctrl+Alt+Shift+End")
        };
        let state = Box::new(BannerState {
            text,
            end_btn: RECT { left: w_bar - 102, top: 5, right: w_bar - 8, bottom: h_bar - 5 },
            cancel_flag,
        });
        let state_ptr = Box::into_raw(state);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls,
            w!("Kaze Link — Sessão Ativa"),
            WS_POPUP | WS_VISIBLE,
            x_bar.max(10),
            0,
            w_bar,
            h_bar,
            None,
            None,
            hinst,
            None,
        ) else {
            drop(Box::from_raw(state_ptr));
            return;
        };

        hwnd_slot.store(hwnd.0 as isize, Ordering::SeqCst);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        hwnd_slot.store(0, Ordering::SeqCst);
        drop(Box::from_raw(state_ptr));
    }
}

unsafe extern "system" fn banner_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        as *const BannerState;
    if !ptr.is_null() {
        let st = &*ptr;
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let bg = CreateSolidBrush(COLORREF(0x001E_1510));
                FillRect(hdc, &rc, bg);
                let _ = DeleteObject(bg);

                SetBkMode(hdc, TRANSPARENT);
                let font = CreateFontW(-13, 0, 0, 0, 600, 0, 0, 0, 0, 0, 0, 0, 0, w!("Segoe UI"));
                let old = SelectObject(hdc, font);

                SetTextColor(hdc, COLORREF(0x0066_C4F2));
                let mut tr = RECT { left: 12, top: 0, right: st.end_btn.left - 8, bottom: rc.bottom };
                let mut t: Vec<u16> = st.text.encode_utf16().collect();
                DrawTextW(hdc, &mut t, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

                let red = CreateSolidBrush(COLORREF(0x0046_35B8));
                FillRect(hdc, &st.end_btn, red);
                let _ = DeleteObject(red);
                SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                let mut br = st.end_btn;
                let mut lbl: Vec<u16> = "Encerrar".encode_utf16().collect();
                DrawTextW(hdc, &mut lbl, &mut br, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

                SelectObject(hdc, old);
                let _ = DeleteObject(font);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                if pt_in(x, y, st.end_btn) {
                    st.cancel_flag.store(true, Ordering::SeqCst);
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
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
