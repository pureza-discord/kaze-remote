//! Encoder e Decoder H.264 via Windows Media Foundation (AMF / NVENC / QuickSync + fallback SW MFT).
//!
//! Suporta MFTs assíncronos (como `AMDh264Encoder` em GPUs Radeon) e síncronos (como Microsoft H264 MFT).

use std::ptr;

use thiserror::Error;
use windows::core::{Interface, GUID, VARIANT};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMF2DBuffer, IMFActivate, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType,
    IMFSample, IMFTransform, METransformHaveOutput, METransformNeedInput, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFStartup, MFTEnumEx,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO, MFT_MESSAGE_SET_D3D_MANAGER,
    MF_EVENT_FLAG_NO_WAIT,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE,
    MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

// GUIDs padrão da Microsoft Media Foundation CodecAPI
const CODECAPI_AV_LOW_LATENCY_MODE: GUID =
    GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);
const CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE: GUID =
    GUID::from_u128(0xf7222374_2144_4815_b550_a37f8e12ee52);
const CODECAPI_AV_ENC_MPV_DEFAULT_B_PICTURE_COUNT: GUID =
    GUID::from_u128(0x8d390aac_dc5c_4200_b57f_814d04babab2);
const CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME: GUID =
    GUID::from_u128(0x398c1b98_8353_475a_9ef2_8f265d260345);
const CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE: GUID =
    GUID::from_u128(0x1c0608e9_370c_4710_8a58_cb6181c4d423);
const CODECAPI_AV_ENC_MPV_GOP_SIZE: GUID =
    GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);
const CODECAPI_AV_ENC_COMMON_QUALITY_VS_SPEED: GUID =
    GUID::from_u128(0x98332df8_03cd_476b_89fa_3f9e442dec9f);
const CODECAPI_AV_ENC_COMMON_MAX_BIT_RATE: GUID =
    GUID::from_u128(0x9651eae4_39b9_4ebf_85ef_d7f444ec7465);
const CODECAPI_AV_ENC_VIDEO_MIN_QP: GUID =
    GUID::from_u128(0x0ee22c6a_a37c_4568_b5f6_4d741a2b1712);

// Constantes BT.709 (Media Foundation) para eliminar cores lavadas ou contraste incorreto
const MF_VIDEO_TRANSFER_MATRIX_BT709: u32 = 1;
const MF_VIDEO_PRIMARIES_BT709: u32 = 2;
const MF_VIDEO_TRANS_FUNC_709: u32 = 5;
const MF_NOMINAL_RANGE_16_235: u32 = 2;
const H264_PROFILE_HIGH: u32 = 100;

#[derive(Debug, Error)]
pub enum MfError {
    #[error("nenhum MFT H.264 disponível")]
    NoTransform,
    #[error("erro Media Foundation: {0}")]
    Api(String),
}

