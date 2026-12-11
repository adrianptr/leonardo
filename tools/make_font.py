#!/usr/bin/env python3
"""Builds kernel/native/src/font8x16.bin, the bitmap font of the text console.

Each glyph is 16 bytes, one byte per row with the leftmost pixel in the top
bit. Glyphs cover the printable ASCII range, from space to tilde. The shapes
are rendered from DejaVu Sans Mono (see docs/third-party-notices.md) and
thresholded to one bit.

Usage: python3 tools/make_font.py [path to DejaVuSansMono.ttf] [--preview]
"""
import sys
from PIL import Image, ImageDraw, ImageFont

args = [a for a in sys.argv[1:] if not a.startswith("--")]
PATH = args[0] if args else "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
WIDTH, HEIGHT, SIZE, BASELINE = 8, 16, 13, 12
font = ImageFont.truetype(PATH, SIZE)
out = bytearray()
for code in range(32, 127):
    image = Image.new("L", (WIDTH * 4, HEIGHT * 2), 0)
    draw = ImageDraw.Draw(image)
    draw.text((0, BASELINE + HEIGHT // 2), chr(code), font=font, fill=255, anchor="ls")
    image = image.crop((0, HEIGHT // 2, WIDTH, HEIGHT // 2 + HEIGHT))
    for y in range(HEIGHT):
        row = 0
        for x in range(WIDTH):
            if image.getpixel((x, y)) >= 110:
                row |= 0x80 >> x
        out.append(row)
open("kernel/native/src/font8x16.bin", "wb").write(out)
if "--preview" in sys.argv:
    for text in ("Leonardo ready", "fib(20) = 6765 {a: [1]}"):
        for y in range(HEIGHT):
            print("".join("".join("#" if out[(ord(c) - 32) * 16 + y] & (0x80 >> x) else "." for x in range(WIDTH)) for c in text))
        print()
