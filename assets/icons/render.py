"""Renders Aside's A1 app icon (transparent background, dual-layer drop shadow) into PNGs and Windows .ico.

Pure Python stdlib (no Pillow/Cairo needed): matches `assets/icons/aside-icon.svg` analytically
with rounded-rect SDF supersampling and separable Gaussian drop shadows.
"""

from __future__ import annotations

import math
import os
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TAURI_ICONS = ROOT / "host" / "apps" / "aside-settings" / "icons"
OUT_ASSETS = Path(__file__).resolve().parent


def write_png(path: Path, w: int, h: int, rgba: bytes) -> None:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = w * 4
    for y in range(h):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")
    path.write_bytes(png)


def write_ico(path: Path, images: list[tuple[int, bytes]]) -> None:
    # PNG-compressed ICO entries (standard since Windows Vista; lossless alpha at every size).
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = bytearray()
    payload = bytearray()
    for size, png_bytes in images:
        dim = 0 if size >= 256 else size
        entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png_bytes), offset))
        payload.extend(png_bytes)
        offset += len(png_bytes)
    path.write_bytes(header + entries + payload)


def sd_rounded_box(px: float, py: float, x0: float, y0: float, w: float, h: float, r: float) -> float:
    cx, cy = x0 + w * 0.5, y0 + h * 0.5
    bx, by = w * 0.5 - r, h * 0.5 - r
    qx = abs(px - cx) - bx
    qy = abs(py - cy) - by
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r


def gaussian_kernel(sigma: float) -> list[float]:
    rad = max(1, int(math.ceil(sigma * 3.0)))
    k = [math.exp(-0.5 * (i / sigma) ** 2) for i in range(-rad, rad + 1)]
    s = sum(k)
    return [v / s for v in k]


def blur_alpha(alpha: list[float], w: int, h: int, sigma: float) -> list[float]:
    k = gaussian_kernel(sigma)
    rad = len(k) // 2
    tmp = [0.0] * (w * h)
    for y in range(h):
        row = y * w
        for x in range(w):
            acc = 0.0
            for i, kv in enumerate(k):
                sx = x + i - rad
                if 0 <= sx < w:
                    acc += alpha[row + sx] * kv
            tmp[row + x] = acc
    out = [0.0] * (w * h)
    for y in range(h):
        for x in range(w):
            acc = 0.0
            for i, kv in enumerate(k):
                sy = y + i - rad
                if 0 <= sy < h:
                    acc += tmp[sy * w + x] * kv
            out[y * w + x] = acc
    return out


def blend_over(dst: list[float], idx: int, r: float, g: float, b: float, a: float) -> None:
    if a <= 0.0:
        return
    dr, dg, db, da = dst[idx], dst[idx + 1], dst[idx + 2], dst[idx + 3]
    inv = 1.0 - a
    dst[idx] = r * a + dr * inv
    dst[idx + 1] = g * a + dg * inv
    dst[idx + 2] = b * a + db * inv
    dst[idx + 3] = a + da * inv


def lerp_rgb(c1: tuple[int, int, int], c2: tuple[int, int, int], t: float) -> tuple[float, float, float]:
    t = max(0.0, min(1.0, t))
    return (
        (c1[0] + (c2[0] - c1[0]) * t) / 255.0,
        (c1[1] + (c2[1] - c1[1]) * t) / 255.0,
        (c1[2] + (c2[2] - c1[2]) * t) / 255.0,
    )


