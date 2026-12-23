//! Proposed layered 24×24 SVG object icons for Lockbook's major vault file
//! types (`Folder`, `Note`, `Drawing`, `Image`, `PDF`, `Code`).
//!
//! Follows the exact rasterization pattern established in
//! `workspace::tab::chat::glyphs`: each icon is a clean `24×24` SVG template
//! whose semantic color tokens are resolved from the active 12-step OKLCH
//! [`ColorSystem`], rasterized once per `(icon, variant, physical_px, theme_hash)`
//! via `resvg`, and cached as an `egui::TextureHandle` so per-frame painting is
//! a single GPU textured quad.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use egui::load::SizedTexture;
use egui::{
    Color32, ColorImage, Context, Id, Pos2, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;
use workspace_rs::workspace::ThreadBadge;

use super::color::{Accent, ColorSystem, Hue, Scale12};
use super::elements::FileIconPalette;

/// Lockbook's major vault object / file types.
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
    pub const ALL: [Self; 7] = [
        Self::Folder,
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

    /// Return the open or closed folder variant when `self` is a folder.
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

    pub const fn ext(self) -> &'static str {
        match self {
            Self::Lockbook | Self::Folder | Self::FolderOpen => "dir",
            Self::Note => ".md",
            Self::Drawing => ".svg",
            Self::Image => ".png",
            Self::Pdf => ".pdf",
            Self::Code => ".rs",
            Self::Thread => ".thread",
        }
    }

    pub const fn sample_name(self) -> &'static str {
        match self {
            Self::Lockbook => "Lockbook",
            Self::Folder | Self::FolderOpen => "Projects",
            Self::Note => "Roadmap",
            Self::Drawing => "Wireframe",
            Self::Image => "Header",
            Self::Pdf => "Spec",
            Self::Code => "Parser",
            Self::Thread => "Sync Race",
        }
    }

    /// Matching Phosphor 2.1 glyph used when `FolderIconStyle::Phosphor` is selected.
    pub const fn phosphor_glyph(self) -> &'static str {
        match self {
            Self::Lockbook => phosphor::LOCK_SIMPLE,
            Self::Folder => phosphor::FOLDER,
            Self::FolderOpen => phosphor::FOLDER_OPEN,
            Self::Note => phosphor::FILE_TEXT,
            Self::Drawing => phosphor::PENCIL,
            Self::Image => phosphor::IMAGE_SQUARE,
            Self::Pdf => phosphor::FILE_PDF,
            Self::Code => phosphor::CODE,
            Self::Thread => phosphor::CHATS,
        }
    }

    /// Resting tint when rendered as a Phosphor glyph under `palette`.
    pub fn phosphor_color(self, cs: &ColorSystem, palette: FileIconPalette) -> Color32 {
        match palette {
            FileIconPalette::Accent => match self {
                Self::Lockbook | Self::Folder | Self::FolderOpen => cs.accent().solid(),
                _ => cs.accent().text_low(),
            },
            FileIconPalette::PerType => match self {
                Self::Lockbook | Self::Folder | Self::FolderOpen => cs.accent().solid(),
                Self::Note => cs.neutral.text_low(),
                Self::Drawing => cs.scale(Hue::Magenta).text_low(),
                Self::Image => cs.scale(Hue::Green).text_low(),
                Self::Pdf => cs.scale(Hue::Red).text_low(),
                Self::Code => cs.scale(Hue::Blue).text_low(),
                Self::Thread => cs.scale(Hue::Cyan).text_low(),
            },
        }
    }
}

/// Rendering style for custom vault object icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileIconVariant {
    /// Multi-layer 24×24 SVG with crisp paper borders, catchlight creases, and
    /// full semantic color accents.
    LayeredSvg,
    /// Multi-layer 24×24 SVG preserving every layer and silhouette in calm
    /// neutral monochrome (used for inactive tabs and muted/disabled rows).
    LayeredSvgNeutral,
}

#[derive(Clone, Default)]
struct FileIconCache {
    textures: HashMap<(FileIcon, FileIconVariant, u32, u64), TextureHandle>,
}

/// Paint a crisp `resvg`-rasterized vault object icon centered at `center`.
pub fn paint_file_icon(
    ui: &Ui, center: Pos2, logical_size: f32, icon: FileIcon, variant: FileIconVariant,
    palette: FileIconPalette, cs: &ColorSystem,
) {
    paint_file_icon_alpha(ui, center, logical_size, icon, variant, palette, cs, 1.0);
}

