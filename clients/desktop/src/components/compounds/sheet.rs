//! Task-sheet chrome backed by Lockbook's Design System (`DesktopDs`,
//! `overlay_host`, `lb_ui::primitives::button`, and `lb_ui::tokens`).

use egui::{Area, Color32, CornerRadius, Id, Layout, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use workspace_rs::style::chrome::{control_height, phosphor, shortcut_esc, shortcut_return};
use workspace_rs::style::color::Theme;
use workspace_rs::style::layout::{FixedPadContent, PadContent, with_pad, with_pad_fit};
use workspace_rs::style::spacer::{Rule, Spacer};

use lb_ui::tokens::{Radii, TextRole, Weight};

use crate::components::atoms::button::{Button, icon_button};
use crate::components::ds::DesktopDs;
use crate::components::foundation::overlay_host::{
    card_fill, overlay_shadow_shape, overlay_stroke, scrim_color,
};
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::foundation::layout::{claim, origin, place_at, ui_width};
use crate::components::foundation::space::Space;

pub use workspace_rs::style::SheetFooterOpts;

const SHEET_PAD: Space = Space::Md;
const FOOTER_GAP: Space = Space::Sm;

/// Result of the Cancel | Primary footer.
#[derive(Clone, Copy, Debug, Default)]
pub struct SheetFooter {
    pub cancel: bool,
    pub primary: bool,
}

/// Deterministic top-left origin for a centered modal sheet of outer size
/// `(outer_w, est_h)` inside `screen`. Using `.fixed_pos(centered_sheet_origin(...))`
/// instead of `Area::anchor(Align2::CENTER_CENTER, ...)` guarantees zero Frame-1 jump.
pub fn centered_sheet_origin(screen: Rect, outer_w: f32, est_h: f32) -> Pos2 {
    let min_x = screen.left() + 16.0;
    let max_x = (screen.right() - outer_w - 16.0).max(min_x);
    let x = (screen.center().x - outer_w * 0.5).clamp(min_x, max_x).round();

    let min_y = screen.top() + 32.0;
    let max_y = (screen.bottom() - est_h - 32.0).max(min_y);
    let y = (screen.center().y - est_h * 0.5).clamp(min_y, max_y).round();
    pos2(x, y)
}

/// Full-window scrim using Lockbook's locked Quiet scrim. Returns `true` if the
/// user clicked the dim **outside** `sheet_layer` (dismiss).
pub fn sheet_dim(ctx: &egui::Context, dim_id: Id, sheet_layer: egui::LayerId) -> bool {
    let ds = DesktopDs::resolve(ctx);
    let screen = ctx.content_rect();
    let scrim_col = scrim_color(ds.cs.mode);
    let mut outside = false;
    Area::new(dim_id)
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .default_size(screen.size())
        .fade_in(false)
        .sense(Sense::click())
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(rect, 0.0, scrim_col);
            if resp.clicked() {
                let on_sheet = ctx
                    .pointer_interact_pos()
                    .is_some_and(|pos| ctx.layer_id_at(pos) == Some(sheet_layer));
                if !on_sheet {
                    outside = true;
                }
            }
        });
    outside
}

/// Paint a DS overlay sheet surface (`overlay_shadow_shape`, `card_fill`, `overlay_stroke`).
fn paint_ds_sheet_plate(ui: &mut Ui, add: impl FnOnce(&mut Ui)) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let radius = Radii::SURFACE;
    let corners = CornerRadius::same(radius.round() as u8);
    let bg_idx = ui.painter().add(Shape::Noop);
    let resp = egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::ZERO)
        .show(ui, add)
        .response;
    let rect = resp.rect;
    let fill = card_fill(&ds.cs);
    let stroke = overlay_stroke(&ds.cs);
    let mut shapes = vec![
        overlay_shadow_shape(rect, radius, &ds.cs),
        Shape::rect_filled(rect, corners, fill),
    ];
    if stroke != Stroke::NONE {
        shapes.push(Shape::rect_stroke(rect, corners, stroke, StrokeKind::Inside));
    }
    ui.painter().set(bg_idx, Shape::Vec(shapes));
    resp
}

/// DS overlay plate for sheet body. `content_w` is the **inner** width (excluding pad).
pub fn sheet_panel(
    ui: &mut Ui, _t: &Theme, content_w: f32, content: &mut impl PadContent,
) -> Response {
    let pad = SHEET_PAD.pts();
    paint_ds_sheet_plate(ui, |ui| {
        ui.set_width((content_w + pad * 2.0).max(1.0));
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let mut wrap = SheetPadWrap { content_w: content_w.max(1.0), inner: content };
        with_pad(ui, SHEET_PAD, &mut wrap);
    })
}

