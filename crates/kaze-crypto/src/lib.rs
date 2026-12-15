//! Criptografia, identidade Ed25519, TLS 1.3 para QUIC, códigos de acesso,
//! hash Argon2id e log de auditoria local do Kaze Link.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use kaze_proto::{AccessLevel, PermissionSet};
use rand::rngs::OsRng;
use rand::RngCore;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro de serialização: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("erro ao gerar certificado TLS: {0}")]
    Cert(String),
    #[error("erro na configuração TLS: {0}")]
    Tls(String),
    #[error("erro de hash Argon2: {0}")]
    PasswordHash(String),
    #[error("chave Ed25519 inválida")]
    InvalidKey,
}

/// Identidade criptográfica persistente do dispositivo (Ed25519).
#[derive(Clone)]
pub struct DeviceIdentity {
    signing_key: SigningKey,
}

#[derive(Serialize, Deserialize)]
struct StoredIdentity {
    secret_hex: String,
}

impl DeviceIdentity {
    pub fn generate() -> Self {
        let mut rng = OsRng;
        let signing_key = SigningKey::generate(&mut rng);
        Self { signing_key }
    }

    pub fn load_or_create(path: &Path) -> Result<Self, CryptoError> {
        if path.exists() {
            let raw = fs::read_to_string(path)?;
            let stored: StoredIdentity = serde_json::from_str(&raw)?;
            let bytes = hex_decode(&stored.secret_hex).ok_or(CryptoError::InvalidKey)?;
            let arr: [u8; 32] = bytes.try_into().map_err(|_| CryptoError::InvalidKey)?;
            return Ok(Self {
                signing_key: SigningKey::from_bytes(&arr),
            });
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let id = Self::generate();
        let stored = StoredIdentity {
            secret_hex: hex_encode(&id.signing_key.to_bytes()),
        };
        fs::write(path, serde_json::to_string_pretty(&stored)?)?;
        Ok(id)
    }

    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Fingerprint curto legível (ex.: `A3F9-91C2-4D08-7E1B`).
    pub fn fingerprint(&self) -> String {
        let hash = Sha256::digest(self.signing_key.verifying_key().as_bytes());
        format!(
            "{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}",
            hash[0], hash[1], hash[2], hash[3], hash[4], hash[5], hash[6], hash[7]
        )
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.signing_key.sign(message).to_bytes()
    }

    pub fn verify_with(pub_bytes: &[u8; 32], message: &[u8], sig_bytes: &[u8; 64]) -> bool {
        let Ok(vk) = VerifyingKey::from_bytes(pub_bytes) else {
            return false;
        };
        let sig = Signature::from_bytes(sig_bytes);
        vk.verify(message, &sig).is_ok()
    }
}

/// Par de certificado/chave TLS 1.3 efêmero para transporte QUIC E2EE.
pub struct EphemeralTls {
    pub cert_der: CertificateDer<'static>,
    pub key_der: PrivateKeyDer<'static>,
}

pub fn generate_ephemeral_tls(common_name: &str) -> Result<EphemeralTls, CryptoError> {
    let cert = rcgen::generate_simple_self_signed(vec![common_name.to_string(), "localhost".into()])
        .map_err(|e| CryptoError::Cert(e.to_string()))?;
    let cert_der = CertificateDer::from(cert.cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()));
    Ok(EphemeralTls { cert_der, key_der })
}

#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Constrói configuração rustls TLS 1.3 para transporte TCP/TLS (LAN direta fallback).
pub fn build_rustls_server_config(tls: &EphemeralTls) -> Result<rustls::ServerConfig, CryptoError> {
    let mut crypto = rustls::ServerConfig::builder_with_provider(ring_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| CryptoError::Tls(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(vec![tls.cert_der.clone()], tls.key_der.clone_key())
        .map_err(|e| CryptoError::Tls(e.to_string()))?;
    crypto.alpn_protocols = vec![b"kaze-link/1".to_vec()];
    Ok(crypto)
}

/// Constrói configuração rustls TLS 1.3 cliente para transporte TCP/TLS.
pub fn build_rustls_client_config_ephemeral() -> Result<rustls::ClientConfig, CryptoError> {
    let mut crypto = rustls::ClientConfig::builder_with_provider(ring_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| CryptoError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptEphemeralTls13))
        .with_no_client_auth();
    crypto.alpn_protocols = vec![b"kaze-link/1".to_vec()];
    Ok(crypto)
}

pub fn build_quinn_server_config(
    tls: &EphemeralTls,
) -> Result<quinn::ServerConfig, CryptoError> {
    let mut crypto = rustls::ServerConfig::builder_with_provider(ring_provider())
    .with_protocol_versions(&[&rustls::version::TLS13])
    .map_err(|e| CryptoError::Tls(e.to_string()))?
    .with_no_client_auth()
    .with_single_cert(vec![tls.cert_der.clone()], tls.key_der.clone_key())
    .map_err(|e| CryptoError::Tls(e.to_string()))?;
    crypto.alpn_protocols = vec![b"kaze-link/1".to_vec()];

    let quic_crypto = quinn::crypto::rustls::QuicServerConfig::try_from(crypto)
        .map_err(|e| CryptoError::Tls(e.to_string()))?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(15).try_into().unwrap()));
    transport.keep_alive_interval(Some(Duration::from_secs(3)));
    transport.datagram_receive_buffer_size(Some(4 * 1024 * 1024));
    transport.datagram_send_buffer_size(4 * 1024 * 1024);
    cfg.transport_config(Arc::new(transport));
    Ok(cfg)
}

