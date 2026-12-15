//! Estado persistente de Meus Dispositivos, Amigos, Preferências, Deep Links (`kazelink://`)
//! e compartilhamento de convites (WhatsApp / Discord / link copiável).

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use argon2::password_hash::SaltString;
use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use kaze_proto::{FpsTarget, PriorityMode, QualityPreset};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedDevice {
    pub id: String,
    pub device_name: String,
    pub fingerprint: String,
    pub added_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyDevice {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub host_addr: String,
    pub mac_addr: Option<String>,
    pub allow_unattended: bool,
    pub online: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FriendEntry {
    pub id: String,
    pub alias: String,
    pub code_or_fp: String,
    pub last_addr: Option<String>,
    pub online: bool,
}

fn default_update_channel() -> String {
    "stable".into()
}

fn default_minimize_to_tray() -> bool {
    true
}

fn default_accept_connections() -> bool {
    true
}

fn default_signaling_url() -> String {
    "https://kaze-signaling.filipaocav.workers.dev".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: String,
    pub density: String,
    pub reduce_animations: bool,
    pub language: String,
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    #[serde(default = "default_minimize_to_tray")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_accept_connections")]
    pub accept_connections: bool,
    #[serde(default)]
    pub start_with_windows: bool,
    pub quality_preset: QualityPreset,
    pub fps_target: FpsTarget,
    pub priority_mode: PriorityMode,
    pub owner_hold_ms: u64,
    pub unattended_enabled: bool,
    #[serde(default)]
    pub unattended_password_hash: Option<String>,
    pub edge_flow_enabled: bool,
    pub edge_flow_side: String,
    pub privacy_curtain_enabled: bool,
    #[serde(default = "default_signaling_url")]
    pub signaling_url: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: "yasuo".into(),
            density: "compact".into(),
            reduce_animations: false,
            language: "pt-BR".into(),
            update_channel: "stable".into(),
            minimize_to_tray: true,
            accept_connections: true,
            start_with_windows: false,
            quality_preset: QualityPreset::Auto,
            fps_target: FpsTarget::Fps60,
            priority_mode: PriorityMode::Fluidity,
            owner_hold_ms: 2000,
            unattended_enabled: false,
            unattended_password_hash: None,
            edge_flow_enabled: false,
            edge_flow_side: "right".into(),
            privacy_curtain_enabled: false,
            signaling_url: default_signaling_url(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppState {
    pub devices: Vec<MyDevice>,
    pub friends: Vec<FriendEntry>,
    #[serde(default)]
    pub trusted_devices: Vec<TrustedDevice>,
    pub settings: AppSettings,
}

/// Gera hash Argon2id seguro para senha de acesso não supervisionado (nunca guarda senha em texto puro).
pub fn hash_unattended_password(plain: &str) -> Result<String, String> {
    if plain.trim().len() < 6 {
        return Err("A senha fixa deve ter pelo menos 6 caracteres.".into());
    }
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::default());
    argon2
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("falha Argon2id: {e}"))
}

/// Verifica senha de acesso não supervisionado contra hash Argon2id salvo.
pub fn verify_unattended_password(plain: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok()
}

/// Ativa/desativa inicialização automática do Kaze Link com o Windows (HKCU Run, sem exigir admin).
pub fn set_windows_startup(enabled: bool) -> Result<(), String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let status = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("current_exe: {e}"))?;
        let val = format!("\"{}\" --minimized", exe.display());
        Command::new("reg.exe")
            .args(["add", key, "/v", "KazeLink", "/t", "REG_SZ", "/d", &val, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
    } else {
        Command::new("reg.exe")
            .args(["delete", key, "/v", "KazeLink", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
    };
    match status {
        Ok(s) if s.success() || !enabled => Ok(()),
        Ok(s) => Err(format!("reg.exe retornou código {:?}", s.code())),
        Err(e) => Err(format!("falha ao chamar reg.exe: {e}")),
    }
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("KazeLink")
}

pub fn load_state(path: &Path) -> AppState {
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(mut st) = serde_json::from_str::<AppState>(raw.trim_start_matches('\u{FEFF}')) {
            let cur = st.settings.signaling_url.trim();
            if cur.is_empty()
                || cur == "127.0.0.1:45892"
                || cur == "https://kaze-signaling.pureza-discord.workers.dev"
            {
                st.settings.signaling_url = default_signaling_url();
            }
            return st;
        }
    }
    AppState::default()
}

pub fn save_state(path: &Path, state: &AppState) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)?;
    fs::write(path, json)
}

pub fn build_deep_link(access_code: &str, host_name: &str, addr_hint: Option<&str>) -> String {
    let code = url_encode(access_code.trim());
    let name = url_encode(host_name.trim());
    match addr_hint {
        Some(a) if !a.trim().is_empty() => {
            format!("kazelink://connect?code={code}&name={name}&addr={}", url_encode(a.trim()))
        }
        _ => format!("kazelink://connect?code={code}&name={name}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDeepLink {
    pub code: String,
    pub name: Option<String>,
    pub addr: Option<String>,
}

pub fn parse_deep_link(uri: &str) -> Option<ParsedDeepLink> {
    let trimmed = uri.trim();
    let rest = trimmed.strip_prefix("kazelink://connect?")?;
    let mut code = None;
    let mut name = None;
    let mut addr = None;
    for pair in rest.split('&') {
        let (k, v) = pair.split_once('=')?;
        let val = url_decode(v);
        match k {
            "code" if !val.is_empty() => code = Some(val),
            "name" if !val.is_empty() => name = Some(val),
            "addr" if !val.is_empty() => addr = Some(val),
            _ => {}
        }
    }
    Some(ParsedDeepLink {
        code: code?,
        name,
        addr,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareInvite {
    pub deep_link: String,
    pub message_pt: String,
    pub discord_markdown: String,
    pub whatsapp_url: String,
}

pub fn build_share_invite(access_code: &str, host_name: &str, addr_hint: Option<&str>) -> ShareInvite {
    let deep_link = build_deep_link(access_code, host_name, addr_hint);
    let message_pt = format!(
        "Conecte ao meu PC ({host_name}) no Kaze Link!\nCódigo: {access_code}\nLink direto: {deep_link}"
    );
    let discord_markdown = format!(
        "**Kaze Link — Convite de Acesso Remoto**\nDispositivo: `{host_name}`\nCódigo: `{access_code}`\nAbrir direto: <{deep_link}>"
    );
    let whatsapp_url = format!("https://wa.me/?text={}", url_encode(&message_pt));
    ShareInvite {
        deep_link,
        message_pt,
        discord_markdown,
        whatsapp_url,
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_link_and_share_invite_round_trip() {
        let inv = build_share_invite("KAZ-482-917", "Notebook Taki", Some("192.168.1.25:45891"));
        let parsed = parse_deep_link(&inv.deep_link).unwrap();
        assert_eq!(parsed.code, "KAZ-482-917");
        assert_eq!(parsed.name.as_deref(), Some("Notebook Taki"));
        assert_eq!(parsed.addr.as_deref(), Some("192.168.1.25:45891"));
        assert!(inv.whatsapp_url.starts_with("https://wa.me/?text="));
        assert!(inv.discord_markdown.contains("KAZ-482-917"));
    }
}
