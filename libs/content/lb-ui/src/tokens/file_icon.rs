//! Vault object icons: Lockbook's authentic isometric brand mark paired with
//! 8 Accent-driven, Twemoji-inspired borderless `24×24` SVGs (`Folder`,
//! `FolderOpen`, `Note`, `Drawing`, `Image`, `Pdf`, `Code`, `Thread`).
//!
//! Each icon resolves its colors from the active role-based [`ColorSystem`],
//! rasterizes once per `(icon, tone, hue_override, physical_px, hash)` via
//! `resvg`, and caches as an `egui::TextureHandle` so per-frame painting is a
//! single textured GPU quad that transparently respects `PaintCtx` opacity and
//! offset transforms.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use egui::load::SizedTexture;
use egui::{Color32, ColorImage, Context, Id, Pos2, Rect, TextureHandle, TextureOptions, vec2};
use workspace_rs::theme::palette_v2::Mode;

use crate::core::PaintCtx;
use crate::tokens::color::{ColorSystem, Hue};

/// Lockbook's 9 vault object / file types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileIcon {
    Lockbook,
    Folder,
    FolderOpen,
    Note,
    Drawing,
    Image,
    Pdf,
    Code,
    Thread,
}

impl FileIcon {
    pub const ALL: [Self; 9] = [
        Self::Lockbook,
        Self::Folder,
        Self::FolderOpen,
        Self::Note,
        Self::Drawing,
        Self::Image,
        Self::Pdf,
        Self::Code,
        Self::Thread,
    ];

    pub const fn is_folder(self) -> bool {
        matches!(self, Self::Lockbook | Self::Folder | Self::FolderOpen)
    }

    pub const fn with_open(self, open: bool) -> Self {
        match (self, open) {
            (Self::Folder, true) => Self::FolderOpen,
            (Self::FolderOpen, false) => Self::Folder,
            _ => self,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Lockbook => "Lockbook",
            Self::Folder => "Folder",
            Self::FolderOpen => "Open folder",
            Self::Note => "Note",
            Self::Drawing => "Drawing",
            Self::Image => "Image",
            Self::Pdf => "PDF",
            Self::Code => "Code",
            Self::Thread => "Thread",
        }
    }
}

/// Active theme-accent rendering vs calm neutral monochrome (for inactive tabs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FileIconTone {
    #[default]
    Color,
    Neutral,
}

#[derive(Clone, Default)]
struct FileIconCache {
    textures: HashMap<(FileIcon, FileIconTone, u32, u64), TextureHandle>,
}

/// Paint a crisp `resvg`-rasterized vault object icon centered at `center`.
///
/// Follows the active theme accent by default; pass `hue_override` to tint a
/// folder (or any object) in a custom per-file color. Transparently respects
/// [`PaintCtx`] opacity and offset transforms.
pub fn paint_file_icon(
    p: &mut PaintCtx<'_>,
    center: Pos2,
    size: f32,
    icon: FileIcon,
    tone: FileIconTone,
    hue_override: Option<Hue>,
    cs: &ColorSystem,
) {
    if p.opacity() <= 0.001 {
        return;
    }
    let ctx = p.painter().ctx();
    let tex = get_or_rasterize(ctx, icon, tone, hue_override, size, cs);
    let rect = Rect::from_center_size(p.apply_pos(center), vec2(size, size));
    let a = (p.opacity().clamp(0.0, 1.0) * 255.0).round() as u8;
    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, a);
    p.painter().image(
        tex.id,
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        tint,
    );
    p.record_icon();
}

