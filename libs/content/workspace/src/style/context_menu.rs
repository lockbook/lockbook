//! Custom context menu — we do **not** use `Response::context_menu`.
//!
//! egui’s built-in path forces `spacing.menu_width` (default **400**) and
//! justified rows. This owns open-state and content sizing.
//!
//! Layout metrics use design tokens (space / radius / type / control height).
//! Placement-only knobs (min/max width, open nudge) stay local.

use egui::{
    Align, Area, Color32, FontFamily, FontId, Frame, Id, Layout, Margin, Order, Pos2, Rect,
    Response, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use std::sync::Arc;

use crate::style::chrome::{Radius, STROKE_HAIRLINE, control_height};
use crate::style::color::{FG_HOVER, Theme};
use crate::style::space::Space;
use crate::style::space::control as control_space;
use crate::style::spacer::Spacer;
use crate::style::typography::TypeRole;

// Placement bounds (not spacing language).
const MIN_W: f32 = 112.0;
const MAX_W: f32 = 260.0;
const SAFE_TRIANGLE_SECS: f64 = 0.30;

fn pad_leading() -> f32 {
    Space::Xs.pts()
}
fn pad_trailing() -> f32 {
    Space::Sm.pts()
}
fn icon_slot() -> f32 {
    TypeRole::Body.size()
}
fn icon_size() -> f32 {
    TypeRole::Body.size()
}
fn icon_text_gap() -> f32 {
    control_space::ICON_GAP.pts()
}
fn menu_pad() -> i8 {
    Space::Xs.pts() as i8
}
/// Root menu top-left relative to press (pad, not first row).
fn open_nudge() -> Vec2 {
    vec2(Space::Xxs.pts(), Space::Xs.pts())
}

fn open_id() -> Id {
    Id::unique("lb_design_context_menu_open")
}
fn area_id() -> Id {
    Id::unique("lb_design_context_menu_area")
}

#[derive(Clone, Copy)]
struct OpenState {
    host: Id,
    pos: Pos2,
    submenu: Option<(usize, Rect)>,
    sub_rect: Option<Rect>,
    aim_anchor: Option<(Pos2, f64)>,
}

fn point_in_triangle(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
    let cross = |o: Pos2, x: Pos2, y: Pos2| (x.x - o.x) * (y.y - o.y) - (x.y - o.y) * (y.x - o.x);
    let d1 = cross(p, a, b);
    let d2 = cross(p, b, c);
    let d3 = cross(p, c, a);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

fn header_height() -> f32 {
    TypeRole::Body.size() + Space::Xs.pts()
}

#[derive(Clone, Copy)]
enum RowIcon {
    Glyph(&'static str),
    Image { texture: egui::TextureId, size: Vec2, tint: Color32 },
}

enum Row<T> {
    Header(String),
    Item {
        icon: Option<RowIcon>,
        label: String,
        detail: Option<String>,
        info: Option<String>,
        submenu: bool,
        danger: bool,
        selected: bool,
        value: T,
    },
    Sep,
}

/// Declarative entry list (items and separators).
pub struct Entries<T> {
    rows: Vec<Row<T>>,
}

impl<T> Entries<T> {
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    pub fn header(&mut self, label: impl Into<String>) {
        self.rows.push(Row::Header(label.into()));
    }

    pub fn item(&mut self, icon: &'static str, label: impl Into<String>, value: T) {
        self.rows.push(Row::Item {
            icon: Some(RowIcon::Glyph(icon)),
            label: label.into(),
            detail: None,
            info: None,
            submenu: false,
            danger: false,
            selected: false,
            value,
        });
    }

    /// A submenu trigger row with optional right-aligned value and a trailing `>` caret.
    pub fn item_submenu(
        &mut self, label: impl Into<String>, detail: Option<impl Into<String>>, value: T,
    ) {
        self.rows.push(Row::Item {
            icon: None,
            label: label.into(),
            detail: detail.map(Into::into).filter(|d| !d.is_empty()),
            info: None,
            submenu: true,
            danger: false,
            selected: false,
            value,
        });
    }

    /// A row with no icon; a menu of only these drops the icon column.
    pub fn item_plain(&mut self, label: impl Into<String>, value: T) {
        self.rows.push(Row::Item {
            icon: None,
            label: label.into(),
            detail: None,
            info: None,
            submenu: false,
            danger: false,
            selected: false,
            value,
        });
    }

    /// A selected option row with no icon, highlighted across the full row background.
    pub fn item_plain_selected(&mut self, label: impl Into<String>, value: T) {
        self.rows.push(Row::Item {
            icon: None,
            label: label.into(),
            detail: None,
            info: None,
            submenu: false,
            danger: false,
            selected: true,
            value,
        });
    }

    /// A plain option row with an optional trailing info icon that shows `info` on hover.
    pub fn item_plain_info(
        &mut self, label: impl Into<String>, selected: bool, info: Option<String>, value: T,
    ) {
        self.rows.push(Row::Item {
            icon: None,
            label: label.into(),
            detail: None,
            info,
            submenu: false,
            danger: false,
            selected,
            value,
        });
    }

    /// A row with a texture icon (e.g., a color brand logo) and optional full-row selection fill.
    pub fn item_image(
        &mut self, texture: egui::TextureId, size: Vec2, tint: Color32, label: impl Into<String>,
        selected: bool, value: T,
    ) {
        self.rows.push(Row::Item {
            icon: Some(RowIcon::Image { texture, size, tint }),
            label: label.into(),
            detail: None,
            info: None,
            submenu: false,
            danger: false,
            selected,
            value,
        });
    }

    pub fn item_danger(&mut self, icon: &'static str, label: impl Into<String>, value: T) {
        self.rows.push(Row::Item {
            icon: Some(RowIcon::Glyph(icon)),
            label: label.into(),
            detail: None,
            info: None,
            submenu: false,
            danger: true,
            selected: false,
            value,
        });
    }

    pub fn separator(&mut self) {
        self.rows.push(Row::Sep);
    }

    /// Drop leading/trailing seps and collapse runs so empty sections don't
    /// paint double hairlines (e.g. multi-select with no outbound items).
    fn normalize_separators(&mut self) {
        let mut out = Vec::with_capacity(self.rows.len());
        let mut pending_sep = false;
        let mut saw_content = false;
        for row in self.rows.drain(..) {
            match row {
                Row::Sep => {
                    if saw_content {
                        pending_sep = true;
                    }
                }
                other => {
                    if pending_sep {
                        out.push(Row::Sep);
                        pending_sep = false;
                    }
                    out.push(other);
                    saw_content = true;
                }
            }
        }
        self.rows = out;
    }

    pub fn is_empty(&self) -> bool {
        !self.rows.iter().any(|r| matches!(r, Row::Item { .. }))
    }

    fn any_icon(&self) -> bool {
        self.rows
            .iter()
            .any(|r| matches!(r, Row::Item { icon: Some(_), .. }))
    }
}

impl<T> Default for Entries<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Open / keep / paint a context menu for `resp`.
///
/// - Secondary-click opens near the pointer, **nudged** so the press is not on
///   the first row.
/// - Returns `Some(value)` when an item is chosen (not on the open frame).
/// - Closes on Escape, click outside, scroll, or choose.
///
/// Only one menu is open app-wide; right-clicking another host replaces it.
pub fn show<T: Clone>(
    resp: &Response, t: &Theme, build: impl FnOnce(&mut Entries<T>),
) -> Option<T> {
    show_open(resp, t, resp.secondary_clicked(), false, t.neutral_bg(), build, |_| false)
}

/// Like [`show`], but a primary click opens the menu (picker / “copy as…”).
pub fn show_click<T: Clone>(
    resp: &Response, t: &Theme, build: impl FnOnce(&mut Entries<T>),
) -> Option<T> {
    show_open(resp, t, resp.clicked(), false, t.neutral_bg(), build, |_| false)
}

/// A menu a click on `resp` opens and a second click puts away; a right
/// click opens it where it is.
pub fn show_toggle<T: Clone>(
    resp: &Response, t: &Theme, build: impl FnOnce(&mut Entries<T>),
) -> Option<T> {
    let open = (resp.clicked() && !is_open(resp)) || resp.secondary_clicked();
    show_open(resp, t, open, false, t.neutral_bg(), build, |_| false)
}

/// Opens a picker above its button. Navigation choices can keep the picker open.
pub fn show_above<T: Clone>(
    resp: &Response, t: &Theme, background: Color32, build: impl FnOnce(&mut Entries<T>),
    keep_open: impl FnOnce(&T) -> bool,
) -> Option<T> {
    show_open(resp, t, resp.clicked() && !is_open(resp), true, background, build, keep_open)
}

/// Opens a picker above its button where trigger rows open a second menu to the right
/// instead of replacing the root menu's contents.
pub fn show_above_cascade<T: Clone>(
    resp: &Response, t: &Theme, background: Color32, build: impl FnOnce(&mut Entries<T>),
    is_trigger: impl Fn(&T) -> bool, build_sub: impl FnOnce(&T, &mut Entries<T>),
) -> Option<T> {
    let ctx = &resp.ctx;
    let open = resp.clicked() && !is_open(resp);
    if !open && !is_open(resp) {
        return None;
    }

    let mut menu = Entries::new();
    build(&mut menu);
    menu.normalize_separators();
    if menu.is_empty() {
        return None;
    }

    if open {
        let press = ctx
            .pointer_interact_pos()
            .or_else(|| ctx.input(|i| i.pointer.hover_pos()))
            .unwrap_or(resp.rect.left_bottom());
        let pos = press + open_nudge();
        ctx.memory_mut(|m| {
            m.data.insert_temp(
                open_id(),
                OpenState { host: resp.id, pos, submenu: None, sub_rect: None, aim_anchor: None },
            );
        });
    }

    let mut state = ctx.memory(|m| m.data.get_temp::<OpenState>(open_id()))?;
    if state.host != resp.id {
        return None;
    }

    let just_opened = open;
    let mut chosen: Option<T> = None;
    let mut hovered_trigger: Option<(usize, Rect)> = None;
    let mut hovered_leaf = false;
    let prev_sub_idx = state.submenu.map(|(idx, _)| idx);
    let with_icons = menu.any_icon();
    let pointer = ctx
        .input(|i| i.pointer.interact_pos())
        .or_else(|| ctx.input(|i| i.pointer.hover_pos()));

    let row_height_sum = |rows: &[Row<T>]| -> f32 {
        rows.iter()
            .map(|row| match row {
                Row::Header(_) => header_height(),
                Row::Item { .. } => control_height(),
                Row::Sep => 2.0 * Space::Xxs.pts() + STROKE_HAIRLINE,
            })
            .sum()
    };
    let content_height = row_height_sum(&menu.rows);
    let mut bounds = ctx.content_rect();
    bounds.max.y = resp.rect.top() - Space::Xs.pts();
    let max_height = (bounds.height() - 2.0 * f32::from(menu_pad())).max(1.0);
    let scrollable = content_height > max_height;
    let active_sub_idx = state.submenu.map(|(idx, _)| idx);

    let root_area = Area::new(area_id())
        .order(Order::Foreground)
        .fixed_pos(pos2(resp.rect.left(), bounds.bottom()))
        .pivot(egui::Align2::LEFT_BOTTOM)
        .constrain_to(bounds)
        .default_size(vec2(0.0, 0.0))
        .sense(Sense::hover())
        .show(ctx, |ui| {
            menu_frame(t).fill(background).show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let content_w = measure_panel_width(ui, &menu.rows, with_icons)
                        .max(185.0)
                        .min((bounds.width() - 2.0 * f32::from(menu_pad())).max(1.0));
                    ui.set_min_width(content_w);
                    ui.set_max_width(content_w);

                    let mut paint = |ui: &mut Ui| {
                        let painted = paint_rows(
                            ui,
                            t,
                            background,
                            &menu.rows,
                            Id::unique(("lb_ctx_root", state.host)),
                            content_w,
                            with_icons,
                            active_sub_idx,
                        );

                        for ((idx, row), pr) in menu.rows.iter().enumerate().zip(painted.iter()) {
                            if let Row::Item { value, .. } = row {
                                if pr.hovered && !just_opened {
                                    if is_trigger(value) {
                                        hovered_trigger = Some((idx, pr.rect));
                                    } else {
                                        hovered_leaf = true;
                                    }
                                }
                                if pr.clicked && !just_opened && !is_trigger(value) {
                                    chosen = Some(value.clone());
                                }
                            }
                        }
                    };
                    if scrollable {
                        egui::ScrollArea::vertical()
                            .id_salt(state.host)
                            .max_height(max_height)
                            .show(ui, paint);
                    } else {
                        paint(ui);
                    }
                });
            });
        });
    let root_panel_rect = root_area.response.rect;
    let now = ctx.input(|i| i.time);
    let hovering_same_trigger =
        hovered_trigger.is_some() && hovered_trigger.map(|(idx, _)| idx) == prev_sub_idx;
    let hovering_other =
        (hovered_trigger.is_some() && !hovering_same_trigger) || hovered_leaf;
    let in_safe_triangle = match (pointer, state.sub_rect, state.aim_anchor) {
        (Some(p), Some(sub_rect), Some((anchor_pos, anchor_time)))
            if hovering_other && !sub_rect.contains(p) =>
        {
            let elapsed = now - anchor_time;
            let (top_corner, bottom_corner) = if sub_rect.left() >= root_panel_rect.left() {
                (sub_rect.left_top(), sub_rect.left_bottom())
            } else {
                (sub_rect.right_top(), sub_rect.right_bottom())
            };
            if elapsed < SAFE_TRIANGLE_SECS
                && point_in_triangle(p, anchor_pos, top_corner, bottom_corner)
            {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                    (SAFE_TRIANGLE_SECS - elapsed).max(0.01),
                ));
                true
            } else {
                false
            }
        }
        _ => false,
    };

    if in_safe_triangle {
        // Keep the current submenu open while the pointer travels toward it.
    } else if let Some((idx, rect)) = hovered_trigger {
        if prev_sub_idx != Some(idx) {
            state.sub_rect = None;
        }
        state.submenu = Some((idx, rect));
        if let Some(p) = pointer {
            state.aim_anchor = Some((p, now));
        }
    } else if hovered_leaf {
        state.submenu = None;
        state.sub_rect = None;
        state.aim_anchor = None;
    } else if let Some(p) = pointer {
        if state.sub_rect.is_some_and(|r| r.contains(p)) {
            state.aim_anchor = None;
        }
    }

    let mut sub_panel_rect: Option<Rect> = None;
    let mut sub_chosen: Option<T> = None;
    let sub_just_opened = !in_safe_triangle
        && hovered_trigger.is_some()
        && hovered_trigger.map(|(idx, _)| idx) != prev_sub_idx;
    if let Some((sub_idx, anchor_rect)) = state.submenu {
        let trigger_val = match menu.rows.get(sub_idx) {
            Some(Row::Item { value, .. }) if is_trigger(value) => Some(value),
            _ => None,
        };
        if let Some(trigger_val) = trigger_val {
            let mut sub_menu = Entries::new();
            build_sub(trigger_val, &mut sub_menu);
            sub_menu.normalize_separators();
            if !sub_menu.is_empty() {
                let sub_with_icons = sub_menu.any_icon();
                let sub_h = row_height_sum(&sub_menu.rows);
                let screen = ctx.content_rect();
                let sub_max_h = (screen.height() - 2.0 * f32::from(menu_pad())).max(1.0);
                let sub_scrollable = sub_h > sub_max_h;
                let gap = Space::Xxs.pts();
                let pad_f = f32::from(menu_pad());
                let fits_right = root_panel_rect.right() + gap + 185.0 <= screen.right();
                let (anchor_pos, pivot) = if fits_right {
                    (
                        pos2(root_panel_rect.right() + gap, anchor_rect.top() - pad_f),
                        egui::Align2::LEFT_TOP,
                    )
                } else {
                    (
                        pos2(root_panel_rect.left() - gap, anchor_rect.top() - pad_f),
                        egui::Align2::RIGHT_TOP,
                    )
                };
                let sub_area = Area::new(area_id().with("sub"))
                    .order(Order::Foreground)
                    .fixed_pos(anchor_pos)
                    .pivot(pivot)
                    .constrain_to(screen)
                    .default_size(vec2(0.0, 0.0))
                    .sense(Sense::hover())
                    .show(ctx, |ui| {
                        menu_frame(t).fill(background).show(ui, |ui| {
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing = Vec2::ZERO;
                                let content_w =
                                    measure_panel_width(ui, &sub_menu.rows, sub_with_icons)
                                        .max(150.0)
                                        .min((screen.width() - 2.0 * pad_f).max(1.0));
                                ui.set_min_width(content_w);
                                ui.set_max_width(content_w);

                                let mut paint_sub = |ui: &mut Ui| {
                                    let painted = paint_rows(
                                        ui,
                                        t,
                                        background,
                                        &sub_menu.rows,
                                        Id::unique(("lb_ctx_sub", state.host, sub_idx)),
                                        content_w,
                                        sub_with_icons,
                                        None,
                                    );
                                    for (row, pr) in sub_menu.rows.iter().zip(painted.iter()) {
                                        if pr.clicked && !sub_just_opened && !just_opened {
                                            if let Row::Item { value, .. } = row {
                                                sub_chosen = Some(value.clone());
                                            }
                                        }
                                    }
                                };
                                if sub_scrollable {
                                    egui::ScrollArea::vertical()
                                        .id_salt((state.host, "sub", sub_idx))
                                        .max_height(sub_max_h)
                                        .show(ui, paint_sub);
                                } else {
                                    paint_sub(ui);
                                }
                            });
                        });
                    });
                sub_panel_rect = Some(sub_area.response.rect);
                state.sub_rect = sub_panel_rect;
            } else {
                state.submenu = None;
                state.sub_rect = None;
            }
        } else {
            state.submenu = None;
            state.sub_rect = None;
        }
    } else {
        state.sub_rect = None;
    }

    let final_choice = sub_chosen.or(chosen);
    let inside_any = pointer.is_some_and(|p| {
        root_panel_rect.contains(p) || sub_panel_rect.is_some_and(|r| r.contains(p))
    });
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let click_outside = !just_opened && ctx.input(|i| i.pointer.any_click()) && !inside_any;
    let scrolled = !just_opened
        && !(scrollable && pointer.is_some_and(|p| root_panel_rect.contains(p)))
        && !(sub_panel_rect.is_some_and(|r| pointer.is_some_and(|p| r.contains(p))))
        && ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::MouseWheel { delta, .. } if *delta != Vec2::ZERO))
        });

    if final_choice.is_some() || escape || click_outside || scrolled {
        ctx.memory_mut(|m| {
            m.data.remove::<OpenState>(open_id());
        });
    } else {
        ctx.memory_mut(|m| {
            m.data.insert_temp(open_id(), state);
        });
    }

    final_choice
}

