//! Subsistema de entrada remota (SendInput Windows) e Regra de Prioridade Total do Dono.
//!
//! Segurança inegociável da entrada local:
//! - Callbacks `WH_MOUSE_LL` / `WH_KEYBOARD_LL` 100% LOCK-FREE (apenas atomics + `GetTickCount64`),
//!   sem I/O, sem Mutex, sem alocação e sem chamadas de rede — executam em nanossegundos.
//! - `UnhookWindowsHookEx` garantido em encerramento normal (`Drop`), em erro, em `panic`
//!   (`install_input_safety_panic_hook`) e via watchdog dedicado caso o message loop pare.
//! - Liberação automática de todas as teclas/modificadores (`Ctrl`/`Alt`/`Shift`/`Win`) ao encerrar
//!   a sessão ou em erro, impedindo que o teclado local do usuário jamais fique preso.
//! - Jamais utiliza `BlockInput`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use kaze_proto::{ControlOwnerState, InputEvent, MouseBtn};
use thiserror::Error;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_PAUSE, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, KillTimer, PeekMessageW, PostThreadMessageW, SetTimer,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WaitMessage, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, LLMHF_INJECTED, MSLLHOOKSTRUCT, MSG, PM_REMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_QUIT,
};

/// Assinatura usada em `dwExtraInfo` para distinguir input injetado pelo Kaze Link do input físico.
pub const KAZE_INPUT_MAGIC: usize = 0x4B41_5A45;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("falha ao instalar hook Win32: {0}")]
    Hook(String),
}

// Estado global 100% LOCK-FREE para os callbacks WH_MOUSE_LL e WH_KEYBOARD_LL.
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static HOOK_LAST_OWNER_TICK_MS: AtomicU64 = AtomicU64::new(0);
static HOOK_EMERGENCY_STOP: AtomicBool = AtomicBool::new(false);
static HOOK_CTRL_DOWN: AtomicBool = AtomicBool::new(false);
static HOOK_ALT_DOWN: AtomicBool = AtomicBool::new(false);
static HOOK_HEARTBEAT_TICK_MS: AtomicU64 = AtomicU64::new(0);
static HOOK_MOUSE_RAW: AtomicIsize = AtomicIsize::new(0);
static HOOK_KB_RAW: AtomicIsize = AtomicIsize::new(0);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static PANIC_HOOK_ONCE: Once = Once::new();

#[inline]
fn monotonic_tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Remove imediatamente quaisquer hooks Win32 instalados e solta teclas modificadoras presas.
/// Seguro para chamar em `Drop`, `panic`, handlers de encerramento ou watchdog.
pub fn emergency_unhook_and_release_keys() {
    HOOK_ACTIVE.store(false, Ordering::SeqCst);
    let hm = HOOK_MOUSE_RAW.swap(0, Ordering::SeqCst);
    let hk = HOOK_KB_RAW.swap(0, Ordering::SeqCst);
    unsafe {
        if hm != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(hm as _));
        }
        if hk != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(hk as _));
        }
    }
    let tid = HOOK_THREAD_ID.swap(0, Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    release_stuck_modifier_keys();
}

/// Instala panic hook global garantindo que um panic nunca deixe hooks ativos ou teclas presas.
pub fn install_input_safety_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            emergency_unhook_and_release_keys();
            prev(info);
        }));
    });
}

/// Envia `KEYUP` seguro para todos os modificadores (`Ctrl`, `Alt`, `Shift`, `Win`) para que
/// desconexões abruptas ou encerramento forçado jamais deixem o teclado local preso.
pub fn release_stuck_modifier_keys() {
    const MODS: &[(VIRTUAL_KEY, bool)] = &[
        (VK_LCONTROL, false),
        (VK_RCONTROL, true),
        (VK_CONTROL, false),
        (VK_LMENU, false),
        (VK_RMENU, true),
        (VK_MENU, false),
        (VK_LSHIFT, false),
        (VK_RSHIFT, false),
        (VK_SHIFT, false),
        (VK_LWIN, true),
        (VK_RWIN, true),
    ];
    let mut inputs = Vec::with_capacity(MODS.len());
    for &(vk, ext) in MODS {
        let mut flags = KEYEVENTF_KEYUP;
        if ext {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: KAZE_INPUT_MAGIC,
                },
            },
        });
    }
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Máquina de estados determinística para prioridade do dono do computador host.
pub struct OwnerPriorityGuard {
    epoch: Instant,
    /// Timestamp relativo à `epoch` (em ms) do último input físico manual/testes (+1; 0 = nunca).
    last_owner_ms_plus_one: AtomicU64,
    hold_duration_ms: AtomicU64,
    view_only: AtomicBool,
    emergency_triggered: AtomicBool,
    hook_linked: AtomicBool,
}

