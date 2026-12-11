//! The import card above the sync footer backed by Lockbook's Design System
//! (`DesktopDs` + `kit::feedback::paint_progress_bar` + `kit::button::Button`).

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Galley, Layout, Rect, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use workspace_rs::import::{JobView, Phase};
use workspace_rs::style::layout::PadContent;

use crate::components::ds::{
    self, DesktopDs,
    kit::button::{Button as DsButton, ButtonSize, Emphasis, SurfaceGround, activated},
    kit::elements::paint_icon_centered,
    kit::feedback::{StatusTone, paint_progress_bar},
};
use crate::components::{Space, Theme, TypeRole, phosphor, place_at};
use crate::shell::action::Action as A;

const PAD: Space = Space::Sm;
const GAP: Space = Space::Xs;

pub struct ImportCard<'a> {
    pub view: JobView,
    #[allow(dead_code)]
    pub t: &'a Theme,
    pub queue: &'a mut Vec<A>,
}

struct Metrics {
    title: Arc<Galley>,
    lines: Vec<Arc<Galley>>,
    mark: f32,
    bar_h: f32,
    height: f32,
}

impl ImportCard<'_> {
    fn running(&self) -> bool {
        self.view.phase != Phase::Done
    }

    fn icon(&self) -> &'static str {
        match self.view.phase {
            Phase::Importing => phosphor::DOWNLOAD_SIMPLE,
            Phase::Done if self.view.failed > 0 || self.view.refused => phosphor::WARNING_CIRCLE,
            Phase::Done => phosphor::CHECK_CIRCLE,
        }
    }

    fn tone(&self) -> StatusTone {
        match self.view.phase {
            Phase::Importing => StatusTone::Accent,
            Phase::Done if self.view.failed > 0 || self.view.refused => StatusTone::Danger,
            Phase::Done => StatusTone::Success,
        }
    }

    fn title(&self) -> String {
        let s = &self.view.subject;
        match self.view.phase {
            Phase::Importing => format!("Importing **{s}**"),
            Phase::Done if self.view.refused => format!("**{s}** didn't import."),
            Phase::Done if self.view.failed > 0 => {
                let n = self.view.failed;
                format!("**{}** {} didn't import.", count(n), if n == 1 { "file" } else { "files" })
            }
            Phase::Done => format!("**{s}** is imported."),
        }
    }

    fn lines(&self) -> Vec<String> {
        let v = &self.view;
        if self.running() {
            let left = match v.eta {
                Some(secs) => eta(secs),
                None => "Estimating time left…".into(),
            };
            let mut out = vec![format!("{} of {} · {left}", count(v.done), count(v.total))];
            out.extend(v.current.clone());
            return out;
        }
        if v.refused {
            return vec!["It no longer fits your account.".into()];
        }
        if v.failed > 0 {
            let mut names = v.failed_names.join(", ");
            if v.failed > v.failed_names.len() {
                names.push_str(&format!(", and {} more", count(v.failed - v.failed_names.len())));
            }
            return vec![names];
        }
        let files = if v.total == 1 { "file" } else { "files" };
        let mut parts = vec![format!("{} {files}", count(v.total))];
        if v.same > 0 {
            parts.push(format!("{} already here", count(v.same)));
        }
        if v.chosen > 0 {
            let noun = match (v.chosen_kind, v.chosen) {
                (Some(kind), n) => workspace_rs::import::noun(kind, n),
                (None, 1) => "file",
                (None, _) => "files",
            };
            parts.push(format!("{} {noun} skipped", count(v.chosen)));
        }
        if v.unreadable > 0 {
            parts.push(format!("{} couldn’t be read", count(v.unreadable)));
        }
        if v.hidden > 0 {
            let noun = if v.hidden == 1 { "hidden file" } else { "hidden files" };
            parts.push(format!("{} {noun} skipped", count(v.hidden)));
        }
        let parts: Vec<String> = parts.iter().map(|p| p.replace(' ', "\u{a0}")).collect();
        vec![parts.join("\u{a0}· ")]
    }

    fn measure_parts(&self, ui: &Ui, ds: &DesktopDs, width: f32) -> Metrics {
        let mark = TypeRole::Body.line_height();
        let bar_h = ds.feedback.progress_shape.bar_height();
        let (p, g) = (PAD.pts(), GAP.pts());
        let x_col = if self.running() { 0.0 } else { mark + g };
        let text_w = (width - 2.0 * p - mark - g - x_col).max(1.0);
        let title =
            ui.fonts_mut(|f| f.layout_job(rich(&self.title(), text_w, ds.cs.neutral.text_high(), 0)));
        let lines: Vec<_> = self
            .lines()
            .iter()
            .map(|l| ui.fonts_mut(|f| f.layout_job(rich(l, text_w, ds.cs.muted_text, 3))))
            .collect();
        let mut h = p + title.size().y.max(mark);
        if self.running() {
            h += Space::Sm.pts() + bar_h;
        }
        for l in &lines {
            h += GAP.pts() + l.size().y;
        }
        if !self.running() && self.view.root.is_some() {
            h += Space::Sm.pts() + ButtonSize::Compact.height();
        }
        Metrics { title, lines, mark, bar_h, height: h + p }
    }
}

