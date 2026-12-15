//! Subsistema de entrada remota (SendInput Windows) e Regra de Prioridade Total do Dono.
//!
//! - Injeção via `SendInput` marcando `dwExtraInfo = KAZE_INPUT_MAGIC` (`0x4B415A45`).
//! - Hooks leves `WH_MOUSE_LL` + `WH_KEYBOARD_LL` distinguem eventos físicos do dono vs
//!   eventos injetados pelo Kaze Link.
//! - Qualquer movimento ou tecla física do dono bloqueia o controle remoto por `owner_hold_ms`
//!   (padrão: 2000 ms) e detecta atalho de emergência (`Ctrl+Alt+Pause`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use kaze_proto::{ControlOwnerState, InputEvent, MouseBtn};
use thiserror::Error;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, VK_CONTROL, VK_MENU,
    VK_PAUSE, GetAsyncKeyState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    LLMHF_INJECTED, MSLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
};

/// Assinatura usada em `dwExtraInfo` para distinguir input injetado pelo Kaze Link do input físico.
pub const KAZE_INPUT_MAGIC: usize = 0x4B41_5A45;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("falha ao instalar hook Win32: {0}")]
    Hook(String),
}

/// Máquina de estados determinística para prioridade do dono do computador host.
pub struct OwnerPriorityGuard {
    epoch: Instant,
    /// Timestamp relativo à `epoch` (em ms) do último input físico do dono (+1; 0 = nunca).
    last_owner_ms_plus_one: AtomicU64,
    hold_duration_ms: AtomicU64,
    view_only: AtomicBool,
    emergency_triggered: AtomicBool,
}

