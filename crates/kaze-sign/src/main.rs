//! Ferramenta CLI Ed25519 para geração segura de chaves e assinatura de manifestos `latest.json`.
//! IMPORTANTE: Nunca imprime a chave privada em stdout ou stderr.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedManifest {
    pub version: String,
    #[serde(default = "default_channel")]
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

fn default_channel() -> String {
    "stable".to_string()
}

pub fn canonical_payload(m: &SignedManifest) -> String {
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

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(hex: &str) -> Result<Vec<u8>> {
    let clean = hex.trim();
    if clean.len() % 2 != 0 {
        bail!("hex de tamanho ímpar");
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for chunk in clean.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(chunk)?;
        out.push(u8::from_str_radix(s, 16)?);
    }
    Ok(out)
}

fn load_signing_key(key_file: Option<PathBuf>, key_env: Option<String>) -> Result<SigningKey> {
    let raw = if let Some(path) = key_file {
        fs::read_to_string(&path).with_context(|| format!("falha ao ler {}", path.display()))?
    } else if let Some(var) = key_env {
        std::env::var(&var).with_context(|| format!("variável de ambiente {var} ausente"))?
    } else {
        bail!("informe --key-file <caminho> ou --key-env <VAR>");
    };
    let bytes = hex_decode(&raw)?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("chave privada deve ter exatamente 32 bytes (64 hex)"))?;
    Ok(SigningKey::from_bytes(&arr))
}

fn sha256_file(path: &Path) -> Result<String> {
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
    Ok(hex_encode(&hasher.finalize()))
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        bail!("uso: kaze-sign <keygen|sign|verify> [opções]");
    };

    match cmd.as_str() {
        "keygen" => {
            let mut out: Option<PathBuf> = None;
            while let Some(a) = args.next() {
                if a == "--out" {
                    out = args.next().map(PathBuf::from);
                }
            }
            let out = out.context("informe --out <caminho_da_chave_privada>")?;
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            let sk = SigningKey::generate(&mut OsRng);
            let vk = sk.verifying_key();
            if out.exists() {
                bail!("arquivo de chave já existe em {} (recusando sobrescrever)", out.display());
            }
            fs::write(&out, hex_encode(&sk.to_bytes()))?;
            println!("KEY_FILE={}", out.display());
            println!("PUBLIC_KEY_HEX={}", hex_encode(vk.as_bytes()));
        }
        "sign" => {
            let mut manifest_path: Option<PathBuf> = None;
            let mut key_file: Option<PathBuf> = None;
            let mut key_env: Option<String> = None;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--manifest" => manifest_path = args.next().map(PathBuf::from),
                    "--key-file" => key_file = args.next().map(PathBuf::from),
                    "--key-env" => key_env = args.next(),
                    _ => {}
                }
            }
            let mpath = manifest_path.context("informe --manifest <latest.json>")?;
            let sk = load_signing_key(key_file, key_env)?;
            let raw_m = fs::read_to_string(&mpath)?;
            let mut manifest: SignedManifest = serde_json::from_str(raw_m.trim_start_matches('\u{FEFF}'))?;
            let payload = canonical_payload(&manifest);
            let sig = sk.sign(payload.as_bytes());
            manifest.signature_ed25519 = hex_encode(&sig.to_bytes());
            manifest.public_key_ed25519 = hex_encode(sk.verifying_key().as_bytes());
            fs::write(&mpath, serde_json::to_string_pretty(&manifest)?)?;
            println!("Manifesto assinado: {}", mpath.display());
        }
        "verify" => {
            let mut manifest_path: Option<PathBuf> = None;
            let mut pubkey_hex: Option<String> = None;
            let mut file_path: Option<PathBuf> = None;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--manifest" => manifest_path = args.next().map(PathBuf::from),
                    "--pubkey" => pubkey_hex = args.next(),
                    "--file" => file_path = args.next().map(PathBuf::from),
                    _ => {}
                }
            }
            let mpath = manifest_path.context("informe --manifest <latest.json>")?;
            let pk_hex = pubkey_hex.context("informe --pubkey <hex>")?;
            let raw_m = fs::read_to_string(&mpath)?;
            let manifest: SignedManifest = serde_json::from_str(raw_m.trim_start_matches('\u{FEFF}'))?;
            let pk_bytes: [u8; 32] = hex_decode(&pk_hex)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("chave pública inválida"))?;
            let vk = VerifyingKey::from_bytes(&pk_bytes)?;
            let sig_bytes: [u8; 64] = hex_decode(&manifest.signature_ed25519)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("assinatura inválida"))?;
            let sig = Signature::from_bytes(&sig_bytes);
            vk.verify(canonical_payload(&manifest).as_bytes(), &sig)
                .context("assinatura Ed25519 rejeitada")?;
            if let Some(fp) = file_path {
                let actual = sha256_file(&fp)?;
                if !actual.eq_ignore_ascii_case(&manifest.windows_setup_sha256) {
                    bail!("SHA-256 divergente: esperado {}, obtido {}", manifest.windows_setup_sha256, actual);
                }
            }
            println!("VERIFY_OK");
        }
        other => bail!("subcomando desconhecido: {other}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_manifest_payload() {
        let sk = SigningKey::generate(&mut OsRng);
        let m = SignedManifest {
            version: "1.0.1".into(),
            channel: "stable".into(),
            release_date: "2026-12-14".into(),
            windows_setup_url: "https://github.com/pureza-discord/Kaze-Link/releases/download/v1.0.1/KazeLink-Setup-v1.0.1.exe".into(),
            windows_setup_sha256: "abcd".into(),
            windows_portable_url: "https://github.com/pureza-discord/Kaze-Link/releases/download/v1.0.1/KazeLink-Portable-v1.0.1-win64.zip".into(),
            windows_portable_sha256: "ef01".into(),
            release_notes: "Notas".into(),
            signature_ed25519: String::new(),
            public_key_ed25519: String::new(),
        };
        let sig = sk.sign(canonical_payload(&m).as_bytes());
        assert!(sk.verifying_key().verify(canonical_payload(&m).as_bytes(), &sig).is_ok());

        let mut tampered = m.clone();
        tampered.windows_setup_sha256 = "0000".into();
        assert!(sk.verifying_key().verify(canonical_payload(&tampered).as_bytes(), &sig).is_err());
    }
}
