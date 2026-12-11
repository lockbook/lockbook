//! `⌘K` contextual scope-stack command palette (`design_lab::kit` overlay).
//!
//! Snapshots the active [`CommandScopeStack`] when opened so focus moving to
//! the palette's filter input never loses the underlying target (highlighted
//! search result, selected folder items, active document, etc.).

use egui::{
    Area, Color32, Context, CornerRadius, Id, Key, Margin, Order, Rect, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};

use crate::components::ds::{
    DesktopDs,
    kit::button::SurfaceGround,
    kit::input::{InputSize, TextInput},
    kit::scroll::{Edge, Extent, ScrollView},
    kit::text::{Ink, TextRole, Weight, paint_on_baseline, paint_role, prepare_custom},
};
use crate::components::phosphor;
use crate::shell::action::Action;
use crate::shell::commands::{CommandId, CommandScopeStack, Keymap, RankedCommand};

const PALETTE_W: f32 = 468.0;
const ANCHORED_W: f32 = 284.0;
const PALETTE_MAX_LIST_H: f32 = 300.0;
const ANCHORED_MAX_LIST_H: f32 = 340.0;
const ROW_H: f32 = 30.0;

#[derive(Default)]
pub struct CommandPaletteState {
    pub open: bool,
    /// When `Some(trigger_rect)`, renders as a unified searchable Actions popover
    /// anchored directly below `•••` with no dark backdrop scrim. When `None`,
    /// renders as the centered `⌘K` modal palette.
    pub anchor: Option<Rect>,
    pub query: String,
    pub selected_idx: usize,
    pub snapshot: CommandScopeStack,
    opened_at: f64,
    opened_pass: u64,
    need_focus: bool,
}

impl CommandPaletteState {
    pub fn is_modal(&self) -> bool {
        self.open && self.anchor.is_none()
    }

    pub fn open_with(&mut self, ctx: &Context, scopes: CommandScopeStack) {
        self.open = true;
        self.anchor = None;
        self.query.clear();
        self.selected_idx = 0;
        self.snapshot = scopes;
        self.opened_at = ctx.input(|i| i.time);
        self.opened_pass = ctx.cumulative_pass_nr();
        self.need_focus = true;
        ctx.request_repaint();
    }

    pub fn open_anchored(&mut self, ctx: &Context, trigger: Rect, scopes: CommandScopeStack) {
        self.open = true;
        self.anchor = Some(trigger);
        self.query.clear();
        self.selected_idx = 0;
        self.snapshot = scopes;
        self.opened_at = ctx.input(|i| i.time);
        self.opened_pass = ctx.cumulative_pass_nr();
        self.need_focus = true;
        ctx.request_repaint();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.anchor = None;
        self.query.clear();
        self.selected_idx = 0;
        self.snapshot.clear();
        self.need_focus = false;
    }
}

