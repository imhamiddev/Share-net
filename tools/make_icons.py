"""Generates the ShareNet icon for desktop (assets/icon.png) and every Android density."""
import math, os
from PIL import Image, ImageDraw

C1, C2 = (106, 121, 255), (66, 84, 238)
ROOT = os.path.join(os.path.dirname(__file__), "..")
RES = os.path.join(ROOT, "android/app/src/main/res")

def gradient(n):
    g = Image.new("RGB", (n, n))
    px = g.load()
    for y in range(n):
        for x in range(n):
            t = (x + y) / (2 * n)
            px[x, y] = tuple(int(C1[i] + (C2[i] - C1[i]) * t) for i in range(3))
    return g

def glyph(n, scale):
    """White power glyph on transparent canvas of n x n."""
    S = 4 * n
    im = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    c = S / 2
    R = scale * S
    w = 0.16 * R
    box = (c - R, c - R + 0.06 * R, c + R, c + R + 0.06 * R)
    cy = c + 0.06 * R
    d.arc(box, 305, 235, fill="white", width=int(w))
    for a in (305, 235):
        x = c + (R - w / 2) * math.cos(math.radians(a))
        y = cy + (R - w / 2) * math.sin(math.radians(a))
        d.ellipse((x - w / 2, y - w / 2, x + w / 2, y + w / 2), fill="white")
    top, bot = cy - R * 1.12, cy - R * 0.1
    d.rounded_rectangle((c - w / 2, top, c + w / 2, bot), radius=w / 2, fill="white")
    return im.resize((n, n), Image.LANCZOS)

def full(n, radius=0.22):
    bg = gradient(n).convert("RGBA")
    bg.alpha_composite(glyph(n, 0.30))
    mask = Image.new("L", (4 * n, 4 * n), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, 4 * n - 1, 4 * n - 1), radius=int(radius * 4 * n), fill=255)
    out = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    out.paste(bg, (0, 0), mask.resize((n, n), Image.LANCZOS))
    return out

def save(img, path):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    img.save(path)

save(full(1024), os.path.join(ROOT, "assets/icon.png"))

legacy = {"mdpi": 48, "hdpi": 72, "xhdpi": 96, "xxhdpi": 144, "xxxhdpi": 192}
adaptive = {"mdpi": 108, "hdpi": 162, "xhdpi": 216, "xxhdpi": 324, "xxxhdpi": 432}
for k, v in legacy.items():
    save(full(v), f"{RES}/mipmap-{k}/ic_launcher.png")
for k, v in adaptive.items():
    save(glyph(v, 0.215), f"{RES}/drawable-{k}/ic_launcher_foreground.png")

# Windows .ico (used by the exe, the installer and shortcuts)
full(256).save(os.path.join(ROOT, "assets/icon.ico"),
               sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
