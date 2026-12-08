//! Fundamental cross-component Design Elements workbench page.
//!
//! Organized uniformly: every row pairs a left-hand label column with equal-width
//! live preview cards spanning the content column, so every option can be read
//! and compared simultaneously across the row with one consistent selection state.

use egui::{Color32, Id, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use super::scaffold::{
    captioned, context_label, grid_card_w, option_list, section_head, show_centered_pair,
    show_centered_single,
};
use crate::design_lab::kit::button::{
    Button, ButtonSize, ButtonStyle, Emphasis, SecondaryStyle, SurfaceGround, activated,
};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::{
    CornerStyle, DesignElements, ElevationStyle, FocusRingStyle, IconActiveStyle, IconStyle,
    IconTone, KbdStyle, ListGrouping, MotionAttack, MotionSettle, PressFeel, RevealStyle,
    ScrollReveal, SelectionBorder, SelectionSurface, StackStagger, SurfaceBorder, SurfaceShadow,
    SurfaceStyle, paint_icon_centered, phosphor_weights_loaded,
};
use crate::design_lab::kit::scroll::{Extent, ScrollView};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::surface_box;
use crate::design_lab::kit::text::{Ink, TextRole, Weight, measure_ch_width, paint_role};

/// Action emitted by the polarity strip on the Elements page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PolarityAction {
    #[default]
    None,
    /// Flip `design_lab` to the opposite light/dark polarity.
    FlipMode,
    /// Copy the active polarity's look tokens over to the opposite polarity.
    CopyToOther,
}

pub fn show(
    ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, other_style: ButtonStyle, left_x: f32,
    col_w: f32,
) -> PolarityAction {
    let _ = other_style;
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    // ---------------------------------------------------------------
    // Page Header + Per-Polarity Scope Strip
    // ---------------------------------------------------------------
    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Elements", col_w, 2);
    vgap(ui, Space::S12);

    let intro = "The traits that make separate parts feel like one app. Each choice here shows up on every later page; surface, edge, shadow, and color choices save per Light / Dark mode.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);
    vgap(ui, Space::S16);

    let action = show_polarity_bar(ui, cs, *style, col_w);

    // ---------------------------------------------------------------
    // 01 · Iconography
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    let icon_sub = if phosphor_weights_loaded() {
        "Weight, active treatment, and contrast beside text"
    } else {
        "Regular weight bundled · active treatment and contrast beside text"
    };
    section_head(ui, cs, left_x, col_w, "01 · ICONS", icon_sub);
    show_iconography(ui, cs, style, col_w);

    // ---------------------------------------------------------------
    // 02 · Selection & Quiet Toggles
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · SELECTION",
        "The fill and edge of anything selected or switched on",
    );
    show_selection_section(ui, cs, style, col_w);

    // ---------------------------------------------------------------
    // 03 · Surfaces & Controls
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · SURFACES & CORNERS",
        "Borders, shadows, control edges, radius, and row grouping",
    );
    show_surfaces_and_controls(ui, cs, style, col_w);

    // ---------------------------------------------------------------
    // 04 · Shortcuts & Focus
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · KEYBOARD",
        "Shortcut hints and the keyboard-only focus ring",
    );
    show_shortcuts_and_focus(ui, cs, style, col_w);

    // ---------------------------------------------------------------
    // 05 · Motion
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "05 · MOTION",
        "Speed in, speed out, and the feel of a press",
    );
    show_motion(ui, cs, style, col_w);

    action
}

fn show_polarity_bar(
    ui: &mut Ui, cs: &ColorSystem, style: ButtonStyle, col_w: f32,
) -> PolarityAction {
    let mut action = PolarityAction::None;
    let pad = Space::S8.pts();
    let inner_w = col_w - pad * 2.0;
    let row_h = ButtonSize::Compact.height();
    let surf_r = style.elements.corner.surface_radius();
    let (cur_name, other_name) = match cs.mode {
        Mode::Dark => ("Dark", "Light"),
        Mode::Light => ("Light", "Dark"),
    };

    let bar_fill = style.elements.surface.card_fill(cs);
    let bar_bg_idx = ui.painter().add(Shape::Noop);
    let resp = egui::Frame::new()
        .fill(bar_fill)
        .stroke(style.elements.surface.stroke(cs.neutral.border_subtle()))
        .corner_radius(surf_r)
        .inner_margin(egui::Margin::same(pad as i8))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                vec2(inner_w, row_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(vec2(inner_w, row_h));
                    let msg = format!(
                        "Editing {cur_name} mode · surfaces, controls & colors save per mode"
                    );
                    let (sh, m) = crate::design_lab::kit::text::prepare_custom(
                        ui.ctx(),
                        &msg,
                        TextRole::Caption.size(),
                        TextRole::Caption.line_height(),
                        Weight::Regular,
                        Ink::Secondary.resolve(cs),
                        inner_w - 220.0,
                        1,
                        false,
                        false,
                    );
                    let (r, _) =
                        ui.allocate_exact_size(vec2(m.box_rect.width(), row_h), Sense::hover());
                    crate::design_lab::kit::text::paint_on_baseline(
                        ui.painter(),
                        sh,
                        m,
                        r.left(),
                        r.center().y + m.ascender_h * 0.5,
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::S4.pts(), 0.0);
                        let copy_lbl = format!("Copy to {other_name}");
                        let r_copy = Button::ghost(cs, &copy_lbl)
                            .style(style)
                            .size(ButtonSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .copy_feedback(Id::unique("el_pol_copy"))
                            .show(ui);
                        if activated(&r_copy) {
                            action = PolarityAction::CopyToOther;
                        }
                        let flip_lbl = format!("Switch to {other_name}");
                        let r_flip = Button::secondary(cs, &flip_lbl)
                            .style(style)
                            .size(ButtonSize::Compact)
                            .ground(SurfaceGround::Chrome)
                            .plate_fill(bar_fill)
                            .id(Id::unique("el_pol_flip"))
                            .show(ui);
                        if activated(&r_flip) {
                            action = PolarityAction::FlipMode;
                        }
                    });
                },
            );
        });
    ui.painter().set(
        bar_bg_idx,
        style
            .elements
            .surface
            .shadow_shape(resp.response.rect, surf_r, cs),
    );
    action
}

// ---------------------------------------------------------------------------
// 01 · Iconography
// ---------------------------------------------------------------------------