/// Render the unified contextual Actions / `⌘K` palette when open. Returns `true` if open.
pub fn show(
    ctx: &Context, ds: &DesktopDs, state: &mut CommandPaletteState, keymap: &Keymap<'_>,
    queue: &mut Vec<Action>,
) -> bool {
    if !state.open {
        return false;
    }

    let anchored = state.anchor;
    let query_empty = state.query.trim().is_empty();

    // When opened from `•••` with an empty query, keep the list focused on the
    // active object's innermost scope (clean contextual menu). As soon as the
    // user types, search across the entire scope stack!
    let matches: Vec<RankedCommand> = if anchored.is_some() && query_empty {
        if let Some(first) = state.snapshot.scopes.first() {
            first
                .commands
                .iter()
                .map(|c| RankedCommand {
                    scope_title: first.title.clone(),
                    scope_tag: first.tag.clone(),
                    command: c.clone(),
                    score: 100,
                })
                .collect()
        } else {
            state.snapshot.ranked_matches("")
        }
    } else {
        state.snapshot.ranked_matches(&state.query)
    };

    if matches.is_empty() {
        state.selected_idx = 0;
    } else if state.selected_idx >= matches.len() {
        state.selected_idx = matches.len() - 1;
    }

    // Keyboard navigation while palette is open.
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        state.close();
        return false;
    }
    if !matches.is_empty() {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
            state.selected_idx = (state.selected_idx + 1) % matches.len();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
            state.selected_idx = (state.selected_idx + matches.len() - 1) % matches.len();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
            let action = matches[state.selected_idx].command.action.clone();
            state.close();
            queue.push(action);
            return false;
        }
    }

    let el = ds.el();
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let dur = ds.overlays.motion.duration_secs(el);
    let u = if dur <= 0.001 {
        1.0
    } else {
        (((now - state.opened_at) as f32) / dur).clamp(0.0, 1.0)
    };
    if u < 1.0 {
        ctx.request_repaint();
    }
    let (alpha, dy) = ds.overlays.motion.enter_sample(u, if anchored.is_some() { 5.0 } else { 8.0 });

    let screen = ctx.content_rect();
    let mut dismiss = false;
    let mut chosen: Option<Action> = None;

    // Centered `⌘K` modal gets a quiet backdrop scrim; anchored `•••` popover does not.
    if anchored.is_none() {
        let scrim_alpha = (f32::from(ds.overlays.scrim.alpha(ds.cs.mode)) * alpha).round() as u8;
        Area::new(Id::unique("shell_cmdk_scrim"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .fade_in(false)
            .show(ctx, |ui| {
                let resp = ui.allocate_rect(screen, Sense::click_and_drag());
                ui.painter()
                    .rect_filled(screen, 0.0, Color32::from_black_alpha(scrim_alpha));
                if resp.clicked() {
                    dismiss = true;
                }
            });
    }

    let (card_w, card_x, card_y, max_list_h) = if let Some(trigger) = anchored {
        let w = ANCHORED_W.min((screen.width() - 16.0).max(220.0));
        let x = (trigger.right() - w).clamp(screen.left() + 8.0, (screen.right() - w - 8.0).max(8.0));
        let y = (trigger.bottom() + 4.0 + dy).clamp(screen.top() + 8.0, (screen.bottom() - 160.0).max(8.0));
        (w, x, y, ANCHORED_MAX_LIST_H)
    } else {
        let w = PALETTE_W.min((screen.width() - 32.0).max(260.0));
        let x = screen.center().x - w * 0.5;
        let y = screen.top() + (screen.height() * 0.14).clamp(52.0, 112.0) + dy;
        (w, x, y, PALETTE_MAX_LIST_H)
    };
    let radius = if anchored.is_some() {
        crate::components::ds::kit::controls::overlay_radius(el)
    } else {
        el.corner.surface_radius()
    };
    let target_label = state
        .snapshot
        .scopes
        .first()
        .map(|s| s.title.clone())
        .unwrap_or_else(|| "Commands".to_string());
    let cmdk_hint = keymap
        .label(CommandId::NavCommandPalette)
        .unwrap_or_else(|| crate::components::ds::cmd_shortcut("K"));

    let mut card_rect_out = Rect::NOTHING;

    Area::new(Id::unique("shell_cmdk_card"))
        .order(Order::Foreground)
        .fixed_pos(pos2(card_x, card_y))
        .fade_in(false)
        .show(ctx, |ui| {
            if alpha < 0.999 {
                ui.multiply_opacity(alpha);
            }
            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let inner = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(Margin::same(0))
                .show(ui, |ui| {
                    ui.set_width(card_w);
                    ui.set_max_width(card_w);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    // Top input band (`F1`): full-bleed DS `TextInput` (`GlyphonTextEdit` centered
                    // baseline, leading search icon, clear ×, and trailing ⌘K keycap).
                    let input_id = Id::unique("shell_cmdk_input");
                    let prev_query = state.query.clone();
                    let req_focus = state.need_focus;
                    state.need_focus = false;

                    #[cfg(target_os = "macos")]
                    const DEFAULT_CMDK_CHORD: &[&str] = &["⌘", "K"];
                    #[cfg(not(target_os = "macos"))]
                    const DEFAULT_CMDK_CHORD: &[&str] = &["Ctrl", "K"];
                    let default_cmdk_str = crate::components::ds::cmd_shortcut("K");

                    if anchored.is_some() {
                        let mut inp = TextInput::new(&ds.cs, el, ds.input, &mut state.query)
                            .id(input_id)
                            .size(InputSize::Command)
                            .ground(SurfaceGround::Chrome)
                            .borderless(true)
                            .leading(phosphor::SEARCH)
                            .clearable(true)
                            .hint("Filter actions…")
                            .request_focus(req_focus);
                        if cmdk_hint == default_cmdk_str {
                            inp = inp.trailing_kbd(DEFAULT_CMDK_CHORD);
                        } else {
                            inp = inp.trailing_meta(&cmdk_hint);
                        }
                        let _ = inp.show(ui, card_w);
                    } else {
                        egui::Frame::new()
                            .inner_margin(Margin { left: 10, right: 0, top: 0, bottom: 0 })
                            .show(ui, |ui| {
                                // Fixed-height row so an unbounded `Area` never expands to full viewport height.
                                ui.allocate_ui_with_layout(
                                    vec2((card_w - 10.0).max(120.0), InputSize::Command.height()),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
                                        let pill_w = paint_scope_pill(ui, ds, &target_label);
                                        let edit_w = (card_w - 10.0 - pill_w - 2.0).max(100.0);
                                        let _ = TextInput::new(&ds.cs, el, ds.input, &mut state.query)
                                            .id(input_id)
                                            .size(InputSize::Command)
                                            .ground(SurfaceGround::Chrome)
                                            .borderless(true)
                                            .clearable(true)
                                            .hint("Type an action…")
                                            .request_focus(req_focus)
                                            .show(ui, edit_w);
                                    },
                                );
                            });
                    }
                    if state.query != prev_query {
                        state.selected_idx = 0;
                    }

                    // Hairline divider below search input.
                    let (sep_r, _) = ui.allocate_exact_size(vec2(card_w, 1.0), Sense::hover());
                    ui.painter().hline(
                        sep_r.left()..=sep_r.right(),
                        sep_r.top() + 0.5,
                        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
                    );

                    // Scrollable ranked action list (`kit::scroll::ScrollView`).
                    egui::Frame::new()
                        .inner_margin(Margin::symmetric(6, 6))
                        .show(ui, |ui| {
                            let list_w = (card_w - 12.0).max(120.0);
                            ui.set_width(list_w);
                            if matches.is_empty() {
                                let (er, _) =
                                    ui.allocate_exact_size(vec2(list_w, 48.0), Sense::hover());
                                ui.scope_builder(
                                    egui::UiBuilder::new().max_rect(er).layout(
                                        egui::Layout::centered_and_justified(
                                            egui::Direction::TopDown,
                                        ),
                                    ),
                                    |ui| {
                                        paint_role(
                                            ui,
                                            &ds.cs,
                                            TextRole::Ui,
                                            Ink::Secondary,
                                            None,
                                            "No matching actions",
                                            list_w - 16.0,
                                            1,
                                        );
                                    },
                                );
                            } else {
                                let card_fill = el.surface.card_fill(&ds.cs);
                                ScrollView::vertical(&ds.cs, el, Id::unique("shell_cmdk_scroll"))
                                    .extent(Extent::UpTo(max_list_h))
                                    .cross(list_w)
                                    .ground(card_fill)
                                    .edges(Edge::ChromeRuled, Edge::Open)
                                    .row(ROW_H)
                                    .tail(false)
                                    .keyboard_nav(false)
                                    .show(ui, |ui, _| {
                                        ui.set_width(list_w);
                                        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                                        let show_groups = anchored.is_none() && query_empty;
                                        let show_seps = anchored.is_some() && query_empty;
                                        let mut last_scope: Option<&str> = None;
                                        for (idx, item) in matches.iter().enumerate() {
                                            if show_groups
                                                && last_scope != Some(item.scope_title.as_str())
                                            {
                                                paint_group_header(ui, ds, list_w, &item.scope_title);
                                                last_scope = Some(item.scope_title.as_str());
                                            }
                                            if show_seps && idx > 0 && item.command.separator_before {
                                                let (sr, _) = ui.allocate_exact_size(
                                                    vec2(list_w, 7.0),
                                                    Sense::hover(),
                                                );
                                                ui.painter().hline(
                                                    (sr.left() + 8.0)..=(sr.right() - 8.0),
                                                    sr.center().y,
                                                    Stroke::new(1.0, ds.cs.neutral.border_subtle()),
                                                );
                                            }
                                            let selected = idx == state.selected_idx;
                                            let clicked = paint_command_row(
                                                ui,
                                                ds,
                                                list_w,
                                                item,
                                                selected,
                                                !query_empty,
                                                keymap,
                                            );
                                            if clicked {
                                                chosen = Some(item.command.action.clone());
                                            }
                                        }
                                    });
                            }
                        });

                    // Footer legend (full legend in centered modal; ultra-quiet in anchored popover).
                    if anchored.is_none() {
                        let (fsep, _) = ui.allocate_exact_size(vec2(card_w, 1.0), Sense::hover());
                        ui.painter().hline(
                            fsep.left()..=fsep.right(),
                            fsep.top() + 0.5,
                            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
                        );
                        let (foot_r, _) =
                            ui.allocate_exact_size(vec2(card_w, 26.0), Sense::hover());
                        let footer_txt = format!(
                            "↑↓ Navigate  ·  ⏎ Run  ·  Esc Close     {} action{}",
                            matches.len(),
                            if matches.len() == 1 { "" } else { "s" }
                        );
                        let (sh, m) = prepare_custom(
                            ui.ctx(),
                            &footer_txt,
                            TextRole::Kicker.size(),
                            TextRole::Kicker.line_height(),
                            Weight::Regular,
                            ds.cs.muted_text,
                            (card_w - 24.0).max(60.0),
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(
                            ui.painter(),
                            sh,
                            m,
                            foot_r.left() + 12.0,
                            foot_r.center().y + m.ascender_h * 0.5,
                        );
                    }
                });

            let card_rect = inner.response.rect;
            card_rect_out = card_rect;
            // Block click-through on card padding/headers.
            ui.allocate_rect(card_rect, Sense::click_and_drag());
            let corners = CornerRadius::same(radius.round() as u8);
            let card_fill = el.surface.card_fill(&ds.cs);
            let card_stroke = el.overlay_stroke(&ds.cs);
            let mut shapes = vec![
                el.surface.overlay_shadow_shape(card_rect, radius, &ds.cs),
                egui::Shape::rect_filled(card_rect, corners, card_fill),
            ];
            if card_stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(
                    card_rect,
                    corners,
                    card_stroke,
                    StrokeKind::Inside,
                ));
            }
            ui.painter().set(bg_idx, egui::Shape::Vec(shapes));
        });

    // Anchored popover absorbs scroll and dismisses on outside click (exempting `•••` trigger).
    if let Some(trigger) = anchored {
        if let Some(ptr) = ctx.pointer_hover_pos() {
            if card_rect_out.contains(ptr) {
                ctx.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
            }
        }
        if pass > state.opened_pass && ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(pos) = ctx.pointer_interact_pos() {
                if !card_rect_out.contains(pos) && !trigger.contains(pos) {
                    dismiss = true;
                }
            }
        }
    }

    if let Some(action) = chosen {
        state.close();
        queue.push(action);
        return false;
    }
    if dismiss {
        state.close();
        return false;
    }
    true
}

