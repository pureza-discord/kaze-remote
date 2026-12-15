//! Transferência segura de arquivos & Dropzone com sanitização contra path traversal e SHA-256.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const FILE_CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileTransferOffer {
    pub transfer_id: u64,
    pub filename: String,
    pub total_bytes: u64,
    pub sha256_hex: String,
}

/// Remove diretórios/caracteres perigosos impedindo path traversal (`../../`).
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("arquivo.bin");
    let clean: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0' => '_',
            _ => c,
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        "arquivo.bin".to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn split_chunks(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.chunks(FILE_CHUNK_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_blocks_path_traversal() {
        assert_eq!(sanitize_filename("../../Windows/System32/cmd.exe"), "cmd.exe");
        assert_eq!(sanitize_filename("relatorio:final?.pdf"), "relatorio_final_.pdf");
        assert_eq!(sanitize_filename("..."), "arquivo.bin");
    }
}
