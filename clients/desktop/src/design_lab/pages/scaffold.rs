//! Page scaffolding shared by every lab page: section headings, context
//! labels, telemetry strips, and option rows.

use egui::{
    Color32, CornerRadius, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use workspace_rs::theme::palette_v2::Mode;

use crate::design_lab::kit::button::{
    AnimChannel, Button, PressFeel, activated, lerp_color, solid_press_fill,
};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::{
    DesignElements, ListGrouping, SelectionBorder, SelectionSurface, viewport_reveal_sample,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::text::{Ink, TextRole, Weight, paint_custom, paint_role};

pub(crate) fn telemetry_strip(ui: &mut Ui, cs: &ColorSystem, col_w: f32, stats: &[(&str, String)]) {
    let cell_w = (col_w / stats.len() as f32).floor();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        for (lbl, val) in stats {
            ui.allocate_ui_with_layout(
                vec2(cell_w, 36.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(cell_w);
                    paint_custom(
                        ui,
                        lbl,
                        11.0,
                        14.0,
                        Weight::Strong,
                        Ink::Tertiary.resolve(cs),
                        cell_w - 8.0,
                        1,
                        false,
                        false,
                        false,
                    );
                    vgap(ui, Space::Micro);
                    paint_role(
                        ui,
                        cs,
                        TextRole::Code,
                        Ink::Primary,
                        Some(Weight::Strong),
                        val,
                        cell_w - 8.0,
                        1,
                    );
                },
            );
        }
    });
}

pub(crate) fn section_head(
    ui: &mut Ui, cs: &ColorSystem, _left_x: f32, col_w: f32, kicker: &str, subtitle: &str,
) {
    let (rule_r, _) = ui.allocate_exact_size(vec2(col_w, 1.0), Sense::hover());
    ui.painter().hline(
        rule_r.left()..=rule_r.right(),
        rule_r.center().y,
        Stroke::new(1.0, cs.neutral.border_subtle()),
    );
    vgap(ui, Space::S12);

    paint_custom(
        ui,
        kicker,
        11.5,
        16.0,
        Weight::Strong,
        Ink::Accent.resolve(cs),
        col_w,
        1,
        false,
        false,
        false,
    );
    vgap(ui, Space::Micro);
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, subtitle, col_w, 2);
    vgap(ui, Space::S16);
}

pub(crate) fn context_label(ui: &mut Ui, cs: &ColorSystem, title: &str, ground: &str) {
    let total_w = ui.available_width().max(120.0);
    let gap = Space::S4.pts();
    ui.horizontal(|ui| {
        ui.set_max_width(total_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        let t = paint_role(
            ui,
            cs,
            TextRole::Caption,
            Ink::Secondary,
            Some(Weight::Strong),
            title,
            (total_w * 0.65).max(80.0),
            1,
        );
        let dot_w = 8.0;
        let rem = total_w - t.box_rect.width() - dot_w - gap * 2.0;
        if rem > 24.0 {
            paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, "·", dot_w, 1);
            paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, ground, rem, 1);
        }
    });
    vgap(ui, Space::S8);
}

const LABEL_W: f32 = 148.0;

pub(crate) struct CardCtx {
    pub(crate) preview_rect: Rect,
    pub(crate) fill: Color32,
    pub(crate) ink: Color32,
    pub(crate) hovered: bool,
}

// ---------------------------------------------------------------------------
// Option lists: declared rows of mutually exclusive choices
// ---------------------------------------------------------------------------

/// A run of option rows, separated the way the list-grouping element says
/// every list of rows is separated. Open one with [`option_list`].
pub(crate) struct OptionList<'a> {
    cs: &'a ColorSystem,
    el: DesignElements,
    col_w: f32,
    nested: bool,
    rows: usize,
}