impl OwnerPriorityGuard {
    pub fn new(hold_duration_ms: u64) -> Self {
        Self {
            epoch: Instant::now(),
            last_owner_ms_plus_one: AtomicU64::new(0),
            hold_duration_ms: AtomicU64::new(hold_duration_ms),
            view_only: AtomicBool::new(false),
            emergency_triggered: AtomicBool::new(false),
            hook_linked: AtomicBool::new(false),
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
            || (self.hook_linked.load(Ordering::Relaxed)
                && HOOK_EMERGENCY_STOP.load(Ordering::SeqCst))
    }

    /// Chamado em testes ou quando o dono interage localmente.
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
        let hold = self.hold_duration_ms.load(Ordering::Relaxed);

        // 1) Verifica eventos do hook lock-free (quando ativo)
        if self.hook_linked.load(Ordering::Relaxed) {
            let last_tick = HOOK_LAST_OWNER_TICK_MS.load(Ordering::Acquire);
            if last_tick != 0 {
                let elapsed = monotonic_tick_ms().saturating_sub(last_tick);
                if elapsed < hold {
                    return ControlOwnerState::OwnerPriority {
                        remaining_ms: (hold - elapsed) as u32,
                    };
                }
            }
        }

        // 2) Verifica eventos explícitos/testes
        let last = self.last_owner_ms_plus_one.load(Ordering::Acquire);
        if last == 0 {
            return ControlOwnerState::RemoteActive;
        }
        let last_ms = last - 1;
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

/// Callback WH_MOUSE_LL 100% não bloqueante e lock-free (< 50 ns).
unsafe extern "system" fn ll_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && HOOK_ACTIVE.load(Ordering::Relaxed) {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        if is_physical_owner_event(info.flags, info.dwExtraInfo, LLMHF_INJECTED) {
            HOOK_LAST_OWNER_TICK_MS.store(GetTickCount64(), Ordering::Release);
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Callback WH_KEYBOARD_LL 100% não bloqueante e lock-free (< 50 ns; jamais consome ou bloqueia tecla).
unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && HOOK_ACTIVE.load(Ordering::Relaxed) {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if is_physical_owner_event(info.flags.0, info.dwExtraInfo, LLKHF_INJECTED.0) {
            HOOK_LAST_OWNER_TICK_MS.store(GetTickCount64(), Ordering::Release);
            let is_down = (info.flags.0 & 0x80) == 0;
            let vk = info.vkCode;
            if vk == VK_CONTROL.0 as u32
                || vk == VK_LCONTROL.0 as u32
                || vk == VK_RCONTROL.0 as u32
            {
                HOOK_CTRL_DOWN.store(is_down, Ordering::Relaxed);
            } else if vk == VK_MENU.0 as u32
                || vk == VK_LMENU.0 as u32
                || vk == VK_RMENU.0 as u32
            {
                HOOK_ALT_DOWN.store(is_down, Ordering::Relaxed);
            } else if is_down
                && vk == VK_PAUSE.0 as u32
                && HOOK_CTRL_DOWN.load(Ordering::Relaxed)
                && HOOK_ALT_DOWN.load(Ordering::Relaxed)
            {
                HOOK_EMERGENCY_STOP.store(true, Ordering::SeqCst);
            }
        }
    }
    // SEMPRE repassa imediatamente para o Windows — nunca bloqueia nenhuma tecla do usuário!
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Handle que mantém os hooks de prioridade ativos em thread dedicada com message loop + watchdog.
pub struct PriorityHookHandle {
    thread_id: u32,
    stop_watchdog: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    watchdog_join: Option<std::thread::JoinHandle<()>>,
    guard: Arc<OwnerPriorityGuard>,
}

impl PriorityHookHandle {
    pub fn start(guard: Arc<OwnerPriorityGuard>) -> Result<Self, InputError> {
        install_input_safety_panic_hook();
        emergency_unhook_and_release_keys();

        HOOK_LAST_OWNER_TICK_MS.store(0, Ordering::SeqCst);
        HOOK_EMERGENCY_STOP.store(false, Ordering::SeqCst);
        HOOK_CTRL_DOWN.store(false, Ordering::SeqCst);
        HOOK_ALT_DOWN.store(false, Ordering::SeqCst);
        HOOK_HEARTBEAT_TICK_MS.store(monotonic_tick_ms(), Ordering::SeqCst);
        HOOK_ACTIVE.store(true, Ordering::SeqCst);
        guard.hook_linked.store(true, Ordering::SeqCst);

        let (tx, rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let join = std::thread::Builder::new()
            .name("kaze-owner-hook".into())
            .spawn(move || unsafe {
                let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                HOOK_THREAD_ID.store(tid, Ordering::SeqCst);

                let h_mouse =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), HINSTANCE::default(), 0);
                let h_kb =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), HINSTANCE::default(), 0);
                match (h_mouse, h_kb) {
                    (Ok(hm), Ok(hk)) => {
                        HOOK_MOUSE_RAW.store(hm.0 as isize, Ordering::SeqCst);
                        HOOK_KB_RAW.store(hk.0 as isize, Ordering::SeqCst);
                        HOOK_HEARTBEAT_TICK_MS.store(GetTickCount64(), Ordering::SeqCst);
                        // Timer leve de 200ms para manter o heartbeat atualizado e comprovar que a fila está viva
                        let timer_id = SetTimer(None, 0, 200, None);
                        let _ = tx.send(Ok(tid));

                        let mut msg = MSG::default();
                        while HOOK_ACTIVE.load(Ordering::Relaxed) {
                            HOOK_HEARTBEAT_TICK_MS.store(GetTickCount64(), Ordering::SeqCst);
                            if WaitMessage().is_err() {
                                break;
                            }
                            HOOK_HEARTBEAT_TICK_MS.store(GetTickCount64(), Ordering::SeqCst);
                            let mut quit = false;
                            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                                if msg.message == WM_QUIT {
                                    quit = true;
                                    break;
                                }
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            if quit {
                                break;
                            }
                        }

                        if timer_id != 0 {
                            let _ = KillTimer(None, timer_id);
                        }
                        let raw_m = HOOK_MOUSE_RAW.swap(0, Ordering::SeqCst);
                        let raw_k = HOOK_KB_RAW.swap(0, Ordering::SeqCst);
                        if raw_m != 0 {
                            let _ = UnhookWindowsHookEx(HHOOK(raw_m as _));
                        }
                        if raw_k != 0 {
                            let _ = UnhookWindowsHookEx(HHOOK(raw_k as _));
                        }
                        HOOK_THREAD_ID.store(0, Ordering::SeqCst);
                    }
                    (hm, hk) => {
                        if let Ok(m) = hm {
                            let _ = UnhookWindowsHookEx(m);
                        }
                        if let Ok(k) = hk {
                            let _ = UnhookWindowsHookEx(k);
                        }
                        HOOK_ACTIVE.store(false, Ordering::SeqCst);
                        HOOK_THREAD_ID.store(0, Ordering::SeqCst);
                        let _ = tx.send(Err("SetWindowsHookExW falhou".into()));
                    }
                }
            })
            .map_err(|e| InputError::Hook(e.to_string()))?;

        let thread_id = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(tid)) => tid,
            Ok(Err(e)) => return Err(InputError::Hook(e)),
            Err(e) => {
                emergency_unhook_and_release_keys();
                return Err(InputError::Hook(e.to_string()));
            }
        };

