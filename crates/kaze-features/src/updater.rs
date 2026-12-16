//! Engine de auto-update seguro via GitHub Releases (`pureza-discord/Kaze-Link`):
//! - Checagem leve com ETag / If-None-Match (HTTP 304) e jitter aleatório (6h)
//! - Canais Estável e Beta
//! - Verificação obrigatória de origem HTTPS oficial + Ed25519 + SHA-256
//! - Backup + self-check + Rollback automático caso a nova versão falhe ao iniciar
//! - Registro de "Novidades" para exibição pós-atualização

use std::cmp::Ordering;
use std::fs;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const GITHUB_REPO_OWNER: &str = "pureza-discord";
pub const GITHUB_REPO_NAME: &str = "kaze-remote";
pub const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/pureza-discord/kaze-remote/releases";
pub const GITHUB_DOWNLOAD_PREFIX: &str =
    "https://github.com/pureza-discord/kaze-remote/releases/download/";
pub const OFFICIAL_UPDATE_PUBLIC_KEY_HEX: &str =
    "0ef0dec6f3e1de3f3cb6824f9ef304d61578b079c54a703d7ae16cfd0acbf327";

pub const DEFAULT_CHECK_INTERVAL_SECS: u64 = 6 * 3600;
pub const DEFAULT_JITTER_MAX_SECS: u64 = 30 * 60;

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("URL de atualização não confiável: {0}")]
    UntrustedUrl(String),
    #[error("assinatura Ed25519 ausente ou inválida")]
    InvalidSignature,
    #[error("SHA-256 divergente (arquivo possivelmente adulterado)")]
    HashMismatch,
    #[error("falha HTTP ({0}): {1}")]
    Http(u16, String),
    #[error("falha ao executar instalador: {0}")]
    InstallerFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Beta,
}

impl UpdateChannel {
    pub fn from_str_lossy(s: &str) -> Self {
        if s.eq_ignore_ascii_case("beta") {
            Self::Beta
        } else {
            Self::Stable
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default = "default_channel_str")]
    pub channel: String,
    pub release_date: String,
    pub windows_setup_url: String,
    pub windows_setup_sha256: String,
    pub windows_portable_url: String,
    pub windows_portable_sha256: String,
    pub release_notes: String,
    #[serde(default)]
    pub signature_ed25519: String,
    #[serde(default)]
    pub public_key_ed25519: String,
}

