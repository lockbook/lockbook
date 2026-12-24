//! Locked desktop popup menu engine (`MenuEntry`, `MenuSwatch`, `paint_menu_at`)
//! backed by `lb_ui::tokens::*` and `DesignElements`.

use egui::{Color32, CursorIcon, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use lb_ui::tokens::{ColorSystem, SurfaceGround, Weight, shortcut_tokens};

use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::kit::chrome::SelectionChrome;
use crate::components::kit::elements::{DesignElements, IconTone, paint_icon_centered};
use crate::components::kit::input::{KbdCaps, measure_kbd, paint_kbd_right_on};
use crate::components::kit::overlays::{OverlayStyle, TooltipSurface, show_floating_tooltip};

const OVERLAY_PAD: f32 = 4.0;
const ROW_H: f32 = 30.0;
const ROW_PAD_X: f32 = 8.0;
const ROW_LEAD_W: f32 = 24.0;
const SEPARATOR_H: f32 = 9.0;
const SWATCH_ROW_H: f32 = 30.0;
const SWATCH_CELL: f32 = 21.0;
const SWATCH_GAP: f32 = 2.0;
const SWATCH_RESET_GAP: f32 = 7.0;
const ROW_TRAIL_GAP: f32 = 20.0;
const LABEL_SIZE: f32 = 13.5;
const LABEL_LH: f32 = 18.0;

/// One clickable color dot inside [`MenuEntry::ColorSwatches`].
#[derive(Clone, Debug)]
pub struct MenuSwatch {
    pub id: &'static str,
    pub color: Color32,
    pub label: String,
    pub selected: bool,
}

/// One row in a desktop popup/context menu.
#[derive(Clone, Debug)]
pub enum MenuEntry {
    Item {
        id: &'static str,
        icon: Option<&'static str>,
        label: String,
        shortcut: Option<String>,
        checked: bool,
        danger: bool,
    },
    /// Compact single-row color swatch strip with optional trailing reset/inherit button.
    ColorSwatches {
        swatches: Vec<MenuSwatch>,
        reset: Option<(&'static str, String, bool)>,
    },
    Separator,
}

impl MenuEntry {
    pub fn item(
        id: &'static str, icon: Option<&'static str>, _landmark: bool, label: impl Into<String>,
        shortcut: Option<&str>,
    ) -> Self {
        Self::Item {
            id,
            icon,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked: false,
            danger: false,
        }
    }

    pub fn toggle(
        id: &'static str, icon: Option<&'static str>, label: impl Into<String>,
        shortcut: Option<&str>, checked: bool,
    ) -> Self {
        Self::Item {
            id,
            icon,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked,
            danger: false,
        }
    }

    pub fn danger(
        id: &'static str, icon: Option<&'static str>, label: impl Into<String>,
        shortcut: Option<&str>,
    ) -> Self {
        Self::Item {
            id,
            icon,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked: false,
            danger: true,
        }
    }
}

pub struct MenuOut {
    pub clicked_id: Option<&'static str>,
    pub root_rect: Rect,
}

/// Remove leading/trailing separators and collapse consecutive separator runs.
pub fn normalize_menu_entries(entries: &[MenuEntry]) -> Vec<MenuEntry> {
    let mut out = Vec::with_capacity(entries.len());
    let mut pending_sep = false;
    let mut saw_item = false;
    for e in entries {
        match e {
            MenuEntry::Separator => {
                if saw_item {
                    pending_sep = true;
                }
            }
            other => {
                if pending_sep {
                    out.push(MenuEntry::Separator);
                    pending_sep = false;
                }
                out.push(other.clone());
                saw_item = true;
            }
        }
    }
    out
}

fn entry_height(e: &MenuEntry) -> f32 {
    match e {
        MenuEntry::Item { .. } => ROW_H,
        MenuEntry::ColorSwatches { .. } => SWATCH_ROW_H,
        MenuEntry::Separator => SEPARATOR_H,
    }
}

/// Total height of a menu panel holding `entries` (after normalization).
pub fn measure_menu_height(entries: &[MenuEntry]) -> f32 {
    OVERLAY_PAD * 2.0
        + normalize_menu_entries(entries)
            .iter()
            .map(entry_height)
            .sum::<f32>()
}

fn has_leading_icons(entries: &[MenuEntry]) -> bool {
    entries
        .iter()
        .any(|e| matches!(e, MenuEntry::Item { icon: Some(_), .. }))
}

fn measure_label(ui: &Ui, text: &str) -> f32 {
    prepare_custom(ui.ctx(), text, LABEL_SIZE, LABEL_LH, Weight::Regular, 480.0, 1, false).width()
}

/// Natural width of a menu panel (at least `min_w`).
pub fn menu_width(ui: &Ui, el: DesignElements, entries: &[MenuEntry], min_w: f32) -> f32 {
    let lead_col = has_leading_icons(entries);
    let fixed = OVERLAY_PAD * 2.0 + ROW_PAD_X * 2.0 + if lead_col { ROW_LEAD_W } else { 0.0 };
    entries
        .iter()
        .map(|e| match e {
            MenuEntry::Item { label, shortcut, .. } => {
                let trail = shortcut.as_deref().map_or(0.0, |chord| {
                    measure_kbd(ui, el.kbd, &shortcut_tokens(chord), ROW_H) + ROW_TRAIL_GAP
                });
                fixed + measure_label(ui, label) + trail
            }
            MenuEntry::ColorSwatches { swatches, reset } => {
                let n = swatches.len();
                let sw_w =
                    n as f32 * SWATCH_CELL + n.saturating_sub(1) as f32 * SWATCH_GAP;
                let reset_w =
                    if reset.is_some() { SWATCH_RESET_GAP + SWATCH_CELL } else { 0.0 };
                OVERLAY_PAD * 2.0 + ROW_PAD_X * 2.0 + sw_w + reset_w
            }
            MenuEntry::Separator => 0.0,
        })
        .fold(min_w, f32::max)
        .ceil()
}

/// Paint a popup menu panel at `origin` and return any clicked item id + panel rect.
#[allow(clippy::too_many_arguments)]
pub fn paint_menu_at(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, menu_id: Id, origin: Pos2, min_width: f32,
    entries: &[MenuEntry], kb_selected: Option<usize>,
) -> MenuOut {
    let norm = normalize_menu_entries(entries);
    let width = menu_width(ui, el, &norm, min_width);
    let root_rect = Rect::from_min_size(origin, vec2(width, measure_menu_height(&norm)));
    let radius = el.corner.surface_radius();
    let row_radius = (radius - OVERLAY_PAD).max(3.0);

    el.paint_overlay(ui.painter(), root_rect, radius, cs);

    let lead_col = has_leading_icons(&norm);
    let mut clicked_id = None;
    let mut y = root_rect.top() + OVERLAY_PAD;
    let x = root_rect.left() + OVERLAY_PAD;
    let w = root_rect.width() - OVERLAY_PAD * 2.0;

    for (idx, entry) in norm.iter().enumerate() {
        let h = entry_height(entry);
        let rr = Rect::from_min_size(pos2(x, y), vec2(w, h));
        match entry {
            MenuEntry::Separator => {
                paint_separator(ui.painter(), cs, rr);
            }
            MenuEntry::Item { id, icon, label, shortcut, checked, danger } => {
                let resp = ui.interact(rr, menu_id.with(("item", idx, *id)), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    clicked_id = Some(*id);
                }
                let hot = resp.hovered() || kb_selected == Some(idx);
                paint_menu_item(
                    ui,
                    cs,
                    el,
                    rr,
                    row_radius,
                    *icon,
                    label,
                    shortcut.as_deref(),
                    *checked,
                    *danger,
                    lead_col,
                    hot,
                );
            }
            MenuEntry::ColorSwatches { swatches, reset } => {
                if let Some(hit) = paint_menu_swatch_row(
                    ui,
                    cs,
                    el,
                    menu_id.with(("swatches", idx)),
                    rr,
                    swatches,
                    reset,
                ) {
                    clicked_id = Some(hit);
                }
            }
        }
        y += h;
    }

    MenuOut { clicked_id, root_rect }
}

fn paint_separator(painter: &Painter, cs: &ColorSystem, rect: Rect) {
    painter.hline(
        (rect.left() + 2.0)..=(rect.right() - 2.0),
        rect.center().y,
        Stroke::new(1.0, cs.neutral.border_subtle),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_menu_item(
    ui: &Ui, cs: &ColorSystem, el: DesignElements, rect: Rect, radius: f32,
    icon: Option<&'static str>, label: &str, shortcut: Option<&str>, checked: bool, danger: bool,
    lead_col: bool, hot: bool,
) {
    let neu = cs.neutral;
    let rest_caps = KbdCaps { fill: neu.fill, border: Some(neu.border_subtle) };
    let rest_icon = match el.icon_tone {
        IconTone::Muted => neu.text_secondary,
        IconTone::Matched => neu.text_primary,
    };

    let (fill, stroke, text_ink, icon_ink, meta_ink, caps) = if danger {
        let red = cs.danger();
        if hot {
            (red.tint_fill, Stroke::NONE, red.ink, red.ink, red.ink, rest_caps)
        } else {
            (Color32::TRANSPARENT, Stroke::NONE, red.ink, red.ink, neu.text_muted, rest_caps)
        }
    } else if checked {
        let sc = SelectionChrome::resolve_static(cs, el, SurfaceGround::Chrome, cs.accent());
        (
            sc.fill,
            sc.stroke,
            sc.text,
            sc.icon,
            sc.meta,
            KbdCaps { fill: sc.kbd_bg, border: sc.kbd_border },
        )
    } else if hot {
        (
            neu.fill_hover,
            Stroke::NONE,
            neu.text_primary,
            neu.text_primary,
            neu.text_muted,
            KbdCaps { fill: neu.fill_active, border: Some(neu.border_subtle) },
        )
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, neu.text_primary, rest_icon, neu.text_muted, rest_caps)
    };

    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, fill);
    }
    if stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }

    let cy = rect.center().y;
    let mut left = rect.left() + ROW_PAD_X;
    let right = rect.right() - ROW_PAD_X;

    if lead_col || icon.is_some() {
        if let Some(glyph) = icon {
            paint_icon_centered(
                ui.painter(),
                pos2(left + 8.0, cy),
                glyph,
                15.5,
                el.icon_style,
                icon_ink,
            );
        }
        left += ROW_LEAD_W;
    }

    if let Some(chord) = shortcut {
        let tokens = shortcut_tokens(chord);
        paint_kbd_right_on(ui, el.kbd, &tokens, right, cy, rect.height(), meta_ink, caps);
    }

    let sh = prepare_custom(ui.ctx(), label, LABEL_SIZE, LABEL_LH, Weight::Regular, 480.0, 1, false);
    paint_on_baseline(
        ui.painter(),
        &sh,
        left,
        cy + sh.metrics.ascender_h * 0.5,
        text_ink,
    );
}

