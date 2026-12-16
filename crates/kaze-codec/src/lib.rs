//! Codecs de vídeo de baixa latência do Kaze Link:
//! - Probe/suporte a Hardware Encoder H.264 via Windows Media Foundation (AMF/NVENC/QSV)
//! - Codec `KazeTileLz4`: delta-tile 64x64 4:4:4 com hash rápido e compressão LZ4 (< 2 ms)
//! - `HybridVideoEncoder` / `HybridVideoDecoder`: H.264 HW como padrão para internet/carga pesada + KazeTileLz4 para LAN/refinamento
//! - Redimensionamento rápido BGRA para presets 4K/2K/1080p/720p

pub mod d3d11_nv12;
pub mod h264_mf;

use h264_mf::{MfH264Decoder, MfH264Encoder};
use kaze_capture::CapturedFrame;
use kaze_proto::{FpsTarget, PriorityMode, QualityPreset, VideoCodec};
use std::time::{Duration, Instant};
use thiserror::Error;
use windows::Win32::Media::MediaFoundation::{
    MFStartup, MFTEnumEx, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_REGISTER_TYPE_INFO, MFVideoFormat_H264, MFVideoFormat_NV12, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

const TILE_SIZE: u32 = 64;

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("frame inválido: {0}")]
    InvalidFrame(String),
    #[error("falha na descompressão LZ4: {0}")]
    Lz4(String),
    #[error("dimensões incompatíveis: {0}x{1}")]
    InvalidDimensions(u32, u32),
}

#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub frame_id: u64,
    pub capture_ts_us: u64,
    pub width: u32,
    pub height: u32,
    pub codec: VideoCodec,
    pub keyframe: bool,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct HardwareEncoderCapabilities {
    pub h264_hw_available: bool,
    pub adapter_encoders: Vec<String>,
}

/// Consulta via Windows Media Foundation (MFTEnumEx) se há encoders H.264 por hardware
/// disponíveis nesta máquina (AMD AMF, NVIDIA NVENC, Intel QuickSync).
pub fn probe_hardware_encoders() -> HardwareEncoderCapabilities {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, 0).is_err() {
            return HardwareEncoderCapabilities {
                h264_hw_available: false,
                adapter_encoders: Vec::new(),
            };
        }

        let input_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: windows::Win32::Media::MediaFoundation::MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: windows::Win32::Media::MediaFoundation::MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };

        let mut activates_ptr = std::ptr::null_mut();
        let mut count = 0u32;
        let res = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE,
            Some(&input_info),
            Some(&output_info),
            &mut activates_ptr,
            &mut count,
        );

        let mut names = Vec::new();
        if res.is_ok() && !activates_ptr.is_null() && count > 0 {
            let slice = std::slice::from_raw_parts(activates_ptr, count as usize);
            for act in slice {
                if let Some(a) = act {
                    // Obtém nome amigável quando disponível.
                    let mut buf = [0u16; 128];
                    let mut len = 0u32;
                    if a.GetString(
                        &windows::Win32::Media::MediaFoundation::MFT_FRIENDLY_NAME_Attribute,
                        &mut buf,
                        Some(&mut len),
                    )
                    .is_ok()
                    {
                        let n = (len as usize).min(buf.len());
                        names.push(String::from_utf16_lossy(&buf[..n]));
                    } else {
                        names.push("HW H.264 MFT".to_string());
                    }
                }
            }
            CoTaskMemFree(Some(activates_ptr as *const _));
        }

        HardwareEncoderCapabilities {
            h264_hw_available: !names.is_empty(),
            adapter_encoders: names,
        }
    }
}