/// Puts the open menu away, whoever hosts it.
pub fn close(ctx: &egui::Context) {
    ctx.memory_mut(|m| m.data.remove::<OpenState>(open_id()));
}

/// True when this response is the host of the open menu.
pub fn is_open(resp: &Response) -> bool {
    is_open_id(&resp.ctx, resp.id)
}

/// True while any menu is open (a canvas host stops panning under it).
pub fn is_any_open(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.data.get_temp::<OpenState>(open_id()).is_some())
}

/// True when `id` is the host of the open menu.
pub fn is_open_id(ctx: &egui::Context, id: Id) -> bool {
    open_host(ctx) == Some(id)
}

/// The host of the open menu.
pub fn open_host(ctx: &egui::Context) -> Option<Id> {
    ctx.memory(|m| m.data.get_temp::<OpenState>(open_id()))
        .map(|s| s.host)
}

fn show_open<T: Clone>(
    resp: &Response, t: &Theme, open: bool, above: bool, background: Color32,
    build: impl FnOnce(&mut Entries<T>), keep_open: impl FnOnce(&T) -> bool,
) -> Option<T> {
    let ctx = &resp.ctx;
    if !open && !is_open(resp) {
        return None;
    }

    let mut menu = Entries::new();
    build(&mut menu);
    menu.normalize_separators();
    if menu.is_empty() {
        return None;
    }

    if open {
        let press = ctx
            .pointer_interact_pos()
            .or_else(|| ctx.input(|i| i.pointer.hover_pos()))
            .unwrap_or(resp.rect.left_bottom());
        // Not under the cursor tip — pad/chrome first, then rows.
        let pos = press + open_nudge();
        ctx.memory_mut(|m| {
            m.data.insert_temp(
                open_id(),
                OpenState { host: resp.id, pos, submenu: None, sub_rect: None, aim_anchor: None },
            );
        });
    }

    let state = ctx.memory(|m| m.data.get_temp::<OpenState>(open_id()))?;
    if state.host != resp.id {
        return None;
    }

    let just_opened = open;
    let mut chosen: Option<T> = None;
    let with_icons = menu.any_icon();
    let pointer = ctx
        .input(|i| i.pointer.interact_pos())
        .or_else(|| ctx.input(|i| i.pointer.hover_pos()));

    let content_height: f32 = menu
        .rows
        .iter()
        .map(|row| match row {
            Row::Header(_) => header_height(),
            Row::Item { .. } => control_height(),
            Row::Sep => 2.0 * Space::Xxs.pts() + STROKE_HAIRLINE,
        })
        .sum();
    let mut bounds = ctx.content_rect();
    if above {
        bounds.max.y = resp.rect.top() - Space::Xs.pts();
    }
    let max_height = (bounds.height() - 2.0 * f32::from(menu_pad())).max(1.0);
    let scrollable = content_height > max_height;

    let root_area = Area::new(area_id())
        .order(Order::Foreground)
        .fixed_pos(if above { pos2(resp.rect.left(), bounds.bottom()) } else { state.pos })
        .pivot(if above { egui::Align2::LEFT_BOTTOM } else { egui::Align2::LEFT_TOP })
        .constrain_to(bounds)
        .default_size(vec2(0.0, 0.0))
        .sense(Sense::hover())
        .show(ctx, |ui| {
            menu_frame(t).fill(background).show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let content_w = measure_panel_width(ui, &menu.rows, with_icons);
                    let content_w = if above {
                        content_w
                            .max(185.0)
                            .min((bounds.width() - 2.0 * f32::from(menu_pad())).max(1.0))
                    } else {
                        content_w
                    };
                    ui.set_min_width(content_w);
                    ui.set_max_width(content_w);

                    let mut paint = |ui: &mut Ui| {
                        let painted = paint_rows(
                            ui,
                            t,
                            background,
                            &menu.rows,
                            Id::unique(("lb_ctx_root", state.host)),
                            content_w,
                            with_icons,
                            None,
                        );

                        for (row, pr) in menu.rows.iter().zip(painted.iter()) {
                            // Ignore the open frame’s click (pointer still down / same event).
                            if pr.clicked && !just_opened {
                                if let Row::Item { value, .. } = row {
                                    chosen = Some(value.clone());
                                }
                            }
                        }
                    };
                    if scrollable {
                        egui::ScrollArea::vertical()
                            .id_salt(state.host)
                            .max_height(max_height)
                            .show(ui, paint);
                    } else {
                        paint(ui);
                    }
                });
            });
        });
    let root_panel_rect = root_area.response.rect;

    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let click_outside = !just_opened
        && ctx.input(|i| i.pointer.any_click())
        && pointer.is_some_and(|p| !root_panel_rect.contains(p));
    let scrolled = !just_opened
        && !(scrollable && pointer.is_some_and(|p| root_panel_rect.contains(p)))
        && ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::MouseWheel { delta, .. } if *delta != Vec2::ZERO))
        });

    let selected_action = chosen.as_ref().is_some_and(|choice| !keep_open(choice));
    if selected_action || escape || click_outside || scrolled {
        ctx.memory_mut(|m| {
            m.data.remove::<OpenState>(open_id());
        });
    } else {
        ctx.memory_mut(|m| {
            m.data.insert_temp(open_id(), state);
        });
    }

    chosen
}

