#!/bin/bash
# Renders every PNG and the .ico under assets/ from the hand-written SVGs.
#
#   bash assets/build-assets.sh
#
# Needs the resvg CLI (cargo install resvg --root F:\Space\cargo, so it lands in
# F:\Space\cargo\bin) and Python with Pillow. Scratch files go to
# F:\Space\Razor\Build\brand-assets (C: is full). Everything it writes is
# committed, so the app build never needs resvg or Python.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && (pwd -W 2>/dev/null || pwd))"
export PATH="/f/Space/cargo/bin:$PATH"
WORK="${RAZOR_ASSET_WORK:-F:/Space/Razor/Build/brand-assets}"
mkdir -p "$WORK"
command -v resvg >/dev/null || { echo "resvg not found. Install it: cargo install resvg --root F:\\Space\\cargo"; exit 1; }

"$(command -v python || command -v python3)" -I - "$HERE" "$WORK" <<'PYEOF'
import json, os, struct, subprocess, sys
from io import BytesIO
from PIL import Image, ImageDraw, ImageFont

def ui_font(name, size):
    """Segoe UI on Windows; DejaVu Sans elsewhere (the font only labels the review sheets)."""
    for f in (f"C:/Windows/Fonts/{name}.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"):
        if os.path.exists(f):
            return ImageFont.truetype(f, size)
    return ImageFont.load_default()

ASSETS, WORK = sys.argv[1], sys.argv[2]
P = lambda *a: os.path.join(ASSETS, *a)

def render(svg_path, out_png, w, h=None, color=None):
    """Render an SVG with resvg. color fills currentColor (icons are authored with it)."""
    src = svg_path
    if color is not None:
        text = open(svg_path, encoding="utf-8").read().replace("<svg ", f'<svg color="{color}" ', 1)
        src = os.path.join(WORK, "tmp-" + os.path.basename(svg_path))
        open(src, "w", encoding="utf-8").write(text)
    args = ["resvg", "-w", str(w), "-h", str(h or w), src, out_png]
    subprocess.run(args, check=True)
    return Image.open(out_png).convert("RGBA")

# ---------------------------------------------------------------- app icon
# Four masters per icon: pixel-fitted on 16, 24 and 32 grids, and the 256
# drawing for 48 px and up. 16 and 24 (title bar, taskbar at 100%) and 32 are
# drawn for their exact size; that's what keeps them crisp. 20 and 40 only show
# up at 125% scaling and come from the 16 and 32 masters.
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 256]
PNG_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256, 512]
os.makedirs(P("app"), exist_ok=True)

def master_for(base, s):
    grid = 16 if s <= 20 else 24 if s <= 24 else 32 if s <= 40 else None
    return P("brand", f"{base}-{grid}.svg" if grid else f"{base}.svg")

icons = {s: render(master_for("app-icon", s), P("app", f"razor-{s}.png"), s) for s in sorted(set(ICO_SIZES + PNG_SIZES))}

def bmp_entry(im):
    """32-bit BGRA DIB with an all-zero AND mask, the form every Windows icon API reads."""
    w, h = im.size
    px = im.tobytes("raw", "BGRA")
    rows = [px[y * w * 4:(y + 1) * w * 4] for y in range(h)]
    xor = b"".join(reversed(rows))
    mask_row = ((w + 31) // 32) * 4
    and_mask = b"\0" * (mask_row * h)
    header = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, len(xor) + len(and_mask), 0, 0, 0, 0)
    return header + xor + and_mask

def png_entry(im):
    b = BytesIO(); im.save(b, "PNG", optimize=True); return b.getvalue()

def write_ico(images, path):
    """PNG for 256, BMP below it: the layout Windows' own icons use, readable by every API."""
    blobs = [(s, png_entry(images[s]) if s >= 256 else bmp_entry(images[s])) for s in ICO_SIZES]
    offset = 6 + 16 * len(blobs)
    ico = bytearray(struct.pack("<HHH", 0, 1, len(blobs)))
    for s, data in blobs:
        ico += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for _, data in blobs:
        ico += data
    open(path, "wb").write(bytes(ico))
    print(os.path.basename(path), len(ico), "bytes,", ICO_SIZES)

write_ico(icons, P("app", "razor.ico"))

# .razorproj project file icon: the split edit on a page
doc = {s: render(master_for("doc-icon", s), os.path.join(WORK, f"doc-{s}.png"), s) for s in ICO_SIZES}
write_ico(doc, P("app", "razor-project.ico"))
doc[256].save(P("app", "razor-project-256.png"))

# ---------------------------------------------------------------- brand art
for name, w, h in [("logo-lockup", 704, 256), ("logo-lockup-light", 704, 256), ("about", 640, 360)]:
    svg = P("brand", name + ".svg")
    render(svg, P("brand", f"{name}.png"), w, h)
    render(svg, P("brand", f"{name}@2x.png"), w * 2, h * 2)
render(P("brand", "mark.svg"), P("brand", "mark.png"), 168 * 2, 124 * 2)
# Uses the system's Segoe UI and Cascadia Mono for its labels.
render(P("brand", "ui-reference.svg"), P("brand", "ui-reference.png"), 960, 540)

