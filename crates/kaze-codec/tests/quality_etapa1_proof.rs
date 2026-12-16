//! Prova objetiva de qualidade da Etapa 1 (Seção 2.2 e 2.5):
//! 1) `selector_1080p30_delivers_1080p30_even_on_relay`: prova automatizada de que pedir 1080p30 entrega 1080p30.
//! 2) `etapa1_objective_ssim_psnr_and_side_by_side_proof`: gera página realista de IDE/texto (10, 12 e 14 px,
//!    preto/branco e colorido + ícones pequenos), mede SSIM/PSNR ANTES (540p @ 1 Mbps) vs DEPOIS (1080p BT.709 +
//!    refinamento progressivo 4:4:4), valida SSIM >= 0.95 e gera imagens lado a lado quando `KAZE_WRITE_QUALITY_PROOF=1`.

use std::path::PathBuf;

use kaze_capture::CapturedFrame;
use kaze_codec::{
    compute_ssim_psnr_bgra, AdaptiveController, CodecPreference, HybridVideoDecoder,
    HybridVideoEncoder, NetworkTelemetry,
};
use kaze_proto::{FpsTarget, PriorityMode, QualityPreset};

// Fonte bitmap 5x7 compacta para desenhar texto nítido em escalas 10/12/14 px sem dependências externas.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x06, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x04],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '{' => [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
        '}' => [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        ';' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x08],
        '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00; 7],
    }
}

fn fill_rect(buf: &mut [u8], w: u32, h: u32, x0: u32, y0: u32, rw: u32, rh: u32, bgr: [u8; 3]) {
    let x1 = (x0 + rw).min(w);
    let y1 = (y0 + rh).min(h);
    for y in y0..y1 {
        let row = (y * w * 4) as usize;
        for x in x0..x1 {
            let idx = row + (x * 4) as usize;
            buf[idx] = bgr[0];
            buf[idx + 1] = bgr[1];
            buf[idx + 2] = bgr[2];
            buf[idx + 3] = 255;
        }
    }
}

/// Desenha texto nítido com altura aproximada `px_height` (10, 12 ou 14 px) em BGRA.
fn draw_text(
    buf: &mut [u8],
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    px_height: u32,
    text: &str,
    bgr: [u8; 3],
) {
    // Mapeia altura 7 -> px_height com escala inteira/proporcional nítida
    let char_w = ((5 * px_height) / 7).max(5);
    let advance = char_w + (px_height / 5).max(2);
    let mut cx = x0;
    for ch in text.chars() {
        let g = glyph_5x7(ch);
        for py in 0..px_height {
            let gy = ((py * 7) / px_height).min(6) as usize;
            let row_bits = g[gy];
            for px in 0..char_w {
                let gx = ((px * 5) / char_w).min(4) as u8;
                if (row_bits & (1 << (4 - gx))) != 0 {
                    let tx = cx + px;
                    let ty = y0 + py;
                    if tx < w && ty < h {
                        let idx = ((ty * w + tx) * 4) as usize;
                        buf[idx] = bgr[0];
                        buf[idx + 1] = bgr[1];
                        buf[idx + 2] = bgr[2];
                        buf[idx + 3] = 255;
                    }
                }
            }
        }
        cx += advance;
    }
}