impl OwnerPriorityGuard {
    pub fn new(hold_duration_ms: u64) -> Self {
        Self {
            epoch: Instant::now(),
            last_owner_ms_plus_one: AtomicU64::new(0),
            hold_duration_ms: AtomicU64::new(hold_duration_ms),
            view_only: AtomicBool::new(false),
            emergency_triggered: AtomicBool::new(false),
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    pub fn set_hold_duration_ms(&self, ms: u64) {
        self.hold_duration_ms.store(ms, Ordering::Relaxed);
    }

    pub fn set_view_only(&self, view_only: bool) {
        self.view_only.store(view_only, Ordering::Relaxed);
    }

    pub fn trigger_emergency_stop(&self) {
        self.emergency_triggered.store(true, Ordering::SeqCst);
    }

    pub fn is_emergency_triggered(&self) -> bool {
        self.emergency_triggered.load(Ordering::SeqCst)
    }

    /// Chamado quando o hook físico detecta ação real do dono do host.
    pub fn on_physical_owner_input_at(&self, now_ms: u64) {
        self.last_owner_ms_plus_one
            .store(now_ms.saturating_add(1), Ordering::Release);
    }

    pub fn on_physical_owner_input(&self) {
        self.on_physical_owner_input_at(self.now_ms());
    }

    /// Verifica se o controle remoto pode injetar neste instante.
    pub fn state_at(&self, now_ms: u64) -> ControlOwnerState {
        if self.view_only.load(Ordering::Relaxed) {
            return ControlOwnerState::ViewOnly;
        }
        let last = self.last_owner_ms_plus_one.load(Ordering::Acquire);
        if last == 0 {
            return ControlOwnerState::RemoteActive;
        }
        let last_ms = last - 1;
        let hold = self.hold_duration_ms.load(Ordering::Relaxed);
        let elapsed = now_ms.saturating_sub(last_ms);
        if elapsed < hold {
            ControlOwnerState::OwnerPriority {
                remaining_ms: (hold - elapsed) as u32,
            }
        } else {
            ControlOwnerState::RemoteActive
        }
    }

    pub fn current_state(&self) -> ControlOwnerState {
        self.state_at(self.now_ms())
    }
}

/// Filtra se um evento recebido pelo hook low-level pertence ao dono físico ou foi injetado.
#[inline]
pub fn is_physical_owner_event(flags: u32, extra_info: usize, injected_mask: u32) -> bool {
    (flags & injected_mask) == 0 && extra_info != KAZE_INPUT_MAGIC
}

static HOOK_GUARD: OnceLock<std::sync::Mutex<Option<Arc<OwnerPriorityGuard>>>> = OnceLock::new();

fn hook_slot() -> &'static std::sync::Mutex<Option<Arc<OwnerPriorityGuard>>> {
    HOOK_GUARD.get_or_init(|| std::sync::Mutex::new(None))
}

unsafe extern "system" fn ll_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        if is_physical_owner_event(info.flags, info.dwExtraInfo, LLMHF_INJECTED) {
            if let Ok(guard) = hook_slot().try_lock() {
                if let Some(g) = guard.as_ref() {
                    g.on_physical_owner_input();
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if is_physical_owner_event(info.flags.0, info.dwExtraInfo, LLKHF_INJECTED.0) {
            if let Ok(guard) = hook_slot().try_lock() {
                if let Some(g) = guard.as_ref() {
                    g.on_physical_owner_input();
                    // Atalho de emergência: Ctrl + Alt + Pause
                    if info.vkCode == VK_PAUSE.0 as u32 {
                        let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
                        let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
                        if ctrl && alt {
                            g.trigger_emergency_stop();
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Handle que mantém os hooks de prioridade ativos em uma thread dedicada com message loop.
pub struct PriorityHookHandle {
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl PriorityHookHandle {
    pub fn start(guard: Arc<OwnerPriorityGuard>) -> Result<Self, InputError> {
        {
            let mut slot = hook_slot().lock().unwrap();
            *slot = Some(guard);
        }

        let (tx, rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let join = std::thread::Builder::new()
            .name("kaze-owner-hook".into())
            .spawn(move || unsafe {
                let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                let h_mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), HINSTANCE::default(), 0);
                let h_kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), HINSTANCE::default(), 0);
                match (h_mouse, h_kb) {
                    (Ok(hm), Ok(hk)) => {
                        let _ = tx.send(Ok(tid));
                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        let _ = UnhookWindowsHookEx(hm);
                        let _ = UnhookWindowsHookEx(hk);
                    }
                    (hm, hk) => {
                        if let Ok(m) = hm {
                            let _ = UnhookWindowsHookEx(m);
                        }
                        if let Ok(k) = hk {
                            let _ = UnhookWindowsHookEx(k);
                        }
                        let _ = tx.send(Err("SetWindowsHookExW falhou".into()));
                    }
                }
            })
            .map_err(|e| InputError::Hook(e.to_string()))?;

        match rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                join: Some(join),
            }),
            Ok(Err(e)) => Err(InputError::Hook(e)),
            Err(e) => Err(InputError::Hook(e.to_string())),
        }
    }
}

impl Drop for PriorityHookHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Ok(mut slot) = hook_slot().lock() {
            *slot = None;
        }
    }
}

/// Injetor de mouse e teclado no Windows via `SendInput`.
pub struct WindowsInputInjector {
    pub dry_run: bool,
}

impl WindowsInputInjector {
    pub fn new(dry_run: bool) -> Self {
        Self { dry_run }
    }

    pub fn inject(&self, event: InputEvent, guard: &OwnerPriorityGuard) -> ControlOwnerState {
        let state = guard.current_state();
        if state != ControlOwnerState::RemoteActive {
            return state;
        }
        if self.dry_run || matches!(event, InputEvent::Ping) {
            return state;
        }
        Self::send_win32_input(event);
        state
    }

    pub fn send_win32_input(event: InputEvent) {
        let input = match event {
            InputEvent::MouseMoveAbs { x_norm, y_norm } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: x_norm as i32,
                        dy: y_norm as i32,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        time: 0,
                        dwExtraInfo: KAZE_INPUT_MAGIC,
                    },
                },
            },
            InputEvent::MouseMoveRel { dx, dy } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: dx as i32,
                        dy: dy as i32,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: KAZE_INPUT_MAGIC,
                    },
                },
            },
            InputEvent::MouseButton { button, down } => {
                let (flags, data) = match (button, down) {
                    (MouseBtn::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseBtn::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseBtn::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseBtn::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseBtn::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseBtn::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseBtn::X1, true) => (MOUSEEVENTF_XDOWN, 1),
                    (MouseBtn::X1, false) => (MOUSEEVENTF_XUP, 1),
                    (MouseBtn::X2, true) => (MOUSEEVENTF_XDOWN, 2),
                    (MouseBtn::X2, false) => (MOUSEEVENTF_XUP, 2),
                };
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: data,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: KAZE_INPUT_MAGIC,
                        },
                    },
                }
            }
            InputEvent::MouseWheel { dx, dy } => {
                let (flags, data) = if dy != 0 {
                    (MOUSEEVENTF_WHEEL, dy as i32 as u32)
                } else {
                    (MOUSEEVENTF_HWHEEL, dx as i32 as u32)
                };
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: data,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: KAZE_INPUT_MAGIC,
                        },
                    },
                }
            }
            InputEvent::Key {
                scan_code,
                extended,
                down,
            } => {
                let mut flags = KEYEVENTF_SCANCODE;
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: Default::default(),
                            wScan: scan_code,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: KAZE_INPUT_MAGIC,
                        },
                    },
                }
            }
            InputEvent::Ping => return,
        };

        unsafe {
            let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
    }
}

