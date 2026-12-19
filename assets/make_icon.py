"""Render the Nox app icon (crescent moon + voice waveform) with Pillow.
Run: python assets/make_icon.py  -> assets/icon-1024.png (+ logo-mark.png)"""
from PIL import Image, ImageDraw, ImageFilter, ImageChops
import os

S = 4096  # supersampled canvas, downscaled to 1024
OUT = os.path.dirname(os.path.abspath(__file__))

def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))

def vertical_gradient(size, top, bottom):
    g = Image.new("RGBA", (1, size[1]))
    for y in range(size[1]):
        g.putpixel((0, y), lerp(top, bottom, y / (size[1] - 1)))
    return g.resize(size)

def mark(size, teal_top, teal_bottom):
    """Crescent + bars as an RGBA layer of `size`x`size`."""
    m = Image.new("L", (size, size), 0)
    d = ImageDraw.Draw(m)
    # crescent: big disc minus offset disc
    cx, cy, r = size * 0.465, size * 0.525, size * 0.325
    d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=255)
    cut = Image.new("L", (size, size), 0)
    dc = ImageDraw.Draw(cut)
    ox, oy, orr = cx + r * 0.42, cy - r * 0.30, r * 0.86
    dc.ellipse([ox - orr, oy - orr, ox + orr, oy + orr], fill=255)
    m = ImageChops.subtract(m, cut)
    # waveform bars inside the hollow of the moon
    d = ImageDraw.Draw(m)
    heights = [0.20, 0.42, 0.56, 0.34, 0.48, 0.26]
    bw = size * 0.031
    gap = size * 0.027
    x0 = ox - (len(heights) * bw + (len(heights) - 1) * gap) / 2 + size * 0.01
    for i, h in enumerate(heights):
        x = x0 + i * (bw + gap)
        hh = size * h * 0.56
        y = oy + size * 0.05
        d.rounded_rectangle([x, y - hh / 2, x + bw, y + hh / 2], radius=bw / 2, fill=255)
    color = vertical_gradient((size, size), teal_top, teal_bottom)
    layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    layer.paste(color, (0, 0), m)
    return layer, m

def app_icon():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    bg_mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(bg_mask).rounded_rectangle([0, 0, S - 1, S - 1], radius=int(S * 0.225), fill=255)
    bg = vertical_gradient((S, S), (24, 28, 58, 255), (8, 10, 24, 255))
    img.paste(bg, (0, 0), bg_mask)
    # faint night glow behind the moon
    glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    gd.ellipse([S * 0.18, S * 0.20, S * 0.82, S * 0.86], fill=(110, 125, 255, 70))
    glow = glow.filter(ImageFilter.GaussianBlur(S * 0.09))
    img = Image.alpha_composite(img, Image.composite(glow, Image.new("RGBA", (S, S)), bg_mask))
    layer, m = mark(S, (236, 240, 255, 255), (160, 172, 255, 255))
    halo = Image.new("RGBA", (S, S), (140, 155, 255, 0))
    halo.putalpha(m.filter(ImageFilter.GaussianBlur(S * 0.022)).point(lambda v: int(v * 0.55)))
    img = Image.alpha_composite(img, halo)
    img = Image.alpha_composite(img, layer)
    img.resize((1024, 1024), Image.LANCZOS).save(os.path.join(OUT, "icon-1024.png"))

if __name__ == "__main__":
    app_icon()
    print("ok")
