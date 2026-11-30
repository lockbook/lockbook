#!/usr/bin/env python3
"""Render real native links recordings into the landing page's 60fps camera tours.

Usage: python encode-links.py /path/to/raw-recordings
The folder must contain links-light-native.mp4 and links-dark-native.mp4.
Capture on Pixel 8 Pro in portrait with a fetched issue card and keyboard open.
Use screenrecord --size 720x1600 to avoid pillarboxing. Type [ at 5s, p at 5.3s,
then accept the suggestion near 9.5s. Record at least 13 seconds; no page scrolling.
"""
from pathlib import Path
import argparse, subprocess, tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('recordings', type=Path)
args = parser.parse_args()
here = Path(__file__).resolve().parent
media = here.parents[1] / 'static/android/after-hours'
renderer = Path(tempfile.gettempdir()) / 'lockbook-render-recording'
for theme in ('light', 'dark'):
    if not (args.recordings / f'links-{theme}-native.mp4').is_file():
        parser.error(f'Missing links-{theme}-native.mp4')
subprocess.run(['swiftc', '-O', '-module-cache-path', str(Path(tempfile.gettempdir()) / 'lockbook-camera-module-cache'), str(here / 'render-recording.swift'), '-o', str(renderer)], check=True)
for theme in ('light', 'dark'):
    subprocess.run([str(renderer), str(here / 'camera-timelines.json'), 'links',
                    str(args.recordings / f'links-{theme}-native.mp4'),
                    str(media / f'links-{theme}.mp4'), str(media / f'links-{theme}.jpg')], check=True)
