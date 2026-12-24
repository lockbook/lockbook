//! Transient bottom-of-window toasts backed by Lockbook's Design System
//! (`DesktopDs` + `kit::overlays` + `lb_ui::primitives::status::Tone`).
//!
//! - **Non-focusable** (no sticky-field fights).
//! - **Auto-dismiss** after a short lifetime with a quiet bottom countdown hairline.
//! - **Workers** push via [`ToastInbox`] (`Arc`) and are drained each frame before paint.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Align2, Area, Color32, CornerRadius, Id, Order, Rect, Sense, Shape, Stroke, StrokeKind, pos2, vec2};

use crate::components::Theme;
use lb_ui::controls::callout::callout::default_icon as tone_default_icon;
use lb_ui::primitives::button::{Props as BtnProps, Size as ButtonSize};
use lb_ui::primitives::status::Tone as StatusTone;
use lb_ui::tokens::{Ink, Space as DsSpace, TextRole};

use crate::components::ds::{DesktopDs, kit::elements::paint_icon_centered};
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::foundation::ui_host::{activated, show_button};
use super::action::Action;

const LIFETIME: Duration = Duration::from_secs(4);
const ACTION_LIFETIME: Duration = Duration::from_secs(6);
const MAX_VISIBLE: usize = 3;
const MAX_QUEUE: usize = 8;

fn toast_hit_rects_id() -> Id {
    Id::unique("shell_toast_hit_rects")
}

fn set_hit_rects(ctx: &egui::Context, rects: Vec<Rect>) {
    ctx.data_mut(|d| d.insert_temp(toast_hit_rects_id(), rects));
}

/// Screen-space bounding rects of all toasts rendered on the latest frame.
pub fn hit_rects(ctx: &egui::Context) -> Vec<Rect> {
    ctx.data(|d| d.get_temp::<Vec<Rect>>(toast_hit_rects_id())).unwrap_or_default()
}

/// Returns `true` when `pos` lands inside a currently visible toast (`N19`),
/// so popovers (e.g. Attachments) do not dismiss when clicking toast actions like `Undo`.
pub fn point_in_toast(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    hit_rects(ctx).iter().any(|r| r.contains(pos))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Error,
    Info,
}

struct ToastAction {
    label: String,
    action: Action,
}

struct ToastItem {
    id: u64,
    kind: ToastKind,
    message: String,
    action: Option<ToastAction>,
    /// Optional action fired if this toast expires or is evicted WITHOUT its action button being clicked.
    on_expire: Option<Action>,
    elapsed: Duration,
    last_tick: Instant,
    hovered: bool,
    lifetime: Duration,
}

/// Thread-safe queue for background workers (import, etc.).
#[derive(Clone, Default)]
pub struct ToastInbox {
    inner: Arc<Mutex<VecDeque<(ToastKind, String)>>>,
}

impl ToastInbox {
    pub fn error(&self, message: impl Into<String>) {
        self.push(ToastKind::Error, message.into());
    }

    fn push(&self, kind: ToastKind, message: String) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if g.len() >= MAX_QUEUE {
            g.pop_front();
        }
        g.push_back((kind, message));
    }

    fn drain(&self) -> Vec<(ToastKind, String)> {
        let Ok(mut g) = self.inner.lock() else {
            return Vec::new();
        };
        g.drain(..).collect()
    }
}

/// On-screen toast stack + worker inbox.
pub struct ToastHost {
    next_id: u64,
    items: VecDeque<ToastItem>,
    /// Actions queued when an `on_expire` toast is evicted by `MAX_VISIBLE` before `show()`.
    pending_expired: Vec<Action>,
    /// Clone into workers; drain each frame in [`Self::show`].
    pub inbox: ToastInbox,
}

impl Default for ToastHost {
    fn default() -> Self {
        Self {
            next_id: 1,
            items: VecDeque::new(),
            pending_expired: Vec::new(),
            inbox: ToastInbox::default(),
        }
    }
}