/// Paint a crisp `resvg`-rasterized vault object icon centered at `center` with
/// an overall opacity multiplier (`alpha` in `0.0..=1.0`, e.g. for quiet
/// inactive tabs).
#[allow(clippy::too_many_arguments)]
pub fn paint_file_icon_alpha(
    ui: &Ui, center: Pos2, logical_size: f32, icon: FileIcon, variant: FileIconVariant,
    palette: FileIconPalette, cs: &ColorSystem, alpha: f32,
) {
    let tex = get_or_rasterize(ui.ctx(), icon, variant, palette, logical_size, cs);
    let rect = Rect::from_center_size(center, vec2(logical_size, logical_size));
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let tint = Color32::from_rgba_unmultiplied(255, 255, 255, a);
    ui.painter().image(
        tex.id,
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        tint,
    );
}

/// Paint a crisp thread status indicator tucked at the top-right corner of a
/// `.thread` icon with a cutout halo in `ground` so it reads cleanly in both
/// Light and Dark themes on any surface:
/// - `ThreadBadge::Unseen`: solid accent dot (an agent turn finished).
/// - `ThreadBadge::Running`: hollow accent ring (an agent turn is in progress).
pub fn paint_thread_badge_dot(
    ui: &Ui, icon_center: Pos2, icon_size: f32, badge: ThreadBadge, ground: Color32,
    cs: &ColorSystem,
) {
    if badge == ThreadBadge::None {
        return;
    }

    let half = icon_size * 0.5;
    let dot_center = pos2(icon_center.x + half * 0.72, icon_center.y - half * 0.68);
    let dot_col =
        if ground == cs.accent().solid() { cs.accent().on_solid } else { cs.accent().solid() };
    let painter = ui.painter();

    match badge {
        ThreadBadge::None => {}
        ThreadBadge::Unseen => {
            let dot_r = 3.0_f32;
            let halo_w = 1.5_f32;
            painter.circle_filled(dot_center, dot_r + halo_w, ground);
            painter.circle_filled(dot_center, dot_r, dot_col);
        }
        ThreadBadge::Running => {
            let ring_r = 2.5_f32;
            let stroke_w = 1.5_f32;
            let halo_w = 1.25_f32;
            painter.circle_filled(dot_center, ring_r + stroke_w * 0.5 + halo_w, ground);
            painter.circle_stroke(dot_center, ring_r, egui::Stroke::new(stroke_w, dot_col));
        }
    }
}

fn get_or_rasterize(
    ctx: &Context, icon: FileIcon, variant: FileIconVariant, palette: FileIconPalette,
    logical_size: f32, cs: &ColorSystem,
) -> SizedTexture {
    let physical = (logical_size * ctx.pixels_per_point()).ceil().max(1.0) as u32;
    let svg = build_svg(icon, variant, palette, cs);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    svg.hash(&mut hasher);
    let theme_hash = hasher.finish();

    let cache_id = Id::unique("design_lab_file_icon_svg_cache");
    let key = (icon, variant, physical, theme_hash);

    if let Some(tex) = ctx.data(|d| {
        d.get_temp::<FileIconCache>(cache_id)
            .and_then(|c| c.textures.get(&key).map(SizedTexture::from_handle))
    }) {
        return tex;
    }

    let img = rasterize_svg(&svg, physical);
    let handle = ctx.load_texture(
        format!("file_icon_{:?}_{:?}_{physical}_{theme_hash:x}", icon, variant),
        img,
        TextureOptions::LINEAR,
    );
    let sized = SizedTexture::from_handle(&handle);
    ctx.data_mut(|d| {
        let mut cache = d.get_temp::<FileIconCache>(cache_id).unwrap_or_default();
        // Bound cache growth if user sweeps through many themes/accents
        if cache.textures.len() > 512 {
            cache.textures.clear();
        }
        cache.textures.insert(key, handle);
        d.insert_temp(cache_id, cache);
    });
    sized
}

/// Rasterize a `24×24` SVG into a full-color premultiplied RGBA `ColorImage`.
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

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// Paper sheet palette shared across Note, Drawing, PDF, and Code so every
/// document icon feels cut from the same unified desk-paper family.
struct PaperTokens {
    sheet: String,
    fold: String,
    border: String,
    heading: String,
    lines: String,
}