/// Show a run of option rows. Rows added through `body` are grouped and
/// separated per [`ListGrouping`], so pages never draw their own rules.
pub(crate) fn option_list(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, col_w: f32,
    body: impl FnOnce(&mut Ui, &mut OptionList),
) {
    match el.list_grouping {
        ListGrouping::Card => {
            let pad_x = Space::S16.pts();
            let radius = el.corner.surface_radius();
            let bg = ui.painter().add(egui::Shape::Noop);
            let resp = egui::Frame::new()
                .fill(el.surface.card_fill(cs))
                .stroke(el.surface.stroke(cs.neutral.border_subtle()))
                .corner_radius(radius)
                .inner_margin(egui::Margin::symmetric(pad_x as i8, Space::S4.pts() as i8))
                .show(ui, |ui| {
                    let w_in = col_w - pad_x * 2.0;
                    ui.vertical(|ui| {
                        ui.set_width(w_in);
                        let mut list = OptionList { cs, el, col_w: w_in, nested: true, rows: 0 };
                        body(ui, &mut list);
                    });
                });
            ui.painter()
                .set(bg, el.surface.shadow_shape(resp.response.rect, radius, cs));
        }
        ListGrouping::Open | ListGrouping::Tiles => {
            let mut list = OptionList { cs, el, col_w, nested: false, rows: 0 };
            body(ui, &mut list);
        }
    }
}

/// Pair every value of an option enum with its caption, for [`OptionList::choice`].
pub(crate) fn captioned<T: Copy, const N: usize>(
    all: [T; N], caption: fn(T) -> &'static str,
) -> [(T, &'static str); N] {
    all.map(|value| (value, caption(value)))
}

impl OptionList<'_> {
    /// The usual row: one card per `(value, caption)`, each previewing that
    /// value. Clicking a card (or a specimen that reports a click by returning
    /// `true`) writes it to `current`. Returns whether `current` changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn choice<T: Copy + PartialEq + std::hash::Hash + std::fmt::Debug>(
        &mut self, ui: &mut Ui, title: &str, subtitle: &str, card_h: f32, current: &mut T,
        options: &[(T, &str)], mut preview: impl FnMut(&mut Ui, CardCtx, T) -> bool,
    ) -> bool {
        let before = *current;
        let gap = Space::S8.pts();
        let count = options.len();
        self.row(ui, title, subtitle, card_h, |list, ui, body_w| {
            let card_w = grid_card_w(body_w, count, gap);
            ui.spacing_mut().item_spacing = vec2(gap, 0.0);
            for &(value, caption) in options {
                let id = ui.make_persistent_id(("option", title, value));
                let active = *current == value;
                if list.card(ui, card_w, card_h, None, caption, active, id, |ui, card| {
                    preview(ui, card, value)
                }) {
                    *current = value;
                }
            }
        });
        *current != before
    }

    /// A row with a hand-laid body, for rows whose cards are not one uniform
    /// set of values. Lay cards out with [`OptionList::card`].
    pub(crate) fn row(
        &mut self, ui: &mut Ui, title: &str, subtitle: &str, card_h: f32,
        cards: impl FnOnce(&Self, &mut Ui, f32),
    ) {
        let has_rule = self.rows > 0 && self.el.list_grouping != ListGrouping::Tiles;
        let row_idx = self.rows;
        self.rows += 1;
        option_row(
            ui,
            self.cs,
            self.el,
            self.col_w,
            has_rule,
            row_idx,
            title,
            subtitle,
            card_h,
            |ui, body_w| cards(self, ui, body_w),
        );
    }

    /// One selectable card inside a [`OptionList::row`] body.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn card(
        &self, ui: &mut Ui, card_w: f32, card_h: f32, radius_override: Option<f32>, caption: &str,
        active: bool, id: Id, preview: impl FnOnce(&mut Ui, CardCtx) -> bool,
    ) -> bool {
        self.card_with(ui, self.el, card_w, card_h, radius_override, caption, active, id, preview)
    }

    /// A card drawn with its own elements, for options the card itself
    /// demonstrates (its hover timing, its press feel).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn card_with(
        &self, ui: &mut Ui, el: DesignElements, card_w: f32, card_h: f32,
        radius_override: Option<f32>, caption: &str, active: bool, id: Id,
        preview: impl FnOnce(&mut Ui, CardCtx) -> bool,
    ) -> bool {
        option_card_on(
            ui,
            self.cs,
            el,
            self.nested,
            card_w,
            card_h,
            radius_override,
            caption,
            active,
            id,
            preview,
        )
    }
}