fn default_channel_str() -> String {
    "stable".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatsNewEntry {
    pub version: String,
    pub release_notes: String,
    pub dismissed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateState {
    pub channel: UpdateChannel,
    pub last_check_unix: u64,
    pub etag: Option<String>,
    pub available: Option<UpdateManifest>,
    pub downloaded_setup_path: Option<String>,
    pub verified: bool,
    pub apply_on_exit: bool,
    pub whats_new: Option<WhatsNewEntry>,
    pub last_rollback: Option<String>,
    pub last_error: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            channel: UpdateChannel::Stable,
            last_check_unix: 0,
            etag: None,
            available: None,
            downloaded_setup_path: None,
            verified: false,
            apply_on_exit: false,
            whats_new: None,
            last_rollback: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVerExt {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl Ord for SemVerExt {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVerExt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn parse_semver_ext(v: &str) -> Option<SemVerExt> {
    let clean = v.trim().trim_start_matches('v');
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (clean, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    Some(SemVerExt {
        major,
        minor,
        patch,
        prerelease: pre,
    })
}

pub fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let ext = parse_semver_ext(v)?;
    Some((ext.major, ext.minor, ext.patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver_ext(current), parse_semver_ext(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

pub fn next_check_delay_with_jitter(base_secs: u64, max_jitter_secs: u64) -> Duration {
    let jitter = if max_jitter_secs == 0 {
        0
    } else {
        rand::thread_rng().gen_range(0..=max_jitter_secs)
    };
    Duration::from_secs(base_secs.saturating_add(jitter))
}

pub fn is_trusted_update_url(url: &str, allow_local_test: bool) -> bool {
    let u = url.trim();
    if u.starts_with(GITHUB_DOWNLOAD_PREFIX) || u.starts_with(GITHUB_RELEASES_API) {
        return true;
    }
    if allow_local_test && (u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:")) {
        return true;
    }
    false
}

pub fn canonical_manifest_payload(m: &UpdateManifest) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        m.version.trim(),
        m.channel.trim(),
        m.release_date.trim(),
        m.windows_setup_url.trim(),
        m.windows_setup_sha256.trim().to_ascii_lowercase(),
        m.windows_portable_url.trim(),
        m.windows_portable_sha256.trim().to_ascii_lowercase(),
        m.release_notes.trim()
    )
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let clean = hex.trim();
    if clean.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for chunk in clean.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(chunk).ok()?;
        out.push(u8::from_str_radix(s, 16).ok()?);
    }
    Some(out)
}

pub fn verify_manifest_signature(m: &UpdateManifest, pubkey_hex: &str) -> bool {
    let Some(pk_vec) = hex_decode(pubkey_hex) else {
        return false;
    };
    let Ok(pk_arr) = <[u8; 32]>::try_from(pk_vec.as_slice()) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk_arr) else {
        return false;
    };
    let Some(sig_vec) = hex_decode(&m.signature_ed25519) else {
        return false;
    };
    let Ok(sig_arr) = <[u8; 64]>::try_from(sig_vec.as_slice()) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify(canonical_manifest_payload(m).as_bytes(), &sig).is_ok()
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    let actual: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    actual.eq_ignore_ascii_case(expected_hex.trim())
}

pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<bool, UpdateError> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(actual.eq_ignore_ascii_case(expected_hex.trim()))
}

pub fn load_update_state(user_data: &Path) -> UpdateState {
    let p = user_data.join("update-state.json");
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Ok(st) = serde_json::from_str::<UpdateState>(&raw) {
            return st;
        }
    }
    UpdateState::default()
}

pub fn save_update_state(user_data: &Path, state: &UpdateState) -> Result<(), UpdateError> {
    fs::create_dir_all(user_data)?;
    let p = user_data.join("update-state.json");
    fs::write(p, serde_json::to_string_pretty(state)?)?;
    Ok(())
}

/// Limpa qualquer estado obsoleto de atualização ao iniciar o app ou ao receber um novo manifesto.
/// Garante que `downloaded_setup_path` NUNCA aponte para um instalador de versão antiga com SHA-256 diferente!
pub fn sanitize_update_state(current_version: &str, state: &mut UpdateState) -> bool {
    let mut changed = false;
    // Removemos "aplicar ao fechar" legado para nunca disparar updates inesperados ao sair do app
    if state.apply_on_exit {
        state.apply_on_exit = false;
        changed = true;
    }
    if let Some(ref avail) = state.available {
        if !is_newer_version(current_version, &avail.version) {
            state.available = None;
            state.downloaded_setup_path = None;
            state.verified = false;
            changed = true;
        } else if let Some(ref p) = state.downloaded_setup_path {
            let path = Path::new(p);
            let valid = path.exists()
                && verify_file_sha256(path, &avail.windows_setup_sha256).unwrap_or(false);
            if !valid {
                state.downloaded_setup_path = None;
                state.verified = false;
                changed = true;
            }
        }
    } else if state.downloaded_setup_path.is_some() || state.verified {
        state.downloaded_setup_path = None;
        state.verified = false;
        changed = true;
    }
    changed
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    prerelease: bool,
    draft: bool,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug)]
pub enum CheckOutcome {
    NotModified,
    UpToDate,
    UpdateAvailable {
        manifest: UpdateManifest,
        etag: Option<String>,
    },
}

fn curl_get_with_etag(
    url: &str,
    etag: Option<&str>,
    current_version: &str,
    allow_local_test: bool,
) -> Result<(u16, Option<String>, Vec<u8>), UpdateError> {
    if !is_trusted_update_url(url, allow_local_test) {
        return Err(UpdateError::UntrustedUrl(url.to_string()));
    }
    let tmp = std::env::temp_dir().join(format!(
        "kaze_upd_{}_{}",
        std::process::id(),
        rand::thread_rng().gen::<u32>()
    ));
    fs::create_dir_all(&tmp)?;
    let hdr_path = tmp.join("headers.txt");
    let body_path = tmp.join("body.bin");

    let mut cmd = Command::new("curl.exe");
    cmd.creation_flags(CREATE_NO_WINDOW)
        .arg("-sS")
        .arg("-L")
        .arg("--connect-timeout")
        .arg("15")
        .arg("--max-time")
        .arg("25")
        .arg("-H")
        .arg(format!("User-Agent: KazeLink-Updater/{current_version}"))
        .arg("-H")
        .arg("Accept: application/vnd.github+json")
        .arg("-D")
        .arg(&hdr_path)
        .arg("-o")
        .arg(&body_path)
        .arg("-w")
        .arg("%{http_code}");

    if !allow_local_test {
        cmd.arg("--proto").arg("=https").arg("--tlsv1.2");
    }
    if let Some(tag) = etag {
        cmd.arg("-H").arg(format!("If-None-Match: {tag}"));
    }
    cmd.arg(url);

    let out = cmd.output()?;
    let code_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let status: u16 = code_str.parse().unwrap_or(0);
    let headers = fs::read_to_string(&hdr_path).unwrap_or_default();
    let new_etag = headers.lines().rev().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("etag") {
            Some(v.trim().to_string())
        } else {
            None
        }
    });
    let body = fs::read(&body_path).unwrap_or_default();
    let _ = fs::remove_dir_all(&tmp);

    if status == 0 {
        return Err(UpdateError::Http(
            0,
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok((status, new_etag, body))
}

/// Verifica atualizações no repositório oficial (`Kaze-Link`) usando `ETag` e assinatura Ed25519.
pub fn check_for_update(
    current_version: &str,
    channel: UpdateChannel,
    etag: Option<&str>,
    override_url: Option<&str>,
    override_pubkey_hex: Option<&str>,
) -> Result<CheckOutcome, UpdateError> {
    let allow_local = override_url.is_some();
    let endpoint = override_url.unwrap_or(GITHUB_RELEASES_API);
    let pubkey = override_pubkey_hex.unwrap_or(OFFICIAL_UPDATE_PUBLIC_KEY_HEX);

    let (status, new_etag, body) =
        curl_get_with_etag(endpoint, etag, current_version, allow_local)?;

    if status == 304 {
        return Ok(CheckOutcome::NotModified);
    }
    if status < 200 || status >= 300 {
        return Err(UpdateError::Http(
            status,
            String::from_utf8_lossy(&body).chars().take(180).collect(),
        ));
    }

    // Aceita tanto `latest.json` direto quanto array de Releases da API do GitHub.
    let manifest: Option<UpdateManifest> = if let Ok(direct) = serde_json::from_slice::<UpdateManifest>(&body) {
        let m_chan = UpdateChannel::from_str_lossy(&direct.channel);
        if channel == UpdateChannel::Stable && m_chan == UpdateChannel::Beta {
            None
        } else {
            Some(direct)
        }
    } else if let Ok(releases) = serde_json::from_slice::<Vec<GitHubRelease>>(&body) {
        let mut chosen: Option<UpdateManifest> = None;
        for rel in releases {
            if rel.draft {
                continue;
            }
            if channel == UpdateChannel::Stable && rel.prerelease {
                continue;
            }
            if let Some(asset) = rel.assets.iter().find(|a| a.name == "latest.json") {
                let (st2, _, mbody) =
                    curl_get_with_etag(&asset.browser_download_url, None, current_version, allow_local)?;
                if st2 >= 200 && st2 < 300 {
                    if let Ok(m) = serde_json::from_slice::<UpdateManifest>(&mbody) {
                        chosen = Some(m);
                        break;
                    }
                }
            }
        }
        chosen
    } else {
        None
    };

    let Some(m) = manifest else {
        return Ok(CheckOutcome::UpToDate);
    };

    if !is_trusted_update_url(&m.windows_setup_url, allow_local) {
        return Err(UpdateError::UntrustedUrl(m.windows_setup_url));
    }
    if !verify_manifest_signature(&m, pubkey) {
        return Err(UpdateError::InvalidSignature);
    }
    if is_newer_version(current_version, &m.version) {
        Ok(CheckOutcome::UpdateAvailable {
            manifest: m,
            etag: new_etag,
        })
    } else {
        Ok(CheckOutcome::UpToDate)
    }
}

/// Baixa o instalador em segundo plano e valida assinatura Ed25519 + SHA-256.
pub fn download_and_verify_setup(
    manifest: &UpdateManifest,
    dest_dir: &Path,
    allow_local_test: bool,
    override_pubkey_hex: Option<&str>,
) -> Result<PathBuf, UpdateError> {
    let pubkey = override_pubkey_hex.unwrap_or(OFFICIAL_UPDATE_PUBLIC_KEY_HEX);
    if !is_trusted_update_url(&manifest.windows_setup_url, allow_local_test) {
        return Err(UpdateError::UntrustedUrl(manifest.windows_setup_url.clone()));
    }
    if !verify_manifest_signature(manifest, pubkey) {
        return Err(UpdateError::InvalidSignature);
    }

    fs::create_dir_all(dest_dir)?;
    let safe_ver: String = manifest
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    let out_path = dest_dir.join(format!("KazeLink-Setup-v{safe_ver}.exe"));
    let part_path = dest_dir.join(format!("KazeLink-Setup-v{safe_ver}.exe.part"));

    // Cache hit seguro: só reaproveita arquivo local se o SHA-256 bater 100% com o manifesto atual!
    if out_path.exists() && verify_file_sha256(&out_path, &manifest.windows_setup_sha256).unwrap_or(false) {
        return Ok(out_path);
    }

    // Limpa instaladores antigos na pasta updates para não acumular lixo
    if let Ok(rd) = fs::read_dir(dest_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p != out_path
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("KazeLink-Setup-") && (n.ends_with(".exe") || n.ends_with(".part")))
            {
                let _ = fs::remove_file(p);
            }
        }
    }

    let mut cmd = Command::new("curl.exe");
    cmd.creation_flags(CREATE_NO_WINDOW)
        .arg("-sS")
        .arg("-L")
        .arg("--retry")
        .arg("2")
        .arg("--connect-timeout")
        .arg("15")
        .arg("--max-time")
        .arg("180")
        .arg("-o")
        .arg(&part_path)
        .arg("-w")
        .arg("%{http_code}");
    if !allow_local_test {
        cmd.arg("--proto").arg("=https").arg("--tlsv1.2");
    }
    cmd.arg(&manifest.windows_setup_url);

    let out = cmd.output()?;
    let status: u16 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0);
    if status < 200 || status >= 300 || !part_path.exists() {
        let _ = fs::remove_file(&part_path);
        return Err(UpdateError::Http(status, "falha ao baixar instalador".into()));
    }

    let ok_hash = verify_file_sha256(&part_path, &manifest.windows_setup_sha256)?;
    if !ok_hash {
        let _ = fs::remove_file(&part_path);
        return Err(UpdateError::HashMismatch);
    }

    if out_path.exists() {
        let _ = fs::remove_file(&out_path);
    }
    fs::rename(&part_path, &out_path)?;
    Ok(out_path)
}