pub fn build_quinn_client_config_pinned_or_e2ee(
    pinned_cert: Option<CertificateDer<'static>>,
) -> Result<quinn::ClientConfig, CryptoError> {
    let builder = rustls::ClientConfig::builder_with_provider(ring_provider())
    .with_protocol_versions(&[&rustls::version::TLS13])
    .map_err(|e| CryptoError::Tls(e.to_string()))?;

    let mut crypto = if let Some(cert) = pinned_cert {
        let mut store = rustls::RootCertStore::empty();
        store
            .add(cert)
            .map_err(|e| CryptoError::Tls(e.to_string()))?;
        builder
            .with_root_certificates(store)
            .with_no_client_auth()
    } else {
        // Na etapa 1/LAN ou pré-PAKE, aceita cert efêmero TLS 1.3 e autentica identidade na camada de controle.
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptEphemeralTls13))
            .with_no_client_auth()
    };
    crypto.alpn_protocols = vec![b"kaze-link/1".to_vec()];

    let quic_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(crypto)
        .map_err(|e| CryptoError::Tls(e.to_string()))?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(quic_crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(15).try_into().unwrap()));
    transport.keep_alive_interval(Some(Duration::from_secs(3)));
    transport.datagram_receive_buffer_size(Some(4 * 1024 * 1024));
    transport.datagram_send_buffer_size(4 * 1024 * 1024);
    cfg.transport_config(Arc::new(transport));
    Ok(cfg)
}

#[derive(Debug)]
struct AcceptEphemeralTls13;

