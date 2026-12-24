//! Phosphor Regular + Duotone UI chrome paired with 9 layered SVG vault object icons.
//!
//! # Goals & Challenges
//!
//! Icons do two different jobs in Lockbook. Most are small UI controls—buttons,
//! menus, and toolbar toggles—that need to read like part of the same sentence
//! as 14pt text. The other nine are the user's own stuff (root Lockbook mark,
//! folders, notes, drawings, images, PDFs, code, and threads), scanned hundreds
//! of times a day in sidebars and tabs.
//!
//! Because users also name files with emojis and customize themes, our file
//! icons need to sit comfortably alongside Twemoji folders, follow the active
//! theme accent instead of a fixed rainbow, and still tell every file type apart
//! at 16pt.
//!
//! # Alternatives Considered
//!
//! Using Phosphor for everything adds zero custom assets, but Phosphor's duotone
//! folder leaves the main pocket hollow so folders blend into notes.
//!
//! Per-type rainbow colors separate file types quickly, but clash with custom
//! themes and pull focus away from notes.
//!
//! Keeping Phosphor for UI controls, keeping our authentic isometric Lockbook
//! mark at the root, and authoring the 8 file/folder icons in a cohesive
//! borderless Twemoji-inspired Accent family gives instant 16pt recognition in
//! any theme.
//!
//! # Approach
//!
//! UI controls stay 100% in Phosphor 2.1 on our 4pt grid (12, 16, 20, 24pt).
//! Resting icons use Regular weight in secondary ink so they don't shout louder
//! than labels. Closed-silhouette active toggles (Pin, History, Comments,
//! Sidebar) morph to bundled 2-layer Duotone in accent ink; open strokes (+, ×,
//! chevrons) stay Regular.
//!
//! Vault objects follow one visual rule using only pre-baked palette steps (zero
//! color mixing): containers (Lockbook's isometric brand mark, closed and open
//! Twemoji-scooped folders) use solid accent tones with guaranteed
//! top-brighter-than-side lighting, while all six leaf file types (Note,
//! Drawing, Image, PDF, Code, Thread) sit on mode-native neutral cards—crisp
//! white in Light mode, quiet dark slate with a subtle rim in Dark mode to
//! prevent non-OLED white bloom—with one single vivid accent tone.
//!
//! # Implementation
//!
//! Phosphor Duotone draws two font layers at the same center: the base codepoint
//! at 24% alpha for the wash, and codepoint + 1 at full alpha for the outline.
//! Vault object SVGs substitute resolved hex colors from the active ColorSystem,
//! rasterize once per physical pixel size and theme hash via resvg, and cache as
//! GPU textures that honor PaintCtx opacity and offset.
//!
//! ```ignore
//! // UI chrome (Phosphor Regular resting / Duotone active):
//! paint_icon_centered(p, center, phosphor::PUSH_PIN, 16.0, IconVariant::Duotone, Ink::Accent.resolve(cs));
//! // Vault object (Accent-driven 24x24 SVG, cached GPU texture):
//! paint_file_icon(p, center, 18.0, FileIcon::Folder, FileIconTone::Color, None, cs);
//! ```

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Pos2, pos2};

use crate::core::{MeasureCtx, PaintCtx};

const BUNDLED_PHOSPHOR_DUOTONE: &[u8] = include_bytes!("../../assets/fonts/Phosphor-Duotone.ttf");

const PHOSPHOR_REGULAR: &str = "phosphor";
const PHOSPHOR_DUOTONE: &str = "phosphor-duotone";

/// Register `lb-ui`'s bundled Phosphor Duotone font alongside `workspace_rs`'s
/// Phosphor Regular font. Call once at startup before the UI loop.
pub fn register_icon_fonts(fonts: &mut FontDefinitions) {
    fonts.font_data.insert(
        PHOSPHOR_DUOTONE.to_owned(),
        FontData::from_static(BUNDLED_PHOSPHOR_DUOTONE).into(),
    );
    fonts.families.insert(
        FontFamily::Name(Arc::from(PHOSPHOR_DUOTONE)),
        vec![PHOSPHOR_DUOTONE.to_owned(), PHOSPHOR_REGULAR.to_owned()],
    );
}

/// Active vs resting Phosphor face.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IconVariant {
    #[default]
    Regular,
    Duotone,
}

impl IconVariant {
    pub fn font_id(self, size: f32) -> FontId {
        let fam = match self {
            Self::Regular => PHOSPHOR_REGULAR,
            Self::Duotone => PHOSPHOR_DUOTONE,
        };
        FontId::new(size, FontFamily::Name(Arc::from(fam)))
    }
}

/// For Phosphor 2.1 Duotone, even PUA codepoint `cp` is the translucent fill
/// layer and `cp + 1` is the crisp foreground outline stroke.
fn duotone_foreground(glyph: &str) -> Option<String> {
    let ch = glyph.chars().next()?;
    let next = char::from_u32(ch as u32 + 1)?;
    Some(next.to_string())
}

/// Measure an icon glyph's advance width during the **measure/layout** phase.
pub fn measure_icon(m: &MeasureCtx<'_>, glyph: &str, size: f32, variant: IconVariant) -> f32 {
    m.egui_ctx().fonts_mut(|f| {
        let galley = f.layout_no_wrap(glyph.to_owned(), variant.font_id(size), Color32::WHITE);
        galley.size().x.max(size * 0.85)
    })
}

/// Paint an icon glyph optically centered on `center` during the **paint** phase,
/// including Phosphor 2.1's 2-layer Duotone wash + stroke composition.
pub fn paint_icon_centered(
    p: &mut PaintCtx<'_>,
    center: Pos2,
    glyph: &str,
    size: f32,
    variant: IconVariant,
    color: Color32,
) {
    if p.opacity() <= 0.001 {
        return;
    }
    let color = p.apply_opacity(color);
    let center = p.apply_pos(center);
    let font = variant.font_id(size);
    let painter = p.painter();
    match variant {
        IconVariant::Duotone => {
            let wash = color.gamma_multiply(0.24);
            let bg_g = painter.layout_no_wrap(glyph.to_owned(), font.clone(), wash);
            let bg_pos = pos2(center.x - bg_g.size().x * 0.5, center.y - bg_g.size().y * 0.5);
            painter.galley(bg_pos, bg_g, wash);
            if let Some(fg_glyph) = duotone_foreground(glyph) {
                let fg_g = painter.layout_no_wrap(fg_glyph, font, color);
                let fg_pos = pos2(center.x - fg_g.size().x * 0.5, center.y - fg_g.size().y * 0.5);
                painter.galley(fg_pos, fg_g, color);
            }
        }
        IconVariant::Regular => {
            let g = painter.layout_no_wrap(glyph.to_owned(), font, color);
            let pos = pos2(center.x - g.size().x * 0.5, center.y - g.size().y * 0.5);
            painter.galley(pos, g, color);
        }
    }
    p.record_icon();
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_rs::style::phosphor;

    #[test]
    fn duotone_foreground_advances_pua_codepoint_by_one() {
        let fg = duotone_foreground(phosphor::PUSH_PIN).unwrap();
        let base_cp = phosphor::PUSH_PIN.chars().next().unwrap() as u32;
        let fg_cp = fg.chars().next().unwrap() as u32;
        assert_eq!(fg_cp, base_cp + 1);
    }
}
