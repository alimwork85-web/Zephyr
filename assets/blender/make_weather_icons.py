"""Puts the Blender weather icons on the popup's two backgrounds. Run after weather_icons.py:
python assets/blender/make_weather_icons.py

Windows' static image control ignores alpha, so each icon is flattened onto the exact popup
color (dark and light) at 96 px; the app scales it down to the screen's DPI.
Must match DARK_BG / LIGHT_BG in src/popup.rs.
"""
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[2]
SRC = ROOT / "target" / "blender" / "weather"
OUT = ROOT / "assets" / "weather"
NAMES = ["sun", "moon", "partly", "cloudy", "rain", "heavy-rain", "thunder", "snow", "fog", "wind"]
BACKGROUNDS = {"dark": (32, 32, 32), "light": (249, 249, 249)}

OUT.mkdir(exist_ok=True)
for name in NAMES:
    icon = Image.open(SRC / f"{name}.png").convert("RGBA").resize((96, 96), Image.Resampling.LANCZOS)
    for theme, rgb in BACKGROUNDS.items():
        flat = Image.new("RGBA", icon.size, rgb + (255,))
        flat.alpha_composite(icon)
        flat.convert("RGB").save(OUT / f"{name}-{theme}.png", optimize=True)
print("ok", len(list(OUT.glob("*.png"))))