#[inline]
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Converte BGRA8 (stride = width * 4) para NV12 em passagem única 2x2 respeitando `dst_stride` e `uv_offset`.
pub fn bgra_to_nv12_strided_into(
    bgra: &[u8],
    width: u32,
    height: u32,
    dst_stride: usize,
    uv_offset: usize,
    dst: &mut [u8],
) {
    let w = (width & !1) as usize;
    let h = (height & !1) as usize;
    if w == 0 || h == 0 || dst_stride < w {
        return;
    }
    let min_end = uv_offset + ((h / 2) * dst_stride);
    if dst.len() < min_end {
        return;
    }

    let (y_buf, uv_buf) = dst.split_at_mut(uv_offset);
    let src_stride = (width * 4) as usize;
    let row_bytes = w * 4;

    for pair_row in 0..(h / 2) {
        let sy0 = pair_row * 2 * src_stride;
        let sy1 = sy0 + src_stride;
        let src0 = &bgra[sy0..sy0 + row_bytes];
        let src1 = &bgra[sy1..sy1 + row_bytes];

        let dy0 = pair_row * 2 * dst_stride;
        let dy1 = dy0 + dst_stride;
        let (y_head, _) = y_buf.split_at_mut(dy1 + w);
        let (y0_part, y1_row) = y_head[dy0..].split_at_mut(dst_stride);
        let y0_row = &mut y0_part[..w];
        let y1_row = &mut y1_row[..w];
        let uv_row = &mut uv_buf[pair_row * dst_stride..pair_row * dst_stride + w];

        for (pair_col, ((p0, p1), uv)) in src0
            .chunks_exact(8)
            .zip(src1.chunks_exact(8))
            .zip(uv_row.chunks_exact_mut(2))
            .enumerate()
        {
            let x = pair_col * 2;
            let b00 = p0[0] as i32;
            let g00 = p0[1] as i32;
            let r00 = p0[2] as i32;
            let b01 = p0[4] as i32;
            let g01 = p0[5] as i32;
            let r01 = p0[6] as i32;

            let b10 = p1[0] as i32;
            let g10 = p1[1] as i32;
            let r10 = p1[2] as i32;
            let b11 = p1[4] as i32;
            let g11 = p1[5] as i32;
            let r11 = p1[6] as i32;

            // Matriz BT.709 (limited range 16..235) alinhada ao sinalizador BT.709 do H.264 -> zero cores lavadas!
            y0_row[x] = (((47 * r00 + 157 * g00 + 16 * b00 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y0_row[x + 1] =
                (((47 * r01 + 157 * g01 + 16 * b01 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y1_row[x] = (((47 * r10 + 157 * g10 + 16 * b10 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y1_row[x + 1] =
                (((47 * r11 + 157 * g11 + 16 * b11 + 128) >> 8) + 16).clamp(16, 235) as u8;

            let b = (b00 + b01 + b10 + b11) >> 2;
            let g = (g00 + g01 + g10 + g11) >> 2;
            let r = (r00 + r01 + r10 + r11) >> 2;
            uv[0] = (((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            uv[1] = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
        }
    }
}

/// Converte BGRA8 (stride = width * 4) para NV12 compacto em passagem única 2x2.
pub fn bgra_to_nv12_into(bgra: &[u8], width: u32, height: u32, dst: &mut [u8]) {
    let w = (width & !1) as usize;
    let h = (height & !1) as usize;
    bgra_to_nv12_strided_into(bgra, width, height, w, w * h, dst);
}

/// Wrapper que ajusta `nv12_out` e converte BGRA8 para NV12.
pub fn bgra_to_nv12(bgra: &[u8], width: u32, height: u32, nv12_out: &mut Vec<u8>) {
    let w = (width & !1) as usize;
    let h = (height & !1) as usize;
    let total = w * h * 3 / 2;
    nv12_out.resize(total, 0);
    bgra_to_nv12_into(bgra, width, height, nv12_out);
}

#[inline]
fn unpack_u64(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, (v & 0xFFFF_FFFF) as u32)
}

/// Converte NV12 com `y_stride` e `uv_offset` explícitos para BGRA8 (`vis_w x vis_h`).
/// Corrige totalmente alinhamento de macrobloco H.264 (ex.: 1080 -> 1088, 1366 -> 1376),
/// eliminando faixa verde no topo, deslocamento de croma UV e texto fantasma.
pub fn nv12_to_bgra_strided(
    nv12: &[u8],
    y_stride: usize,
    uv_offset: usize,
    vis_w: u32,
    vis_h: u32,
    bgra_out: &mut Vec<u8>,
) {
    let w = (vis_w & !1) as usize;
    let h = (vis_h & !1) as usize;
    if w == 0 || h == 0 || y_stride < w {
        return;
    }
    let min_y_end = (h - 1) * y_stride + w;
    let min_uv_end = uv_offset + ((h / 2) - 1) * y_stride + w;
    if nv12.len() < min_y_end || nv12.len() < min_uv_end {
        return;
    }

    bgra_out.resize(vis_w as usize * vis_h as usize * 4, 255);
    let dst_stride = (vis_w * 4) as usize;
    let row_bytes = w * 4;

    for pair_row in 0..(h / 2) {
        let y0_start = (pair_row * 2) * y_stride;
        let y1_start = (pair_row * 2 + 1) * y_stride;
        let uv_start = uv_offset + pair_row * y_stride;
        let y0_row = &nv12[y0_start..y0_start + w];
        let y1_row = &nv12[y1_start..y1_start + w];
        let uv_row = &nv12[uv_start..uv_start + w];

        let dy0 = pair_row * 2 * dst_stride;
        let dy1 = dy0 + dst_stride;
        let (d_head, _) = bgra_out.split_at_mut(dy1 + row_bytes);
        let (d0_part, d1_slice) = d_head[dy0..].split_at_mut(row_bytes);
        let d0_slice = &mut d0_part[..row_bytes];

        for (pair_col, ((d0, d1), uv)) in d0_slice
            .chunks_exact_mut(8)
            .zip(d1_slice[..row_bytes].chunks_exact_mut(8))
            .zip(uv_row.chunks_exact(2))
            .enumerate()
        {
            let x = pair_col * 2;
            let u = uv[0] as i32 - 128;
            let v = uv[1] as i32 - 128;
            // Inversa exata BT.709 (limited range 16..235)
            let rv = 459 * v + 128;
            let guv = -55 * u - 136 * v + 128;
            let bu = 541 * u + 128;

            let c00 = 298 * (y0_row[x] as i32 - 16).max(0);
            d0[0] = clamp_u8((c00 + bu) >> 8);
            d0[1] = clamp_u8((c00 + guv) >> 8);
            d0[2] = clamp_u8((c00 + rv) >> 8);
            d0[3] = 255;

            let c01 = 298 * (y0_row[x + 1] as i32 - 16).max(0);
            d0[4] = clamp_u8((c01 + bu) >> 8);
            d0[5] = clamp_u8((c01 + guv) >> 8);
            d0[6] = clamp_u8((c01 + rv) >> 8);
            d0[7] = 255;

            let c10 = 298 * (y1_row[x] as i32 - 16).max(0);
            d1[0] = clamp_u8((c10 + bu) >> 8);
            d1[1] = clamp_u8((c10 + guv) >> 8);
            d1[2] = clamp_u8((c10 + rv) >> 8);
            d1[3] = 255;

            let c11 = 298 * (y1_row[x + 1] as i32 - 16).max(0);
            d1[4] = clamp_u8((c11 + bu) >> 8);
            d1[5] = clamp_u8((c11 + guv) >> 8);
            d1[6] = clamp_u8((c11 + rv) >> 8);
            d1[7] = 255;
        }
    }
}

/// Converte NV12 compacto (`stride == width`, `uv_offset == width * height`) para BGRA8.
pub fn nv12_to_bgra(nv12: &[u8], width: u32, height: u32, bgra_out: &mut Vec<u8>) {
    let w = (width & !1) as usize;
    let h = (height & !1) as usize;
    nv12_to_bgra_strided(nv12, w, w * h, width, height, bgra_out);
}

fn enum_mfts(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input_sub: GUID,
    output_sub: GUID,
) -> Vec<(IMFActivate, String)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, 0).is_err() {
            return Vec::new();
        }
        let in_info = windows::Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: input_sub,
        };
        let out_info = windows::Win32::Media::MediaFoundation::MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: output_sub,
        };
        let mut ptr_arr = ptr::null_mut();
        let mut count = 0u32;
        if MFTEnumEx(
            category,
            flags,
            Some(&in_info),
            Some(&out_info),
            &mut ptr_arr,
            &mut count,
        )
        .is_err()
            || ptr_arr.is_null()
            || count == 0
        {
            return Vec::new();
        }

        let mut list = Vec::new();
        let slice = std::slice::from_raw_parts(ptr_arr, count as usize);
        for item in slice {
            if let Some(act) = item {
                let mut buf = [0u16; 128];
                let mut len = 0u32;
                let name = if act
                    .GetString(
                        &windows::Win32::Media::MediaFoundation::MFT_FRIENDLY_NAME_Attribute,
                        &mut buf,
                        Some(&mut len),
                    )
                    .is_ok()
                {
                    String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
                } else {
                    "H264 MFT".into()
                };
                list.push((act.clone(), name));
            }
        }
        CoTaskMemFree(Some(ptr_arr as *const _));
        list
    }
}

fn create_sample_from_slice(data: &[u8], sample_time_100ns: i64, duration_100ns: i64) -> Result<IMFSample, MfError> {
    unsafe {
        let sample = MFCreateSample().map_err(|e| MfError::Api(format!("MFCreateSample: {e}")))?;
        let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(data.len() as u32)
            .map_err(|e| MfError::Api(format!("MFCreateMemoryBuffer: {e}")))?;
        let mut dst_ptr = ptr::null_mut();
        buffer
            .Lock(&mut dst_ptr, None, None)
            .map_err(|e| MfError::Api(format!("Buffer::Lock: {e}")))?;
        ptr::copy_nonoverlapping(data.as_ptr(), dst_ptr, data.len());
        buffer
            .Unlock()
            .map_err(|e| MfError::Api(format!("Buffer::Unlock: {e}")))?;
        buffer
            .SetCurrentLength(data.len() as u32)
            .map_err(|e| MfError::Api(format!("SetCurrentLength: {e}")))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| MfError::Api(format!("AddBuffer: {e}")))?;
        let _ = sample.SetSampleTime(sample_time_100ns);
        let _ = sample.SetSampleDuration(duration_100ns);
        Ok(sample)
    }
}

fn create_nv12_sample_direct(
    bgra: &[u8],
    width: u32,
    height: u32,
    in_stride: usize,
    in_plane_h: usize,
    sample_time_100ns: i64,
    duration_100ns: i64,
) -> Result<IMFSample, MfError> {
    let w = (width & !1) as usize;
    let h = (height & !1) as usize;
    let stride = in_stride.max(w);
    let plane_h = in_plane_h.max(h);
    let uv_offset = stride * plane_h;
    let total = uv_offset + stride * (plane_h / 2);
    unsafe {
        let sample = MFCreateSample().map_err(|e| MfError::Api(format!("MFCreateSample: {e}")))?;
        let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(total as u32)
            .map_err(|e| MfError::Api(format!("MFCreateMemoryBuffer: {e}")))?;
        let mut dst_ptr = ptr::null_mut();
        buffer
            .Lock(&mut dst_ptr, None, None)
            .map_err(|e| MfError::Api(format!("Buffer::Lock: {e}")))?;
        let dst_slice = std::slice::from_raw_parts_mut(dst_ptr, total);
        if stride != w || plane_h != h {
            dst_slice.fill(128);
        }
        bgra_to_nv12_strided_into(bgra, width, height, stride, uv_offset, dst_slice);
        buffer
            .Unlock()
            .map_err(|e| MfError::Api(format!("Buffer::Unlock: {e}")))?;
        buffer
            .SetCurrentLength(total as u32)
            .map_err(|e| MfError::Api(format!("SetCurrentLength: {e}")))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| MfError::Api(format!("AddBuffer: {e}")))?;
        let _ = sample.SetSampleTime(sample_time_100ns);
        let _ = sample.SetSampleDuration(duration_100ns);
        Ok(sample)
    }
}

fn read_sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, MfError> {
    unsafe {
        let buf: IMFMediaBuffer = sample
            .ConvertToContiguousBuffer()
            .map_err(|e| MfError::Api(format!("ConvertToContiguousBuffer: {e}")))?;
        let mut ptr_buf = ptr::null_mut();
        let mut cur_len = 0u32;
        buf.Lock(&mut ptr_buf, None, Some(&mut cur_len))
            .map_err(|e| MfError::Api(format!("Lock out: {e}")))?;
        let slice = std::slice::from_raw_parts(ptr_buf, cur_len as usize);
        let out = slice.to_vec();
        let _ = buf.Unlock();
        Ok(out)
    }
}

fn has_h264_idr(annex_b: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 4 < annex_b.len() {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            let nal_idx = if annex_b[i + 2] == 1 {
                Some(i + 3)
            } else if i + 4 < annex_b.len() && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                Some(i + 4)
            } else {
                None
            };
            if let Some(ni) = nal_idx {
                if ni < annex_b.len() {
                    let nal_type = annex_b[ni] & 0x1F;
                    if nal_type == 5 || nal_type == 7 {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// Encoder H.264 Media Foundation (prioriza Hardware AMF/NVENC/QSV; fallback SW MFT).
pub struct MfH264Encoder {
    mft: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    gpu_nv12: Option<crate::d3d11_nv12::D3d11Nv12Converter>,
    is_async: bool,
    pending_need_input: usize,
    inflight_frames: usize,
    is_hardware: bool,
    name: String,
    width: u32,
    height: u32,
    in_stride: usize,
    in_plane_h: usize,
    fps: u32,
    bitrate_bps: u32,
    frame_idx: u64,
}

unsafe impl Send for MfH264Encoder {}

impl MfH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, MfError> {
        let w = (width & !1).max(2);
        let h = (height & !1).max(2);

        let mut errors = Vec::new();
        // 1) Tenta encoders HARDWARE primeiro (AMD AMF, NVIDIA NVENC, Intel QSV)
        let hw_candidates = enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            MFVideoFormat_NV12,
            MFVideoFormat_H264,
        );
        for (act, name) in hw_candidates {
            match Self::init_from_activate(&act, &name, true, w, h, fps, bitrate_bps) {
                Ok(enc) => return Ok(enc),
                Err(e) => errors.push(format!("HW[{name}]: {e}")),
            }
        }

        // 2) Fallback: encoder MFT síncrono/assíncrono de sistema
        let sw_candidates = enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            MFVideoFormat_NV12,
            MFVideoFormat_H264,
        );
        for (act, name) in sw_candidates {
            match Self::init_from_activate(&act, &name, false, w, h, fps, bitrate_bps) {
                Ok(enc) => return Ok(enc),
                Err(e) => errors.push(format!("SW[{name}]: {e}")),
            }
        }

        if errors.is_empty() {
            Err(MfError::NoTransform)
        } else {
            Err(MfError::Api(errors.join(" | ")))
        }
    }

    fn init_from_activate(
        act: &IMFActivate,
        name: &str,
        is_hardware: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self, MfError> {
        unsafe {
            let mft: IMFTransform = act
                .ActivateObject()
                .map_err(|e| MfError::Api(format!("ActivateObject {name}: {e}")))?;

            let mut is_async = false;
            let mut events = None;
            if let Ok(attrs) = mft.GetAttributes() {
                if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                    attrs
                        .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                        .map_err(|e| MfError::Api(format!("ASYNC_UNLOCK: {e}")))?;
                    is_async = true;
                    events = mft.cast::<IMFMediaEventGenerator>().ok();
                }
            }

            // Se for MFT de hardware (AMF/NVENC/QSV), ativa D3D11 Video Processor GPU (BGRA->NV12 zero-copy)!
            let mut gpu_nv12 = None;
            let mut display_name = name.to_string();
            if is_hardware {
                if let Ok(conv) = crate::d3d11_nv12::D3d11Nv12Converter::new(width, height, width, height) {
                    if mft
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, conv.dxgi_manager_raw())
                        .is_ok()
                    {
                        display_name = format!("{name} [D3D11-GPU-NV12]");
                        gpu_nv12 = Some(conv);
                    }
                }
            }

            // Configura baixa latência, 0 B-frames, VBR com pico generoso, QP mínimo baixo e qualidade nítida para texto
            let gop = fps.max(1) * 2;
            if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
                let v_true = VARIANT::from(true);
                let _ = codec_api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &v_true);
                let v_zero = VARIANT::from(0u32);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_MPV_DEFAULT_B_PICTURE_COUNT, &v_zero);
                // 2 = Peak-Constrained VBR (tela parada quase 0 kbps; movimento explode até o teto)
                let v_vbr = VARIANT::from(2u32);
                if codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE, &v_vbr).is_err() {
                    let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE, &v_zero);
                }
                let v_qvs = VARIANT::from(50u32);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_QUALITY_VS_SPEED, &v_qvs);
                let v_min_qp = VARIANT::from(14u32);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_VIDEO_MIN_QP, &v_min_qp);
                let v_br = VARIANT::from(bitrate_bps);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE, &v_br);
                let v_max_br = VARIANT::from(bitrate_bps.saturating_mul(2));
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_MAX_BIT_RATE, &v_max_br);
                let v_gop = VARIANT::from(gop);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_MPV_GOP_SIZE, &v_gop);
            }

            // OutputType (H.264 High Profile + BT.709 explícito)
            let out_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| MfError::Api(format!("out type: {e}")))?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| MfError::Api(format!("out major: {e}")))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| MfError::Api(format!("out sub: {e}")))?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
                .map_err(|e| MfError::Api(format!("bitrate: {e}")))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| MfError::Api(format!("out size: {e}")))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))
                .map_err(|e| MfError::Api(format!("out fps: {e}")))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| MfError::Api(format!("out interlace: {e}")))?;
            let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, MF_VIDEO_TRANSFER_MATRIX_BT709);
            let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MF_VIDEO_PRIMARIES_BT709);
            let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MF_VIDEO_TRANS_FUNC_709);
            let _ = out_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MF_NOMINAL_RANGE_16_235);
            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, H264_PROFILE_HIGH);
            if mft.SetOutputType(0, &out_type, 0).is_err() {
                // Fallback seguro se o driver rejeitar High Profile explícito
                let _ = out_type.DeleteItem(&MF_MT_MPEG2_PROFILE);
                mft.SetOutputType(0, &out_type, 0)
                    .map_err(|e| MfError::Api(format!("SetOutputType: {e}")))?;
            }

            // Reaplica CodecAPI após SetOutputType para MFTs que resetam defaults (AMD AMF)
            if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
                let v_true = VARIANT::from(true);
                let _ = codec_api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &v_true);
                let v_zero = VARIANT::from(0u32);
                let v_vbr = VARIANT::from(2u32);
                if codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE, &v_vbr).is_err() {
                    let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE, &v_zero);
                }
                let v_qvs = VARIANT::from(50u32);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_QUALITY_VS_SPEED, &v_qvs);
                let v_min_qp = VARIANT::from(14u32);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_VIDEO_MIN_QP, &v_min_qp);
                let v_br = VARIANT::from(bitrate_bps);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE, &v_br);
                let v_max_br = VARIANT::from(bitrate_bps.saturating_mul(2));
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_MAX_BIT_RATE, &v_max_br);
                let v_gop = VARIANT::from(gop);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_MPV_GOP_SIZE, &v_gop);
            }

            // InputType (NV12 com sinalização BT.709 explícita)
            let in_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| MfError::Api(format!("in type: {e}")))?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| MfError::Api(format!("in major: {e}")))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| MfError::Api(format!("in sub: {e}")))?;
            let _ = in_type.SetUINT32(&MF_MT_YUV_MATRIX, MF_VIDEO_TRANSFER_MATRIX_BT709);
            let _ = in_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MF_VIDEO_PRIMARIES_BT709);
            let _ = in_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MF_VIDEO_TRANS_FUNC_709);
            let _ = in_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MF_NOMINAL_RANGE_16_235);
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
                .map_err(|e| MfError::Api(format!("in size: {e}")))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))
                .map_err(|e| MfError::Api(format!("in fps: {e}")))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| MfError::Api(format!("in interlace: {e}")))?;
            let _ = in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width);
            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| MfError::Api(format!("SetInputType: {e}")))?;

            let mut in_stride = width as usize;
            let mut in_plane_h = height as usize;
            if let Ok(cur_in) = mft.GetInputCurrentType(0) {
                if let Ok(sz) = cur_in.GetUINT64(&MF_MT_FRAME_SIZE) {
                    let (bw, bh) = unpack_u64(sz);
                    if bw >= width {
                        in_stride = bw as usize;
                    }
                    if bh >= height {
                        in_plane_h = bh as usize;
                    }
                }
                if let Ok(raw_st) = cur_in.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                    let s = (raw_st as i32).unsigned_abs() as usize;
                    if s >= width as usize {
                        in_stride = s;
                    }
                }
            }

            let _ = mft.ProcessMessage(
                windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                0,
            );
            let _ = mft.ProcessMessage(
                windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_START_OF_STREAM,
                0,
            );

            Ok(Self {
                mft,
                events,
                gpu_nv12,
                is_async,
                pending_need_input: 0,
                inflight_frames: 0,
                is_hardware,
                name: display_name,
                width,
                height,
                in_stride,
                in_plane_h,
                fps,
                bitrate_bps,
                frame_idx: 0,
            })
        }
    }

    pub fn is_gpu_nv12_active(&self) -> bool {
        self.gpu_nv12.is_some()
    }

    pub fn is_hardware(&self) -> bool {
        self.is_hardware
    }

    pub fn encoder_name(&self) -> &str {
        &self.name
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn set_bitrate_bps(&mut self, bps: u32) {
        if self.bitrate_bps == bps {
            return;
        }
        self.bitrate_bps = bps;
        unsafe {
            if let Ok(codec_api) = self.mft.cast::<ICodecAPI>() {
                let v = VARIANT::from(bps);
                let _ = codec_api.SetValue(&CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE, &v);
            }
        }
    }

    pub fn encode_bgra(
        &mut self,
        bgra: &[u8],
        force_keyframe: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, MfError> {
        let dur_100ns = 10_000_000i64 / self.fps.max(1) as i64;
        let ts_100ns = self.frame_idx as i64 * dur_100ns;
        self.frame_idx += 1;

        unsafe {
            if force_keyframe {
                if let Ok(codec_api) = self.mft.cast::<ICodecAPI>() {
                    let v = VARIANT::from(1u32);
                    let _ = codec_api.SetValue(&CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME, &v);
                }
            }

            let in_sample = if let Some(conv) = self.gpu_nv12.as_mut() {
                conv.bgra_to_nv12_sample(bgra, ts_100ns, dur_100ns)
                    .map_err(MfError::Api)?
            } else {
                create_nv12_sample_direct(
                    bgra,
                    self.width,
                    self.height,
                    self.in_stride,
                    self.in_plane_h,
                    ts_100ns,
                    dur_100ns,
                )?
            };

            if self.is_async {
                let ev_gen = self
                    .events
                    .as_ref()
                    .ok_or_else(|| MfError::Api("MFT async sem event generator".into()))?;

                let mut out_bytes = Vec::new();
                // Drena eventos já prontos sem bloquear
                loop {
                    match ev_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                        Ok(ev) => {
                            let etype = ev.GetType().unwrap_or(0);
                            if etype == METransformNeedInput.0 as u32 {
                                self.pending_need_input += 1;
                            } else if etype == METransformHaveOutput.0 as u32 {
                                if let Some(chunk) = self.pull_output_sample()? {
                                    out_bytes.extend_from_slice(&chunk);
                                    self.inflight_frames = self.inflight_frames.saturating_sub(1);
                                }
                            }
                        }
                        Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                        Err(e) => return Err(MfError::Api(format!("GetEvent no-wait: {e}"))),
                    }
                }

                // Se ainda não há crédito NeedInput, aguarda eventos (coletando saídas se houver)
                let mut guard_iter = 0;
                while self.pending_need_input == 0 && guard_iter < 16 {
                    guard_iter += 1;
                    let ev = ev_gen
                        .GetEvent(windows::Win32::Media::MediaFoundation::MF_EVENT_FLAG_NONE)
                        .map_err(|e| MfError::Api(format!("GetEvent wait: {e}")))?;
                    let etype = ev.GetType().unwrap_or(0);
                    if etype == METransformNeedInput.0 as u32 {
                        self.pending_need_input += 1;
                    } else if etype == METransformHaveOutput.0 as u32 {
                        if let Some(chunk) = self.pull_output_sample()? {
                            out_bytes.extend_from_slice(&chunk);
                            self.inflight_frames = self.inflight_frames.saturating_sub(1);
                        }
                    }
                }

                if self.pending_need_input > 0 {
                    self.pending_need_input -= 1;
                    self.mft
                        .ProcessInput(0, &in_sample, 0)
                        .map_err(|e| MfError::Api(format!("ProcessInput async: {e}")))?;
                    self.inflight_frames += 1;
                }

                // Coleta eventos imediatamente prontos após submeter a entrada (pipeline overlap 1 frame)
                loop {
                    match ev_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                        Ok(ev) => {
                            let etype = ev.GetType().unwrap_or(0);
                            if etype == METransformNeedInput.0 as u32 {
                                self.pending_need_input += 1;
                            } else if etype == METransformHaveOutput.0 as u32 {
                                if let Some(chunk) = self.pull_output_sample()? {
                                    out_bytes.extend_from_slice(&chunk);
                                    self.inflight_frames = self.inflight_frames.saturating_sub(1);
                                }
                            }
                        }
                        Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                        Err(e) => return Err(MfError::Api(format!("GetEvent post-no-wait: {e}"))),
                    }
                }

                // Só bloqueia se o pipeline atingiu profundidade >= 2 ou ficou sem crédito NeedInput
                if out_bytes.is_empty() && (self.pending_need_input == 0 || self.inflight_frames >= 2)
                {
                    for _ in 0..4 {
                        let ev = ev_gen
                            .GetEvent(windows::Win32::Media::MediaFoundation::MF_EVENT_FLAG_NONE)
                            .map_err(|e| MfError::Api(format!("GetEvent post: {e}")))?;
                        let etype = ev.GetType().unwrap_or(0);
                        if etype == METransformHaveOutput.0 as u32 {
                            if let Some(chunk) = self.pull_output_sample()? {
                                out_bytes.extend_from_slice(&chunk);
                                self.inflight_frames = self.inflight_frames.saturating_sub(1);
                            }
                            break;
                        } else if etype == METransformNeedInput.0 as u32 {
                            self.pending_need_input += 1;
                        }
                    }
                }

                if out_bytes.is_empty() {
                    Ok(None)
                } else {
                    let kf = has_h264_idr(&out_bytes);
                    Ok(Some((out_bytes, kf)))
                }
            } else {
                self.mft
                    .ProcessInput(0, &in_sample, 0)
                    .map_err(|e| MfError::Api(format!("ProcessInput sync: {e}")))?;
                let mut combined = Vec::new();
                while let Some(chunk) = self.pull_output_sample()? {
                    combined.extend_from_slice(&chunk);
                }
                if combined.is_empty() {
                    Ok(None)
                } else {
                    let kf = has_h264_idr(&combined);
                    Ok(Some((combined, kf)))
                }
            }
        }
    }

    unsafe fn pull_output_sample(&self) -> Result<Option<Vec<u8>>, MfError> {
        let info: MFT_OUTPUT_STREAM_INFO = self
            .mft
            .GetOutputStreamInfo(0)
            .map_err(|e| MfError::Api(format!("GetOutputStreamInfo: {e}")))?;
        let mft_allocates = (info.dwFlags & 0x100) != 0 || (info.dwFlags & 0x200) != 0;
        let sample = if mft_allocates {
            None
        } else {
            let s = MFCreateSample().map_err(|e| MfError::Api(format!("out sample: {e}")))?;
            let b = MFCreateMemoryBuffer(info.cbSize.max(512 * 1024))
                .map_err(|e| MfError::Api(format!("out buf: {e}")))?;
            let _ = s.AddBuffer(&b);
            Some(s)
        };

        let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        match self.mft.ProcessOutput(0, &mut out_buf, &mut status) {
            Ok(()) => {
                let taken = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                if let Some(s) = taken {
                    Ok(Some(read_sample_bytes(&s)?))
                } else {
                    Ok(None)
                }
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                Ok(None)
            }
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                if let Ok(new_t) = self.mft.GetOutputAvailableType(0, 0) {
                    let _ = self.mft.SetOutputType(0, &new_t, 0);
                }
                Ok(None)
            }
                Err(e) => {
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                let _ = std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                Err(MfError::Api(format!(
                    "ProcessOutput [{} hw={} async={} flags=0x{:x} cb={}]: {e}",
                    self.name, self.is_hardware, self.is_async, info.dwFlags, info.cbSize
                )))
            }
        }
    }
}