fn get_or_rasterize(
    ctx: &Context,
    icon: FileIcon,
    tone: FileIconTone,
    hue_override: Option<Hue>,
    logical_size: f32,
    cs: &ColorSystem,
) -> SizedTexture {
    let physical = (logical_size * ctx.pixels_per_point()).ceil().max(1.0) as u32;
    let svg = build_svg(icon, tone, hue_override, cs);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    svg.hash(&mut hasher);
    let theme_hash = hasher.finish();

    let cache_id = Id::unique("lb_ui_file_icon_svg_cache");
    let key = (icon, tone, physical, theme_hash);

    if let Some(tex) = ctx.data(|d| {
        d.get_temp::<FileIconCache>(cache_id)
            .and_then(|c| c.textures.get(&key).map(SizedTexture::from_handle))
    }) {
        return tex;
    }

    let img = rasterize_svg(&svg, physical);
    let handle = ctx.load_texture(
        format!("lb_file_icon_{icon:?}_{tone:?}_{physical}_{theme_hash:x}"),
        img,
        TextureOptions::LINEAR,
    );
    let sized = SizedTexture::from_handle(&handle);
    ctx.data_mut(|d| {
        let mut cache = d.get_temp::<FileIconCache>(cache_id).unwrap_or_default();
        if cache.textures.len() > 512 {
            cache.textures.clear();
        }
        cache.textures.insert(key, handle);
        d.insert_temp(cache_id, cache);
    });
    sized
}

fn rasterize_svg(svg: &str, px: u32) -> ColorImage {
    let fallible = || -> Option<ColorImage> {
        let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
        let size = tree.size();
        let scale = px as f32 / size.width().max(size.height());
        let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
        let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let pixels = pixmap
            .pixels()
            .iter()
            .map(|p| Color32::from_rgba_premultiplied(p.red(), p.green(), p.blue(), p.alpha()))
            .collect();
        Some(ColorImage::new([px as usize; 2], pixels))
    };
    fallible().unwrap_or_else(|| ColorImage::filled([px as usize; 2], Color32::TRANSPARENT))
}

fn hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// Paper & card tokens mapped 100% verbatim to steps of `cs.neutral.scale`
/// (zero ad-hoc color mixing):
/// - **Light mode**: crisp white sheets (`step 1`) with subtle neutral rim (`step 6`).
/// - **Dark mode (`D1`)**: quiet dark elevated cards (`step 4`) with crisp rim & fold
///   (`step 7`) so non-OLED LCDs never suffer white halation bloom over accent marks.
struct PaperTokens {
    body: String,
    fold: String,
    crease: String,
    line: String,
    lip: String,
    stroke_attr: String,
    book_page: String,
    book_line: String,
}

