//! Gravação local opcional de sessão (`.krec`) sem custo de re-encode.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

const KREC_MAGIC: &[u8; 4] = b"KREC";

pub struct SessionRecorder {
    writer: BufWriter<File>,
    pub frame_count: u64,
}

impl SessionRecorder {
    pub fn create(path: &Path, width: u16, height: u16) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut writer = BufWriter::new(File::create(path)?);
        writer.write_all(KREC_MAGIC)?;
        writer.write_all(&1u16.to_be_bytes())?; // version
        writer.write_all(&width.to_be_bytes())?;
        writer.write_all(&height.to_be_bytes())?;
        Ok(Self {
            writer,
            frame_count: 0,
        })
    }

    pub fn write_frame(&mut self, ts_ms: u64, codec: u8, payload: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(&ts_ms.to_be_bytes())?;
        self.writer.write_all(&[codec])?;
        self.writer.write_all(&(payload.len() as u32).to_be_bytes())?;
        self.writer.write_all(payload)?;
        self.frame_count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<u64> {
        self.writer.flush()?;
        Ok(self.frame_count)
    }
}

pub fn read_recording_frames(path: &Path) -> std::io::Result<(u16, u16, Vec<(u64, u8, Vec<u8>)>)> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut hdr = [0u8; 10];
    reader.read_exact(&mut hdr)?;
    if &hdr[0..4] != KREC_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cabeçalho KREC inválido",
        ));
    }
    let width = u16::from_be_bytes([hdr[6], hdr[7]]);
    let height = u16::from_be_bytes([hdr[8], hdr[9]]);
    let mut frames = Vec::new();
    let mut fhdr = [0u8; 13];
    while reader.read_exact(&mut fhdr).is_ok() {
        let ts = u64::from_be_bytes(fhdr[0..8].try_into().unwrap());
        let codec = fhdr[8];
        let len = u32::from_be_bytes(fhdr[9..13].try_into().unwrap()) as usize;
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload)?;
        frames.push((ts, codec, payload));
    }
    Ok((width, height, frames))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_round_trip() {
        let path = std::env::temp_dir().join(format!("kaze_rec_{}.krec", std::process::id()));
        let mut rec = SessionRecorder::create(&path, 1920, 1080).unwrap();
        rec.write_frame(0, 3, b"keyframe").unwrap();
        rec.write_frame(16, 3, b"delta").unwrap();
        assert_eq!(rec.finish().unwrap(), 2);

        let (w, h, frames) = read_recording_frames(&path).unwrap();
        assert_eq!((w, h), (1920, 1080));
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].2, b"delta");
        let _ = std::fs::remove_file(path);
    }
}