fn measure_panel_width<T>(ui: &Ui, rows: &[Row<T>], with_icons: bool) -> f32 {
    let mut content_w = MIN_W;
    let lead = pad_leading();
    let trail = pad_trailing();
    let gap = icon_text_gap();
    let slot = icon_slot();
    for row in rows {
        let (icon, label, detail, has_info, has_caret) = match row {
            Row::Header(label) => {
                let g = ui.painter().layout_no_wrap(
                    label.clone(),
                    FontId::proportional(TypeRole::Body.size() - 2.0),
                    Color32::PLACEHOLDER,
                );
                content_w = content_w.max(lead + g.size().x + trail);
                continue;
            }
            Row::Item { icon, label, detail, info, submenu, .. } => {
                (*icon, label.as_str(), detail.as_deref(), info.is_some(), *submenu)
            }
            Row::Sep => continue,
        };
        let g = ui.painter().layout_no_wrap(
            label.to_owned(),
            TypeRole::Body.font_id(),
            Color32::PLACEHOLDER,
        );
        let detail_w = detail.map_or(0.0, |text| {
            let dg = ui.painter().layout_no_wrap(
                text.to_owned(),
                TypeRole::Body.font_id(),
                Color32::PLACEHOLDER,
            );
            Space::Md.pts() + dg.size().x
        });
        let trailing_w = if has_info || has_caret { gap + slot } else { 0.0 };
        let w = if with_icons || icon.is_some() {
            lead + slot + gap + g.size().x + detail_w + trailing_w + trail
        } else {
            lead + g.size().x + detail_w + trailing_w + trail
        };
        content_w = content_w.max(w);
    }
    content_w.clamp(MIN_W, MAX_W)
}