pub(crate) fn grid_card_w(body_w: f32, count: usize, gap: f32) -> f32 {
    ((body_w - gap * (count.saturating_sub(1) as f32)) / count.max(1) as f32).floor()
}

#[allow(clippy::too_many_arguments)]
fn option_row(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, col_w: f32, has_rule: bool, row_idx: usize,
    title: &str, subtitle: &str, card_h: f32, cards: impl FnOnce(&mut Ui, f32),
) {
    let body_w = (col_w - LABEL_W).max(160.0);
    let rule_rect = if has_rule {
        let (r, _) = ui.allocate_exact_size(vec2(col_w, 1.0), Sense::hover());
        Some(r)
    } else {
        None
    };
    vgap(ui, Space::S12);
    let (slot_rect, _) = ui.allocate_exact_size(vec2(col_w, card_h), Sense::hover());
    let row_id = ui.make_persistent_id(("option_row_reveal", row_idx, title));
    let (alpha, dy) = viewport_reveal_sample(ui.ctx(), row_id, slot_rect, ui.clip_rect(), el);

    if alpha > 0.01 {
        if let Some(r) = rule_rect {
            ui.painter().hline(
                r.left()..=r.right(),
                r.center().y,
                Stroke::new(1.0, cs.neutral.border_subtle().gamma_multiply(alpha)),
            );
        }
        let shifted = slot_rect.translate(vec2(0.0, dy));
        let mut row_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(shifted)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        if alpha < 0.999 {
            row_ui.multiply_opacity(alpha);
        }
        row_ui.set_min_size(vec2(col_w, card_h));
        row_ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

        row_ui.allocate_ui_with_layout(
            vec2(LABEL_W, card_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_size(vec2(LABEL_W, card_h));
                ui.set_max_width(LABEL_W);
                ui.add_space(((card_h - 34.0) * 0.5).max(4.0));
                paint_role(
                    ui,
                    cs,
                    TextRole::Ui,
                    Ink::Primary,
                    Some(Weight::Strong),
                    title,
                    LABEL_W - 12.0,
                    1,
                );
                paint_role(
                    ui,
                    cs,
                    TextRole::Caption,
                    Ink::Tertiary,
                    None,
                    subtitle,
                    LABEL_W - 12.0,
                    1,
                );
            },
        );

        row_ui.allocate_ui_with_layout(
            vec2(body_w, card_h),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_size(vec2(body_w, card_h));
                cards(ui, body_w);
            },
        );
    }
    vgap(ui, Space::S12);
}

