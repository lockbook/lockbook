#!/usr/bin/env python3
"""Extract the approved campaign notes and path-only drawing; leaves sourced photos intact."""
from pathlib import Path
import re
import xml.etree.ElementTree as ET

repo = Path(__file__).resolve().parents[3]
source = repo / 'docs/marketing/android-campaign-notebooks.md'
output = Path(__file__).resolve().parent / 'after-hours'
s = source.read_text()
blocks = list(re.finditer(r'^(?P<fence>`{3,})markdown\n(?P<body>.*?)^(?P=fence)$', s, re.M | re.S))
assert len(blocks) == 11
for block in blocks:
    name = re.findall(r'^### `([^`]+\.md)`', s[:block.start()], re.M)[-1]
    target = output / name
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(block['body'].rstrip() + '\n')
svg = re.search(r'^```svg\n(.*?)^```', s, re.M | re.S)[1]
root = ET.fromstring(svg)
assert all(element.tag == '{http://www.w3.org/2000/svg}path' for element in root)
target = output / 'Drawings/issue-01-cover.svg'
target.parent.mkdir(parents=True, exist_ok=True)
target.write_text(svg.rstrip() + '\n')
print(f'Prepared {len(blocks)} notes and path-only cover in {output}')
