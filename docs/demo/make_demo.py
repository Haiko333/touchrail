#!/usr/bin/env python3
"""Render the touchrail demo: docs/demo.mp4 (full, technical) and docs/demo.gif (README).

Each frame is an SVG rendered with rsvg-convert, then assembled with ffmpeg.
Needs: python3, rsvg-convert (librsvg), ffmpeg, the Noto Sans and JetBrains Mono fonts.
    python3 docs/demo/make_demo.py
"""

import math
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

W, H = 1280, 720
FPS = 30
DOCS = Path(__file__).resolve().parent.parent

BG = "#0c0e14"
CARD = "#141823"
CARD_EDGE = "#262d3d"
PAD = "#1a1f2b"
RAIL = "#7aa2ff"
GREEN = "#5ee6a8"
AMBER = "#ffc66d"
VIOLET = "#c49bff"
TEXT = "#e9edf5"
MUTED = "#8b94a7"
DIM = "#4a5266"

SANS = "Noto Sans"
MONO = "JetBrainsMono Nerd Font"

# Pad proportions: 149 x 97 mm, the Asus Zenbook S16 touchrail was built on.
PAD_RATIO = 97 / 149
RAIL_W = 0.08
DEAD = 0.10


# --- timeline ------------------------------------------------------------------------

SCENES = [
    ("title", 2.6),
    ("pipeline", 7.0),
    ("slider", 7.5),
    ("pointer", 4.5),
    ("gestures", 9.0),
    ("apps", 8.0),
    ("config", 7.0),
    ("frames", 6.5),
    ("end", 3.2),
]
STARTS = {}
_t = 0.0
for _name, _d in SCENES:
    STARTS[_name] = (_t, _t + _d)
    _t += _d
TOTAL = _t
GIF_SCENES = ("slider", "pointer", "gestures", "apps", "config")
# Real captures of `touchrail config`, taken with a demo config (see docs/demo/README.md).
SHOTS = ("config-en.png", "config-fr.png")


def ease(t):
    t = min(max(t, 0.0), 1.0)
    return 4 * t * t * t if t < 0.5 else 1 - (-2 * t + 2) ** 3 / 2


def clamp01(t):
    return min(max(t, 0.0), 1.0)


def fade(p, d, inn=0.35, out=0.35):
    """1 inside a scene of duration d at progress p, ramping at both ends (seconds)."""
    t = p * d
    return clamp01(min(t / inn, (d - t) / out))


# --- svg helpers ---------------------------------------------------------------------