const CORE_BINARIES: [&str; 5] = [
    "kaze-app.exe",
    "kaze-host.exe",
    "kaze-viewer.exe",
    "kaze-updater.exe",
    "kaze-signaling.exe",
];

pub fn backup_current_install(install_dir: &Path, backup_dir: &Path) -> Result<(), UpdateError> {
    if backup_dir.exists() {
        let _ = fs::remove_dir_all(backup_dir);
    }
    fs::create_dir_all(backup_dir)?;
    for bin in CORE_BINARIES {
        let src = install_dir.join(bin);
        if src.exists() {
            fs::copy(&src, backup_dir.join(bin))?;
        }
    }
    Ok(())
}

pub fn restore_backup(backup_dir: &Path, install_dir: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(install_dir)?;
    for bin in CORE_BINARIES {
        let src = backup_dir.join(bin);
        if src.exists() {
            let dst = install_dir.join(bin);
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    Success,
    RolledBack(String),
}

/// Aplica atualização verificada com backup prévio e rollback automático se `--self-check` falhar.
pub fn apply_verified_update_with_rollback(
    setup_path: &Path,
    manifest: &UpdateManifest,
    install_dir: &Path,
    user_data: &Path,
    override_pubkey_hex: Option<&str>,
) -> Result<ApplyOutcome, UpdateError> {
    let pubkey = override_pubkey_hex.unwrap_or(OFFICIAL_UPDATE_PUBLIC_KEY_HEX);
    if !verify_manifest_signature(manifest, pubkey) {
        return Err(UpdateError::InvalidSignature);
    }
    if !verify_file_sha256(setup_path, &manifest.windows_setup_sha256)? {
        return Err(UpdateError::HashMismatch);
    }

    let backup_dir = user_data.join("rollback");
    backup_current_install(install_dir, &backup_dir)?;

    let status = Command::new(setup_path)
        .arg("/CURRENTUSER")
        .arg("/VERYSILENT")
        .arg("/SUPPRESSMSGBOXES")
        .arg("/NORESTART")
        .arg(format!("/DIR={}", install_dir.display()))
        .status()?;

    if !status.success() {
        let _ = restore_backup(&backup_dir, install_dir);
        return Err(UpdateError::InstallerFailed(format!(
            "instalador retornou código {:?}",
            status.code()
        )));
    }

    // Valida boot real da nova versão
    let app_exe = install_dir.join("kaze-app.exe");
    let check_ok = Command::new(&app_exe)
        .arg("--self-check")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let mut st = load_update_state(user_data);
    if !check_ok {
        restore_backup(&backup_dir, install_dir)?;
        let msg = format!(
            "Rollback automático executado: v{} falhou no --self-check de inicialização",
            manifest.version
        );
        st.last_rollback = Some(msg.clone());
        st.downloaded_setup_path = None;
        st.verified = false;
        st.apply_on_exit = false;
        save_update_state(user_data, &st)?;
        return Ok(ApplyOutcome::RolledBack(msg));
    }

    st.available = None;
    st.downloaded_setup_path = None;
    st.verified = false;
    st.apply_on_exit = false;
    st.last_error = None;
    st.whats_new = Some(WhatsNewEntry {
        version: manifest.version.clone(),
        release_notes: manifest.release_notes.clone(),
        dismissed: false,
    });
    save_update_state(user_data, &st)?;
    Ok(ApplyOutcome::Success)
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use rand::rngs::OsRng;

    #[test]
    fn semver_stable_and_beta_ordering() {
        assert!(is_newer_version("1.0.0", "1.0.1"));
        assert!(is_newer_version("1.0.0", "1.1.0-beta.1"));
        assert!(is_newer_version("1.1.0-beta.1", "1.1.0-beta.2"));
        assert!(is_newer_version("1.1.0-beta.2", "1.1.0"));
        assert!(!is_newer_version("1.2.0", "1.1.9"));
    }

    #[test]
    fn url_trust_rejects_kaze_releases_and_http() {
        assert!(is_trusted_update_url(
            "https://github.com/pureza-discord/kaze-remote/releases/download/v1.0.1/KazeLink-Setup-v1.0.1.exe",
            false
        ));
        assert!(!is_trusted_update_url(
            "https://github.com/pureza-discord/Kaze-Releases/releases/download/v1.0.1/Setup.exe",
            false
        ));
        assert!(!is_trusted_update_url(
            "http://github.com/pureza-discord/kaze-remote/releases/download/v1.0.1/Setup.exe",
            false
        ));
        assert!(!is_trusted_update_url("http://127.0.0.1:8080/latest.json", false));
        assert!(is_trusted_update_url("http://127.0.0.1:8080/latest.json", true));
    }

    #[test]
    fn ed25519_signature_and_sha256_verification() {
        let sk = SigningKey::generate(&mut OsRng);
        let pub_hex: String = sk.verifying_key().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
        let data = b"kaze-link-setup-payload";
        let sha: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();

        let mut m = UpdateManifest {
            version: "1.0.1".into(),
            channel: "stable".into(),
            release_date: "2026-12-14".into(),
            windows_setup_url: "https://github.com/pureza-discord/kaze-remote/releases/download/v1.0.1/KazeLink-Setup-v1.0.1.exe".into(),
            windows_setup_sha256: sha.clone(),
            windows_portable_url: "https://github.com/pureza-discord/kaze-remote/releases/download/v1.0.1/KazeLink-Portable-v1.0.1-win64.zip".into(),
            windows_portable_sha256: sha,
            release_notes: "Correcoes e melhorias".into(),
            signature_ed25519: String::new(),
            public_key_ed25519: pub_hex.clone(),
        };
        let sig = sk.sign(canonical_manifest_payload(&m).as_bytes());
        m.signature_ed25519 = sig.to_bytes().iter().map(|b| format!("{b:02x}")).collect();

        assert!(verify_manifest_signature(&m, &pub_hex));
        let mut tampered = m.clone();
        tampered.windows_setup_sha256 = "0000".repeat(16);
        assert!(!verify_manifest_signature(&tampered, &pub_hex));

        assert!(verify_sha256(data, &m.windows_setup_sha256));
        assert!(!verify_sha256(b"kaze-link-setup-payloae", &m.windows_setup_sha256));
    }

    #[test]
    fn jitter_within_bounds() {
        for _ in 0..10 {
            let d = next_check_delay_with_jitter(DEFAULT_CHECK_INTERVAL_SECS, DEFAULT_JITTER_MAX_SECS);
            assert!(d.as_secs() >= DEFAULT_CHECK_INTERVAL_SECS);
            assert!(d.as_secs() <= DEFAULT_CHECK_INTERVAL_SECS + DEFAULT_JITTER_MAX_SECS);
        }
    }

    #[test]
    fn sanitize_clears_stale_setup_and_apply_on_exit() {
        let mut st = UpdateState {
            available: Some(UpdateManifest {
                version: "2.1.1".into(),
                channel: "stable".into(),
                release_date: "2026-12-16".into(),
                windows_setup_url: "https://github.com/pureza-discord/kaze-remote/releases/download/v2.1.1/KazeLink-Setup-v2.1.1.exe".into(),
                windows_setup_sha256: "aaaa".repeat(16),
                windows_portable_url: String::new(),
                windows_portable_sha256: String::new(),
                release_notes: String::new(),
                signature_ed25519: String::new(),
                public_key_ed25519: String::new(),
            }),
            downloaded_setup_path: Some(r"C:\stale\KazeLink-Setup-v1.0.3.exe".into()),
            verified: true,
            apply_on_exit: true,
            ..Default::default()
        };
        assert!(sanitize_update_state("2.1.0", &mut st));
        assert!(!st.apply_on_exit);
        assert!(st.downloaded_setup_path.is_none());
        assert!(!st.verified);
        assert!(st.available.is_some());

        // Quando a versão instalada já é >= available, limpa available também
        assert!(sanitize_update_state("2.1.1", &mut st));
        assert!(st.available.is_none());
    }
}
