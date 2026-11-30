#!/usr/bin/env python3
"""Generate responsive screenshots and the Android social card. Requires Pillow.

Run after replacing native captures: python scripts/optimize-android-images.py
All variants are derived from the original product UI; never upscale a source.
"""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

root = Path(__file__).resolve().parents[1]
output = root / 'static/android/responsive'
output.mkdir(parents=True, exist_ok=True)
assets = root / 'static/android/after-hours'
inputs = [(f'{name}-{theme}', assets / f'{name}-{theme}.png', widths)
          for name, widths in [('hero', (320, 640, 960)), ('canvas', (400, 800, 1200))]
          for theme in ('light', 'dark')]
inputs.extend((f'formatting-{theme}', assets / f'highlights-{theme}.png', (320, 640)) for theme in ('light', 'dark'))
inputs.append(('desktop', root / 'static/shots/mac-editor.png', (640, 1280, 1600)))
for name, source, widths in inputs:
    with Image.open(source) as original:
        for width in widths:
            width = min(width, original.width)
            image = original.convert('RGB').resize((width, round(original.height * width / original.width)), Image.Resampling.LANCZOS)
            target = output / f'{name}-{width}.webp'
            image.save(target, 'WEBP', quality=86, method=6)
            print(f'{target.name}: {target.stat().st_size:,} bytes')

# A landscape social card uses the real Android UI, not a portrait screenshot crop.
card = Image.new('RGB', (1200, 630), '#f5f7fc')
draw = ImageDraw.Draw(card)
font_dir = Path('/System/Library/Fonts/Supplemental')
font = lambda size, bold=False: ImageFont.truetype(str(font_dir / ('Arial Bold.ttf' if bold else 'Arial.ttf')), size)
draw.text((64, 54), 'Lockbook for Android', font=font(28, True), fill='#294f9c')
draw.text((64, 150), 'Notes that\nstay yours.', font=font(66, True), spacing=6, fill='#1a2030')
draw.text((68, 340), 'Markdown notes. Sketches.\nOffline access. Encrypted sync.', font=font(26), spacing=12, fill='#354156')
draw.rounded_rectangle((64, 482, 348, 544), radius=31, fill='#294f9c')
draw.text((96, 499), 'Get on Google Play', font=font(23, True), fill='white')
draw.ellipse((714, 38, 1220, 620), fill='#d9e4ff')
with Image.open(assets / 'hero-light.png') as source:
    screen = source.convert('RGB').resize((238, 530), Image.Resampling.LANCZOS)
    draw.rounded_rectangle((831, 41, 1093, 589), radius=32, fill='#20252d')
    mask = Image.new('L', screen.size)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, 237, 529), radius=23, fill=255)
    card.paste(screen, (843, 50), mask)
card.save(root / 'static/android/social-android.jpg', quality=90, optimize=True)