/// Gera uma tela realista 1920x1080 com IDE escuro (texto colorido 10/12/14 px), painel claro (preto no branco) e ícones 16x16.
fn generate_ide_text_benchmark_frame(w: u32, h: u32) -> CapturedFrame {
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    // Fundo Obsidian Ink (#0E1117 -> BGR 0x17, 0x11, 0x0E)
    fill_rect(&mut bgra, w, h, 0, 0, w, h, [0x17, 0x11, 0x0E]);
    // Barra superior
    fill_rect(&mut bgra, w, h, 0, 0, w, 44, [0x24, 0x1A, 0x14]);
    draw_text(&mut bgra, w, h, 24, 14, 14, "KAZE LINK IDE - PROVA DE NITIDEZ 1080P (10PX / 12PX / 14PX)", [0xE8, 0xC8, 0x5B]);

    // Painel esquerdo: Código Rust com syntax highlighting (texto 10, 12 e 14 px)
    fill_rect(&mut bgra, w, h, 20, 64, 920, 980, [0x1D, 0x15, 0x10]);
    draw_text(&mut bgra, w, h, 40, 82, 14, "14PX: FN ENCODE_FRAME(QUALITY: 1080P, PROFILE: HIGH) -> RESULT", [0xF2, 0xEF, 0xE9]);
    draw_text(&mut bgra, w, h, 40, 112, 12, "12PX: LET BITRATE = 6_000_000; // BT.709 + 4:4:4 STATIC REFINEMENT", [0xE8, 0xC8, 0x5B]);
    draw_text(&mut bgra, w, h, 40, 136, 12, "12PX: ERROR: RED SYNTAX TEXT ON DARK BACKGROUND (CHROMA 4:2:0 TEST)", [0x68, 0x62, 0xF2]);
    draw_text(&mut bgra, w, h, 40, 160, 12, "12PX: OK: EMERALD GREEN STATUS TEXT 1920X1080 @ 30 FPS SSIM >= 0.95", [0x8C, 0xD6, 0x3D]);
    draw_text(&mut bgra, w, h, 40, 184, 12, "12PX: WARN: GOLD ACCENT TEXT - ZERO WASHED COLORS - ZERO BLOCKINESS", [0x66, 0xC4, 0xF2]);
    draw_text(&mut bgra, w, h, 40, 212, 10, "10PX: SMALL LOG LINE 0123456789: HOST=NOTEBOOK CLIENT=DESKTOP ROUTE=RELAY-443", [0xD6, 0xC8, 0xBC]);
    draw_text(&mut bgra, w, h, 40, 232, 10, "10PX: RED SMALL TEXT 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ", [0x58, 0x52, 0xFA]);
    draw_text(&mut bgra, w, h, 40, 252, 10, "10PX: CYAN SMALL TEXT 0123456789 MAINTAIN-RESOLUTION ACTIVATED", [0xF0, 0xD0, 0x48]);

    // Mais linhas de código para preencher o editor
    for row in 0..24u32 {
        let y = 290 + row * 28;
        let color = match row % 4 {
            0 => [0xF2, 0xEF, 0xE9],
            1 => [0xE8, 0xC8, 0x5B],
            2 => [0x8C, 0xD6, 0x3D],
            _ => [0x78, 0x74, 0xF2],
        };
        draw_text(
            &mut bgra,
            w,
            h,
            40,
            y,
            12,
            &format!("LN {:02}: PUB FN STEP(RTT: 310MS) -> TARGET(1920X1080, FPS: 30)", row + 1),
            color,
        );
    }

    // Painel direito: Documento Claro (Preto no Branco + ícones 16x16)
    fill_rect(&mut bgra, w, h, 970, 64, 920, 980, [0xFC, 0xF9, 0xF7]);
    draw_text(&mut bgra, w, h, 995, 84, 14, "14PX PRETO NO BRANCO: PAINEL / NAVEGADOR / LAUNCHER", [0x18, 0x14, 0x10]);
    draw_text(&mut bgra, w, h, 995, 116, 12, "12PX: TEXTO PRETO NITIDO EM FUNDO BRANCO - LEITURA PROLONGADA", [0x14, 0x10, 0x0C]);
    draw_text(&mut bgra, w, h, 995, 142, 12, "12PX: LINK AZUL: HTTPS://GITHUB.COM/PUREZA-DISCORD/KAZE-REMOTE", [0xD4, 0x62, 0x18]);
    draw_text(&mut bgra, w, h, 995, 168, 12, "12PX: ALERTA VERMELHO: NUNCA REDUZIR RESOLUCAO SOZINHO", [0x22, 0x20, 0xCC]);
    draw_text(&mut bgra, w, h, 995, 196, 10, "10PX: SUBTITULO PEQUENO 0123456789 - PRIORIDADE: QUALIDADE > FPS > DELAY", [0x38, 0x32, 0x2C]);

    // Ícones 16x16 coloridos com bordas de 1 px (teste severo de nitidez)
    let icon_colors: [[u8; 3]; 6] = [
        [0xE8, 0xC8, 0x5B],
        [0x50, 0x48, 0xE8],
        [0x60, 0xC8, 0x30],
        [0x30, 0xA8, 0xF0],
        [0xD8, 0x58, 0x98],
        [0x24, 0x1A, 0x14],
    ];
    for (i, &col) in icon_colors.iter().enumerate() {
        let ix = 995 + (i as u32) * 44;
        let iy = 232;
        fill_rect(&mut bgra, w, h, ix, iy, 24, 24, col);
        fill_rect(&mut bgra, w, h, ix + 4, iy + 4, 16, 16, [0xFC, 0xF9, 0xF7]);
        fill_rect(&mut bgra, w, h, ix + 8, iy + 8, 8, 8, col);
    }

    CapturedFrame {
        frame_id: 1,
        width: w,
        height: h,
        bgra,
        dirty_rects: vec![],
        capture_ts_us: 1000,
    }
}