/// Lê um IMFSample NV12 respeitando `IMF2DBuffer::Lock2D` (pitch real do decoder/GPU).
fn read_nv12_sample_with_layout(
    sample: &IMFSample,
    default_stride: usize,
    default_plane_h: usize,
    vis_w: u32,
    vis_h: u32,
) -> Result<(Vec<u8>, usize, usize), MfError> {
    unsafe {
        if let Ok(buf) = sample.GetBufferByIndex(0) {
            if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
                let mut scanline0 = ptr::null_mut();
                let mut pitch = 0i32;
                if buf2d.Lock2D(&mut scanline0, &mut pitch).is_ok() && !scanline0.is_null() {
                    let stride = pitch.unsigned_abs() as usize;
                    let contig_len = buf2d.GetContiguousLength().unwrap_or(0);
                    let min_h = default_plane_h.max(vis_h as usize);
                    // Verifica quantas linhas cabem no buffer total
                    let inferred_h = if stride > 0 && contig_len as usize >= stride * min_h * 3 / 2 {
                        // Mantém default_plane_h vindo de MF_MT_FRAME_SIZE quando válido
                        default_plane_h.max(vis_h as usize)
                    } else {
                        vis_h as usize
                    };
                    let total_bytes = stride * inferred_h * 3 / 2;
                    let slice = std::slice::from_raw_parts(scanline0, total_bytes);
                    let data = slice.to_vec();
                    let _ = buf2d.Unlock2D();
                    return Ok((data, stride, stride * inferred_h));
                }
            }
        }
        let data = read_sample_bytes(sample)?;
        let stride = default_stride.max((vis_w & !1) as usize);
        let plane_h = if stride > 0 && data.len() >= stride * default_plane_h * 3 / 2 {
            default_plane_h
        } else if stride > 0 && data.len() >= stride * ((vis_h as usize + 15) & !15) * 3 / 2 {
            (vis_h as usize + 15) & !15
        } else if stride > 0 && data.len() >= stride * (vis_h as usize) * 3 / 2 {
            (data.len() * 2) / (3 * stride)
        } else {
            vis_h as usize
        };
        Ok((data, stride, stride * plane_h))
    }
}

