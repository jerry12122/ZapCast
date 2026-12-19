"""Animated SVG demos for the ZapCast README.

Usage: python3 tools/make_readme_demos.py assets/demos [PREVIEW_DIR]
Writes cast.svg, receive.svg, browser.svg, phone.svg (CSS-animated, loop forever).
With PREVIEW_DIR, also renders PNG snapshots at several times (needs cairosvg).
"""
import os
import random
import sys

FONT = "-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang TC','Microsoft JhengHei','Noto Sans TC','Noto Sans CJK TC','WenQuanYi Zen Hei',sans-serif"
ACC = "#5F67D0"
ACC_SOFT = "#ECEEFB"
BG = "#F6F6F8"
CARD = "#FFFFFF"
LINE = "#E3E4EA"
TXT = "#1D1F24"
MUTED = "#6B7080"
GREEN = "#3FAE7A"
RED = "#E5484D"
W, H = 640, 400


class Scene:
    """Collects animated groups. preview=None -> CSS animation; preview=t -> static snapshot at t."""

    def __init__(self, dur, preview=None):
        self.dur = dur
        self.preview = preview
        self.css = []
        self.n = 0

    def _interp(self, frames, t):
        if t <= frames[0][0]:
            return frames[0][1]
        for (t0, v0), (t1, v1) in zip(frames, frames[1:]):
            if t0 <= t <= t1:
                f = 0 if t1 == t0 else (t - t0) / (t1 - t0)
                if isinstance(v0, tuple):
                    return tuple(a + (b - a) * f for a, b in zip(v0, v1))
                return v0 + (v1 - v0) * f
        return frames[-1][1]

    def _pad(self, frames):
        frames = sorted(frames)
        if frames[0][0] > 0:
            frames.insert(0, (0, frames[0][1]))
        if frames[-1][0] < self.dur:
            frames.append((self.dur, frames[-1][1]))
        return frames

    def g(self, body, op=None, tr=None, ease="ease-in-out"):
        op = self._pad(op) if op else None
        tr = self._pad(tr) if tr else None
        if self.preview is not None:
            attrs = ""
            if op:
                attrs += f' opacity="{self._interp(op, self.preview):.3f}"'
            if tr:
                x, y = self._interp(tr, self.preview)
                attrs += f' transform="translate({x:.1f},{y:.1f})"'
            return f"<g{attrs}>{body}</g>"
        self.n += 1
        name = f"a{self.n}"
        times = sorted({t for t, _ in (op or [])} | {t for t, _ in (tr or [])})
        steps = []
        for t in times:
            props = []
            if op:
                props.append(f"opacity:{self._interp(op, t):.3f}")
            if tr:
                x, y = self._interp(tr, t)
                props.append(f"transform:translate({x:.1f}px,{y:.1f}px)")
            steps.append(f"{t / self.dur * 100:.2f}%{{{';'.join(props)}}}")
        self.css.append(f"@keyframes {name}{{{''.join(steps)}}}")
        self.css.append(f".{name}{{animation:{name} {self.dur}s {ease} infinite}}")
        return f'<g class="{name}">{body}</g>'

    def svg(self, body, label):
        style = ""
        if self.css:
            style = ("<style>" + "".join(self.css) +
                     "@media (prefers-reduced-motion:reduce){g[class]{animation-play-state:paused}}</style>")
        return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" '
                f'role="img" aria-label="{label}" font-family="{FONT}">{style}{body}</svg>')


def show(s, t_in, t_out, fade=0.35):
    """Opacity track: hidden, fade in at t_in, visible, fade out at t_out (t_in may be 0 = visible at start)."""
    if t_in <= 0:
        return [(0, 1), (t_out - fade, 1), (t_out, 0)] if t_out < s.dur else [(0, 1)]
    fr = [(0, 0), (t_in - fade, 0), (t_in, 1)]
    if t_out < s.dur:
        fr += [(t_out - fade, 1), (t_out, 0)]
    return fr