        // Watchdog independente: se o message loop do hook travar > 1000 ms, remove os hooks imediatamente!
        let stop_watchdog = Arc::new(AtomicBool::new(false));
        let sw = stop_watchdog.clone();
        let watchdog_join = std::thread::Builder::new()
            .name("kaze-hook-watchdog".into())
            .spawn(move || {
                while !sw.load(Ordering::Relaxed) && HOOK_ACTIVE.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(250));
                    if sw.load(Ordering::Relaxed) || !HOOK_ACTIVE.load(Ordering::Relaxed) {
                        break;
                    }
                    let last_hb = HOOK_HEARTBEAT_TICK_MS.load(Ordering::Relaxed);
                    if last_hb != 0 && monotonic_tick_ms().saturating_sub(last_hb) > 1000 {
                        emergency_unhook_and_release_keys();
                        break;
                    }
                }
            })
            .ok();

        Ok(Self {
            thread_id,
            stop_watchdog,
            join: Some(join),
            watchdog_join,
            guard,
        })
    }
}

impl Drop for PriorityHookHandle {
    fn drop(&mut self) {
        self.stop_watchdog.store(true, Ordering::SeqCst);
        self.guard.hook_linked.store(false, Ordering::SeqCst);
        HOOK_ACTIVE.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Some(w) = self.watchdog_join.take() {
            let _ = w.join();
        }
        emergency_unhook_and_release_keys();
    }
}

