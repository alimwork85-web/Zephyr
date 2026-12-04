"""Turns the Blender layers into the shipped files. Run after render.py: python assets/blender/make_assets.py

- assets/icon-512.png and assets/icon-256.png: the 3D icon with a soft drop shadow.
- HoverSky.ico: only the 256 entry is replaced; every smaller entry is copied byte for byte from the current file.
- assets/social-preview-blender.png: 1280x640, the tilted icon plus the text (Blender gets no text).
"""
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parents[2]
LAYERS = ROOT / "target" / "blender"
ASSETS = ROOT / "assets"
FONTS = "C:/Windows/Fonts/"


def shadowed(layer, size):
    """The top-down render, shrunk a little to leave room for a soft drop shadow below it."""
    icon = layer.resize((round(size * 0.88),) * 2, Image.Resampling.LANCZOS)
    x, y = (size - icon.width) // 2, round(size * 0.04)
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    out.paste((0, 0, 0, 255), (x, y + round(size * 0.035)), icon.getchannel("A").point(lambda a: a * 0.5))
    out = out.filter(ImageFilter.GaussianBlur(size * 0.025))
    out.alpha_composite(icon, (x, y))
    return out


def replace_ico_256(path, png256):
    """Rewrites the .ico with the same entries in the same order, swapping only the 256x256 image."""
    data = path.read_bytes()
    _, _, count = struct.unpack_from("<HHH", data, 0)
    entries = []
    for i in range(count):
        e = struct.unpack_from("<BBBBHHII", data, 6 + 16 * i)
        blob = data[e[7]:e[7] + e[6]]
        entries.append((e[:6], png256 if e[0] == 0 else blob))  # width 0 means 256
    assert sum(b is png256 for _, b in entries) == 1, "expected exactly one 256 entry"
    out = bytearray(struct.pack("<HHH", 0, 1, count))
    offset = 6 + 16 * count
    for head, blob in entries:
        out += struct.pack("<BBBBHHII", *head, len(blob), offset)
        offset += len(blob)
    for _, blob in entries:
        out += blob
    old = {h: b for h, b in ((e[0], e[1]) for e in entries) if b is not png256}
    path.write_bytes(bytes(out))
    return old


def png_bytes(im):
    buf = io.BytesIO()
    im.save(buf, "PNG", optimize=True)
    return buf.getvalue()


def social(layer):
    W, H = 1280, 640
    bg = Image.new("RGB", (1, 2))
    bg.putpixel((0, 0), (26, 29, 36))
    bg.putpixel((0, 1), (12, 13, 17))
    canvas = bg.resize((W, H), Image.Resampling.BICUBIC).convert("RGBA")
    shadow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    shadow.paste((0, 0, 0, 255), (0, 28), layer.getchannel("A").point(lambda a: a * 0.6))
    canvas.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(22)))
    canvas.alpha_composite(layer)

    d = ImageDraw.Draw(canvas)
    x = 640
    d.text((x, 188), "HoverSky", font=ImageFont.truetype(FONTS + "segoeuib.ttf", 112), fill="#F2F4F7")
    d.text((x + 4, 345), "The weather, one hover away.", font=ImageFont.truetype(FONTS + "segoeui.ttf", 40), fill="#A9B0BC")
    d.text((x + 4, 410), "Windows tray app  ·  Rust  ·  about 2 MB  ·  free", font=ImageFont.truetype(FONTS + "segoeui.ttf", 26), fill="#6F7785")
    d.text((x + 4, 455), "Developer: Ali Alhumedi", font=ImageFont.truetype(FONTS + "segoeui.ttf", 26), fill="#6F7785")
    return canvas.convert("RGB")


if __name__ == "__main__":
    big = shadowed(Image.open(LAYERS / "icon-layer.png").convert("RGBA"), 512)
    big.save(ASSETS / "icon-512.png", optimize=True)
    small = big.resize((256, 256), Image.Resampling.LANCZOS)
    small.save(ASSETS / "icon-256.png", optimize=True)

    ico = ROOT / "HoverSky.ico"
    kept = replace_ico_256(ico, png_bytes(small))
    check = Image.open(ico)
    assert check.info["sizes"] == {(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)}
    assert check.ico.getimage((256, 256)).convert("RGBA").tobytes() == small.tobytes()
    assert len(kept) == 6

    out = ASSETS / "social-preview-blender.png"
    social(Image.open(LAYERS / "social-layer.png").convert("RGBA")).save(out, optimize=True)
    assert Image.open(out).size == (1280, 640)
    print("ok")