def esc(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def text(x, y, s, size=13, weight=400, fill=TXT, anchor="start"):
    return (f'<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" fill="{fill}" '
            f'text-anchor="{anchor}">{esc(s)}</text>')


def rect(x, y, w, h, r=8, fill=CARD, stroke=None, sw=1):
    st = f' stroke="{stroke}" stroke-width="{sw}"' if stroke else ""
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{fill}"{st}/>'


def pill(cx, y, s, dot=GREEN, w=None, fill="#ECEDF1", size=11.5):
    w = w or (len(s) * size * 0.78 + 34)
    x = cx - w / 2
    out = rect(x, y, w, 22, 11, fill)
    if dot:
        out += f'<circle cx="{x + 13}" cy="{y + 11}" r="3.5" fill="{dot}"/>'
        out += text(x + 22, y + 15, s, size, 400, MUTED)
    else:
        out += text(cx, y + 15, s, size, 400, MUTED, "middle")
    return out


def logo(x, y, size=18):
    r = size / 4.5
    k = size / 18
    return (rect(x, y, size, size, r, "#FFFFFF", LINE) +
            f'<path d="M{x + 5 * k} {y + 6 * k}h{8 * k}a1.5 1.5 0 0 1 1.5 1.5v{4 * k}a1.5 1.5 0 0 1-1.5 1.5h{-3 * k}" '
            f'fill="none" stroke="{ACC}" stroke-width="{1.6 * k}" stroke-linecap="round"/>'
            f'<circle cx="{x + 5.5 * k}" cy="{y + 12.5 * k}" r="{1.3 * k}" fill="#E05FA0"/>')


def window(x, y, w, h, tab, status=None, body=""):
    """App window with title bar. tab: 0 = 投影, 1 = 接收. status: SVG for the centre pill."""
    out = rect(x, y, w, h, 12, BG, LINE)
    out += f'<path d="M{x} {y + 40}h{w}" stroke="{LINE}"/>'
    out += logo(x + 14, y + 11)
    out += text(x + 40, y + 25, "ZapCast", 13, 700)
    out += rect(x + 108, y + 8, 96, 24, 7, "#ECEDF1")
    out += rect(x + 110 + tab * 46, y + 10, 46, 20, 6, "#FFFFFF")
    out += text(x + 133, y + 24, "投影", 11.5, 700 if tab == 0 else 400, TXT if tab == 0 else MUTED, "middle")
    out += text(x + 179, y + 24, "接收", 11.5, 700 if tab == 1 else 400, TXT if tab == 1 else MUTED, "middle")
    for i in range(3):
        out += f'<circle cx="{x + w - 46 + i * 14}" cy="{y + 20}" r="3" fill="#D2D4DC"/>'
    return out + (status or "") + body


def cursor(x=0, y=0):
    return (f'<path transform="translate({x},{y})" d="M0 0L0 17L4.5 13L7.5 20L10.5 18.6L7.6 11.8L13.4 11.6Z" '
            f'fill="#1D1F24" stroke="#FFFFFF" stroke-width="1.4" stroke-linejoin="round"/>')


def tap(x, y):
    return (f'<circle cx="{x}" cy="{y}" r="13" fill="{ACC}" opacity="0.18"/>'
            f'<circle cx="{x}" cy="{y}" r="6" fill="{ACC}" opacity="0.55"/>')


def device_icon(x, y, tv=False, active=False):
    out = rect(x, y, 30, 30, 7, "#FFFFFF" if active else "#F0F1F4", LINE if active else None)
    c = ACC if active else MUTED
    if tv:
        out += (f'<rect x="{x + 8}" y="{y + 10}" width="14" height="10" rx="2" fill="none" stroke="{c}" stroke-width="1.5"/>'
                f'<path d="M{x + 12} {y + 7}l3 3l3-3" fill="none" stroke="{c}" stroke-width="1.5"/>')
    else:
        out += (f'<rect x="{x + 7}" y="{y + 8}" width="16" height="11" rx="2" fill="none" stroke="{c}" stroke-width="1.5"/>'
                f'<path d="M{x + 12} {y + 23}h6M{x + 15} {y + 19}v4" stroke="{c}" stroke-width="1.5"/>')
    return out


def thumb(x, y, w, h, kind="screen"):
    out = rect(x, y, w, h, 7, "#E7E8EE")
    if kind == "screen":
        out += rect(x + w * 0.1, y + h * 0.18, w * 0.8, h * 0.66, 3, "#FFFFFF")
        out += rect(x + w * 0.45, y + h * 0.34, w * 0.4, h * 0.08, 2, "#A8ADE6")
    else:
        out += rect(x + w * 0.14, y + h * 0.14, w * 0.72, h * 0.72, 3, "#FFFFFF")
        for i in range(4):
            out += rect(x + w * 0.22, y + h * (0.28 + i * 0.13), w * (0.5 if i % 2 else 0.56), 2.5, 1, "#DCDDE4")
    return out


def slide_report(x, y, w, h, bars_g=lambda b: b):
    """A report slide: title card + bar chart. bars_g wraps the bars (for animation)."""
    out = rect(x, y, w, h, 0, "#E8E9EE")
    out += rect(x + w * 0.07, y + h * 0.13, w * 0.5, h * 0.7, 6, "#FFFFFF")
    out += text(x + w * 0.11, y + h * 0.27, "第四季業務報告", h * 0.075, 700)
    for i in range(5):
        out += rect(x + w * 0.11, y + h * (0.36 + i * 0.075), w * (0.36 if i % 2 else 0.42), h * 0.022, 1, "#DCDDE4")
    cx, cy, cw, ch = x + w * 0.6, y + h * 0.22, w * 0.32, h * 0.62
    out += rect(cx, cy, cw, ch, 6, "#FFFFFF", LINE)
    vals = [0.35, 0.55, 0.45, 0.72, 0.62, 0.9]
    bw = cw / (len(vals) * 1.6)
    bars = ""
    for i, v in enumerate(vals):
        bh = (ch - 24) * v
        bars += rect(cx + 10 + i * bw * 1.55, cy + ch - 10 - bh, bw, bh, 2, "#8E95E6")
    return out, bars, (cx, cy, cw, ch)


def slide_roadmap(x, y, w, h):
    out = rect(x, y, w, h, 0, "#20232B")
    out += text(x + w * 0.07, y + h * 0.2, "產品路線圖", h * 0.075, 700, "#FFFFFF")
    cols = ["#5F67D0", "#3FAE7A", "#E3A23B"]
    for r in range(3):
        yy = y + h * (0.32 + r * 0.19)
        out += text(x + w * 0.07, yy + h * 0.07, ["設計", "開發", "上線"][r], h * 0.05, 400, "#A3A8B8")
        out += rect(x + w * (0.22 + r * 0.17), yy + h * 0.02, w * 0.36, h * 0.07, 4, cols[r])
    out += f'<path d="M{x + w * 0.22} {y + h * 0.9}H{x + w * 0.93}" stroke="#454A57"/>'
    return out


def qr(x, y, size, seed=7):
    """A decorative QR-like pattern (not a real code)."""
    rnd = random.Random(seed)
    n = 21
    c = size / n
    out = rect(x - 4, y - 4, size + 8, size + 8, 4, "#FFFFFF")
    cells = []
    for i in range(n):
        for j in range(n):
            if (i < 8 and j < 8) or (i < 8 and j > 12) or (i > 12 and j < 8):
                continue
            if rnd.random() < 0.45:
                cells.append(f"M{x + j * c:.2f} {y + i * c:.2f}h{c:.2f}v{c:.2f}h{-c:.2f}z")
    out += f'<path d="{"".join(cells)}" fill="{TXT}"/>'
    for fx, fy in ((0, 0), (14, 0), (0, 14)):
        out += (f'<rect x="{x + fx * c + c / 2:.2f}" y="{y + fy * c + c / 2:.2f}" width="{6 * c:.2f}" height="{6 * c:.2f}" '
                f'fill="none" stroke="{TXT}" stroke-width="{c:.2f}"/>'
                f'<rect x="{x + (fx + 2) * c:.2f}" y="{y + (fy + 2) * c:.2f}" width="{3 * c:.2f}" height="{3 * c:.2f}" fill="{TXT}"/>')
    return out


def phone(x, y, w=150, h=300, body=""):
    out = rect(x, y, w, h, 24, "#1D1F24")
    out += rect(x + 6, y + 6, w - 12, h - 12, 19, "#FFFFFF")
    out += body
    out += rect(x + w / 2 - 22, y + 11, 44, 11, 5.5, "#1D1F24")
    return out


def camera_scene(x, y, w, h):
    """A stylised camera picture: a desk with a mug and a plant."""
    out = rect(x, y, w, h, 0, "#C9B9A3")
    out += rect(x, y + h * 0.62, w, h * 0.38, 0, "#9C7B5B")
    out += rect(x + w * 0.18, y + h * 0.42, w * 0.2, h * 0.26, 4, "#F2F2F2")
    out += f'<path d="M{x + w * 0.38} {y + h * 0.48}a{w * 0.05} {h * 0.06} 0 0 1 0 {h * 0.13}" fill="none" stroke="#F2F2F2" stroke-width="{w * 0.02:.1f}"/>'
    out += rect(x + w * 0.6, y + h * 0.5, w * 0.18, h * 0.18, 3, "#B5643C")
    m = min(w, h)
    px, py = x + w * 0.69, y + h * 0.5
    for i, (dx, dy) in enumerate(((-0.1, -0.16), (0.0, -0.26), (0.1, -0.15), (0.0, -0.1))):
        out += (f'<ellipse cx="{px + m * dx:.1f}" cy="{py + m * dy:.1f}" rx="{m * 0.08:.1f}" ry="{m * 0.11:.1f}" '
                f'fill="{["#4E8A55", "#5FA067", "#3F7848", "#6DB075"][i]}"/>')
    out += rect(x + w * 0.05, y + h * 0.08, w * 0.25, h * 0.2, 3, "#E9E2D6")
    return out


# --------------------------------------------------------------------------- scenes


def cast_svg(preview=None):
    s = Scene(10, preview)
    X, Y = 8, 8
    # picker
    p = ""
    p += pill(320, Y + 9, "這台：Jerry 的筆電", dot="#A3A8B8")
    p += rect(24, 60, 280, 270, 12, CARD, LINE)
    p += text(40, 88, "接收裝置", 14, 700) + text(108, 88, "同一個網路上", 11.5, 400, MUTED)
    rows = [("客廳電視", "192.168.1.20 · 可以投影", True),
            ("書房電腦", "192.168.1.31 · 正在接收別人的投影", False),
            ("會議室螢幕", "192.168.1.45 · 需要輸入 PIN", False)]
    for i, (n, sub, tv) in enumerate(rows):
        yy = 104 + i * 54
        p += rect(36, yy, 256, 46, 9, CARD, LINE)
        p += device_icon(46, yy + 8, tv)
        p += text(86, yy + 20, n, 12.5, 700) + text(86, yy + 36, sub, 10.5, 400, MUTED)
    p += text(40, 316, "找不到裝置？", 11, 400, MUTED) + text(106, 316, "輸入 IP 位址", 11, 400, ACC)
    sel = rect(36, 104, 256, 46, 9, ACC_SOFT, ACC, 1.5) + device_icon(46, 112, True, True)
    sel += text(86, 124, "客廳電視", 12.5, 700) + text(86, 140, "192.168.1.20 · 可以投影", 10.5, 400, MUTED)
    sel += f'<circle cx="274" cy="127" r="8" fill="{ACC}"/><path d="M270 127l3 3l5-5" fill="none" stroke="#fff" stroke-width="1.6"/>'
    p += s.g(sel, op=[(0, 0), (0.85, 0), (1.05, 1), (4.0, 1), (4.4, 0), (10, 0)])
    p += rect(316, 60, 300, 270, 12, CARD, LINE)
    p += text(332, 88, "要投影的畫面", 14, 700)
    p += rect(500, 72, 104, 24, 7, "#ECEDF1") + rect(502, 74, 34, 20, 6, "#FFFFFF")
    p += text(519, 88, "全部", 10.5, 700, TXT, "middle") + text(553, 88, "螢幕", 10.5, 400, MUTED, "middle") + text(587, 88, "視窗", 10.5, 400, MUTED, "middle")
    p += thumb(332, 104, 128, 78) + text(334, 200, "螢幕 1", 12, 700) + text(334, 215, "整個螢幕 · 144 Hz", 10, 400, MUTED)
    p += thumb(474, 104, 128, 78, "doc") + text(476, 200, "簡報.pptx - PowerPoint", 12, 700)
    p += s.g(rect(331, 103, 130, 80, 8, "none", ACC, 2.2), op=[(0, 0), (1.85, 0), (2.05, 1), (4.0, 1), (4.4, 0), (10, 0)])
    p += f'<path d="M332 270H600" stroke="{LINE}"/>'
    p += rect(332, 288, 15, 15, 4, ACC) + '<path d="M335.5 295.5l3 3l5-5.5" fill="none" stroke="#fff" stroke-width="1.6"/>'
    p += text(355, 300, "同時傳送電腦的聲音", 11.5)
    p += rect(200, 344, 240, 36, 10, ACC) + text(320, 367, "投影到 客廳電視", 13, 700, "#FFFFFF", "middle")
    p += s.g(rect(200, 344, 240, 36, 10, "#000000"), op=[(0, 0), (3.05, 0), (3.15, 0.18), (3.45, 0.18), (3.6, 0), (10, 0)])
    out = s.g(p, op=[(0, 1), (4.0, 1), (4.4, 0), (9.6, 0), (10, 1)])

    # casting
    c = pill(320, Y + 9, "投影中 · 客廳電視 · 12:34")
    c += rect(24, 60, 290, 270, 12, CARD, LINE)
    c += text(40, 88, "正在投影到", 14, 700)
    c += rect(38, 100, 262, 56, 10, ACC_SOFT, ACC, 1.5) + device_icon(50, 113, True, True)
    c += text(92, 124, "客廳電視", 14, 700)
    c += f'<circle cx="95" cy="140" r="3" fill="{GREEN}"/>' + text(102, 144, "已連線 12:34 · 192.168.1.20", 10.5, 400, MUTED)
    tiles = [("延遲", 38, 168), ("碼率", 172, 168), ("編碼器", 38, 228), ("掉包", 172, 228)]
    for lbl, tx, ty in tiles:
        c += rect(tx, ty, 128, 52, 8, CARD, LINE) + text(tx + 10, ty + 18, lbl, 10, 400, MUTED)
    c += text(48, 270, "NVENC HEVC", 15, 700)
    va = text(48, 210, "18 ms", 15, 700) + text(182, 210, "24.0 Mbps", 15, 700) + text(182, 270, "0.1%", 15, 700)
    vb = text(48, 210, "17 ms", 15, 700) + text(182, 210, "23.6 Mbps", 15, 700) + text(182, 270, "0.0%", 15, 700)
    flip = 0.12
    c += s.g(va, op=[(0, 1), (6.0, 1), (6 + flip, 0), (8.0, 0), (8 + flip, 1)], ease="linear")
    c += s.g(vb, op=[(0, 0), (6.0, 0), (6 + flip, 1), (8.0, 1), (8 + flip, 0)], ease="linear")
    c += text(40, 312, "畫質會依網路速度自動調整", 10.5, 400, MUTED)
    c += rect(326, 60, 290, 270, 12, CARD, LINE)
    c += text(342, 88, "正在投影的畫面", 14, 700)
    c += thumb(342, 102, 258, 140)
    c += text(342, 264, "螢幕 1", 12, 700) + text(600, 264, "1920 × 1080 · 60 fps", 10.5, 400, MUTED, "end")
    c += f'<path d="M342 282H600" stroke="{LINE}"/>' + text(342, 306, "同時傳送電腦的聲音", 11.5)
    c += pill(574, 293, "開啟", w=50, size=10.5)
    c += rect(220, 344, 200, 36, 10, RED) + text(320, 367, "停止投影", 13, 700, "#FFFFFF", "middle")
    out += s.g(c, op=[(0, 0), (4.0, 0), (4.4, 1), (9.6, 1), (10, 0)])

    cur = s.g(cursor(), tr=[(0, (560, 372)), (0.3, (560, 372)), (0.9, (200, 126)), (1.4, (200, 126)),
                           (1.9, (420, 150)), (2.4, (420, 150)), (3.0, (330, 362)), (10, (330, 362))],
              op=[(0, 0), (0.2, 1), (3.9, 1), (4.2, 0), (9.8, 0), (10, 0)])
    body = window(X, Y, 624, 384, 0, body=out + cur)
    return s.svg(body, "動畫：選接收裝置和要投影的畫面，按下投影後顯示延遲、碼率等即時數據")


def receive_svg(preview=None):
    s = Scene(10, preview)
    X, Y = 8, 8
    st = pill(320, Y + 9, "等待投影")
    st += logo(298, 96, 44)
    st += text(320, 182, "客廳電視", 28, 700, TXT, "middle")
    st += text(320, 208, "192.168.1.20", 12.5, 400, MUTED, "middle")
    st += text(320, 246, "在其他電腦打開 ZapCast，或在 iPhone、Mac 用螢幕鏡像選「客廳電視」", 11.5, 400, MUTED, "middle")
    st += pill(260, 266, "ZapCast 可接收", w=112) + pill(384, 266, "AirPlay 可接收", w=110)
    st += rect(470, 346, 70, 28, 8, CARD, LINE) + text(505, 365, "全螢幕", 11, 400, TXT, "middle")
    st += rect(548, 346, 70, 28, 8, CARD, LINE) + text(583, 365, "PIN 配對", 11, 400, TXT, "middle")
    out = s.g(st, op=[(0, 1), (2.8, 1), (3.2, 0), (9.6, 0), (10, 1)])

    # playing (full window, title bar hidden as in full screen)
    sx, sy, sw, sh = 9, 9, 622, 382
    base, bars, (cx, cy, cw, ch) = slide_report(sx, sy, sw, sh)
    clip = f'<clipPath id="rc"><rect x="{cx}" y="{cy}" width="{cw}" height="{ch - 9}"/></clipPath>'
    grow = s.g(bars, tr=[(0, (0, ch)), (3.3, (0, ch)), (4.3, (0, 0)), (10, (0, 0))])
    v1 = clip + base + f'<g clip-path="url(#rc)">{grow}</g>'
    v1 += pill(120, 22, "來自 Jerry 的筆電 · 1080p · 60 fps", w=200, fill="#FFFFFF")
    v1 += rect(248, 346, 144, 34, 10, "#FFFFFF") + rect(296, 351, 90, 24, 7, RED) + text(341, 367, "結束接收", 11, 700, "#FFFFFF", "middle")
    v1 += f'<rect x="262" y="357" width="12" height="10" rx="2" fill="none" stroke="{MUTED}" stroke-width="1.4"/>'
    out += s.g(f'<g clip-path="url(#win)">{v1}</g>', op=[(0, 0), (2.8, 0), (3.2, 1), (6.2, 1), (6.6, 0), (10, 0)])

    v2 = slide_roadmap(sx, sy, sw, sh)
    v2 += pill(116, 22, "來自 書房電腦 · 1440p · 60 fps", w=190, fill="#FFFFFF")
    out += s.g(f'<g clip-path="url(#win)">{v2}</g>', op=[(0, 0), (6.2, 0), (6.6, 1), (9.6, 1), (10, 0)])

    defs = f'<defs><clipPath id="win"><rect x="8" y="8" width="624" height="384" rx="12"/></clipPath></defs>'
    body = defs + window(X, Y, 624, 384, 1, body=out)
    return s.svg(body, "動畫：接收端待機中，有電腦投過來後全螢幕播放，另一台電腦投過來時自動接手")


def browser_svg(preview=None):
    s = Scene(10, preview)
    # laptop window
    lw = window(8, 34, 420, 332, 0, status=pill(296, 43, "投影中 · 會議室", w=128))
    body = rect(22, 88, 392, 264, 12, CARD, LINE)
    body += text(38, 114, "分享到瀏覽器", 14, 700)
    body += text(38, 134, "同一個網路的手機、平板或電腦，", 11, 400, MUTED)
    body += text(38, 150, "用瀏覽器打開下面的網址就能看「螢幕 1」。", 11, 400, MUTED)
    body += qr(46, 172, 110)
    body += rect(182, 174, 214, 30, 7, "#F0F1F4") + text(192, 194, "http://192.168.1.20:47810", 11, 400, TXT)
    body += text(182, 230, "正在看", 11, 400, MUTED)
    body += s.g(text(182, 254, "0 / 4", 18, 700), op=[(0, 1), (3.6, 1), (3.8, 0), (9.6, 0), (10, 1)])
    body += s.g(text(182, 254, "1 / 4", 18, 700), op=[(0, 0), (3.6, 0), (3.8, 1), (9.6, 1), (10, 0)])
    body += rect(182, 312, 100, 30, 8, CARD, LINE) + text(232, 332, "停止分享", 11.5, 400, TXT, "middle")
    out = lw + body

    px, py, pw, ph = 470, 50, 150, 300
    sx, sy, sw, sh = px + 6, py + 6, pw - 12, ph - 12
    scan = rect(sx, sy, sw, sh, 19, "#111318")
    scan += qr(sx + 34, sy + 100, 70)
    for (cx, cy, dx, dy) in ((sx + 24, sy + 90, 1, 1), (sx + 114, sy + 90, -1, 1), (sx + 24, sy + 180, 1, -1), (sx + 114, sy + 180, -1, -1)):
        scan += f'<path d="M{cx} {cy + 14 * dy}V{cy}H{cx + 14 * dx}" fill="none" stroke="#FFFFFF" stroke-width="2.5"/>'
    scan += s.g(f'<rect x="{sx + 26}" y="{sy + 92}" width="86" height="2" fill="#7CF0B0"/>',
                tr=[(0, (0, 0)), (0.6, (0, 0)), (1.6, (0, 84)), (2.6, (0, 0))], ease="linear")
    scan += text(sx + sw / 2, sy + 232, "對準 QR 碼", 11, 400, "#FFFFFF", "middle")
    connecting = rect(sx, sy, sw, sh, 19, "#FFFFFF") + text(sx + sw / 2, sy + sh / 2, "連線中…", 11, 400, MUTED, "middle")
    watch = rect(sx, sy, sw, sh, 19, "#0E0F12")
    base, bars, _ = slide_report(sx + 4, sy + 104, sw - 8, 78)
    watch += base + bars
    watch += text(sx + sw / 2, sy + 70, "會議室", 12, 700, "#FFFFFF", "middle")
    watch += rect(sx + 14, sy + 210, 52, 24, 7, "#2A2D35") + text(sx + 40, sy + 226, "開聲音", 10, 400, "#FFFFFF", "middle")
    watch += rect(sx + 72, sy + 210, 52, 24, 7, "#2A2D35") + text(sx + 98, sy + 226, "全螢幕", 10, 400, "#FFFFFF", "middle")
    screen = s.g(scan, op=[(0, 1), (2.6, 1), (2.8, 0), (9.6, 0), (10, 1)])
    screen += s.g(connecting, op=[(0, 0), (2.6, 0), (2.8, 1), (3.4, 1), (3.6, 0), (10, 0)])
    screen += s.g(watch, op=[(0, 0), (3.4, 0), (3.7, 1), (9.6, 1), (10, 0)])
    out += phone(px, py, pw, ph, screen)
    return s.svg(out, "動畫：電腦打開分享到瀏覽器，手機掃 QR 碼後在瀏覽器裡看到投影畫面")


def phone_svg(preview=None):
    s = Scene(11, preview)
    # receiver window with the QR panel
    st = pill(296, 43, "等待投影", w=96)
    st += text(118, 120, "客廳電視", 22, 700, TXT, "middle")
    st += text(118, 142, "192.168.1.20", 11.5, 400, MUTED, "middle")
    st += rect(222, 86, 192, 264, 12, CARD, LINE)
    st += text(238, 110, "用手機或瀏覽器投過來", 12.5, 700)
    st += text(238, 128, "掃 QR 碼，可以投螢幕或手機鏡頭。", 9.5, 400, MUTED)
    st += qr(258, 150, 120, seed=3)
    st += text(318, 306, "https://192.168.1.20:47812", 9.5, 400, MUTED, "middle")
    st += pill(118, 170, "ZapCast 可接收", w=110) + pill(118, 200, "手機和瀏覽器", w=110)
    win = window(8, 34, 420, 332, 1)
    rx, ry, rw, rh = 9, 75, 418, 290
    feed = f'<clipPath id="feed"><rect x="9" y="75" width="418" height="290" rx="11"/></clipPath>'
    feed += f'<g clip-path="url(#feed)">{camera_scene(rx, ry, rw, rh)}</g>'
    feed += pill(76, 86, "Jerry 的鏡頭", w=104, fill="#FFFFFF")
    out = win + s.g(st, op=[(0, 1), (5.8, 1), (6.2, 0), (10.6, 0), (11, 1)])
    out += s.g(feed, op=[(0, 0), (5.8, 0), (6.2, 1), (10.6, 1), (11, 0)])

    px, py, pw, ph = 470, 50, 150, 300
    sx, sy, sw, sh = px + 6, py + 6, pw - 12, ph - 12
    scan = rect(sx, sy, sw, sh, 19, "#111318") + qr(sx + 34, sy + 100, 70, seed=3)
    for (cx, cy, dx, dy) in ((sx + 24, sy + 90, 1, 1), (sx + 114, sy + 90, -1, 1), (sx + 24, sy + 180, 1, -1), (sx + 114, sy + 180, -1, -1)):
        scan += f'<path d="M{cx} {cy + 14 * dy}V{cy}H{cx + 14 * dx}" fill="none" stroke="#FFFFFF" stroke-width="2.5"/>'
    scan += s.g(f'<rect x="{sx + 26}" y="{sy + 92}" width="86" height="2" fill="#7CF0B0"/>',
                tr=[(0, (0, 0)), (0.6, (0, 0)), (1.5, (0, 84)), (2.3, (0, 0))], ease="linear")
    scan += text(sx + sw / 2, sy + 232, "對準 QR 碼", 11, 400, "#FFFFFF", "middle")
    form = rect(sx, sy, sw, sh, 19, "#FFFFFF")
    form += text(sx + 12, sy + 44, "投到「客廳電視」", 12, 700)
    form += rect(sx + 12, sy + 56, sw - 24, 26, 7, "#ECEDF1") + rect(sx + 14 + (sw - 28) / 2, sy + 58, (sw - 28) / 2, 22, 6, "#FFFFFF")
    form += text(sx + 12 + (sw - 24) / 4, sy + 73, "螢幕", 10.5, 400, MUTED, "middle")
    form += text(sx + 12 + 3 * (sw - 24) / 4, sy + 73, "鏡頭", 10.5, 700, TXT, "middle")
    form += text(sx + 12, sy + 106, "顯示名稱", 9.5, 400, MUTED) + rect(sx + 12, sy + 112, sw - 24, 22, 6, "#F0F1F4") + text(sx + 18, sy + 127, "Jerry", 10.5)
    form += text(sx + 12, sy + 152, "麥克風", 10.5) + rect(sx + sw - 42, sy + 142, 30, 16, 8, "#D2D4DC") + '<circle cx="{}" cy="{}" r="6" fill="#fff"/>'.format(sx + sw - 34, sy + 150)
    form += text(sx + 12, sy + 168, "麥克風預設關閉。", 9, 400, MUTED)
    form += text(sx + 12, sy + 190, "畫質", 9.5, 400, MUTED) + text(sx + 12, sy + 206, "720p 30fps（建議）", 10.5)
    form += rect(sx + 12, sy + 226, sw - 24, 30, 8, ACC) + text(sx + sw / 2, sy + 246, "開始投屏", 11.5, 700, "#FFFFFF", "middle")
    form += s.g(tap(sx + sw / 2, sy + 241), op=[(0, 0), (4.7, 0), (4.85, 1), (5.3, 1), (5.5, 0), (11, 0)])
    live = f'<clipPath id="pv"><rect x="{sx}" y="{sy}" width="{sw}" height="{sh}" rx="19"/></clipPath>'
    live += f'<g clip-path="url(#pv)">{camera_scene(sx, sy, sw, sh)}</g>'
    live += pill(sx + sw / 2, sy + 30, "投屏中", w=64, fill="#FFFFFF")
    live += rect(sx + sw / 2 - 30, sy + sh - 44, 60, 26, 8, RED) + text(sx + sw / 2, sy + sh - 27, "停止", 11, 700, "#FFFFFF", "middle")
    screen = s.g(scan, op=[(0, 1), (2.3, 1), (2.5, 0), (10.6, 0), (11, 1)])
    screen += s.g(form, op=[(0, 0), (2.3, 0), (2.5, 1), (5.6, 1), (5.9, 0), (11, 0)])
    screen += s.g(live, op=[(0, 0), (5.6, 0), (5.9, 1), (10.6, 1), (11, 0)])
    out += phone(px, py, pw, ph, screen)
    return s.svg(out, "動畫：手機掃接收端畫面上的 QR 碼，選鏡頭後按開始，大螢幕顯示手機鏡頭的畫面")


SCENES = {"cast": cast_svg, "receive": receive_svg, "browser": browser_svg, "phone": phone_svg}

if __name__ == "__main__":
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    for name, fn in SCENES.items():
        with open(os.path.join(out, f"{name}.svg"), "w", encoding="utf-8") as f:
            f.write(fn())
    if len(sys.argv) > 2:
        import cairosvg
        pv = sys.argv[2]
        os.makedirs(pv, exist_ok=True)
        times = {"cast": [0.5, 1.5, 2.5, 3.3, 5.5, 7.0], "receive": [1, 3.8, 5, 6.9, 8.8],
                 "browser": [1.2, 3.0, 5.0], "phone": [1.2, 4.9, 7.5]}
        for name, ts in times.items():
            for t in ts:
                svg = SCENES[name](t).replace(FONT, "WenQuanYi Zen Hei")
                cairosvg.svg2png(bytestring=svg.encode(), write_to=os.path.join(pv, f"{name}-{t:04.1f}.png"))
