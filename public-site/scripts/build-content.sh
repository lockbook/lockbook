#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

# Regenerate static Material tones when the optional authoring dependencies are installed.
# Checked-in tones keep ordinary Zola builds free of Node dependencies.
if [ -d scripts/material-colors/node_modules ]; then
  node scripts/material-colors/generate.mjs
fi

# Zola only allows load_data inside the site directory.
trap 'rm -rf .docs' EXIT
rm -rf .docs
cp -R ../docs .docs

zola build
mdbook build ../docs
mv ../docs/book public/docs