def render_master(size: int = 256) -> list[float]:
    """Renders premultiplied-RGBA float canvas at `size x size` matching aside-icon.svg (128x128 space)."""
    s = size / 128.0
    canvas = [0.0] * (size * size * 4)  # premultiplied floats

    def draw_shape(
        x0: float,
        y0: float,
        w: float,
        h: float,
        r: float,
        c1: tuple[int, int, int],
        c2: tuple[int, int, int],
        gx_ratio: float,
        stroke_rgb: tuple[int, int, int],
        stroke_alpha: float,
        stroke_w: float,
        shadows: list[tuple[float, float, float]],  # (dy, sigma, opacity)
        inner_bar: tuple[float, float, float, float, float, tuple[int, int, int], float] | None = None,
    ) -> None:
        # 1. Shape alpha mask for shadows
        mask = [0.0] * (size * size)
        for py in range(size):
            vy = (py + 0.5) / s
            row = py * size
            for px in range(size):
                vx = (px + 0.5) / s
                d = sd_rounded_box(vx, vy, x0, y0, w, h, r)
                mask[row + px] = max(0.0, min(1.0, 0.5 - d * s))

        # 2. Drop shadows (#07150E)
        sr, sg, sb = 7 / 255.0, 21 / 255.0, 14 / 255.0
        for dy_v, sigma_v, op in shadows:
            blurred = blur_alpha(mask, size, size, sigma_v * s)
            shift_y = int(round(dy_v * s))
            for py in range(size):
                sy = py - shift_y
                if sy < 0 or sy >= size:
                    continue
                srow = sy * size
                drow = py * size
                for px in range(size):
                    a = blurred[srow + px] * op
                    if a > 1e-4:
                        blend_over(canvas, (drow + px) * 4, sr, sg, sb, a)

        # 3. Shape fill + inner stroke (3x3 supersampled)
        sub_n = 3
        inv_sub = 1.0 / (sub_n * sub_n)
        st_r, st_g, st_b = stroke_rgb[0] / 255.0, stroke_rgb[1] / 255.0, stroke_rgb[2] / 255.0
        # Linear gradient vector from (x0, y0) to (x0 + w*gx_ratio, y0 + h)
        dx_g, dy_g = w * gx_ratio, h
        g_len2 = dx_g * dx_g + dy_g * dy_g

        ix0 = max(0, int(math.floor((x0 - 2) * s)))
        iy0 = max(0, int(math.floor((y0 - 2) * s)))
        ix1 = min(size, int(math.ceil((x0 + w + 2) * s)))
        iy1 = min(size, int(math.ceil((y0 + h + 2) * s)))

        for py in range(iy0, iy1):
            for px in range(ix0, ix1):
                ar = ag = ab = aa = 0.0
                for sy in range(sub_n):
                    vy = (py + (sy + 0.5) / sub_n) / s
                    for sx in range(sub_n):
                        vx = (px + (sx + 0.5) / sub_n) / s
                        d = sd_rounded_box(vx, vy, x0, y0, w, h, r)
                        if d <= 0.0:
                            t = ((vx - x0) * dx_g + (vy - y0) * dy_g) / g_len2
                            fr, fg, fb = lerp_rgb(c1, c2, t)
                            # Inner stroke of width `stroke_w` along the inside edge
                            if -d <= stroke_w:
                                fr = st_r * stroke_alpha + fr * (1.0 - stroke_alpha)
                                fg = st_g * stroke_alpha + fg * (1.0 - stroke_alpha)
                                fb = st_b * stroke_alpha + fb * (1.0 - stroke_alpha)
                            if inner_bar is not None:
                                bx, by, bw, bh, br, bc, ba = inner_bar
                                if sd_rounded_box(vx, vy, bx, by, bw, bh, br) <= 0.0:
                                    fr = (bc[0] / 255.0) * ba + fr * (1.0 - ba)
                                    fg = (bc[1] / 255.0) * ba + fg * (1.0 - ba)
                                    fb = (bc[2] / 255.0) * ba + fb * (1.0 - ba)
                            ar += fr
                            ag += fg
                            ab += fb
                            aa += 1.0
                if aa > 0.0:
                    a = aa * inv_sub
                    # Unpremultiply sample average for blend_over
                    blend_over(canvas, (py * size + px) * 4, ar / aa, ag / aa, ab / aa, a)

    # Primary display: x=8, y=22, w=72, h=84, rx=13
    draw_shape(
        8.0, 22.0, 72.0, 84.0, 13.0,
        (0x3B, 0xC1, 0x77), (0x22, 0x87, 0x51), 0.4,
        (255, 255, 255), 0.38, 1.5,
        [(2.0, 2.0, 0.16), (8.0, 6.5, 0.24)],
    )
    # Secondary tablet display: x=86, y=42, w=34, h=64, rx=9.5 + bottom pill
    draw_shape(
        86.0, 42.0, 34.0, 64.0, 9.5,
        (0xFF, 0xFF, 0xFF), (0xD8, 0xF3, 0xE4), 0.5,
        (0x22, 0x87, 0x51), 0.22, 1.5,
        [(2.0, 1.8, 0.18), (7.0, 5.5, 0.26)],
        inner_bar=(97.5, 98.5, 11.0, 2.4, 1.2, (0x2E, 0xA0, 0x62), 0.72),
    )
    return canvas


