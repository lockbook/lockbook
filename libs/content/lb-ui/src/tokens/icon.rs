//! Phosphor iconography with bundled 2-layer Duotone active morphs.
//!
//! Resting icons render in Phosphor Regular; opt-in closed-silhouette object
//! toggles morph cleanly to bundled Phosphor 2.1 Duotone, where even PUA
//! codepoint `cp` is the translucent background fill (`0.24` alpha) and
//! `cp + 1` is the crisp foreground outline stroke.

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
