#!/usr/bin/env python3
"""Render feature-focused, subpixel camera tours from settled native editor captures.

Requires macOS CoreGraphics, Swift, and ffmpeg. The source PNGs are the unaltered
portrait Pixel 8 Pro captures. No recorded page-scroll gesture is used.
"""
from pathlib import Path
import subprocess, tempfile

here = Path(__file__).resolve().parent
assets = here.parents[1] / 'static/android/after-hours'
renderer = Path(tempfile.gettempdir()) / 'lockbook-render-camera'
subprocess.run(['swiftc', '-O', '-module-cache-path',
                str(Path(tempfile.gettempdir()) / 'lockbook-camera-module-cache'),
                str(here / 'render-camera.swift'), '-o', str(renderer)], check=True)
for feature in ('tables', 'highlights', 'callouts', 'tasks'):
    for theme in ('light', 'dark'):
        stem = f'{feature}-{theme}'
        args = [str(renderer), str(here / 'camera-timelines.json'), feature,
                str(assets / f'{stem}.png'), str(assets / f'{stem}.mp4'),
                str(assets / f'{stem}.jpg')]
        if feature == 'tasks':
            args.append(str(here / 'capture-states' / f'tasks-checked-{theme}.png'))
        subprocess.run(args, check=True)
