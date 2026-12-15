//! Logging em arquivo (`%APPDATA%\KazeLink\logs`), ID permanente determinístico (`KAZ-XXX-XXX`),
//! IPC local de status/aprovação entre `kaze-host` e `kaze-app`, e checagem/criação de regra de Firewall.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::social::app_data_dir;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn logs_dir() -> PathBuf {
    let dir = app_data_dir().join("logs");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Grava linha de log com timestamp em `%APPDATA%\KazeLink\logs\<component>.log` (rotaciona > 2 MB).
pub fn append_log(component: &str, level: &str, msg: &str) {
    let dir = logs_dir();
    let path = dir.join(format!("{component}.log"));
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let old = dir.join(format!("{component}.old.log"));
            let _ = fs::rename(&path, &old);
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{secs}] [{level}] {msg}");
    }
}

/// Deriva um ID fixo de 9 dígitos legível no formato estilo AnyDesk (`482 917 305`)
/// a partir do fingerprint Ed25519 do dispositivo.
pub fn permanent_device_id(fingerprint: &str) -> String {
    let digest = Sha256::digest(fingerprint.as_bytes());
    let n1 = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 900 + 100;
    let n2 = u32::from_be_bytes([digest[4], digest[5], digest[6], digest[7]]) % 900 + 100;
    let n3 = u32::from_be_bytes([digest[8], digest[9], digest[10], digest[11]]) % 900 + 100;
    format!("{n1:03} {n2:03} {n3:03}")
}