/// Redimensiona imagem BGRA preservando proporção usando filtro bilinear 2x2 rápido
/// (sem borrar ou serrilhar texto, garantindo dimensões pares exigidas pelo NV12/H.264).
pub fn resize_bgra_if_needed(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    max_height: Option<u32>,
) -> (Vec<u8>, u32, u32) {
    let Some(target_h) = max_height else {
        return (src.to_vec(), src_w, src_h);
    };
    if src_h <= target_h || src_w == 0 || src_h == 0 {
        return (src.to_vec(), src_w, src_h);
    }
    let dst_h = (target_h & !1).max(2);
    let dst_w = ((((src_w as u64 * dst_h as u64) / src_h as u64) as u32) & !1).max(2);
    let mut dst = vec![0u8; (dst_w * dst_h * 4) as usize];

    let max_sx = (src_w - 1) as usize;
    let max_sy = (src_h - 1) as usize;
    let src_stride = (src_w * 4) as usize;

    // Coordenadas em ponto fixo 16.16 para interpolação bilinear rápida sem float no loop interno
    let scale_x = (((src_w as u64) << 16) / dst_w as u64) as usize;
    let scale_y = (((src_h as u64) << 16) / dst_h as u64) as usize;

    for dy in 0..dst_h as usize {
        let fy = dy * scale_y;
        let sy0 = (fy >> 16).min(max_sy);
        let sy1 = (sy0 + 1).min(max_sy);
        let wy1 = (fy & 0xFFFF) >> 8; // 0..255
        let wy0 = 256 - wy1;

        let row0 = sy0 * src_stride;
        let row1 = sy1 * src_stride;
        let dst_row = dy * (dst_w as usize) * 4;

        for dx in 0..dst_w as usize {
            let fx = dx * scale_x;
            let sx0 = (fx >> 16).min(max_sx);
            let sx1 = (sx0 + 1).min(max_sx);
            let wx1 = (fx & 0xFFFF) >> 8; // 0..255
            let wx0 = 256 - wx1;

            let w00 = wx0 * wy0;
            let w01 = wx1 * wy0;
            let w10 = wx0 * wy1;
            let w11 = wx1 * wy1;

            let i00 = row0 + sx0 * 4;
            let i01 = row0 + sx1 * 4;
            let i10 = row1 + sx0 * 4;
            let i11 = row1 + sx1 * 4;
            let di = dst_row + dx * 4;

            dst[di] = ((src[i00] as usize * w00
                + src[i01] as usize * w01
                + src[i10] as usize * w10
                + src[i11] as usize * w11
                + 32768)
                >> 16) as u8;
            dst[di + 1] = ((src[i00 + 1] as usize * w00
                + src[i01 + 1] as usize * w01
                + src[i10 + 1] as usize * w10
                + src[i11 + 1] as usize * w11
                + 32768)
                >> 16) as u8;
            dst[di + 2] = ((src[i00 + 2] as usize * w00
                + src[i01 + 2] as usize * w01
                + src[i10 + 2] as usize * w10
                + src[i11 + 2] as usize * w11
                + 32768)
                >> 16) as u8;
            dst[di + 3] = 255;
        }
    }
    (dst, dst_w, dst_h)
}

/// Telemetria coletada a cada 250 ms para controle de qualidade adaptativa (ABR).
#[derive(Debug, Clone, Copy)]
pub struct NetworkTelemetry {
    pub rtt_ms: f64,
    pub loss_ratio: f32,
    pub encode_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveTarget {
    pub max_height: Option<u32>,
    pub target_fps: u16,
    pub quant_step: u8,
}

/// Controlador de qualidade adaptativa (ABR) respeitando Fluidez vs Nitidez.
pub struct AdaptiveController {
    preset: QualityPreset,
    fps_target: FpsTarget,
    priority: PriorityMode,
    tier: u8, // 0 = máximo configurado, 1..4 = degradação progressiva
    good_streak: u8,
}

impl AdaptiveController {
    pub fn new(preset: QualityPreset, fps_target: FpsTarget, priority: PriorityMode) -> Self {
        Self {
            preset,
            fps_target,
            priority,
            tier: 0,
            good_streak: 0,
        }
    }

    pub fn update_preferences(
        &mut self,
        preset: QualityPreset,
        fps_target: FpsTarget,
        priority: PriorityMode,
    ) {
        self.preset = preset;
        self.fps_target = fps_target;
        self.priority = priority;
        self.tier = 0;
        self.good_streak = 0;
    }