/// [`sheet_panel`] when inner height is already known (locked create plate, etc.).
pub fn sheet_panel_fixed(
    ui: &mut Ui, t: &Theme, content_w: f32, content_h: f32, add: impl FnOnce(&mut Ui),
) -> Response {
    let mut body = FixedPadContent::new(content_h.max(1.0), |ui| {
        ui.set_width(content_w.max(1.0));
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        add(ui);
    });
    sheet_panel(ui, t, content_w, &mut body)
}

/// Content-sized DS sheet: mid height from layout, not a hardcoded guess.
pub fn sheet_panel_fit(
    ui: &mut Ui, _t: &Theme, content_w: f32, add: impl FnOnce(&mut Ui),
) -> Response {
    let pad = SHEET_PAD.pts();
    let content_w = content_w.max(1.0);
    paint_ds_sheet_plate(ui, |ui| {
        ui.set_width((content_w + pad * 2.0).max(1.0));
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        with_pad_fit(ui, SHEET_PAD, add);
    })
}

struct SheetPadWrap<'a, C: PadContent> {
    content_w: f32,
    inner: &'a mut C,
}

impl<C: PadContent> PadContent for SheetPadWrap<'_, C> {
    fn measure(&self, ui: &Ui, _width: f32) -> f32 {
        self.inner.measure(ui, self.content_w)
    }

    fn place(&mut self, ui: &mut Ui, rect: Rect) {
        let r =
            Rect::from_min_size(rect.min, vec2(self.content_w.min(rect.width()), rect.height()));
        self.inner.place(ui, r);
    }
}

/// Sheet title: DS heading, primary ink + trailing DS dismiss **X**.
pub fn sheet_title(ui: &mut Ui, t: &Theme, title: &str) -> bool {
    let ds = DesktopDs::resolve(ui.ctx());
    sheet_title_with_ink(ui, t, &ds, title, ds.cs.neutral.text_primary)
}

/// Sheet title: DS heading, secondary ink + trailing DS dismiss **X**.
pub fn sheet_title_muted(ui: &mut Ui, t: &Theme, title: &str) -> bool {
    let ds = DesktopDs::resolve(ui.ctx());
    sheet_title_with_ink(ui, t, &ds, title, ds.cs.neutral.text_secondary)
}

fn sheet_title_with_ink(
    ui: &mut Ui, t: &Theme, ds: &DesktopDs, title: &str, title_ink: Color32,
) -> bool {
    let close_sz = control_height();
    let row_w = ui_width(ui).max(1.0);
    let max_title_w = (row_w - close_sz - 8.0).max(40.0);
    let sh = prepare_custom(
        ui.ctx(),
        title,
        TextRole::Heading.size(),
        TextRole::Heading.line_height(),
        Weight::Strong,
        max_title_w,
        1,
        false,
    );
    let row_h = sh.height().max(close_sz);
    let top_left = origin(ui);
    let outer = Rect::from_min_size(top_left, vec2(row_w, row_h));
    let cy = outer.center().y;
    paint_on_baseline(ui.painter(), &sh, top_left.x, cy + sh.metrics.ascender_h * 0.5, title_ink);

    let close_left = top_left.x + row_w - close_sz;
    let mut closed = false;
    let close_rect = Rect::from_min_size(pos2(close_left, top_left.y), vec2(close_sz, row_h));
    let (_, _) = place_at(ui, close_rect, Layout::top_down(egui::Align::Center), |ui| {
        if icon_button(ui, t, phosphor::X, false, card_fill(&ds.cs)).clicked() {
            closed = true;
        }
    });
    claim(ui, outer);
    closed
}