# The three directions the mark was picked from, next to the final icon, each at
# 256, 32 and 16 px on dark and light. Record of the decision in Design.md.
label_font = ui_font("segoeuisl", 15)
cols = [
    ("A. Split edit, first draft", lambda s: P("brand", "directions", "a-split-edit-first-draft.svg")),
    ("B. Sliced R", lambda s: P("brand", "directions", "b-sliced-r.svg")),
    ("C. Seam", lambda s: P("brand", "directions", "c-seam.svg")),
    ("Final: A, tracks run off the tile", lambda s: master_for("app-icon", s)),
]
CW = 296
sheet = Image.new("RGBA", (CW * len(cols) + 24, 420), (0x0E, 0x0F, 0x12, 255))
d = ImageDraw.Draw(sheet)
for i, (label, src) in enumerate(cols):
    x0 = 24 + i * CW
    sheet.alpha_composite(render(src(256), os.path.join(WORK, f"dir-{i}-256.png"), 256), (x0, 24))
    d.text((x0, 292), label, fill=(0xE8, 0xE9, 0xEC, 255), font=label_font)
    d.rectangle((x0 + 96, 328, x0 + 256, 396), fill=(0xE9, 0xEA, 0xEE, 255))
    for j, (s, dx) in enumerate([(32, 0), (16, 48)]):
        im = render(src(s), os.path.join(WORK, f"dir-{i}-{s}.png"), s)
        sheet.alpha_composite(im, (x0 + dx, 340))
        sheet.alpha_composite(im, (x0 + 112 + dx, 340))
    small = render(src(16), os.path.join(WORK, f"dir-{i}-16b.png"), 16).resize((48, 48), Image.NEAREST)
    sheet.alpha_composite(small, (x0 + 196, 334))
sheet.save(P("brand", "directions.png"), optimize=True)

# ---------------------------------------------------------------- UI icon atlas
SVG_DIR = P("icons", "svg")
names = sorted(n[:-4] for n in os.listdir(SVG_DIR) if n.endswith(".svg"))
# Tools first, in toolbar order (Premiere's), then the rest alphabetically.
TOOL_ORDER = ["selection", "track-select", "ripple", "roll", "rate-stretch", "razor",
              "slip", "slide", "hand", "zoom", "text"]
tools = ["tool-" + t for t in TOOL_ORDER if "tool-" + t in names]
tools += [n for n in names if n.startswith("tool-") and n not in tools]
names = tools + [n for n in names if not n.startswith("tool-")]
COLS, CELL, PAD = 8, 16, 2
STRIDE = CELL + 2 * PAD
rows = (len(names) + COLS - 1) // COLS
index = {}
for scale in (1, 2):
    atlas = Image.new("RGBA", (COLS * STRIDE * scale, rows * STRIDE * scale), (0, 0, 0, 0))
    for i, n in enumerate(names):
        im = render(os.path.join(SVG_DIR, n + ".svg"), os.path.join(WORK, f"icon-{n}@{scale}x.png"),
                    CELL * scale, color="#ffffff")
        x = (i % COLS) * STRIDE + PAD
        y = (i // COLS) * STRIDE + PAD
        atlas.alpha_composite(im, (x * scale, y * scale))
        index[n] = [x, y]
    atlas.save(P("icons", f"atlas@{scale}x.png"), optimize=True)
meta = {
    "about": "White glyphs on transparent. Tint at draw time. Rects are in 1x pixels; multiply by 2 for atlas@2x.png.",
    "cell": CELL, "files": {"1": "atlas@1x.png", "2": "atlas@2x.png"},
    "icons": {n: index[n] + [CELL, CELL] for n in names},
}
open(P("icons", "atlas.json"), "w", newline="\n").write(json.dumps(meta, indent=1) + "\n")

# Contact sheet for eyeballing: 1x, 2x and a 4x nearest-neighbour blow-up of 1x,
# drawn in the text colours on the panel colour from Design.md.
font = ui_font("segoeui", 12)
a1 = Image.open(P("icons", "atlas@1x.png")); a2 = Image.open(P("icons", "atlas@2x.png"))
LABEL_W, ROW_H = 120, 72
sheet = Image.new("RGBA", (4 * (LABEL_W + 140), 16 + ((len(names) + 3) // 4) * ROW_H), (0x16, 0x17, 0x1B, 255))
d = ImageDraw.Draw(sheet)
def tint(im, rgb):
    r, g, b = rgb
    solid = Image.new("RGBA", im.size, (r, g, b, 255)); solid.putalpha(im.getchannel("A")); return solid
for i, n in enumerate(names):
    x0 = (i % 4) * (LABEL_W + 140) + 12
    y0 = 16 + (i // 4) * ROW_H
    x, y = index[n]
    g1 = a1.crop((x, y, x + CELL, y + CELL))
    g2 = a2.crop((x * 2, y * 2, x * 2 + 32, y * 2 + 32))
    sheet.alpha_composite(tint(g1, (0xE8, 0xE9, 0xEC)), (x0, y0 + 8))
    sheet.alpha_composite(tint(g1, (0xF2, 0xA9, 0x3B)), (x0 + 24, y0 + 8))
    sheet.alpha_composite(tint(g2, (0xE8, 0xE9, 0xEC)), (x0 + 48, y0))
    sheet.alpha_composite(tint(g1, (0xE8, 0xE9, 0xEC)).resize((64, 64), Image.NEAREST), (x0 + 88, y0))
    d.text((x0 + 160, y0 + 8), n, fill=(0xA9, 0xAD, 0xB7, 255), font=font)
sheet.save(P("icons", "contact-sheet.png"), optimize=True)
print(len(names), "icons ->", "atlas@1x.png atlas@2x.png atlas.json contact-sheet.png")
PYEOF