/// Converte coordenada em pixels da janela de visualização para espaço absoluto `[0..65535]`.
#[inline]
pub fn normalize_abs_coords(px: i32, py: i32, width: i32, height: i32) -> (u16, u16) {
    let w = width.max(2) - 1;
    let h = height.max(2) - 1;
    let nx = ((px.clamp(0, w) as u64 * 65535) / w as u64) as u16;
    let ny = ((py.clamp(0, h) as u64 * 65535) / h as u64) as u16;
    (nx, ny)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_priority_guard_locks_for_2s_and_releases() {
        let g = OwnerPriorityGuard::new(2000);
        assert_eq!(g.state_at(100), ControlOwnerState::RemoteActive);

        // Dono mexe o mouse físico em t=500ms
        g.on_physical_owner_input_at(500);
        assert_eq!(
            g.state_at(500),
            ControlOwnerState::OwnerPriority { remaining_ms: 2000 }
        );
        assert_eq!(
            g.state_at(1750),
            ControlOwnerState::OwnerPriority { remaining_ms: 750 }
        );
        // Após 2000ms de inatividade física, libera para o remoto
        assert_eq!(g.state_at(2500), ControlOwnerState::RemoteActive);

        // ViewOnly sobrepõe tudo
        g.set_view_only(true);
        assert_eq!(g.state_at(3000), ControlOwnerState::ViewOnly);
    }

    #[test]
    fn injected_vs_physical_filter() {
        assert!(is_physical_owner_event(0, 0, LLMHF_INJECTED));
        assert!(!is_physical_owner_event(LLMHF_INJECTED, 0, LLMHF_INJECTED));
        assert!(!is_physical_owner_event(0, KAZE_INPUT_MAGIC, LLMHF_INJECTED));
    }

    #[test]
    fn dry_run_injector_respects_owner_priority() {
        let g = OwnerPriorityGuard::new(2000);
        let inj = WindowsInputInjector::new(true);
        assert_eq!(
            inj.inject(InputEvent::MouseMoveAbs { x_norm: 100, y_norm: 200 }, &g),
            ControlOwnerState::RemoteActive
        );
        g.on_physical_owner_input();
        assert!(matches!(
            inj.inject(InputEvent::MouseMoveAbs { x_norm: 100, y_norm: 200 }, &g),
            ControlOwnerState::OwnerPriority { .. }
        ));
    }

    #[test]
    fn abs_coords_normalization_bounds() {
        assert_eq!(normalize_abs_coords(0, 0, 1920, 1080), (0, 0));
        assert_eq!(normalize_abs_coords(1919, 1079, 1920, 1080), (65535, 65535));
        assert_eq!(normalize_abs_coords(-50, 5000, 1920, 1080), (0, 65535));
    }
}