/// DS footer: Quiet Cancel left (Esc) · optional Primary / Danger / Accent right.
pub fn sheet_footer(
    ui: &mut Ui, t: &Theme, primary_label: &str, opts: SheetFooterOpts,
) -> SheetFooter {
    if opts.divider {
        ui.add(Spacer::new(FOOTER_GAP));
        ui.add(Rule::new());
        ui.add(Spacer::new(FOOTER_GAP));
    }

    let mut out = SheetFooter::default();
    let row_w = ui_width(ui);
    let row_h = control_height();
    let gap = Space::Sm;
    let primary_sc = opts.primary_shortcut.unwrap_or_else(shortcut_return);
    let top_left = origin(ui);
    let outer = Rect::from_min_size(top_left, vec2(row_w, row_h));

    let cancel_slot = Rect::from_min_size(top_left, vec2(row_w, row_h));
    let (cancel, cancel_used) =
        place_at(ui, cancel_slot, Layout::top_down(egui::Align::Min), |ui| {
            Button::quiet(t, opts.cancel_label)
                .shortcut(shortcut_esc())
                .height(row_h)
                .show(ui)
        });
    if cancel.clicked() {
        out.cancel = true;
    }
    let left_w = cancel_used.width().max(cancel.rect.width());

    if opts.show_primary {
        Spacer::paint_at(
            ui,
            gap,
            Rect::from_min_size(
                pos2(top_left.x + left_w, top_left.y),
                vec2(gap.pts(), row_h),
            ),
        );

        let primary_left = top_left.x + left_w + gap.pts();
        let primary_max = (top_left.x + row_w - primary_left).max(Space::Xl.pts() * 2.4);
        let primary_rect =
            Rect::from_min_size(pos2(primary_left, top_left.y), vec2(primary_max, row_h));
        let _ = place_at(ui, primary_rect, Layout::right_to_left(egui::Align::Center), |ui| {
            ui.set_max_width(primary_max);
            let clicked = if let Some(fid) = opts.copy_feedback {
                Button::quiet(t, primary_label)
                    .enabled(opts.primary_enabled)
                    .copy_feedback(Id::unique(fid))
                    .height(row_h)
                    .max_width(primary_max)
                    .show(ui)
                    .clicked()
            } else if opts.quiet_primary {
                let mut done = Button::quiet(t, primary_label)
                    .enabled(opts.primary_enabled)
                    .height(row_h)
                    .max_width(primary_max);
                if opts.primary_enabled {
                    done = done.shortcut(primary_sc);
                }
                done.show(ui).clicked()
            } else {
                let mut primary = if opts.danger {
                    Button::primary(t, primary_label).danger()
                } else if opts.accent {
                    Button::primary(t, primary_label).accent()
                } else {
                    Button::primary(t, primary_label)
                }
                .enabled(opts.primary_enabled)
                .height(row_h)
                .max_width(primary_max);
                if opts.primary_enabled {
                    primary = primary.shortcut(primary_sc);
                }
                primary.show(ui).clicked()
            };
            if clicked {
                out.primary = true;
            }
        });
    }
    claim(ui, outer);

    out
}

// ── Measure+place section helpers (Tier B) ──────────────────────────────────

/// Place content in a parent-owned band of height `h` (full current ui width).
pub fn sheet_band(ui: &mut Ui, h: f32, add: impl FnOnce(&mut Ui)) {
    let h = h.max(1.0);
    let w = crate::components::ui_width(ui);
    let top_left = origin(ui);
    let band = Rect::from_min_size(top_left, vec2(w, h));
    let _ = place_at(ui, band, Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(w);
        ui.set_min_height(h);
        ui.set_height(h);
        ui.set_max_height(h);
        add(ui);
    });
    claim(ui, band);
}

/// Center `add` inside a fixed band (empty states, spinners).
pub fn sheet_band_centered(ui: &mut Ui, h: f32, add: impl FnOnce(&mut Ui)) {
    let h = h.max(1.0);
    let w = crate::components::ui_width(ui);
    let top_left = origin(ui);
    let band = Rect::from_min_size(top_left, vec2(w, h));
    let _ = place_at(ui, band, Layout::top_down(egui::Align::Center), |ui| {
        ui.set_width(w);
        ui.with_layout(Layout::top_down(egui::Align::Center), add);
    });
    claim(ui, band);
}

/// Place equal-width (or pre-measured) cells in one row at absolute x.
pub fn sheet_equal_row(
    ui: &mut Ui, heights: f32, widths: &[f32], gap: Space, mut cell: impl FnMut(&mut Ui, usize),
) {
    let h = heights.max(1.0);
    let gap_pts = gap.pts();
    let top_left = origin(ui);
    let mut x = top_left.x;
    let mut total_w = 0.0_f32;
    for (i, &w) in widths.iter().enumerate() {
        if i > 0 {
            Spacer::paint_at(
                ui,
                gap,
                Rect::from_min_size(pos2(x, top_left.y), vec2(gap_pts, h)),
            );
            x += gap_pts;
            total_w += gap_pts;
        }
        let cell_r = Rect::from_min_size(pos2(x, top_left.y), vec2(w.max(0.0), h));
        let _ = place_at(ui, cell_r, Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(w.max(0.0));
            ui.set_height(h);
            cell(ui, i);
        });
        x += w.max(0.0);
        total_w += w.max(0.0);
    }
    claim(ui, Rect::from_min_size(top_left, vec2(total_w.max(1.0), h)));
}
