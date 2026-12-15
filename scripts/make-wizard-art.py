"""Gera imagens BMP 24-bit com a estetica Obsidian Ink para o assistente Inno Setup."""
import math
import os
import struct

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DIR = os.path.join(ROOT, "resources", "branding")


def write_bmp24(path: str, width: int, height: int, rgb_rows_top_down: list[bytearray]) -> None:
    row_stride = ((width * 3 + 3) // 4) * 4
    pixel_size = row_stride * height
    file_size = 54 + pixel_size
    header = struct.pack(
        "<2sIHHI", b"BM", file_size, 0, 0, 54
    ) + struct.pack(
        "<IIIHHIIIIII", 40, width, height, 1, 24, 0, pixel_size, 2835, 2835, 0, 0
    )
    with open(path, "wb") as f:
        f.write(header)
        pad = b"\x00" * (row_stride - width * 3)
        for y in range(height - 1, -1, -1):
            f.write(rgb_rows_top_down[y])
            if pad:
                f.write(pad)


def lerp(c1, c2, t: float):
    t = max(0.0, min(1.0, t))
    return (
        c1[0] + (c2[0] - c1[0]) * t,
        c1[1] + (c2[1] - c1[1]) * t,
        c1[2] + (c2[2] - c1[2]) * t,
    )


def blend(dst, src, a: float):
    a = max(0.0, min(1.0, a))
    return (
        dst[0] * (1.0 - a) + src[0] * a,
        dst[1] * (1.0 - a) + src[1] * a,
        dst[2] * (1.0 - a) + src[2] * a,
    )


def rounded_box_sdf(px: float, py: float, cx: float, cy: float, hx: float, hy: float, r: float) -> float:
    dx = abs(px - cx) - hx + r
    dy = abs(py - cy) - hy + r
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r


def point_in_poly(x: float, y: float, poly) -> bool:
    inside = False
    j = len(poly) - 1
    for i in range(len(poly)):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if ((yi > y) != (yj > y)) and (x < (xj - xi) * (y - yi) / ((yj - yi) or 1e-9) + xi):
            inside = not inside
        j = i
    return inside


def cubic(p0, p1, p2, p3, steps=20):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1.0 - t
        pts.append((
            mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0],
            mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1],
        ))
    return pts


WING_A = (
    cubic((58, 96), (92, 64), (152, 64), (194, 94))
    + cubic((194, 94), (160, 88), (122, 94), (96, 116))[1:]
    + [(154, 116), (136, 132), (64, 132)]
    + cubic((64, 132), (54, 132), (48, 106), (58, 96))[1:]
)
WING_B = (
    cubic((198, 160), (164, 192), (104, 192), (62, 162))
    + cubic((62, 162), (96, 168), (134, 162), (160, 140))[1:]
    + [(102, 140), (120, 124), (192, 124)]
    + cubic((192, 124), (202, 124), (208, 150), (198, 160))[1:]
)


def sample_logo(lx: float, ly: float, bg_col):
    t_diag = max(0.0, min(1.0, (lx + ly - 32.0) / 448.0))
    d_outer = rounded_box_sdf(lx, ly, 128.0, 128.0, 120.0, 120.0, 48.0)
    if d_outer > 1.5:
        return bg_col
    cov = max(0.0, min(1.0, 0.5 - d_outer / 3.0))
    col = lerp((19.0, 34.0, 48.0), (8.0, 11.0, 16.0), t_diag)
    d_inner = rounded_box_sdf(lx, ly, 128.0, 128.0, 110.0, 110.0, 38.0)
    rim_t = max(0.0, min(1.0, (d_inner + 1.5) / 3.0))
    if rim_t > 0:
        col = blend(col, lerp((91.0, 200.0, 232.0), (39.0, 110.0, 136.0), t_diag), rim_t)
    if point_in_poly(lx, ly, WING_A):
        col = lerp((165.0, 232.0, 250.0), (91.0, 200.0, 232.0), (lx - 56.0) / 140.0)
    elif point_in_poly(lx, ly, WING_B):
        col = lerp((91.0, 200.0, 232.0), (39.0, 110.0, 136.0), (200.0 - lx) / 140.0)
    dc = math.hypot(lx - 128.0, ly - 128.0)
    if dc <= 11.0:
        col = (217.0, 174.0, 85.0) if (dc <= 3.8 or dc >= 7.2) else (8.0, 11.0, 16.0)
    return blend(bg_col, col, cov)