fn paper_tokens(cs: &ColorSystem) -> PaperTokens {
    let n = cs.neutral;
    match cs.mode {
        Mode::Light => PaperTokens {
            sheet: hex(mix(n.app_bg(), n.subtle_bg(), 0.45)),
            fold: hex(n.ui_bg_active()),
            border: hex(n.border()),
            heading: hex(n.text_low()),
            lines: hex(n.border_hover()),
        },
        Mode::Dark => PaperTokens {
            sheet: hex(n.ui_bg()),
            fold: hex(n.border()),
            border: hex(n.border_hover()),
            heading: hex(n.text_low()),
            lines: hex(mix(n.border_hover(), n.text_low(), 0.35)),
        },
    }
}

/// Two-tone back/front shade pair for a given semantic hue in the active mode.
fn two_tone_colors(cs: &ColorSystem, hue_scale: Scale12) -> (Color32, Color32) {
    match cs.mode {
        Mode::Light => {
            // Darker rich back layer + lighter luminous front layer
            let back = mix(hue_scale.solid(), hue_scale.text_low(), 0.22);
            let front = mix(hue_scale.solid(), Color32::WHITE, 0.36);
            (back, front)
        }
        Mode::Dark => {
            // Deep saturated back layer + brighter luminous front layer
            let back = mix(hue_scale.border(), hue_scale.solid(), 0.45);
            let front = mix(hue_scale.solid(), Color32::WHITE, 0.16);
            (back, front)
        }
    }
}

fn two_tone_hue(cs: &ColorSystem, hue_scale: Scale12) -> (String, String) {
    let (back, front) = two_tone_colors(cs, hue_scale);
    (hex(back), hex(front))
}

/// Resolve the active semantic scale for `icon` under `palette`.
fn scale_for(icon: FileIcon, palette: FileIconPalette, cs: &ColorSystem) -> (Scale12, bool) {
    let mono_acc = cs.seed.accent == Accent::Ink;
    match palette {
        FileIconPalette::Accent => (cs.accent(), mono_acc),
        FileIconPalette::PerType => match icon {
            FileIcon::Lockbook | FileIcon::Folder | FileIcon::FolderOpen => (cs.accent(), mono_acc),
            FileIcon::Note => (cs.neutral, true),
            FileIcon::Drawing => (cs.scale(Hue::Magenta), false),
            FileIcon::Image => (cs.scale(Hue::Green), false),
            FileIcon::Pdf => (cs.scale(Hue::Red), false),
            FileIcon::Code => (cs.scale(Hue::Blue), false),
            FileIcon::Thread => (cs.scale(Hue::Cyan), false),
        },
    }
}

/// Build the theme-resolved `24×24` SVG markup for `(icon, variant, palette)`.
pub fn build_svg(
    icon: FileIcon, variant: FileIconVariant, palette: FileIconPalette, cs: &ColorSystem,
) -> String {
    match variant {
        FileIconVariant::LayeredSvg => build_layered_svg(icon, palette, cs, false),
        FileIconVariant::LayeredSvgNeutral => build_layered_svg(icon, palette, cs, true),
    }
}

/// Neutral two-tone `(back, front)` pair for quiet inactive-tab / muted layered icons.
fn neutral_two_tone(cs: &ColorSystem) -> (Color32, Color32) {
    let n = cs.neutral;
    match cs.mode {
        Mode::Dark => (
            mix(n.border(), n.border_hover(), 0.40),
            mix(n.border_hover(), n.text_low(), 0.56),
        ),
        Mode::Light => (
            mix(n.border_hover(), n.text_low(), 0.50),
            mix(n.border(), n.border_hover(), 0.55),
        ),
    }
}