    pub fn step(&mut self, tel: NetworkTelemetry) -> AdaptiveTarget {
        // RTT alto fixo de internet/relay (~100-350 ms) sem perda de pacotes NÃO é congestionamento!
        let congested = tel.loss_ratio > 0.03 || tel.rtt_ms > 450.0 || tel.encode_ms > 22.0;
        let healthy = tel.loss_ratio < 0.005 && tel.rtt_ms < 360.0 && tel.encode_ms < 14.0;

        if congested {
            self.good_streak = 0;
            self.tier = (self.tier + 1).min(4);
        } else if healthy && self.tier > 0 {
            self.good_streak = self.good_streak.saturating_add(1);
            if self.good_streak >= 4 {
                self.tier -= 1;
                self.good_streak = 0;
            }
        } else {
            self.good_streak = 0;
        }

        let base_fps = self.fps_target.as_hz();

        match self.priority {
            // Fluidez: mantém resolução nativa (ou preset escolhido) e reduz FPS/quantização suavemente.
            // NUNCA encolhe para 540p ou 720p por conta própria!
            PriorityMode::Fluidity => {
                let (quant, fps) = match self.tier {
                    0 => (0, base_fps),
                    1 => (0, base_fps.min(45)),
                    2 => (1, base_fps.min(30)),
                    3 => (1, base_fps.min(24)),
                    _ => (2, base_fps.min(15)),
                };
                AdaptiveTarget {
                    max_height: self.preset.target_height(),
                    target_fps: fps,
                    quant_step: quant,
                }
            }
            // Nitidez / Texto-Painel (equivalente a degradationPreference = "maintain-resolution"):
            // SEMPRE preserva a resolução física nativa (ou preset do usuário) e reduz FPS primeiro.
            PriorityMode::Sharpness => {
                let (quant, fps) = match self.tier {
                    0 => (0, base_fps),
                    1 => (0, base_fps.min(24)),
                    2 => (0, base_fps.min(15)),
                    3 => (0, base_fps.min(10)),
                    _ => (1, base_fps.min(6)),
                };
                AdaptiveTarget {
                    max_height: self.preset.target_height(),
                    target_fps: fps,
                    quant_step: quant,
                }
            }
        }
    }
}

/// Encoder delta-tile 64x64 4:4:4 com hash FNV-1a rápido, quantização opcional e LZ4.
/// Em telas de código/trabalho, transmite apenas blocos alterados (~5-40 KB/frame) em < 2 ms.
pub struct KazeTileLz4Encoder {
    width: u32,
    height: u32,
    prev_hashes: Vec<u64>,
    force_keyframe: bool,
    raw_scratch: Vec<u8>,
    last_quantized_at: Option<Instant>,
    last_frame: Option<CapturedFrame>,
    pending_idle_sharpen: bool,
}

impl Default for KazeTileLz4Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl KazeTileLz4Encoder {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            prev_hashes: Vec::new(),
            force_keyframe: true,
            raw_scratch: Vec::with_capacity(256 * 1024),
            last_quantized_at: None,
            last_frame: None,
            pending_idle_sharpen: false,
        }
    }

    pub fn request_keyframe(&mut self) {
        self.force_keyframe = true;
    }

    pub fn encode(
        &mut self,
        frame: &CapturedFrame,
        max_height: Option<u32>,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        self.encode_with_quant(frame, max_height, 0)
    }

    pub fn encode_with_quant(
        &mut self,
        frame: &CapturedFrame,
        max_height: Option<u32>,
        quant_step: u8,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        let (resized_buf, w, h) = if let Some(mh) = max_height {
            if frame.height > mh {
                let (buf, nw, nh) = resize_bgra_if_needed(&frame.bgra, frame.width, frame.height, Some(mh));
                (Some(buf), nw, nh)
            } else {
                (None, frame.width, frame.height)
            }
        } else {
            (None, frame.width, frame.height)
        };

        let pixels = resized_buf.as_deref().unwrap_or(&frame.bgra);
        let expected = (w as usize) * (h as usize) * 4;
        if pixels.len() < expected || w == 0 || h == 0 {
            return Err(CodecError::InvalidDimensions(w, h));
        }

        let tiles_x = w.div_ceil(TILE_SIZE);
        let tiles_y = h.div_ceil(TILE_SIZE);
        let total_tiles = (tiles_x * tiles_y) as usize;

        let is_keyframe = self.force_keyframe || self.width != w || self.height != h || self.prev_hashes.len() != total_tiles;
        if is_keyframe {
            self.width = w;
            self.height = h;
            self.prev_hashes.resize(total_tiles, 0);
            self.force_keyframe = false;
        }

        let mask = match quant_step {
            0 => 0xFFu8,
            1 => 0xFEu8,
            2 => 0xFCu8,
            _ => 0xF8u8,
        };

        self.raw_scratch.clear();
        self.raw_scratch.push(u8::from(is_keyframe));
        self.raw_scratch.extend_from_slice(&0u16.to_be_bytes()); // placeholder tile_count

        let mut changed_count = 0u16;
        let stride = (w * 4) as usize;

        for ty in 0..tiles_y {
            let y0 = ty * TILE_SIZE;
            let th = TILE_SIZE.min(h - y0);
            for tx in 0..tiles_x {
                let x0 = tx * TILE_SIZE;
                let tw = TILE_SIZE.min(w - x0);
                let tile_idx = (ty * tiles_x + tx) as usize;

                let hash = hash_tile_bgra(pixels, stride, x0, y0, tw, th, mask);
                if !is_keyframe && self.prev_hashes[tile_idx] == hash {
                    continue;
                }
                self.prev_hashes[tile_idx] = hash;
                changed_count = changed_count.saturating_add(1);

                self.raw_scratch.extend_from_slice(&(tx as u16).to_be_bytes());
                self.raw_scratch.extend_from_slice(&(ty as u16).to_be_bytes());
                self.raw_scratch.extend_from_slice(&(tw as u16).to_be_bytes());
                self.raw_scratch.extend_from_slice(&(th as u16).to_be_bytes());

                let row_bytes = (tw * 4) as usize;
                for row in 0..th {
                    let start = ((y0 + row) as usize) * stride + (x0 * 4) as usize;
                    if mask == 0xFF {
                        self.raw_scratch.extend_from_slice(&pixels[start..start + row_bytes]);
                    } else {
                        for &b in &pixels[start..start + row_bytes] {
                            self.raw_scratch.push(b & mask);
                        }
                    }
                }
            }
        }

        if changed_count == 0 {
            return Ok(None);
        }

        if quant_step > 0 {
            self.last_quantized_at = Some(Instant::now());
            self.pending_idle_sharpen = true;
            self.last_frame = Some(frame.clone());
        } else {
            self.pending_idle_sharpen = false;
            self.last_frame = None;
        }

        self.raw_scratch[1..3].copy_from_slice(&changed_count.to_be_bytes());
        let payload = lz4_flex::compress_prepend_size(&self.raw_scratch);

        Ok(Some(EncodedFrame {
            frame_id: frame.frame_id,
            capture_ts_us: frame.capture_ts_us,
            width: w,
            height: h,
            codec: VideoCodec::KazeTileLz4,
            keyframe: is_keyframe,
            payload,
        }))
    }

    /// Refinamento 4:4:4 sob demanda: após > `idle_threshold` com a tela parada depois de
    /// frames quantizados, reenvia o último frame com qualidade 100% lossless (`quant_step = 0`).
    pub fn maybe_idle_sharpen(
        &mut self,
        max_height: Option<u32>,
        idle_threshold: Duration,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        if !self.pending_idle_sharpen {
            return Ok(None);
        }
        let Some(ts) = self.last_quantized_at else {
            return Ok(None);
        };
        if ts.elapsed() < idle_threshold {
            return Ok(None);
        }
        let Some(mut frame) = self.last_frame.take() else {
            self.pending_idle_sharpen = false;
            return Ok(None);
        };
        frame.frame_id = frame.frame_id.saturating_add(1);
        self.pending_idle_sharpen = false;
        self.encode_with_quant(&frame, max_height, 0)
    }
}