struct PaintRowOut {
    clicked: bool,
    hovered: bool,
    rect: Rect,
}

#[allow(clippy::too_many_arguments)]
fn paint_rows<T>(
    ui: &mut Ui, t: &Theme, background: Color32, rows: &[Row<T>], id_salt: Id, content_w: f32,
    with_icons: bool, active_idx: Option<usize>,
) -> Vec<PaintRowOut> {
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        match row {
            Row::Header(label) => {
                let (rect, _) =
                    ui.allocate_at_least(vec2(content_w, header_height()), Sense::hover());
                let g = ui.painter().layout_no_wrap(
                    label.clone(),
                    FontId::proportional(TypeRole::Body.size() - 2.0),
                    t.neutral_fg_secondary(),
                );
                let x = rect.left() + pad_leading();
                let y = rect.bottom() - g.size().y - Space::Xxs.pts();
                ui.painter().galley(pos2(x, y), g, t.neutral_fg_secondary());
                out.push(PaintRowOut { clicked: false, hovered: false, rect });
            }
            Row::Sep => {
                let inset = Space::Xs.pts();
                ui.add(Spacer::new(Space::Xxs));
                let (rect, _) =
                    ui.allocate_at_least(vec2(content_w, STROKE_HAIRLINE), Sense::hover());
                ui.painter().hline(
                    (rect.left() + inset)..=(rect.right() - inset),
                    rect.center().y,
                    Stroke::new(STROKE_HAIRLINE, t.neutral_bg_tertiary()),
                );
                ui.add(Spacer::new(Space::Xxs));
                out.push(PaintRowOut { clicked: false, hovered: false, rect });
            }
            Row::Item { icon, label, detail, info, submenu, danger, selected, .. } => {
                out.push(paint_one_row(
                    ui,
                    t,
                    background,
                    id_salt.with(i),
                    content_w,
                    with_icons,
                    *icon,
                    label,
                    detail.as_deref(),
                    info.as_deref(),
                    *submenu,
                    *danger,
                    *selected,
                    active_idx == Some(i),
                ));
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn paint_one_row(
    ui: &mut Ui, t: &Theme, background: Color32, row_id: Id, content_w: f32, with_icons: bool,
    icon: Option<RowIcon>, label: &str, detail: Option<&str>, info: Option<&str>, submenu: bool,
    danger: bool, selected: bool, submenu_open: bool,
) -> PaintRowOut {
    let (rect, _) = ui.allocate_at_least(vec2(content_w, control_height()), Sense::hover());
    let resp = ui.interact(rect, row_id, Sense::click());

    let pointer_over = ui
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|p| rect.contains(p));
    let hovered = pointer_over || resp.is_pointer_button_down_on() || resp.clicked();
    let active = submenu_open || hovered;
    let hover_t = ui.ctx().animate_bool(row_id.with("hov"), active);

    if selected {
        let base_fill = t.wash_toward_neutral_fg(background, 0.09);
        let fill = if hover_t > 0.0 {
            base_fill.lerp_to_gamma(t.wash_toward_neutral_fg(background, 0.14), hover_t)
        } else {
            base_fill
        };
        ui.painter().rect_filled(rect, Radius::Sm.corner(), fill);
    } else if hover_t > 0.0 {
        let target = if danger {
            background.lerp_to_gamma(t.danger(), FG_HOVER)
        } else {
            t.wash_toward_neutral_fg(background, FG_HOVER)
        };
        let fill = background.lerp_to_gamma(target, hover_t);
        let wash = rect.shrink(crate::style::chrome::row_wash_inset());
        ui.painter().rect_filled(wash, Radius::Sm.corner(), fill);
    }

    let ink = if danger { t.danger() } else { t.neutral_fg() };
    let cy = rect.center().y;
    let lead = pad_leading();
    let slot = icon_slot();
    let gap = icon_text_gap();
    let icon_font = FontId::new(icon_size(), FontFamily::Name(Arc::from("phosphor")));

    let text_x = if with_icons {
        match icon {
            Some(RowIcon::Glyph(glyph)) => {
                let ig = ui
                    .painter()
                    .layout_no_wrap(glyph.into(), icon_font, Color32::PLACEHOLDER);
                let ix = rect.left() + lead + (slot - ig.size().x).max(0.0) * 0.5;
                ui.painter()
                    .galley(pos2(ix, cy - ig.size().y / 2.0), ig, ink);
            }
            Some(RowIcon::Image { texture, size, tint }) => {
                let center = pos2(rect.left() + lead + slot * 0.5, cy);
                let img_rect = Rect::from_center_size(center, size);
                ui.painter().image(
                    texture,
                    img_rect,
                    Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    tint,
                );
            }
            None => {}
        }
        rect.left() + lead + slot + gap
    } else {
        rect.left() + lead
    };

    let g = ui.painter().layout_no_wrap(
        label.to_owned(),
        TypeRole::Body.font_id(),
        Color32::PLACEHOLDER,
    );
    ui.painter()
        .galley(pos2(text_x, cy - g.size().y / 2.0), g, ink);

    let mut right = rect.right() - pad_trailing();
    if submenu {
        let caret_ink = if submenu_open { t.neutral_fg() } else { t.neutral_fg_secondary() };
        let cg = ui.painter().layout_no_wrap(
            crate::style::phosphor::CARET_RIGHT.into(),
            FontId::new(icon_size() - 2.0, FontFamily::Name(Arc::from("phosphor"))),
            caret_ink,
        );
        let cx = right - cg.size().x;
        ui.painter()
            .galley(pos2(cx, cy - cg.size().y / 2.0), cg, caret_ink);
        right = cx - gap;
    }

    if let Some(detail) = detail {
        let dg = ui.painter().layout_no_wrap(
            detail.to_owned(),
            TypeRole::Body.font_id(),
            t.neutral_fg_secondary(),
        );
        let dx = right - dg.size().x;
        ui.painter()
            .galley(pos2(dx, cy - dg.size().y / 2.0), dg, t.neutral_fg_secondary());
    }

    if let Some(info_text) = info {
        let info_rect = Rect::from_center_size(
            pos2(rect.right() - pad_trailing() - slot * 0.5, cy),
            vec2(slot + 4.0, slot + 4.0),
        );
        let info_resp = ui.interact(info_rect, row_id.with("info"), Sense::hover());
        let info_ink = if info_resp.hovered() { t.neutral_fg() } else { t.neutral_fg_secondary() };
        let ig = ui.painter().layout_no_wrap(
            crate::style::phosphor::INFO.into(),
            FontId::new(icon_size(), FontFamily::Name(Arc::from("phosphor"))),
            info_ink,
        );
        ui.painter()
            .galley(info_rect.center() - ig.size() / 2.0, ig, info_ink);
        crate::style::tip_text(ui.ctx(), &info_resp, info_text);
    }

    PaintRowOut { clicked: resp.clicked(), hovered: pointer_over, rect }
}

fn menu_frame(t: &Theme) -> Frame {
    let pad = menu_pad();
    let shadow_alpha = if t.light() { 14 } else { 48 };
    let shadow = egui::Shadow {
        offset: [0, 4],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    let inner_stroke = Stroke::new(
        STROKE_HAIRLINE,
        if t.light() { Color32::from_white_alpha(120) } else { Color32::from_white_alpha(18) },
    );
    crate::style::chrome::canvas_overlay_frame(t, Space::Xxs)
        .inner_margin(Margin::symmetric(pad, pad))
        .shadow(shadow)
        .stroke(inner_stroke)
}
