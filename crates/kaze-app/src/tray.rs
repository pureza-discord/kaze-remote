//! Ícone real na Bandeja do Sistema do Windows (`Shell_NotifyIconW`) para o Kaze Link.
//! Permite minimizar/fechar a janela mantendo o Host ativo na bandeja e remove o ícone
//! imediatamente (`NIM_DELETE`) antes de encerrar o processo.

use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;

use kaze_features::runtime_ipc::open_folder_in_explorer;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, LoadIconW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, TrackPopupMenu, GWLP_USERDATA, MF_SEPARATOR, MF_STRING, MSG,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP,
    WM_USER, WNDCLASSW,
};

const WM_TRAY: u32 = WM_USER + 42;
const CMD_OPEN: usize = 1001;
const CMD_LOGS: usize = 1002;
const CMD_EXIT: usize = 1003;

static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

struct TrayCtx {
    ui_url: String,
    logs_dir: PathBuf,
    on_open: Arc<dyn Fn(&str) + Send + Sync>,
    on_exit: Arc<dyn Fn() + Send + Sync>,
}

/// Remove o ícone da bandeja imediatamente (evita ícone fantasma após `exit(0)`).
pub fn remove_tray_icon() {
    let raw = TRAY_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(raw as _),
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

pub fn spawn_tray_thread(
    ui_url: String,
    logs_dir: PathBuf,
    on_open: Arc<dyn Fn(&str) + Send + Sync>,
    on_exit: Arc<dyn Fn() + Send + Sync>,
) {
    let ctx = Arc::new(TrayCtx {
        ui_url,
        logs_dir,
        on_open,
        on_exit,
    });
    let _ = std::thread::Builder::new()
        .name("kaze-tray".into())
        .spawn(move || unsafe {
            let Ok(hinstance) = GetModuleHandleW(None) else {
                return;
            };
            let class_name = w!("KazeLinkTrayWindowV2");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);

            let Ok(hwnd) = CreateWindowExW(
                Default::default(),
                class_name,
                w!("Kaze Link Tray"),
                Default::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                hinstance,
                None,
            ) else {
                return;
            };

            TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            let raw_ptr = Arc::into_raw(ctx) as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr);

            let icon = LoadIconW(hinstance, PCWSTR(1 as _)).unwrap_or_default();
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: icon,
                ..Default::default()
            };
            let tip: Vec<u16> = "Kaze Link — Acesso Remoto Seguro\0".encode_utf16().collect();
            for (i, ch) in tip.iter().take(nid.szTip.len()).enumerate() {
                nid.szTip[i] = *ch;
            }
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }

            remove_tray_icon();
        });
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        as *const TrayCtx;

    if !ptr.is_null() {
        let ctx = &*ptr;
        match msg {
            WM_TRAY => {
                let ev = (lparam.0 & 0xFFFF) as u32;
                if ev == WM_LBUTTONDBLCLK {
                    (ctx.on_open)(&ctx.ui_url);
                } else if ev == WM_RBUTTONUP {
                    if let Ok(menu) = CreatePopupMenu() {
                        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN, w!("Abrir Kaze Link"));
                        let _ = AppendMenuW(menu, MF_STRING, CMD_LOGS, w!("Abrir pasta de logs"));
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                        let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("Sair completamente"));
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = SetForegroundWindow(hwnd);
                        let _ = TrackPopupMenu(
                            menu,
                            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                            pt.x,
                            pt.y,
                            0,
                            hwnd,
                            None,
                        );
                        let _ = DestroyMenu(menu);
                    }
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                match id {
                    CMD_OPEN => (ctx.on_open)(&ctx.ui_url),
                    CMD_LOGS => open_folder_in_explorer(&ctx.logs_dir),
                    CMD_EXIT => {
                        remove_tray_icon();
                        (ctx.on_exit)();
                        PostQuitMessage(0);
                        std::process::exit(0);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                remove_tray_icon();
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
