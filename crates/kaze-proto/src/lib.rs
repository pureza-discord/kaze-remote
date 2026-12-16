//! Protocolo binário compacto e de baixa latência do Kaze Link.
//!
//! Projetado para separar estritamente:
//! 1. Datagramas de input (prioridade máxima, MTU seguro)
//! 2. Datagramas de vídeo fragmentados (descarte imediato de frames antigos)
//! 3. Mensagens de controle em stream confiável

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const PROTOCOL_VERSION: u16 = 1;
/// MTU seguro para datagramas QUIC sem fragmentação IP na internet/LAN.
pub const MAX_DATAGRAM_PAYLOAD: usize = 1150;
/// Tamanho do cabeçalho binário de um fragmento de vídeo.
pub const VIDEO_CHUNK_HEADER_SIZE: usize = 28;
/// Tamanho máximo útil por chunk de vídeo dentro de um datagrama QUIC.
pub const MAX_VIDEO_CHUNK_DATA: usize = MAX_DATAGRAM_PAYLOAD - VIDEO_CHUNK_HEADER_SIZE;

const MAGIC_VIDEO: [u8; 2] = *b"KV";
const MAGIC_INPUT: [u8; 2] = *b"KI";
const MAGIC_ACK: [u8; 2] = *b"KA";
const MAGIC_AUDIO: [u8; 2] = *b"KU";

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("pacote muito curto: esperado >= {expected}, recebido {actual}")]
    Truncated { expected: usize, actual: usize },
    #[error("magic inválido no pacote")]
    InvalidMagic,
    #[error("variante ou enum desconhecido: {0}")]
    InvalidTag(u8),
    #[error("tamanho de payload inválido: {0}")]
    InvalidLength(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum VideoCodec {
    H264 = 1,
    Hevc = 2,
    KazeTileLz4 = 3,
}

impl TryFrom<u8> for VideoCodec {
    type Error = ProtoError;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            1 => Ok(Self::H264),
            2 => Ok(Self::Hevc),
            3 => Ok(Self::KazeTileLz4),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityPreset {
    Auto,
    Uhd4K,
    Qhd2K,
    Fhd1080,
    Hd720,
}

impl QualityPreset {
    pub fn target_height(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Uhd4K => Some(2160),
            Self::Qhd2K => Some(1440),
            Self::Fhd1080 => Some(1080),
            Self::Hd720 => Some(720),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FpsTarget {
    Fps15,
    Fps30,
    Fps60,
    Max(u16),
}

impl FpsTarget {
    pub fn as_hz(self) -> u16 {
        match self {
            Self::Fps15 => 15,
            Self::Fps30 => 30,
            Self::Fps60 => 60,
            Self::Max(hz) => hz.max(15),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriorityMode {
    Fluidity,
    Sharpness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramePacketHeader {
    pub frame_id: u64,
    pub capture_ts_us: u64,
    pub width: u16,
    pub height: u16,
    pub codec: VideoCodec,
    pub keyframe: bool,
    pub chunk_idx: u16,
    pub chunk_count: u16,
    pub payload_len: u16,
}

impl FramePacketHeader {
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&MAGIC_VIDEO);
        out.extend_from_slice(&self.frame_id.to_be_bytes());
        out.extend_from_slice(&self.capture_ts_us.to_be_bytes());
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.push(self.codec as u8);
        out.push(u8::from(self.keyframe));
        out.extend_from_slice(&self.chunk_idx.to_be_bytes());
        out.extend_from_slice(&self.chunk_count.to_be_bytes());
        out.extend_from_slice(&self.payload_len.to_be_bytes());
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), ProtoError> {
        if buf.len() < VIDEO_CHUNK_HEADER_SIZE {
            return Err(ProtoError::Truncated {
                expected: VIDEO_CHUNK_HEADER_SIZE,
                actual: buf.len(),
            });
        }
        if buf[0..2] != MAGIC_VIDEO {
            return Err(ProtoError::InvalidMagic);
        }
        let frame_id = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        let capture_ts_us = u64::from_be_bytes(buf[10..18].try_into().unwrap());
        let width = u16::from_be_bytes(buf[18..20].try_into().unwrap());
        let height = u16::from_be_bytes(buf[20..22].try_into().unwrap());
        let codec = VideoCodec::try_from(buf[22])?;
        let keyframe = buf[23] != 0;
        let chunk_idx = u16::from_be_bytes(buf[24..26].try_into().unwrap());
        let chunk_count = u16::from_be_bytes(buf[26..28].try_into().unwrap());
        let rest = &buf[28..];
        let header = Self {
            frame_id,
            capture_ts_us,
            width,
            height,
            codec,
            keyframe,
            chunk_idx,
            chunk_count,
            payload_len: rest.len() as u16,
        };
        Ok((header, rest))
    }
}

/// Codifica o cabeçalho + payload completo (usando os 28 bytes exatamente sem campo redundante).
pub fn encode_video_chunk(
    frame_id: u64,
    capture_ts_us: u64,
    width: u16,
    height: u16,
    codec: VideoCodec,
    keyframe: bool,
    chunk_idx: u16,
    chunk_count: u16,
    payload: &[u8],
) -> Result<Vec<u8>, ProtoError> {
    if payload.len() > MAX_VIDEO_CHUNK_DATA {
        return Err(ProtoError::InvalidLength(payload.len()));
    }
    let mut out = Vec::with_capacity(VIDEO_CHUNK_HEADER_SIZE + payload.len());
    out.extend_from_slice(&MAGIC_VIDEO);
    out.extend_from_slice(&frame_id.to_be_bytes());
    out.extend_from_slice(&capture_ts_us.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.push(codec as u8);
    out.push(u8::from(keyframe));
    out.extend_from_slice(&chunk_idx.to_be_bytes());
    out.extend_from_slice(&chunk_count.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum MouseBtn {
    Left = 1,
    Right = 2,
    Middle = 3,
    X1 = 4,
    X2 = 5,
}

impl TryFrom<u8> for MouseBtn {
    type Error = ProtoError;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            1 => Ok(Self::Left),
            2 => Ok(Self::Right),
            3 => Ok(Self::Middle),
            4 => Ok(Self::X1),
            5 => Ok(Self::X2),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    MouseMoveAbs { x_norm: u16, y_norm: u16 },
    MouseMoveRel { dx: i16, dy: i16 },
    MouseButton { button: MouseBtn, down: bool },
    MouseWheel { dx: i16, dy: i16 },
    Key { scan_code: u16, extended: bool, down: bool },
    Ping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDatagram {
    pub seq: u64,
    pub client_ts_us: u64,
    pub event: InputEvent,
}

impl InputDatagram {
    /// Serialização compacta em <= 24 bytes (zero serde overhead no hot path).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&MAGIC_INPUT);
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.client_ts_us.to_be_bytes());
        match self.event {
            InputEvent::MouseMoveAbs { x_norm, y_norm } => {
                out.push(1);
                out.extend_from_slice(&x_norm.to_be_bytes());
                out.extend_from_slice(&y_norm.to_be_bytes());
            }
            InputEvent::MouseMoveRel { dx, dy } => {
                out.push(2);
                out.extend_from_slice(&dx.to_be_bytes());
                out.extend_from_slice(&dy.to_be_bytes());
            }
            InputEvent::MouseButton { button, down } => {
                out.push(3);
                out.push(button as u8);
                out.push(u8::from(down));
            }
            InputEvent::MouseWheel { dx, dy } => {
                out.push(4);
                out.extend_from_slice(&dx.to_be_bytes());
                out.extend_from_slice(&dy.to_be_bytes());
            }
            InputEvent::Key {
                scan_code,
                extended,
                down,
            } => {
                out.push(5);
                out.extend_from_slice(&scan_code.to_be_bytes());
                out.push(u8::from(extended));
                out.push(u8::from(down));
            }
            InputEvent::Ping => {
                out.push(6);
            }
        }
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        if buf.len() < 19 {
            return Err(ProtoError::Truncated {
                expected: 19,
                actual: buf.len(),
            });
        }
        if buf[0..2] != MAGIC_INPUT {
            return Err(ProtoError::InvalidMagic);
        }
        let seq = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        let client_ts_us = u64::from_be_bytes(buf[10..18].try_into().unwrap());
        let tag = buf[18];
        let rest = &buf[19..];
        let event = match tag {
            1 => {
                if rest.len() < 4 {
                    return Err(ProtoError::Truncated {
                        expected: 23,
                        actual: buf.len(),
                    });
                }
                InputEvent::MouseMoveAbs {
                    x_norm: u16::from_be_bytes(rest[0..2].try_into().unwrap()),
                    y_norm: u16::from_be_bytes(rest[2..4].try_into().unwrap()),
                }
            }
            2 => {
                if rest.len() < 4 {
                    return Err(ProtoError::Truncated {
                        expected: 23,
                        actual: buf.len(),
                    });
                }
                InputEvent::MouseMoveRel {
                    dx: i16::from_be_bytes(rest[0..2].try_into().unwrap()),
                    dy: i16::from_be_bytes(rest[2..4].try_into().unwrap()),
                }
            }
            3 => {
                if rest.len() < 2 {
                    return Err(ProtoError::Truncated {
                        expected: 21,
                        actual: buf.len(),
                    });
                }
                InputEvent::MouseButton {
                    button: MouseBtn::try_from(rest[0])?,
                    down: rest[1] != 0,
                }
            }
            4 => {
                if rest.len() < 4 {
                    return Err(ProtoError::Truncated {
                        expected: 23,
                        actual: buf.len(),
                    });
                }
                InputEvent::MouseWheel {
                    dx: i16::from_be_bytes(rest[0..2].try_into().unwrap()),
                    dy: i16::from_be_bytes(rest[2..4].try_into().unwrap()),
                }
            }
            5 => {
                if rest.len() < 4 {
                    return Err(ProtoError::Truncated {
                        expected: 23,
                        actual: buf.len(),
                    });
                }
                InputEvent::Key {
                    scan_code: u16::from_be_bytes(rest[0..2].try_into().unwrap()),
                    extended: rest[2] != 0,
                    down: rest[3] != 0,
                }
            }
            6 => InputEvent::Ping,
            other => return Err(ProtoError::InvalidTag(other)),
        };
        Ok(Self {
            seq,
            client_ts_us,
            event,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlOwnerState {
    RemoteActive,
    OwnerPriority { remaining_ms: u32 },
    ViewOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputAck {
    pub seq: u64,
    pub echo_client_ts_us: u64,
    pub host_inject_us: u32,
    pub control_state: ControlOwnerState,
}

impl InputAck {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(27);
        out.extend_from_slice(&MAGIC_ACK);
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.echo_client_ts_us.to_be_bytes());
        out.extend_from_slice(&self.host_inject_us.to_be_bytes());
        match self.control_state {
            ControlOwnerState::RemoteActive => {
                out.push(1);
                out.extend_from_slice(&0u32.to_be_bytes());
            }
            ControlOwnerState::OwnerPriority { remaining_ms } => {
                out.push(2);
                out.extend_from_slice(&remaining_ms.to_be_bytes());
            }
            ControlOwnerState::ViewOnly => {
                out.push(3);
                out.extend_from_slice(&0u32.to_be_bytes());
            }
        }
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        if buf.len() < 27 {
            return Err(ProtoError::Truncated {
                expected: 27,
                actual: buf.len(),
            });
        }
        if buf[0..2] != MAGIC_ACK {
            return Err(ProtoError::InvalidMagic);
        }
        let seq = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        let echo_client_ts_us = u64::from_be_bytes(buf[10..18].try_into().unwrap());
        let host_inject_us = u32::from_be_bytes(buf[18..22].try_into().unwrap());
        let rem = u32::from_be_bytes(buf[23..27].try_into().unwrap());
        let control_state = match buf[22] {
            1 => ControlOwnerState::RemoteActive,
            2 => ControlOwnerState::OwnerPriority { remaining_ms: rem },
            3 => ControlOwnerState::ViewOnly,
            other => return Err(ProtoError::InvalidTag(other)),
        };
        Ok(Self {
            seq,
            echo_client_ts_us,
            host_inject_us,
            control_state,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDescriptor {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub is_primary: bool,
    pub refresh_hz: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessLevel {
    ViewOnly,
    ViewAndControl,
    FullAccess,
}

impl AccessLevel {
    pub fn to_permissions(self) -> PermissionSet {
        match self {
            Self::ViewOnly => PermissionSet {
                view: true,
                control_input: false,
                audio: false,
                mic: false,
                file_transfer: false,
                clipboard: false,
                power_actions: false,
                lock_host_input: false,
            },
            Self::ViewAndControl => PermissionSet {
                view: true,
                control_input: true,
                audio: false,
                mic: false,
                file_transfer: false,
                clipboard: true,
                power_actions: false,
                lock_host_input: false,
            },
            Self::FullAccess => PermissionSet {
                view: true,
                control_input: true,
                audio: true,
                mic: false,
                file_transfer: true,
                clipboard: true,
                power_actions: true,
                lock_host_input: false,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDatagram {
    pub seq: u64,
    pub sample_rate: u32,
    pub channels: u8,
    pub from_mic: bool,
    pub payload: Vec<u8>,
}

impl AudioDatagram {
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        if self.payload.len() > MAX_DATAGRAM_PAYLOAD.saturating_sub(18) {
            return Err(ProtoError::InvalidLength(self.payload.len()));
        }
        let mut out = Vec::with_capacity(18 + self.payload.len());
        out.extend_from_slice(&MAGIC_AUDIO);
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.sample_rate.to_be_bytes());
        out.push(self.channels);
        out.push(u8::from(self.from_mic));
        out.extend_from_slice(&(self.payload.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        if buf.len() < 18 {
            return Err(ProtoError::Truncated {
                expected: 18,
                actual: buf.len(),
            });
        }
        if buf[0..2] != MAGIC_AUDIO {
            return Err(ProtoError::InvalidMagic);
        }
        let seq = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        let sample_rate = u32::from_be_bytes(buf[10..14].try_into().unwrap());
        let channels = buf[14];
        let from_mic = buf[15] != 0;
        let len = u16::from_be_bytes(buf[16..18].try_into().unwrap()) as usize;
        if buf.len() < 18 + len {
            return Err(ProtoError::Truncated {
                expected: 18 + len,
                actual: buf.len(),
            });
        }
        Ok(Self {
            seq,
            sample_rate,
            channels,
            from_mic,
            payload: buf[18..18 + len].to_vec(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSet {
    pub view: bool,
    pub control_input: bool,
    pub audio: bool,
    pub mic: bool,
    pub file_transfer: bool,
    pub clipboard: bool,
    pub power_actions: bool,
    pub lock_host_input: bool,
}

impl Default for PermissionSet {
    fn default() -> Self {
        Self {
            view: true,
            control_input: true,
            audio: false,
            mic: false,
            file_transfer: false,
            clipboard: false,
            power_actions: false,
            lock_host_input: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello {
        protocol_version: u16,
        device_name: String,
        fingerprint: String,
    },
    AuthChallenge {
        nonce: [u8; 16],
    },
    AuthResponse {
        access_code: Option<String>,
        accepted: bool,
        reason: Option<String>,
    },
    SessionRequest {
        device_name: String,
        fingerprint: String,
        requested_level: AccessLevel,
        access_code: Option<String>,
        unattended_password: Option<String>,
    },
    SessionDecision {
        approved: bool,
        granted_permissions: PermissionSet,
        reason: Option<String>,
    },
    MonitorList(Vec<MonitorDescriptor>),
    SelectMonitor {
        monitor_id: u32,
    },
    QualityUpdate {
        preset: QualityPreset,
        fps: FpsTarget,
        priority: PriorityMode,
    },
    PermissionUpdate(PermissionSet),
    OwnerStateChanged(ControlOwnerState),
    RequestKeyframe,
    Disconnect {
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_chunk_round_trip() {
        let payload = vec![0xAA; 512];
        let raw = encode_video_chunk(
            42,
            1_234_567,
            1920,
            1080,
            VideoCodec::KazeTileLz4,
            true,
            0,
            3,
            &payload,
        )
        .unwrap();
        assert!(raw.len() <= MAX_DATAGRAM_PAYLOAD);
        let (hdr, data) = FramePacketHeader::decode(&raw).unwrap();
        assert_eq!(hdr.frame_id, 42);
        assert_eq!(hdr.capture_ts_us, 1_234_567);
        assert_eq!(hdr.width, 1920);
        assert_eq!(hdr.height, 1080);
        assert_eq!(hdr.codec, VideoCodec::KazeTileLz4);
        assert!(hdr.keyframe);
        assert_eq!(hdr.chunk_idx, 0);
        assert_eq!(hdr.chunk_count, 3);
        assert_eq!(data, payload.as_slice());
    }

    #[test]
    fn input_datagram_round_trip_all_variants() {
        let events = [
            InputEvent::MouseMoveAbs {
                x_norm: 32768,
                y_norm: 16384,
            },
            InputEvent::MouseMoveRel { dx: -12, dy: 45 },
            InputEvent::MouseButton {
                button: MouseBtn::Right,
                down: true,
            },
            InputEvent::MouseWheel { dx: 0, dy: -120 },
            InputEvent::Key {
                scan_code: 0x1E,
                extended: true,
                down: false,
            },
            InputEvent::Ping,
        ];
        for (i, ev) in events.into_iter().enumerate() {
            let pkt = InputDatagram {
                seq: i as u64 + 1,
                client_ts_us: 99_999,
                event: ev,
            };
            let bytes = pkt.encode();
            assert!(bytes.len() <= 24);
            let decoded = InputDatagram::decode(&bytes).unwrap();
            assert_eq!(decoded, pkt);
        }
    }

    #[test]
    fn input_ack_round_trip() {
        let ack = InputAck {
            seq: 77,
            echo_client_ts_us: 555_123,
            host_inject_us: 140,
            control_state: ControlOwnerState::OwnerPriority { remaining_ms: 1850 },
        };
        let bytes = ack.encode();
        let decoded = InputAck::decode(&bytes).unwrap();
        assert_eq!(decoded, ack);
    }

    #[test]
    fn audio_datagram_and_access_levels() {
        let pkt = AudioDatagram {
            seq: 11,
            sample_rate: 48_000,
            channels: 2,
            from_mic: true,
            payload: vec![1, 2, 3, 4, 5],
        };
        let raw = pkt.encode().unwrap();
        let dec = AudioDatagram::decode(&raw).unwrap();
        assert_eq!(dec, pkt);
        assert!(!AccessLevel::ViewOnly.to_permissions().control_input);
        assert!(AccessLevel::ViewAndControl.to_permissions().control_input);
        assert!(AccessLevel::FullAccess.to_permissions().file_transfer);
    }
}