fn paper_tokens(cs: &ColorSystem, neutral_only: bool) -> PaperTokens {
    let s = cs.neutral.scale;
    if neutral_only {
        return match cs.mode {
            Mode::Dark => PaperTokens {
                body: hex(s.step(3)),
                fold: hex(s.step(5)),
                crease: hex(s.step(2)),
                line: hex(s.step(7)),
                lip: hex(s.step(2)),
                stroke_attr: format!(r##" stroke="{}" stroke-width="0.9""##, hex(s.step(5))),
                book_page: hex(s.step(9)),
                book_line: hex(s.step(6)),
            },
            Mode::Light => PaperTokens {
                body: hex(s.step(3)),
                fold: hex(s.step(5)),
                crease: hex(s.step(6)),
                line: hex(s.step(8)),
                lip: hex(s.step(4)),
                stroke_attr: format!(r##" stroke="{}" stroke-width="0.9""##, hex(s.step(6))),
                book_page: hex(s.step(2)),
                book_line: hex(s.step(7)),
            },
        };
    }

    match cs.mode {
        Mode::Dark => {
            let rim = hex(s.step(7));
            PaperTokens {
                body: hex(s.step(4)),
                fold: rim.clone(),
                crease: hex(s.step(2)),
                line: hex(s.step(9)),
                lip: hex(s.step(2)),
                stroke_attr: format!(r##" stroke="{rim}" stroke-width="0.9""##),
                book_page: hex(s.step(11)),
                book_line: hex(s.step(8)),
            }
        }
        Mode::Light => {
            let rim = hex(s.step(6));
            PaperTokens {
                body: hex(s.step(1)),
                fold: hex(s.step(3)),
                crease: rim.clone(),
                line: hex(s.step(8)),
                lip: hex(s.step(4)),
                stroke_attr: format!(r##" stroke="{rim}" stroke-width="0.9""##),
                book_page: hex(s.step(1)),
                book_line: hex(s.step(8)),
            }
        }
    }
}

fn folded_sheet_svg(p: &PaperTokens, x_shift: f32) -> String {
    let (body, fold, crease, stroke) = (&p.body, &p.fold, &p.crease, &p.stroke_attr);
    format!(
        r##"<g transform="translate({x_shift}, 0)">
  <path d="M 6.0 2.2 H 14.2 L 19.8 7.8 V 19.6 C 19.8 20.82 18.82 21.8 17.6 21.8 H 6.0 C 4.78 21.8 3.8 20.82 3.8 19.6 V 4.4 C 3.8 3.18 4.78 2.2 6.0 2.2 Z" fill="{body}"{stroke}/>
  <path d="M 13.4 2.2 H 14.2 V 7.0 C 14.2 7.44 14.56 7.8 15.0 7.8 H 19.8 V 8.8 H 14.8 C 13.92 8.8 13.2 8.08 13.2 7.2 V 2.2 Z" fill="{crease}"/>
  <path d="M 14.2 2.2 V 6.6 C 14.2 7.26 14.74 7.8 15.4 7.8 H 19.8 Z" fill="{fold}"/>
</g>"##
    )
}

/// Build the theme-resolved `24×24` SVG markup for `(icon, tone, hue_override)`.
///
/// Every color is pulled verbatim from the pre-baked `ColorSystem` palette—zero
/// runtime mixing, zero hardcoded hues, zero `Color32::WHITE` literals.
pub fn build_svg(
    icon: FileIcon,
    tone: FileIconTone,
    hue_override: Option<Hue>,
    cs: &ColorSystem,
) -> String {
    let neutral_only = tone == FileIconTone::Neutral;
    let p = paper_tokens(cs, neutral_only);
    let pal = hue_override.map(|h| cs.hue(h)).unwrap_or_else(|| cs.accent());
    let ns = cs.neutral.scale;

    // Container lighting tones (`L(front) > L(mid) > L(back)` guaranteed by ColorSystem).
    let (back, mid, front, hi, deep, on_front) = if neutral_only {
        match cs.mode {
            Mode::Dark => (
                hex(ns.step(6)),
                hex(ns.step(7)),
                hex(ns.step(9)),
                hex(ns.step(11)),
                hex(ns.step(1)),
                hex(ns.step(1)),
            ),
            Mode::Light => (
                hex(ns.step(9)),
                hex(ns.step(8)),
                hex(ns.step(7)),
                hex(ns.step(4)),
                hex(ns.step(11)),
                hex(ns.step(1)),
            ),
        }
    } else {
        (
            hex(pal.icon_back),
            hex(pal.icon_mid),
            hex(pal.icon_front),
            hex(pal.icon_highlight),
            hex(pal.icon_deep),
            hex(pal.icon_on_front),
        )
    };

    // Single vivid accent tone used by all 6 leaf icons (`Note`, `Drawing`, `Image`, `PDF`, `Code`, `Thread`).
    let leaf_accent = if neutral_only {
        hex(match cs.mode {
            Mode::Dark => ns.step(9),
            Mode::Light => ns.step(9),
        })
    } else {
        front.clone()
    };
    let on_leaf_accent = if neutral_only { hex(ns.step(1)) } else { on_front.clone() };

    match icon {
        // 0. Lockbook root brand mark — authentic isometric hardcover rebuilt from `docs/graphics/logo.svg`
        FileIcon::Lockbook => {
            let edge_svg = match cs.mode {
                Mode::Dark => String::new(),
                Mode::Light => {
                    let edge = &p.book_line;
                    format!(
                        r##"<path d="M 21.82 11.43 L 21.82 14.54" stroke="{edge}" stroke-width="0.7" stroke-linecap="round"/>"##
                    )
                }
            };
            let (page_fill, page_line) = (&p.book_page, &p.book_line);

            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 13.37 19.91 L 21.90 14.35 Q 22.20 14.15 22.20 14.51 L 22.20 14.59 Q 22.20 14.95 21.91 15.16 L 13.85 20.84 Q 13.70 20.95 13.55 20.84 L 13.37 20.71 Z" fill="{back}"/>
  <path d="M 13.70 16.94 L 21.61 11.35 Q 21.82 11.21 21.82 11.46 L 21.82 14.41 Q 21.82 14.66 21.61 14.81 L 13.70 20.39 Z" fill="{page_fill}"/>
  {edge_svg}
  <path d="M 14.12 18.42 L 21.43 13.27" stroke="{page_line}" stroke-width="0.55" stroke-linecap="round"/>
  <path d="M 14.12 17.79 L 21.43 12.63" stroke="{page_line}" stroke-width="0.55" stroke-linecap="round"/>
  <path d="M 13.70 16.58 L 21.91 10.79 Q 22.20 10.58 22.20 10.94 L 22.20 11.02 Q 22.20 11.38 21.91 11.59 L 13.99 17.17 Q 13.70 17.38 13.70 17.03 Z" fill="{mid}"/>
  <path d="M 1.80 8.80 Q 1.80 8.20 2.29 8.55 L 13.47 16.42 Q 13.70 16.58 13.70 16.86 L 13.70 20.31 Q 13.70 20.95 13.18 20.58 L 2.39 12.98 Q 1.80 12.57 1.80 11.85 Z" fill="{back}"/>
  <path d="M 2.45 8.66 Q 1.80 8.20 2.45 7.74 L 9.65 2.67 Q 10.30 2.20 10.95 2.66 L 21.55 10.12 Q 22.20 10.58 21.55 11.04 L 14.35 16.12 Q 13.70 16.58 13.05 16.12 Z" fill="{front}"/>
  <path d="M 3.17 9.16 L 12.33 15.62" stroke="{hi}" stroke-opacity="0.50" stroke-width="0.65" stroke-linecap="round"/>
  <ellipse cx="10.72" cy="8.30" rx="1.89" ry="1.32" fill="{deep}"/>
  <path d="M 11.24 9.50 Q 11.16 9.55 11.23 9.63 L 12.91 11.46 Q 13.20 11.77 13.55 11.54 L 15.35 10.41 Q 15.70 10.18 15.33 10.00 L 12.64 8.66 Q 12.55 8.62 12.47 8.67 Z" fill="{deep}"/>
  <path d="M 15.82 17.43 Q 15.82 17.23 15.99 17.11 L 17.36 16.14 Q 17.52 16.03 17.52 16.23 L 17.52 19.94 Q 17.52 20.18 17.28 20.18 L 16.77 20.18 Q 16.67 20.18 16.61 20.26 L 15.99 20.98 Q 15.82 21.18 15.82 20.92 Z" fill="{front}"/>
  <path d="M 15.82 17.33 Q 15.82 17.23 15.91 17.17 L 17.44 16.08 Q 17.52 16.03 17.52 16.13 L 17.52 16.39 Q 17.52 16.49 17.44 16.55 L 15.91 17.63 Q 15.82 17.69 15.82 17.59 Z" fill="{back}" fill-opacity="0.45"/>
</svg>"##
            )
        }

        // 1. Folder (closed) — Twemoji 1f4c1 scooped front pocket
        FileIcon::Folder => format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <g transform="translate(1.0, 1.0) scale(0.6111)">
    <path fill="{back}" d="M0 29c0 2.209 1.791 4 4 4h24c2.209 0 4-1.791 4-4V12c0-2.209-1.791-4-4-4h-9c-3.562 0-3-5-8.438-5H4C1.791 3 0 4.791 0 7v22z"/>
    <path fill="{front}" d="M30 10h-6.562C18 10 18.562 15 15 15H6c-2.209 0-4 1.791-4 4v10c0 .553-.448 1-1 1s-1-.447-1-1c0 2.209 1.791 4 4 4h26c2.209 0 4-1.791 4-4V14c0-2.209-1.791-4-4-4z"/>
  </g>
</svg>"##
        ),

        // 2. Folder (open) — Twemoji 1f4c2 tilted scooped front flap
        FileIcon::FolderOpen => format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <g transform="translate(1.0, 1.0) scale(0.6111)">
    <path fill="{back}" d="M0 29c0 2.209 1.791 4 4 4h24c2.209 0 4-1.791 4-4V12c0-2.209-1.791-4-4-4h-9c-3.562 0-3-5-8.438-5H4C1.791 3 0 4.791 0 7v22z"/>
    <path fill="{front}" d="M32.336 12h-6.562c-5.438 0-5.383 5-8.945 5h-9c-2.209 0-4.182 1.791-4.406 4l-.493 3.874L2.406 29l-.02-.002c-.116.607-.672.999-1.3.999-.643 0-1.106-.507-1.074-1.144C.01 28.903 0 28.95 0 29c0 2.004 1.478 3.648 3.4 3.939.177.038.371.061.6.061h26c2.209 0 4.182-1.791 4.406-4l1.523-13c.225-2.209-1.384-4-3.593-4z"/>
  </g>
</svg>"##
        ),

        // 3. Note (.md) — folded sheet + single-tone Accent heading bar + 2 neutral lines
        FileIcon::Note => {
            let sheet = folded_sheet_svg(&p, 0.0);
            let line = &p.line;
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  {sheet}
  <rect x="6.8" y="10.2" width="9.8" height="2.2" rx="1.1" fill="{leaf_accent}"/>
  <rect x="6.8" y="13.9" width="9.8" height="1.7" rx="0.85" fill="{line}"/>
  <rect x="6.8" y="17.1" width="6.6" height="1.7" rx="0.85" fill="{line}"/>
</svg>"##
            )
        }

        // 4. Drawing (.svg) — clean rounded artboard + single-tone Accent S-curve & endpoints
        FileIcon::Drawing => {
            let (body, stroke) = (&p.body, &p.stroke_attr);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <rect x="2.6" y="2.6" width="18.8" height="18.8" rx="3.4" fill="{body}"{stroke}/>
  <path d="M 7.0 16.8 C 7.0 10.2, 17.0 13.8, 17.0 7.2" fill="none" stroke="{leaf_accent}" stroke-width="2.6" stroke-linecap="round"/>
  <circle cx="7.0" cy="16.8" r="2.2" fill="{leaf_accent}"/>
  <circle cx="17.0" cy="7.2" r="2.2" fill="{leaf_accent}"/>
</svg>"##
            )
        }

        // 5. Image (.png) — card + neutral back hill + single-tone Accent front hill & sun (`I4`)
        FileIcon::Image => {
            let (body, line, stroke) = (&p.body, &p.line, &p.stroke_attr);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <defs>
    <clipPath id="img_clip">
      <rect x="1.8" y="3.4" width="20.4" height="17.2" rx="3.0"/>
    </clipPath>
  </defs>
  <rect x="1.8" y="3.4" width="20.4" height="17.2" rx="3.0" fill="{body}"{stroke}/>
  <g clip-path="url(#img_clip)">
    <circle cx="16.2" cy="8.0" r="2.1" fill="{leaf_accent}"/>
    <path d="M 9.8 20.8 L 15.4 12.4 C 15.9 11.65 16.9 11.65 17.4 12.4 L 22.8 20.8 Z" fill="{line}"/>
    <path d="M 1.4 20.8 L 7.8 10.8 C 8.35 10.0 9.45 10.0 10.0 10.8 L 16.6 20.8 Z" fill="{leaf_accent}"/>
  </g>
  <rect x="1.8" y="3.4" width="20.4" height="17.2" rx="3.0" fill="none"{stroke}/>
</svg>"##
            )
        }

        // 6. PDF (.pdf) — folded sheet + protruding single-tone Accent PDF badge pill (`P1`)
        FileIcon::Pdf => {
            let sheet = folded_sheet_svg(&p, 0.8);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  {sheet}
  <rect x="2.0" y="11.4" width="15.8" height="7.2" rx="1.8" fill="{leaf_accent}"/>
  <g fill="none" stroke="{on_leaf_accent}" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round">
    <path d="M 4.4 17.0 V 13.0 H 5.9 C 6.7 13.0 7.15 13.45 7.15 14.2 C 7.15 14.95 6.7 15.4 5.9 15.4 H 4.4"/>
    <path d="M 8.9 17.0 V 13.0 H 10.1 C 11.2 13.0 11.85 13.8 11.85 15.0 C 11.85 16.2 11.2 17.0 10.1 17.0 Z"/>
    <path d="M 13.6 17.0 V 13.0 H 15.8 M 13.6 15.0 H 15.3"/>
  </g>
</svg>"##
            )
        }

        // 7. Code (.rs) — window card + single-tone Accent `< >` and neutral `/` (`K3`)
        FileIcon::Code => {
            let (body, fold, crease, line, stroke) =
                (&p.body, &p.fold, &p.crease, &p.line, &p.stroke_attr);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <rect x="1.8" y="3.8" width="20.4" height="16.4" rx="3.0" fill="{body}"{stroke}/>
  <path d="M 4.8 3.8 H 19.2 C 20.86 3.8 22.2 5.14 22.2 6.8 V 7.8 H 1.8 V 6.8 C 1.8 5.14 3.14 3.8 4.8 3.8 Z" fill="{fold}"/>
  <circle cx="4.8" cy="5.8" r="0.85" fill="{crease}"/>
  <circle cx="7.4" cy="5.8" r="0.85" fill="{crease}"/>
  <path d="M 8.2 11.4 L 5.2 14.0 L 8.2 16.6" fill="none" stroke="{leaf_accent}" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M 15.8 11.4 L 18.8 14.0 L 15.8 16.6" fill="none" stroke="{leaf_accent}" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>
  <line x1="13.2" y1="10.8" x2="10.8" y2="17.2" stroke="{line}" stroke-width="1.9" stroke-linecap="round"/>
</svg>"##
            )
        }

        // 8. Thread (.thread) — R3 speech bubble + single-tone Accent top line + neutral line (`T1`)
        FileIcon::Thread => {
            let (body, lip, line, stroke) = (&p.body, &p.lip, &p.line, &p.stroke_attr);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 5.6 3.8 H 18.4 C 20.39 3.8, 22.0 5.41, 22.0 7.4 V 15.0 C 22.0 16.99, 20.39 18.6, 18.4 18.6 H 10.0 L 6.2 21.9 Q 5.6 22.4 5.6 21.6 V 18.6 C 3.61 18.6, 2.0 16.99, 2.0 15.0 V 7.4 C 2.0 5.41, 3.61 3.8, 5.6 3.8 Z" fill="{lip}"/>
  <path d="M 5.6 3.0 H 18.4 C 20.39 3.0, 22.0 4.61, 22.0 6.6 V 13.8 C 22.0 15.79, 20.39 17.4, 18.4 17.4 H 10.0 L 6.2 20.7 Q 5.6 21.2 5.6 20.4 V 17.4 C 3.61 17.4, 2.0 15.79, 2.0 13.8 V 6.6 C 2.0 4.61, 3.61 3.0, 5.6 3.0 Z" fill="{body}"{stroke}/>
  <rect x="6.2" y="7.5" width="11.6" height="2.2" rx="1.1" fill="{leaf_accent}"/>
  <rect x="6.2" y="11.4" width="7.8" height="1.9" rx="0.95" fill="{line}"/>
</svg>"##
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::color::{Accent, ThemeSeed};

    #[test]
    fn all_file_icons_rasterize_cleanly_in_light_and_dark() {
        for mode in [Mode::Dark, Mode::Light] {
            for accent in [Accent::Yellow, Accent::Blue, Accent::Ink] {
                let mut seed = ThemeSeed::mnemonic();
                seed.accent = accent;
                let cs = ColorSystem::derive(seed, mode);
                for tone in [FileIconTone::Color, FileIconTone::Neutral] {
                    for icon in FileIcon::ALL {
                        let svg = build_svg(icon, tone, None, &cs);
                        let img = rasterize_svg(&svg, 48);
                        let covered = img.pixels.iter().filter(|p| p.a() > 16).count();
                        assert!(
                            covered > 120,
                            "file icon {icon:?} ({accent:?}, {tone:?}) rasterized too few pixels ({covered})"
                        );
                    }
                }
            }
        }
    }
}