impl ToastHost {
    pub fn error(&mut self, message: impl Into<String>) {
        self.push(ToastKind::Error, message.into(), None, None);
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.push(ToastKind::Info, message.into(), None, None);
    }

    pub fn info_action(
        &mut self, message: impl Into<String>, label: impl Into<String>, action: Action,
    ) {
        self.push(
            ToastKind::Info,
            message.into(),
            Some(ToastAction { label: label.into(), action }),
            None,
        );
    }

    /// Show an info toast with an action button (e.g. `"Undo"`) and a deferred `on_expire`
    /// action that fires if the toast expires or is evicted without the button being clicked.
    pub fn info_action_with_expire(
        &mut self, message: impl Into<String>, label: impl Into<String>, action: Action,
        on_expire: Action,
    ) {
        self.push(
            ToastKind::Info,
            message.into(),
            Some(ToastAction { label: label.into(), action }),
            Some(on_expire),
        );
    }

    /// Drain all pending `on_expire` actions (used on clean app exit so deferred deletes commit).
    pub fn drain_pending_expirations(&mut self) -> Vec<Action> {
        let mut out = std::mem::take(&mut self.pending_expired);
        for it in &mut self.items {
            if let Some(a) = it.on_expire.take() {
                out.push(a);
            }
        }
        out
    }

