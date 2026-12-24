//! The import card above the sync footer backed by Lockbook's Design System
//! (`DesktopDs` + `kit::feedback::paint_progress_bar` + `lb_ui::primitives::button`).

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, FontFamily, FontId, Galley, Layout, Rect, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use workspace_rs::import::{JobView, Phase};
use workspace_rs::style::layout::PadContent;

use lb_ui::primitives::button::{Props as BtnProps, Size as ButtonSize, Variant as BtnVariant};
use lb_ui::tokens::{TextRole, Weight};

use crate::components::ds::{
    self, DesktopDs,
    kit::elements::paint_icon_centered,
    kit::feedback::{StatusTone, paint_progress_bar},
};
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::foundation::ui_host::{
    activated, show_button, show_button_at, show_icon_button, show_icon_button_at,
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
        let title = ui
            .fonts_mut(|f| f.layout_job(rich(&self.title(), text_w, ds.cs.neutral.text_primary, 0)));
        let lines: Vec<_> = self
            .lines()
            .iter()
            .map(|l| ui.fonts_mut(|f| f.layout_job(rich(l, text_w, ds.cs.neutral.text_muted, 3))))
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
            Stroke::new(1.0, ds.cs.neutral.border_subtle),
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
            .galley(pos2(text_left, top), m.title.clone(), ds.cs.neutral.text_primary);
        let mut y = top + m.title.size().y.max(m.mark);

        if !self.running() {
            let x_rect = Rect::from_min_size(pos2(rect.right() - p - 22.0, top - 1.0), vec2(22.0, 22.0));
            let x_resp = show_icon_button_at(
                ui,
                ui.make_persistent_id("import_card_dismiss"),
                x_rect,
                BtnVariant::Ghost,
                phosphor::X,
                ButtonSize::Compact,
                false,
                false,
                false,
                &ds.cs,
            );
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
                .galley(pos2(text_left, y), l.clone(), ds.cs.neutral.text_muted);
            y += l.size().y;
        }

        if let (false, Some(root)) = (self.running(), self.view.root) {
            y += Space::Sm.pts();
            let button =
                Rect::from_min_max(pos2(text_left, y), pos2(rect.right() - p, rect.bottom() - p));
            place_at(ui, button, Layout::left_to_right(Align::Min), |ui| {
                let props = BtnProps::secondary("Show").compact();
                let resp =
                    show_button(ui, ui.make_persistent_id("import_card_show"), &props, &ds.cs);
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

/// Non-blocking bottom-right Transfer Tray (`I2`):
/// - Shows background import planning progress without blocking the canvas.
/// - Surfaces colliding files with inline `Replace` / `Keep` choices + `Import`.
/// - When the sidebar is collapsed, hosts the active/finished `ImportCard` so
///   progress stays visible in Zen / IconRail mode too.
pub fn show_import_tray(
    app: &crate::shell::ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<A>,
) {
    use crate::shell::ImportTrayState;
    use egui::{Align2, Area, Id, Margin, Order, Sense, Shape};

    let show_floating_job = !app.sidebar_open && app.import_job.is_some();
    if app.import_tray.is_none() && !show_floating_job {
        return;
    }

    let ds = DesktopDs::resolve(ctx);
    let el = ds.el();
    let radius = el.corner.surface_radius().min(10.0);
    let corners = CornerRadius::same(radius.round() as u8);
    let card_fill = el.surface.card_fill(&ds.cs);
    let card_stroke = el.overlay_stroke(&ds.cs);
    let tray_w = 344.0_f32.min((ctx.content_rect().width() - 32.0).max(240.0));

    Area::new(Id::unique("shell_import_tray"))
        .order(Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0))
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_width(tray_w);
            ui.spacing_mut().item_spacing = vec2(0.0, 8.0);

            if let Some(tray) = &app.import_tray {
                let bg_idx = ui.painter().add(Shape::Noop);
                let inner = egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        let inner_w = (tray_w - 24.0).max(180.0);
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing = vec2(0.0, 8.0);

                        match tray {
                            ImportTrayState::Planning { dest_label, paths, .. } => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.add_space(6.0);
                                    let msg = format!(
                                        "Preparing {} {} for {dest_label}…",
                                        paths.len(),
                                        if paths.len() == 1 { "item" } else { "items" }
                                    );
                                    let sh = prepare_custom(
                                        ui.ctx(),
                                        &msg,
                                        TextRole::Body.size(),
                                        TextRole::Body.line_height(),
                                        Weight::Strong,
                                        inner_w - 54.0,
                                        1,
                                        false,
                                    );
                                    let (tr, _) = ui.allocate_exact_size(
                                        vec2(inner_w - 54.0, 22.0),
                                        Sense::hover(),
                                    );
                                    paint_on_baseline(
                                        ui.painter(),
                                        &sh,
                                        tr.left(),
                                        tr.center().y + sh.metrics.ascender_h * 0.5,
                                        ds.cs.neutral.text_primary,
                                    );
                                    let cancel = show_icon_button(
                                        ui,
                                        ui.make_persistent_id("tray_plan_cancel"),
                                        BtnVariant::Ghost,
                                        phosphor::X,
                                        ButtonSize::Compact,
                                        false,
                                        false,
                                        false,
                                        &ds.cs,
                                    );
                                    if activated(&cancel) {
                                        queue.push(A::ImportTrayCancel);
                                    }
                                });
                            }
                            ImportTrayState::Conflicts { plan, dest_label, replace } => {
                                let conflicts: Vec<(std::path::PathBuf, String)> = plan
                                    .plan
                                    .entries
                                    .iter()
                                    .filter(|e| {
                                        matches!(
                                            e.action,
                                            lb::service::import_export::Action::Replace(_)
                                        )
                                    })
                                    .map(|e| (e.disk_path.clone(), e.name()))
                                    .collect();
                                let new_count = plan.summary().new;

                                ui.horizontal(|ui| {
                                    let title = format!(
                                        "{} already in {dest_label}",
                                        if conflicts.len() == 1 {
                                            "1 file".to_owned()
                                        } else {
                                            format!("{} files", conflicts.len())
                                        }
                                    );
                                    let sh = prepare_custom(
                                        ui.ctx(),
                                        &title,
                                        TextRole::Body.size(),
                                        TextRole::Body.line_height(),
                                        Weight::Strong,
                                        inner_w - 30.0,
                                        1,
                                        false,
                                    );
                                    let (tr, _) = ui.allocate_exact_size(
                                        vec2(inner_w - 30.0, 22.0),
                                        Sense::hover(),
                                    );
                                    paint_on_baseline(
                                        ui.painter(),
                                        &sh,
                                        tr.left(),
                                        tr.center().y + sh.metrics.ascender_h * 0.5,
                                        ds.cs.neutral.text_primary,
                                    );
                                    let x_btn = show_icon_button(
                                        ui,
                                        ui.make_persistent_id("tray_conflict_close"),
                                        BtnVariant::Ghost,
                                        phosphor::X,
                                        ButtonSize::Compact,
                                        false,
                                        false,
                                        false,
                                        &ds.cs,
                                    );
                                    if activated(&x_btn) {
                                        queue.push(A::ImportTrayCancel);
                                    }
                                });

                                // Per-file inline Replace / Keep rows (up to 5 shown directly).
                                for (idx, (path, name)) in conflicts.iter().take(5).enumerate() {
                                    let is_replace = replace.get(path).copied().unwrap_or(false);
                                    let (rr, _) =
                                        ui.allocate_exact_size(vec2(inner_w, 28.0), Sense::hover());
                                    let btn_area_w = 114.0;
                                    let name_w = (inner_w - btn_area_w - 8.0).max(60.0);
                                    let sh = prepare_custom(
                                        ui.ctx(),
                                        name,
                                        12.0,
                                        16.0,
                                        Weight::Regular,
                                        name_w,
                                        1,
                                        false,
                                    );
                                    paint_on_baseline(
                                        ui.painter(),
                                        &sh,
                                        rr.left(),
                                        rr.center().y + sh.metrics.ascender_h * 0.5,
                                        ds.cs.neutral.text_primary,
                                    );
                                    let keep_r = Rect::from_min_size(
                                        pos2(rr.right() - 50.0, rr.center().y - 12.0),
                                        vec2(50.0, 24.0),
                                    );
                                    let rep_r = Rect::from_min_size(
                                        pos2(keep_r.left() - 60.0, rr.center().y - 12.0),
                                        vec2(56.0, 24.0),
                                    );
                                    let rep_props = BtnProps::new(if is_replace {
                                        BtnVariant::Secondary
                                    } else {
                                        BtnVariant::Ghost
                                    })
                                    .label("Replace")
                                    .compact()
                                    .selected(is_replace);
                                    let rep_btn = show_button_at(
                                        ui,
                                        ui.make_persistent_id(("tray_rep", idx)),
                                        rep_r,
                                        &rep_props,
                                        &ds.cs,
                                    );
                                    if activated(&rep_btn) {
                                        queue.push(A::ImportTraySetReplace {
                                            path: path.clone(),
                                            replace: true,
                                        });
                                    }
                                    let keep_props = BtnProps::new(if !is_replace {
                                        BtnVariant::Secondary
                                    } else {
                                        BtnVariant::Ghost
                                    })
                                    .label("Keep")
                                    .compact()
                                    .selected(!is_replace);
                                    let keep_btn = show_button_at(
                                        ui,
                                        ui.make_persistent_id(("tray_keep", idx)),
                                        keep_r,
                                        &keep_props,
                                        &ds.cs,
                                    );
                                    if activated(&keep_btn) {
                                        queue.push(A::ImportTraySetReplace {
                                            path: path.clone(),
                                            replace: false,
                                        });
                                    }
                                }
                                if conflicts.len() > 5 {
                                    let more = format!("+ {} more colliding files", conflicts.len() - 5);
                                    let sh = prepare_custom(
                                        ui.ctx(),
                                        &more,
                                        TextRole::Caption.size(),
                                        TextRole::Caption.line_height(),
                                        Weight::Regular,
                                        inner_w,
                                        1,
                                        false,
                                    );
                                    let (mr, _) = ui.allocate_exact_size(vec2(inner_w, 16.0), Sense::hover());
                                    paint_on_baseline(
                                        ui.painter(),
                                        &sh,
                                        mr.left(),
                                        mr.center().y + sh.metrics.ascender_h * 0.5,
                                        ds.cs.neutral.text_muted,
                                    );
                                }

                                let replacing_n =
                                    replace.values().filter(|&&v| v).count();
                                let will_write = new_count + replacing_n;
                                let cta = if will_write == 0 {
                                    "Done".to_owned()
                                } else if will_write == 1 {
                                    "Import 1 file".to_owned()
                                } else {
                                    format!("Import {will_write} files")
                                };
                                ui.horizontal(|ui| {
                                    let cancel_props = BtnProps::ghost("Cancel").compact();
                                    let cancel = show_button(
                                        ui,
                                        ui.make_persistent_id("tray_cancel_btn"),
                                        &cancel_props,
                                        &ds.cs,
                                    );
                                    if activated(&cancel) {
                                        queue.push(A::ImportTrayCancel);
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let go_props = BtnProps::primary(&cta).compact();
                                        let go = show_button(
                                            ui,
                                            ui.make_persistent_id("tray_confirm_btn"),
                                            &go_props,
                                            &ds.cs,
                                        );
                                        if activated(&go) {
                                            queue.push(A::ImportTrayConfirm);
                                        }
                                    });
                                });
                            }
                        }
                    })
                    .response;
                let r = inner.rect;
                let mut shapes = vec![
                    el.surface.overlay_shadow_shape(r, radius, &ds.cs),
                    Shape::rect_filled(r, corners, card_fill),
                ];
                if card_stroke != Stroke::NONE {
                    shapes.push(Shape::rect_stroke(r, corners, card_stroke, StrokeKind::Inside));
                }
                ui.painter().set(bg_idx, Shape::Vec(shapes));
            }

            if show_floating_job {
                if let Some(job) = &app.import_job {
                    let mut card = ImportCard { view: job.view(), t, queue };
                    let h = card.measure(ui, tray_w);
                    let (r, _) = ui.allocate_exact_size(vec2(tray_w, h), Sense::hover());
                    card.place(ui, r);
                }
            }
        });
}
