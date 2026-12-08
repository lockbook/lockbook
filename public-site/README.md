# Lockbook public site

The site uses Zola for pages and the blog, Trunk for the WASM editor/canvas,
and mdBook for documentation. The Android landing page has its own CSS and
JavaScript; it adds no browser framework or animation dependency.

## Build and preview

Install Rust/Cargo, a C compiler, Zola, Trunk, and mdBook. Add the
`wasm32-unknown-unknown` Rust target. `setup_macos.sh` installs the existing
macOS build tools.

From `public-site/`:

```sh
./build.sh
```

This builds WASM, HTML, responsive images, and documentation, then starts a
local server at http://localhost:5500/.

For HTML, images, and documentation only, without rebuilding WASM or starting
a server:

```sh
sh scripts/build-content.sh
```

This command requires no Node, npm, Python, system fonts, or external image
programs. It temporarily copies documentation into `.docs/` for Zola's
`load_data`, then removes that directory on exit.

## Image generation

Every content build runs the Rust `lb-site-assets` helper. It generates WebP
variants and the Android social card into a temporary directory, builds Zola,
then copies the generated assets into `public/android/`. Generated files are
not tracked in Git.

| Input | Output widths |
| --- | --- |
| `static/android/after-hours/hero-{light,dark}.png` | 320, 640, 960 px |
| `static/android/after-hours/canvas-{light,dark}.png` | 400, 800, 1200 px |
| `static/shots/mac-editor.png` | 640, 1280, 1600 px |

Replacing an input regenerates its variants on the next build. Inputs must be
at least as wide as their largest output; missing or undersized inputs fail
the build. The social card uses the light hero capture and the repository's
Nunito font, so rendering does not depend on CI's installed fonts.

The helper uses `image` for resizing, `webp` for quality-86 encoding, and
`resvg` for the social card. The WebP encoder needs a C compiler, provided by
`stdenv.cc` in CI's Nix shell.

From the repository root:

```sh
cargo run --locked --release -p lb-site-assets
cargo test --locked -p lb-site-assets
```

## Android page

- URL: `/android/`
- Page metadata and FAQ content: `content/android.md`
- HTML and structured data: `templates/android.html` and `templates/android-seo.html`
- Styles and interactions: `static/android/android.css` and `android.js`
- Final videos, JPEG posters, and image build inputs: `static/android/after-hours/`
- CLI transcript data: `static/android/cli-demo.json`

The editor demos use final light/dark MP4s and matching JPEG posters. All five
features need both themes. For example, `callouts-light.jpg` is the light-mode
poster for the Callouts demo: it displays before playback, when autoplay is
blocked, and for reduced-motion visitors. Keep each poster alongside its video.
The script chooses the system theme before assigning either URL, so dark-mode
visitors do not download the light version first. Only the current visible
recording plays; hidden/backgrounded demos pause.

Recording scripts, intermediate captures, campaign notes, and one-time shape
or color-generation tools are not part of the site. Notebook content is synced
in Lockbook. Shape SVGs and harmonized logo colors are final checked-in assets;
builds do not extract colors or regenerate icons.

Google Sans and Roboto are self-hosted Latin variable WOFF2 files in
`static/fonts/`, using `font-display: swap`. Google Sans is about 36 KB. Keeping
fonts on the site's origin avoids third-party font requests and extra host
connections. Their SIL Open Font License notices accompany the files.

The page uses Material 3 Expressive typography and sampled spring curves for
CSS and Web Animations. Reduced-motion preferences disable spatial animation
and video autoplay. Feature rows respond to hover and keyboard focus; inactive
labels are centered, then move upward to reveal supporting copy. Row dimensions
stay fixed during transitions. FAQs progressively enhance native `<details>`.

The navbar stays visible in the hero, hides on downward scroll after the hero,
and reappears on upward scroll or keyboard focus. Its download action becomes
available 80 px past the hero and fades without changing layout. Navbar links
use the current tab; other page links open new tabs with `noopener noreferrer`,
and third-party links also use `nofollow`.

Asset notices are consolidated in `static/android/third-party-notices.txt`,
linked under Legal on the Android page. This keeps attribution and one copy of
the Apache license available without long credit paragraphs beneath the footer.

## Search and sharing metadata

Zola titles and descriptions come from content front matter. Global defaults
are in `config.toml`; `templates/base.html` renders canonical, Open Graph, and
Twitter metadata. Android application, organization, breadcrumb, and FAQ JSON-LD
are in `templates/android-seo.html`. FAQ answers share one source with the visible
page in `content/android.md`.

The sitemap includes documentation chapters from `docs/SUMMARY.md`. mdBook's
`docs/theme/head.hbs` supplies documentation sharing metadata. Duplicate docs
index/print pages use the docs root canonical URL.

## Deploy

```sh
./build.sh --deploy
```

Authenticate with Google Cloud first. Production and staging use the same
content-build script. `.github/workflows/public-site.yml` runs image-generator
tests before building and deploying to the existing Google Cloud Storage bucket.

The Android GitHub Pages preview is a separately published built snapshot:
https://ad-tra.github.io/lockbook-android-preview/android/

Its assets use the `/lockbook-android-preview/` prefix, links to other Lockbook
pages use `https://lockbook.net`, and preview metadata is `noindex`. Production
canonical URLs remain on lockbook.net. Pushing source changes does not
automatically update that preview.

## Homepage mobile editor recording

The homepage's separate WASM editor recording can be refreshed with the
existing `scripts/capture-editor-demo.cjs` and `scripts/encode-editor-demo.py`.
These require their own Playwright/Pillow capture environment and are not run
by the content build:

```sh
node scripts/capture-editor-demo.cjs http://127.0.0.1:5500 /tmp/editor-demo
python3 scripts/encode-editor-demo.py /tmp/editor-demo static/demos
```