impl PadContent for ImportCard<'_> {
    fn measure(&self, ui: &Ui, width: f32) -> f32 {
        let ds = DesktopDs::resolve(ui.ctx());
        self.measure_parts(ui, &ds, width).height
    }

    fn place(&mut self, ui: &mut Ui, rect: Rect) {
        let ds = DesktopDs::resolve(ui.ctx());
        let el = ds.el();
        let m = self.measure_parts(ui, &ds, rect.width());
        let (p, g) = (PAD.pts(), GAP.pts());
        let radius = el.corner.surface_radius().min(10.0);
        let corners = CornerRadius::same(radius.round() as u8);
        let card_fill = el.surface.card_fill(&ds.cs);
        el.surface.paint_shadow(ui.painter(), rect, radius, &ds.cs);
        ui.painter().rect_filled(rect, corners, card_fill);
        ui.painter().rect_stroke(
            rect,
            corners,
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );

        let top = rect.top() + p;
        let left = rect.left() + p;
        let tone = self.tone();
        paint_icon_centered(
            ui.painter(),
            pos2(left + m.mark * 0.5, top + m.mark * 0.5),
            self.icon(),
            15.0,
            el.icon_style,
            tone.ink(&ds.cs),
        );

        let text_left = left + m.mark + g;
        ui.painter()
            .galley(pos2(text_left, top), m.title.clone(), ds.cs.neutral.text_high());
        let mut y = top + m.title.size().y.max(m.mark);

        if !self.running() {
            let x_rect = Rect::from_min_size(pos2(rect.right() - p - 22.0, top - 1.0), vec2(22.0, 22.0));
            let x_resp = DsButton::icon_only(&ds.cs, Emphasis::Ghost, phosphor::X)
                .style(ds.btn)
                .size(ButtonSize::Compact)
                .ground(SurfaceGround::Chrome)
                .id(ui.make_persistent_id("import_card_dismiss"))
                .show_in(ui, x_rect);
            ds::show_tooltip(ui.ctx(), &ds, &x_resp, "Dismiss", None);
            if activated(&x_resp) {
                self.queue.push(A::ImportDismiss);
            }
        } else {
            y += Space::Sm.pts();
            let track = Rect::from_min_max(pos2(text_left, y), pos2(rect.right() - p, y + m.bar_h));
            paint_progress_bar(
                ui,
                &ds.cs,
                ds.feedback,
                track,
                Some(self.view.fraction.clamp(0.0, 1.0)),
                Some(StatusTone::Accent),
                false,
            );
            y += m.bar_h;
        }

        for l in &m.lines {
            y += GAP.pts();
            ui.painter()
                .galley(pos2(text_left, y), l.clone(), ds.cs.muted_text);
            y += l.size().y;
        }

        if let (false, Some(root)) = (self.running(), self.view.root) {
            y += Space::Sm.pts();
            let button =
                Rect::from_min_max(pos2(text_left, y), pos2(rect.right() - p, rect.bottom() - p));
            place_at(ui, button, Layout::left_to_right(Align::Min), |ui| {
                let resp = DsButton::secondary(&ds.cs, "Show")
                    .style(ds.btn)
                    .size(ButtonSize::Compact)
                    .ground(SurfaceGround::Chrome)
                    .id(ui.make_persistent_id("import_card_show"))
                    .show(ui);
                if activated(&resp) {
                    self.queue.push(A::ImportShow(root));
                }
            });
        }
    }
}

/// `n` with thousands separators: 3,214.
pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn eta(secs: f64) -> String {
    let mins = (secs / 60.0).round() as u64;
    match mins {
        0 => "less than a minute left".into(),
        1 => "about 1 minute left".into(),
        2..=89 => format!("about {mins} minutes left"),
        _ => format!("about {} hours left", (secs / 3600.0).round() as u64),
    }
}

fn rich(text: &str, width: f32, color: Color32, rows: usize) -> LayoutJob {
    let mut job = LayoutJob {
        wrap: TextWrapping {
            max_width: width,
            max_rows: if rows == 0 { usize::MAX } else { rows },
            break_anywhere: false,
            overflow_character: (rows != 0).then_some('…'),
        },
        ..Default::default()
    };
    let size = TypeRole::Body.size();
    for (i, part) in text.split("**").enumerate() {
        let family = match i % 2 {
            0 => FontFamily::Proportional,
            _ => FontFamily::Name(Arc::from("Bold")),
        };
        job.append(
            part,
            0.0,
            TextFormat {
                font_id: FontId::new(size, family),
                color,
                line_height: Some(TypeRole::Body.line_height()),
                ..Default::default()
            },
        );
    }
    job
}
