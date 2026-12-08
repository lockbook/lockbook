Hey welcome to lockbook's public site. 

technologies used:
- [zola](https://www.getzola.org/): a static website generator to power the blog 
- [trunk](https://trunkrs.dev/): packages workspace into a wasm build 
- [tailwind](https://trunkrs.dev/): css styling

## Build 

to build the website, use trunk to package workspace into a wasm binary included in a html page. then this html page is used as a zola template to be leveraged in zola static site generation pipeline. 
All of this can be done though `./build.sh` which will also start a development server on [http://localhost:5500/](http://localhost:5500/)

ensure that you have `trunk`, `zola` and added `wasm` as rust compilation target. this can be done through `./setup_macos.sh`

To build the HTML and docs without rebuilding WASM or starting a server, run
`sh scripts/build-content.sh`. This requires Rust/Cargo, Zola, and mdBook.
Both production and staging deployment scripts use the same content build. CI's
existing Rust toolchain builds and tests the `lb-site-assets` helper; no Python,
Pillow, external image commands, or system fonts are needed. The `webp` crate
builds its bundled encoder with a C compiler (included in CI's Nix shell).

Every content build generates responsive WebPs and the Android social card before
building HTML, then copies them into `public/android/`. Missing inputs or undersized
captures fail the build instead of publishing stale images. Only original captures
are tracked; generated images live in the ignored `public/` output.

The helper uses `image` for Lanczos resizing, `webp` for quality-86 WebP encoding, and `resvg`
with the repository's Nunito font for the social card. To generate images alone:

```sh
cargo run --locked --release -p lb-site-assets
```

Run its regression tests with `cargo test --locked -p lb-site-assets`.

## Search and sharing metadata

Zola page titles and descriptions come from each content file's front matter.
The homepage title and shared preview image are configured in `config.toml`.
The base template uses these values for search descriptions, canonical URLs,
Open Graph, and Twitter cards.

Documentation uses mdBook's chapter titles and the shared description in
`../docs/book.toml`. Its `theme/head.hbs` adds sharing metadata and gives the
duplicate `docs/book.html` and docs index the canonical URL
`https://lockbook.net/docs/`. Other chapters keep their existing URLs without
custom canonical tags or per-chapter descriptions.

Zola's `templates/sitemap.xml` includes the docs by reading the existing
Markdown chapter links in `../docs/SUMMARY.md`. The build temporarily copies
the docs into `.docs/` because Zola restricts file reads to its site directory.
Empty chapters are skipped; print, table of contents, and error pages are not
in that chapter list. No separate chapter registry or HTML postprocessing is
needed.

## Deploy

to deploy to gcp, run `./build.sh --deploy`

you might have to setup gcloud auth `gcloud auth login`

## Android landing page

The Android sales page is `/android/`, from `content/android.md` and
`templates/android.html`. Its styles, feature examples, and theme previews are
scoped to the page in `static/android/`. Build it with the content build command
above; no WASM rebuild is required. Serve `public/` to preview it locally.

Android editor and drawing captures were taken from the current source at
`d07fbd5eb`, app version `26.11.25` (version code `4468`), on 26 November 2026.
Both the Rust workspace and Play debug APK were rebuilt using
`cargo run -p lbdev -- android run emulator-5554`, then the installed version was
checked with `adb shell dumpsys package app.lockbook`. The hero uses fresh light
and dark editor screenshots rather than the older `shots/android-editor.png`.

The Markdown used for the editor capture lives in
`scripts/android-screenshots/kyoto.md`. The drawing was made directly with the
app's pen tool on a 1600 × 1000 emulator viewport, then the emulator's original
phone dimensions were restored. The writing tabs use additional 1600 × 1000
light and dark editor captures of the same note at each feature, rather than
recreating editor content in HTML. Image dimensions reserve a consistent panel
height. Captures are static images without enlargement links. Keep real captures when
refreshing the page.

### Android visual language

Follow Material 3 Expressive for this page's typography and motion. The page
self-hosts Latin variable Google Sans, with Roboto as its fallback. Both SIL Open
Font Licenses are alongside the webfonts in `static/fonts/`. The hero enlarges the
highlight and budget table from the real note capture as decorative overlays. Use the Material display, title, body, and label
roles in `android.css`: regular text at 400, emphasized display/headline text at
500, and emphasized control labels at 700. Keep section eyebrows out of the page.
Use a flower backplate behind the hero phone, on an isolated pseudo-element so
the screenshot and its popouts stay unclipped. Vary silhouettes from the Material
shape catalogue throughout the page.

Shape backplates are static SVGs exported from the official
[AndroidX MaterialShapes definitions](https://github.com/androidx/androidx/blob/androidx-main/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/MaterialShapes.kt)
using AndroidX Graphics Shapes 1.0.1. `scripts/ExportMaterialShapes.java` retains the
source points, corner rounding, and repetition algorithm; compile/run it with
Graphics Shapes, Kotlin standard library, and AndroidX Collection on the JVM
classpath to refresh the exports. The SVG view boxes use the curves' actual
bounds, so background plates fill their layout boxes. Apache-2.0 attribution and
license are in `static/android/shapes/`. There is no browser geometry dependency.

| Placement | Catalogue shape |
| --- | --- |
| Hero | Flower |
| Drawing backdrop | Slanted |
| File format badges | Circle, diamond, fan |
| Color choices | Circle, four-leaf clover, flower |
| Final download panel | Clamshell, with a very-sunny logo badge |

Masks apply to background plates, so screenshots, text, focus rings, and hit
areas retain their normal bounds. Pricing uses regular rounded panels to keep
plan comparisons aligned.

Motion uses the [AndroidX Expressive spring tokens](https://github.com/androidx/androidx/blob/androidx-main/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ExpressiveMotionTokens.kt),
sampled for CSS timing curves and Web Animations. Spatial changes may settle
with a small overshoot; color and opacity use critically damped effects springs.
The reference for type is [Material's type scale](https://m3.material.io/styles/typography/type-scale-tokens).

| Interaction | Starts | Motion and relationship |
| --- | --- | --- |
| Hero product stage | On load | One slow spatial spring from 96% to full size; the screenshot travels with its backdrop. |
| Feature selection | On click or keyboard input | A fast spatial spring moves the selected surface; the new example starts at the same time with 12px of spatial travel and a fast opacity effect. |
| Buttons and color choices | On press | Fast spatial press/shape feedback; effects springs handle color changes. |

Copy, screenshots within their stages, and section headings do not animate
independently. There are no scroll reveals or idle loops. Feature examples
reserve the tallest panel's height, so tab changes do not move the page.
Rapid selections cancel the previous transition from its current position.
Reduced-motion users get immediate changes and no spatial motion. Judge the
selection surface's settle in the browser; a still screenshot cannot show it.

## Mobile editor recording

Devices whose primary pointer supports both hover and fine input keep the
interactive demo. Other devices show a 30-second recording of the real WASM
editor typing a partitioned todo list, reordering a task, and folding a section.
This choice uses `(hover: hover) and (pointer: fine)`, independent of screen size.
The recording follows the page's light/dark theme and includes a pause button;
reduced-motion users see the completed note as a still image.

To regenerate it, serve a built site locally, install Playwright and Pillow in
your tooling environment, then run from `public-site`:

```sh
node scripts/capture-editor-demo.cjs http://127.0.0.1:5500 /tmp/editor-demo
python3 scripts/encode-editor-demo.py /tmp/editor-demo static/demos
```

Set `CHROME_EXECUTABLE` to use an installed Chrome, or install Playwright's
Chromium. The capture uses the existing `/wasm/` files and real keyboard/mouse
input, clears the initial demo text, and verifies the resulting Markdown.
The recording uses 70 ms per ordinary character and 150 ms per Markdown syntax
character. The link URL is inserted with a real clipboard paste event.
A recording-only pointer overlay follows the actual mouse events and
shows clicks and dragging. Change the typing sequence in
`capture-editor-demo.cjs` to make a new take.

The organization example uses a nested list and the same Material folder,
document, drawing, and PDF paths as the Android app (`static/android/icons.svg`).
Its three format cards reveal once when the section midpoint reaches the viewport
midpoint: 0/80/140 ms offsets,
24/18/12 px rises, with Material spatial and effects springs. The section and file
list remain still; reduced motion and no-JavaScript render all cards immediately.

Folder and file preview rows are keyboard-accessible buttons with Material state
layers. Activating one shows an inverse-surface snackbar with a Google Play link.
It closes after ten seconds, pauses while hovered or focused, and supports an
explicit dismiss button and Escape without moving focus on arrival.

The Android section groups offline access, biometric lock, and system colors
under one native-Android heading. Its palette picker sits with the color feature.
Feature icons use Material offline_pin, fingerprint, and palette; their Apache-2.0
license is in `static/android/material-icons-LICENSE.txt`.

The trust strip below the Android hero links to GitHub stars, the Unlicense,
and the security documentation. The 400+ star milestone was verified against
GitHub's 448 stars on 26 November 2026; it is static and makes no third-party
requests from the page. Update it when a new milestone is verified.

The native Android features use one connected Material list: 4 px row gaps and
inner corners, 28 px outside corners, leading icon slots, 16/24 headline and 14/20
supporting text. The introduction is unframed; the palette controls remain in the
color row. Rows are semantic list items, with only the color controls interactive.

The trust strip also displays the team-supplied server file/metadata count of
196,683 (26 November 2026), as a static metric rather than a fabricated source
link. Its three reference links open new tabs with noopener/noreferrer and
accessible labels. Trust items have no hover treatment; keyboard focus remains.

The privacy section inherits the page palette. Its
headline scrambles once on entering view, then resolves to “A private notebook
we can’t read.” within two seconds. Supporting copy and links stay readable. Hidden visual overlays reserve
no layout space; the unchanged original copy stays available to screen readers.
Reduced motion
and no JavaScript show readable text immediately. Leaving the viewport,
backgrounding the tab, focusing a link, or enabling reduced motion settles an
active sequence and releases its animation frame. There is no sync diagram.

The Android navbar uses Google's official flat Android robot SVG from
https://developer.android.com/static/images/brand/android-head_flat.svg after
“Lockbook for”. Its attribution and CC BY 3.0 link appear in the Android footer.
The accessible home-link label includes Android; narrow-screen download copy is
shortened to preserve the platform marker.

### GitHub Pages preview

A public snapshot of the Android page is hosted at
https://ad-tra.github.io/lockbook-android-preview/android/ from the `gh-pages`
branch of https://github.com/ad-tra/lockbook-android-preview. This is a built
preview, not an automatic deployment of this source checkout. It includes only
the Android HTML, its images/styles/scripts, fonts, favicons, and desktop capture.
Preview asset paths are prefixed with `/lockbook-android-preview/`; links to
other Lockbook pages use `https://lockbook.net`. A `.nojekyll` file enables plain
static hosting. Preview HTML is marked noindex; production canonical URLs remain.

The hero’s secondary action opens GitHub Releases to download an APK. On the
Android page, external links open new tabs with noopener/noreferrer; local anchors
and lockbook.net links remain in the current tab. Feature screenshots have no
full-size action or enlargement overlay.

### Tablet capture preparation (27 November 2026)

`Pixel_Tablet` (`emulator-5556`, 2560 × 1600) was rebuilt from `d07fbd5eb`
and runs app 26.11.25 / version code 4468. It uses fresh local account
`android-demo` on the isolated server at `http://127.0.0.1:18081`, reached with
`adb -s emulator-5556 reverse tcp:18081 tcp:18081`. Server data and private
recovery backup are under `/tmp/lockbook-tablet-demo`; never publish this folder.
The local server uses a 24-hour authentication clock-skew tolerance for the
drifting emulator clock; production configuration is unchanged. The app reported
“Last Synced: just now”. Wi-Fi and direct-IP HTTPS worked; public DNS lookups
remained unreliable despite cold boots with public and host DNS resolvers.
The approved After Hours notebook is now populated and synced. Editor captures use
`Pixel_8_Pro` (`emulator-5558`) in portrait at 1344 × 2992. A separate Android demo
user (10) holds the local account; the existing owner account remains intact.
Only the canvas uses the portrait Pixel Tablet at 1600 × 2560.

Campaign source files and stock-photo credits are in
`scripts/android-screenshots/after-hours/` and `after-hours-credits.md`.
`prepare-after-hours.py` extracts the approved Markdown and drawing from
`docs/marketing/android-campaign-notebooks.md`.

Page media lives in `static/android/after-hours/`: native portrait PNG stills,
720 × 900 MP4 camera tours and compact JPEG video posters. `encode-after-hours.py`
renders 60fps H.264 camera tours using subpixel CoreGraphics transforms and
quintic easing. The camera has feature-specific focal stops, using settled native
captures so no page-scroll gesture appears at the start. The task clip includes
matching native before/after captures of the actual checkbox interaction. Checklists uses a print-run and delivery note; Tips & warnings uses a separate bakery-shoot note with three alert blocks. `camera-timelines.json` defines the focal points. The four feature tabs
autoplay muted inline when active and visible, pause when hidden or when the browser
is backgrounded, and follow system light/dark. Native playback controls are hidden. Selecting a feature always restarts its tour,
including selecting the currently active feature again.
Reduced-motion visitors see a still frame. The camera moves establish the editor, hold the featured details, then return to the same
starting composition for a clean loop. The table reaches 1.4× and the equation 2.05×. Images embedded in the notebook are synced files, not live
stock-site requests.

Every phone capture closes the sidebar and scrolls slightly to dismiss the
floating document bar. The current app only supports that behavior for Markdown;
the tablet canvas keeps its normal drawing and document controls. Its cover uses
independent stroked polylines, with lettering flattened to paths and an actual red
pen annotation. No SVG text elements or filled paths are needed.

The navbar stays visible within the hero. Below it, downward scrolling hides the
bar and upward scrolling reveals it, with small direction thresholds to avoid
jitter. Keyboard focus reveals it; reduced motion skips the slide transition.

The Text formatting tab uses `Magazine/production.md` (“One last pass”), including a standalone highlight, bold/italic/strikethrough, inline and fenced code, underline, and sub/superscript. Media retains the `highlights-*` filenames for compatibility with the existing player.

Android production metadata includes a canonical URL, Open Graph and Twitter cards, and a 1200×630 social image. `templates/android-seo.html` contains the application, page, organization, breadcrumb, and FAQ schemas. FAQ text is maintained once in `content/android.md`; native `<details>` disclosures work without JavaScript. The preview stays noindex while canonical links point to lockbook.net.

After replacing hero, canvas, formatting, or desktop captures, run the normal content build; responsive screenshots and the social card regenerate automatically. Capture widths must meet the largest `srcset` candidate: hero 960px, canvas 1200px, formatting 640px, desktop 1600px. This prevents upscaling or mismatched width descriptors. The page uses WebP width descriptors and accurate `sizes`, retaining PNG fallbacks, native dimensions, lazy loading below the hero, and asynchronous decoding. The hero remains eager/high priority.

FAQ motion progressively enhances native `<details>` with the Web Animations API. Answer height, opacity, and a 6px translation use the existing sampled Material Expressive springs; closing keeps the disclosure open until its animation finishes. Rapid reversals use the current rendered state, and reduced-motion changes settle directly into the requested state. No animation library is added.

The devices section shows one centered laptop with a responsive real app screenshot and Android, Apple, Windows, and Linux platform marks. The agents section uses locally hosted Claude Code, Codex, and OpenCode SVGs, with provenance in `static/android/brands/icons-credits.json`.

The CLI demo is a keyboard-accessible set of three tabs, using genuine command output captured from the isolated local demo account in `static/android/cli-demo.json`. It does not execute commands in the visitor’s browser or call an AI service. Commands and output animate together using the existing Material motion helpers. Premium scoped accounts link to the public documentation.

The agents section has a centered H2, a full-width terminal, and three official harness logos on exported Material shape masks. The logo group enters once via IntersectionObserver and the existing Material spring sampler, with a 70ms stagger; reduced motion shows them immediately. The scoped-account guide is a semantic three-step list. Its decorative vertical rail follows the reader’s scroll position via a passive scroll listener and requestAnimationFrame, with ResizeObserver keeping marker positions accurate after reflow. Highlighted steps indicate reading position, not completed account setup.

The Powerful links tab uses a real Pixel 8 Pro recording: the fetched GitHub issue at `https://github.com/dylanaraps/neofetch/issues/922`, typing `[p`, the native note suggestions, and inserting the selected link. It is encoded with `scripts/android-screenshots/encode-links.py RAW_RECORDINGS_DIR`, using AVFoundation to decode the native input and CoreGraphics for smooth 60fps camera transforms. The other four demos retain their existing still-camera renderer. Raw captures use `screenrecord --size 720x1600` to avoid the emulator’s default pillarboxing.

The navbar download stays hidden while the hero is visible. After the hero has scrolled completely out of view, it becomes available in the existing scroll-up navigation. The agents terminal and scope timeline share a two-column grid; the terminal sticks below the navbar until their parent ends. Narrow screens stack the two for readability.

The floating tool shapes use precomputed Material colors derived from their SVG logos.
`npm ci --prefix scripts/material-colors` installs the optional authoring dependencies;
`npm --prefix scripts/material-colors run generate` regenerates the marked CSS block
and `scripts/material-colors/colors.json` (source colors, asset hashes, and all tones).
`build-content.sh` also regenerates these colors when those dependencies are installed.
Without them, the committed CSS works as-is. No color extraction library runs in the browser.

Extraction rasterizes each logo on transparency, quantizes opaque pixels with Google's
Material Color Utilities, and harmonizes the selected color toward each blue, green,
or clay theme. Neutral logos borrow a low-chroma theme tint. Light surfaces use HCT
tone 92 and dark-mode surfaces tone 80, keeping black logo details readable. Logo
artwork itself is unchanged. Cursor tracking and trailing shape transforms are preserved.

Scroll entrances on the native feature list, pricing cards, and laptop stage use
`data-scroll-reveal`. They run once with the existing sampled M3 Expressive springs:
spatial damping ratio 0.8 / stiffness 380, effects damping ratio 1 / stiffness 1600
(mass 1). Lists overlap by 65/110ms; the pricing pair by 90ms. No parent and child
animate their entrances together. Keyboard focus reveals pending content immediately;
reduced motion and no-JS visitors receive the normal visible content.

On desktop viewports at least 1001px wide and 700px tall, the Markdown tour stays
sticky while normal scrolling selects the five features. Each feature receives
0.8 viewport heights (at least 560px) of scroll distance. A 24px boundary dead band
avoids replay on small direction changes. Button and keyboard selection jump to
that feature's scroll interval; wheel/pointer input can interrupt the jump. The
section releases normally after the last interval. Small viewports, reduced motion,
and no-JS use the manual tab layout. Scene changes use the existing Material springs.
