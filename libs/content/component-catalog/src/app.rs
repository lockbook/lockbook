//! The catalog's frame: a list of entries beside the chosen entry's page.

use egui::{Align2, Color32, Context, CursorIcon, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use lb_ui::color::{Accent, Colors, Contrast, Mode, Seed};
use workspace_rs::style::{Radius, Space, TypeRole, segmented};
use workspace_rs::theme::palette_v2::{Theme, ThemeExt as _};

use crate::pages::{self, color};

const SIDEBAR_W: f32 = 200.0;
const PAGE_MAX_W: f32 = 1040.0;

pub struct Catalog {
    /// Index into [`Seed::ALL`].
    pub theme: usize,
    pub accent: Accent,
    pub mode: Mode,
    pub contrast: Contrast,
}

impl Default for Catalog {
    fn default() -> Self {
        let accent = Seed::ALL[0].1.accent;
        Self { theme: 0, accent, mode: Mode::Dark, contrast: Contrast::Standard }
    }
}

impl Catalog {
    pub fn show(&mut self, ctx: &Context) {
        let (_, seed) = Seed::ALL[self.theme];
        let colors = Colors::derive(seed, self.mode, self.contrast).with_accent(self.accent);
        let t = Theme::from_colors(colors);
        ctx.set_lb_theme(t);

        let screen = ctx.content_rect();
        let id = egui::Id::unique("catalog");
        let mut ui = Ui::new(ctx.clone(), id, UiBuilder::new().max_rect(screen));
        ui.painter().rect_filled(screen, 0.0, t.neutral_bg());

        let (side, page) = screen.split_left_right_at_x(screen.left() + SIDEBAR_W);
        ui.painter()
            .rect_filled(side, 0.0, t.neutral_bg_secondary());
        sidebar(&mut ui, &t, side);

        let mut page_ui = ui.new_child(UiBuilder::new().max_rect(page));
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(&mut page_ui, |ui| {
                let w = (page.width() - 2.0 * Space::Xl.pts()).min(PAGE_MAX_W);
                let x = page.left() + (page.width() - w) / 2.0;
                let top = ui.cursor().top() + Space::Xl.pts();
                let body = Rect::from_min_size(pos2(x, top), vec2(w, f32::INFINITY));
                let used = ui
                    .scope_builder(UiBuilder::new().max_rect(body), |ui| {
                        pages::heading(
                            ui,
                            &t,
                            "Color",
                            "A theme picks a page, a text color and six colors for each mode. \
                             The rest is worked out by the same rules for all of them.",
                        );
                        self.controls(ui, &t);
                        color::show(ui, &t, &colors);
                        ui.add_space(Space::Xl.pts());
                    })
                    .response
                    .rect;
                ui.expand_to_include_rect(used);
            });
    }

    /// Theme, mode, contrast and accent apply to every page.
    fn controls(&mut self, ui: &mut Ui, t: &Theme) {
        ui.horizontal(|ui| {
            let mut theme = self.theme;
            if segmented(ui, t, &Seed::ALL.map(|(name, _)| name), &mut theme).changed() {
                self.theme = theme;
                self.accent = Seed::ALL[theme].1.accent;
            }
        });
        ui.add_space(Space::Sm.pts());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = Space::Md.pts();
            let mut mode = (self.mode == Mode::Dark) as usize;
            if segmented(ui, t, &["Light", "Dark"], &mut mode).changed() {
                self.mode = if mode == 1 { Mode::Dark } else { Mode::Light };
            }
            let mut high = (self.contrast == Contrast::High) as usize;
            if segmented(ui, t, &["Standard", "High"], &mut high).changed() {
                self.contrast = if high == 1 { Contrast::High } else { Contrast::Standard };
            }
            ui.spacing_mut().item_spacing.x = Space::Xs.pts();
            let colors = t.colors.expect("the catalog's own theme is derived");
            for accent in Accent::ALL {
                let fill = colors.with_accent(accent).accent().fill;
                if dot(ui, fill, t.neutral_fg(), accent == self.accent) {
                    self.accent = accent;
                }
            }
        });
        ui.add_space(Space::Lg.pts());
    }
}

fn dot(ui: &mut Ui, fill: Color32, ring: Color32, on: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    ui.painter().circle_filled(rect.center(), 8.0, fill);
    if on {
        ui.painter()
            .circle_stroke(rect.center(), 10.5, egui::Stroke::new(1.5, ring));
    }
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn sidebar(ui: &mut Ui, t: &Theme, rect: Rect) {
    let x = rect.left() + Space::Md.pts();
    let text = |y: f32, s: &str, role: TypeRole, c: Color32| {
        ui.painter()
            .text(pos2(x, y), Align2::LEFT_CENTER, s, role.font_id(), c);
    };
    text(52.0, "Components", TypeRole::Heading, t.neutral_fg());
    text(92.0, "Foundations", TypeRole::Caption, t.neutral_fg_secondary());
    let row = Rect::from_min_max(
        pos2(rect.left() + Space::Xs.pts(), 106.0),
        pos2(rect.right() - Space::Xs.pts(), 134.0),
    );
    ui.painter()
        .rect_filled(row, Radius::Control.corner(), t.neutral_bg_tertiary());
    text(row.center().y, "Color", TypeRole::Body, t.neutral_fg());
}