/// Injetor de mouse e teclado no Windows via `SendInput`.
/// Rastreia todas as teclas mantidas pressionadas remotamente e libera TODAS em `Drop`.
pub struct WindowsInputInjector {
    pub dry_run: bool,
    held_keys: Mutex<HashSet<(u16, bool)>>,
}

impl WindowsInputInjector {
    pub fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            held_keys: Mutex::new(HashSet::new()),
        }
    }

    pub fn inject(&self, event: InputEvent, guard: &OwnerPriorityGuard) -> ControlOwnerState {
        let state = guard.current_state();
        if state != ControlOwnerState::RemoteActive {
            // Se o dono retomou controle enquanto havia tecla remota segurada, solta imediatamente!
            self.release_all_held_keys();
            return state;
        }
        if self.dry_run || matches!(event, InputEvent::Ping) {
            return state;
        }
        if let InputEvent::Key {
            scan_code,
            extended,
            down,
        } = event
        {
            if let Ok(mut set) = self.held_keys.lock() {
                if down {
                    set.insert((scan_code, extended));
                } else {
                    set.remove(&(scan_code, extended));
                }
            }
        }
        Self::send_win32_input(event);
        state
    }

    /// Solta todas as teclas remotas atualmente pressionadas + modificadores.
    pub fn release_all_held_keys(&self) {
        if self.dry_run {
            if let Ok(mut set) = self.held_keys.lock() {
                set.clear();
            }
            return;
        }
        let keys: Vec<(u16, bool)> = self
            .held_keys
            .lock()
            .map(|mut s| s.drain().collect())
            .unwrap_or_default();
        if keys.is_empty() {
            return;
        }
        for (scan_code, extended) in keys {
            Self::send_win32_input(InputEvent::Key {
                scan_code,
                extended,
                down: false,
            });
        }
        release_stuck_modifier_keys();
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

impl Drop for WindowsInputInjector {
    fn drop(&mut self) {
        self.release_all_held_keys();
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

        g.on_physical_owner_input_at(500);
        assert_eq!(
            g.state_at(500),
            ControlOwnerState::OwnerPriority { remaining_ms: 2000 }
        );
        assert_eq!(
            g.state_at(1750),
            ControlOwnerState::OwnerPriority { remaining_ms: 750 }
        );
        assert_eq!(g.state_at(2500), ControlOwnerState::RemoteActive);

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
            inj.inject(InputEvent::MouseMoveRel { dx: 1, dy: 1 }, &g),
            ControlOwnerState::RemoteActive
        );
        g.on_physical_owner_input();
        assert!(matches!(
            inj.inject(InputEvent::MouseMoveRel { dx: 1, dy: 1 }, &g),
            ControlOwnerState::OwnerPriority { .. }
        ));
    }

    #[test]
    fn abs_coords_normalization_bounds() {
        assert_eq!(normalize_abs_coords(0, 0, 1920, 1080), (0, 0));
        assert_eq!(normalize_abs_coords(1919, 1079, 1920, 1080), (65535, 65535));
    }

    #[test]
    fn priority_hook_starts_pumps_and_unhooks_cleanly_on_drop() {
        let g = Arc::new(OwnerPriorityGuard::new(2000));
        let handle = PriorityHookHandle::start(g.clone()).expect("hook deve iniciar");
        assert!(HOOK_ACTIVE.load(Ordering::SeqCst));
        assert_ne!(HOOK_KB_RAW.load(Ordering::SeqCst), 0);
        assert_ne!(HOOK_MOUSE_RAW.load(Ordering::SeqCst), 0);
        std::thread::sleep(Duration::from_millis(250));
        drop(handle);
        assert!(!HOOK_ACTIVE.load(Ordering::SeqCst));
        assert_eq!(HOOK_KB_RAW.load(Ordering::SeqCst), 0);
        assert_eq!(HOOK_MOUSE_RAW.load(Ordering::SeqCst), 0);
    }
}
