import sys
from pathlib import Path
from PIL import Image, ImageDraw

def icon(size):
    s = 4
    big = size * s
    im = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    pad = big * 0.09
    d.rounded_rectangle([pad, pad, big - pad, big - pad], radius=big * 0.2, fill=(250, 246, 240, 255))
    cx, cy = big / 2, big / 2 + big * 0.02
    w_top, w_bot, h = big * 0.30, big * 0.50, big * 0.28
    poly = [(cx - w_top / 2, cy - h / 2), (cx + w_top / 2, cy - h / 2), (cx + w_bot / 2, cy + h / 2), (cx - w_bot / 2, cy + h / 2)]
    d.polygon(poly, fill=(217, 72, 15, 255))
    bar_w, bar_y, bar_h = big * 0.20, cy - h / 2 + h * 0.30, big * 0.035
    d.rounded_rectangle([cx - bar_w / 2, bar_y, cx + bar_w / 2, bar_y + bar_h], radius=bar_h / 2, fill=(255, 255, 255, 255))
    return im.resize((size, size), Image.LANCZOS)

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
icon(512).save(out / "ingot.png")
iconset = out / "AppIcon.iconset"
iconset.mkdir(exist_ok=True)
for n in (16, 32, 128, 256, 512):
    icon(n).save(iconset / f"icon_{n}x{n}.png")
    icon(n * 2).save(iconset / f"icon_{n}x{n}@2x.png")