pub struct KazeTileLz4Decoder {
    width: u32,
    height: u32,
    framebuffer_bgra: Vec<u8>,
}

impl Default for KazeTileLz4Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl KazeTileLz4Decoder {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            framebuffer_bgra: Vec::new(),
        }
    }

    /// Semeia o framebuffer base (ex.: frame H.264 4:2:0) para que tiles parciais 4:4:4
    /// componham diretamente sobre a imagem sem gerar buracos pretos.
    pub fn seed_base_bgra(&mut self, width: u32, height: u32, bgra: &[u8]) {
        let expected = (width as usize) * (height as usize) * 4;
        if bgra.len() >= expected {
            self.width = width;
            self.height = height;
            self.framebuffer_bgra.resize(expected, 0);
            self.framebuffer_bgra.copy_from_slice(&bgra[..expected]);
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn framebuffer(&self) -> &[u8] {
        &self.framebuffer_bgra
    }

    pub fn decode(&mut self, width: u32, height: u32, payload: &[u8]) -> Result<&[u8], CodecError> {
        if width == 0 || height == 0 {
            return Err(CodecError::InvalidDimensions(width, height));
        }
        let raw = lz4_flex::decompress_size_prepended(payload)
            .map_err(|e| CodecError::Lz4(e.to_string()))?;
        if raw.len() < 3 {
            return Err(CodecError::InvalidFrame("cabeçalho delta-tile curto".into()));
        }
        let _is_keyframe = raw[0] != 0;
        let tile_count = u16::from_be_bytes([raw[1], raw[2]]) as usize;

        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.framebuffer_bgra.resize((width * height * 4) as usize, 0);
        }

        let stride = (width * 4) as usize;
        let mut cursor = 3usize;
        for _ in 0..tile_count {
            if cursor + 8 > raw.len() {
                return Err(CodecError::InvalidFrame("tile truncado".into()));
            }
            let tx = u16::from_be_bytes([raw[cursor], raw[cursor + 1]]) as u32;
            let ty = u16::from_be_bytes([raw[cursor + 2], raw[cursor + 3]]) as u32;
            let tw = u16::from_be_bytes([raw[cursor + 4], raw[cursor + 5]]) as u32;
            let th = u16::from_be_bytes([raw[cursor + 6], raw[cursor + 7]]) as u32;
            cursor += 8;

            let x0 = tx * TILE_SIZE;
            let y0 = ty * TILE_SIZE;
            let row_bytes = (tw * 4) as usize;
            let tile_bytes = row_bytes * th as usize;
            if cursor + tile_bytes > raw.len() || x0 + tw > width || y0 + th > height {
                return Err(CodecError::InvalidFrame("tile fora dos limites".into()));
            }

            for row in 0..th {
                let dst_start = ((y0 + row) as usize) * stride + (x0 * 4) as usize;
                let src_start = cursor + (row as usize) * row_bytes;
                self.framebuffer_bgra[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&raw[src_start..src_start + row_bytes]);
            }
            cursor += tile_bytes;
        }

        Ok(&self.framebuffer_bgra)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecPreference {
    /// Usa H.264 Hardware por padrão (ideal para internet/vídeo/carga pesada), com fallback para KazeTileLz4.
    Auto,
    H264,
    TileLz4,
}

/// Encoder híbrido: usa `MfH264Encoder` (AMD AMF / NVENC / QSV) por padrão para internet/streaming
/// contínuo, e `KazeTileLz4Encoder` para modo LAN 4:4:4 ou fallback garantido.
pub struct HybridVideoEncoder {
    pref: CodecPreference,
    h264: Option<MfH264Encoder>,
    last_h264_err: Option<String>,
    tile: KazeTileLz4Encoder,
    last_dims: (u32, u32),
    last_fps: u32,
    bitrate_bps: u32,
    force_kf: bool,
    frames_since_kf: u32,
}

impl HybridVideoEncoder {
    pub fn new(pref: CodecPreference, bitrate_bps: u32) -> Self {
        Self {
            pref,
            h264: None,
            last_h264_err: None,
            tile: KazeTileLz4Encoder::new(),
            last_dims: (0, 0),
            last_fps: 60,
            bitrate_bps,
            force_kf: true,
            frames_since_kf: 0,
        }
    }

    pub fn active_backend_name(&self) -> String {
        if let Some(ref h) = self.h264 {
            format!(
                "{} ({})",
                h.encoder_name(),
                if h.is_hardware() { "HW" } else { "SW-MFT" }
            )
        } else if let Some(ref err) = self.last_h264_err {
            format!("KazeTileLz4 4:4:4 (fallback: {err})")
        } else {
            "KazeTileLz4 4:4:4".to_string()
        }
    }

    pub fn is_h264_hardware(&self) -> bool {
        self.h264.as_ref().is_some_and(|h| h.is_hardware())
    }

    pub fn request_keyframe(&mut self) {
        self.force_kf = true;
        self.tile.request_keyframe();
    }

    pub fn set_bitrate_bps(&mut self, bps: u32) {
        self.bitrate_bps = bps;
        if let Some(ref mut h) = self.h264 {
            h.set_bitrate_bps(bps);
        }
    }

    pub fn encode_frame(
        &mut self,
        frame: &CapturedFrame,
        max_height: Option<u32>,
        fps: u32,
        quant_step: u8,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        if self.pref == CodecPreference::TileLz4 {
            return self.tile.encode_with_quant(frame, max_height, quant_step);
        }

        let (resized, w, h) = if let Some(mh) = max_height {
            if frame.height > mh {
                let (buf, nw, nh) = resize_bgra_if_needed(&frame.bgra, frame.width, frame.height, Some(mh));
                (Some(buf), nw, nh)
            } else {
                (None, frame.width, frame.height)
            }
        } else {
            (None, frame.width, frame.height)
        };
        let w = (w & !1).max(2);
        let h = (h & !1).max(2);

        if self.h264.is_none() || self.last_dims != (w, h) || self.last_fps != fps.max(1) {
            self.last_dims = (w, h);
            self.last_fps = fps.max(1);
            match MfH264Encoder::new(w, h, self.last_fps, self.bitrate_bps) {
                Ok(enc) => {
                    self.h264 = Some(enc);
                    self.last_h264_err = None;
                }
                Err(e) => {
                    self.h264 = None;
                    self.last_h264_err = Some(e.to_string());
                }
            }
            self.force_kf = true;
            self.frames_since_kf = 0;
        }

        if let Some(ref mut enc) = self.h264 {
            let pixels = resized.as_deref().unwrap_or(&frame.bgra);
            let kf_interval = self.last_fps.saturating_mul(2).max(30);
            let kf = self.force_kf || self.frames_since_kf >= kf_interval;
            self.force_kf = false;
            match enc.encode_bgra(pixels, kf) {
                Ok(Some((payload, is_kf))) => {
                    if is_kf {
                        self.frames_since_kf = 0;
                    } else {
                        self.frames_since_kf = self.frames_since_kf.saturating_add(1);
                    }
                    return Ok(Some(EncodedFrame {
                        frame_id: frame.frame_id,
                        capture_ts_us: frame.capture_ts_us,
                        width: w,
                        height: h,
                        codec: VideoCodec::H264,
                        keyframe: is_kf,
                        payload,
                    }));
                }
                Ok(None) => return Ok(None),
                Err(e) => {
                    self.h264 = None;
                    self.last_h264_err = Some(e.to_string());
                }
            }
        }

        self.tile.encode_with_quant(frame, max_height, quant_step)
    }

    /// Emite camada de refinamento progressivo 4:4:4 sem perda (`KazeTileLz4`, `quant_step = 0`)
    /// quando a tela fica estática (~150-300 ms), eliminando o borrão 4:2:0 do H.264 em textos coloridos.
    pub fn emit_static_refinement_444(
        &mut self,
        frame: &CapturedFrame,
        max_height: Option<u32>,
    ) -> Result<Option<EncodedFrame>, CodecError> {
        self.tile.encode_with_quant(frame, max_height, 0)
    }
}

/// Decoder híbrido: aceita tanto `VideoCodec::H264` quanto `VideoCodec::KazeTileLz4`.
pub struct HybridVideoDecoder {
    h264: Option<MfH264Decoder>,
    tile: KazeTileLz4Decoder,
    last_dims: (u32, u32),
    out_bgra: Vec<u8>,
}

impl Default for HybridVideoDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl HybridVideoDecoder {
    pub fn new() -> Self {
        Self {
            h264: None,
            tile: KazeTileLz4Decoder::new(),
            last_dims: (0, 0),
            out_bgra: Vec::new(),
        }
    }

    pub fn decode(
        &mut self,
        codec: VideoCodec,
        width: u32,
        height: u32,
        payload: &[u8],
    ) -> Result<Option<&[u8]>, CodecError> {
        match codec {
            VideoCodec::KazeTileLz4 => {
                let px = self.tile.decode(width, height, payload)?;
                self.out_bgra.resize(px.len(), 0);
                self.out_bgra.copy_from_slice(px);
                Ok(Some(&self.out_bgra))
            }
            VideoCodec::H264 | VideoCodec::Hevc => {
                if self.h264.is_none() || self.last_dims != (width, height) {
                    self.last_dims = (width, height);
                    self.h264 = MfH264Decoder::new(width, height).ok();
                }
                let Some(ref mut dec) = self.h264 else {
                    return Err(CodecError::InvalidFrame("decoder H.264 indisponível".into()));
                };
                match dec.decode_to_bgra(width, height, payload) {
                    Ok(Some(px)) => {
                        self.out_bgra.resize(px.len(), 0);
                        self.out_bgra.copy_from_slice(px);
                        // Mantém base sincronizada para refinamento progressivo 4:4:4 por cima do H.264
                        self.tile.seed_base_bgra(width, height, &self.out_bgra);
                        Ok(Some(&self.out_bgra))
                    }
                    Ok(None) => Ok(None),
                    Err(e) => Err(CodecError::InvalidFrame(e.to_string())),
                }
            }
        }
    }
}

/// Calcula SSIM médio (blocos 8x8 em luminância BT.709 + canais RGB) e PSNR (dB) entre dois quadros BGRA.
/// Usado pela prova objetiva de nitidez (Seção 2.5): meta SSIM >= 0.95 em tela estática após refinamento 4:4:4.
pub fn compute_ssim_psnr_bgra(a: &[u8], b: &[u8], width: u32, height: u32) -> (f64, f64) {
    let w = width as usize;
    let h = height as usize;
    let expected = w * h * 4;
    if a.len() < expected || b.len() < expected || w < 8 || h < 8 {
        return (0.0, 0.0);
    }

    // 1) PSNR sobre R, G, B
    let mut mse_sum = 0.0f64;
    let mut rgb_count = 0u64;
    for i in (0..expected).step_by(4) {
        let db = a[i] as f64 - b[i] as f64;
        let dg = a[i + 1] as f64 - b[i + 1] as f64;
        let dr = a[i + 2] as f64 - b[i + 2] as f64;
        mse_sum += db * db + dg * dg + dr * dr;
        rgb_count += 3;
    }
    let mse = mse_sum / (rgb_count as f64).max(1.0);
    let psnr = if mse <= 1e-12 {
        99.99
    } else {
        10.0 * ((255.0 * 255.0) / mse).log10()
    };

    // 2) SSIM (Wang et al. 2004, C1=(0.01*255)^2, C2=(0.03*255)^2) médio em janelas 8x8 por canal RGB
    let c1 = (0.01 * 255.0_f64).powi(2);
    let c2 = (0.03 * 255.0_f64).powi(2);
    let mut ssim_total = 0.0f64;
    let mut blocks = 0u64;

    for by in (0..=h - 8).step_by(8) {
        for bx in (0..=w - 8).step_by(8) {
            for ch in 0..3usize {
                let mut sum_x = 0.0f64;
                let mut sum_y = 0.0f64;
                for dy in 0..8 {
                    let row = (by + dy) * w * 4;
                    for dx in 0..8 {
                        let idx = row + (bx + dx) * 4 + ch;
                        sum_x += a[idx] as f64;
                        sum_y += b[idx] as f64;
                    }
                }
                let n = 64.0;
                let mu_x = sum_x / n;
                let mu_y = sum_y / n;

                let mut var_x = 0.0f64;
                let mut var_y = 0.0f64;
                let mut cov_xy = 0.0f64;
                for dy in 0..8 {
                    let row = (by + dy) * w * 4;
                    for dx in 0..8 {
                        let idx = row + (bx + dx) * 4 + ch;
                        let dxv = a[idx] as f64 - mu_x;
                        let dyv = b[idx] as f64 - mu_y;
                        var_x += dxv * dxv;
                        var_y += dyv * dyv;
                        cov_xy += dxv * dyv;
                    }
                }
                var_x /= n - 1.0;
                var_y /= n - 1.0;
                cov_xy /= n - 1.0;

                let num = (2.0 * mu_x * mu_y + c1) * (2.0 * cov_xy + c2);
                let den = (mu_x * mu_x + mu_y * mu_y + c1) * (var_x + var_y + c2);
                ssim_total += num / den;
                blocks += 1;
            }
        }
    }

    let ssim = ssim_total / (blocks as f64).max(1.0);
    (ssim, psnr)
}

#[inline]
fn hash_tile_bgra(pixels: &[u8], stride: usize, x0: u32, y0: u32, tw: u32, th: u32, mask: u8) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let row_bytes = (tw * 4) as usize;
    let mask_u64 = u64::from_ne_bytes([mask; 8]);
    for row in 0..th {
        let start = ((y0 + row) as usize) * stride + (x0 * 4) as usize;
        let row_slice = &pixels[start..start + row_bytes];
        for chunk in row_slice.chunks_exact(8) {
            let word = u64::from_ne_bytes(chunk.try_into().unwrap()) & mask_u64;
            h ^= word;
            h = h.wrapping_mul(0x100000001b3);
        }
        let rem = row_slice.chunks_exact(8).remainder();
        for &b in rem {
            h ^= (b & mask) as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaze_capture::{CaptureOutcome, ScreenCapturer, SyntheticCapturer};
    use std::time::Duration;

    #[test]
    fn tile_lz4_round_trip_and_delta_efficiency() {
        let mut cap = SyntheticCapturer::new(1280, 720);
        let CaptureOutcome::Frame(f1) = cap.capture_next(Duration::from_millis(10)).unwrap() else {
            panic!("frame 1");
        };
        let CaptureOutcome::Frame(f2) = cap.capture_next(Duration::from_millis(10)).unwrap() else {
            panic!("frame 2");
        };

        let mut enc = KazeTileLz4Encoder::new();
        let mut dec = KazeTileLz4Decoder::new();

        let e1 = enc.encode(&f1, None).unwrap().unwrap();
        assert!(e1.keyframe);
        let d1 = dec.decode(e1.width, e1.height, &e1.payload).unwrap();
        assert_eq!(d1, f1.bgra.as_slice());

        // Segundo frame muda apenas 1 caixa de 64x64 -> payload delta deve ser minúsculo
        let e2 = enc.encode(&f2, None).unwrap().unwrap();
        assert!(!e2.keyframe);
        assert!(e2.payload.len() < 8192, "delta payload inesperado: {} B", e2.payload.len());
        let d2 = dec.decode(e2.width, e2.height, &e2.payload).unwrap();
        assert_eq!(d2, f2.bgra.as_slice());

        // Mesmo frame repetido deve retornar None (0 bytes enviados)
        let e3 = enc.encode(&f2, None).unwrap();
        assert!(e3.is_none());
    }

    #[test]
    fn downscale_1080p_to_720p() {
        let cap = SyntheticCapturer::new(1920, 1080);
        let mut c = cap;
        let CaptureOutcome::Frame(f) = c.capture_next(Duration::from_millis(10)).unwrap() else {
            panic!();
        };
        let (buf, w, h) = resize_bgra_if_needed(&f.bgra, f.width, f.height, Some(720));
        assert_eq!((w, h), (1280, 720));
        assert_eq!(buf.len(), 1280 * 720 * 4);
    }

    #[test]
    fn probe_hw_encoders_runs_safely() {
        let caps = probe_hardware_encoders();
        println!("HW encoders: {:?}", caps);
    }

    #[test]
    fn adaptive_controller_fluidity_vs_sharpness_and_idle_sharpen() {
        let mut fluid = AdaptiveController::new(
            QualityPreset::Uhd4K,
            FpsTarget::Fps60,
            PriorityMode::Fluidity,
        );
        let bad = NetworkTelemetry {
            rtt_ms: 120.0,
            loss_ratio: 0.06,
            encode_ms: 8.0,
        };
        // Política maintain-resolution: reduz FPS antes de mexer na resolução!
        let t_f1 = fluid.step(bad);
        assert_eq!(t_f1.target_fps, 45);
        assert_eq!(t_f1.max_height, Some(2160));
        assert_eq!(t_f1.quant_step, 0);

        let mut sharp = AdaptiveController::new(
            QualityPreset::Uhd4K,
            FpsTarget::Fps60,
            PriorityMode::Sharpness,
        );
        let t_s1 = sharp.step(bad);
        assert_eq!(t_s1.target_fps, 24);
        assert_eq!(t_s1.max_height, Some(2160));
        assert_eq!(t_s1.quant_step, 0);

        // Testa refinamento 4:4:4 após frame quantizado e repouso
        let mut cap = SyntheticCapturer::new(640, 360);
        let CaptureOutcome::Frame(f) = cap.capture_next(Duration::from_millis(10)).unwrap() else {
            panic!();
        };
        let mut enc = KazeTileLz4Encoder::new();
        let q = enc.encode_with_quant(&f, None, 2).unwrap().unwrap();
        assert!(!q.payload.is_empty());
        std::thread::sleep(Duration::from_millis(20));
        let sharpened = enc.maybe_idle_sharpen(None, Duration::from_millis(10)).unwrap();
        assert!(sharpened.is_some());
    }

    #[test]
    fn mf_h264_hardware_encode_decode_round_trip() {
        let mut raw_enc = MfH264Encoder::new(1280, 720, 60, 4_000_000)
            .expect("MfH264Encoder deveria inicializar");
        let mut raw_dec = MfH264Decoder::new(1280, 720).expect("MfH264Decoder deveria inicializar");
        let mut cap = SyntheticCapturer::new(1280, 720);
        let mut encoded_count = 0usize;
        let mut decoded_count = 0usize;
        for i in 0..32 {
            let CaptureOutcome::Frame(f) = cap.capture_next(Duration::from_millis(10)).unwrap() else {
                continue;
            };
            if let Some((bytes, kf)) = raw_enc.encode_bgra(&f.bgra, i == 0).unwrap() {
                encoded_count += 1;
                if let Some(bgra) = raw_dec.decode_to_bgra(1280, 720, &bytes).unwrap() {
                    assert_eq!(bgra.len(), 1280 * 720 * 4);
                    decoded_count += 1;
                } else if i < 4 {
                    println!("  frame {i}: encoded {} B (kf={kf}), decoder waiting", bytes.len());
                }
            }
        }
        println!(
            "Active H264 MFT: {} (is_hw={}, dec={}, encoded={}, decoded={})",
            raw_enc.encoder_name(),
            raw_enc.is_hardware(),
            raw_dec.decoder_name(),
            encoded_count,
            decoded_count
        );
        assert!(encoded_count >= 1);
        assert!(decoded_count >= 1);
    }

    #[test]
    fn nv12_strided_padded_1088_and_1366_has_no_green_bar_or_chroma_shift() {
        use crate::h264_mf::{bgra_to_nv12_strided_into, nv12_to_bgra_strided};
        // Simula buffer H.264 1366x768 com stride 1376 e altura alinhada 784 (16px padding zerado no fim do plano Y!)
        let vis_w = 1366u32;
        let vis_h = 768u32;
        let stride = 1376usize;
        let plane_h = 784usize;
        let uv_offset = stride * plane_h;
        let mut bgra = vec![0u8; (vis_w * vis_h * 4) as usize];
        // Fundo cinza escuro (B=24, G=24, R=24) + retângulo vermelho brilhante no centro
        for y in 0..vis_h as usize {
            for x in 0..vis_w as usize {
                let i = (y * vis_w as usize + x) * 4;
                if (200..400).contains(&y) && (300..700).contains(&x) {
                    bgra[i] = 20;
                    bgra[i + 1] = 20;
                    bgra[i + 2] = 220;
                    bgra[i + 3] = 255;
                } else {
                    bgra[i] = 24;
                    bgra[i + 1] = 24;
                    bgra[i + 2] = 24;
                    bgra[i + 3] = 255;
                }
            }
        }
        // Padding preenchido com 0 (o que causava faixa verde no topo no código antigo!)
        let mut nv12 = vec![0u8; uv_offset + stride * (plane_h / 2)];
        bgra_to_nv12_strided_into(&bgra, vis_w, vis_h, stride, uv_offset, &mut nv12);

        let mut out = Vec::new();
        nv12_to_bgra_strided(&nv12, stride, uv_offset, vis_w, vis_h, &mut out);

        // Verifica que o topo (linha 0..8) NÃO ficou verde!
        for x in (0..vis_w as usize).step_by(17) {
            let i = x * 4;
            let (b, g, r) = (out[i] as i32, out[i + 1] as i32, out[i + 2] as i32);
            assert!(
                (g - r).abs() < 15 && (g - b).abs() < 15,
                "topo corrompido/verde em x={x}: BGR=({b},{g},{r})"
            );
        }
        // Verifica centro do retângulo vermelho (croma exatamente alinhado!)
        let ci = (300 * vis_w as usize + 500) * 4;
        assert!(out[ci + 2] > 180 && out[ci + 1] < 60 && out[ci] < 60);
    }

    #[test]
    fn h264_static_and_moving_window_integrity_1080p_and_1366x768() {
        // Testa AMBAS resoluções problemáticas (1920x1080 -> 1088 macroblock, 1366x768 -> 1376 stride)
        for (w, h) in [(1920u32, 1080u32), (1366u32, 768u32)] {
            let mut enc = MfH264Encoder::new(w, h, 30, 5_000_000).expect("enc init");
            let mut dec = MfH264Decoder::new(w, h).expect("dec init");
            let mut last_dec: Option<Vec<u8>> = None;
            let mut last_src = vec![0u8; (w * h * 4) as usize];

            for fidx in 0..14u32 {
                // Fundo escuro (#121418) + barra estática branca no topo + janela vermelha se movendo
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let i = (y * w as usize + x) * 4;
                        last_src[i] = 24;
                        last_src[i + 1] = 20;
                        last_src[i + 2] = 18;
                        last_src[i + 3] = 255;
                    }
                }
                let wx0 = 120 + (fidx as usize) * 20;
                let wy0 = 160 + (fidx as usize) * 8;
                for y in wy0..(wy0 + 180).min(h as usize) {
                    for x in wx0..(wx0 + 260).min(w as usize) {
                        let i = (y * w as usize + x) * 4;
                        last_src[i] = 30;
                        last_src[i + 1] = 35;
                        last_src[i + 2] = 225;
                        last_src[i + 3] = 255;
                    }
                }
                if let Some((bytes, _)) = enc.encode_bgra(&last_src, fidx == 0).unwrap() {
                    if let Some(bgra) = dec.decode_to_bgra(w, h, &bytes).unwrap() {
                        last_dec = Some(bgra.to_vec());
                    }
                }
            }
            let out = last_dec.expect("deve decodificar frames");
            // Linha 2 (topo escuro): NÃO pode ser verde!
            let mut green_bad = 0usize;
            for x in (16..(w as usize - 16)).step_by(8) {
                let i = (2 * w as usize + x) * 4;
                if (out[i + 1] as i32 - out[i + 2] as i32) > 45 {
                    green_bad += 1;
                }
            }
            assert_eq!(
                green_bad, 0,
                "faixa verde detectada no topo em {w}x{h} ({green_bad} amostras)"
            );
            // Verifica que a janela vermelha na última posição tem R dominante (croma alinhado!)
            let cx = 120 + 13 * 20 + 100;
            let cy = 160 + 13 * 8 + 80;
            let ci = (cy * w as usize + cx) * 4;
            assert!(
                out[ci + 2] > 140 && out[ci + 1] < 90,
                "croma deslocado em {w}x{h}: BGR=({},{},{})",
                out[ci],
                out[ci + 1],
                out[ci + 2]
            );
        }
    }
}
