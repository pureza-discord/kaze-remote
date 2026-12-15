//! Chat em sessão, ponteiro-laser/anotação, cortina de privacidade,
//! perfil automático por app e Quick Actions de sistema.

use kaze_proto::PriorityMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub sender: String,
    pub text: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct LaserPoint {
    pub x_norm: u16,
    pub y_norm: u16,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuickAction {
    CtrlAltDel,
    LockScreen,
    AltTab,
    ShowDesktop,
    TaskManager,
}

/// Sugere Nitidez para IDEs/editores/terminais e Fluidez para mídia/jogos.
pub fn recommend_priority_for_window(window_title: &str) -> PriorityMode {
    let lower = window_title.to_ascii_lowercase();
    let text_heavy = [
        "code", "vscode", "cursor", "antigravity", "powershell", "terminal",
        "cmd", "rust", "excel", "docs", "notion", "obsidian",
    ];
    if text_heavy.iter().any(|k| lower.contains(k)) {
        PriorityMode::Sharpness
    } else {
        PriorityMode::Fluidity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_profile_recommends_sharpness_for_code() {
        assert_eq!(
            recommend_priority_for_window("main.rs - Visual Studio Code"),
            PriorityMode::Sharpness
        );
        assert_eq!(
            recommend_priority_for_window("YouTube - Google Chrome"),
            PriorityMode::Fluidity
        );
    }
}
