"""Octane UI icon atlas: writes crates/ot-app/src/ui/icons.png (320x64, five 64x64 cells).
Run: python art/icons.py   (needs Pillow).
Cells: 0 Gear (Options), 1 Rounded speech bubble (Show Chat), 2 Chevron < (Go Back),
3 Circular refresh arrow (Refresh), 4 Rounded speech bubble with slash (Hide Chat).
"""
import math
import os
from PIL import Image, ImageDraw

CELL = 64
SS = 8
S = CELL * SS  # 512x512 per cell before LANCZOS downscale
W = (255, 255, 255, 255)
CLEAR = (0, 0, 0, 0)


def new_cell():
    return Image.new("RGBA", (S, S), CLEAR)


def draw_gear():
    im = new_cell()
    d = ImageDraw.Draw(im)
    cx, cy = S / 2.0, S / 2.0
    teeth = 8
    r_outer = S * 0.41
    r_root = S * 0.31
    r_inner = S * 0.145
    tooth_half = math.radians(10.5)
    root_half = math.radians(14.5)

    pts = []
    for i in range(teeth):
        a = i * (2.0 * math.pi / teeth)
        for ang, r in (
            (a - root_half, r_root),
            (a - tooth_half, r_outer),
            (a + tooth_half, r_outer),
            (a + root_half, r_root),
        ):
            pts.append((cx + r * math.cos(ang), cy + r * math.sin(ang)))
    d.polygon(pts, fill=W)
    d.ellipse([cx - r_inner, cy - r_inner, cx + r_inner, cy + r_inner], fill=CLEAR)
    return im


def draw_chat_base(im):
    """Rounded oval speech bubble with bottom-right tail and three dots inside (outline only)."""
    d = ImageDraw.Draw(im)
    stroke = int(S * 0.068)
    # Main rounded ellipse shifted slightly up-left to leave room for the tail
    l, t, r, b = S * 0.10, S * 0.14, S * 0.90, S * 0.78
    # Draw outer filled ellipse, add tail polygon, then carve inner ellipse for clean outline
    d.ellipse([l, t, r, b], fill=W)
    # Smooth tail pointing bottom-right
    tail_outer = [
        (S * 0.64, S * 0.72),
        (S * 0.85, S * 0.87),
        (S * 0.80, S * 0.64),
    ]
    d.polygon(tail_outer, fill=W)
    # Round the tail tip slightly
    tx, ty, tr = S * 0.84, S * 0.855, stroke * 0.38
    d.ellipse([tx - tr, ty - tr, tx + tr, ty + tr], fill=W)

    # Carve inner ellipse
    d.ellipse([l + stroke, t + stroke, r - stroke, b - stroke], fill=CLEAR)
    # Carve inner tail cavity so tail is also outline-only
    tail_inner = [
        (S * 0.66, S * 0.68),
        (S * 0.79, S * 0.79),
        (S * 0.76, S * 0.62),
    ]
    d.polygon(tail_inner, fill=CLEAR)

    # Three centered dots inside the bubble
    cy = (t + b) / 2.0
    cx = (l + r) / 2.0
    dot_r = S * 0.044
    gap = S * 0.145
    for dx in (-gap, 0.0, gap):
        d.ellipse([cx + dx - dot_r, cy - dot_r, cx + dx + dot_r, cy + dot_r], fill=W)


def draw_chat():
    im = new_cell()
    draw_chat_base(im)
    return im


def draw_chat_off():
    im = new_cell()
    draw_chat_base(im)
    d = ImageDraw.Draw(im)
    p0 = (S * 0.15, S * 0.15)
    p1 = (S * 0.85, S * 0.85)
    # Clear a narrow halo under the diagonal slash for crisp contrast
    gap_w = int(S * 0.13)
    d.line([p0, p1], fill=CLEAR, width=gap_w)
    slash_w = int(S * 0.072)
    d.line([p0, p1], fill=W, width=slash_w)
    r = slash_w / 2.0
    for px, py in (p0, p1):
        d.ellipse([px - r, py - r, px + r, py + r], fill=W)
    return im


def draw_back():
    im = new_cell()
    d = ImageDraw.Draw(im)
    stroke = int(S * 0.095)
    p_top = (S * 0.63, S * 0.18)
    p_mid = (S * 0.31, S * 0.50)
    p_bot = (S * 0.63, S * 0.82)
    d.line([p_top, p_mid, p_bot], fill=W, width=stroke, joint="curve")
    r = stroke / 2.0
    for px, py in (p_top, p_mid, p_bot):
        d.ellipse([px - r, py - r, px + r, py + r], fill=W)
    return im


def draw_refresh():
    im = new_cell()
    d = ImageDraw.Draw(im)
    cx, cy = S / 2.0, S / 2.0
    r = S * 0.33
    stroke = int(S * 0.082)
    # Draw ~290-degree clockwise arc leaving a clean gap at top-right
    start_deg = 25.0
    end_deg = 315.0
    steps = 120
    pts = []
    for i in range(steps + 1):
        deg = start_deg + (end_deg - start_deg) * (i / steps)
        rad = math.radians(deg)
        pts.append((cx + r * math.cos(rad), cy + r * math.sin(rad)))
    d.line(pts, fill=W, width=stroke, joint="curve")
    cap_r = stroke / 2.0
    for px, py in (pts[0], pts[-1]):
        d.ellipse([px - cap_r, py - cap_r, px + cap_r, py + cap_r], fill=W)

    # Arrowhead at the end of the arc (315 deg, pointing clockwise / down-right)
    end_rad = math.radians(end_deg)
    ax = cx + r * math.cos(end_rad)
    ay = cy + r * math.sin(end_rad)
    # Tangent vector in clockwise direction: (-sin, cos)
    tx, ty = -math.sin(end_rad), math.cos(end_rad)
    # Outward radial vector: (cos, sin)
    rx, ry = math.cos(end_rad), math.sin(end_rad)
    head_len = S * 0.165
    head_w = S * 0.13
    tip = (ax + tx * head_len * 0.55, ay + ty * head_len * 0.55)
    wing_out = (ax - tx * head_len * 0.55 + rx * head_w, ay - ty * head_len * 0.55 + ry * head_w)
    wing_in = (ax - tx * head_len * 0.55 - rx * head_w * 0.9, ay - ty * head_len * 0.55 - ry * head_w * 0.9)
    d.polygon([tip, wing_out, wing_in], fill=W)
    return im


def build():
    cells = [draw_gear(), draw_chat(), draw_back(), draw_refresh(), draw_chat_off()]
    atlas = Image.new("RGBA", (CELL * len(cells), CELL), CLEAR)
    for i, cell in enumerate(cells):
        atlas.paste(cell.resize((CELL, CELL), Image.LANCZOS), (i * CELL, 0))
    return atlas


if __name__ == "__main__":
    here = os.path.dirname(os.path.abspath(__file__))
    out = os.path.join(here, "..", "crates", "ot-app", "src", "ui", "icons.png")
    build().save(out)
