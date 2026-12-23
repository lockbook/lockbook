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
const ANCHORED_W: f32 = 296.0;
const PALETTE_MAX_LIST_H: f32 = 300.0;
const ANCHORED_MAX_LIST_H: f32 = 340.0;
const ROW_H: f32 = 32.0;
const ROW_GAP: f32 = 2.0;
const GROUP_HEADER_H: f32 = 24.0;
const SEP_H: f32 = 7.0;

#[derive(Default)]
pub struct CommandPaletteState {
    pub open: bool,
    /// When `Some(trigger_rect)`, renders as a unified searchable Actions popover
    /// anchored directly below `•••` with no dark backdrop scrim. When `None`,
    /// renders as the centered `⌘K` modal palette.
    pub anchor: Option<Rect>,
    /// Effective folder/file color of the active Object Bar target so the
    /// anchored Actions popover (`•••`) matches its trigger's accent (`N16`).
    pub anchored_color: Option<lb::model::meta::FileColor>,
    pub query: String,
    pub selected_idx: usize,
    pub snapshot: CommandScopeStack,
    opened_at: f64,
    opened_pass: u64,
    need_focus: bool,
    reset_scroll: bool,
    #[cfg(test)]
    last_scroll_offset: f32,
    #[cfg(test)]
    last_scroll_limit: f32,
    #[cfg(test)]
    last_scroll_view: Option<Rect>,
    #[cfg(test)]
    last_card_rect: Option<Rect>,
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
        self.reset_scroll = true;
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
        self.reset_scroll = true;
        ctx.request_repaint();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.anchor = None;
        self.query.clear();
        self.selected_idx = 0;
        self.snapshot.clear();
        self.need_focus = false;
        self.reset_scroll = false;
    }
}

struct ListGeometry {
    /// Content-space `(top, bottom)` of each command row in `matches`.
    row_ranges: Vec<(f32, f32)>,
    /// Total content height matching the vertical layout inside `ScrollView`.
    total_height: f32,
}

fn measure_list_geometry(
    matches: &[RankedCommand], show_groups: bool, show_seps: bool,
) -> ListGeometry {
    let mut y = 0.0_f32;
    let mut has_prev = false;
    let mut last_scope: Option<&str> = None;
    let mut row_ranges = Vec::with_capacity(matches.len());

    for (idx, item) in matches.iter().enumerate() {
        if show_groups && last_scope != Some(item.scope_title.as_str()) {
            if has_prev {
                y += ROW_GAP;
            }
            y += GROUP_HEADER_H;
            has_prev = true;
            last_scope = Some(item.scope_title.as_str());
        }
        if show_seps && idx > 0 && item.command.separator_before {
            if has_prev {
                y += ROW_GAP;
            }
            y += SEP_H;
            has_prev = true;
        }
        if has_prev {
            y += ROW_GAP;
        }
        let top = y;
        let bottom = top + ROW_H;
        row_ranges.push((top, bottom));
        y = bottom;
        has_prev = true;
    }

    ListGeometry { row_ranges, total_height: y }
}

