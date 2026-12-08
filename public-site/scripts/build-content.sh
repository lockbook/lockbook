#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

# Generate images from originals before publishing HTML. Both deployment paths use this.
generated_assets=$(mktemp -d)
trap 'rm -rf .docs "$generated_assets"' EXIT
cargo run --locked --release --manifest-path ../Cargo.toml -p lb-site-assets -- --output-root "$generated_assets"

# Regenerate static Material tones when the optional authoring dependencies are installed.
# Checked-in tones keep ordinary Zola builds free of Node dependencies.
if [ -d scripts/material-colors/node_modules ]; then
  node scripts/material-colors/generate.mjs
fi

# Zola only allows load_data inside the site directory.
rm -rf .docs
cp -R ../docs .docs

zola build
cp -R "$generated_assets/android/." public/android/
mdbook build ../docs
mv ../docs/book public/docs