fn paint_scope_pill(ui: &mut Ui, ds: &DesktopDs, label: &str) -> f32 {
    let max_w = 172.0;
    let (sh, m) = prepare_custom(
        ui.ctx(),
        label,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.accent().text_low(),
        max_w,
        1,
        false,
        false,
    );
    let w = (m.box_rect.width() + 12.0).clamp(32.0, max_w + 12.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    ui.painter()
        .rect_filled(r, CornerRadius::same(5), ds.cs.accent().ui_bg());
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        r.left() + 6.0,
        r.center().y + m.ascender_h * 0.5,
    );
    w
}

fn paint_group_header(ui: &mut Ui, ds: &DesktopDs, width: f32, title: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    let upper = title.to_ascii_uppercase();
    let (sh, m) = prepare_custom(
        ui.ctx(),
        &upper,
        TextRole::Kicker.size(),
        TextRole::Kicker.line_height(),
        Weight::Strong,
        ds.cs.muted_text,
        (width - 16.0).max(40.0),
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        sh,
        m,
        r.left() + 8.0,
        r.center().y + m.ascender_h * 0.5,
    );
}

fn paint_command_row(
    ui: &mut Ui, ds: &DesktopDs, width: f32, item: &RankedCommand, selected: bool,
    show_scope_tag: bool, keymap: &Keymap<'_>,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let radius = ds.el().corner.control_radius(ROW_H);
    let fill = if selected {
        if item.command.destructive {
            ds.cs.danger().ui_bg()
        } else {
            ds.cs.accent().ui_bg()
        }
    } else if resp.hovered() {
        ds.cs.neutral.ui_bg()
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius.round() as u8), fill);
    }

    let ink = if item.command.destructive {
        ds.cs.danger().text_low()
    } else {
        ds.cs.neutral.text_high()
    };

    let mut x = rect.left() + 10.0;
    if let Some(glyph) = item.command.icon {
        let icon_ink = if item.command.destructive {
            ds.cs.danger().text_low()
        } else if selected {
            ds.cs.accent().text_low()
        } else {
            ds.cs.neutral.text_low()
        };
        crate::components::ds::kit::elements::paint_icon_centered(
            ui.painter(),
            pos2(x + 7.0, rect.center().y),
            glyph,
            14.0,
            ds.el().icon_style,
            icon_ink,
        );
        x += 22.0;
    }

    // Reserve right edge for shortcut badge (measure the actual formatted chord so
    // Linux `Ctrl+Shift+T` labels never truncate).
    let mut right_x = rect.right() - 10.0;
    if let Some(kbd) = keymap.label(item.command.id) {
        let (ksh, km) = prepare_custom(
            ui.ctx(),
            &kbd,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            ds.cs.neutral.text_low(),
            140.0,
            1,
            true,
            false,
        );
        let kbd_w = (km.box_rect.width() + 10.0).ceil().max(22.0);
        let kbd_rect = Rect::from_min_size(
            pos2(right_x - kbd_w, rect.center().y - 9.0),
            vec2(kbd_w, 18.0),
        );
        ui.painter().rect_filled(
            kbd_rect,
            CornerRadius::same(4),
            ds.cs.neutral.subtle_bg(),
        );
        ui.painter().rect_stroke(
            kbd_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, ds.cs.neutral.border_subtle()),
            StrokeKind::Inside,
        );
        paint_on_baseline(
            ui.painter(),
            ksh,
            km,
            kbd_rect.center().x - km.box_rect.width() * 0.5,
            kbd_rect.center().y + km.ascender_h * 0.5,
        );
        right_x = kbd_rect.left() - 8.0;
    }

    if show_scope_tag && !item.scope_tag.is_empty() {
        let (tsh, tm) = prepare_custom(
            ui.ctx(),
            &item.scope_tag,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            ds.cs.muted_text,
            96.0,
            1,
            false,
            false,
        );
        let tw = (tm.box_rect.width() + 10.0).min(106.0);
        if right_x - tw > x + 60.0 {
            let tr = Rect::from_min_size(
                pos2(right_x - tw, rect.center().y - 8.5),
                vec2(tw, 17.0),
            );
            ui.painter()
                .rect_filled(tr, CornerRadius::same(4), ds.cs.neutral.subtle_bg());
            paint_on_baseline(
                ui.painter(),
                tsh,
                tm,
                tr.left() + 5.0,
                tr.center().y + tm.ascender_h * 0.5,
            );
            right_x = tr.left() - 8.0;
        }
    }

    let lbl_w = (right_x - x).max(20.0);
    let (lsh, lm) = prepare_custom(
        ui.ctx(),
        &item.command.label,
        12.5,
        16.0,
        if selected { Weight::Strong } else { Weight::Regular },
        ink,
        lbl_w,
        1,
        false,
        false,
    );
    paint_on_baseline(
        ui.painter(),
        lsh,
        lm,
        x,
        rect.center().y + lm.ascender_h * 0.5,
    );

    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::commands::{Command, CommandId, CommandScope};

    #[test]
    fn palette_snapshots_scopes_and_resets_on_close() {
        let ctx = Context::default();
        let mut st = CommandPaletteState::default();
        let mut scopes = CommandScopeStack::default();
        scopes.push_inner(CommandScope {
            title: "Note: Test.md".into(),
            tag: "Test.md".into(),
            commands: vec![Command::new(
                CommandId::AppSaveAll,
                "Save All",
                Some(crate::components::phosphor::FLOPPY_DISK),
                true,
                "save",
                Action::SaveAll,
            )],
        });
        st.open_with(&ctx, scopes.clone());
        assert!(st.open);
        assert!(st.is_modal());
        assert!(st.anchor.is_none());
        assert_eq!(st.snapshot.scopes.len(), 1);

        let trigger = Rect::from_min_size(pos2(400.0, 40.0), vec2(28.0, 28.0));
        st.open_anchored(&ctx, trigger, scopes);
        assert!(st.open);
        assert!(!st.is_modal());
        assert_eq!(st.anchor, Some(trigger));

        st.close();
        assert!(!st.open);
        assert!(!st.is_modal());
        assert!(st.anchor.is_none());
        assert!(st.snapshot.scopes.is_empty());
    }
}
