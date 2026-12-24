//! The setup checklist card above the sync footer ("Getting started · 1 / 3" → "2 / 3"),
//! backed by Lockbook's Design System (`DesktopDs` + `lb_ui::primitives::status`).

use egui::{Color32, CornerRadius, CursorIcon, Id, Rect, Stroke, StrokeKind, Ui, pos2};
use lb_ui::primitives::status::Tone as StatusTone;
use lb_ui::tokens::{IconVariant, Radii, TextRole, Weight};
use workspace_rs::style::layout::PadContent;

use crate::components::ds::DesktopDs;
use crate::components::foundation::overlay_host::{
    card_fill, card_stroke, paint_contact_shadow, paint_icon_centered,
};
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::foundation::ui_host::paint_progress_bar;
use crate::components::{Theme, phosphor, sense_click};
use crate::shell::action::Action as A;

const PAD: f32 = 11.0;
const HEADER_H: f32 = 16.0;
const HEADER_TO_BAR: f32 = 7.0;
const BAR_H: f32 = 4.0;
const BAR_TO_ROWS: f32 = 9.0;
const ROW_H: f32 = 26.0;
const ROW_GAP: f32 = 2.0;

pub struct NudgeCard<'a> {
    #[allow(dead_code)]
    pub t: &'a Theme,
    pub has_files: bool,
    pub queue: &'a mut Vec<A>,
}

impl NudgeCard<'_> {
    const fn card_height() -> f32 {
        PAD + HEADER_H + HEADER_TO_BAR + BAR_H + BAR_TO_ROWS + ROW_H * 3.0 + ROW_GAP * 2.0 + PAD
    }
}