/// Normaliza IDs digitados pelo usuário (`"482 917 305"` ou `"482-917-305"` -> `"482917305"`).
pub fn normalize_device_id(raw: &str) -> String {
    let trimmed = raw.trim().to_uppercase();
    if trimmed.contains(':') || trimmed.contains('.') {
        return trimmed;
    }
    let digits_only: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits_only.len() == 9 && trimmed.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-') {
        return digits_only;
    }
    trimmed.replace(' ', "")
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PendingPeerInfo {
    pub request_id: String,
    pub device_name: String,
    pub fingerprint: String,
    pub remote_addr: String,
    #[serde(default)]
    pub transport_path: String,
    pub requested_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConnectedPeerInfo {
    pub device_name: String,
    pub fingerprint: String,
    pub remote_addr: String,
    #[serde(default)]
    pub transport_path: String,
    pub connected_at_unix: u64,
    pub control_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostStatusSnapshot {
    /// `"paused"` | `"waiting"` | `"incoming"` | `"awaiting_approval"` | `"connected"` | `"error"`
    pub state: String,
    pub pid: u32,
    pub access_code: String,
    pub permanent_id: String,
    pub bind_port: u16,
    #[serde(default)]
    pub tcp_port: u16,
    #[serde(default)]
    pub ipv6_listening: bool,
    pub lan_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub nat_type: String,
    pub signaling_url: String,
    pub signaling_ok: bool,
    pub signaling_latency_ms: Option<f64>,
    pub signaling_error: Option<String>,
    pub firewall_rule_ok: bool,
    pub pending_peer: Option<PendingPeerInfo>,
    pub connected_peer: Option<ConnectedPeerInfo>,
    pub last_event: String,
    pub updated_at_unix: u64,
}

impl Default for HostStatusSnapshot {
    fn default() -> Self {
        Self {
            state: "paused".into(),
            pid: 0,
            access_code: String::new(),
            permanent_id: String::new(),
            bind_port: 45891,
            tcp_port: 45892,
            ipv6_listening: false,
            lan_addrs: Vec::new(),
            public_addr: None,
            nat_type: "Desconhecido".into(),
            signaling_url: String::new(),
            signaling_ok: false,
            signaling_latency_ms: None,
            signaling_error: None,
            firewall_rule_ok: false,
            pending_peer: None,
            connected_peer: None,
            last_event: "Host pausado".into(),
            updated_at_unix: 0,
        }
    }
}

pub fn host_status_path(data_dir: &Path) -> PathBuf {
    data_dir.join("host-status.json")
}

pub fn host_decision_path(data_dir: &Path) -> PathBuf {
    data_dir.join("host-decision.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostApprovalDecision {
    pub request_id: String,
    pub approved: bool,
    pub view_only: bool,
    /// Modo AnyDesk: `"view_only"` | `"control"` | `"timed_10m"` | `"always_trust"` | `"reject"`
    #[serde(default)]
    pub mode: String,
}

pub fn write_host_status(data_dir: &Path, snap: &HostStatusSnapshot) {
    let _ = fs::create_dir_all(data_dir);
    let tmp = data_dir.join("host-status.json.tmp");
    let final_p = host_status_path(data_dir);
    if let Ok(bytes) = serde_json::to_vec_pretty(snap) {
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &final_p);
        }
    }
}

pub fn read_host_status(data_dir: &Path) -> Option<HostStatusSnapshot> {
    let raw = fs::read_to_string(host_status_path(data_dir)).ok()?;
    serde_json::from_str(raw.trim_start_matches('\u{FEFF}')).ok()
}

pub fn write_host_decision(data_dir: &Path, dec: &HostApprovalDecision) {
    let _ = fs::create_dir_all(data_dir);
    if let Ok(bytes) = serde_json::to_vec_pretty(dec) {
        let _ = fs::write(host_decision_path(data_dir), bytes);
    }
}

pub fn take_host_decision(data_dir: &Path, request_id: &str) -> Option<HostApprovalDecision> {
    let p = host_decision_path(data_dir);
    let raw = fs::read_to_string(&p).ok()?;
    let dec: HostApprovalDecision = serde_json::from_str(raw.trim_start_matches('\u{FEFF}')).ok()?;
    if dec.request_id == request_id {
        let _ = fs::remove_file(&p);
        Some(dec)
    } else {
        None
    }
}

/// Verifica se existe regra de firewall de entrada permitindo `kaze-host.exe` ou a porta UDP.
pub fn check_firewall_rule_for_host(port: u16) -> bool {
    let out = Command::new("netsh")
        .args(["advfirewall", "firewall", "show", "rule", "name=all", "dir=in"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Ok(o) = out {
        let text = String::from_utf8_lossy(&o.stdout).to_ascii_lowercase();
        let port_s = port.to_string();
        if text.contains("kaze link host") || text.contains("kaze-host.exe") || text.contains(&format!("kazelink udp {port_s}")) {
            return true;
        }
    }
    false
}

/// Abre prompt UAC (ShellExecuteW "runas") para criar regra de Firewall de entrada UDP para `kaze-host.exe`.
pub fn request_firewall_rule_elevation(host_exe: &Path, port: u16) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe_str = host_exe.to_string_lossy().replace('"', "");
    let tcp_port = port.saturating_add(1);
    let ps_cmd = format!(
        "-NoProfile -WindowStyle Hidden -Command \"netsh advfirewall firewall delete rule name='Kaze Link Host (QUIC/UDP)' | Out-Null; netsh advfirewall firewall delete rule name='Kaze Link Host (TCP/TLS)' | Out-Null; netsh advfirewall firewall delete rule name='Kaze Link Host (LAN Discovery)' | Out-Null; netsh advfirewall firewall add rule name='Kaze Link Host (QUIC/UDP)' dir=in action=allow program='{exe_str}' protocol=UDP localport={port} enable=yes profile=any; netsh advfirewall firewall add rule name='Kaze Link Host (TCP/TLS)' dir=in action=allow program='{exe_str}' protocol=TCP localport={tcp_port} enable=yes profile=any; netsh advfirewall firewall add rule name='Kaze Link Host (LAN Discovery)' dir=in action=allow program='{exe_str}' protocol=UDP localport=45890 enable=yes profile=any\""
    );

    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = "powershell.exe\0".encode_utf16().collect();
    let params: Vec<u16> = ps_cmd.encode_utf16().chain(std::iter::once(0)).collect();

    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    if (h.0 as isize) <= 32 {
        Err("Permissão de administrador recusada ou falhou ao abrir UAC.".into())
    } else {
        Ok(())
    }
}

/// Abre uma pasta no Windows Explorer (ex.: pasta de logs `%APPDATA%\KazeLink\logs`).
pub fn open_folder_in_explorer(path: &Path) {
    let _ = fs::create_dir_all(path);
    let _ = Command::new("explorer.exe")
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permanent_id_is_deterministic_and_formatted() {
        let id1 = permanent_device_id("fp-abc-123");
        let id2 = permanent_device_id("fp-abc-123");
        let id3 = permanent_device_id("fp-xyz-999");
        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
        // Formato estilo AnyDesk: "482 917 305" (11 chars, 9 dígitos + 2 espaços)
        assert_eq!(id1.len(), 11);
        assert_eq!(normalize_device_id(&id1).len(), 9);
        assert!(normalize_device_id(&id1).chars().all(|c| c.is_ascii_digit()));
        assert_eq!(normalize_device_id("482-917-305"), "482917305");
    }
}
