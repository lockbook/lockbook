//! Exclusive vertical nav row backed by Lockbook's Design System (`DesktopDs`):
//! Phosphor icon + label with DS `SelectionChrome` and smooth hover motion.

use egui::{Color32, CornerRadius, CursorIcon, Response, Stroke, StrokeKind, Ui, pos2, vec2};
use lb_ui::tokens::{SurfaceGround, Weight, lerp_color};

use crate::components::ds::{
    DesktopDs,
    kit::button::AnimChannel,
    kit::chrome::SelectionChrome,
    kit::elements::paint_icon_centered,
};
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::foundation::chrome::control_height;
use crate::components::foundation::color::Theme;
use crate::components::foundation::space::control as control_space;

/// Full-width exclusive nav row. Rest assumes sidebar/chrome ground (settings rail).
pub struct NavItem<'a> {
    _tokens: &'a Theme,
    label: String,
    selected: bool,
    icon: &'static str,
}

impl<'a> NavItem<'a> {
    pub fn new(tokens: &'a Theme, label: impl Into<String>, icon: &'static str) -> Self {
        Self { _tokens: tokens, label: label.into(), selected: false, icon }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let ds = DesktopDs::resolve(ui.ctx());
        let el = ds.el();
        let pad_x = control_space::PAD_X.pts();
        let height = control_height();
        let width = crate::components::ui_width(ui).max(1.0);

        let (rect, response) =
            ui.allocate_at_least(vec2(width, height), crate::components::sense_click());

        let pointer_over = ui.ctx().rect_contains_pointer(ui.layer_id(), rect);
        if pointer_over {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let pressed = response.is_pointer_button_down_on();
        let now = ui.ctx().input(|i| i.time);

        let mut hch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(response.id.with("h")).unwrap_or_default());
        let mut pch = ui
            .ctx()
            .data(|d| d.get_temp::<AnimChannel>(response.id.with("p")).unwrap_or_default());
        let (hover_t, mh) = hch.step(
            f32::from(pointer_over || pressed),
            now,
            if pointer_over || pressed {
                el.motion_attack.duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        let (press_t, mp) = pch.step(
            f32::from(pressed),
            now,
            if pressed {
                el.motion_attack.press_duration_secs()
            } else {
                el.motion_settle.duration_secs()
            },
        );
        ui.ctx().data_mut(|d| {
            d.insert_temp(response.id.with("h"), hch);
            d.insert_temp(response.id.with("p"), pch);
        });
        if mh || mp {
            ui.ctx().request_repaint();
        }

        let wash = rect.shrink(crate::components::foundation::chrome::row_wash_inset());
        let radius = el.corner.control_radius(wash.height());
        let corners = CornerRadius::same(radius.round() as u8);

        let (fill, stroke, ink, icon_ink) = if self.selected {
            let sc = SelectionChrome::resolve(
                &ds.cs,
                el,
                SurfaceGround::Chrome,
                ds.cs.accent(),
                hover_t,
                press_t,
            );
            (sc.fill, sc.stroke, sc.text, sc.icon)
        } else {
            let fill = if press_t > 0.005 {
                lerp_color(ds.cs.neutral.fill_hover, ds.cs.neutral.fill_active, press_t)
            } else if hover_t > 0.005 {
                ds.cs.neutral.fill_hover.gamma_multiply(hover_t)
            } else {
                Color32::TRANSPARENT
            };
            let ink = lerp_color(ds.cs.neutral.text_secondary, ds.cs.neutral.text_primary, hover_t);
            let icon_ink = lerp_color(ds.cs.neutral.text_muted, ds.cs.neutral.text_primary, hover_t);
            (fill, Stroke::NONE, ink, icon_ink)
        };

        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(wash, corners, fill);
        }
        if stroke != Stroke::NONE {
            ui.painter()
                .rect_stroke(wash, corners, stroke, StrokeKind::Inside);
        }

        let cy = wash.center().y;
        let icon_sz = 15.5;
        let icon_x = wash.left() + pad_x + icon_sz * 0.5;
        paint_icon_centered(
            ui.painter(),
            pos2(icon_x, cy),
            self.icon,
            icon_sz,
            el.icon_active.resolve(el.icon_style, self.selected),
            icon_ink,
        );

        let text_x = wash.left() + pad_x + icon_sz + 8.0;
        let text_w = (wash.right() - pad_x - text_x).max(16.0);
        let weight = if self.selected { Weight::Strong } else { Weight::Regular };
        let sh = prepare_custom(
            ui.ctx(),
            &self.label,
            13.5,
            18.0,
            weight,
            text_w,
            1,
            false,
        );
        paint_on_baseline(ui.painter(), &sh, text_x, cy + sh.metrics.ascender_h * 0.5, ink);

        response
    }
}