/// Multi-layer `24×24` SVG markup with crisp borders and semantic accents (or calm
/// neutral monochrome when `neutral_only` is true).
fn build_layered_svg(
    icon: FileIcon, palette: FileIconPalette, cs: &ColorSystem, neutral_only: bool,
) -> String {
    let p = paper_tokens(cs);
    let (scale, _) = scale_for(icon, palette, cs);
    let n = cs.neutral;
    let neutral_ink = match cs.mode {
        Mode::Dark => mix(n.border_hover(), n.text_low(), 0.62),
        Mode::Light => mix(n.border_hover(), n.text_low(), 0.70),
    };
    let neutral_soft = match cs.mode {
        Mode::Dark => mix(n.border(), n.border_hover(), 0.60),
        Mode::Light => mix(n.border(), n.border_hover(), 0.45),
    };

    match icon {
        // 0. Lockbook root vault — faithful isometric hardcover rebuilt from `docs/graphics/logo.svg`
        //    in two-tone cover/spine layers, recessed desk-paper pages, mid-page bookmark ribbon,
        //    subtle spine catchlight, and deep high-contrast isometric keyhole.
        FileIcon::Lockbook => {
            let (tab_c, front_c) =
                if neutral_only { neutral_two_tone(cs) } else { two_tone_colors(cs, scale) };
            let mid_c = mix(tab_c, front_c, 0.48);
            let deep_c = if neutral_only {
                match cs.mode {
                    Mode::Dark => mix(n.app_bg(), n.ui_bg(), 0.50),
                    Mode::Light => mix(n.text_high(), n.text_low(), 0.35),
                }
            } else {
                match cs.mode {
                    Mode::Dark => mix(scale.app_bg(), tab_c, 0.48),
                    Mode::Light => mix(scale.text_high(), tab_c, 0.45),
                }
            };
            let hi_c = mix(front_c, Color32::WHITE, if neutral_only { 0.30 } else { 0.48 });

            let (page_fill_c, page_line_c, edge_svg) = match cs.mode {
                Mode::Dark => (
                    if neutral_only {
                        mix(n.text_low(), n.text_high(), 0.40)
                    } else {
                        mix(cs.neutral.text_high(), Color32::WHITE, 0.18)
                    },
                    if neutral_only {
                        mix(n.border_hover(), n.text_low(), 0.50)
                    } else {
                        mix(cs.neutral.text_low(), cs.neutral.text_high(), 0.35)
                    },
                    String::new(),
                ),
                Mode::Light => {
                    let edge = hex(cs.neutral.border_hover());
                    (
                        mix(cs.neutral.app_bg(), cs.neutral.subtle_bg(), 0.72),
                        cs.neutral.border_hover(),
                        format!(
                            r##"<path d="M 21.82 11.43 L 21.82 14.54" stroke="{edge}" stroke-width="0.7" stroke-linecap="round"/>"##
                        ),
                    )
                }
            };

            let tab = hex(tab_c);
            let front = hex(front_c);
            let mid = hex(mid_c);
            let deep = hex(deep_c);
            let hi = hex(hi_c);
            let page_fill = hex(page_fill_c);
            let page_line = hex(page_line_c);

            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 13.37 19.91 L 21.90 14.35 Q 22.20 14.15 22.20 14.51 L 22.20 14.59 Q 22.20 14.95 21.91 15.16 L 13.85 20.84 Q 13.70 20.95 13.55 20.84 L 13.37 20.71 Z" fill="{tab}"/>
  <path d="M 13.70 16.94 L 21.61 11.35 Q 21.82 11.21 21.82 11.46 L 21.82 14.41 Q 21.82 14.66 21.61 14.81 L 13.70 20.39 Z" fill="{page_fill}"/>
  {edge_svg}
  <path d="M 14.12 18.42 L 21.43 13.27" stroke="{page_line}" stroke-width="0.55" stroke-linecap="round"/>
  <path d="M 14.12 17.79 L 21.43 12.63" stroke="{page_line}" stroke-width="0.55" stroke-linecap="round"/>
  <path d="M 13.70 16.58 L 21.91 10.79 Q 22.20 10.58 22.20 10.94 L 22.20 11.02 Q 22.20 11.38 21.91 11.59 L 13.99 17.17 Q 13.70 17.38 13.70 17.03 Z" fill="{mid}"/>
  <path d="M 1.80 8.80 Q 1.80 8.20 2.29 8.55 L 13.47 16.42 Q 13.70 16.58 13.70 16.86 L 13.70 20.31 Q 13.70 20.95 13.18 20.58 L 2.39 12.98 Q 1.80 12.57 1.80 11.85 Z" fill="{tab}"/>
  <path d="M 2.45 8.66 Q 1.80 8.20 2.45 7.74 L 9.65 2.67 Q 10.30 2.20 10.95 2.66 L 21.55 10.12 Q 22.20 10.58 21.55 11.04 L 14.35 16.12 Q 13.70 16.58 13.05 16.12 Z" fill="{front}"/>
  <path d="M 3.17 9.16 L 12.33 15.62" stroke="{hi}" stroke-opacity="0.45" stroke-width="0.65" stroke-linecap="round"/>
  <ellipse cx="10.72" cy="8.30" rx="1.89" ry="1.32" fill="{deep}"/>
  <path d="M 11.24 9.50 Q 11.16 9.55 11.23 9.63 L 12.91 11.46 Q 13.20 11.77 13.55 11.54 L 15.35 10.41 Q 15.70 10.18 15.33 10.00 L 12.64 8.66 Q 12.55 8.62 12.47 8.67 Z" fill="{deep}"/>
  <path d="M 15.82 17.43 Q 15.82 17.23 15.99 17.11 L 17.36 16.14 Q 17.52 16.03 17.52 16.23 L 17.52 19.94 Q 17.52 20.18 17.28 20.18 L 16.77 20.18 Q 16.67 20.18 16.61 20.26 L 15.99 20.98 Q 15.82 21.18 15.82 20.92 Z" fill="{front}"/>
  <path d="M 15.82 17.33 Q 15.82 17.23 15.91 17.17 L 17.44 16.08 Q 17.52 16.03 17.52 16.13 L 17.52 16.39 Q 17.52 16.49 17.44 16.55 L 15.91 17.63 Q 15.82 17.69 15.82 17.59 Z" fill="{tab}" fill-opacity="0.45"/>
</svg>"##
            )
        }

        // 1. Folder (closed) — darker back tab + organic sloped shoulder + lighter luminous front
        FileIcon::Folder => {
            let (tab, front) = if neutral_only {
                let (b, f) = neutral_two_tone(cs);
                (hex(b), hex(f))
            } else {
                two_tone_hue(cs, scale)
            };
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 2 6.2 C 2 4.98 2.98 4 4.2 4 H 8.5 C 9.28 4 10.0 4.4 10.42 5.05 L 11.25 6.32 C 11.58 6.82 12.14 7.12 12.74 7.12 H 19.8 C 21.02 7.12 22 8.1 22 9.32 V 17.8 C 22 19.02 21.02 20 19.8 20 H 4.2 C 2.98 20 2 19.02 2 17.8 Z" fill="{tab}"/>
  <rect x="2" y="8.65" width="20" height="11.35" rx="2.4" fill="{front}"/>
</svg>"##
            )
        }

        // 1b. Folder (open) — same upright back shell & tab with a deeper, wider-tilted luminous front flap
        FileIcon::FolderOpen => {
            let (tab, front) = if neutral_only {
                let (b, f) = neutral_two_tone(cs);
                (hex(b), hex(f))
            } else {
                two_tone_hue(cs, scale)
            };
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 2 6.2 C 2 4.98 2.98 4 4.2 4 H 8.4 C 9.18 4 9.88 4.4 10.30 5.05 L 11.10 6.28 C 11.42 6.78 11.98 7.08 12.58 7.08 H 17.0 C 18.22 7.08 19.2 8.06 19.2 9.28 V 17.8 C 19.2 19.02 18.22 20 17.0 20 H 4.2 C 2.98 20 2 19.02 2 17.8 Z" fill="{tab}"/>
  <path d="M 4.44 13.09 Q 5.10 11.20 7.10 11.20 H 20.30 Q 22.30 11.20 21.64 13.09 L 19.86 18.11 Q 19.20 20.00 17.20 20.00 H 4.00 Q 2.00 20.00 2.66 18.11 Z" fill="{front}"/>
</svg>"##
            )
        }

        // 2. Note (.md) — folded-corner paper sheet + balanced 3-line paragraph block
        FileIcon::Note => {
            let (sheet, border, lines) = (&p.sheet, &p.border, &p.lines);
            let (fold, heading) = if neutral_only {
                (p.fold.clone(), hex(neutral_ink))
            } else {
                match palette {
                    FileIconPalette::Accent => (
                        hex(match cs.mode {
                            Mode::Light => mix(scale.ui_bg_active(), scale.border(), 0.55),
                            Mode::Dark => mix(scale.border(), scale.solid(), 0.35),
                        }),
                        hex(scale.solid()),
                    ),
                    FileIconPalette::PerType => (p.fold.clone(), p.heading.clone()),
                }
            };
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 6.2 2.5 H 14.1 L 19.5 7.9 V 19.3 C 19.5 20.52 18.52 21.5 17.3 21.5 H 6.2 C 4.98 21.5 4 20.52 4 19.3 V 4.7 C 4 3.48 4.98 2.5 6.2 2.5 Z" fill="{sheet}" stroke="{border}" stroke-width="1.15" stroke-linejoin="round"/>
  <path d="M 14.1 2.5 V 6.35 C 14.1 7.21 14.79 7.9 15.65 7.9 H 19.5 Z" fill="{fold}" stroke="{border}" stroke-width="1.0" stroke-linejoin="round"/>
  <line x1="7.0" y1="10.8" x2="16.5" y2="10.8" stroke="{heading}" stroke-width="1.4" stroke-linecap="round"/>
  <line x1="7.0" y1="14.0" x2="16.5" y2="14.0" stroke="{lines}" stroke-width="1.3" stroke-linecap="round"/>
  <line x1="7.0" y1="17.2" x2="13.2" y2="17.2" stroke="{lines}" stroke-width="1.3" stroke-linecap="round"/>
</svg>"##
            )
        }

        // 3. Drawing (.svg) — rounded artboard + crisp slender S-curve & hollow anchor handles
        FileIcon::Drawing => {
            let (sheet, border) = (&p.sheet, &p.border);
            let stroke_col = if neutral_only { hex(neutral_ink) } else { hex(scale.solid()) };
            let soft_col = if neutral_only {
                hex(neutral_soft)
            } else {
                hex(match cs.mode {
                    Mode::Light => mix(scale.solid(), Color32::WHITE, 0.50),
                    Mode::Dark => mix(scale.solid(), cs.neutral.ui_bg(), 0.42),
                })
            };
            let node_fill = hex(match cs.mode {
                Mode::Light => Color32::WHITE,
                Mode::Dark => cs.neutral.app_bg(),
            });
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <rect x="3" y="3" width="18" height="18" rx="3" fill="{sheet}" stroke="{border}" stroke-width="1.15"/>
  <line x1="6.8" y1="16.8" x2="10.2" y2="7.6" stroke="{soft_col}" stroke-width="1.0" stroke-linecap="round"/>
  <path d="M 6.8 16.8 C 6.8 10.6, 17.2 13.4, 17.2 7.2" fill="none" stroke="{stroke_col}" stroke-width="1.5" stroke-linecap="round"/>
  <circle cx="10.2" cy="7.6" r="1.0" fill="{soft_col}"/>
  <rect x="5.5" y="15.5" width="2.6" height="2.6" rx="0.6" fill="{node_fill}" stroke="{stroke_col}" stroke-width="1.2"/>
  <rect x="15.9" y="5.9" width="2.6" height="2.6" rx="0.6" fill="{node_fill}" stroke="{stroke_col}" stroke-width="1.2"/>
</svg>"##
            )
        }

        // 4. Image (.png) — framed sky + sun + layered two-tone mountains
        FileIcon::Image => {
            let (hill_back, hill_front) = if neutral_only {
                let (b, f) = neutral_two_tone(cs);
                (hex(b), hex(f))
            } else {
                two_tone_hue(cs, scale)
            };
            let (sky, sun) = if neutral_only {
                (
                    p.sheet.clone(),
                    hex(match cs.mode {
                        Mode::Light => mix(n.border_hover(), n.text_low(), 0.55),
                        Mode::Dark => mix(n.border_hover(), n.text_low(), 0.72),
                    }),
                )
            } else {
                match palette {
                    FileIconPalette::Accent => (
                        hex(match cs.mode {
                            Mode::Light => mix(scale.subtle_bg(), Color32::WHITE, 0.25),
                            Mode::Dark => mix(cs.neutral.ui_bg(), scale.ui_bg(), 0.45),
                        }),
                        hex(match cs.mode {
                            Mode::Light => mix(scale.solid(), Color32::WHITE, 0.22),
                            Mode::Dark => mix(scale.solid(), Color32::WHITE, 0.35),
                        }),
                    ),
                    FileIconPalette::PerType => {
                        let yellow = cs.scale(Hue::Yellow);
                        (
                            hex(match cs.mode {
                                Mode::Light => {
                                    mix(cs.scale(Hue::Blue).subtle_bg(), Color32::WHITE, 0.25)
                                }
                                Mode::Dark => {
                                    mix(cs.neutral.ui_bg(), cs.scale(Hue::Blue).ui_bg(), 0.40)
                                }
                            }),
                            hex(match cs.mode {
                                Mode::Light => mix(yellow.solid(), Color32::WHITE, 0.08),
                                Mode::Dark => mix(yellow.solid(), Color32::WHITE, 0.18),
                            }),
                        )
                    }
                }
            };
            let border = &p.border;
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <defs>
    <clipPath id="img_clip">
      <rect x="2.5" y="3.5" width="19" height="17" rx="2.8"/>
    </clipPath>
  </defs>
  <rect x="2.5" y="3.5" width="19" height="17" rx="2.8" fill="{sky}"/>
  <g clip-path="url(#img_clip)">
    <circle cx="16.3" cy="8.1" r="1.85" fill="{sun}"/>
    <path d="M 10.2 21 L 15.6 13.0 C 16.0 12.4 16.8 12.4 17.2 13.0 L 22.5 21 Z" fill="{hill_back}"/>
    <path d="M 1.5 21 L 8.2 11.4 C 8.65 10.75 9.55 10.75 10.0 11.4 L 16.6 21 Z" fill="{hill_front}"/>
  </g>
  <rect x="2.5" y="3.5" width="19" height="17" rx="2.8" fill="none" stroke="{border}" stroke-width="1.15"/>
</svg>"##
            )
        }

        // 5. PDF (.pdf) — folded sheet + distinct protruding left PDF badge pill
        FileIcon::Pdf => {
            let (sheet, border) = (&p.sheet, &p.border);
            let (accent_light, badge_fill, on_badge) = if neutral_only {
                (
                    p.fold.clone(),
                    hex(neutral_ink),
                    hex(match cs.mode {
                        Mode::Dark => n.app_bg(),
                        Mode::Light => Color32::WHITE,
                    }),
                )
            } else {
                let (_, al) = two_tone_hue(cs, scale);
                (al, hex(scale.solid()), hex(scale.on_solid))
            };
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 7.0 2.5 H 14.5 L 19.9 7.9 V 19.3 C 19.9 20.52 18.92 21.5 17.7 21.5 H 7.0 C 5.78 21.5 4.8 20.52 4.8 19.3 V 4.7 C 4.8 3.48 5.78 2.5 7.0 2.5 Z" fill="{sheet}" stroke="{border}" stroke-width="1.15" stroke-linejoin="round"/>
  <path d="M 14.5 2.5 V 6.35 C 14.5 7.21 15.19 7.9 16.05 7.9 H 19.9 Z" fill="{accent_light}" stroke="{border}" stroke-width="1.0" stroke-linejoin="round"/>
  <rect x="2.2" y="11.2" width="15.2" height="7.0" rx="1.7" fill="{badge_fill}"/>
  <g fill="none" stroke="{on_badge}" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round">
    <path d="M 4.4 16.6 V 12.8 H 5.8 C 6.55 12.8 7.0 13.25 7.0 13.95 C 7.0 14.65 6.55 15.1 5.8 15.1 H 4.4"/>
    <path d="M 8.6 16.6 V 12.8 H 9.75 C 10.8 12.8 11.45 13.55 11.45 14.7 C 11.45 15.85 10.8 16.6 9.75 16.6 Z"/>
    <path d="M 13.1 16.6 V 12.8 H 15.3 M 13.1 14.7 H 14.8"/>
  </g>
</svg>"##
            )
        }

        // 6. Code (.rs) — unified folded sheet + open, slender `< / >` syntax chevrons
        FileIcon::Code => {
            let (sheet, fold, border) = (&p.sheet, &p.fold, &p.border);
            let (code_ink, code_slash) = if neutral_only {
                (hex(neutral_ink), hex(neutral_soft))
            } else {
                (
                    hex(scale.solid()),
                    hex(match cs.mode {
                        Mode::Light => mix(scale.solid(), Color32::WHITE, 0.32),
                        Mode::Dark => mix(scale.solid(), Color32::WHITE, 0.28),
                    }),
                )
            };
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <path d="M 6.2 2.5 H 14.1 L 19.5 7.9 V 19.3 C 19.5 20.52 18.52 21.5 17.3 21.5 H 6.2 C 4.98 21.5 4 20.52 4 19.3 V 4.7 C 4 3.48 4.98 2.5 6.2 2.5 Z" fill="{sheet}" stroke="{border}" stroke-width="1.15" stroke-linejoin="round"/>
  <path d="M 14.1 2.5 V 6.35 C 14.1 7.21 14.79 7.9 15.65 7.9 H 19.5 Z" fill="{fold}" stroke="{border}" stroke-width="1.0" stroke-linejoin="round"/>
  <path d="M 9.1 11.5 L 6.4 14.1 L 9.1 16.7 M 14.9 11.5 L 17.6 14.1 L 14.9 16.7" fill="none" stroke="{code_ink}" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>
  <line x1="12.9" y1="10.9" x2="11.1" y2="17.3" stroke="{code_slash}" stroke-width="1.2" stroke-linecap="round"/>
</svg>"##
            )
        }

        // 7. Thread (.thread) — G2 two-bubble silhouette: calm neutral grey back
        //    bubble ("a step lighter") behind a clean cyan/teal front bubble with
        //    a true transparent `<mask>` knockout so it floats cleanly on any surface.
        FileIcon::Thread => {
            let (back_c, front_c) = if neutral_only {
                let (b, f) = neutral_two_tone(cs);
                (b, f)
            } else {
                let back = match cs.mode {
                    Mode::Light => mix(n.border(), n.text_low(), 0.42),
                    Mode::Dark => mix(n.border(), n.border_hover(), 0.72),
                };
                let front = match cs.mode {
                    Mode::Light => mix(scale.solid(), Color32::WHITE, 0.08),
                    Mode::Dark => mix(scale.solid(), Color32::WHITE, 0.12),
                };
                (back, front)
            };
            let back = hex(back_c);
            let front = hex(front_c);
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
  <defs>
    <mask id="thread_cut">
      <rect x="0" y="0" width="24" height="24" fill="#ffffff"/>
      <path d="M 4.4 7.8 H 14.4 C 15.85 7.8 17.0 8.95 17.0 10.4 V 15.8 C 17.0 17.25 15.85 18.4 14.4 18.4 H 8.4 L 4.4 21.3 V 18.4 C 3.0 18.4 1.8 17.25 1.8 15.8 V 10.4 C 1.8 8.95 3.0 7.8 4.4 7.8 Z" fill="#000000" stroke="#000000" stroke-width="2.2" stroke-linejoin="round"/>
    </mask>
  </defs>
  <path d="M 10.2 3.0 H 19.6 C 21.05 3.0 22.2 4.15 22.2 5.6 V 11.2 C 22.2 12.65 21.05 13.8 19.6 13.8 V 16.7 L 15.8 13.8 H 10.2 C 8.75 13.8 7.6 12.65 7.6 11.2 V 5.6 C 7.6 4.15 8.75 3.0 10.2 3.0 Z" fill="{back}" mask="url(#thread_cut)"/>
  <path d="M 4.4 7.8 H 14.4 C 15.85 7.8 17.0 8.95 17.0 10.4 V 15.8 C 17.0 17.25 15.85 18.4 14.4 18.4 H 8.4 L 4.4 21.3 V 18.4 C 3.0 18.4 1.8 17.25 1.8 15.8 V 10.4 C 1.8 8.95 3.0 7.8 4.4 7.8 Z" fill="{front}"/>
</svg>"##
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::kit::color::ThemeSeed;

    #[test]
    fn all_file_icons_rasterize_cleanly_in_light_and_dark() {
        for (mode, mode_name) in [(Mode::Dark, "Dark"), (Mode::Light, "Light")] {
            let cs = ColorSystem::derive(ThemeSeed::mnemonic(), mode);
            for variant in [FileIconVariant::LayeredSvg, FileIconVariant::LayeredSvgNeutral] {
                for palette in [FileIconPalette::Accent, FileIconPalette::PerType] {
                    for icon in FileIcon::ALL
                        .into_iter()
                        .chain([FileIcon::FolderOpen, FileIcon::Lockbook])
                    {
                        let svg = build_svg(icon, variant, palette, &cs);
                        let img = rasterize_svg(&svg, 48);
                        let covered = img.pixels.iter().filter(|p| p.a() > 16).count();
                        assert!(
                            covered > 120,
                            "file icon {:?} ({:?}, {:?}) in {mode_name} mode rasterized too few pixels ({covered})",
                            icon,
                            variant,
                            palette,
                        );
                    }
                }
            }
        }
    }
}