/// Decoder H.264 Media Foundation devolvendo frames BGRA8 com leitura real de stride/plane_h.
pub struct MfH264Decoder {
    mft: IMFTransform,
    name: String,
    width: u32,
    height: u32,
    out_stride: usize,
    out_plane_h: usize,
    bgra_scratch: Vec<u8>,
    frame_idx: u64,
}

unsafe impl Send for MfH264Decoder {}

impl MfH264Decoder {
    pub fn new(width: u32, height: u32) -> Result<Self, MfError> {
        let candidates = enum_mfts(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            MFVideoFormat_H264,
            MFVideoFormat_NV12,
        );
        for (act, name) in candidates {
            if let Ok(dec) = Self::init_from_activate(&act, &name, width, height) {
                return Ok(dec);
            }
        }
        Err(MfError::NoTransform)
    }

    fn query_output_layout(mft: &IMFTransform, fallback_w: u32, fallback_h: u32) -> (usize, usize) {
        unsafe {
            let mut stride = (fallback_w & !1) as usize;
            let mut plane_h = (fallback_h & !1) as usize;
            if let Ok(out_t) = mft.GetOutputCurrentType(0) {
                if let Ok(sz) = out_t.GetUINT64(&MF_MT_FRAME_SIZE) {
                    let (bw, bh) = unpack_u64(sz);
                    if bw >= fallback_w {
                        stride = bw as usize;
                    }
                    if bh >= fallback_h {
                        plane_h = bh as usize;
                    }
                }
                if let Ok(raw_stride) = out_t.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                    let s = (raw_stride as i32).unsigned_abs() as usize;
                    if s >= fallback_w as usize {
                        stride = s;
                    }
                }
            }
            (stride, plane_h)
        }
    }

    fn init_from_activate(
        act: &IMFActivate,
        name: &str,
        width: u32,
        height: u32,
    ) -> Result<Self, MfError> {
        unsafe {
            let mft: IMFTransform = act
                .ActivateObject()
                .map_err(|e| MfError::Api(format!("Activate decoder {name}: {e}")))?;

            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
                let v = VARIANT::from(true);
                let _ = codec_api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &v);
            }

            let in_type = MFCreateMediaType().map_err(|e| MfError::Api(format!("dec in: {e}")))?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok();
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).ok();
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width.max(2), height.max(2)))
                .ok();
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .ok();
            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| MfError::Api(format!("dec SetInputType: {e}")))?;

            let mut idx = 0u32;
            while let Ok(avail) = mft.GetOutputAvailableType(0, idx) {
                if avail.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                    let _ = mft.SetOutputType(0, &avail, 0);
                    break;
                }
                idx += 1;
            }

            let (out_stride, out_plane_h) = Self::query_output_layout(&mft, width.max(2), height.max(2));

            let _ = mft.ProcessMessage(
                windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                0,
            );
            let _ = mft.ProcessMessage(
                windows::Win32::Media::MediaFoundation::MFT_MESSAGE_NOTIFY_START_OF_STREAM,
                0,
            );

            Ok(Self {
                mft,
                name: name.to_string(),
                width: width.max(2),
                height: height.max(2),
                out_stride,
                out_plane_h,
                bgra_scratch: Vec::with_capacity((width * height * 4) as usize),
                frame_idx: 0,
            })
        }
    }

    pub fn decoder_name(&self) -> &str {
        &self.name
    }

    pub fn decode_to_bgra(
        &mut self,
        width: u32,
        height: u32,
        h264_annex_b: &[u8],
    ) -> Result<Option<&[u8]>, MfError> {
        self.width = width.max(2);
        self.height = height.max(2);
        let ts = self.frame_idx as i64 * 166_666;
        self.frame_idx += 1;
        unsafe {
            let sample = create_sample_from_slice(h264_annex_b, ts, 166_666)?;
            self.mft
                .ProcessInput(0, &sample, 0)
                .map_err(|e| MfError::Api(format!("dec ProcessInput: {e}")))?;

            let mut latest_nv12: Option<(Vec<u8>, usize, usize)> = None;
            for _ in 0..8 {
                let info = self
                    .mft
                    .GetOutputStreamInfo(0)
                    .map_err(|e| MfError::Api(format!("dec GetOutputStreamInfo: {e}")))?;
                let mft_allocates = (info.dwFlags & 0x100) != 0 || (info.dwFlags & 0x200) != 0;
                let s_opt = if mft_allocates {
                    None
                } else {
                    let s = MFCreateSample().map_err(|e| MfError::Api(format!("dec s: {e}")))?;
                    let alloc_sz = info
                        .cbSize
                        .max(((self.out_stride.max(self.width as usize) * self.out_plane_h.max(self.height as usize) * 3) / 2) as u32)
                        .max(self.width * self.height * 2);
                    let b = MFCreateMemoryBuffer(alloc_sz)
                        .map_err(|e| MfError::Api(format!("dec b: {e}")))?;
                    let _ = s.AddBuffer(&b);
                    Some(s)
                };
                let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: std::mem::ManuallyDrop::new(s_opt),
                    dwStatus: 0,
                    pEvents: std::mem::ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                match self.mft.ProcessOutput(0, &mut out_buf, &mut status) {
                    Ok(()) => {
                        let taken =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                        if let Some(s) = taken {
                            latest_nv12 = Some(read_nv12_sample_with_layout(
                                &s,
                                self.out_stride,
                                self.out_plane_h,
                                self.width,
                                self.height,
                            )?);
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                        let mut idx = 0u32;
                        while let Ok(avail) = self.mft.GetOutputAvailableType(0, idx) {
                            if avail.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                                let _ = self.mft.SetOutputType(0, &avail, 0);
                                break;
                            }
                            idx += 1;
                        }
                        let (st, ph) = Self::query_output_layout(&self.mft, self.width, self.height);
                        self.out_stride = st;
                        self.out_plane_h = ph;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                        break;
                    }
                    Err(e) => {
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pSample));
                        let _ =
                            std::mem::ManuallyDrop::into_inner(ptr::read(&out_buf[0].pEvents));
                        return Err(MfError::Api(format!("dec ProcessOutput: {e}")));
                    }
                }
            }

            if let Some((nv12, stride, uv_off)) = latest_nv12 {
                nv12_to_bgra_strided(&nv12, stride, uv_off, self.width, self.height, &mut self.bgra_scratch);
                Ok(Some(&self.bgra_scratch))
            } else {
                Ok(None)
            }
        }
    }
}