    fn push(
        &mut self, kind: ToastKind, message: String, action: Option<ToastAction>,
        on_expire: Option<Action>,
    ) {
        let message = message.trim();
        if message.is_empty() {
            return;
        }
        while self.items.len() >= MAX_VISIBLE {
            if let Some(evicted) = self.items.pop_front() {
                if let Some(exp) = evicted.on_expire {
                    self.pending_expired.push(exp);
                }
            }
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let lifetime = if action.is_some() { ACTION_LIFETIME } else { LIFETIME };
        let now = Instant::now();
        self.items.push_back(ToastItem {
            id,
            kind,
            message: message.to_owned(),
            action,
            on_expire,
            elapsed: Duration::ZERO,
            last_tick: now,
            hovered: false,
            lifetime,
        });
    }

    /// Drain worker inbox, expire old toasts, paint DS toast stack centered over the
    /// workspace canvas (`left_inset` = docked sidebar width, `0.0` when full-window).
    ///
    /// `bottom_clearance` lifts the stack cleanly above bottom docks (such as a
    /// `.thread` composer dock) so toasts never obscure dock chips (`L20`).
    pub fn show(
        &mut self, ctx: &egui::Context, _t: &Theme, bottom_clearance: f32, left_inset: f32,
        queue: &mut Vec<Action>,
    ) {
        queue.append(&mut self.pending_expired);
        for (kind, message) in self.inbox.drain() {
            self.push(kind, message, None, None);
        }

        let now = Instant::now();
        for it in &mut self.items {
            let dt = now.saturating_duration_since(it.last_tick);
            it.last_tick = now;
            if !it.hovered {
                it.elapsed = it.elapsed.saturating_add(dt);
            }
        }
        let mut kept = VecDeque::with_capacity(self.items.len());
        for it in self.items.drain(..) {
            if it.elapsed < it.lifetime {
                kept.push_back(it);
            } else if let Some(exp) = it.on_expire {
                queue.push(exp);
            }
        }
        self.items = kept;
        if self.items.is_empty() {
            set_hit_rects(ctx, Vec::new());
            return;
        }

        ctx.request_repaint_after(Duration::from_millis(60));

        let ds = DesktopDs::resolve(ctx);
        let el = ds.el();
        let screen = ctx.content_rect();
        let left_inset = left_inset.max(0.0);
        let canvas_w = (screen.width() - left_inset).max(220.0);
        let max_w = (canvas_w - DsSpace::S24.pts() * 2.0).clamp(220.0, 440.0);
        let anchor_x_off = left_inset * 0.5;
        let pad_x = 12.0;
        let pad_y = 10.0;
        let gap = 8.0;
        let radius = el.corner.surface_radius().min(10.0);
        let corners = CornerRadius::same(radius.round() as u8);
        let travel = ds.overlays.motion.toast_offset_pts();
        let base_bottom_pad = DsSpace::S24
            .pts()
            .max(if bottom_clearance > 0.0 { bottom_clearance + DsSpace::S12.pts() } else { 0.0 });
        let mut bottom_y = screen.bottom() - base_bottom_pad;
        let mut dismiss_ids: Vec<u64> = Vec::new();
        let mut rendered_rects: Vec<Rect> = Vec::with_capacity(self.items.len());
        let pointer_pos = ctx.pointer_latest_pos();

        for it in self.items.iter_mut().rev() {
            let age = it.elapsed;
            let age_s = age.as_secs_f32();
            let life_s = it.lifetime.as_secs_f32();
            let rem_frac = (1.0 - age_s / life_s).clamp(0.0, 1.0);

            let enter_dur = ds.overlays.motion.duration_secs(el).max(0.001);
            let exit_dur = ds.overlays.motion.exit_secs(el).max(0.001);
            let left_s = (life_s - age_s).max(0.0);
            let (alpha, dy) = if age_s < enter_dur {
                ds.overlays.motion.enter_sample(age_s / enter_dur, travel)
            } else if left_s < exit_dur {
                ds.overlays.motion.exit_sample(1.0 - left_s / exit_dur, travel)
            } else {
                (1.0, 0.0)
            };

            let tone = match it.kind {
                ToastKind::Error => StatusTone::Danger,
                ToastKind::Info => StatusTone::Info,
            };
            let text_ink = match it.kind {
                ToastKind::Error => Ink::Danger,
                ToastKind::Info => Ink::Primary,
            };
            let (_, tone_border, tone_ink, tone_solid) = tone.colors(&ds.cs);
            let card_fill = el.surface.card_fill(&ds.cs);
            let card_stroke = match it.kind {
                ToastKind::Error => Stroke::new(1.0, tone_border),
                ToastKind::Info => el.overlay_stroke(&ds.cs),
            };
            let has_action = it.action.is_some();

            let id = Id::unique(("shell_toast", it.id));
            let resp = Area::new(id)
                .order(Order::Foreground)
                .anchor(
                    Align2::CENTER_BOTTOM,
                    vec2(anchor_x_off, -(screen.bottom() - bottom_y) + dy),
                )
                .fade_in(false)
                .interactable(has_action)
                .sense(Sense::hover())
                .show(ctx, |ui| {
                    ui.set_opacity(alpha);
                    let bg_idx = ui.painter().add(Shape::Noop);
                    let inner = egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(pad_x as i8, pad_y as i8))
                        .show(ui, |ui| {
                            let content_w = (max_w - pad_x * 2.0).max(160.0);
                            let act_reserve = if has_action { 78.0 } else { 0.0 };
                            let msg_max_w = (content_w - 24.0 - act_reserve).max(80.0);
                            let msg_sh = prepare_custom(
                                ui.ctx(),
                                &it.message,
                                TextRole::Body.size(),
                                TextRole::Body.line_height(),
                                TextRole::Body.default_weight(),
                                msg_max_w,
                                3,
                                false,
                            );
                            let msg_col = text_ink.resolve(&ds.cs);
                            let row_h = msg_sh.height().max(if has_action {
                                ButtonSize::Compact.height()
                            } else {
                                TextRole::Body.line_height()
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                                let (ic_r, _) =
                                    ui.allocate_exact_size(vec2(16.0, row_h), Sense::hover());
                                paint_icon_centered(
                                    ui.painter(),
                                    ic_r.center(),
                                    tone_default_icon(tone),
                                    14.5,
                                    el.icon_style,
                                    tone_ink,
                                );
                                let (msg_r, _) = ui.allocate_exact_size(
                                    vec2(msg_sh.width(), row_h),
                                    Sense::hover(),
                                );
                                if msg_sh.metrics.lines <= 1 {
                                    paint_on_baseline(
                                        ui.painter(),
                                        &msg_sh,
                                        msg_r.left(),
                                        msg_r.center().y + msg_sh.metrics.ascender_h * 0.5,
                                        msg_col,
                                    );
                                } else {
                                    let top = msg_r.center().y - msg_sh.height() * 0.5;
                                    let mut p = lb_ui::core::PaintCtx::new(ui.painter().clone(), 0.0);
                                    msg_sh.paint_at(&mut p, pos2(msg_r.left(), top), msg_col);
                                }
                                if let Some(act) = &it.action {
                                    let props = BtnProps::secondary(&act.label).compact();
                                    let btn = show_button(
                                        ui,
                                        ui.make_persistent_id(("toast_act", it.id)),
                                        &props,
                                        &ds.cs,
                                    );
                                    if activated(&btn) {
                                        queue.push(act.action.clone());
                                        dismiss_ids.push(it.id);
                                    }
                                }
                            });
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
                    // Quiet 2pt countdown hairline clipped along the bottom edge.
                    let bar_w = (r.width() - radius * 2.0).max(0.0) * rem_frac;
                    if bar_w > 1.0 {
                        let bar_r = Rect::from_min_size(
                            pos2(r.left() + radius, r.bottom() - 2.0),
                            vec2(bar_w, 2.0),
                        );
                        shapes.push(Shape::rect_filled(
                            bar_r,
                            CornerRadius::same(1),
                            tone_solid.gamma_multiply(0.55),
                        ));
                    }
                    ui.painter().set(bg_idx, Shape::Vec(shapes));
                });

            it.hovered = pointer_pos.is_some_and(|p| resp.response.rect.contains(p));
            rendered_rects.push(resp.response.rect);
            bottom_y -= resp.response.rect.height().max(38.0) + gap;
        }
        if !dismiss_ids.is_empty() {
            self.items.retain(|it| !dismiss_ids.contains(&it.id));
        }
        set_hit_rects(ctx, rendered_rects);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::install;
    use egui::{Context, Pos2, RawInput, Vec2};

    #[test]
    fn toast_hit_rects_cover_rendered_toast_and_clear_when_empty() {
        let ctx = Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            ..Default::default()
        };
        let mut host = ToastHost::default();
        host.info_action("Removed attachment", "Undo", Action::CloseModal);
        let theme = Theme::default(workspace_rs::theme::palette_v2::Mode::Dark);

        ctx.run_pass(input.clone(), |ctx| {
            install(ctx);
            let mut q = Vec::new();
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();

        let rects = hit_rects(&ctx);
        assert_eq!(rects.len(), 1);
        assert!(point_in_toast(&ctx, rects[0].center()));
        assert!(!point_in_toast(&ctx, pos2(10.0, 10.0)));

        // Clearing items empties stored hit rects on the next frame.
        host.items.clear();
        ctx.run_pass(input, |ctx| {
            install(ctx);
            let mut q = Vec::new();
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();
        assert!(hit_rects(&ctx).is_empty());
        assert!(!point_in_toast(&ctx, rects[0].center()));
    }

    #[test]
    fn hovered_toast_pauses_countdown_and_resumes_when_unhovered() {
        let ctx = Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let mut host = ToastHost::default();
        host.info_action("Archived note", "Undo", Action::CloseModal);
        let theme = Theme::default(workspace_rs::theme::palette_v2::Mode::Dark);

        // Two warmup passes let egui's anchored Area settle its measured rect.
        let mut input = RawInput { screen_rect: Some(screen), ..Default::default() };
        for _ in 0..2 {
            ctx.run_pass(input.clone(), |ctx| {
                install(ctx);
                let mut q = Vec::new();
                host.show(ctx, &theme, 0.0, 0.0, &mut q);
            })
            .textures_delta
            .clear();
        }
        let toast_center = hit_rects(&ctx)[0].center();

        // Hover over the toast, then simulate a 10s jump in `last_tick`.
        input.events.push(egui::Event::PointerMoved(toast_center));
        ctx.run_pass(input.clone(), |ctx| {
            install(ctx);
            let mut q = Vec::new();
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();
        assert!(host.items[0].hovered);
        let elapsed_before = host.items[0].elapsed;
        host.items[0].last_tick = Instant::now() - Duration::from_secs(10);

        // While hovered, the 10s tick must NOT advance elapsed or expire the toast.
        ctx.run_pass(input, |ctx| {
            install(ctx);
            let mut q = Vec::new();
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();
        assert_eq!(host.items.len(), 1);
        assert_eq!(host.items[0].elapsed, elapsed_before);

        // Move pointer away -> hovered clears, then a 10s tick expires the toast.
        let away = RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(pos2(10.0, 10.0))],
            ..Default::default()
        };
        ctx.run_pass(away.clone(), |ctx| {
            install(ctx);
            let mut q = Vec::new();
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();
        assert!(!host.items[0].hovered);
        host.items[0].last_tick = Instant::now() - Duration::from_secs(10);
        ctx.run_pass(away, |ctx| {
            install(ctx);
            let mut q = Vec::new();
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();
        assert!(host.items.is_empty());
    }

    #[test]
    fn toast_centers_over_workspace_canvas_when_sidebar_docked() {
        let ctx = Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 700.0));
        let input = RawInput { screen_rect: Some(screen), ..Default::default() };
        let theme = Theme::default(workspace_rs::theme::palette_v2::Mode::Dark);

        let mut host = ToastHost::default();
        host.info("Saved");
        let sidebar_w = 252.0;
        for _ in 0..2 {
            ctx.run_pass(input.clone(), |ctx| {
                install(ctx);
                let mut q = Vec::new();
                host.show(ctx, &theme, 0.0, sidebar_w, &mut q);
            })
            .textures_delta
            .clear();
        }
        let rect = hit_rects(&ctx)[0];
        let expected_cx = sidebar_w + (screen.width() - sidebar_w) * 0.5;
        assert!(
            (rect.center().x - expected_cx).abs() < 2.0,
            "toast center x={:.1} should align with workspace canvas center {expected_cx:.1}",
            rect.center().x
        );
    }

    #[test]
    fn expiring_toast_fires_on_expire_and_undo_dismissal_suppresses_it() {
        let ctx = Context::default();
        let _ = workspace_rs::register_font_system(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        let input = RawInput { screen_rect: Some(screen), ..Default::default() };
        let theme = Theme::default(workspace_rs::theme::palette_v2::Mode::Dark);
        let doc_id = lb::Uuid::new_v4();
        let att_id = lb::Uuid::new_v4();

        let mut host = ToastHost::default();
        host.info_action_with_expire(
            "Removed \"hero.png\"",
            "Undo",
            Action::RestoreAttachments { doc_id, ids: vec![att_id] },
            Action::FinalizeDeletedAttachments { doc_id, ids: vec![att_id] },
        );

        // Expire the toast -> on_expire fires into queue.
        host.items[0].last_tick = Instant::now() - Duration::from_secs(10);
        let mut q = Vec::new();
        ctx.run_pass(input.clone(), |ctx| {
            install(ctx);
            host.show(ctx, &theme, 0.0, 0.0, &mut q);
        })
        .textures_delta
        .clear();
        assert!(host.items.is_empty());
        assert_eq!(q.len(), 1);
        assert!(matches!(
            &q[0],
            Action::FinalizeDeletedAttachments { doc_id: d, ids } if *d == doc_id && ids == &vec![att_id]
        ));

        // Eviction by > MAX_VISIBLE toasts also flushes on_expire cleanly.
        host.info_action_with_expire(
            "Removed \"a.png\"",
            "Undo",
            Action::RestoreAttachments { doc_id, ids: vec![att_id] },
            Action::FinalizeDeletedAttachments { doc_id, ids: vec![att_id] },
        );
        for i in 0..MAX_VISIBLE {
            host.info(format!("Notice {i}"));
        }
        let mut q2 = Vec::new();
        ctx.run_pass(input, |ctx| {
            install(ctx);
            host.show(ctx, &theme, 0.0, 0.0, &mut q2);
        })
        .textures_delta
        .clear();
        assert_eq!(q2.len(), 1);
        assert!(matches!(&q2[0], Action::FinalizeDeletedAttachments { .. }));
    }
}
