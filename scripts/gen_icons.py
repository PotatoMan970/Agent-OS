#!/usr/bin/env python3
"""Generate the Agent OS PWA icons without external image libraries.

The mark is an orbit around a warm core: a single control point with a ring of
work around it. Each pixel uses analytic anti-aliasing, so no supersampling or
Pillow install is required.
"""

from __future__ import annotations

import math
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ICON_DIR = ROOT / "apps" / "web" / "public" / "icons"

BG = (11, 17, 24)
RING_DIM = (43, 70, 80)
TEAL = (98, 230, 197)
AMBER = (245, 184, 107)
AMBER_DEEP = (224, 150, 70)


def smoothstep(edge0: float, edge1: float, value: float) -> float:
    if edge0 == edge1:
        return 1.0 if value >= edge1 else 0.0
    t = max(0.0, min(1.0, (value - edge0) / (edge1 - edge0)))
    return t * t * (3.0 - 2.0 * t)


def ring_coverage(distance: float, radius: float, width: float) -> float:
    # Full coverage inside radius +/- half width, fading over one pixel.
    return smoothstep(radius + width / 2 + 0.5, radius + width / 2 - 0.5, distance) * smoothstep(
        radius - width / 2 - 0.5, radius - width / 2 + 0.5, distance
    )


def blend(base: tuple[float, float, float], color: tuple[int, int, int], alpha: float) -> tuple[float, float, float]:
    alpha = max(0.0, min(1.0, alpha))
    return (
        base[0] * (1 - alpha) + color[0] * alpha,
        base[1] * (1 - alpha) + color[1] * alpha,
        base[2] * (1 - alpha) + color[2] * alpha,
    )


def sample(x: float, y: float, size: int) -> tuple[int, int, int]:
    # Normalized coordinates: -1..1, origin at the icon centre.
    nx = (x + 0.5) / size * 2 - 1
    ny = (y + 0.5) / size * 2 - 1
    distance = math.hypot(nx, ny)
    px = 1.0 / size * 2  # one pixel in normalized units

    color = (float(BG[0]), float(BG[1]), float(BG[2]))

    # Soft centre glow, then an inner dim ring, then the teal orbit.
    color = blend(color, (18, 36, 44), 0.55 * smoothstep(0.62, 0.0, distance))
    color = blend(color, RING_DIM, 0.85 * ring_coverage(distance, 0.25, 0.022 * 2))

    # Open orbit: skip a wedge on the lower-left so the mark has motion.
    angle = math.atan2(ny, nx)
    gap = 0.85  # radians
    gap_centre = math.radians(135)
    gap_distance = abs((angle - gap_centre + math.pi) % (2 * math.pi) - math.pi)
    orbit_alpha = ring_coverage(distance, 0.36, 0.036)
    if gap_distance < gap / 2 - 0.05:
        orbit_alpha = 0.0
    elif gap_distance < gap / 2 + 0.05 and orbit_alpha > 0:
        # Soften both cut ends.
        edge = (gap / 2 + 0.05 - gap_distance) / 0.10
        orbit_alpha *= 1.0 - edge
    color = blend(color, TEAL, orbit_alpha)

    # Orbit node on the upper-right of the ring.
    node_x, node_y = 0.42, -0.20
    node_alpha = smoothstep(0.072 + px, 0.072 - px, math.hypot(nx - node_x, ny - node_y))
    color = blend(color, TEAL, node_alpha)

    # Warm core.
    core_alpha = smoothstep(0.155 + px, 0.155 - px, distance)
    t = smoothstep(0.0, 0.155, distance)
    core = (
        AMBER[0] * (1 - t) + AMBER_DEEP[0] * t,
        AMBER[1] * (1 - t) + AMBER_DEEP[1] * t,
        AMBER[2] * (1 - t) + AMBER_DEEP[2] * t,
    )
    color = blend(color, core, core_alpha)

    return tuple(max(0, min(255, round(channel))) for channel in color)


def make_png(size: int) -> bytes:
    rows = bytearray()
    for y in range(size):
        rows.append(0)  # filter type: None
        for x in range(size):
            rows.extend(sample(x, y, size))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)  # 8-bit RGB
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )


def main() -> None:
    ICON_DIR.mkdir(parents=True, exist_ok=True)
    for name, size in (
        ("icon-192.png", 192),
        ("icon-512.png", 512),
        ("apple-touch-icon.png", 180),
    ):
        target = ICON_DIR / name
        target.write_bytes(make_png(size))
        print(f"wrote {target.relative_to(ROOT)} ({target.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