fn show_iconography(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, col_w: f32) {
    let cur = *style;
    let el = cur.elements;

    let glyphs = [
        phosphor::NOTE_PENCIL,
        phosphor::FOLDER,
        phosphor::PUSH_PIN,
        phosphor::USERS,
        phosphor::CLOUD_ARROW_UP,
        phosphor::TRASH,
    ];
    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Stroke weight — 6 uniform cards
        list.choice(
            ui,
            "Icon weight",
            "Stroke thickness",
            92.0,
            &mut style.elements.icon_style,
            &captioned(IconStyle::ALL, IconStyle::label),
            |ui, c, weight| {
                let pad_x = 10.0;
                let cell_w = (c.preview_rect.width() - pad_x * 2.0) / 3.0;
                let cell_h = c.preview_rect.height() / 2.0;
                for (idx, glyph) in glyphs.iter().enumerate() {
                    let col = (idx % 3) as f32;
                    let row = (idx / 3) as f32;
                    let cx = c.preview_rect.left() + pad_x + cell_w * (col + 0.5);
                    let cy = c.preview_rect.top() + cell_h * (row + 0.5) + 2.0;
                    paint_icon_centered(ui.painter(), pos2(cx, cy), glyph, 16.5, weight, c.ink);
                }
                false
            },
        );

        // 2. Active morph — 3 uniform cards
        list.choice(
            ui,
            "Active icon",
            "Change when selected",
            78.0,
            &mut style.elements.icon_active,
            &[
                (IconActiveStyle::Same, "Keep resting"),
                (IconActiveStyle::Fill, "Fill on active"),
                (IconActiveStyle::Duotone, "Duotone on active"),
            ],
            |ui, c, opt| {
                let mut s = cur;
                s.elements.icon_active = opt;
                let b1 = Button::ghost(cs, "Pinned")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .icon(phosphor::PUSH_PIN)
                    .selected(true)
                    .icon_morph(true)
                    .id(Id::unique(("el_icon_act_pin", opt)));
                let b2 = Button::icon_only(cs, Emphasis::Ghost, phosphor::CLOCK)
                    .style(s)
                    .size(ButtonSize::Compact)
                    .selected(true)
                    .icon_morph(true)
                    .id(Id::unique(("el_icon_act_clk", opt)));
                show_centered_pair(ui, c.preview_rect, b1, b2, Space::S8.pts())
            },
        );

        // 3. Icon contrast — 2 uniform cards
        list.choice(
            ui,
            "Icon contrast",
            "Beside label text",
            78.0,
            &mut style.elements.icon_tone,
            &[(IconTone::Muted, "Muted · Step 11"), (IconTone::Matched, "Matched · Step 12")],
            |ui, c, tone| {
                let mut s = cur;
                s.elements.icon_tone = tone;
                let b1 = Button::secondary(cs, "New note")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .plate_fill(c.fill)
                    .icon(phosphor::NOTE_PENCIL)
                    .id(Id::unique(("el_icon_tone_1", tone)));
                let b2 = Button::secondary(cs, "New folder")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .plate_fill(c.fill)
                    .icon(phosphor::FOLDER_PLUS)
                    .id(Id::unique(("el_icon_tone_2", tone)));
                show_centered_pair(ui, c.preview_rect, b1, b2, Space::S8.pts())
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 02 · Selection & Quiet Toggles
// ---------------------------------------------------------------------------

fn show_selection_section(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, col_w: f32) {
    let cur = *style;
    let el = cur.elements;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Active fill — 3 uniform cards
        list.choice(
            ui,
            "Active fill",
            "Quiet toggle wash",
            78.0,
            &mut style.elements.selection_surface,
            &[
                (SelectionSurface::AccentTint, "Accent · Step 3"),
                (SelectionSurface::NeutralStep, "Neutral · Step 4"),
                (SelectionSurface::AccentSolid, "Solid · Step 9"),
            ],
            |ui, c, surf| {
                let mut s = cur;
                s.elements.selection_surface = surf;
                let b1 = Button::ghost(cs, "Pin")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .icon(phosphor::PUSH_PIN)
                    .selected(true)
                    .icon_morph(true)
                    .id(Id::unique(("el_sel_surf_pin", surf)));
                let b2 = Button::icon_only(cs, Emphasis::Ghost, phosphor::TEXT_B)
                    .style(s)
                    .size(ButtonSize::Compact)
                    .selected(true)
                    .id(Id::unique(("el_sel_surf_b", surf)));
                show_centered_pair(ui, c.preview_rect, b1, b2, Space::S8.pts())
            },
        );

        // 2. Active border — 3 uniform cards
        list.choice(
            ui,
            "Active border",
            "Quiet toggle edge",
            78.0,
            &mut style.elements.selection_border,
            &[
                (SelectionBorder::None, "Borderless"),
                (SelectionBorder::Subtle, "Subtle · Step 6"),
                (SelectionBorder::Crisp, "Crisp · Step 7"),
            ],
            |ui, c, bdr| {
                let mut s = cur;
                s.elements.selection_border = bdr;
                let b1 = Button::ghost(cs, "Pin")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .icon(phosphor::PUSH_PIN)
                    .selected(true)
                    .icon_morph(true)
                    .id(Id::unique(("el_sel_bdr_pin", bdr)));
                let b2 = Button::icon_only(cs, Emphasis::Ghost, phosphor::TEXT_B)
                    .style(s)
                    .size(ButtonSize::Compact)
                    .selected(true)
                    .id(Id::unique(("el_sel_bdr_b", bdr)));
                show_centered_pair(ui, c.preview_rect, b1, b2, Space::S8.pts())
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 03 · Surfaces & Controls
// ---------------------------------------------------------------------------

fn show_surfaces_and_controls(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, col_w: f32) {
    let cur = *style;
    let el = cur.elements;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Surface border — 2 uniform cards with miniature floating panels
        list.choice(
            ui,
            "Surface border",
            "Panels & cards",
            92.0,
            &mut style.elements.surface.border,
            &[(SurfaceBorder::None, "Borderless"), (SurfaceBorder::Hairline, "Hairline · Step 6")],
            |ui, c, opt| {
                let preview_surf = SurfaceStyle { border: opt, shadow: el.surface.shadow };
                paint_mini_surface_specimen(ui, cs, c.preview_rect, preview_surf, el.corner);
                false
            },
        );

        // 2. Surface shadow — 3 uniform cards with miniature floating panels
        list.choice(
            ui,
            "Surface shadow",
            "Card and panel lift",
            92.0,
            &mut style.elements.surface.shadow,
            &[
                (SurfaceShadow::None, "None"),
                (SurfaceShadow::Contact, "Contact · 1–2pt"),
                (SurfaceShadow::Ambient, "Ambient · float"),
            ],
            |ui, c, opt| {
                let preview_surf = SurfaceStyle { border: el.surface.border, shadow: opt };
                paint_mini_surface_specimen(ui, cs, c.preview_rect, preview_surf, el.corner);
                false
            },
        );

        // 3. Control edge — 3 uniform cards (SecondaryStyle moved right here alongside Surface border!)
        list.choice(
            ui,
            "Control edge",
            "Controls & triggers",
            78.0,
            &mut style.secondary,
            &[
                (SecondaryStyle::Plate, "Plate · borderless"),
                (SecondaryStyle::Bordered, "Bordered · 3 + 7"),
                (SecondaryStyle::Outline, "Outline · clear + 7"),
            ],
            |ui, c, sec| {
                let mut s = cur;
                s.secondary = sec;
                if s.elements.elevation == ElevationStyle::HoverGlow {
                    s.elements.elevation = ElevationStyle::FlatHairline;
                }
                let b = Button::secondary(cs, "New note")
                    .style(s)
                    .plate_fill(c.fill)
                    .icon(phosphor::NOTE_PENCIL)
                    .id(Id::unique(("el_sec_btn", sec)));
                show_centered_single(ui, c.preview_rect, b)
            },
        );

        // 4. Corners — 4 uniform cards, each rendered with its own corner radius
        list.row(ui, "Corners", "Concentric ramp", 82.0, |list, ui, body_w| {
            let gap = Space::S8.pts();
            let card_w = grid_card_w(body_w, 4, gap);
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for (corner, caption) in [
                (CornerStyle::Sharp, "Sharp · 4/6"),
                (CornerStyle::Crisp, "Crisp · 6/8"),
                (CornerStyle::Soft, "Soft · 8/12"),
                (CornerStyle::Pill, "Pill · full/12"),
            ] {
                let mut s = cur;
                s.elements.corner = corner;
                if list.card(
                    ui,
                    card_w,
                    82.0,
                    Some(corner.surface_radius()),
                    caption,
                    el.corner == corner,
                    Id::unique(("el_geo_card", corner)),
                    |ui, c| {
                        let b = Button::secondary(cs, "New note")
                            .style(s)
                            .size(ButtonSize::Compact)
                            .plate_fill(c.fill)
                            .icon(phosphor::NOTE_PENCIL)
                            .id(Id::unique(("el_geo_btn", corner)));
                        show_centered_single(ui, c.preview_rect, b)
                    },
                ) {
                    style.elements.corner = corner;
                }
            }
        });

        // 5. List grouping — how every list of rows is separated, starting
        // with the option rows on these pages.
        list.choice(
            ui,
            "List grouping",
            "How rows separate",
            104.0,
            &mut style.elements.list_grouping,
            &captioned(ListGrouping::ALL, ListGrouping::label),
            |ui, card, group| {
                let rect = card.preview_rect.shrink2(vec2(10.0, 6.0));
                paint_grouping_schematic(ui, cs, el, rect, group);
                false
            },
        );
    });
}

/// Miniature of a three-row list under each grouping rule, drawn on
/// a patch of real canvas so card-on-canvas separation reads truthfully.
fn paint_grouping_schematic(
    ui: &Ui, cs: &ColorSystem, el: DesignElements, rect: Rect, group: ListGrouping,
) {
    let p = ui.painter();
    p.rect_filled(rect, 5.0, cs.neutral.app_bg());
    p.rect_stroke(rect, 5.0, Stroke::new(1.0, cs.neutral.border_subtle()), StrokeKind::Inside);

    let inner = rect.shrink2(vec2(10.0, 7.0));
    let head = Rect::from_min_size(inner.min, vec2(34.0, 3.0));
    p.rect_filled(head, 1.5, cs.muted_text);
    let list = Rect::from_min_max(pos2(inner.left(), head.bottom() + 5.0), inner.max);
    let rows = 3;
    let mini_card = |r: Rect| {
        el.surface.paint_shadow(p, r, 4.0, cs);
        p.rect_filled(r, 4.0, el.surface.card_fill(cs));
        let stroke = el.surface.stroke(cs.neutral.border_subtle());
        if stroke != Stroke::NONE {
            p.rect_stroke(r, 4.0, stroke, StrokeKind::Inside);
        }
    };
    let row_content = |r: Rect, inset: f32| {
        let cy = r.center().y;
        p.rect_filled(
            Rect::from_min_size(pos2(r.left() + inset, cy - 1.5), vec2(46.0, 3.0)),
            1.5,
            cs.neutral.text_low(),
        );
        p.rect_filled(
            Rect::from_min_size(pos2(r.right() - inset - 16.0, cy - 3.5), vec2(16.0, 7.0)),
            3.5,
            cs.neutral.border_hover(),
        );
    };
    match group {
        ListGrouping::Card => {
            mini_card(list);
            let h = list.height() / rows as f32;
            for i in 0..rows {
                let r = Rect::from_min_size(
                    pos2(list.left(), list.top() + i as f32 * h),
                    vec2(list.width(), h),
                );
                row_content(r, 8.0);
                if i > 0 {
                    p.hline(
                        (r.left() + 8.0)..=(r.right() - 8.0),
                        r.top(),
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                    );
                }
            }
        }
        ListGrouping::Open => {
            let h = list.height() / rows as f32;
            for i in 0..rows {
                let r = Rect::from_min_size(
                    pos2(list.left(), list.top() + i as f32 * h),
                    vec2(list.width(), h),
                );
                row_content(r, 0.0);
                let col = if i == 0 { cs.neutral.border() } else { cs.neutral.border_subtle() };
                p.hline(r.left()..=r.right(), r.top(), Stroke::new(1.0, col));
            }
        }
        ListGrouping::Tiles => {
            let gap = 4.0;
            let h = (list.height() - gap * (rows - 1) as f32) / rows as f32;
            for i in 0..rows {
                let r = Rect::from_min_size(
                    pos2(list.left(), list.top() + i as f32 * (h + gap)),
                    vec2(list.width(), h),
                );
                mini_card(r);
                row_content(r, 8.0);
            }
        }
    }
}

fn paint_mini_surface_specimen(
    ui: &mut Ui, cs: &ColorSystem, preview_rect: Rect, surface: SurfaceStyle, corner: CornerStyle,
) {
    let w = (preview_rect.width() - 32.0).min(156.0).max(88.0);
    let h = (preview_rect.height() - 18.0).min(46.0).max(34.0);
    let card_r = Rect::from_center_size(
        pos2(preview_rect.center().x, preview_rect.center().y + 2.0),
        vec2(w, h),
    );
    let r = (corner.surface_radius() - 2.0).clamp(4.0, 10.0);

    surface.paint_shadow(ui.painter(), card_r, r, cs);
    // Mode-asymmetric elevated miniature panel:
    // - Light mode: pure white (`app_bg`) when shadowed or hairlined, tonal `subtle_bg` when flat & borderless.
    // - Dark mode: steps lighter (`ui_bg`) over the `subtle_bg` option card.
    let panel_fill = match cs.mode {
        Mode::Light => surface.card_fill(cs),
        Mode::Dark => cs.neutral.ui_bg(),
    };
    ui.painter().rect_filled(card_r, r, panel_fill);
    let stroke = surface.stroke(cs.neutral.border_subtle());
    if stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(card_r, r, stroke, StrokeKind::Inside);
    }

    // Miniature content skeleton inside the floating panel
    let lx = card_r.left() + 10.0;
    let bar_w = (card_r.width() - 52.0).max(24.0);
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(lx, card_r.top() + 11.0), vec2(bar_w * 0.65, 5.0)),
        2.5,
        cs.neutral.text_low(),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(lx, card_r.top() + 22.0), vec2(bar_w, 4.0)),
        2.0,
        cs.neutral.ui_bg_active(),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(card_r.right() - 28.0, card_r.bottom() - 16.0), vec2(18.0, 8.0)),
        2.5,
        cs.accent().solid(),
    );
}