fn paint_menu_swatch_row(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, row_id: Id, rect: Rect,
    swatches: &[MenuSwatch], reset: &Option<(&'static str, String, bool)>,
) -> Option<&'static str> {
    let n = swatches.len();
    let sw_w = n as f32 * SWATCH_CELL + n.saturating_sub(1) as f32 * SWATCH_GAP;
    let reset_w = if reset.is_some() { SWATCH_RESET_GAP + SWATCH_CELL } else { 0.0 };
    let total_w = sw_w + reset_w;
    let mut x = (rect.center().x - total_w * 0.5).max(rect.left() + ROW_PAD_X);
    let cy = rect.center().y;
    let cell_r = el.corner.control_radius(SWATCH_CELL).min(5.0);
    let ov = OverlayStyle { tooltip_surface: TooltipSurface::Matched, ..OverlayStyle::default() };
    let mut clicked = None;

    for (si, sw) in swatches.iter().enumerate() {
        let cell = Rect::from_center_size(
            pos2(x + SWATCH_CELL * 0.5, cy),
            vec2(SWATCH_CELL, SWATCH_CELL),
        );
        let cell_id = row_id.with(("dot", si, sw.id));
        let resp = ui.interact(cell, cell_id, Sense::click());
        let hovered = resp.hovered();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            show_floating_tooltip(ui.ctx(), cs, el, ov, cell, cell_id.with("tip"), &sw.label, None);
        }
        if hovered {
            ui.painter().rect_filled(cell, cell_r, cs.neutral.fill_hover);
        } else if sw.selected {
            ui.painter().rect_filled(cell, cell_r, cs.neutral.fill);
        }
        let center = cell.center();
        let dot_r = if hovered { 6.25 } else { 5.5 };
        ui.painter().circle_filled(center, dot_r, sw.color);
        if sw.selected {
            ui.painter()
                .circle_stroke(center, 8.25, Stroke::new(1.5, sw.color));
        }
        if resp.clicked() {
            clicked = Some(sw.id);
        }
        x += SWATCH_CELL + SWATCH_GAP;
    }

    if let Some((reset_id, tip, enabled)) = reset {
        if n > 0 {
            x -= SWATCH_GAP;
        }
        let div_x = x + SWATCH_RESET_GAP * 0.5;
        ui.painter().vline(
            div_x,
            (cy - 6.0)..=(cy + 6.0),
            Stroke::new(1.0, cs.neutral.border_subtle),
        );
        x += SWATCH_RESET_GAP;

        let cell = Rect::from_center_size(
            pos2(x + SWATCH_CELL * 0.5, cy),
            vec2(SWATCH_CELL, SWATCH_CELL),
        );
        let btn_id = row_id.with(("reset", *reset_id));
        let sense = if *enabled { Sense::click() } else { Sense::hover() };
        let resp = ui.interact(cell, btn_id, sense);
        let hovered = resp.hovered();
        if hovered {
            if *enabled {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            show_floating_tooltip(ui.ctx(), cs, el, ov, cell, btn_id.with("tip"), tip, None);
        }
        if *enabled && hovered {
            ui.painter().rect_filled(cell, cell_r, cs.neutral.fill_hover);
        }
        let ink = if !*enabled {
            cs.neutral.text_muted.gamma_multiply(0.45)
        } else if hovered {
            cs.neutral.text_primary
        } else {
            cs.neutral.text_secondary
        };
        let c_pos = cell.center();
        let r = 5.5;
        ui.painter()
            .circle_stroke(c_pos, r, Stroke::new(1.3, ink));
        let d = r * 0.707;
        ui.painter().line_segment(
            [pos2(c_pos.x - d, c_pos.y + d), pos2(c_pos.x + d, c_pos.y - d)],
            Stroke::new(1.3, ink),
        );
        if *enabled && resp.clicked() {
            clicked = Some(*reset_id);
        }
    }

    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_edge_and_duplicate_separators() {
        let entries = [
            MenuEntry::Separator,
            MenuEntry::item("a", None, false, "Alpha", None),
            MenuEntry::Separator,
            MenuEntry::Separator,
            MenuEntry::item("b", None, false, "Beta", None),
            MenuEntry::Separator,
        ];
        let norm = normalize_menu_entries(&entries);
        assert_eq!(norm.len(), 3);
        assert!(matches!(norm[0], MenuEntry::Item { id: "a", .. }));
        assert!(matches!(norm[1], MenuEntry::Separator));
        assert!(matches!(norm[2], MenuEntry::Item { id: "b", .. }));
    }
}