/// `nested` cards sit on a grouped card instead of the page canvas.
#[allow(clippy::too_many_arguments)]
fn option_card_on(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, nested: bool, card_w: f32, card_h: f32,
    radius_override: Option<f32>, caption: &str, active: bool, id: Id,
    preview: impl FnOnce(&mut Ui, CardCtx) -> bool,
) -> bool {
    let radius = radius_override.unwrap_or_else(|| el.corner.surface_radius());
    let (rect, _) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::hover());
    let hovered = ui.rect_contains_pointer(rect);
    let bg_resp = ui.interact(rect, id, Sense::click());
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    // Closed-form asymmetric hover & press transitions obeying Enter & press / Return to rest
    let now = ui.ctx().input(|i| i.time);
    let pressed = bg_resp.is_pointer_button_down_on();
    let anim_id = id.with("hover_ch");
    let mut ch = ui
        .ctx()
        .data(|d| d.get_temp::<AnimChannel>(anim_id).unwrap_or_default());
    let target = if hovered || pressed { 1.0 } else { 0.0 };
    let dur = if hovered || pressed {
        el.motion_attack.duration_secs()
    } else {
        el.motion_settle.duration_secs()
    };
    let (hover_t, moving_h) = ch.step(target, now, dur);
    ui.ctx().data_mut(|d| d.insert_temp(anim_id, ch));

    let press_id = id.with("press_ch");
    let mut pch = ui
        .ctx()
        .data(|d| d.get_temp::<AnimChannel>(press_id).unwrap_or_default());
    let p_target = if pressed { 1.0 } else { 0.0 };
    let p_dur = if pressed {
        el.motion_attack.press_duration_secs()
    } else {
        el.motion_settle.duration_secs()
    };
    let (press_t, moving_p) = pch.step(p_target, now, p_dur);
    ui.ctx().data_mut(|d| d.insert_temp(press_id, pch));
    if moving_h || moving_p {
        ui.ctx().request_repaint();
    }

    let (paint_rect, press_dy) = if press_t > 0.005 {
        match el.press_feel {
            PressFeel::ColorOnly => (rect, 0.0),
            PressFeel::Settle => (rect, 0.5 * press_t),
            PressFeel::MicroScale => (rect.shrink(0.75 * press_t), 0.0),
        }
    } else {
        (rect, 0.0)
    };
    let paint_radius = (radius - (rect.height() - paint_rect.height()) * 0.5).max(1.0);

    // Mode-asymmetric framing shadow: Light mode uses at least a subtle contact
    // shadow on pure-white borderless cards when shadow is active; obeys `el.surface`.

    // The specimen stage ALWAYS stays on the neutral resting card fill with
    // neutral ink so selection tint never bleeds into or distorts previewed
    // controls, icons, shadows, or curves. Selection and hover/press washes
    // live cleanly in the dedicated bottom footer strip (+ optional outer
    // `SelectionBorder`).
    // On a grouped card, a specimen stage steps back to the canvas color: an
    // inset well in dark mode, and in light mode the same white tile it is on
    // the canvas, still lifted by its shadow.
    let group_fill = el.surface.card_fill(cs);
    let stage_fill = if nested { cs.neutral.app_bg() } else { group_fill };
    if !nested || stage_fill == group_fill {
        el.surface
            .paint_shadow(ui.painter(), paint_rect, paint_radius, cs);
    }
    let footer_h = 24.0;
    let footer_rect =
        Rect::from_min_max(pos2(paint_rect.left(), paint_rect.bottom() - footer_h), paint_rect.max);
    let r_u8 = paint_radius.round().clamp(0.0, 255.0) as u8;
    let footer_cr = CornerRadius { nw: 0, ne: 0, sw: r_u8, se: r_u8 };

    let (footer_fill, stroke, lbl_col) = if active {
        let sel_stroke = |neutral: bool| match el.selection_border {
            SelectionBorder::None => Stroke::NONE,
            SelectionBorder::Subtle => Stroke::new(
                1.0,
                if neutral {
                    lerp_color(cs.neutral.border_subtle(), cs.neutral.border(), hover_t)
                } else {
                    lerp_color(cs.accent().border_subtle(), cs.accent().border(), hover_t)
                },
            ),
            SelectionBorder::Crisp => Stroke::new(
                1.0,
                if neutral {
                    lerp_color(cs.neutral.border(), cs.neutral.border_hover(), hover_t)
                } else {
                    lerp_color(cs.accent().border(), cs.accent().border_hover(), hover_t)
                },
            ),
        };
        match el.selection_surface {
            SelectionSurface::AccentSolid => {
                let base = cs.accent().solid();
                let hov = cs.accent().solid_hover();
                let act =
                    solid_press_fill(base, hov, cs.accent().border_hover(), cs.accent().text_low());
                let fill = lerp_color(lerp_color(base, hov, hover_t), act, press_t);
                (fill, sel_stroke(false), cs.accent().on_solid)
            }
            SelectionSurface::AccentTint => {
                let rest = cs.accent().ui_bg();
                let hov = cs.accent().ui_bg_hover();
                let act = cs.accent().ui_bg_active();
                let fill = lerp_color(lerp_color(rest, hov, hover_t), act, press_t);
                (fill, sel_stroke(false), cs.accent().text_high())
            }
            SelectionSurface::NeutralStep => {
                let rest = cs.neutral.ui_bg();
                let hov = cs.neutral.ui_bg_hover();
                let act = cs.neutral.ui_bg_active();
                let fill = lerp_color(lerp_color(rest, hov, hover_t), act, press_t);
                (fill, sel_stroke(true), cs.neutral.text_high())
            }
        }
    } else {
        let (hov_fill, act_fill) = match cs.mode {
            Mode::Light => {
                if stage_fill == cs.neutral.app_bg() {
                    (cs.neutral.subtle_bg(), cs.neutral.ui_bg())
                } else {
                    (cs.neutral.ui_bg(), cs.neutral.ui_bg_hover())
                }
            }
            Mode::Dark => (cs.neutral.ui_bg(), cs.neutral.ui_bg_hover()),
        };
        let engaged = hover_t.max(press_t);
        let fill = if engaged <= 0.001 {
            Color32::TRANSPARENT
        } else {
            let target = lerp_color(hov_fill, act_fill, press_t);
            lerp_color(stage_fill, target, engaged)
        };
        let bdr = lerp_color(cs.neutral.border_subtle(), cs.neutral.border(), engaged);
        let lbl = lerp_color(Ink::Tertiary.resolve(cs), Ink::Secondary.resolve(cs), engaged);
        (fill, el.surface.stroke(bdr), lbl)
    };

    ui.painter()
        .rect_filled(paint_rect, paint_radius, stage_fill);
    if footer_fill != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(footer_rect, footer_cr, footer_fill);
    }
    if stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(paint_rect, paint_radius, stroke, StrokeKind::Inside);
    }

    let preview_rect = Rect::from_min_max(
        pos2(paint_rect.left() + 4.0, paint_rect.top() + 4.0 + press_dy),
        pos2(paint_rect.right() - 4.0, footer_rect.top() - 2.0 + press_dy),
    );
    let inner_clicked = preview(
        ui,
        CardCtx { preview_rect, fill: stage_fill, ink: cs.neutral.text_high(), hovered },
    );

    // Bottom centered label inside the footer strip
    let (shaped, m) = crate::design_lab::kit::text::prepare_custom(
        ui.ctx(),
        caption,
        12.0,
        16.0,
        if active { Weight::Strong } else { Weight::Regular },
        lbl_col,
        card_w - 8.0,
        1,
        false,
        false,
    );
    crate::design_lab::kit::text::paint_on_baseline(
        ui.painter(),
        shaped,
        m,
        paint_rect.center().x - m.box_rect.width() * 0.5,
        footer_rect.center().y + m.ascender_h * 0.5 + 0.5 + press_dy,
    );

    bg_resp.clicked() || inner_clicked
}

pub(crate) fn show_centered_single(ui: &mut Ui, preview_rect: Rect, btn: Button<'_>) -> bool {
    let sz = btn.measure_size(ui);
    let sub = Rect::from_center_size(preview_rect.center(), sz);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(sub));
    let r = btn.show(&mut child);
    activated(&r)
}

pub(crate) fn show_centered_pair(
    ui: &mut Ui, preview_rect: Rect, left: Button<'_>, right: Button<'_>, gap: f32,
) -> bool {
    let s1 = left.measure_size(ui);
    let s2 = right.measure_size(ui);
    let total_w = s1.x + gap + s2.x;
    let h = s1.y.max(s2.y);
    let sub = Rect::from_center_size(preview_rect.center(), vec2(total_w, h));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(sub)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing = vec2(gap, 0.0);
    let r1 = left.show(&mut child);
    let r2 = right.show(&mut child);
    activated(&r1) || activated(&r2)
}