// ---------------------------------------------------------------------------
// 04 · Shortcuts & Focus
// ---------------------------------------------------------------------------

fn show_shortcuts_and_focus(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, col_w: f32) {
    let cur = *style;
    let el = cur.elements;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Shortcut hint — 3 uniform cards
        list.choice(
            ui,
            "Shortcut hints",
            "Key badge style",
            78.0,
            &mut style.elements.kbd,
            &[
                (KbdStyle::Inline, "Tracked inline"),
                (KbdStyle::SingleCap, "Single keycap"),
                (KbdStyle::PerKey, "Per-key caps"),
            ],
            |ui, c, kbd| {
                let mut s = cur;
                s.elements.kbd = kbd;
                let b = Button::secondary(cs, "Share")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .plate_fill(c.fill)
                    .icon(phosphor::USERS)
                    .shortcut("⇧⌘S")
                    .id(Id::unique(("el_kbd_btn", kbd)));
                show_centered_single(ui, c.preview_rect, b)
            },
        );

        // 2. Focus ring — one uniform card per ring style
        list.choice(
            ui,
            "Focus ring",
            "Keyboard focus shape",
            78.0,
            &mut style.elements.focus_ring,
            &captioned(FocusRingStyle::ALL, FocusRingStyle::label),
            |ui, c, ring| {
                let mut s = cur;
                s.elements.focus_ring = ring;
                let b = Button::secondary(cs, "New note")
                    .style(s)
                    .size(ButtonSize::Compact)
                    .plate_fill(c.fill)
                    .icon(phosphor::NOTE_PENCIL)
                    .force_focus_ring(true)
                    .id(Id::unique(("el_focus_btn", ring)));
                show_centered_single(ui, c.preview_rect, b)
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 05 · Motion
// ---------------------------------------------------------------------------

fn show_motion(ui: &mut Ui, cs: &ColorSystem, style: &mut ButtonStyle, col_w: f32) {
    let cur = *style;
    let el = cur.elements;

    // Every card in this section hovers and presses with the motion it
    // previews, so each needs its own elements. `OptionList::card` always uses
    // the list's elements, so these rows lay out the legacy `option_card`.
    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Enter & press — 4 uniform closed-form rise curve cards
        list.row(ui, "Enter & press", "Hover & click in", 84.0, |list, ui, body_w| {
            let gap = Space::S8.pts();
            let card_w = grid_card_w(body_w, MotionAttack::ALL.len(), gap);
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for attack in MotionAttack::ALL {
                let mut card_el = el;
                card_el.motion_attack = attack;
                if list.card_with(
                    ui,
                    card_el,
                    card_w,
                    84.0,
                    None,
                    attack.label(),
                    el.motion_attack == attack,
                    Id::unique(("el_mot_atk_card", attack)),
                    |ui, c| {
                        paint_motion_curve_preview(
                            ui,
                            cs,
                            c.preview_rect,
                            c.ink,
                            c.hovered,
                            attack.duration_secs(),
                            el.motion_settle.duration_secs(),
                            0.24,
                            true,
                            Id::unique(("el_mot_atk_anim", attack)),
                        );
                        false
                    },
                ) {
                    style.elements.motion_attack = attack;
                }
            }
        });

        // 2. Return to rest — 4 uniform closed-form decay curve cards
        list.row(ui, "Return to rest", "Glide to rest", 84.0, |list, ui, body_w| {
            let gap = Space::S8.pts();
            let card_w = grid_card_w(body_w, MotionSettle::ALL.len(), gap);
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for settle in MotionSettle::ALL {
                let mut card_el = el;
                card_el.motion_settle = settle;
                if list.card_with(
                    ui,
                    card_el,
                    card_w,
                    84.0,
                    None,
                    settle.label(),
                    el.motion_settle == settle,
                    Id::unique(("el_mot_set_card", settle)),
                    |ui, c| {
                        paint_motion_curve_preview(
                            ui,
                            cs,
                            c.preview_rect,
                            c.ink,
                            c.hovered,
                            el.motion_attack.duration_secs(),
                            settle.duration_secs(),
                            0.52,
                            false,
                            Id::unique(("el_mot_set_anim", settle)),
                        );
                        false
                    },
                ) {
                    style.elements.motion_settle = settle;
                }
            }
        });

        // 3. Press feel — 3 uniform cards with live primary button
        list.row(ui, "Press feel", "Click & hold", 78.0, |list, ui, body_w| {
            let gap = Space::S8.pts();
            let card_w = grid_card_w(body_w, 3, gap);
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for (feel, caption) in [
                (PressFeel::ColorOnly, "Color only"),
                (PressFeel::Settle, "Settle · 0.5pt"),
                (PressFeel::MicroScale, "Micro-scale"),
            ] {
                let mut s = cur;
                s.elements.press_feel = feel;
                if list.card_with(
                    ui,
                    s.elements,
                    card_w,
                    78.0,
                    None,
                    caption,
                    el.press_feel == feel,
                    Id::unique(("el_press_card", feel)),
                    |ui, c| {
                        let b = Button::primary(cs, "Press & hold")
                            .style(s)
                            .size(ButtonSize::Compact)
                            .tone(cur.primary.tone())
                            .id(Id::unique(("el_press_btn", feel)));
                        show_centered_single(ui, c.preview_rect, b)
                    },
                ) {
                    style.elements.press_feel = feel;
                }
            }
        });

        // 4. Reveal motion — enter & exit trajectory (default Paper: lower in, lower further out)
        list.choice(
            ui,
            "Reveal motion",
            "Hover for enter & exit",
            86.0,
            &mut style.elements.reveal,
            &captioned(RevealStyle::ALL, RevealStyle::label),
            |ui, card, rev| {
                let r = card.preview_rect;
                let (alpha, dy) = if card.hovered {
                    ui.ctx().request_repaint();
                    let now = ui.ctx().input(|i| i.time);
                    let enter = rev.enter_secs(el).max(0.001) as f64;
                    let exit = rev.exit_secs(el).max(0.001) as f64;
                    let hold = 0.68;
                    let gap = 0.30;
                    let phase = now % (enter + hold + exit + gap);
                    if rev == RevealStyle::Instant {
                        if phase < enter + hold { (1.0, 0.0) } else { (0.0, 0.0) }
                    } else if phase < enter {
                        rev.enter_sample((phase / enter) as f32, 9.0)
                    } else if phase < enter + hold {
                        (1.0, 0.0)
                    } else if phase < enter + hold + exit {
                        rev.exit_sample(((phase - enter - hold) / exit) as f32, 11.0)
                    } else {
                        (0.0, 0.0)
                    }
                } else {
                    (1.0, 0.0)
                };
                let stage = Rect::from_center_size(r.center(), vec2(84.0, 44.0));
                ui.painter().rect_filled(stage, 5.0, cs.neutral.app_bg());
                ui.painter().rect_stroke(
                    stage,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                if alpha > 0.01 {
                    let clip = ui.painter().with_clip_rect(stage);
                    let sheet =
                        Rect::from_center_size(stage.center() + vec2(0.0, dy), vec2(52.0, 22.0));
                    clip.rect_filled(sheet, 4.0, el.surface.card_fill(cs).gamma_multiply(alpha));
                    let stroke = el.overlay_stroke_with(cs.neutral.border().gamma_multiply(alpha));
                    if stroke != Stroke::NONE {
                        clip.rect_stroke(sheet, 4.0, stroke, StrokeKind::Inside);
                    }
                    let line = Rect::from_center_size(sheet.center(), vec2(28.0, 4.0));
                    clip.rect_filled(line, 2.0, cs.accent().solid().gamma_multiply(0.85 * alpha));
                }
                false
            },
        );

        let cur_reveal = style.elements.reveal;
        // 5. Stack stagger — vertical stack cascade
        list.choice(
            ui,
            "Stack stagger",
            "Hover to cascade",
            86.0,
            &mut style.elements.stack_stagger,
            &captioned(StackStagger::ALL, StackStagger::label),
            |ui, card, stag| {
                let r = card.preview_rect;
                let now = ui.ctx().input(|i| i.time);
                let rows = 4usize;
                let enter_dur = cur_reveal.enter_secs(el).max(0.001);
                let phase = if card.hovered {
                    ui.ctx().request_repaint();
                    (now % 1.55) as f32
                } else {
                    1.0
                };
                let w = (r.width() - 36.0).clamp(58.0, 108.0);
                let row_h = 7.0;
                let gap = 4.0;
                let total_h = rows as f32 * row_h + (rows - 1) as f32 * gap;
                let top = r.center().y - total_h * 0.5;
                let left = r.center().x - w * 0.5;
                let clip = ui.painter().with_clip_rect(r);
                for i in 0..rows {
                    let delay = stag.row_delay_secs(i, rows, DesignElements { reveal: cur_reveal, ..el });
                    let (alpha, dy) = if !card.hovered {
                        (1.0, 0.0)
                    } else if phase < delay {
                        (0.0, 0.0)
                    } else if phase < 1.22 {
                        let u = ((phase - delay) / enter_dur).clamp(0.0, 1.0);
                        cur_reveal.enter_sample(u, stag.travel_pts() * 0.75)
                    } else {
                        let u = ((phase - 1.22) / 0.16).clamp(0.0, 1.0);
                        cur_reveal.exit_sample(u, stag.travel_pts() * 0.75)
                    };
                    if alpha > 0.01 {
                        let rr = Rect::from_min_size(
                            pos2(left, top + i as f32 * (row_h + gap) + dy),
                            vec2(w, row_h),
                        );
                        clip.rect_filled(rr, 2.5, cs.neutral.ui_bg_active().gamma_multiply(alpha));
                        let dot = pos2(rr.left() + 5.0, rr.center().y);
                        clip.circle_filled(dot, 2.0, cs.accent().solid().gamma_multiply(0.85 * alpha));
                    }
                }
                false
            },
        );

        // 6. Scroll reveal — elements entering viewport on scroll
        list.choice(
            ui,
            "Scroll reveal",
            "Hover to preview",
            86.0,
            &mut style.elements.scroll_reveal,
            &captioned(ScrollReveal::ALL, ScrollReveal::label),
            |ui, card, sr| {
                let r = card.preview_rect;
                let stage = Rect::from_center_size(r.center(), vec2(92.0, 44.0));
                ui.painter().rect_filled(stage, 5.0, cs.neutral.app_bg());
                ui.painter().rect_stroke(
                    stage,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                let (alpha, dy) = if card.hovered && sr != ScrollReveal::Off {
                    ui.ctx().request_repaint();
                    let now = ui.ctx().input(|i| i.time);
                    let dur = sr.duration_secs(el).max(0.001) as f64;
                    let phase = now % 1.35;
                    if phase < dur {
                        sr.sample((phase / dur) as f32)
                    } else if phase < 1.05 {
                        (1.0, 0.0)
                    } else {
                        (0.0, 0.0)
                    }
                } else {
                    (1.0, 0.0)
                };
                let clip = ui.painter().with_clip_rect(stage.shrink(1.0));
                let top_card = Rect::from_min_size(pos2(stage.left() + 8.0, stage.top() + 6.0), vec2(76.0, 12.0));
                clip.rect_filled(top_card, 3.0, cs.neutral.ui_bg_active());
                if alpha > 0.01 {
                    let bot_card = Rect::from_min_size(
                        pos2(stage.left() + 8.0, stage.top() + 24.0 + dy),
                        vec2(76.0, 13.0),
                    );
                    clip.rect_filled(bot_card, 3.0, cs.accent().ui_bg().gamma_multiply(alpha));
                    clip.rect_stroke(
                        bot_card,
                        3.0,
                        Stroke::new(1.0, cs.accent().border_subtle().gamma_multiply(alpha)),
                        StrokeKind::Inside,
                    );
                }
                false
            },
        );
    });

    vgap(ui, Space::S16);
    show_motion_playground(ui, cs, *style, col_w);
}

#[derive(Clone, Debug)]
struct MotionPlaygroundState {
    sheet_open: bool,
    sheet_was_open: bool,
    sheet_open_at: f64,
    sheet_close_at: Option<f64>,
    stack_replay_at: Option<f64>,
    scroll_reset_epoch: u64,
    scroll_revealed: [Option<f64>; 6],
    scroll_initialized: bool,
    last_reveal: RevealStyle,
    last_stagger: StackStagger,
}

impl Default for MotionPlaygroundState {
    fn default() -> Self {
        Self {
            sheet_open: true,
            sheet_was_open: true,
            sheet_open_at: -10.0,
            sheet_close_at: None,
            stack_replay_at: None,
            scroll_reset_epoch: 0,
            scroll_revealed: [Some(-10.0), Some(-10.0), None, None, None, None],
            scroll_initialized: false,
            last_reveal: RevealStyle::default(),
            last_stagger: StackStagger::default(),
        }
    }
}

fn show_motion_playground(ui: &mut Ui, cs: &ColorSystem, style: ButtonStyle, col_w: f32) {
    let el = style.elements;
    let now = ui.ctx().input(|i| i.time);
    let state_id = ui.make_persistent_id("elements_motion_playground_v1");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<MotionPlaygroundState>(state_id).unwrap_or_default());

    // Automatically replay the stack when the user switches stagger or reveal style
    if st.scroll_initialized && (st.last_reveal != el.reveal || st.last_stagger != el.stack_stagger) {
        st.stack_replay_at = Some(now);
    }
    st.last_reveal = el.reveal;
    st.last_stagger = el.stack_stagger;
    st.scroll_initialized = true;

    context_label(
        ui,
        cs,
        "Live motion playground",
        "toggle the paper sheet, replay the stack, or scroll the viewport below",
    );

    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();
    let rad = el.corner.surface_radius();
    let card_fill = el.surface.card_fill(cs);

    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        // Left: Paper reveal enter/exit + Staggered stack
        ui.vertical(|ui| {
            ui.set_width(half_w);
            surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    // Top bar: sheet enter/exit toggle
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Secondary,
                            Some(Weight::Strong),
                            "Enter & exit",
                            120.0,
                            1,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let lbl = if st.sheet_open { "Dismiss sheet" } else { "Show sheet" };
                            if activated(
                                &Button::secondary(cs, lbl)
                                    .style(style)
                                    .ground(SurfaceGround::Chrome)
                                    .size(ButtonSize::Compact)
                                    .id(ui.make_persistent_id("mot_play_sheet_btn"))
                                    .show(ui),
                            ) {
                                st.sheet_open = !st.sheet_open;
                            }
                        });
                    });
                    vgap(ui, Space::S8);

                    // Stage for the live paper sheet
                    let (stage_rect, _) = ui.allocate_exact_size(vec2(w_in, 86.0), Sense::hover());
                    ui.painter().rect_filled(stage_rect, 6.0, cs.neutral.app_bg());
                    ui.painter().rect_stroke(
                        stage_rect,
                        6.0,
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                        StrokeKind::Inside,
                    );

                    let enter_dur = el.reveal.enter_secs(el);
                    let exit_dur = el.reveal.exit_secs(el);
                    let (alpha, dy) = if st.sheet_open {
                        if !st.sheet_was_open {
                            st.sheet_was_open = true;
                            st.sheet_open_at = now;
                            st.sheet_close_at = None;
                        }
                        let u = if enter_dur <= 0.001 {
                            1.0
                        } else {
                            ((now - st.sheet_open_at) as f32 / enter_dur).clamp(0.0, 1.0)
                        };
                        if u < 1.0 {
                            ui.ctx().request_repaint();
                        }
                        el.reveal.enter_sample(u, 10.0)
                    } else {
                        if st.sheet_was_open {
                            st.sheet_was_open = false;
                            st.sheet_close_at = if exit_dur > 0.001 { Some(now) } else { None };
                        }
                        if let Some(close_at) = st.sheet_close_at {
                            let u = ((now - close_at) as f32 / exit_dur.max(0.001)).clamp(0.0, 1.0);
                            if u >= 1.0 {
                                st.sheet_close_at = None;
                                (0.0, 0.0)
                            } else {
                                ui.ctx().request_repaint();
                                el.reveal.exit_sample(u, 13.0)
                            }
                        } else {
                            (0.0, 0.0)
                        }
                    };

                    if alpha > 0.01 {
                        let sheet_rect = Rect::from_center_size(
                            stage_rect.center() + vec2(0.0, dy),
                            vec2((w_in - 32.0).max(140.0), 54.0),
                        );
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(sheet_rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        child.set_clip_rect(stage_rect.shrink(1.0));
                        if alpha < 0.999 {
                            child.multiply_opacity(alpha);
                        }
                        el.paint_overlay(child.painter(), sheet_rect, 7.0, cs);
                        let inner_rect = sheet_rect.shrink2(vec2(12.0, 8.0));
                        let mut text_ui = child.new_child(
                            egui::UiBuilder::new()
                                .max_rect(inner_rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        paint_role(
                            &mut text_ui,
                            cs,
                            TextRole::Ui,
                            Ink::Primary,
                            Some(Weight::Strong),
                            "Encrypted sheet",
                            inner_rect.width(),
                            1,
                        );
                        paint_role(
                            &mut text_ui,
                            cs,
                            TextRole::Caption,
                            Ink::Secondary,
                            None,
                            "Lowers into rest · lowers further on exit",
                            inner_rect.width(),
                            1,
                        );
                    }

                    vgap(ui, Space::S12);

                    // Staggered stack header + Replay button
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Secondary,
                            Some(Weight::Strong),
                            "Vertical stack",
                            120.0,
                            1,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if activated(
                                &Button::secondary(cs, "Replay")
                                    .style(style)
                                    .ground(SurfaceGround::Chrome)
                                    .size(ButtonSize::Compact)
                                    .icon(phosphor::ARROWS_CLOCKWISE)
                                    .id(ui.make_persistent_id("mot_play_stack_btn"))
                                    .show(ui),
                            ) {
                                st.stack_replay_at = Some(now);
                            }
                        });
                    });
                    vgap(ui, Space::S8);

                    const ITEMS: [(&str, &str); 5] = [
                        ("Roadmap Q3.md", "2m"),
                        ("Sync Protocol.md", "14m"),
                        ("Design System", "1h"),
                        ("Architecture.md", "3h"),
                        ("Journal 2026.md", "1d"),
                    ];
                    let stack_h = ITEMS.len() as f32 * 28.0 + (ITEMS.len() - 1) as f32 * 4.0;
                    let (stack_rect, _) = ui.allocate_exact_size(vec2(w_in, stack_h), Sense::hover());
                    let enter_dur = el.reveal.enter_secs(el);
                    let mut any_moving = false;
                    for (idx, (name, age)) in ITEMS.iter().enumerate() {
                        let delay = el.stack_stagger.row_delay_secs(idx, ITEMS.len(), el);
                        let (alpha, dy) = if let Some(start) = st.stack_replay_at {
                            let elapsed = (now - start) as f32;
                            if enter_dur <= 0.001 && delay <= 0.001 {
                                (1.0, 0.0)
                            } else if elapsed < delay {
                                any_moving = true;
                                (0.0, 0.0)
                            } else {
                                let u = if enter_dur <= 0.001 {
                                    1.0
                                } else {
                                    ((elapsed - delay) / enter_dur).clamp(0.0, 1.0)
                                };
                                if u < 1.0 {
                                    any_moving = true;
                                }
                                el.reveal.enter_sample(u, el.stack_stagger.travel_pts())
                            }
                        } else {
                            (1.0, 0.0)
                        };
                        if alpha <= 0.01 {
                            continue;
                        }
                        let row_rect = Rect::from_min_size(
                            pos2(stack_rect.left(), stack_rect.top() + idx as f32 * 32.0 + dy),
                            vec2(w_in, 28.0),
                        );
                        let mut row_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(row_rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        row_ui.set_clip_rect(stack_rect.expand(12.0));
                        if alpha < 0.999 {
                            row_ui.multiply_opacity(alpha);
                        }
                        row_ui.painter().rect_filled(row_rect, 5.0, cs.neutral.app_bg());
                        let stroke = el.surface.stroke(cs.neutral.border_subtle());
                        if stroke != Stroke::NONE {
                            row_ui.painter().rect_stroke(row_rect, 5.0, stroke, StrokeKind::Inside);
                        }
                        row_ui.painter().circle_filled(
                            pos2(row_rect.left() + 12.0, row_rect.center().y),
                            3.0,
                            cs.accent().solid(),
                        );
                        let mut lbl_ui = row_ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(Rect::from_min_max(
                                    pos2(row_rect.left() + 22.0, row_rect.top() + 5.0),
                                    pos2(row_rect.right() - 40.0, row_rect.bottom() - 4.0),
                                )),
                        );
                        paint_role(
                            &mut lbl_ui,
                            cs,
                            TextRole::Caption,
                            Ink::Primary,
                            Some(Weight::Strong),
                            name,
                            (w_in - 64.0).max(60.0),
                            1,
                        );
                        let mut age_ui = row_ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(Rect::from_min_max(
                                    pos2(row_rect.right() - 36.0, row_rect.top() + 6.0),
                                    pos2(row_rect.right() - 8.0, row_rect.bottom() - 4.0),
                                ))
                                .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        );
                        paint_role(&mut age_ui, cs, TextRole::Code, Ink::Tertiary, None, age, 32.0, 1);
                    }
                    if any_moving {
                        ui.ctx().request_repaint();
                    } else if st.stack_replay_at.is_some() {
                        st.stack_replay_at = None;
                    }
                },
            );
        });

        // Right: Live Scroll-Into-View Viewport Reveal
        ui.vertical(|ui| {
            ui.set_width(half_w);
            surface_box(
                ui,
                cs,
                el.surface,
                half_w,
                Space::S12.pts(),
                rad,
                card_fill,
                cs.neutral.border_subtle(),
                |ui, w_in| {
                    ui.horizontal(|ui| {
                        ui.set_width(w_in);
                        paint_role(
                            ui,
                            cs,
                            TextRole::Caption,
                            Ink::Secondary,
                            Some(Weight::Strong),
                            "Scroll into view",
                            130.0,
                            1,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if activated(
                                &Button::secondary(cs, "Reset")
                                    .style(style)
                                    .ground(SurfaceGround::Chrome)
                                    .size(ButtonSize::Compact)
                                    .id(ui.make_persistent_id("mot_play_scroll_reset"))
                                    .show(ui),
                            ) {
                                st.scroll_reset_epoch = st.scroll_reset_epoch.wrapping_add(1);
                                st.scroll_revealed = [Some(-10.0), Some(-10.0), None, None, None, None];
                            }
                        });
                    });
                    vgap(ui, Space::S8);

                    const CARDS: [(&str, &str, &str); 6] = [
                        ("01 · LOCAL", "Instant local write", "Keystrokes encrypt to disk first."),
                        ("02 · SYNC", "Delta compression", "Only changed blocks leave device."),
                        ("03 · CANVAS", "Vector ink paths", "Crisp strokes at every zoom."),
                        ("04 · SEARCH", "Local full-text", "Sub-millisecond private index."),
                        ("05 · SHARES", "Wrapped folder keys", "Share subtrees end-to-end."),
                        ("06 · EXPORT", "Plain Markdown", "One-click backup with zero lock-in."),
                    ];

                    let scroll_id = ui.make_persistent_id(("mot_play_scroll", st.scroll_reset_epoch));
                    let viewport_h = 266.0;
                    let (outer_rect, _) = ui.allocate_exact_size(vec2(w_in, viewport_h), Sense::hover());
                    ui.painter().rect_filled(outer_rect, 6.0, cs.neutral.app_bg());
                    ui.painter().rect_stroke(
                        outer_rect,
                        6.0,
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                        StrokeKind::Inside,
                    );

                    let mut vp_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(outer_rect.shrink(4.0))
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    let inner_w = (outer_rect.width() - 8.0).max(120.0);
                    let sr_dur = el.scroll_reveal.duration_secs(el);
                    let clip_vis = outer_rect.shrink(4.0);

                    ScrollView::vertical(cs, el, scroll_id)
                        .extent(Extent::Fixed(viewport_h - 8.0))
                        .ground(cs.neutral.app_bg())
                        .tail(false)
                        .show(&mut vp_ui, |ui, _port| {
                            ui.set_width(inner_w);
                            for (idx, (kicker, title, body)) in CARDS.iter().enumerate() {
                                if idx == 2 {
                                    vgap(ui, Space::S8);
                                    paint_role(
                                        ui,
                                        cs,
                                        TextRole::Caption,
                                        Ink::Tertiary,
                                        None,
                                        "↓ Scroll down to reveal cards 03–06",
                                        inner_w - 8.0,
                                        1,
                                    );
                                    vgap(ui, Space::S8);
                                }
                                let (slot, _) = ui.allocate_exact_size(vec2(inner_w - 10.0, 68.0), Sense::hover());
                                let in_view = slot.bottom() > clip_vis.top() + 8.0
                                    && slot.top() < clip_vis.bottom() - 10.0;
                                if in_view && st.scroll_revealed[idx].is_none() {
                                    st.scroll_revealed[idx] = Some(now);
                                }
                                let (alpha, dy) = if el.scroll_reveal == ScrollReveal::Off || sr_dur <= 0.001 {
                                    (1.0, 0.0)
                                } else if let Some(started) = st.scroll_revealed[idx] {
                                    let u = ((now - started) as f32 / sr_dur).clamp(0.0, 1.0);
                                    if u < 1.0 {
                                        ui.ctx().request_repaint();
                                    }
                                    el.scroll_reveal.sample(u)
                                } else {
                                    (0.0, -el.scroll_reveal.travel_pts())
                                };

                                if alpha > 0.01 {
                                    let card_r = slot.translate(vec2(0.0, dy));
                                    let mut cui = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(card_r)
                                            .layout(egui::Layout::top_down(egui::Align::Min)),
                                    );
                                    if alpha < 0.999 {
                                        cui.multiply_opacity(alpha);
                                    }
                                    cui.painter().rect_filled(card_r, 6.0, card_fill);
                                    let stroke = el.surface.stroke(cs.neutral.border_subtle());
                                    if stroke != Stroke::NONE {
                                        cui.painter().rect_stroke(card_r, 6.0, stroke, StrokeKind::Inside);
                                    }
                                    let pad_r = card_r.shrink2(vec2(10.0, 7.0));
                                    let mut tui = cui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(pad_r)
                                            .layout(egui::Layout::top_down(egui::Align::Min)),
                                    );
                                    paint_role(&mut tui, cs, TextRole::Code, Ink::Tertiary, None, kicker, pad_r.width(), 1);
                                    paint_role(&mut tui, cs, TextRole::Caption, Ink::Primary, Some(Weight::Strong), title, pad_r.width(), 1);
                                    paint_role(&mut tui, cs, TextRole::Caption, Ink::Secondary, None, body, pad_r.width(), 1);
                                }
                                if idx + 1 < CARDS.len() {
                                    vgap(ui, Space::S8);
                                }
                            }
                        });
                },
            );
        });
    });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

