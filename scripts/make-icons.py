"""Gera icon.png (256x256) e icon.ico (16/32/48/64/128/256) para o Kaze Link usando apenas stdlib Python."""
import math
import os
import struct
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT_DIR = os.path.join(ROOT, "resources", "branding")


def encode_png(width: int, height: int, rgba: bytes) -> bytes:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")


def rounded_box_sdf(px: float, py: float, cx: float, cy: float, hx: float, hy: float, r: float) -> float:
    dx = abs(px - cx) - hx + r
    dy = abs(py - cy) - hy + r
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r


def lerp_color(c1, c2, t: float):
    t = max(0.0, min(1.0, t))
    return (
        c1[0] + (c2[0] - c1[0]) * t,
        c1[1] + (c2[1] - c1[1]) * t,
        c1[2] + (c2[2] - c1[2]) * t,
    )


def blend(dst, src_rgb, alpha: float):
    a = max(0.0, min(1.0, alpha))
    return (
        dst[0] * (1.0 - a) + src_rgb[0] * a,
        dst[1] * (1.0 - a) + src_rgb[1] * a,
        dst[2] * (1.0 - a) + src_rgb[2] * a,
    )


def point_in_poly(x: float, y: float, poly) -> bool:
    inside = False
    n = len(poly)
    j = n - 1
    for i in range(n):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if ((yi > y) != (yj > y)) and (x < (xj - xi) * (y - yi) / ((yj - yi) or 1e-9) + xi):
            inside = not inside
        j = i
    return inside


def cubic_pts(p0, p1, p2, p3, steps=24):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1.0 - t
        x = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    return pts


WING_A = (
    cubic_pts((58, 96), (92, 64), (152, 64), (194, 94))
    + cubic_pts((194, 94), (160, 88), (122, 94), (96, 116))[1:]
    + [(154, 116), (136, 132), (64, 132)]
    + cubic_pts((64, 132), (54, 132), (48, 106), (58, 96))[1:]
)

WING_B = (
    cubic_pts((198, 160), (164, 192), (104, 192), (62, 162))
    + cubic_pts((62, 162), (96, 168), (134, 162), (160, 140))[1:]
    + [(102, 140), (120, 124), (192, 124)]
    + cubic_pts((192, 124), (202, 124), (208, 150), (198, 160))[1:]
)


def render_icon(size: int, active_dot: bool = False) -> bytes:
    buf = bytearray(size * size * 4)
    scale = 256.0 / size
    aa = 1.0 * scale

    bg_a = (19.0, 34.0, 48.0)
    bg_b = (8.0, 11.0, 16.0)
    rim_a = (91.0, 200.0, 232.0)
    rim_b = (39.0, 110.0, 136.0)
    wing_a1 = (165.0, 232.0, 250.0)
    wing_a2 = (91.0, 200.0, 232.0)
    wing_b1 = (91.0, 200.0, 232.0)
    wing_b2 = (39.0, 110.0, 136.0)
    gold = (217.0, 174.0, 85.0)

    sub = 2  # 2x2 supersampling para bordas suaves mesmo em 16px/32px
    inv_sub = 1.0 / (sub * sub)

    for py in range(size):
        for px in range(size):
            r_acc = g_acc = b_acc = a_acc = 0.0
            for sy in range(sub):
                for sx in range(sub):
                    x = (px + (sx + 0.5) / sub) * scale
                    y = (py + (sy + 0.5) / sub) * scale
                    t_diag = max(0.0, min(1.0, (x + y - 32.0) / 448.0))

                    d_outer = rounded_box_sdf(x, y, 128.0, 128.0, 123.0, 123.0, 53.0)
                    if d_outer > aa:
                        continue
                    cov = max(0.0, min(1.0, 0.5 - d_outer / (2.0 * aa)))

                    d_inner = rounded_box_sdf(x, y, 128.0, 128.0, 113.0, 113.0, 43.0)
                    col = lerp_color(bg_a, bg_b, t_diag)
                    rim_t = max(0.0, min(1.0, (d_inner + aa) / (2.0 * aa)))
                    if rim_t > 0.0:
                        col = blend(col, lerp_color(rim_a, rim_b, t_diag), rim_t)

                    if point_in_poly(x, y, WING_A):
                        wt = (x - 56.0) / 140.0
                        col = lerp_color(wing_a1, wing_a2, wt)
                    elif point_in_poly(x, y, WING_B):
                        wt = (200.0 - x) / 140.0
                        col = lerp_color(wing_b1, wing_b2, wt)

                    dist_c = math.hypot(x - 128.0, y - 128.0)
                    if dist_c <= 11.5:
                        if dist_c <= 3.8:
                            col = gold
                        elif dist_c <= 7.2:
                            col = bg_b
                        else:
                            col = gold

                    if active_dot:
                        dist_dot = math.hypot(x - 208.0, y - 48.0)
                        if dist_dot <= 28.0:
                            col = (61.0, 214.0, 140.0) if dist_dot <= 22.0 else bg_b

                    r_acc += col[0] * cov
                    g_acc += col[1] * cov
                    b_acc += col[2] * cov
                    a_acc += cov

            idx = (py * size + px) * 4
            if a_acc > 0.001:
                buf[idx] = int(max(0, min(255, round(r_acc / a_acc))))
                buf[idx + 1] = int(max(0, min(255, round(g_acc / a_acc))))
                buf[idx + 2] = int(max(0, min(255, round(b_acc / a_acc))))
                buf[idx + 3] = int(max(0, min(255, round(255.0 * a_acc * inv_sub))))

    return bytes(buf)


def build_ico(sizes: list[int], active_dot: bool = False) -> bytes:
    pngs = [(s, encode_png(s, s, render_icon(s, active_dot=active_dot))) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    entries = bytearray()
    payload = bytearray()
    for s, png in pngs:
        dim = 0 if s >= 256 else s
        entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png), offset))
        payload.extend(png)
        offset += len(png)
    return header + bytes(entries) + bytes(payload)


def main():
    os.makedirs(OUT_DIR, exist_ok=True)
    png_256 = encode_png(256, 256, render_icon(256, active_dot=False))
    with open(os.path.join(OUT_DIR, "icon.png"), "wb") as f:
        f.write(png_256)
    with open(os.path.join(OUT_DIR, "icon.ico"), "wb") as f:
        f.write(build_ico([16, 24, 32, 48, 64, 128, 256], active_dot=False))
    with open(os.path.join(OUT_DIR, "tray-idle.ico"), "wb") as f:
        f.write(build_ico([16, 24, 32], active_dot=False))
    with open(os.path.join(OUT_DIR, "tray-active.ico"), "wb") as f:
        f.write(build_ico([16, 24, 32], active_dot=True))
    print("Generated icons in", OUT_DIR)


if __name__ == "__main__":
    main()