def to_rgba_bytes(canvas: list[float], w: int, h: int) -> bytes:
    out = bytearray(w * h * 4)
    for i in range(0, w * h * 4, 4):
        a = max(0.0, min(1.0, canvas[i + 3]))
        if a > 1e-6:
            r = max(0.0, min(1.0, canvas[i] / a))
            g = max(0.0, min(1.0, canvas[i + 1] / a))
            b = max(0.0, min(1.0, canvas[i + 2] / a))
            out[i] = int(round(r * 255.0))
            out[i + 1] = int(round(g * 255.0))
            out[i + 2] = int(round(b * 255.0))
            out[i + 3] = int(round(a * 255.0))
    return bytes(out)


def downsample(src: list[float], sw: int, dw: int) -> list[float]:
    """Box/area filter downsample on premultiplied RGBA float canvas."""
    if sw == dw:
        return src
    scale = sw / dw
    dst = [0.0] * (dw * dw * 4)
    for dy in range(dw):
        y0, y1 = dy * scale, (dy + 1) * scale
        iy0, iy1 = int(math.floor(y0)), int(math.ceil(y1))
        for dx in range(dw):
            x0, x1 = dx * scale, (dx + 1) * scale
            ix0, ix1 = int(math.floor(x0)), int(math.ceil(x1))
            ar = ag = ab = aa = area = 0.0
            for sy in range(max(0, iy0), min(sw, iy1)):
                wy = min(y1, sy + 1.0) - max(y0, float(sy))
                srow = sy * sw
                for sx in range(max(0, ix0), min(sw, ix1)):
                    wx = min(x1, sx + 1.0) - max(x0, float(sx))
                    w = wx * wy
                    idx = (srow + sx) * 4
                    ar += src[idx] * w
                    ag += src[idx + 1] * w
                    ab += src[idx + 2] * w
                    aa += src[idx + 3] * w
                    area += w
            o = (dy * dw + dx) * 4
            if area > 0.0:
                dst[o] = ar / area
                dst[o + 1] = ag / area
                dst[o + 2] = ab / area
                dst[o + 3] = aa / area
    return dst


def main() -> None:
    master = render_master(256)

    def png_at(sz: int) -> bytes:
        c = downsample(master, 256, sz)
        rgba = to_rgba_bytes(c, sz, sz)
        tmp = OUT_ASSETS / f"_tmp_{sz}.png"
        write_png(tmp, sz, sz, rgba)
        data = tmp.read_bytes()
        tmp.unlink()
        return data

    # Standard PNGs for Tauri & assets
    png256 = png_at(256)
    png128 = png_at(128)
    png32 = png_at(32)

    (OUT_ASSETS / "aside-icon-256.png").write_bytes(png256)
    (TAURI_ICONS / "icon.png").write_bytes(png256)
    (TAURI_ICONS / "128x128@2x.png").write_bytes(png256)
    (TAURI_ICONS / "128x128.png").write_bytes(png128)
    (TAURI_ICONS / "32x32.png").write_bytes(png32)
    (ROOT / "host" / "apps" / "aside-settings" / "app-icon.png").write_bytes(png256)

    ico_entries = [(sz, png_at(sz)) for sz in (16, 24, 32, 48, 64, 128, 256)]
    write_ico(TAURI_ICONS / "icon.ico", ico_entries)
    write_ico(OUT_ASSETS / "aside-icon.ico", ico_entries)
    print("Generated PNGs and multi-size ICOs successfully.")


if __name__ == "__main__":
    main()