impl PadContent for NudgeCard<'_> {
    fn measure(&self, _ui: &Ui, _width: f32) -> f32 {
        Self::card_height()
    }

    fn place(&mut self, ui: &mut Ui, rect: Rect) {
        let ds = DesktopDs::resolve(ui.ctx());
        let radius = Radii::SURFACE.min(10.0);
        let corners = CornerRadius::same(radius.round() as u8);
        let fill = card_fill(&ds.cs);

        paint_contact_shadow(ui.painter(), rect, radius, &ds.cs);
        ui.painter().rect_filled(rect, corners, fill);
        let stroke = card_stroke(&ds.cs, ds.cs.neutral.border_subtle);
        if stroke != Stroke::NONE {
            ui.painter()
                .rect_stroke(rect, corners, stroke, StrokeKind::Inside);
        }

        let x0 = rect.left() + PAD;
        let x1 = rect.right() - PAD;
        let y0 = rect.top() + PAD;
        let inner_w = (x1 - x0).max(20.0);

        // Header: GETTING STARTED · 1 / 3 (or 2 / 3 once a file exists)
        let header_cy = y0 + HEADER_H * 0.5;
        let h_sh = prepare_custom(
            ui.ctx(),
            "GETTING STARTED",
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Strong,
            inner_w - 36.0,
            1,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            &h_sh,
            x0,
            header_cy + h_sh.metrics.ascender_h * 0.5,
            ds.cs.neutral.text_muted,
        );

        let count_str = if self.has_files { "2 / 3" } else { "1 / 3" };
        let c_sh = prepare_custom(
            ui.ctx(),
            count_str,
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Regular,
            40.0,
            1,
            true,
        );
        paint_on_baseline(
            ui.painter(),
            &c_sh,
            x1 - c_sh.width(),
            header_cy + c_sh.metrics.ascender_h * 0.5,
            ds.cs.neutral.text_muted,
        );

        // DS progress bar: neutral at 1/3 so canvas leads; accent at 2/3.
        let bar_y = y0 + HEADER_H + HEADER_TO_BAR;
        let track = Rect::from_min_max(pos2(x0, bar_y), pos2(x1, bar_y + BAR_H));
        paint_progress_bar(
            ui,
            track,
            if self.has_files { 2.0 / 3.0 } else { 1.0 / 3.0 },
            if self.has_files { StatusTone::Accent } else { StatusTone::Neutral },
            &ds.cs,
        );

        let row_r = CornerRadius::same(Radii::control(ROW_H).round() as u8);

        // Step 1: Create account (always completed)
        let r1_y = bar_y + BAR_H + BAR_TO_ROWS;
        paint_done_row(ui, &ds, x0, x1, r1_y, "Create account");

        // Step 2: Create or import a file
        let r2_y = r1_y + ROW_H + ROW_GAP;
        if self.has_files {
            paint_done_row(ui, &ds, x0, x1, r2_y, "Create or import a file");
        } else {
            let r2_rect = Rect::from_min_max(pos2(x0 - 4.0, r2_y), pos2(x1 + 4.0, r2_y + ROW_H));
            let resp = ui.interact(r2_rect, Id::unique("nudge_create_file_row"), sense_click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let fill = if resp.is_pointer_button_down_on() {
                ds.cs.neutral.fill_active
            } else if resp.hovered() {
                ds.cs.neutral.fill_hover
            } else {
                ds.cs.neutral.subtle
            };
            ui.painter().rect_filled(r2_rect, row_r, fill);

            let r2_cy = r2_rect.center().y;
            ui.painter().circle_stroke(
                pos2(x0 + 8.0, r2_cy),
                6.2,
                Stroke::new(1.5, ds.cs.neutral.text_primary),
            );
            paint_row_label(
                ui,
                x0,
                x1,
                r2_cy,
                "Create or import a file",
                Weight::Strong,
                ds.cs.neutral.text_primary,
            );
            paint_icon_centered(
                ui.painter(),
                pos2(x1 - 4.0, r2_cy),
                phosphor::CARET_RIGHT,
                11.5,
                IconVariant::Regular,
                ds.cs.neutral.text_muted,
            );
            if resp.clicked() {
                self.queue.push(A::Create);
            }
        }

        // Step 3: Back up secret key
        let r3_y = r2_y + ROW_H + ROW_GAP;
        let r3_rect = Rect::from_min_max(pos2(x0 - 4.0, r3_y), pos2(x1 + 4.0, r3_y + ROW_H));
        let resp = ui.interact(r3_rect, Id::unique("nudge_backup_key_row"), sense_click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let r3_cy = r3_rect.center().y;

        if self.has_files {
            let acc = ds.cs.accent();
            let fill = if resp.is_pointer_button_down_on() {
                acc.tint_active
            } else if resp.hovered() {
                acc.tint_hover
            } else {
                acc.tint_fill
            };
            ui.painter().rect_filled(r3_rect, row_r, fill);
            ui.painter()
                .circle_stroke(pos2(x0 + 8.0, r3_cy), 6.2, Stroke::new(1.5, acc.solid));
            paint_row_label(
                ui,
                x0,
                x1,
                r3_cy,
                "Back up secret key",
                Weight::Strong,
                acc.ink,
            );
            paint_icon_centered(
                ui.painter(),
                pos2(x1 - 4.0, r3_cy),
                phosphor::CARET_RIGHT,
                11.5,
                IconVariant::Regular,
                acc.ink,
            );
        } else {
            let fill = if resp.is_pointer_button_down_on() {
                ds.cs.neutral.fill_active
            } else if resp.hovered() {
                ds.cs.neutral.fill_hover
            } else {
                Color32::TRANSPARENT
            };
            if fill != Color32::TRANSPARENT {
                ui.painter().rect_filled(r3_rect, row_r, fill);
            }
            ui.painter().circle_stroke(
                pos2(x0 + 8.0, r3_cy),
                6.2,
                Stroke::new(1.2, ds.cs.neutral.border),
            );
            paint_row_label(
                ui,
                x0,
                x1,
                r3_cy,
                "Back up secret key",
                Weight::Regular,
                ds.cs.neutral.text_secondary,
            );
        }

        if resp.clicked() {
            self.queue.push(A::NudgeAccept);
        }
    }
}

fn paint_done_row(ui: &Ui, ds: &DesktopDs, x0: f32, x1: f32, y: f32, label: &str) {
    let cy = y + ROW_H * 0.5;
    let ok = ds.cs.success();
    ui.painter()
        .circle_filled(pos2(x0 + 8.0, cy), 6.5, ok.tint_fill);
    paint_icon_centered(
        ui.painter(),
        pos2(x0 + 8.0, cy),
        phosphor::CHECK,
        9.0,
        IconVariant::Regular,
        ok.ink,
    );
    paint_row_label(ui, x0, x1, cy, label, Weight::Regular, ds.cs.neutral.text_muted);
}

fn paint_row_label(
    ui: &Ui, x0: f32, x1: f32, cy: f32, text: &str, weight: Weight, color: Color32,
) {
    let max_w = (x1 - 14.0 - (x0 + 22.0)).max(24.0);
    let sh = prepare_custom(ui.ctx(), text, 12.5, 16.0, weight, max_w, 1, false);
    paint_on_baseline(ui.painter(), &sh, x0 + 22.0, cy + sh.metrics.ascender_h * 0.5, color);
}