/// Upscale bilinear de BGRA (simula o viewer esticando 540p para 1080p como ocorria na v2.0.0).
fn upscale_bilinear_bgra(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut dst = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        let fy = (y as f64) * (sh as f64 - 1.0) / (dh as f64 - 1.0).max(1.0);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f64;
        for x in 0..dw {
            let fx = (x as f64) * (sw as f64 - 1.0) / (dw as f64 - 1.0).max(1.0);
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f64;
            let p00 = ((y0 * sw + x0) * 4) as usize;
            let p10 = ((y0 * sw + x1) * 4) as usize;
            let p01 = ((y1 * sw + x0) * 4) as usize;
            let p11 = ((y1 * sw + x1) * 4) as usize;
            let di = ((y * dw + x) * 4) as usize;
            for c in 0..3 {
                let top = src[p00 + c] as f64 * (1.0 - wx) + src[p10 + c] as f64 * wx;
                let bot = src[p01 + c] as f64 * (1.0 - wx) + src[p11 + c] as f64 * wx;
                dst[di + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
            dst[di + 3] = 255;
        }
    }
    dst
}

fn crop_bgra(src: &[u8], w: u32, x0: u32, y0: u32, cw: u32, ch: u32) -> Vec<u8> {
    let mut out = vec![0u8; (cw * ch * 4) as usize];
    for y in 0..ch {
        let srow = (((y0 + y) * w + x0) * 4) as usize;
        let drow = (y * cw * 4) as usize;
        out[drow..drow + (cw * 4) as usize].copy_from_slice(&src[srow..srow + (cw * 4) as usize]);
    }
    out
}

fn zoom_nearest_bgra(src: &[u8], sw: u32, sh: u32, factor: u32) -> Vec<u8> {
    let dw = sw * factor;
    let dh = sh * factor;
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        let sy = y / factor;
        for x in 0..dw {
            let sx = x / factor;
            let si = ((sy * sw + sx) * 4) as usize;
            let di = ((y * dw + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    out
}

/// Escreve BMP 24-bit sem compressão (zero dependências) para comparação visual lado a lado.
fn write_bmp_24(path: &PathBuf, bgra: &[u8], w: u32, h: u32) {
    let row_bytes = (w * 3) as usize;
    let pad = (4 - (row_bytes % 4)) % 4;
    let stride = row_bytes + pad;
    let img_size = (stride * h as usize) as u32;
    let file_size = 54 + img_size;

    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&img_size.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    for y in (0..h).rev() {
        let srow = (y * w * 4) as usize;
        for x in 0..w {
            let si = srow + (x * 4) as usize;
            out.push(bgra[si]);
            out.push(bgra[si + 1]);
            out.push(bgra[si + 2]);
        }
        for _ in 0..pad {
            out.push(0);
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, out).expect("falha ao salvar BMP de prova");
}

#[test]
fn selector_1080p30_delivers_1080p30_even_on_relay() {
    // Seção 2.2: pedir 1080p30 e provar que o stream entrega 1080p30 mesmo com telemetria de Relay (RTT 310 ms)
    let mut abr = AdaptiveController::new(
        QualityPreset::Fhd1080,
        FpsTarget::Fps30,
        PriorityMode::Sharpness,
    );
    let target = abr.step(NetworkTelemetry {
        rtt_ms: 310.0,
        loss_ratio: 0.0,
        encode_ms: 4.0,
    });
    assert_eq!(
        target.max_height,
        Some(1080),
        "1080p pedido nunca pode cair para 540p/720p no Relay!"
    );
    assert_eq!(target.target_fps, 30, "30 FPS pedido deve entregar 30 FPS!");

    let frame = generate_ide_text_benchmark_frame(1920, 1080);
    let mut enc = HybridVideoEncoder::new(CodecPreference::H264, 6_000_000);
    let mut delivered_w = 0;
    let mut delivered_h = 0;
    for i in 0..6 {
        let mut f = frame.clone();
        f.capture_ts_us = (i + 1) * 33_333;
        if let Some(pkt) = enc
            .encode_frame(&f, target.max_height, target.target_fps as u32, target.quant_step)
            .expect("encode 1080p30")
        {
            delivered_w = pkt.width;
            delivered_h = pkt.height;
        }
    }
    assert_eq!((delivered_w, delivered_h), (1920, 1080));
}

#[test]
fn etapa1_objective_ssim_psnr_and_side_by_side_proof() {
    let orig = generate_ide_text_benchmark_frame(1920, 1080);

    // 1) ANTES (v2.0.0 Relay imposto): 960x540 @ 1.0 Mbps H.264 4:2:0 esticado p/ 1080p
    let mut enc_before = HybridVideoEncoder::new(CodecPreference::H264, 1_000_000);
    let mut dec_before = HybridVideoDecoder::new();
    let mut before_540_bgra: Option<(u32, u32, Vec<u8>)> = None;
    for i in 0..6 {
        let mut f = orig.clone();
        f.capture_ts_us = (i + 1) * 33_333;
        if let Some(pkt) = enc_before.encode_frame(&f, Some(540), 15, 2).unwrap() {
            if let Some(px) = dec_before.decode(pkt.codec, pkt.width, pkt.height, &pkt.payload).unwrap() {
                before_540_bgra = Some((pkt.width, pkt.height, px.to_vec()));
            }
        }
    }
    let (bw, bh, bpx) = before_540_bgra.expect("decode ANTES 540p");
    let before_1080 = upscale_bilinear_bgra(&bpx, bw, bh, 1920, 1080);

    // 2) DEPOIS (v2.1.0 Movimento): 1920x1080 nativo @ 6.0 Mbps H.264 High BT.709
    let mut enc_after = HybridVideoEncoder::new(CodecPreference::H264, 6_000_000);
    let mut dec_after = HybridVideoDecoder::new();
    let mut after_h264_bgra: Option<Vec<u8>> = None;
    for i in 0..6 {
        let mut f = orig.clone();
        f.capture_ts_us = (i + 1) * 33_333;
        if let Some(pkt) = enc_after.encode_frame(&f, None, 30, 0).unwrap() {
            if let Some(px) = dec_after.decode(pkt.codec, pkt.width, pkt.height, &pkt.payload).unwrap() {
                after_h264_bgra = Some(px.to_vec());
            }
        }
    }
    let after_h264 = after_h264_bgra.expect("decode DEPOIS H.264 1080p");

    // 3) DEPOIS + Refinamento Progressivo 4:4:4 (tela parada > 200 ms)
    let ref_pkt = enc_after
        .emit_static_refinement_444(&orig, None)
        .unwrap()
        .expect("refinement 4:4:4 packet");
    let after_444 = dec_after
        .decode(ref_pkt.codec, ref_pkt.width, ref_pkt.height, &ref_pkt.payload)
        .unwrap()
        .expect("decode refinement 4:4:4")
        .to_vec();

    // Métricas Full 1920x1080
    let (ssim_before_full, psnr_before_full) = compute_ssim_psnr_bgra(&orig.bgra, &before_1080, 1920, 1080);
    let (ssim_h264_full, psnr_h264_full) = compute_ssim_psnr_bgra(&orig.bgra, &after_h264, 1920, 1080);
    let (ssim_444_full, psnr_444_full) = compute_ssim_psnr_bgra(&orig.bgra, &after_444, 1920, 1080);

    // Métricas no recorte de texto colorido 12 px (x=32, y=104, 480x160)
    let c_orig = crop_bgra(&orig.bgra, 1920, 32, 104, 480, 160);
    let c_before = crop_bgra(&before_1080, 1920, 32, 104, 480, 160);
    let c_h264 = crop_bgra(&after_h264, 1920, 32, 104, 480, 160);
    let c_444 = crop_bgra(&after_444, 1920, 32, 104, 480, 160);

    let (ssim_before_txt, psnr_before_txt) = compute_ssim_psnr_bgra(&c_orig, &c_before, 480, 160);
    let (ssim_h264_txt, psnr_h264_txt) = compute_ssim_psnr_bgra(&c_orig, &c_h264, 480, 160);
    let (ssim_444_txt, psnr_444_txt) = compute_ssim_psnr_bgra(&c_orig, &c_444, 480, 160);

    println!("=== PROVA OBJETIVA DE NITIDEZ (ETAPA 1) ===");
    println!("Backend H.264: {}", enc_after.active_backend_name());
    println!("Refinamento 4:4:4 payload (1080p estático): {} KB", ref_pkt.payload.len() / 1024);
    println!("ANTES (v2.0.0 540p@1Mbps):       Full SSIM={ssim_before_full:.4} PSNR={psnr_before_full:.2} dB | Texto 12px SSIM={ssim_before_txt:.4} PSNR={psnr_before_txt:.2} dB");
    println!("DEPOIS (v2.1.0 H.264 1080p):     Full SSIM={ssim_h264_full:.4} PSNR={psnr_h264_full:.2} dB | Texto 12px SSIM={ssim_h264_txt:.4} PSNR={psnr_h264_txt:.2} dB");
    println!("DEPOIS (v2.1.0 + 4:4:4 parado):  Full SSIM={ssim_444_full:.4} PSNR={psnr_444_full:.2} dB | Texto 12px SSIM={ssim_444_txt:.4} PSNR={psnr_444_txt:.2} dB");

    assert!(
        ssim_h264_txt > ssim_before_txt,
        "1080p BT.709 deve ter SSIM superior a 540p no texto 12px ({ssim_h264_txt} vs {ssim_before_txt})"
    );
    assert!(
        ssim_444_full >= 0.95,
        "Meta Seção 2.5 falhou: SSIM full após refinamento 4:4:4 = {ssim_444_full:.4} (< 0.95)"
    );
    assert!(
        ssim_444_txt >= 0.95,
        "Meta Seção 2.5 falhou: SSIM texto 12px após refinamento 4:4:4 = {ssim_444_txt:.4} (< 0.95)"
    );

    if std::env::var("KAZE_WRITE_QUALITY_PROOF").ok().as_deref() == Some("1") {
        let proof_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("docs")
            .join("quality-proof");

        // 1) Imagem lado a lado (metade esquerda ANTES 540p, metade direita DEPOIS 1080p + 4:4:4)
        let mut split = vec![0u8; 1920 * 1080 * 4];
        for y in 0..1080u32 {
            let row = (y * 1920 * 4) as usize;
            let half = 960 * 4;
            split[row..row + half].copy_from_slice(&before_1080[row..row + half]);
            split[row + half..row + 1920 * 4].copy_from_slice(&after_444[row + half..row + 1920 * 4]);
            // Linha divisória ciano de 4 px no centro
            for dx in 958..962u32 {
                let di = row + (dx * 4) as usize;
                split[di] = 0xE8;
                split[di + 1] = 0xC8;
                split[di + 2] = 0x5B;
                split[di + 3] = 255;
            }
        }
        write_bmp_24(&proof_dir.join("before-540p-vs-after-444-1080p.bmp"), &split, 1920, 1080);

        // 2) Recorte 3x lado a lado de texto colorido 12 px (ANTES 540p | DEPOIS H.264 1080p | DEPOIS + 4:4:4)
        let zb = zoom_nearest_bgra(&c_before, 480, 160, 2);
        let zh = zoom_nearest_bgra(&c_h264, 480, 160, 2);
        let z4 = zoom_nearest_bgra(&c_444, 480, 160, 2);
        let cw = 960u32;
        let ch = 320u32;
        let total_h = ch * 3 + 16;
        let mut stack = vec![0u8; (cw * total_h * 4) as usize];
        fill_rect(&mut stack, cw, total_h, 0, 0, cw, total_h, [0xE8, 0xC8, 0x5B]);
        for (idx, part) in [&zb, &zh, &z4].iter().enumerate() {
            let y_off = (idx as u32) * (ch + 8);
            for y in 0..ch {
                let s = (y * cw * 4) as usize;
                let d = ((y_off + y) * cw * 4) as usize;
                stack[d..d + (cw * 4) as usize].copy_from_slice(&part[s..s + (cw * 4) as usize]);
            }
        }
        write_bmp_24(&proof_dir.join("text-12px-zoom2x-before-h264-444.bmp"), &stack, cw, total_h);
    }
}