def render_sidebar(path: str, w: int, h: int) -> None:
    rows = []
    logo_size = w * 0.56
    logo_x0 = (w - logo_size) * 0.5
    logo_y0 = h * 0.16
    scale = 256.0 / logo_size
    for y in range(h):
        row = bytearray(w * 3)
        ty = y / max(1, h - 1)
        for x in range(w):
            tx = x / max(1, w - 1)
            bg = lerp((13.0, 18.0, 27.0), (8.0, 11.0, 16.0), ty * 0.7 + tx * 0.3)
            # Sutil aura ciano no topo + linha lateral direita
            dist_glow = math.hypot((x - w * 0.5) / w, (y - h * 0.25) / h)
            if dist_glow < 0.6:
                bg = blend(bg, (91.0, 200.0, 232.0), (1.0 - dist_glow / 0.6) * 0.09)
            # Padrao sutil de arcos Seigaiha
            wave = abs(math.sin((x + y * 0.4) * 0.12))
            if wave > 0.985:
                bg = blend(bg, (166.0, 180.0, 200.0), 0.05)
            # Logo centralizada
            if logo_x0 <= x < logo_x0 + logo_size and logo_y0 <= y < logo_y0 + logo_size:
                bg = sample_logo((x - logo_x0) * scale, (y - logo_y0) * scale, bg)
            # Barrinha dourada decorativa na parte inferior
            if int(h * 0.84) <= y <= int(h * 0.84) + max(2, h // 150) and int(w * 0.26) <= x <= int(w * 0.74):
                bg = (217.0, 174.0, 85.0)
            if x >= w - 1:
                bg = (34.0, 45.0, 63.0)
            idx = x * 3
            row[idx] = int(max(0, min(255, round(bg[2]))))
            row[idx + 1] = int(max(0, min(255, round(bg[1]))))
            row[idx + 2] = int(max(0, min(255, round(bg[0]))))
        rows.append(row)
    write_bmp24(path, w, h, rows)


def render_small(path: str, w: int, h: int) -> None:
    rows = []
    size = min(w, h) * 0.86
    x0 = (w - size) * 0.5
    y0 = (h - size) * 0.5
    scale = 256.0 / size
    for y in range(h):
        row = bytearray(w * 3)
        for x in range(w):
            bg = (13.0, 18.0, 27.0)
            if x0 <= x < x0 + size and y0 <= y < y0 + size:
                bg = sample_logo((x - x0) * scale, (y - y0) * scale, bg)
            idx = x * 3
            row[idx] = int(max(0, min(255, round(bg[2]))))
            row[idx + 1] = int(max(0, min(255, round(bg[1]))))
            row[idx + 2] = int(max(0, min(255, round(bg[0]))))
        rows.append(row)
    write_bmp24(path, w, h, rows)


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    render_sidebar(os.path.join(OUT_DIR, "wizard-sidebar.bmp"), 164, 314)
    render_sidebar(os.path.join(OUT_DIR, "wizard-sidebar-200.bmp"), 328, 628)
    render_small(os.path.join(OUT_DIR, "wizard-small.bmp"), 55, 58)
    render_small(os.path.join(OUT_DIR, "wizard-small-200.bmp"), 110, 116)
    print("Generated wizard BMP art in", OUT_DIR)


if __name__ == "__main__":
    main()
