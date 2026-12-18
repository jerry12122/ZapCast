#!/usr/bin/env python3
"""Build ZapCast's app icon (W1, "cast waves" on a white plate) in every size.

    python3 tools/make_icons.py            # writes into assets/

Needs cairosvg and Pillow. Outputs:
  assets/zapcast-icon.svg        source, Windows/Linux plate (full bleed)
  assets/zapcast-icon-mac.svg    source, macOS grid (824 body, 185 radius, shadow)
  assets/zapcast.ico             16, 20, 24, 32, 40, 48, 64, 256
  assets/zapcast.icns            macOS, from the 1024 mac master
  assets/zapcast-256.png         window icon (eframe)
  assets/zapcast-512.png
  assets/zapcast-1024-mac.png
  assets/linux/hicolor/<n>x<n>/apps/zapcast.png   48, 128, 256, 512
  assets/zapcast-logo-64.png     in-app logo (title bar, standby screen)

At 16, 20 and 24 px the strokes are drawn one step heavier and the soft
shadow is left out, so the waves stay readable in the taskbar.
"""
import io
import os
import sys

import cairosvg
from PIL import Image

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets")


def plate(plat, small):
    """White rounded plate. Returns (svg, origin, body size)."""
    if plat == "mac":
        o, b, r = 100, 824, 185
    else:
        o, b, r = 40, 944, 212
    defs = (
        '<defs><linearGradient id="pl" x1="0" y1="0" x2="0" y2="1">'
        '<stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#EEF0F6"/></linearGradient>'
        '<filter id="bl" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="16"/></filter>'
        '<filter id="ds" x="-30%" y="-30%" width="160%" height="160%">'
        '<feDropShadow dx="0" dy="14" stdDeviation="18" flood-color="#3B3F8C" flood-opacity="0.22"/></filter></defs>'
    )
    shadow = (
        f'<rect x="{o}" y="{o + 16}" width="{b}" height="{b}" rx="{r}" fill="#000" opacity="0.18" filter="url(#bl)"/>'
        if plat == "mac"
        else ""
    )
    border_w = 10 if small else 3
    body = (
        f'<rect x="{o}" y="{o}" width="{b}" height="{b}" rx="{r}" fill="url(#pl)"/>'
        f'<rect x="{o + border_w / 2}" y="{o + border_w / 2}" width="{b - border_w}" height="{b - border_w}" '
        f'rx="{r - 1}" fill="none" stroke="#000" stroke-opacity="{0.14 if small else 0.07}" stroke-width="{border_w}"/>'
    )
    return defs + shadow + body, o, b


def glyph(small):
    """Screen corner + broadcast arc + dot, authored in the 1024 mac box."""
    screen_w, wave_w, dot_r = (120, 108, 76) if small else (84, 72, 54)
    shadow = "" if small else ' filter="url(#ds)"'
    return (
        '<defs><linearGradient id="ga" x1="0" y1="0" x2="1" y2="1">'
        '<stop offset="0" stop-color="#7B86F0"/><stop offset="1" stop-color="#4F46E5"/></linearGradient>'
        '<linearGradient id="gb" x1="0" y1="1" x2="1" y2="0">'
        '<stop offset="0" stop-color="#22D3EE"/><stop offset="1" stop-color="#6366F1"/></linearGradient>'
        '<linearGradient id="gc" x1="0" y1="1" x2="1" y2="0">'
        '<stop offset="0" stop-color="#F472B6"/><stop offset="1" stop-color="#A78BFA"/></linearGradient></defs>'
        f'<g{shadow} fill="none" stroke-linecap="round" stroke-linejoin="round">'
        '<path d="M290 420 V330 a62 62 0 0 1 62-62 H672 a62 62 0 0 1 62 62 V630 a62 62 0 0 1-62 62 H560" '
        f'stroke="url(#ga)" stroke-width="{screen_w}"/>'
        f'<path d="M290 560 a184 184 0 0 1 184 184" stroke="url(#gb)" stroke-width="{wave_w}"/>'
        f'<circle cx="300" cy="736" r="{dot_r}" fill="url(#gc)" stroke="none"/></g>'
    )


def icon_svg(plat="win", small=False):
    pl, o, b = plate(plat, small)
    s = b / 824
    tx = o - 100 * s
    # Glyph is a little bigger on small sizes so it fills more of the pixels.
    k = 0.96 if small else 0.86
    body = (
        pl
        + f'<g transform="translate({tx},{tx}) scale({s})">'
        + f'<g transform="translate(512,512) scale({k}) translate(-512,-516)">{glyph(small)}</g></g>'
    )
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">{body}</svg>'


def render(svg, size):
    png = cairosvg.svg2png(bytestring=svg.encode(), output_width=size, output_height=size)
    return Image.open(io.BytesIO(png)).convert("RGBA")


def main(out):
    os.makedirs(out, exist_ok=True)
    win, mac = icon_svg("win"), icon_svg("mac")
    with open(os.path.join(out, "zapcast-icon.svg"), "w") as f:
        f.write(win)
    with open(os.path.join(out, "zapcast-icon-mac.svg"), "w") as f:
        f.write(mac)

    def win_at(n):
        return render(icon_svg("win", small=n <= 24), n)

    sizes = [16, 20, 24, 32, 40, 48, 64, 256]
    imgs = {n: win_at(n) for n in sizes}
    # Pillow writes each requested size by resampling the first image unless the
    # matching image is passed in append_images; pass all hand-built sizes.
    imgs[256].save(
        os.path.join(out, "zapcast.ico"),
        format="ICO",
        sizes=[(n, n) for n in sizes],
        append_images=[imgs[n] for n in sizes if n != 256],
    )
    win_at(256).save(os.path.join(out, "zapcast-256.png"))
    win_at(512).save(os.path.join(out, "zapcast-512.png"))
    win_at(64).save(os.path.join(out, "zapcast-logo-64.png"))

    mac1024 = render(mac, 1024)
    mac1024.save(os.path.join(out, "zapcast-1024-mac.png"))
    mac1024.save(os.path.join(out, "zapcast.icns"), format="ICNS")

    for n in (48, 128, 256, 512):
        d = os.path.join(out, "linux", "hicolor", f"{n}x{n}", "apps")
        os.makedirs(d, exist_ok=True)
        win_at(n).save(os.path.join(d, "zapcast.png"))
    d = os.path.join(out, "linux", "hicolor", "scalable", "apps")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "zapcast.svg"), "w") as f:
        f.write(win)
    print("icons written to", os.path.abspath(out))


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else ROOT)
