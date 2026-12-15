//! Reaproveitamento fiel do sistema de doação do Kaze Launcher (`resources/donate`).
//! Suporta override externo em `%APPDATA%\KazeLink\donate\` sem recompilar.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DonateConfig {
    #[serde(default)]
    pub beneficiario: String,
    #[serde(default)]
    pub tipo_chave: String,
    #[serde(default)]
    pub chave_pix: String,
    #[serde(default = "default_qr_name")]
    pub qr_imagem: String,
}

fn default_qr_name() -> String {
    "qr-code.png".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DonateInfo {
    pub beneficiario: String,
    pub tipo_chave: String,
    pub chave_pix: String,
    pub qr_imagem: String,
    pub qr_data_url: Option<String>,
}

fn sanitize(raw: DonateConfig) -> DonateConfig {
    let qr_base = Path::new(raw.qr_imagem.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("qr-code.png")
        .to_string();
    DonateConfig {
        beneficiario: raw.beneficiario.trim().chars().take(120).collect(),
        tipo_chave: raw.tipo_chave.trim().chars().take(40).collect(),
        chave_pix: raw.chave_pix.trim().chars().take(200).collect(),
        qr_imagem: qr_base,
    }
}

fn mime_for_ext(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn read_qr_data_url(file: &Path) -> Option<String> {
    let mime = mime_for_ext(file)?;
    let bytes = fs::read(file).ok()?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

pub fn load_donate_info(user_data: &Path, bundled_donate_dir: &Path) -> DonateInfo {
    let user_donate_dir = user_data.join("donate");
    let _ = fs::create_dir_all(&user_donate_dir);

    let user_json = user_data.join("donate.json");
    let bundled_json = bundled_donate_dir.join("donate.json");
    if !user_json.exists() && bundled_json.exists() {
        let _ = fs::copy(&bundled_json, &user_json);
    }

    let mut cfg = DonateConfig::default();
    for candidate in [&user_json, &bundled_json] {
        if let Ok(raw) = fs::read_to_string(candidate) {
            if let Ok(parsed) = serde_json::from_str::<DonateConfig>(&raw) {
                cfg = sanitize(parsed);
                break;
            }
        }
    }

    let qr_data_url = if cfg.chave_pix.is_empty() {
        None
    } else {
        let candidates: [PathBuf; 3] = [
            user_donate_dir.join(&cfg.qr_imagem),
            user_data.join(&cfg.qr_imagem),
            bundled_donate_dir.join(&cfg.qr_imagem),
        ];
        candidates.iter().find_map(|p| read_qr_data_url(p))
    };

    DonateInfo {
        beneficiario: cfg.beneficiario,
        tipo_chave: cfg.tipo_chave,
        chave_pix: cfg.chave_pix,
        qr_imagem: cfg.qr_imagem,
        qr_data_url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_bundled_donate_files() {
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("resources")
            .join("donate");
        let tmp = std::env::temp_dir().join(format!("kaze_donate_{}", std::process::id()));
        let info = load_donate_info(&tmp, &bundled);
        assert_eq!(info.beneficiario, "taki");
        assert!(!info.chave_pix.is_empty());
        assert!(info
            .qr_data_url
            .as_deref()
            .is_some_and(|u| u.starts_with("data:image/png;base64,")));
        let _ = fs::remove_dir_all(&tmp);
    }
}