fn resolve_effective_ds(ds: &DesktopDs, state: &CommandPaletteState) -> DesktopDs {
    if state.anchor.is_some() {
        ds.with_file_color(state.anchored_color)
    } else {
        *ds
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
    let effective_ds = resolve_effective_ds(ds, state);
    let ds = &effective_ds;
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

    let max_list_h = if anchored.is_some() { ANCHORED_MAX_LIST_H } else { PALETTE_MAX_LIST_H };

    // Keyboard navigation while palette is open (resolved before input & scroll
    // layout so the selected row's reveal offset settles in the same frame).
    // Check `Shift+Tab` BEFORE plain `Tab` because egui's `consume_key(NONE, Tab)`
    // matches logically even when `Shift` is held.
    let mut reveal_selected = false;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        state.close();
        return false;
    }
    let shift_tab = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Tab));
    let plain_tab = !shift_tab && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
    if !matches.is_empty() {
        let page_step = (max_list_h / (ROW_H + ROW_GAP)).floor().max(1.0) as usize;
        if plain_tab || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
            state.selected_idx = (state.selected_idx + 1) % matches.len();
            reveal_selected = true;
        }
        if shift_tab || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
            state.selected_idx = (state.selected_idx + matches.len() - 1) % matches.len();
            reveal_selected = true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::PageDown)) {
            state.selected_idx = (state.selected_idx + page_step).min(matches.len() - 1);
            reveal_selected = true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::PageUp)) {
            state.selected_idx = state.selected_idx.saturating_sub(page_step);
            reveal_selected = true;
        }
        if query_empty {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Home)) {
                state.selected_idx = 0;
                reveal_selected = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::End)) {
                state.selected_idx = matches.len() - 1;
                reveal_selected = true;
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
            let action = matches[state.selected_idx].command.action.clone();
            state.close();
            queue.push(action);
            return false;
        }
    }

    let show_groups = anchored.is_none() && query_empty;
    let show_seps = anchored.is_some() && query_empty;
    let geometry = measure_list_geometry(&matches, show_groups, show_seps);
    let reveal_range = if reveal_selected {
        geometry
            .row_ranges
            .get(state.selected_idx)
            .copied()
            .map(|(lo, hi)| if state.selected_idx == 0 { (0.0, hi) } else { (lo, hi) })
    } else {
        None
    };

    let el = ds.el();
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let pointer_moved = ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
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

    let card_id = Id::unique("shell_cmdk_card");
    let card_layer = egui::LayerId::new(Order::Foreground, card_id);

    // Centered `⌘K` modal gets a quiet backdrop scrim on `Order::Middle` so it
    // can never jump above `shell_cmdk_card` (`Order::Foreground`) after a scrim
    // click or across `•••` / `⌘K` open sequences.
    if anchored.is_none() {
        let scrim_alpha = (f32::from(ds.overlays.scrim.alpha(ds.cs.mode)) * alpha).round() as u8;
        Area::new(Id::unique("shell_cmdk_scrim"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .default_size(screen.size())
            .fade_in(false)
            .sense(Sense::click_and_drag())
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(scrim_alpha));
                if pass > state.opened_pass && resp.clicked() {
                    let on_card = ctx
                        .pointer_interact_pos()
                        .is_some_and(|pos| ctx.layer_id_at(pos) == Some(card_layer));
                    if !on_card {
                        dismiss = true;
                    }
                }
            });
    }

    let (card_w, card_x, card_y) = if let Some(trigger) = anchored {
        let w = ANCHORED_W.min((screen.width() - 16.0).max(220.0));
        let x = (trigger.right() - w).clamp(screen.left() + 8.0, (screen.right() - w - 8.0).max(8.0));
        let y = (trigger.bottom() + 4.0 + dy).clamp(screen.top() + 8.0, (screen.bottom() - 160.0).max(8.0));
        (w, x, y)
    } else {
        let w = PALETTE_W.min((screen.width() - 32.0).max(260.0));
        let x = screen.center().x - w * 0.5;
        let y = screen.top() + (screen.height() * 0.14).clamp(52.0, 112.0) + dy;
        (w, x, y)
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
    if pass <= state.opened_pass + 1 {
        ctx.move_to_top(card_layer);
    }

    Area::new(card_id)
        .order(Order::Foreground)
        .fixed_pos(pos2(card_x, card_y))
        .fade_in(false)
        .sense(Sense::click_and_drag())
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
                    // Wait until the opening click has finished before claiming focus so egui
                    // does not drop focus on the same pass as the mouse click on `•••`.
                    let req_focus = state.need_focus
                        && !ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_click());
                    if req_focus {
                        state.need_focus = false;
                    } else if state.need_focus {
                        ctx.request_repaint();
                    }

                    #[cfg(target_os = "macos")]
                    const DEFAULT_CMDK_CHORD: &[&str] = &["⌘", "K"];
                    #[cfg(not(target_os = "macos"))]
                    const DEFAULT_CMDK_CHORD: &[&str] = &["Ctrl", "K"];
                    let default_cmdk_str = crate::components::ds::cmd_shortcut("K");

                    let inp_edit_id = if anchored.is_some() {
                        let mut inp = TextInput::new(&ds.cs, el, ds.input, &mut state.query)
                            .id(input_id)
                            .size(InputSize::Command)
                            .ground(SurfaceGround::Chrome)
                            .borderless(true)
                            .leading(phosphor::SEARCH)
                            .clearable(true)
                            .claim_tab_when_nonempty(false)
                            .hint("Filter actions…")
                            .request_focus(req_focus);
                        if cmdk_hint == default_cmdk_str {
                            inp = inp.trailing_kbd(DEFAULT_CMDK_CHORD);
                        } else {
                            inp = inp.trailing_meta(&cmdk_hint);
                        }
                        inp.show(ui, card_w).edit_id
                    } else {
                        let mut out_edit_id = input_id.with("edit");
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
                                        let resp =
                                            TextInput::new(&ds.cs, el, ds.input, &mut state.query)
                                                .id(input_id)
                                                .size(InputSize::Command)
                                                .ground(SurfaceGround::Chrome)
                                                .borderless(true)
                                                .clearable(true)
                                                .claim_tab_when_nonempty(false)
                                                .hint("Type an action…")
                                                .request_focus(req_focus)
                                                .show(ui, edit_w);
                                        out_edit_id = resp.edit_id;
                                    },
                                );
                            });
                        out_edit_id
                    };
                    if ui.memory(|m| m.has_focus(inp_edit_id)) {
                        ui.memory_mut(|m| {
                            m.set_focus_lock_filter(
                                inp_edit_id,
                                egui::EventFilter {
                                    tab: true,
                                    horizontal_arrows: true,
                                    vertical_arrows: true,
                                    escape: true,
                                },
                            );
                        });
                    }
                    if state.query != prev_query {
                        state.selected_idx = 0;
                        state.reset_scroll = true;
                        ctx.request_repaint();
                    }

                    // Hairline divider below search input.
                    let (sep_r, _) = ui.allocate_exact_size(vec2(card_w, 1.0), Sense::hover());
                    ui.painter().hline(
                        sep_r.left()..=sep_r.right(),
                        sep_r.top() + 0.5,
                        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
                    );

                    // Scrollable ranked action list (`kit::scroll::ScrollView`).
                    let reset_scroll = std::mem::take(&mut state.reset_scroll);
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
                                let scroll_out =
                                    ScrollView::vertical(&ds.cs, el, Id::unique("shell_cmdk_scroll"))
                                        .extent(Extent::UpTo(max_list_h))
                                        .cross(list_w)
                                        .content_hint(geometry.total_height)
                                        .scroll_to(reset_scroll.then_some(0.0))
                                        .reveal(reveal_range)
                                        .ground(card_fill)
                                        .edges(Edge::ChromeRuled, Edge::Open)
                                        .row(ROW_H)
                                        .tail(false)
                                        .keyboard_nav(false)
                                        .show(ui, |ui, _| {
                                            ui.set_width(list_w);
                                            ui.spacing_mut().item_spacing = vec2(0.0, ROW_GAP);
                                            let mut last_scope: Option<&str> = None;
                                            for (idx, item) in matches.iter().enumerate() {
                                                if show_groups
                                                    && last_scope != Some(item.scope_title.as_str())
                                                {
                                                    paint_group_header(
                                                        ui,
                                                        ds,
                                                        list_w,
                                                        &item.scope_title,
                                                    );
                                                    last_scope = Some(item.scope_title.as_str());
                                                }
                                                if show_seps
                                                    && idx > 0
                                                    && item.command.separator_before
                                                {
                                                    let (sr, _) = ui.allocate_exact_size(
                                                        vec2(list_w, SEP_H),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter().hline(
                                                        (sr.left() + 8.0)..=(sr.right() - 8.0),
                                                        sr.center().y,
                                                        Stroke::new(
                                                            1.0,
                                                            ds.cs.neutral.border_subtle(),
                                                        ),
                                                    );
                                                }
                                                let selected = idx == state.selected_idx;
                                                let (clicked, hovered) = paint_command_row(
                                                    ui,
                                                    ds,
                                                    list_w,
                                                    item,
                                                    selected,
                                                    !query_empty,
                                                    &state.query,
                                                    keymap,
                                                );
                                                if hovered && pointer_moved {
                                                    state.selected_idx = idx;
                                                }
                                                if clicked {
                                                    chosen = Some(item.command.action.clone());
                                                }
                                            }
                                        });
                                #[cfg(test)]
                                {
                                    state.last_scroll_offset = scroll_out.offset;
                                    state.last_scroll_limit = scroll_out.limit;
                                    state.last_scroll_view = Some(scroll_out.view);
                                }
                                let _ = scroll_out;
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
                            ui.allocate_exact_size(vec2(card_w, 28.0), Sense::hover());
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
            #[cfg(test)]
            {
                state.last_card_rect = Some(card_rect);
            }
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

    // Absorb any leftover wheel scroll inside the card so underlying views stay put.
    if let Some(ptr) = ctx.pointer_hover_pos() {
        if card_rect_out.contains(ptr) {
            ctx.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
        }
    }
    // Dismiss on outside pointer press after the opening pass (exempting the `•••`
    // trigger when anchored so clicking `•••` again toggles the menu cleanly).
    if pass > state.opened_pass && ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.pointer_interact_pos() {
            let on_trigger = anchored.is_some_and(|trigger| trigger.contains(pos));
            if !card_rect_out.contains(pos) && !on_trigger {
                dismiss = true;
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
    let (r, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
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
    let (r, _) = ui.allocate_exact_size(vec2(width, GROUP_HEADER_H), Sense::hover());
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

#[allow(clippy::too_many_arguments)]
fn paint_command_row(
    ui: &mut Ui, ds: &DesktopDs, width: f32, item: &RankedCommand, selected: bool,
    show_scope_tag: bool, query: &str, keymap: &Keymap<'_>,
) -> (bool, bool) {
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
            pos2(x + 8.0, rect.center().y),
            glyph,
            15.5,
            ds.el().icon_style,
            icon_ink,
        );
        x += 24.0;
    }

    // Reserve right edge for shortcut hint obeying the DS `KbdStyle` (`Inline` in production).
    let mut right_x = rect.right() - 10.0;
    if let Some(kbd) = keymap.label(item.command.id) {
        let tokens = crate::components::ds::kit::button::shortcut_tokens(&kbd);
        let kbd_ink = if selected {
            if item.command.destructive {
                ds.cs.danger().text_low()
            } else {
                ds.cs.accent().text_low()
            }
        } else {
            ds.cs.muted_text
        };
        let kbd_w = crate::components::ds::kit::input::paint_kbd_right(
            ui,
            &ds.cs,
            ds.el().kbd,
            &tokens,
            right_x,
            rect.center().y,
            ROW_H,
            kbd_ink,
        );
        if kbd_w > 0.0 {
            right_x -= kbd_w + 10.0;
        }
    }

    if show_scope_tag && !item.scope_tag.is_empty() {
        let (pill_bg, pill_ink) = if selected {
            if item.command.destructive {
                (ds.cs.danger().ui_bg_hover(), ds.cs.danger().text_low())
            } else {
                (ds.cs.accent().ui_bg_hover(), ds.cs.accent().text_low())
            }
        } else {
            (ds.cs.neutral.subtle_bg(), ds.cs.muted_text)
        };
        let (tsh, tm) = prepare_custom(
            ui.ctx(),
            &item.scope_tag,
            TextRole::Kicker.size(),
            TextRole::Kicker.line_height(),
            Weight::Regular,
            pill_ink,
            96.0,
            1,
            false,
            false,
        );
        let tw = (tm.box_rect.width() + 10.0).min(106.0);
        if right_x - tw > x + 60.0 {
            let tr = Rect::from_min_size(
                pos2(right_x - tw, rect.center().y - 9.0),
                vec2(tw, 18.0),
            );
            ui.painter()
                .rect_filled(tr, CornerRadius::same(4), pill_bg);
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
    let label = &item.command.label;
    let match_ranges = if query.trim().is_empty() {
        Vec::new()
    } else {
        crate::shell::commands::fuzzy_match_ranges(query, label)
    };
    if !match_ranges.is_empty() {
        let is_ink_accent = ds.cs.seed.accent == crate::components::ds::kit::color::Accent::Ink;
        let hl_color = if item.command.destructive {
            ds.cs.danger().text_low()
        } else {
            ds.cs.accent().text_low()
        };
        let mut cursor = 0usize;
        let mut spans: Vec<(&str, bool)> = Vec::with_capacity(match_ranges.len() * 2 + 1);
        for (s, e) in match_ranges {
            if s > cursor {
                spans.push((&label[cursor..s], false));
            }
            if e > s {
                spans.push((&label[s..e], true));
            }
            cursor = e;
        }
        if cursor < label.len() {
            spans.push((&label[cursor..], false));
        }
        let shaped = if is_ink_accent && !item.command.destructive {
            workspace_rs::widgets::GlyphonLabel::new_rich(spans, ink)
        } else {
            let colored_spans: Vec<(&str, Option<Color32>)> = spans
                .into_iter()
                .map(|(txt, hit)| (txt, hit.then_some(hl_color)))
                .collect();
            workspace_rs::widgets::GlyphonLabel::new_colored(colored_spans, ink)
        }
        .font_size(13.5)
        .line_height(18.0)
        .max_width(lbl_w)
        .text_overflow(workspace_rs::widgets::TextOverflow::EndEllipsis)
        .max_lines(1)
        .build(ui.ctx());
        let first_baseline = shaped.baseline(ui.ctx()).unwrap_or(18.0 * 0.78);
        let ascender_h = crate::components::ds::kit::text::FontMetrics::interface().ascender_em * 13.5;
        let top = (rect.center().y + ascender_h * 0.5) - first_baseline;
        shaped.paint(ui.painter(), pos2(x, top));
    } else {
        let (lsh, lm) = prepare_custom(
            ui.ctx(),
            label,
            13.5,
            18.0,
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
    }

    (resp.clicked(), resp.hovered())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::commands::{Command, CommandId, CommandScope};
    use std::collections::BTreeMap;

    fn test_ctx() -> Context {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        ctx
    }

    fn many_command_scopes(count: usize) -> CommandScopeStack {
        let mut scopes = CommandScopeStack::default();
        let mut cmds = Vec::with_capacity(count);
        for i in 0..count {
            let action = match i % 4 {
                0 => Action::SaveAll,
                1 => Action::ToggleSidebar,
                2 => Action::RequestSync,
                _ => Action::OpenSettings,
            };
            cmds.push(Command::new(
                CommandId::AppSaveAll,
                format!("Action {i:02}"),
                Some(crate::components::phosphor::FLOPPY_DISK),
                true,
                "action",
                action,
            ));
        }
        scopes.push_inner(CommandScope {
            title: "Note: Test.md".into(),
            tag: "File".into(),
            commands: cmds,
        });
        scopes
    }

    fn step_frame(
        ctx: &Context, st: &mut CommandPaletteState, queue: &mut Vec<Action>, time: f64,
        events: Vec<egui::Event>,
    ) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let overrides = BTreeMap::new();
        let keymap = Keymap::with_overrides(&overrides);
        let mut out = ctx.run_ui(raw, |ui| {
            let ds = DesktopDs::resolve(ui.ctx());
            show(ui.ctx(), &ds, st, &keymap, queue);
        });
        out.textures_delta.clear();
    }

    fn key_event(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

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

    #[test]
    fn arrow_key_navigation_scrolls_selected_item_into_view_including_wrap_around() {
        let ctx = test_ctx();
        let mut st = CommandPaletteState::default();
        let mut queue = Vec::new();
        let scopes = many_command_scopes(20);
        let matches = scopes.ranked_matches("");
        let geom = measure_list_geometry(&matches, true, false);

        // Initial render frames to settle layout.
        st.open_with(&ctx, scopes);
        let mut t = 0.0;
        for _ in 0..3 {
            t += 0.2;
            step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        }
        assert!(st.last_scroll_limit > 100.0, "expected overflowing list");
        assert_eq!(st.last_scroll_offset, 0.0);

        // Arrow down through 16 items; each time settle the reveal animation and
        // assert the selected row sits cleanly inside the visible viewport.
        for expected in 1..=16 {
            t += 0.05;
            step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::ArrowDown)]);
            assert_eq!(st.selected_idx, expected);
            t += 0.4;
            step_frame(&ctx, &mut st, &mut queue, t, vec![]);

            let (lo, hi) = geom.row_ranges[expected];
            let view_h = st.last_scroll_view.unwrap().height();
            assert!(
                lo >= st.last_scroll_offset - 1.0 && hi <= st.last_scroll_offset + view_h + 1.0,
                "row {expected} ({lo}..{hi}) outside visible viewport {}..{}",
                st.last_scroll_offset,
                st.last_scroll_offset + view_h,
            );
        }
        assert!(
            st.last_scroll_offset > 0.0,
            "arrowing past the viewport should advance scroll offset"
        );

        // Continue to the last item (19) then wrap around to 0 via ArrowDown.
        for _ in 17..=19 {
            t += 0.05;
            step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::ArrowDown)]);
        }
        t += 0.4;
        step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        assert_eq!(st.selected_idx, 19);
        assert!(st.last_scroll_offset > 100.0);

        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::ArrowDown)]);
        assert_eq!(st.selected_idx, 0);
        t += 0.4;
        step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        assert!(
            st.last_scroll_offset <= 1.0,
            "wrapping from bottom to top should scroll back to top, got {}",
            st.last_scroll_offset
        );

        // Wrap around from top (0) to bottom (19) via ArrowUp.
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::ArrowUp)]);
        assert_eq!(st.selected_idx, 19);
        t += 0.4;
        step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        let (lo, hi) = geom.row_ranges[19];
        let view_h = st.last_scroll_view.unwrap().height();
        assert!(
            lo >= st.last_scroll_offset - 1.0 && hi <= st.last_scroll_offset + view_h + 1.0,
            "wrapping top->bottom should reveal last row ({lo}..{hi}), viewport {}..{}",
            st.last_scroll_offset,
            st.last_scroll_offset + view_h,
        );

        // Home jumps back to 0, End jumps to last, PageUp/PageDown jump by page, Esc closes.
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::Home)]);
        assert_eq!(st.selected_idx, 0);
        t += 0.4;
        step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        assert!(st.last_scroll_offset <= 1.0);

        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::PageDown)]);
        assert!(st.selected_idx >= 5);
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::End)]);
        assert_eq!(st.selected_idx, 19);
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::PageUp)]);
        assert!(st.selected_idx < 19);
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![key_event(Key::Escape)]);
        assert!(!st.open);
    }

    #[test]
    fn mouse_wheel_scrolls_command_palette_even_after_scrim_dismiss_and_reopen() {
        let ctx = test_ctx();
        let mut st = CommandPaletteState::default();
        let mut queue = Vec::new();
        let scopes = many_command_scopes(20);

        st.open_with(&ctx, scopes.clone());
        let mut t = 0.0;
        for _ in 0..3 {
            t += 0.2;
            step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        }

        // Dismiss by clicking the backdrop scrim outside the card, then reopen.
        let outside = pos2(20.0, 20.0);
        t += 0.1;
        step_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        t += 0.05;
        step_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!st.open, "clicking scrim should dismiss modal palette");

        // Reopen and verify mouse wheel still scrolls the list (scrim stays behind card).
        st.open_with(&ctx, scopes);
        for _ in 0..3 {
            t += 0.2;
            step_frame(&ctx, &mut st, &mut queue, t, vec![]);
        }
        assert_eq!(st.last_scroll_offset, 0.0);

        let list_center = st.last_scroll_view.unwrap().center();
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![egui::Event::PointerMoved(list_center)]);
        t += 0.05;
        step_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(list_center),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -90.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        // Step one more frame to let egui smooth_scroll_delta drain if smoothed.
        t += 0.05;
        step_frame(&ctx, &mut st, &mut queue, t, vec![egui::Event::PointerMoved(list_center)]);

        assert!(
            st.last_scroll_offset > 10.0,
            "mouse wheel over command list must advance scroll offset, got {}",
            st.last_scroll_offset
        );
    }

    #[test]
    fn mouse_click_opens_anchored_actions_menu_and_executes_clicked_row() {
        let ctx = test_ctx();
        let mut st = CommandPaletteState::default();
        let mut queue = Vec::new();
        let scopes = many_command_scopes(18);
        let trigger = Rect::from_min_size(pos2(920.0, 44.0), vec2(28.0, 28.0));

        // Simulate clicking `•••` with the mouse: press + release, then open_anchored
        // (matching `object_bar::show` -> `apply::apply(A::ToggleActionsMenu)`).
        let mut t = 0.0;
        let click_pos = trigger.center();
        let run_trigger_frame = |ctx: &Context,
                                 st: &mut CommandPaletteState,
                                 queue: &mut Vec<Action>,
                                 time: f64,
                                 events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let overrides = BTreeMap::new();
            let keymap = Keymap::with_overrides(&overrides);
            let mut toggled = false;
            let mut out = ctx.run_ui(raw, |ui| {
                let ds = DesktopDs::resolve(ui.ctx());
                let resp = ui.interact(trigger, Id::unique("test_dots_btn"), Sense::click());
                if resp.clicked() {
                    toggled = true;
                }
                if st.open {
                    show(ui.ctx(), &ds, st, &keymap, queue);
                }
            });
            out.textures_delta.clear();
            toggled
        };

        // Prime trigger widget rect.
        t += 0.1;
        assert!(!run_trigger_frame(&ctx, &mut st, &mut queue, t, vec![]));

        // Click `•••` to open anchored Actions menu.
        t += 0.05;
        assert!(!run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        ));
        t += 0.05;
        let toggled = run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(toggled, "clicking ••• should fire trigger");
        st.open_anchored(&ctx, trigger, scopes.clone());

        // Settle opening animation.
        for _ in 0..3 {
            t += 0.2;
            assert!(!run_trigger_frame(&ctx, &mut st, &mut queue, t, vec![]));
        }
        assert!(st.open);
        let view_rect = st.last_scroll_view.unwrap();
        assert!(view_rect.height() > 100.0);

        // Hover row index 1 (`Action 01` -> Action::ToggleSidebar) and click it with the mouse!
        let row1_center = pos2(
            view_rect.center().x,
            view_rect.top() + ROW_H + ROW_GAP + ROW_H * 0.5,
        );
        t += 0.05;
        assert!(!run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![egui::Event::PointerMoved(row1_center)],
        ));
        assert_eq!(st.selected_idx, 1, "hovering row 1 in anchored menu should highlight it");

        t += 0.05;
        assert!(!run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(row1_center),
                egui::Event::PointerButton {
                    pos: row1_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        ));
        assert!(st.open, "pressing inside menu card must not dismiss before click resolves");

        t += 0.05;
        assert!(!run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(row1_center),
                egui::Event::PointerButton {
                    pos: row1_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        ));
        assert!(!st.open, "clicking an action row must close the menu");
        assert_eq!(queue.len(), 1);
        assert!(
            matches!(queue[0], Action::ToggleSidebar),
            "expected Action::ToggleSidebar from row 1, got {:?}",
            queue[0].name()
        );

        // Reopen anchored menu, then click `•••` again to verify clean toggle-close.
        st.open_anchored(&ctx, trigger, scopes.clone());
        for _ in 0..3 {
            t += 0.2;
            assert!(!run_trigger_frame(&ctx, &mut st, &mut queue, t, vec![]));
        }
        assert!(st.open);
        t += 0.05;
        assert!(!run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(click_pos),
                egui::Event::PointerButton {
                    pos: click_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        ));
        assert!(st.open, "pressing ••• trigger must wait for click toggle");
        t += 0.05;
        let toggled_closed = run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(toggled_closed, "clicking ••• while open should trigger toggle-close");
        st.close();

        // Reopen anchored menu, then click outside to verify clean dismissal.
        st.open_anchored(&ctx, trigger, scopes);
        for _ in 0..3 {
            t += 0.2;
            assert!(!run_trigger_frame(&ctx, &mut st, &mut queue, t, vec![]));
        }
        assert!(st.open);
        let outside = pos2(40.0, 40.0);
        t += 0.05;
        assert!(!run_trigger_frame(
            &ctx,
            &mut st,
            &mut queue,
            t,
            vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        ));
        assert!(!st.open, "clicking outside anchored menu must close it");
    }

    #[test]
    fn anchored_actions_menu_uses_folder_accent_while_modal_stays_global() {
        let ctx = test_ctx();
        let ds = DesktopDs::resolve(&ctx);
        let mut st = CommandPaletteState {
            anchored_color: Some(lb::model::meta::FileColor::Cyan),
            ..Default::default()
        };

        // Anchored mode resolves its effective DS to the active folder color (`N16`).
        let trigger = Rect::from_min_size(pos2(720.0, 44.0), vec2(28.0, 28.0));
        st.open_anchored(&ctx, trigger, many_command_scopes(4));
        let anchored_ds = resolve_effective_ds(&ds, &st);
        assert_eq!(anchored_ds.cs.seed.accent, crate::components::ds::kit::color::Accent::Cyan);
        assert_ne!(anchored_ds.cs.accent().ui_bg(), ds.cs.accent().ui_bg());

        // Centered ⌘K modal ignores `anchored_color` and stays on the global accent.
        st.open_with(&ctx, many_command_scopes(4));
        let modal_ds = resolve_effective_ds(&ds, &st);
        assert_eq!(modal_ds.cs.seed.accent, ds.cs.seed.accent);
    }
}
