//! Clipboard rico sincronizado (texto, imagem PNG, lista de arquivos) + histórico + pausa para senhas.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardKind {
    Text,
    ImagePng,
    FileList,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardEntry {
    pub id: u64,
    pub sha256: String,
    pub kind: ClipboardKind,
    pub preview: String,
    pub data: Vec<u8>,
    pub from_remote: bool,
}

pub struct ClipboardHistory {
    max_items: usize,
    next_id: u64,
    pub privacy_paused: bool,
    items: Vec<ClipboardEntry>,
}

impl ClipboardHistory {
    pub fn new(max_items: usize) -> Self {
        Self {
            max_items: max_items.max(1),
            next_id: 1,
            privacy_paused: false,
            items: Vec::new(),
        }
    }

    pub fn push(&mut self, kind: ClipboardKind, data: Vec<u8>, from_remote: bool) -> Option<&ClipboardEntry> {
        if self.privacy_paused || data.is_empty() {
            return None;
        }
        let hash = hex_sha256(&data);
        if self.items.first().is_some_and(|top| top.sha256 == hash) {
            return None;
        }
        let preview = match kind {
            ClipboardKind::Text => String::from_utf8_lossy(&data).chars().take(80).collect(),
            ClipboardKind::ImagePng => format!("Imagem PNG ({} KB)", data.len().div_ceil(1024)),
            ClipboardKind::FileList => format!("Arquivos ({} B)", data.len()),
        };
        let entry = ClipboardEntry {
            id: self.next_id,
            sha256: hash,
            kind,
            preview,
            data,
            from_remote,
        };
        self.next_id += 1;
        self.items.insert(0, entry);
        if self.items.len() > self.max_items {
            self.items.truncate(self.max_items);
        }
        self.items.first()
    }

    pub fn list(&self) -> &[ClipboardEntry] {
        &self.items
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_dedup_limit_and_privacy_pause() {
        let mut h = ClipboardHistory::new(2);
        assert!(h.push(ClipboardKind::Text, b"abc".to_vec(), false).is_some());
        assert!(h.push(ClipboardKind::Text, b"abc".to_vec(), false).is_none()); // dedup
        h.privacy_paused = true;
        assert!(h.push(ClipboardKind::Text, b"senha-secreta".to_vec(), false).is_none());
        h.privacy_paused = false;
        assert!(h.push(ClipboardKind::Text, b"def".to_vec(), true).is_some());
        assert!(h.push(ClipboardKind::Text, b"ghi".to_vec(), false).is_some());
        assert_eq!(h.list().len(), 2);
    }
}
