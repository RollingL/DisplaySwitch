#!/usr/bin/env python3
"""Draws the Windows tray icons in the style of the app icon.

    python3 packaging/icons/make_icons.py

The app icon is a dark rounded tile holding a white monitor whose screen is
half blue, half green. It has a margin, as app icons do; in the tray, where
an icon is 16 points, that margin made the monitor too small to read. These
tray icons are the same drawing with the margin taken out: the tile fills
the canvas and the monitor nearly fills the tile.

Writes src-tauri/icons/tray-windows/tray-N.png for each size the tray shows
icons at. Every size is drawn large and averaged down, so the small ones
stay crisp. The app icons themselves and the macOS menu bar icon are not
made here. No dependencies beyond the standard library.
"""
import os
import struct
import zlib

TILE = (31, 41, 55, 255)
FRAME = (243, 244, 246, 255)
BLUE = (56, 189, 248, 255)
GREEN = (52, 211, 153, 255)
CLEAR = (0, 0, 0, 0)


def rounded(u, v, x0, y0, x1, y1, r):
    if not (x0 <= u < x1 and y0 <= v < y1):
        return False
    cx = min(max(u, x0 + r), x1 - r)
    cy = min(max(v, y0 + r), y1 - r)
    return (u - cx) ** 2 + (v - cy) ** 2 <= r * r


def colour(u, v):
    """The drawing's colour at (u, v) in the unit square."""
    if not rounded(u, v, 0.0, 0.0, 1.0, 1.0, 0.20):
        return CLEAR
    if rounded(u, v, 0.17, 0.22, 0.83, 0.59, 0.02):
        return BLUE if u < 0.5 else GREEN
    monitor = rounded(u, v, 0.09, 0.14, 0.91, 0.67, 0.07)
    stand = (0.43 <= u < 0.57 and 0.67 <= v < 0.79) or rounded(u, v, 0.27, 0.77, 0.73, 0.86, 0.03)
    return FRAME if (monitor or stand) else TILE


def render(size, samples=8):
    """PNG bytes of the drawing at `size` px."""
    rows = []
    for y in range(size):
        row = bytearray([0])
        for x in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(samples):
                for sx in range(samples):
                    r, g, b, a = colour((x + (sx + 0.5) / samples) / size, (y + (sy + 0.5) / samples) / size)
                    acc[0] += r * a
                    acc[1] += g * a
                    acc[2] += b * a
                    acc[3] += a
            alpha = acc[3] / (samples * samples)
            rgb = [round(c / acc[3]) if acc[3] else 0 for c in acc[:3]]
            row += bytes(rgb + [round(alpha)])
        rows.append(bytes(row))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(b"".join(rows), 9))
        + chunk(b"IEND", b"")
    )


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    out_dir = os.path.join(here, "..", "..", "src-tauri", "icons", "tray-windows")
    os.makedirs(out_dir, exist_ok=True)
    for size in (16, 20, 24, 32, 48):
        with open(os.path.join(out_dir, f"tray-{size}.png"), "wb") as out:
            out.write(render(size))
    return render


if __name__ == "__main__":
    main()