#[derive(Clone, Copy, Debug, Default)]
struct CurvePlayState {
    was_hovered: bool,
    play_start: Option<f64>,
}

fn eval_motion_curve(x_frac: f32, span: f32, rising: bool) -> f32 {
    if span <= 0.001 {
        if rising { 1.0 } else { 0.0 }
    } else {
        let u = (x_frac / span).clamp(0.0, 1.0);
        let inv = 1.0 - u;
        let ease = 1.0 - inv * inv * inv * inv;
        if rising { ease } else { 1.0 - ease }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_motion_curve_preview(
    ui: &mut Ui, cs: &ColorSystem, preview_rect: Rect, ink: Color32, hovered: bool,
    attack_dur: f32, settle_dur: f32, max_duration: f32, rising: bool, anim_id: Id,
) {
    let plot = Rect::from_min_max(
        pos2(preview_rect.left() + 18.0, preview_rect.top() + 14.0),
        pos2(preview_rect.right() - 18.0, preview_rect.bottom() - 8.0),
    );
    let base_col = ink.gamma_multiply(0.18);
    // Faint top & bottom reference rails
    ui.painter()
        .hline(plot.left()..=plot.right(), plot.bottom(), Stroke::new(1.0, base_col));
    ui.painter().hline(
        plot.left()..=plot.right(),
        plot.top(),
        Stroke::new(1.0, base_col.gamma_multiply(0.6)),
    );

    // Closed-form quartic ease-out curve: 1 - (1 - u)^4
    let curve_dur = if rising { attack_dur } else { settle_dur };
    let span = (curve_dur / max_duration).clamp(0.0, 1.0);
    let steps = 28usize;
    let mut pts = Vec::with_capacity(steps + 2);
    if span <= 0.001 {
        if rising {
            pts.push(pos2(plot.left(), plot.bottom()));
            pts.push(pos2(plot.left(), plot.top()));
            pts.push(pos2(plot.right(), plot.top()));
        } else {
            pts.push(pos2(plot.left(), plot.top()));
            pts.push(pos2(plot.left(), plot.bottom()));
            pts.push(pos2(plot.right(), plot.bottom()));
        }
    } else {
        for i in 0..=steps {
            let x_frac = i as f32 / steps as f32;
            let y_val = eval_motion_curve(x_frac, span, rising);
            pts.push(pos2(
                plot.left() + plot.width() * x_frac,
                plot.bottom() - plot.height() * y_val,
            ));
        }
    }
    ui.painter()
        .add(Shape::line(pts, Stroke::new(1.75, ink.gamma_multiply(0.85))));

    // Constant-x-velocity time sweep along the curve:
    // - Rising (`Enter & press`): sweeps 0 -> max_duration on hover-in.
    // - Falling (`Return to rest`): primes at (0, 1) on hover, sweeps 0 -> max_duration on unhover.
    let now = ui.ctx().input(|i| i.time);
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<CurvePlayState>(anim_id).unwrap_or_default());
    let (dot_x_frac, dot_y_val, lit) = if rising {
        if hovered && !st.was_hovered {
            st.play_start = Some(now);
        } else if !hovered {
            st.play_start = None;
        }
        if hovered {
            let start = *st.play_start.get_or_insert(now);
            let elapsed = ((now - start) as f32).max(0.0);
            let x_frac = (elapsed / max_duration).clamp(0.0, 1.0);
            if elapsed < max_duration {
                ui.ctx().request_repaint();
            }
            (x_frac, eval_motion_curve(x_frac, span, true), true)
        } else {
            (0.0, 0.0, false)
        }
    } else {
        if hovered {
            st.play_start = None;
            (0.0, 1.0, true)
        } else {
            if st.was_hovered {
                st.play_start = Some(now);
            }
            if let Some(start) = st.play_start {
                let elapsed = ((now - start) as f32).max(0.0);
                let x_frac = (elapsed / max_duration).clamp(0.0, 1.0);
                if elapsed < max_duration {
                    ui.ctx().request_repaint();
                }
                (x_frac, eval_motion_curve(x_frac, span, false), elapsed < max_duration)
            } else {
                (1.0, 0.0, false)
            }
        }
    };
    st.was_hovered = hovered;
    ui.ctx().data_mut(|d| d.insert_temp(anim_id, st));

    let dot_pos =
        pos2(plot.left() + plot.width() * dot_x_frac, plot.bottom() - plot.height() * dot_y_val);
    let dot_col = if lit { cs.accent().solid() } else { ink.gamma_multiply(0.55) };
    ui.painter().circle_filled(dot_pos, 3.25, dot_col);
}