impl rustls::client::danger::ServerCertVerifier for AcceptEphemeralTls13 {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        ring_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Gera código de acesso curto sem caracteres ambíguos (ex.: `KAZ-482-917` ou `7H4-9K2-3M8`).
pub fn generate_access_code() -> String {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut raw = [0u8; 9];
    OsRng.fill_bytes(&mut raw);
    let chars: Vec<char> = raw
        .iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect();
    format!(
        "{}{}{}-{}{}{}-{}{}{}",
        chars[0], chars[1], chars[2], chars[3], chars[4], chars[5], chars[6], chars[7], chars[8]
    )
}

/// Código de acesso efêmero com expiração local.
pub struct EphemeralAccessCode {
    code: String,
    created_at: Instant,
    ttl: Duration,
}

impl EphemeralAccessCode {
    pub fn new(ttl: Duration) -> Self {
        Self {
            code: generate_access_code(),
            created_at: Instant::now(),
            ttl,
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn renew(&mut self) -> &str {
        self.code = generate_access_code();
        self.created_at = Instant::now();
        &self.code
    }

    pub fn is_valid(&self, candidate: &str) -> bool {
        if self.created_at.elapsed() > self.ttl {
            return false;
        }
        constant_time_eq(
            normalize_code(self.code.as_bytes()).as_slice(),
            normalize_code(candidate.as_bytes()).as_slice(),
        )
    }
}

fn normalize_code(input: &[u8]) -> Vec<u8> {
    input
        .iter()
        .filter(|&&b| b != b'-' && b != b' ')
        .map(|b| b.to_ascii_uppercase())
        .collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hash_password(password: &str) -> Result<String, CryptoError> {
    let salt = SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| CryptoError::PasswordHash(e.to_string()))?;
    Ok(hash.to_string())
}

pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Bloqueio progressivo por IP/peer após tentativas inválidas de código/senha.
pub struct AuthRateLimiter {
    max_attempts: u32,
    lockout_duration: Duration,
    failures: HashMap<String, (u32, Instant)>,
}

impl AuthRateLimiter {
    pub fn new(max_attempts: u32, lockout_duration: Duration) -> Self {
        Self {
            max_attempts,
            lockout_duration,
            failures: HashMap::new(),
        }
    }

    pub fn is_blocked(&mut self, key: &str) -> bool {
        if let Some((count, last)) = self.failures.get(key).copied() {
            if count >= self.max_attempts {
                if last.elapsed() < self.lockout_duration {
                    return true;
                }
                self.failures.remove(key);
            }
        }
        false
    }

    pub fn record_failure(&mut self, key: &str) -> bool {
        let entry = self
            .failures
            .entry(key.to_string())
            .or_insert((0, Instant::now()));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = Instant::now();
        entry.0 >= self.max_attempts
    }

    pub fn record_success(&mut self, key: &str) {
        self.failures.remove(key);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp_unix: u64,
    pub peer_fingerprint: String,
    pub peer_addr: String,
    pub event: String,
    pub detail: String,
}

pub struct AuditLog {
    path: PathBuf,
}

impl AuditLog {
    pub fn new(path: PathBuf) -> Result<Self, CryptoError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(Self { path })
    }

    pub fn append(&self, peer_fingerprint: &str, peer_addr: &str, event: &str, detail: &str) -> Result<(), CryptoError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let entry = AuditEntry {
            timestamp_unix: now,
            peer_fingerprint: peer_fingerprint.to_string(),
            peer_addr: peer_addr.to_string(),
            event: event.to_string(),
            detail: detail.to_string(),
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(file, "{}", serde_json::to_string(&entry)?)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedDevice {
    pub fingerprint: String,
    pub name: String,
    pub allow_unattended: bool,
    pub default_level: AccessLevel,
    pub added_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthDecision {
    Approved(PermissionSet),
    NeedsInteractiveApproval {
        device_name: String,
        fingerprint: String,
        requested_level: AccessLevel,
    },
    Denied(String),
}

/// Política de segurança e autorização de sessões do host.
pub struct SessionPolicy {
    pub access_code: EphemeralAccessCode,
    pub rate_limiter: AuthRateLimiter,
    pub unattended_enabled: bool,
    pub unattended_password_hash: Option<String>,
    pub trusted_devices: Vec<TrustedDevice>,
    pub owner_hold_ms: u64,
}

impl SessionPolicy {
    pub fn new(code_ttl: Duration) -> Self {
        Self {
            access_code: EphemeralAccessCode::new(code_ttl),
            rate_limiter: AuthRateLimiter::new(5, Duration::from_secs(120)),
            unattended_enabled: false,
            unattended_password_hash: None,
            trusted_devices: Vec::new(),
            owner_hold_ms: 2000,
        }
    }

    pub fn set_unattended_password(&mut self, password: &str) -> Result<(), CryptoError> {
        self.unattended_password_hash = Some(hash_password(password)?);
        self.unattended_enabled = true;
        Ok(())
    }

    pub fn authorize_device(&mut self, fingerprint: &str, name: &str, allow_unattended: bool, level: AccessLevel) {
        self.revoke_device(fingerprint);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.trusted_devices.push(TrustedDevice {
            fingerprint: fingerprint.to_string(),
            name: name.to_string(),
            allow_unattended,
            default_level: level,
            added_unix: now,
        });
    }

    pub fn revoke_device(&mut self, fingerprint: &str) -> bool {
        let before = self.trusted_devices.len();
        self.trusted_devices.retain(|d| d.fingerprint != fingerprint);
        self.trusted_devices.len() != before
    }

    pub fn evaluate_request(
        &mut self,
        peer_addr: &str,
        fingerprint: &str,
        device_name: &str,
        requested_level: AccessLevel,
        access_code: Option<&str>,
        unattended_password: Option<&str>,
    ) -> AuthDecision {
        if self.rate_limiter.is_blocked(peer_addr) {
            return AuthDecision::Denied("muitas tentativas inválidas; bloqueado temporariamente".into());
        }

        // 1) Acesso não supervisionado (dispositivo confiável + senha forte)
        if let Some(pwd) = unattended_password {
            if self.unattended_enabled {
                if let Some(ref hash) = self.unattended_password_hash {
                    let trusted = self
                        .trusted_devices
                        .iter()
                        .find(|d| d.fingerprint == fingerprint && d.allow_unattended);
                    if trusted.is_some() && verify_password(pwd, hash) {
                        self.rate_limiter.record_success(peer_addr);
                        return AuthDecision::Approved(requested_level.to_permissions());
                    }
                }
            }
            self.rate_limiter.record_failure(peer_addr);
            return AuthDecision::Denied("senha não supervisionada inválida ou dispositivo não autorizado".into());
        }

        // 2) Código de acesso efêmero: valida código e exige aprovação interativa do dono
        if let Some(code) = access_code {
            if self.access_code.is_valid(code) {
                self.rate_limiter.record_success(peer_addr);
                return AuthDecision::NeedsInteractiveApproval {
                    device_name: device_name.to_string(),
                    fingerprint: fingerprint.to_string(),
                    requested_level,
                };
            }
            self.rate_limiter.record_failure(peer_addr);
            return AuthDecision::Denied("código de acesso inválido ou expirado".into());
        }

        AuthDecision::Denied("credencial ausente".into())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    let hex = hex.trim();
    if hex.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks_exact(2) {
        let s = std::str::from_utf8(chunk).ok()?;
        let val = u8::from_str_radix(s, 16).ok()?;
        out.push(val);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_sign_verify_and_persist() {
        let dir = std::env::temp_dir().join(format!("kaze_id_test_{}", std::process::id()));
        let path = dir.join("identity.json");
        let id1 = DeviceIdentity::load_or_create(&path).unwrap();
        let id2 = DeviceIdentity::load_or_create(&path).unwrap();
        assert_eq!(id1.fingerprint(), id2.fingerprint());
        let msg = b"kaze-link-handshake";
        let sig = id1.sign(msg);
        assert!(DeviceIdentity::verify_with(id1.verifying_key().as_bytes(), msg, &sig));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn access_code_validation_and_rate_limiter() {
        let mut code = EphemeralAccessCode::new(Duration::from_secs(60));
        let c = code.code().to_string();
        assert!(code.is_valid(&c));
        assert!(code.is_valid(&c.replace('-', "").to_lowercase()));
        assert!(!code.is_valid("WRONG-CODE"));

        let old = c;
        code.renew();
        assert!(!code.is_valid(&old));

        let mut rl = AuthRateLimiter::new(3, Duration::from_secs(30));
        assert!(!rl.is_blocked("192.168.1.50"));
        assert!(!rl.record_failure("192.168.1.50"));
        assert!(!rl.record_failure("192.168.1.50"));
        assert!(rl.record_failure("192.168.1.50"));
        assert!(rl.is_blocked("192.168.1.50"));
    }

    #[test]
    fn password_argon2_round_trip() {
        let hash = hash_password("NotebookSegredo#2026").unwrap();
        assert!(verify_password("NotebookSegredo#2026", &hash));
        assert!(!verify_password("senha-errada", &hash));
    }

    #[test]
    fn ephemeral_tls_configs_build() {
        let tls = generate_ephemeral_tls("kaze-host").unwrap();
        let _srv = build_quinn_server_config(&tls).unwrap();
        let _cli = build_quinn_client_config_pinned_or_e2ee(Some(tls.cert_der)).unwrap();
        let _cli_any = build_quinn_client_config_pinned_or_e2ee(None).unwrap();
    }

    #[test]
    fn session_policy_approval_unattended_and_revocation() {
        let mut pol = SessionPolicy::new(Duration::from_secs(300));
        let valid_code = pol.access_code.code().to_string();

        // Código válido solicita aprovação interativa do dono
        let d1 = pol.evaluate_request(
            "10.0.0.5",
            "FP-NOTE",
            "Notebook",
            AccessLevel::ViewAndControl,
            Some(&valid_code),
            None,
        );
        assert!(matches!(d1, AuthDecision::NeedsInteractiveApproval { .. }));

        // Senha não supervisionada só aprova se o dispositivo estiver autorizado
        pol.set_unattended_password("MeuSegredo123!").unwrap();
        let d2 = pol.evaluate_request(
            "10.0.0.5",
            "FP-NOTE",
            "Notebook",
            AccessLevel::FullAccess,
            None,
            Some("MeuSegredo123!"),
        );
        assert!(matches!(d2, AuthDecision::Denied(_)));

        pol.authorize_device("FP-NOTE", "Notebook", true, AccessLevel::FullAccess);
        let d3 = pol.evaluate_request(
            "10.0.0.5",
            "FP-NOTE",
            "Notebook",
            AccessLevel::FullAccess,
            None,
            Some("MeuSegredo123!"),
        );
        assert!(matches!(d3, AuthDecision::Approved(_)));

        // Revogação instantânea bloqueia novamente
        assert!(pol.revoke_device("FP-NOTE"));
        let d4 = pol.evaluate_request(
            "10.0.0.5",
            "FP-NOTE",
            "Notebook",
            AccessLevel::FullAccess,
            None,
            Some("MeuSegredo123!"),
        );
        assert!(matches!(d4, AuthDecision::Denied(_)));
    }
}