def esc(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def text(x, y, s, size, color=TEXT, weight=400, anchor="start", family=SANS, op=1.0):
    return (
        f'<text x="{x:.1f}" y="{y:.1f}" font-family="{family}" font-size="{size}" '
        f'font-weight="{weight}" fill="{color}" text-anchor="{anchor}" '
        f'opacity="{op:.3f}">{esc(s)}</text>'
    )


def rect(x, y, w, h, r, fill, stroke=None, sw=1.5, op=1.0):
    s = f' stroke="{stroke}" stroke-width="{sw}"' if stroke else ""
    return (
        f'<rect x="{x:.1f}" y="{y:.1f}" width="{w:.1f}" height="{h:.1f}" rx="{r}" '
        f'fill="{fill}"{s} opacity="{op:.3f}"/>'
    )


def card(x, y, w, h, label=None, op=1.0):
    out = rect(x, y, w, h, 16, CARD, CARD_EDGE, 1.5, op)
    if label:
        out += text(x + 18, y + 28, label, 13, MUTED, 500, family=MONO, op=op)
    return out


def caption(title, sub, op):
    return text(W / 2, 58, title, 30, TEXT, 700, "middle", op=op) + text(
        W / 2, 90, sub, 16, MUTED, 400, "middle", MONO, op
    )


def finger(x, y, op, pressed=1.0, r=16):
    r = r * (0.92 + 0.08 * pressed)
    return (
        f'<g opacity="{op:.3f}">'
        f'<circle cx="{x:.1f}" cy="{y + 4:.1f}" r="{r + 3:.1f}" fill="#000" opacity="0.4"/>'
        f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{r:.1f}" fill="#f4f6fb" opacity="0.94"/>'
        f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{r * 0.45:.1f}" fill="#dde3f0"/></g>'
    )


def polyline(points, color, width, op, dash=None):
    if len(points) < 2 or op <= 0:
        return ""
    d = "M" + " L".join(f"{x:.1f},{y:.1f}" for x, y in points)
    dash = f' stroke-dasharray="{dash}"' if dash else ""
    return (
        f'<path d="{d}" fill="none" stroke="{color}" stroke-width="{width}" '
        f'stroke-linecap="round" stroke-linejoin="round" opacity="{op:.3f}"{dash}/>'
    )


def arrow(x1, y1, x2, y2, color, op, width=2.5):
    ang = math.atan2(y2 - y1, x2 - x1)
    hx, hy = x2 - 10 * math.cos(ang), y2 - 10 * math.sin(ang)
    l = (hx - 6 * math.sin(ang), hy + 6 * math.cos(ang))
    r = (hx + 6 * math.sin(ang), hy - 6 * math.cos(ang))
    return polyline([(x1, y1), (hx, hy)], color, width, op) + (
        f'<path d="M{x2:.1f},{y2:.1f} L{l[0]:.1f},{l[1]:.1f} L{r[0]:.1f},{r[1]:.1f} Z" '
        f'fill="{color}" opacity="{op:.3f}"/>'
    )


def badge(x, y, label, color, op):
    w = 11 + len(label) * 8.4
    return (
        f'<g opacity="{op:.3f}">'
        + rect(x, y, w + 14, 26, 13, color, op=0.16)
        + rect(x, y, w + 14, 26, 13, "none", color, 1.2)
        + f'<circle cx="{x + 13}" cy="{y + 13}" r="4" fill="{color}"/>'
        + text(x + 23, y + 18, label, 13, color, 600, family=MONO)
        + "</g>"
    )


class Pad:
    """A touchpad drawn at (x, y) with width w; coordinates in fractions of its surface."""

    def __init__(self, x, y, w):
        self.x, self.y, self.w, self.h = x, y, w, w * PAD_RATIO

    def at(self, fx, fy):
        return self.x + fx * self.w, self.y + fy * self.h

    def draw(self, glow=None, op=1.0, top_rail=False, corners=()):
        glow = glow or {}
        out = [
            rect(self.x - 18, self.y - 18, self.w + 36, self.h + 36, 22, "#11141c", op=op),
            rect(self.x, self.y, self.w, self.h, 14, PAD, CARD_EDGE, 2, op),
        ]
        rails = [("left", 0), ("right", 1)] + ([("top", 2)] if top_rail else [])
        for side, _ in rails:
            g = glow.get(side, 0.0)
            if side == "top":
                x0, y0 = self.x + self.w * DEAD, self.y
                w, h = self.w * (1 - 2 * DEAD), self.h * 0.06
            else:
                x0 = self.x if side == "left" else self.x + self.w * (1 - RAIL_W)
                y0, w, h = self.y + self.h * DEAD, self.w * RAIL_W, self.h * (1 - 2 * DEAD)
            out.append(rect(x0, y0, w, h, 6, RAIL, op=op * (0.10 + 0.32 * g)))
            if side == "left":
                out.append(polyline([(x0 + 3, y0 + 6), (x0 + 3, y0 + h - 6)], RAIL, 3, op * (0.35 + 0.65 * g)))
            elif side == "right":
                out.append(polyline([(x0 + w - 3, y0 + 6), (x0 + w - 3, y0 + h - 6)], RAIL, 3, op * (0.35 + 0.65 * g)))
            else:
                out.append(polyline([(x0 + 6, y0 + 3), (x0 + w - 6, y0 + 3)], RAIL, 3, op * (0.35 + 0.65 * g)))
        for c, g in corners:
            cx = self.x if "left" in c else self.x + self.w * (1 - DEAD)
            cy = self.y if "top" in c else self.y + self.h * (1 - DEAD)
            out.append(rect(cx, cy, self.w * DEAD, self.h * DEAD, 8, VIOLET, op=op * (0.12 + 0.35 * g)))
        return "".join(out)


def speaker(x, y, s, color, muted=False):
    waves = (
        '<path d="M6,-5 q4,5 0,10" fill="none" stroke-width="2" stroke-linecap="round"/>'
        '<path d="M9,-9 q8,9 0,18" fill="none" stroke-width="2" stroke-linecap="round"/>'
    )
    cross = '<path d="M6,-5 l9,10 M15,-5 l-9,10" stroke-width="2.2" stroke-linecap="round"/>'
    return (
        f'<g transform="translate({x},{y}) scale({s})" fill="{color}" stroke="{color}">'
        '<path d="M-9,-4 h5 l7,-6 v20 l-7,-6 h-5 z" stroke="none"/>'
        + (cross if muted else waves)
        + "</g>"
    )


def mic(x, y, s, color, muted=False):
    slash = '<path d="M-9,-11 L9,11" stroke-width="2.4" stroke-linecap="round"/>' if muted else ""
    return (
        f'<g transform="translate({x},{y}) scale({s})" stroke="{color}" fill="none" stroke-width="2.2" '
        'stroke-linecap="round"><rect x="-4" y="-11" width="8" height="14" rx="4" '
        f'fill="{color}" stroke="none"/><path d="M-8,0 a8,8 0 0 0 16,0 M0,8 v5"/>{slash}</g>'
    )


def play(x, y, s, color):
    return (
        f'<g transform="translate({x},{y}) scale({s})" fill="{color}">'
        '<path d="M-7,-9 L9,0 L-7,9 Z"/><rect x="11" y="-9" width="3.5" height="18" rx="1"/>'
        '<rect x="17" y="-9" width="3.5" height="18" rx="1"/></g>'
    )


def grid_icon(x, y, s, color):
    cells = "".join(
        f'<rect x="{-11 + (i % 3) * 8}" y="{-11 + (i // 3) * 8}" width="6" height="6" rx="1.5"/>'
        for i in range(9)
    )
    return f'<g transform="translate({x},{y}) scale({s})" fill="{color}">{cells}</g>'


def osd(cx, cy, icon, value, op, label=None):
    if op <= 0:
        return ""
    w, h = 260, 56
    x, y = cx - w / 2, cy - h / 2
    bar_x, bar_w = x + 58, w - 124
    out = (
        f'<g opacity="{op:.3f}">'
        + rect(x, y, w, h, 28, "#222a3b", "#323c54", 1.5)
        + icon(x + 30, cy, 1.05, TEXT)
    )
    if value is None:
        out += text(x + 58, cy + 6, label, 16, TEXT, 600, family=MONO)
    else:
        out += rect(bar_x, cy - 4, bar_w, 8, 4, "#3a4459")
        out += rect(bar_x, cy - 4, bar_w * value / 100, 8, 4, RAIL)
        out += text(x + w - 20, cy + 6, f"{value:.0f}%", 16, TEXT, 600, "end", MONO)
    return out + "</g>"


def desktop(x, y, w, h, inner, op):
    dots = "".join(
        f'<circle cx="{x + 18 + i * 15}" cy="{y + 14}" r="4.5" fill="{c}" opacity="{op:.3f}"/>'
        for i, c in enumerate(("#ff6b6b", "#ffd166", "#06d6a0"))
    )
    return (
        card(x, y, w, h, op=op)
        + rect(x, y, w, 28, 16, "#1b2131", op=op)
        + rect(x, y + 14, w, 14, 0, "#1b2131", op=op)
        + dots
        + text(x + w - 16, y + 19, "desktop", 12, MUTED, 400, "end", MONO, op)
        + f'<g opacity="{op:.3f}">{inner}</g>'
    )


def cursor(x, y, op):
    return (
        f'<g transform="translate({x:.1f},{y:.1f})" opacity="{op:.3f}">'
        '<path d="M0,0 L0,19 L5,14 L9,23 L12,22 L8,13 L15,13 Z" fill="#fff" '
        'stroke="#0c0e14" stroke-width="1.5" stroke-linejoin="round"/></g>'
    )


def log_panel(x, y, w, h, lines, op):
    """lines: list of (text, color); the newest at the bottom."""
    out = [card(x, y, w, h, "touchrail --debug", op)]
    rows = int((h - 44) // 20)
    for i, (s, c) in enumerate(lines[-rows:]):
        out.append(text(x + 18, y + 54 + i * 20, s, 13, c, 400, family=MONO, op=op))
    return "".join(out)


STATES = ["Idle", "Pending", "Active", "Passthrough"]


def state_machine(x, y, w, h, current, op, note=""):
    out = [card(x, y, w, h, "gesture state", op)]
    pos = {
        "Idle": (x + w / 2, y + 74),
        "Pending": (x + w / 2, y + 154),
        "Active": (x + w * 0.27, y + 240),
        "Passthrough": (x + w * 0.73, y + 240),
    }
    edges = [("Idle", "Pending"), ("Pending", "Active"), ("Pending", "Passthrough"),
             ("Idle", "Passthrough")]
    for a, b in edges:
        (x1, y1), (x2, y2) = pos[a], pos[b]
        if a == "Idle" and b == "Passthrough":
            out.append(polyline([(x1 + 62, y1), (x + w * 0.73, y1), (x2, y2 - 22)], DIM, 2, op, "4 5"))
            continue
        dy = 22 if y2 > y1 else 0
        out.append(arrow(x1, y1 + dy, x2, y2 - 22, DIM, op, 2))
    for name, (cx, cy) in pos.items():
        on = name == current
        color = {"Pending": AMBER, "Active": RAIL, "Passthrough": GREEN}.get(name, TEXT)
        bw = 128
        out.append(rect(cx - bw / 2, cy - 20, bw, 40, 20,
                        color if on else "#1c2230", color if on else CARD_EDGE, 1.5,
                        op * (0.22 if on else 1.0)))
        if on:
            out.append(rect(cx - bw / 2, cy - 20, bw, 40, 20, "none", color, 2, op))
        out.append(text(cx, cy + 6, name, 15, color if on else MUTED, 600 if on else 400, "middle", MONO, op))
    if note:
        out.append(text(x + w / 2, y + h - 20, note, 13, MUTED, 400, "middle", MONO, op))
    return "".join(out)


# --- scenes --------------------------------------------------------------------------

def scene_title(p, d):
    a = fade(p, d, 0.4, 0.4)
    rise = 12 * (1 - ease(p * 2))
    return (
        text(W / 2, H / 2 - 10 + rise, "touchrail", 84, TEXT, 700, "middle", op=a)
        + text(W / 2, H / 2 + 42 + rise, "touchpad edges become sliders, on any Linux desktop",
               20, MUTED, 400, "middle", MONO, a)
        + polyline([(W / 2 - 90, H / 2 + 74), (W / 2 + 90, H / 2 + 74)], RAIL, 3, a * ease(p * 1.6))
    )


def scene_pipeline(p, d):
    a = fade(p, d)
    second = p >= 0.5
    title = "How it works"
    sub = ("an ordinary touch: mirrored frame by frame" if not second
           else "a touch on a rail: held back and turned into actions")
    out = [caption(title, sub, a)]
    bw, bh, gap, y = 196, 92, 46, 250
    x0 = (W - (5 * bw + 4 * gap)) / 2
    boxes = [
        ("touchpad", "/dev/input/event12", MUTED),
        ("touchrail", "exclusive grab", RAIL),
        ("virtual touchpad", "uinput clone", MUTED),
        ("libinput", "pointer, clicks, scroll", MUTED),
        ("compositor", "KDE · GNOME · Hyprland", MUTED),
    ]
    centers = []
    for i, (name, sub2, col) in enumerate(boxes):
        bx = x0 + i * (bw + gap)
        hl = i == 1
        out.append(rect(bx, y, bw, bh, 14, CARD, RAIL if hl else CARD_EDGE, 2 if hl else 1.5, a))
        out.append(text(bx + bw / 2, y + 40, name, 18, TEXT, 700 if hl else 600, "middle", op=a))
        out.append(text(bx + bw / 2, y + 66, sub2, 12.5, col, 400, "middle", MONO, a))
        centers.append((bx, bx + bw))
    for i in range(4):
        out.append(arrow(centers[i][1] + 6, y + bh / 2, centers[i + 1][0] - 6, y + bh / 2, DIM, a))
    # Actions branch under touchrail.
    ax, ay = centers[1][0], y + bh + 110
    act_op = a * clamp01((p - 0.45) * 6)
    out.append(arrow((centers[1][0] + centers[1][1]) / 2, y + bh + 6,
                     (centers[1][0] + centers[1][1]) / 2, ay - 6, AMBER, act_op))
    out.append(rect(ax - 40, ay, bw + 80, 84, 14, CARD, AMBER, 2, act_op))
    out.append(text(ax + bw / 2, ay + 36, "actions", 18, TEXT, 700, "middle", op=act_op))
    out.append(text(ax + bw / 2, ay + 60, "media keys · wpctl · hyprctl", 12.5, AMBER, 400, "middle", MONO, act_op))

    # Event dots: SYN frames travelling along the chain.
    lp = (p % 0.5) * 2
    for k in range(6):
        t = (lp * 2.2 + k * 0.22) % 1.2
        if t > 1:
            continue
        if not second:
            seg = t * 4
            i, f = int(seg), seg - int(seg)
            if i >= 4:
                continue
            x = centers[i][1] + 6 + (centers[i + 1][0] - 6 - centers[i][1] - 6) * f
            out.append(f'<circle cx="{x:.1f}" cy="{y + bh / 2:.1f}" r="6" fill="{GREEN}" opacity="{a:.3f}"/>')
        else:
            if t < 0.5:
                f = t * 2
                x = centers[0][1] + 6 + (centers[1][0] - 12 - centers[0][1]) * f
                out.append(f'<circle cx="{x:.1f}" cy="{y + bh / 2:.1f}" r="6" fill="{AMBER}" opacity="{a:.3f}"/>')
            else:
                f = (t - 0.5) * 2
                cx = (centers[1][0] + centers[1][1]) / 2
                yy = y + bh + 6 + (ay - 12 - y - bh) * f
                out.append(f'<circle cx="{cx:.1f}" cy="{yy:.1f}" r="6" fill="{AMBER}" opacity="{a:.3f}"/>')
    legend_y = 640
    out.append(badge(W / 2 - 300, legend_y, "forwarded to the desktop", GREEN, a))
    out.append(badge(W / 2 + 40, legend_y, "held back on a rail", AMBER, a * clamp01((p - 0.45) * 6)))
    return "".join(out)


def debug_line(ms, fx, fy, zone, phase):
    return f"[{ms:>7}ms] slot0 x={fx * 100:5.1f}% y={fy * 100:5.1f}% zone={zone:<5} | {phase}"


def scene_slider(p, d):
    a = fade(p, d)
    out = [caption("Slide along the left edge", "the finger never reaches the desktop: no cursor jump", a)]
    pad = Pad(70, 175, 400)
    land, end = 0.14, 0.78
    s = ease((p - land) / (end - land))
    y_from, y_to = 0.74, 0.22
    fy = y_from + (y_to - y_from) * s
    fx = RAIL_W / 2
    travel = abs(fy - y_from)
    touching = land - 0.05 < p < 0.9
    steps = 0 if travel < 0.03 else 1 + int((travel - 0.03) / 0.04)
    if not touching:
        state = "Idle"
    elif travel < 0.03:
        state = "Pending"
    else:
        state = "Active"
    out.append(pad.draw({"left": 1.0 if state == "Active" else 0.4 if touching else 0.0}, a))
    if touching:
        pts = [pad.at(fx, y_from + (fy - y_from) * k / 20) for k in range(21)]
        out.append(polyline(pts, RAIL, 6, a * 0.35 * clamp01(travel * 30)))
        out.append(finger(*pad.at(fx, fy), a * clamp01((p - land + 0.05) * 12)))
        out.append(badge(pad.x, pad.y + pad.h + 34, "held back · not sent to the desktop", AMBER, a))
    out.append(state_machine(530, 130, 320, 330, state, a, "threshold 3% · step 4%"))
    value = min(100, 30 + 5 * steps)
    out.append(desktop(890, 130, 330, 330,
                       osd(890 + 165, 130 + 270, speaker, value, a * (1.0 if steps else 0.35)), a))
    # Debug log.
    lines = []
    t0 = 104210
    n = int(clamp01((p - land) / (0.9 - land)) * 26)
    last_steps = 0
    for k in range(n):
        q = land + (0.9 - land) * k / 26
        sk = ease((q - land) / (end - land))
        yk = y_from + (y_to - y_from) * sk
        tr = abs(yk - y_from)
        st = 0 if tr < 0.03 else 1 + int((tr - 0.03) / 0.04)
        ms = t0 + int(k * 38)
        if q > 0.88:
            lines.append((f"[{ms:>7}ms] idle", MUTED))
            break
        ph = "pending (hidden)" if tr < 0.03 else "active (hidden)"
        lines.append((debug_line(ms, fx, yk, "left", ph), TEXT if tr >= 0.03 else AMBER))
        if st > last_steps:
            lines.append((f"[{ms:>7}ms] step up on left  → presses KEY_VOLUMEUP", RAIL))
            last_steps = st
    out.append(log_panel(70, 520, 1150, 170, lines, a))
    return "".join(out)


def scene_pointer(p, d):
    a = fade(p, d)
    out = [caption("Everywhere else, a normal touchpad", "pointer, clicks, two-finger scroll and gestures untouched", a)]
    pad = Pad(70, 175, 400)
    s = ease((p - 0.1) / 0.75)
    fx = 0.3 + 0.42 * s
    fy = 0.65 - 0.32 * math.sin(math.pi * s) + 0.05 * s
    touching = 0.06 < p < 0.92
    out.append(pad.draw({}, a))
    state = "Passthrough" if touching else "Idle"
    if touching:
        pts = []
        for k in range(31):
            sk = s * k / 30
            pts.append(pad.at(0.3 + 0.42 * sk, 0.65 - 0.32 * math.sin(math.pi * sk) + 0.05 * sk))
        out.append(polyline(pts, GREEN, 6, a * 0.35))
        out.append(finger(*pad.at(fx, fy), a))
        out.append(badge(pad.x, pad.y + pad.h + 34, "forwarded as is, frame by frame", GREEN, a))
    out.append(state_machine(530, 130, 320, 330, state, a, "no rail under the finger"))
    cx = 890 + 40 + (330 - 80) * fx
    cy = 130 + 50 + (330 - 90) * fy
    out.append(desktop(890, 130, 330, 330, cursor(cx, cy, 1.0 if touching else 0.6), a))
    lines = []
    n = int(clamp01((p - 0.08) / 0.84) * 18)
    for k in range(n):
        q = 0.08 + 0.84 * k / 18
        sk = ease((q - 0.1) / 0.75)
        lines.append((debug_line(118430 + k * 41, 0.3 + 0.42 * sk,
                                 0.65 - 0.32 * math.sin(math.pi * sk) + 0.05 * sk, "-", "passthrough"), GREEN))
    out.append(log_panel(70, 520, 1150, 170, lines, a))
    return "".join(out)


def scene_gestures(p, d):
    a = fade(p, d)
    out = [caption("More than sliders", "taps, holds, inward swipes and corners, each bound to an action", a)]
    seg = 1 / 4
    cards = [
        ("tap on a rail", "tap = \"mute\""),
        ("hold 0.6 s", "hold = \"mic_mute\""),
        ("swipe in from a rail", "swipe_in = \"…\""),
        ("tap in a corner", "[[corner]] tap = \"play_pause\""),
    ]
    cw, ch, gx, gy = 560, 250, 40, 24
    x0, y0 = (W - 2 * cw - gx) / 2, 120
    for i, (title, cfg) in enumerate(cards):
        x = x0 + (i % 2) * (cw + gx)
        y = y0 + (i // 2) * (ch + gy)
        lp = clamp01((p - i * seg) / seg)
        active = i * seg <= p < (i + 1) * seg
        done = p >= (i + 1) * seg
        hl = 1.0 if active else 0.55
        out.append(rect(x, y, cw, ch, 16, CARD, RAIL if active else CARD_EDGE, 2 if active else 1.5, a))
        out.append(text(x + 22, y + 36, title, 19, TEXT, 700, op=a * hl))
        out.append(text(x + 22, y + 62, cfg, 13.5, RAIL, 400, family=MONO, op=a * hl))
        pad = Pad(x + 26, y + 86, 210)
        corner_g = 1.0 if (i == 3 and active and 0.2 < lp < 0.55) else 0.0
        out.append(pad.draw({"left": 0.9 if active and i < 3 and 0.2 < lp < 0.7 else 0.0},
                            a * hl, corners=[("top-left", corner_g)] if i == 3 else ()))
        ox, oy = x + 410, y + 160
        if i == 0:
            on = 0.2 < lp < 0.35
            if active and on:
                out.append(finger(*pad.at(0.04, 0.5), a, r=11))
            fired = (active and lp >= 0.35) or done
            out.append(osd(ox, oy, lambda X, Y, S, C: speaker(X, Y, S, C, fired), None,
                           a * (1.0 if fired else 0.3), "muted" if fired else "sound on"))
        elif i == 1:
            hold = clamp01((lp - 0.15) / 0.5)
            if active and 0.15 < lp < 0.8:
                fx, fy = pad.at(0.04, 0.5)
                out.append(finger(fx, fy, a, r=11))
                circ = 2 * math.pi * 20
                out.append(f'<circle cx="{fx:.1f}" cy="{fy:.1f}" r="20" fill="none" stroke="{AMBER}" '
                           f'stroke-width="3" stroke-dasharray="{circ * hold:.1f} {circ:.1f}" '
                           f'transform="rotate(-90 {fx:.1f} {fy:.1f})" opacity="{a:.3f}"/>')
            fired = (active and lp >= 0.65) or done
            out.append(osd(ox, oy, lambda X, Y, S, C: mic(X, Y, S, C, fired), None,
                           a * (1.0 if fired else 0.3), "mic muted" if fired else "mic on"))
        elif i == 2:
            s = ease((lp - 0.2) / 0.25)
            if active and 0.2 < lp < 0.6:
                pts = [pad.at(0.03 + 0.4 * s * k / 10, 0.5) for k in range(11)]
                out.append(polyline(pts, RAIL, 5, a * 0.5))
                out.append(finger(*pad.at(0.03 + 0.4 * s, 0.5), a, r=11))
            fired = (active and lp >= 0.45) or done
            out.append(osd(ox, oy, grid_icon, None, a * (1.0 if fired else 0.3),
                           "launcher" if fired else "…"))
        else:
            on = 0.2 < lp < 0.35
            if active and on:
                out.append(finger(*pad.at(0.05, 0.07), a, r=11))
            fired = (active and lp >= 0.35) or done
            out.append(osd(ox, oy, play, None, a * (1.0 if fired else 0.3),
                           "playing" if fired else "paused"))
    return "".join(out)


APP_CFG = [
    ("[[zone]]", MUTED),
    ('edge = "left"', TEXT),
    ('app = "mpv"', GREEN),
    ("to_percent = 50.0", TEXT),
    ('cmd_up = "playerctl position 5+"', TEXT),
    ('cmd_down = "playerctl position 5-"', TEXT),
]


def window(x, y, w, h, name, focused, op):
    edge = RAIL if focused else CARD_EDGE
    return (
        rect(x, y, w, h, 10, "#1b2131", edge, 2.5 if focused else 1.2, op)
        + text(x + 12, y + 22, name, 13, TEXT if focused else MUTED, 600, family=MONO, op=op)
        + (text(x + w - 12, y + 22, "focused", 11, RAIL, 500, "end", MONO, op) if focused else "")
    )


def scene_apps(p, d):
    """The same slide twice: Firefox focused, then mpv. The mpv rail wins only for mpv."""
    a = fade(p, d)
    out = [caption("One rail, per app", "a rail with app = \"mpv\" replaces the others while mpv has the focus", a)]
    mpv = p >= 0.5
    q = (p - (0.5 if mpv else 0.0)) / 0.5
    land, end, lift = 0.18, 0.72, 0.86
    s = ease((q - land) / (end - land))
    y_from, y_to = 0.44, 0.14
    fy = y_from + (y_to - y_from) * s
    fx = RAIL_W / 2
    travel = abs(fy - y_from)
    touching = land - 0.06 < q < lift
    steps = 0 if travel < 0.03 else 1 + int((travel - 0.03) / 0.04)
    pad = Pad(70, 175, 400)
    out.append(pad.draw({"left": 0.0 if mpv else (1.0 if touching else 0.0)}, a))
    # The mpv rail: top half of the left edge, lit while mpv has the focus.
    x0, y0 = pad.x, pad.y + pad.h * DEAD
    mh = pad.h * (0.5 - DEAD)
    on = 1.0 if mpv else 0.25
    out.append(rect(x0, y0, pad.w * RAIL_W, mh, 6, GREEN, op=a * on * (0.25 + 0.35 * touching)))
    out.append(rect(x0, y0, pad.w * RAIL_W, mh, 6, "none", GREEN, 2, a * on))
    out.append(text(x0 + pad.w * RAIL_W + 12, y0 + 20, "mpv", 14, GREEN, 600, family=MONO, op=a * on))
    if touching:
        color = GREEN if mpv else RAIL
        pts = [pad.at(fx, y_from + (fy - y_from) * k / 20) for k in range(21)]
        out.append(polyline(pts, color, 6, a * 0.35 * clamp01(travel * 30)))
        out.append(finger(*pad.at(fx, fy), a * clamp01((q - land + 0.06) * 12)))
    out.append(badge(pad.x, pad.y + pad.h + 34,
                     "mpv focused · mpv rail" if mpv else "firefox focused · rail for every app",
                     GREEN if mpv else RAIL, a))
    # The config that does it.
    cx, cy = 530, 130
    out.append(card(cx, cy, 320, 330, "config.toml", a))
    for i, (line, col) in enumerate(APP_CFG):
        out.append(text(cx + 20, cy + 70 + i * 26, line, 13, col, 400, family=MONO, op=a))
    out.append(text(cx + 20, cy + 250, "focus asked of the compositor", 12, MUTED, 400, family=MONO, op=a))
    out.append(text(cx + 20, cy + 270, "only when a finger lands here:", 12, MUTED, 400, family=MONO, op=a))
    out.append(text(cx + 20, cy + 295, "Hyprland · Sway · niri", 13, GREEN, 500, family=MONO, op=a))
    # The desktop: two windows, one focused, and what the slide did.
    dx, dy = 890, 130
    inner = (window(dx + 16, dy + 44, 140, 150, "firefox", not mpv, 1.0)
             + window(dx + 174, dy + 44, 140, 150, "mpv", mpv, 1.0))
    if mpv:
        inner += osd(dx + 165, dy + 270, play, None, 1.0 if steps else 0.35,
                     f"seek +{5 * steps} s" if steps else "0:42")
    else:
        inner += osd(dx + 165, dy + 270, speaker, min(100, 30 + 5 * steps), 1.0 if steps else 0.35)
    out.append(desktop(dx, dy, 330, 330, inner, a))
    # Debug log for both slides.
    lines = []
    for half, app in ((0, "firefox"), (1, "mpv")):
        if half and not mpv:
            break
        qq = 1.0 if half < int(mpv) else q
        if qq < land - 0.06:
            continue
        ms = 204310 + half * 4000
        rail = "every app" if half == 0 else "mpv"
        lines.append((f"[{ms:>7}ms] finger on left · focused app: {app} → rail for {rail}", AMBER))
        n = 0 if qq < land else int(clamp01((qq - land) / (end - land)) * 30)
        last = 0
        for k in range(1, n + 1):
            tr = abs((y_to - y_from) * ease(k / 30))
            st = 1 + int((tr - 0.03) / 0.04) if tr >= 0.03 else 0
            if st > last:
                what = "runs `playerctl position 5+`" if half else "presses KEY_VOLUMEUP"
                lines.append((f"[{ms + 12 * k:>7}ms] step up on left  → {what}", GREEN if half else RAIL))
                last = st
    out.append(log_panel(70, 520, 1150, 170, lines, a))
    return "".join(out)


FRAME_REAL = [("BTN_LEFT", "1"), ("SYN_REPORT", "")]
FRAME_VIRTUAL = [
    ("ABS_MT_SLOT", "0", AMBER),
    ("ABS_MT_TRACKING_ID", "7", AMBER),
    ("ABS_MT_POSITION_X", "214", AMBER),
    ("ABS_MT_POSITION_Y", "2830", AMBER),
    ("BTN_TOUCH", "1", AMBER),
    ("BTN_TOOL_FINGER", "1", AMBER),
    ("BTN_LEFT", "1", RAIL),
    ("SYN_REPORT", "", MUTED),
]


def scene_config(p, d):
    a = fade(p, d)
    out = [caption("Configure it in a page",
                   "touchrail config · rails for every app, or for one · English or French", a)]
    w = 860
    h = w * 900 / 1440
    x, y = (W - w) / 2, 112
    zoom = 1 + 0.035 * ease(p)
    cx, cy = x + w / 2, y + h / 2
    fr = clamp01((p - 0.48) / 0.12)
    clip = (f'<clipPath id="shot"><rect x="{x}" y="{y}" width="{w}" height="{h:.1f}" rx="14"/>'
            '</clipPath>')
    img = lambda href, op: (
        f'<image href="{href}" x="{x}" y="{y}" width="{w}" height="{h:.1f}" '
        f'preserveAspectRatio="xMidYMid slice" opacity="{op:.3f}"/>')
    out.append(f'<defs>{clip}</defs>')
    out.append(rect(x - 1, y - 1, w + 2, h + 2, 15, "none", CARD_EDGE, 2, a))
    out.append(
        f'<g clip-path="url(#shot)" opacity="{a:.3f}">'
        f'<g transform="translate({cx} {cy}) scale({zoom:.4f}) translate({-cx} {-cy})">'
        + img(SHOTS[0], 1) + img(SHOTS[1], fr) + "</g></g>")
    for i, (label, on) in enumerate((("EN", fr < 0.5), ("FR", fr >= 0.5))):
        bx = x + w - 96 + i * 44
        out.append(rect(bx, y + h + 14, 38, 26, 13, RAIL if on else "#1c2230", CARD_EDGE, 1.2, a))
        out.append(text(bx + 19, y + h + 32, label, 13, BG if on else MUTED, 700, "middle", MONO, a))
    out.append(text(x, y + h + 32, "see your rails · pick an action · apply: the daemon reloads",
                    14, MUTED, 400, family=MONO, op=a))
    return "".join(out)


def scene_frames(p, d):
    a = fade(p, d)
    out = [caption("Clicks stay exact",
                   "a click while a finger is held back: one frame, finger first", a)]
    pad = Pad(70, 190, 360)
    out.append(pad.draw({"left": 0.6}, a))
    fx, fy = pad.at(0.04, 0.62)
    click = p > 0.22
    out.append(finger(fx, fy, a, 1.0 if not click else 0.6))
    if click:
        ring = clamp01((p - 0.22) * 6)
        out.append(f'<circle cx="{fx:.1f}" cy="{fy:.1f}" r="{18 + 22 * ring:.1f}" fill="none" '
                   f'stroke="{TEXT}" stroke-width="2" opacity="{a * (1 - ring):.3f}"/>')
        out.append(text(fx + 34, fy + 5, "click", 15, TEXT, 600, family=MONO, op=a))
    # Real device frame.
    x1, y1 = 500, 150
    out.append(card(x1, y1, 300, 160, "real touchpad → touchrail", a))
    for i, (name, val) in enumerate(FRAME_REAL):
        op = a * clamp01((p - 0.25 - i * 0.04) * 10)
        out.append(text(x1 + 22, y1 + 70 + i * 28, name, 16, TEXT if val else MUTED, 500, family=MONO, op=op))
        out.append(text(x1 + 278, y1 + 70 + i * 28, val, 16, TEXT, 600, "end", MONO, op))
    out.append(text(x1 + 22, y1 + 140, "the held finger was never sent", 12.5, AMBER, 400, family=MONO,
                    op=a * clamp01((p - 0.3) * 8)))
    # Virtual device frame.
    x2, y2 = 850, 150
    out.append(card(x2, y2, 370, 350, "touchrail → virtual touchpad", a))
    for i, (name, val, col) in enumerate(FRAME_VIRTUAL):
        op = a * clamp01((p - 0.38 - i * 0.045) * 10)
        out.append(text(x2 + 34, y2 + 70 + i * 30, name, 16, col, 500, family=MONO, op=op))
        out.append(text(x2 + 348, y2 + 70 + i * 30, val, 16, col, 600, "end", MONO, op))
    br = a * clamp01((p - 0.75) * 8)
    out.append(polyline([(x2 + 26, y2 + 52), (x2 + 18, y2 + 52), (x2 + 18, y2 + 225), (x2 + 26, y2 + 225)],
                        AMBER, 2, br))
    out.append(text(x2 + 18, y2 + 326, "↑ finger revealed, before BTN_LEFT", 13.5, AMBER, 600,
                    family=MONO, op=br))
    out.append(arrow(800, 230, 846, 230, DIM, a))
    out.append(text(W / 2, 560, "libinput sees the finger down before the button, in the same SYN frame,",
                    16, MUTED, 400, "middle", MONO, br))
    out.append(text(W / 2, 586, "so clickpad soft buttons (right click bottom-right) pick the right button.",
                    16, MUTED, 400, "middle", MONO, br))
    out.append(text(W / 2, 640, "covered by unit tests · tested on real hardware", 14, GREEN, 500,
                    "middle", MONO, br))
    return "".join(out)


def scene_end(p, d):
    a = fade(p, d, 0.4, 0.02)
    chips = ["KDE Plasma", "GNOME", "Hyprland", "Sway", "niri"]
    out = [text(W / 2, H / 2 - 40, "touchrail", 80, TEXT, 700, "middle", op=a),
           text(W / 2, H / 2 + 10, "github.com/Haiko333/touchrail", 22, RAIL, 500, "middle", MONO, a)]
    widths = [len(c) * 10 + 36 for c in chips]
    x = W / 2 - (sum(widths) + 14 * (len(chips) - 1)) / 2
    for c, w in zip(chips, widths):
        out.append(rect(x, H / 2 + 50, w, 34, 17, "#1c2230", CARD_EDGE, 1.5, a))
        out.append(text(x + w / 2, H / 2 + 72, c, 15, TEXT, 500, "middle", op=a))
        x += w + 14
    out.append(text(W / 2, H / 2 + 130, "Rust · evdev · uinput · MIT", 15, MUTED, 400, "middle", MONO, a))
    return "".join(out)


RENDER = {
    "title": scene_title,
    "pipeline": scene_pipeline,
    "slider": scene_slider,
    "pointer": scene_pointer,
    "gestures": scene_gestures,
    "apps": scene_apps,
    "config": scene_config,
    "frames": scene_frames,
    "end": scene_end,
}


def frame(t):
    body = ""
    for name, (s, e) in STARTS.items():
        if s <= t < e:
            body = RENDER[name]((t - s) / (e - s), e - s)
    dots = "".join(
        f'<circle cx="{x}" cy="{y}" r="1" fill="#1a1f2c"/>'
        for x in range(20, W, 40) for y in range(20, H, 40)
    )
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}">'
        f'<rect width="{W}" height="{H}" fill="{BG}"/>{dots}{body}</svg>'
    )


def main():
    for tool in ("rsvg-convert", "ffmpeg"):
        if not shutil.which(tool):
            sys.exit(f"missing tool: {tool}")
    only = sys.argv[1:]  # optional: times in seconds to render as PNG previews
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        # The frames refer to the captures by name, next to them.
        for shot in SHOTS:
            shutil.copy(Path(__file__).with_name(shot), tmp / shot)

        def render(i, t, out):
            svg = tmp / f"f{i:05d}.svg"
            svg.write_text(frame(t))
            subprocess.run(["rsvg-convert", str(svg), "-o", str(out)], check=True)

        if only:
            for i, t in enumerate(only):
                out = Path(f"preview-{t}.png").resolve()
                render(i, float(t), out)
                print(out)
            return
        n = int(TOTAL * FPS)
        with ThreadPoolExecutor() as pool:
            list(pool.map(lambda i: render(i, i / FPS, tmp / f"f{i:05d}.png"), range(n)))
        frames = str(tmp / "f%05d.png")
        ff = ["ffmpeg", "-loglevel", "error", "-y", "-framerate", str(FPS), "-i", frames]
        subprocess.run(
            ff + ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "20", "-preset", "slow",
                  "-movflags", "+faststart", str(DOCS / "demo.mp4")],
            check=True,
        )
        g0 = STARTS[GIF_SCENES[0]][0]
        g1 = STARTS[GIF_SCENES[-1]][1]
        gif_filter = (
            f"trim=start={g0}:end={g1},setpts=PTS-STARTPTS,fps=15,scale=800:-1:flags=lanczos,"
            "split[a][b];[a]palettegen=max_colors=128:stats_mode=diff[p];"
            "[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle"
        )
        subprocess.run(ff + ["-vf", gif_filter, str(DOCS / "demo.gif")], check=True)
    for name in ("demo.mp4", "demo.gif"):
        print(f"{DOCS / name}: {(DOCS / name).stat().st_size / 1024:.0f} KiB")


if __name__ == "__main__":
    main()
