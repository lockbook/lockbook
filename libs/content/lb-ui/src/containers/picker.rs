//! Trigger select (with slider & cascading submenu), filterable combobox, and inline / slash picker.
//!
//! # Goals & Challenges
//!
//! Lockbook uses three distinct selection patterns: button-triggered menus (like
//! the Thread model & reasoning-effort picker with cascading submenus),
//! filterable search palettes for jumping to folders or commands, and
//! caret-anchored slash/completion menus inside editors that must never steal
//! text focus.
//!
//! # Alternatives Considered
//!
//! Forcing slash menus and comboboxes through a single focus-trapping dropdown
//! breaks typing flow in editors, while building each picker from scratch forks
//! fuzzy filtering, safe-triangle aiming, and keyboard navigation.
//!
//! Composing three thin picker flavors on top of shared popover, option_list,
//! text_input, and slider primitives keeps interaction contracts crisp and
//! consistent.
//!
//! # Approach
//!
//! picker::select pairs a trigger button with an anchored option_list, an
//! optional non-closing discrete slider section, and a 1-level cascading submenu
//! guarded by SafeTriangle (falling back to in-place PageSlide on compact
//! viewports). picker::combobox keeps a search TextInput focused while
//! ↑/↓/Home/End rove live-filtered matches with automatic match_range
//! highlighting and two-stage Esc (clear query, then close). picker::inline
//! anchors to the live text caret and intercepts only navigation/accept/Esc
//! keys, passing all typing straight through to the host editor.
//!
//! # Implementation
//!
//! Shared Unicode-safe fuzzy/substring ranking (filter_options / filter_items)
//! computes exact UTF-8 byte ranges for option_list highlighting and groups
//! sections without duplicate headers. select exposes split paint_trigger and
//! paint_overlay passes so floating menus paint unclipped above scroll
//! containers.
//!
//! ```ignore
//! let out = picker::combobox::handle_input(&mut cb, &props, lay.as_ref(), input);
//! if let Some(id) = out.activated { run_command(id); }
//! if let Some(lay) = picker::combobox::layout(&cb, &props, m) {
//!     picker::combobox::paint(&cb, &props, &lay, cs, p);
//! }
//! ```

use crate::containers::overlay::option_list;

/// Shared fuzzy & substring match result used by [`combobox`] and [`inline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilteredOption {
    /// Index into the caller's source items slice.
    pub source_index: usize,
    /// Stable option identifier copied from the source item.
    pub id: usize,
    /// Higher score = stronger match (prefix > word boundary > substring > fuzzy > keyword).
    pub score: i32,
    /// Exact UTF-8 byte range inside the item's primary `label` for highlight rendering.
    pub match_range: Option<(usize, usize)>,
}

/// Match `query` against `label`, `keywords`, and `subtitle`.
///
/// Returns `(score, label_match_range)` when matched. Byte ranges are always
/// guaranteed to fall on valid UTF-8 character boundaries of `label`.
pub(crate) fn match_candidate(
    query: &str,
    label: &str,
    keywords: &[&str],
    subtitle: Option<&str>,
) -> Option<(i32, Option<(usize, usize)>)> {
    let q = query.trim();
    if q.is_empty() {
        return Some((0, None));
    }

    if let Some((score, range)) = match_string(q, label) {
        return Some((score, range));
    }

    let mut best_kw: Option<i32> = None;
    for &kw in keywords {
        if let Some((s, _)) = match_string(q, kw) {
            let scaled = (s / 2).max(1);
            best_kw = Some(best_kw.map_or(scaled, |prev| prev.max(scaled)));
        }
    }
    if let Some(score) = best_kw {
        return Some((score, None));
    }

    if let Some(sub) = subtitle {
        if let Some((s, _)) = match_string(q, sub) {
            return Some(((s / 3).max(1), None));
        }
    }

    None
}

/// Unicode-safe case-insensitive substring + subsequence matcher returning
/// `(score, byte_range_in_target)`.
fn match_string(query: &str, target: &str) -> Option<(i32, Option<(usize, usize)>)> {
    let q_chars: Vec<char> = query.chars().flat_map(|c| c.to_lowercase()).collect();
    if q_chars.is_empty() {
        return Some((0, None));
    }

    // Flatten target into lowercase chars while recording each char's exact
    // UTF-8 byte span `(start_byte, end_byte)` in the original `target`.
    let mut t_chars: Vec<(char, usize, usize, bool)> = Vec::with_capacity(target.len());
    let mut prev_sep = true;
    for (byte_idx, ch) in target.char_indices() {
        let end_byte = byte_idx + ch.len_utf8();
        let is_sep = matches!(ch, ' ' | '/' | '-' | '_' | '.' | ':');
        let mut first_in_ch = true;
        for lower in ch.to_lowercase() {
            t_chars.push((lower, byte_idx, end_byte, prev_sep && first_in_ch));
            first_in_ch = false;
        }
        prev_sep = is_sep;
    }

    let q_len = q_chars.len();
    let t_len = t_chars.len();
    if q_len > t_len {
        return None;
    }

    // 1. Contiguous substring pass (prefer exact prefix > word boundary > earliest).
    let mut best_sub: Option<(i32, usize, usize)> = None;
    for start in 0..=(t_len - q_len) {
        let mut all_match = true;
        for j in 0..q_len {
            if t_chars[start + j].0 != q_chars[j] {
                all_match = false;
                break;
            }
        }
        if all_match {
            let b_start = t_chars[start].1;
            let b_end = t_chars[start + q_len - 1].2;
            let score = if start == 0 {
                1000 - (t_len as i32).min(200)
            } else if t_chars[start].3 {
                800 - (start as i32) * 2
            } else {
                600 - (start as i32) * 2
            };
            if best_sub.is_none_or(|(best_s, _, _)| score > best_s) {
                best_sub = Some((score, b_start, b_end));
            }
            if start == 0 {
                break;
            }
        }
    }
    if let Some((score, b_start, b_end)) = best_sub {
        return Some((score, Some((b_start, b_end))));
    }

    // 2. Fuzzy subsequence pass (greedy left-to-right with consecutive + boundary bonus).
    let mut matched_indices = Vec::with_capacity(q_len);
    let mut qi = 0usize;
    for (ti, &(ch, _, _, _)) in t_chars.iter().enumerate() {
        if ch == q_chars[qi] {
            matched_indices.push(ti);
            qi += 1;
            if qi == q_len {
                break;
            }
        }
    }
    if qi < q_len {
        return None;
    }

    let mut bonus = 0i32;
    let mut best_run_start = matched_indices[0];
    let mut best_run_end = matched_indices[0];
    let mut cur_run_start = matched_indices[0];
    let mut cur_run_len = 1usize;
    let mut best_run_len = 1usize;

    for idx in 0..matched_indices.len() {
        let ti = matched_indices[idx];
        if t_chars[ti].3 {
            bonus += 15;
        }
        if idx > 0 {
            if ti == matched_indices[idx - 1] + 1 {
                bonus += 20;
                cur_run_len += 1;
                if cur_run_len > best_run_len {
                    best_run_len = cur_run_len;
                    best_run_start = cur_run_start;
                    best_run_end = ti;
                }
            } else {
                cur_run_start = ti;
                cur_run_len = 1;
            }
        }
    }

    let span = (matched_indices[q_len - 1] - matched_indices[0] + 1) as i32;
    let score = (200 + bonus - span * 3).max(10);
    let b_start = t_chars[best_run_start].1;
    let b_end = t_chars[best_run_end].2;
    Some((score, Some((b_start, b_end))))
}

/// Group filtered entries by section so headers are never duplicated, ordering
/// sections by their highest-scoring match while preserving source order on ties.
fn group_filtered_by_section<'a, T>(
    filtered: &[FilteredOption],
    items: &'a [T],
    section_of: impl Fn(&'a T) -> Option<&'a str>,
    make_row: impl Fn(&'a T, Option<(usize, usize)>) -> option_list::OptionRow<'a>,
) -> Vec<option_list::Item<'a>> {
    if filtered.is_empty() {
        return Vec::new();
    }

    let mut section_order: Vec<Option<&'a str>> = Vec::new();
    for f in filtered {
        let sec = section_of(&items[f.source_index]);
        if !section_order.contains(&sec) {
            section_order.push(sec);
        }
    }

    let mut out = Vec::with_capacity(filtered.len() + section_order.len());
    for (s_idx, sec) in section_order.into_iter().enumerate() {
        if let Some(title) = sec {
            if s_idx > 0 {
                out.push(option_list::Item::Separator);
            }
            out.push(option_list::Item::Header(title));
        }
        for f in filtered {
            let item = &items[f.source_index];
            if section_of(item) == sec {
                out.push(option_list::Item::Option(make_row(item, f.match_range)));
            }
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Trigger Select (with optional Slider + SafeTriangle / PageSlide Submenu)
// ─────────────────────────────────────────────────────────────────────────────

/// Trigger button + anchored popover menu (`select::{Props, State, Layout, Output, Submenu}`).
///
/// Supports an optional embedded discrete [`slider`](crate::controls::value::slider)
/// section (e.g., Reasoning Effort + `Ultrafast` toggle) and an optional
/// 1-level cascading submenu guarded by [`crate::containers::overlay::popover::SafeTriangle`] on desktop
/// or in-place [`crate::containers::overlay::popover::PageSlide`] when `compact_touch` is enabled.
pub mod select {
    use egui::{CursorIcon, Key, Pos2, Rect, pos2, vec2};
    use workspace_rs::style::phosphor;

    use crate::containers::overlay::{option_list, popover};
    use crate::controls::value::slider;
    use crate::core::{FrameEffects, FrameInput, Insets, MeasureCtx, PaintCtx, Size};
    use crate::primitives::button;
    use crate::tokens::{
        ColorSystem, IconVariant, Ink, Radii, ShapedText, Space, TextRole, Weight, hairline,
        paint_icon_centered, shape_role,
    };

    const DEFAULT_MENU_WIDTH: f32 = 264.0;
    const DEFAULT_SUBMENU_WIDTH: f32 = 216.0;
    const DEFAULT_MAX_HEIGHT: f32 = 320.0;
    const SLIDER_DIVIDER_GAP: f32 = Space::S8.pts();
    const BACK_ROW_HEIGHT: f32 = 30.0;
    const SUBMENU_MIN_SIDE_SPACE: f32 = 160.0;

    /// 1-level cascading submenu descriptor attached to a root option row.
    #[derive(Clone, Copy, Debug)]
    pub struct Submenu<'a> {
        /// Option `id` in the root `items` list that opens this submenu.
        pub parent_id: usize,
        /// Header/back label shown when sliding in-place (`compact_touch`).
        pub back_label: &'a str,
        pub items: &'a [option_list::Item<'a>],
        pub width: f32,
    }

    impl<'a> Submenu<'a> {
        pub const fn new(
            parent_id: usize,
            back_label: &'a str,
            items: &'a [option_list::Item<'a>],
        ) -> Self {
            Self { parent_id, back_label, items, width: DEFAULT_SUBMENU_WIDTH }
        }

        pub const fn width(mut self, width: f32) -> Self {
            self.width = width;
            self
        }
    }

    /// Declarative configuration for a trigger select (`select::Props`).
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub trigger: button::Props<'a>,
        pub items: &'a [option_list::Item<'a>],
        pub slider: Option<slider::Props<'a>>,
        pub submenu: Option<Submenu<'a>>,
        pub viewport: Rect,
        pub prefer: popover::Placement,
        pub menu_width: f32,
        pub max_height: f32,
        pub density: option_list::Density,
        /// Use in-place [`popover::PageSlide`] instead of a side-anchored
        /// cascading submenu (ideal for touch or narrow viewports).
        pub compact_touch: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(
            trigger: button::Props<'a>,
            items: &'a [option_list::Item<'a>],
            viewport: Rect,
        ) -> Self {
            Self {
                trigger,
                items,
                slider: None,
                submenu: None,
                viewport,
                prefer: popover::Placement::Below,
                menu_width: DEFAULT_MENU_WIDTH,
                max_height: DEFAULT_MAX_HEIGHT,
                density: option_list::Density::Default,
                compact_touch: false,
            }
        }

        pub const fn slider(mut self, slider: slider::Props<'a>) -> Self {
            self.slider = Some(slider);
            self
        }

        pub const fn submenu(mut self, submenu: Submenu<'a>) -> Self {
            self.submenu = Some(submenu);
            self
        }

        pub const fn prefer(mut self, prefer: popover::Placement) -> Self {
            self.prefer = prefer;
            self
        }

        pub const fn menu_width(mut self, width: f32) -> Self {
            self.menu_width = width;
            self
        }

        pub const fn max_height(mut self, max_height: f32) -> Self {
            self.max_height = max_height;
            self
        }

        pub const fn density(mut self, density: option_list::Density) -> Self {
            self.density = density;
            self
        }

        pub const fn compact_touch(mut self, compact_touch: bool) -> Self {
            self.compact_touch = compact_touch;
            self
        }

        fn use_page_slide(&self) -> bool {
            self.compact_touch || self.viewport.width() < self.menu_width + SUBMENU_MIN_SIDE_SPACE
        }
    }

    /// Retained select state — mutated ONLY by [`handle_input`].
    #[derive(Clone, Copy, Debug)]
    pub struct State {
        pub trigger: button::State,
        pub popover: popover::State,
        pub list: option_list::State,
        pub slider: slider::State,
        pub submenu_open: bool,
        pub submenu_anchor_rect: Option<Rect>,
        pub submenu_popover: popover::State,
        pub submenu_list: option_list::State,
        pub safe_triangle: popover::SafeTriangle,
        pub page_slide: popover::PageSlide,
        back_hovered: bool,
        back_pressed: bool,
    }

    impl Default for State {
        fn default() -> Self {
            Self::new()
        }
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                trigger: button::State::new(),
                popover: popover::State::new(),
                list: option_list::State::new(),
                slider: slider::State::new(),
                submenu_open: false,
                submenu_anchor_rect: None,
                submenu_popover: popover::State::new(),
                submenu_list: option_list::State::new(),
                safe_triangle: popover::SafeTriangle::new(),
                page_slide: popover::PageSlide::new(0),
                back_hovered: false,
                back_pressed: false,
            }
        }

        #[inline]
        pub const fn is_open(&self) -> bool {
            self.popover.is_open()
        }

        #[inline]
        pub fn is_visible(&self, now: f64) -> bool {
            self.popover.is_visible(now)
        }

        pub fn open(&mut self, now: f64) {
            self.popover.open(now);
            self.list.reset();
            self.close_submenu_instant();
            self.page_slide = popover::PageSlide::new(0);
        }

        pub fn close(&mut self, now: f64) {
            self.popover.close(now);
            self.submenu_open = false;
            self.submenu_popover.close(now);
            self.safe_triangle.clear();
            self.back_hovered = false;
            self.back_pressed = false;
        }

        fn close_submenu(&mut self, now: f64) {
            self.submenu_open = false;
            self.submenu_popover.close(now);
            self.safe_triangle.clear();
            self.back_hovered = false;
            self.back_pressed = false;
        }

        fn close_submenu_instant(&mut self) {
            self.submenu_open = false;
            self.submenu_anchor_rect = None;
            self.submenu_popover.close_instant();
            self.submenu_list.reset();
            self.safe_triangle.clear();
            self.back_hovered = false;
            self.back_pressed = false;
        }
    }

    /// Output emitted by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub selected_id: Option<usize>,
        pub slider_selected: Option<usize>,
        pub slider_action_toggled: bool,
        pub opened: bool,
        pub closed: bool,
        pub restore_focus: bool,
        pub occludes_pointer: bool,
        pub consumed_keyboard: bool,
        pub effects: FrameEffects,
    }

    /// Placed in-place submenu back header (only used in `compact_touch` / `PageSlide` mode).
    #[derive(Clone)]
    pub struct BackRowLayout {
        pub rect: Rect,
        pub icon_center: Pos2,
        pub label: (ShapedText, Pos2),
        pub divider_y: f32,
    }

    /// Placed trigger + floating popover geometry produced by [`layout`] / [`layout_in`].
    #[derive(Clone)]
    pub struct Layout {
        pub trigger: button::Layout,
        pub popover: Option<popover::Layout>,
        pub list: Option<option_list::Layout>,
        pub slider_divider_y: Option<f32>,
        pub slider: Option<slider::Layout>,
        pub submenu_popover: Option<popover::Layout>,
        pub submenu_list: Option<option_list::Layout>,
        pub back_row: Option<BackRowLayout>,
        pub compact_submenu_active: bool,
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Runs front-to-back: open submenu -> embedded slider -> root option list
    /// (with `SafeTriangle` hover corridor) -> popover dismissal -> trigger button.
    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut out = Output::default();
        let was_open = state.is_open();

        if !was_open {
            let trig_out = button::handle_input(
                &mut state.trigger,
                &props.trigger,
                layout.map(|l| &l.trigger),
                input,
            );
            out.effects.merge(trig_out.effects);
            if trig_out.clicked {
                state.open(input.time);
                out.opened = true;
                out.occludes_pointer = true;
                out.effects.request_repaint();
            }
            return out;
        }

        let compact = props.use_page_slide();
        let trigger_rect = layout.map(|l| l.trigger.rect);
        let root_panel_rect = layout.and_then(|l| l.popover.as_ref()).map(|p| p.panel_rect);
        let sub_panel_rect = layout.and_then(|l| l.submenu_popover.as_ref()).map(|p| p.panel_rect);
        let pointer_in_trigger = trigger_rect
            .zip(input.pointer.pos)
            .is_some_and(|(r, p)| r.contains(p));
        let pointer_in_sub = sub_panel_rect
            .zip(input.pointer.pos)
            .is_some_and(|(r, p)| r.contains(p));

        // Clicking trigger while open cleanly toggles the menu closed without re-opening.
        if pointer_in_trigger && input.pointer.primary_pressed {
            state.close(input.time);
            out.closed = true;
            out.restore_focus = true;
            out.occludes_pointer = true;
            out.effects.request_repaint();
            return out;
        }

        let mut close_all = false;

        // 1. Active submenu handling (desktop floating submenu or compact in-place PageSlide).
        if state.submenu_open {
            if let Some(sub) = props.submenu {
                if pointer_in_sub {
                    state.safe_triangle.clear();
                }

                // Compact PageSlide back header row.
                let mut went_back = false;
                if compact {
                    if let Some(back) = layout.and_then(|l| l.back_row.as_ref()) {
                        let over_back = input.pointer.pos.is_some_and(|p| back.rect.contains(p));
                        if state.back_hovered != over_back {
                            state.back_hovered = over_back;
                            out.effects.request_repaint();
                        }
                        if over_back {
                            out.effects.set_cursor(CursorIcon::PointingHand);
                        }
                        if input.pointer.primary_pressed {
                            state.back_pressed = over_back;
                        }
                        if input.pointer.primary_released {
                            if state.back_pressed && over_back {
                                went_back = true;
                            }
                            state.back_pressed = false;
                        } else if !input.pointer.primary_down {
                            state.back_pressed = false;
                        }
                    }
                }

                if !went_back {
                    let sub_props = option_list::Props::new(sub.items)
                        .width(if compact { props.menu_width } else { sub.width })
                        .max_height(props.max_height)
                        .density(props.density)
                        .keyboard_active(true);
                    let sub_out = option_list::handle_input(
                        &mut state.submenu_list,
                        &sub_props,
                        layout.and_then(|l| l.submenu_list.as_ref()),
                        input,
                    );
                    out.effects.merge(sub_out.effects);
                    out.consumed_keyboard |= sub_out.consumed_keyboard;

                    if let Some(id) = sub_out.activated {
                        out.selected_id = Some(id);
                        close_all = true;
                    } else if sub_out.back_requested {
                        went_back = true;
                    }
                }

                if went_back {
                    if compact {
                        let cur_h = root_panel_rect.map_or(160.0, |r| r.height());
                        state.page_slide.set_page(0, cur_h, cur_h, input.time);
                    }
                    state.close_submenu(input.time);
                    out.consumed_keyboard = true;
                    out.effects.request_repaint();
                }
            } else {
                state.close_submenu(input.time);
            }
        }

        // 2. Root menu content (skipped while compact PageSlide is displaying page 1).
        if !close_all && !(compact && state.submenu_open) {
            let aiming_to_submenu = !compact
                && state.submenu_open
                && input
                    .pointer
                    .pos
                    .zip(root_panel_rect)
                    .zip(sub_panel_rect)
                    .is_some_and(|((pos, rr), sr)| {
                        state.safe_triangle.is_aiming(pos, rr, sr, input.time)
                    });

            let root_list_input = if pointer_in_sub || aiming_to_submenu {
                input.occlude_pointer()
            } else {
                input.clone()
            };

            let list_props = option_list::Props::new(props.items)
                .width(props.menu_width)
                .max_height(props.max_height)
                .density(props.density)
                .keyboard_active(!state.submenu_open);
            let list_out = option_list::handle_input(
                &mut state.list,
                &list_props,
                layout.and_then(|l| l.list.as_ref()),
                &root_list_input,
            );
            out.effects.merge(list_out.effects);
            out.consumed_keyboard |= list_out.consumed_keyboard;

            // Submenu request (hover, click, Enter, or ArrowRight on parent_id).
            if let Some((req_id, row_rect)) = list_out.submenu_requested {
                if let Some(sub) = props.submenu {
                    if sub.parent_id == req_id {
                        let was_sub_open = state.submenu_open;
                        state.submenu_open = true;
                        state.submenu_anchor_rect = Some(row_rect);
                        if !was_sub_open {
                            state.submenu_list.reset();
                            state.submenu_list.highlighted = Some(0);
                            if compact {
                                let cur_h = root_panel_rect.map_or(160.0, |r| r.height());
                                state.page_slide.set_page(1, cur_h, cur_h, input.time);
                            } else {
                                state.submenu_popover.open(input.time);
                                if let Some(pos) = input.pointer.pos {
                                    state.safe_triangle.arm(pos, input.time);
                                }
                            }
                            out.effects.request_repaint();
                        }
                    }
                }
            } else if let Some(id) = list_out.activated {
                let is_sub_parent = props.submenu.is_some_and(|s| s.parent_id == id);
                if !is_sub_parent {
                    out.selected_id = Some(id);
                    close_all = true;
                }
            } else if state.submenu_open && !compact && !pointer_in_sub && !aiming_to_submenu {
                // Pointer deliberately hovered a different root row outside the safe triangle.
                let over_different_root_row = layout
                    .and_then(|l| l.list.as_ref())
                    .zip(state.list.hovered_row)
                    .and_then(|(lay, sel_idx)| lay.selectable_id(sel_idx))
                    .is_some_and(|hovered_id| {
                        props.submenu.is_none_or(|s| s.parent_id != hovered_id)
                    });
                if over_different_root_row {
                    state.close_submenu(input.time);
                    out.effects.request_repaint();
                }
            }

            // Embedded discrete slider section (never auto-closes the popover).
            if let Some(sl_props) = props.slider {
                let sl_out = slider::handle_input(
                    &mut state.slider,
                    &sl_props,
                    layout.and_then(|l| l.slider.as_ref()),
                    &root_list_input,
                );
                out.effects.merge(sl_out.effects);
                if sl_out.changed {
                    out.slider_selected = Some(sl_out.selected);
                }
                if sl_out.action_toggled {
                    out.slider_action_toggled = true;
                }
            }
        }

        // 3. Popover dismissal (`Esc` or outside click) + `restore_focus`.
        if close_all {
            state.close(input.time);
            out.closed = true;
            out.restore_focus = true;
            out.occludes_pointer = true;
            out.effects.request_repaint();
            return out;
        }

        let mut extra_rects = [Rect::NOTHING; 1];
        let extra_slice: &[Rect] = if let Some(sr) = sub_panel_rect {
            extra_rects[0] = sr;
            &extra_rects
        } else {
            &[]
        };

        let pop_props = popover::Props::new(
            popover::Anchor::Rect {
                rect: trigger_rect.unwrap_or(Rect::NOTHING),
                prefer: props.prefer,
            },
            layout
                .and_then(|l| l.popover.as_ref())
                .map_or(Size::new(props.menu_width, 120.0), |p| {
                    Size::new(p.content_rect.width(), p.content_rect.height())
                }),
            props.viewport,
        );
        let pop_out = popover::handle_input_with_extra_rects(
            &mut state.popover,
            &pop_props,
            layout.and_then(|l| l.popover.as_ref()),
            extra_slice,
            input,
        );
        out.effects.merge(pop_out.effects);
        out.occludes_pointer |= pop_out.occludes_pointer || pointer_in_sub;
        out.consumed_keyboard |= pop_out.consumed_keyboard;
        if pop_out.dismissed {
            state.close_submenu(input.time);
            out.closed = true;
            out.restore_focus = true;
        } else if input.key_pressed(Key::Escape) {
            out.consumed_keyboard = true;
        }

        // Keep trigger hover/press state cleanly occluded while popover is open.
        let trig_occluded = input.occlude_pointer();
        let trig_out = button::handle_input(
            &mut state.trigger,
            &props.trigger,
            layout.map(|l| &l.trigger),
            &trig_occluded,
        );
        out.effects.merge(trig_out.effects);

        out
    }

    /// **Phase 2 — Measure & place trigger at `origin` + floating popover (`&State`, pure)**.
    pub fn layout(
        state: &State,
        props: &Props<'_>,
        origin: Pos2,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let trigger = button::layout(&props.trigger, origin, m);
        layout_with_trigger(state, props, trigger, m)
    }

    /// **Phase 2 — Place trigger inside `rect` + floating popover (`&State`, pure)**.
    pub fn layout_in(
        state: &State,
        props: &Props<'_>,
        rect: Rect,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let trigger = button::layout_in(&props.trigger, rect, m);
        layout_with_trigger(state, props, trigger, m)
    }

    fn layout_with_trigger(
        state: &State,
        props: &Props<'_>,
        trigger: button::Layout,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        if !state.is_visible(m.time()) {
            return Layout {
                trigger,
                popover: None,
                list: None,
                slider_divider_y: None,
                slider: None,
                submenu_popover: None,
                submenu_list: None,
                back_row: None,
                compact_submenu_active: false,
            };
        }

        let compact = props.use_page_slide();
        let pad = Insets::uniform(Space::S4.pts());
        let menu_w = props
            .menu_width
            .min((props.viewport.width() - popover::VIEWPORT_MARGIN * 2.0 - pad.horizontal()).max(140.0));

        if compact && state.submenu_open {
            if let Some(sub) = props.submenu {
                let sub_props = option_list::Props::new(sub.items)
                    .width(menu_w)
                    .max_height((props.max_height - BACK_ROW_HEIGHT - Space::S4.pts()).max(64.0))
                    .density(props.density);
                let measured_sub = option_list::measure(&state.submenu_list, &sub_props, m);
                let content_h = BACK_ROW_HEIGHT + Space::S4.pts() + measured_sub.rect.height();

                let pop_props = popover::Props::new(
                    popover::Anchor::Rect { rect: trigger.rect, prefer: props.prefer },
                    Size::new(menu_w, content_h),
                    props.viewport,
                )
                .padding(pad);
                let pop_lay = popover::layout(&pop_props);
                let cr = pop_lay.content_rect;

                let back_rect = Rect::from_min_size(cr.min, vec2(cr.width(), BACK_ROW_HEIGHT));
                let icon_center = pos2(back_rect.left() + Space::S12.pts(), back_rect.center().y);
                let lbl_sh = shape_role(
                    m,
                    TextRole::Body,
                    Some(Weight::Strong),
                    sub.back_label,
                    (back_rect.width() - Space::S32.pts()).max(32.0),
                    1,
                );
                let lbl_pos = pos2(
                    back_rect.left() + Space::S24.pts() + Space::S4.pts(),
                    lbl_sh.metrics.box_top_for_optical_center(back_rect.center().y),
                );
                let divider_y = (back_rect.bottom() + 2.0).round();
                let list_origin = pos2(cr.left(), back_rect.bottom() + Space::S4.pts());
                let sub_list_lay = option_list::layout(&state.submenu_list, &sub_props, list_origin, m);

                return Layout {
                    trigger,
                    popover: Some(pop_lay),
                    list: None,
                    slider_divider_y: None,
                    slider: None,
                    submenu_popover: None,
                    submenu_list: Some(sub_list_lay),
                    back_row: Some(BackRowLayout {
                        rect: back_rect,
                        icon_center,
                        label: (lbl_sh, lbl_pos),
                        divider_y,
                    }),
                    compact_submenu_active: true,
                };
            }
        }

        // Measure root list + optional slider.
        let slider_block_h = if props.slider.is_some() {
            SLIDER_DIVIDER_GAP + slider::TOTAL_HEIGHT + Space::S4.pts()
        } else {
            0.0
        };
        let list_max_h = (props.max_height - slider_block_h).max(64.0);
        let list_props = option_list::Props::new(props.items)
            .width(menu_w)
            .max_height(list_max_h)
            .density(props.density);
        let measured_list = option_list::measure(&state.list, &list_props, m);
        let content_h = measured_list.rect.height() + slider_block_h;

        let pop_props = popover::Props::new(
            popover::Anchor::Rect { rect: trigger.rect, prefer: props.prefer },
            Size::new(menu_w, content_h),
            props.viewport,
        )
        .padding(pad);
        let pop_lay = popover::layout(&pop_props);
        let cr = pop_lay.content_rect;

        let list_lay = option_list::layout(&state.list, &list_props, cr.min, m);
        let (slider_divider_y, slider_lay) = if let Some(sl_props) = props.slider {
            let div_y = (list_lay.rect.bottom() + SLIDER_DIVIDER_GAP * 0.5).round();
            let sl_origin = pos2(cr.left() + Space::S8.pts(), list_lay.rect.bottom() + SLIDER_DIVIDER_GAP);
            let sl_w = (cr.width() - Space::S16.pts()).max(96.0);
            (Some(div_y), Some(slider::layout(&sl_props, sl_origin, sl_w, m)))
        } else {
            (None, None)
        };

        // Desktop floating cascading submenu.
        let (submenu_popover, submenu_list) = if !compact && state.submenu_popover.is_visible(m.time()) {
            if let Some(sub) = props.submenu {
                let anchor_row = state.submenu_anchor_rect.unwrap_or(pop_lay.panel_rect);
                // Span the root popover's outer horizontal bounds so the cascading submenu
                // clears the root border by ANCHOR_GAP on both right and flipped-left sides.
                let sub_anchor = Rect::from_min_max(
                    pos2(pop_lay.panel_rect.left(), anchor_row.top()),
                    pos2(pop_lay.panel_rect.right(), anchor_row.bottom()),
                );
                let sub_w = sub.width.min(
                    (props.viewport.width() - popover::VIEWPORT_MARGIN * 2.0 - pad.horizontal())
                        .max(120.0),
                );
                let sub_props = option_list::Props::new(sub.items)
                    .width(sub_w)
                    .max_height(props.max_height)
                    .density(props.density);
                let measured_sub = option_list::measure(&state.submenu_list, &sub_props, m);
                let sub_pop_props = popover::Props::new(
                    popover::Anchor::right_of(sub_anchor),
                    Size::new(sub_w, measured_sub.rect.height()),
                    props.viewport,
                )
                .padding(pad);
                let sub_pop_lay = popover::layout(&sub_pop_props);
                let sub_list_lay = option_list::layout(
                    &state.submenu_list,
                    &sub_props,
                    sub_pop_lay.content_rect.min,
                    m,
                );
                (Some(sub_pop_lay), Some(sub_list_lay))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        Layout {
            trigger,
            popover: Some(pop_lay),
            list: Some(list_lay),
            slider_divider_y,
            slider: slider_lay,
            submenu_popover,
            submenu_list,
            back_row: None,
            compact_submenu_active: false,
        }
    }

    /// **Phase 3a — Paint only the inline trigger button (`&State`, `&Layout`, pure)**.
    ///
    /// Use paired with [`paint_overlay`] when the trigger sits inside a clipped
    /// scroll viewport so the floating menu paints unclipped above everything.
    pub fn paint_trigger(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let mut trig_props = props.trigger;
        if state.is_open() {
            trig_props = trig_props.selected(true);
        }
        button::paint(&state.trigger, &trig_props, &layout.trigger, cs, p);
    }

    /// **Phase 3b — Paint only the floating popover + cascading submenu (`&State`, `&Layout`, pure)**.
    pub fn paint_overlay(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        if let Some(pop_lay) = &layout.popover {
            let pop_props = popover::Props::new(
                popover::Anchor::Rect { rect: layout.trigger.rect, prefer: props.prefer },
                Size::new(pop_lay.content_rect.width(), pop_lay.content_rect.height()),
                props.viewport,
            );
            popover::paint(&state.popover, &pop_props, pop_lay, cs, p, |p| {
                let paint_inner = |p: &mut PaintCtx<'_>| {
                    if layout.compact_submenu_active {
                        if let Some(back) = &layout.back_row {
                            if state.back_hovered || state.back_pressed {
                                let fill = if state.back_pressed {
                                    cs.neutral.fill_active
                                } else {
                                    cs.neutral.fill_hover
                                };
                                p.rect_filled(
                                    back.rect.shrink(1.0),
                                    Radii::control(back.rect.height()),
                                    fill,
                                );
                            }
                            paint_icon_centered(
                                p,
                                back.icon_center,
                                phosphor::CARET_LEFT,
                                14.0,
                                IconVariant::Regular,
                                Ink::Secondary.resolve(cs),
                            );
                            back.label.0.paint_at(p, back.label.1, Ink::Primary.resolve(cs));
                            p.line_segment(
                                [
                                    pos2(pop_lay.content_rect.left() + Space::S8.pts(), back.divider_y),
                                    pos2(pop_lay.content_rect.right() - Space::S8.pts(), back.divider_y),
                                ],
                                hairline(cs),
                            );
                        }
                        if let (Some(sub), Some(sub_list_lay)) = (props.submenu, &layout.submenu_list) {
                            let sub_props = option_list::Props::new(sub.items)
                                .width(sub_list_lay.rect.width())
                                .max_height(props.max_height)
                                .density(props.density);
                            option_list::paint(&state.submenu_list, &sub_props, sub_list_lay, cs, p);
                        }
                    } else {
                        if let Some(list_lay) = &layout.list {
                            let list_props = option_list::Props::new(props.items)
                                .width(list_lay.rect.width())
                                .max_height(props.max_height)
                                .density(props.density);
                            option_list::paint(&state.list, &list_props, list_lay, cs, p);
                        }
                        if let Some(div_y) = layout.slider_divider_y {
                            p.line_segment(
                                [
                                    pos2(pop_lay.content_rect.left() + Space::S8.pts(), div_y),
                                    pos2(pop_lay.content_rect.right() - Space::S8.pts(), div_y),
                                ],
                                hairline(cs),
                            );
                        }
                        if let (Some(sl_props), Some(sl_lay)) = (&props.slider, &layout.slider) {
                            slider::paint(&state.slider, sl_props, sl_lay, cs, p);
                        }
                    }
                };

                if props.use_page_slide() {
                    state.page_slide.paint(p, paint_inner);
                } else {
                    paint_inner(p);
                }
            });
        }

        // Desktop cascading submenu popover paints strictly in front of the root popover.
        if let (Some(sub), Some(sub_pop), Some(sub_list)) =
            (props.submenu, &layout.submenu_popover, &layout.submenu_list)
        {
            if let Some(exp) = state.safe_triangle.expires_at() {
                if p.time < exp {
                    p.invalid_after(exp);
                }
            }
            let sub_pop_props = popover::Props::new(
                popover::Anchor::right_of(state.submenu_anchor_rect.unwrap_or(sub_pop.panel_rect)),
                Size::new(sub_pop.content_rect.width(), sub_pop.content_rect.height()),
                props.viewport,
            );
            let sub_list_props = option_list::Props::new(sub.items)
                .width(sub_list.rect.width())
                .max_height(props.max_height)
                .density(props.density);
            popover::paint(&state.submenu_popover, &sub_pop_props, sub_pop, cs, p, |p| {
                option_list::paint(&state.submenu_list, &sub_list_props, sub_list, cs, p);
            });
        }
    }

    /// **Phase 3 — Paint trigger + floating popover together (`&State`, `&Layout`, pure)**.
    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        paint_trigger(state, props, layout, cs, p);
        paint_overlay(state, props, layout, cs, p);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Filterable Combobox / Palette
// ─────────────────────────────────────────────────────────────────────────────

/// Filterable combobox / command palette popover (`combobox::{Props, State, Layout, Output, Item}`).
///
/// Combines a focused top search [`text_input`](crate::controls::text_input) with
/// a live-filtered [`option_list`] and
/// automatic matched-substring highlighting. Typing never loses focus while
/// `↑`/`↓`/`Home`/`End` rove the results list; `Enter` activates the highlighted
/// match; `Esc` clears a non-empty query first and dismisses when empty.
pub mod combobox {
    use egui::{Color32, Key, Rect, pos2};

    use super::{FilteredOption, group_filtered_by_section, match_candidate};
    use crate::containers::overlay::{option_list, popover};
    use crate::controls::text_input;
    use crate::core::{FrameEffects, FrameInput, Insets, MeasureCtx, PaintCtx, Size};
    use crate::primitives::status;
    use crate::tokens::{ColorSystem, Space, hairline};

    const DEFAULT_WIDTH: f32 = 320.0;
    const DEFAULT_MAX_LIST_HEIGHT: f32 = 256.0;
    const DIVIDER_GAP: f32 = Space::S4.pts();

    /// One searchable option inside a [`super::combobox`].
    #[derive(Clone, Copy, Debug)]
    pub struct Item<'a> {
        pub id: usize,
        pub label: &'a str,
        pub subtitle: Option<&'a str>,
        pub keywords: &'a [&'a str],
        pub icon: Option<&'static str>,
        pub swatch: Option<Color32>,
        pub section: Option<&'a str>,
        pub trailing_detail: Option<&'a str>,
        pub trailing_keycap: Option<&'a str>,
        pub trailing_badge: Option<(&'a str, status::Tone)>,
        pub selected: bool,
        pub disabled: bool,
    }

    impl<'a> Item<'a> {
        pub const fn new(id: usize, label: &'a str) -> Self {
            Self {
                id,
                label,
                subtitle: None,
                keywords: &[],
                icon: None,
                swatch: None,
                section: None,
                trailing_detail: None,
                trailing_keycap: None,
                trailing_badge: None,
                selected: false,
                disabled: false,
            }
        }

        pub const fn subtitle(mut self, subtitle: &'a str) -> Self {
            self.subtitle = Some(subtitle);
            self
        }

        pub const fn keywords(mut self, keywords: &'a [&'a str]) -> Self {
            self.keywords = keywords;
            self
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn swatch(mut self, color: Color32) -> Self {
            self.swatch = Some(color);
            self
        }

        pub const fn section(mut self, section: &'a str) -> Self {
            self.section = Some(section);
            self
        }

        pub const fn trailing_detail(mut self, detail: &'a str) -> Self {
            self.trailing_detail = Some(detail);
            self
        }

        pub const fn trailing_keycap(mut self, keycap: &'a str) -> Self {
            self.trailing_keycap = Some(keycap);
            self
        }

        pub const fn trailing_badge(mut self, label: &'a str, tone: status::Tone) -> Self {
            self.trailing_badge = Some((label, tone));
            self
        }

        pub const fn selected(mut self, selected: bool) -> Self {
            self.selected = selected;
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }
    }

    /// Filter and rank `items` against `query`, returning exact UTF-8 byte
    /// `match_range` spans on each item's `label` for highlighting.
    pub fn filter_options(query: &str, items: &[Item<'_>]) -> Vec<FilteredOption> {
        let mut results: Vec<FilteredOption> = items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let (score, match_range) =
                    match_candidate(query, item.label, item.keywords, item.subtitle)?;
                Some(FilteredOption { source_index: idx, id: item.id, score, match_range })
            })
            .collect();
        if !query.trim().is_empty() {
            results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.source_index.cmp(&b.source_index)));
        }
        results
    }

    fn build_option_items<'a>(query: &str, items: &'a [Item<'a>]) -> (Vec<option_list::Item<'a>>, usize) {
        let filtered = filter_options(query, items);
        let count = filtered.len();
        let list_items = group_filtered_by_section(
            &filtered,
            items,
            |it| it.section,
            |it, match_range| {
                let mut row = option_list::OptionRow::new(it.id, it.label)
                    .selected(it.selected)
                    .disabled(it.disabled);
                if let Some(sub) = it.subtitle {
                    row = row.subtitle(sub);
                }
                if let Some(ic) = it.icon {
                    row = row.icon(ic);
                }
                if let Some(sw) = it.swatch {
                    row = row.swatch(sw);
                }
                if let Some(td) = it.trailing_detail {
                    row = row.trailing_detail(td);
                }
                if let Some(kc) = it.trailing_keycap {
                    row = row.trailing_keycap(kc);
                }
                if let Some((b_lbl, tone)) = it.trailing_badge {
                    row = row.trailing_badge(b_lbl, tone);
                }
                if let Some((lo, hi)) = match_range {
                    row = row.match_range(lo, hi);
                }
                row
            },
        );
        (list_items, count)
    }

    /// Declarative configuration for a filterable combobox (`combobox::Props`).
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub anchor: popover::Anchor,
        pub placeholder: &'a str,
        pub items: &'a [Item<'a>],
        pub viewport: Rect,
        pub width: f32,
        pub max_list_height: f32,
        pub density: option_list::Density,
        pub empty_label: &'a str,
        pub scrim: bool,
        pub close_on_outside_click: bool,
    }

    impl<'a> Props<'a> {
        pub const fn new(
            anchor: popover::Anchor,
            placeholder: &'a str,
            items: &'a [Item<'a>],
            viewport: Rect,
        ) -> Self {
            Self {
                anchor,
                placeholder,
                items,
                viewport,
                width: DEFAULT_WIDTH,
                max_list_height: DEFAULT_MAX_LIST_HEIGHT,
                density: option_list::Density::Default,
                empty_label: "No matches",
                scrim: false,
                close_on_outside_click: true,
            }
        }

        pub const fn width(mut self, width: f32) -> Self {
            self.width = width;
            self
        }

        pub const fn max_list_height(mut self, height: f32) -> Self {
            self.max_list_height = height;
            self
        }

        pub const fn density(mut self, density: option_list::Density) -> Self {
            self.density = density;
            self
        }

        pub const fn empty_label(mut self, label: &'a str) -> Self {
            self.empty_label = label;
            self
        }

        pub const fn scrim(mut self, scrim: bool) -> Self {
            self.scrim = scrim;
            self
        }

        pub const fn close_on_outside_click(mut self, close: bool) -> Self {
            self.close_on_outside_click = close;
            self
        }

        fn search_props(&self) -> text_input::Props<'a> {
            text_input::Props::search(self.placeholder).compact(true)
        }
    }

    /// Retained combobox state — mutated ONLY by [`handle_input`].
    #[derive(Clone, Debug, Default)]
    pub struct State {
        pub popover: popover::State,
        pub input: text_input::State,
        pub list: option_list::State,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                popover: popover::State::new(),
                input: text_input::State::new(),
                list: option_list::State::new(),
            }
        }

        #[inline]
        pub const fn is_open(&self) -> bool {
            self.popover.is_open()
        }

        #[inline]
        pub fn is_visible(&self, now: f64) -> bool {
            self.popover.is_visible(now)
        }

        #[inline]
        pub fn query(&self) -> &str {
            &self.input.text
        }

        pub fn open(&mut self, now: f64) {
            self.popover.open(now);
            self.input.focus(now);
            self.list.reset();
            self.list.highlighted = Some(0);
        }

        pub fn open_instant(&mut self, now: f64) {
            self.popover.open_instant();
            self.input.focus(now);
            self.list.reset();
            self.list.highlighted = Some(0);
        }

        pub fn close(&mut self, now: f64) {
            self.popover.close(now);
            self.input.blur();
        }

        pub fn clear_query(&mut self) {
            self.input.clear();
            self.list.reset();
            self.list.highlighted = Some(0);
        }
    }

    /// Output emitted by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub activated: Option<usize>,
        pub query_changed: bool,
        pub dismissed: bool,
        pub restore_focus: bool,
        pub occludes_pointer: bool,
        pub consumed_keyboard: bool,
        pub effects: FrameEffects,
    }

    /// Placed combobox geometry produced by [`layout`].
    #[derive(Clone)]
    pub struct Layout {
        pub popover: popover::Layout,
        pub input: text_input::Layout,
        pub divider_y: f32,
        pub list: option_list::Layout,
        pub match_count: usize,
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Routes typing straight to `text_input`, routes `↑`/`↓`/`Home`/`End`/`Enter`
    /// to `option_list` without blurring text focus, and handles two-stage `Esc`
    /// (clear non-empty query first, close when empty).
    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut out = Output::default();

        if !state.is_open() {
            let pop_props = popover::Props::new(props.anchor, Size::ZERO, props.viewport)
                .scrim(props.scrim)
                .close_on_outside_click(props.close_on_outside_click);
            let pop_out = popover::handle_input(&mut state.popover, &pop_props, None, input);
            out.restore_focus = pop_out.restore_focus;
            out.effects.merge(pop_out.effects);
            return out;
        }

        // Keep search input focused throughout the open combobox lifecycle.
        if !state.input.focused {
            state.input.focus(input.time);
        }

        // 1. Two-stage Escape: clear query first if non-empty; close if already empty.
        if input.key_pressed(Key::Escape) {
            if !state.input.text.is_empty() {
                state.input.clear();
                state.input.focus(input.time);
                state.list.highlighted = Some(0);
                state.list.scroll.offset = 0.0;
                out.query_changed = true;
                out.consumed_keyboard = true;
                out.occludes_pointer = true;
                out.effects.request_repaint();
                return out;
            }
            state.close(input.time);
            out.dismissed = true;
            out.restore_focus = true;
            out.consumed_keyboard = true;
            out.occludes_pointer = true;
            out.effects.request_repaint();
            return out;
        }

        // 2. Partition keyboard events: navigation + activation go to option_list;
        //    all typing & horizontal editing go to text_input.
        let mut text_frame = input.clone();
        text_frame.keys.retain(|k| {
            !(k.modifiers.is_none()
                && matches!(
                    k.key,
                    Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::Enter | Key::Tab | Key::Escape
                ))
        });

        let pointer_in_panel = layout
            .zip(input.pointer.pos)
            .is_some_and(|(l, p)| l.popover.panel_rect.contains(p));
        let pointer_in_input = layout
            .zip(input.pointer.pos)
            .is_some_and(|(l, p)| l.input.field_rect.contains(p));
        // Prevent clicking an option row from blurring the search input before activation runs.
        if pointer_in_panel && !pointer_in_input {
            text_frame = text_frame.occlude_pointer();
        }

        let search_props = props.search_props();
        let in_out = text_input::handle_input(
            &mut state.input,
            &search_props,
            layout.map(|l| &l.input),
            &text_frame,
        );
        out.effects.merge(in_out.effects);
        out.query_changed |= in_out.changed;
        out.consumed_keyboard |= in_out.consumed_keyboard;

        // Keep input focused when open (clicking inside panel never blurs it).
        if pointer_in_panel {
            state.input.focused = true;
        }

        // Build current filtered option rows (using updated query if changed this frame).
        let (filtered_items, match_count) = build_option_items(&state.input.text, props.items);

        if in_out.changed {
            state.list.highlighted = (match_count > 0).then_some(0);
            state.list.scroll.offset = 0.0;
        } else if state.list.highlighted.is_none() && match_count > 0 {
            state.list.highlighted = Some(0);
        }

        // 3. Option list input (roving arrows, Home/End, Enter, wheel, click).
        let mut list_frame = input.clone();
        list_frame.text.clear();
        list_frame.keys.retain(|k| {
            k.modifiers.is_none()
                && matches!(
                    k.key,
                    Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::Enter | Key::Tab
                )
        });
        let list_props = option_list::Props::new(&filtered_items)
            .width(props.width)
            .max_height(props.max_list_height)
            .density(props.density)
            .empty_label(props.empty_label)
            .keyboard_active(true);
        // When query changed this frame, previous layout belongs to the stale list; pass None
        // so option_list computes meta from the fresh filtered items.
        let list_lay = if in_out.changed { None } else { layout.map(|l| &l.list) };
        let list_out = option_list::handle_input(&mut state.list, &list_props, list_lay, &list_frame);
        out.effects.merge(list_out.effects);
        out.consumed_keyboard |= list_out.consumed_keyboard;

        if let Some(id) = list_out.activated {
            state.close(input.time);
            out.activated = Some(id);
            out.restore_focus = true;
            out.occludes_pointer = true;
            out.effects.request_repaint();
            return out;
        }

        // 4. Popover outside-click & scrim occlusion (Escape already handled above).
        let pop_props = popover::Props::new(
            props.anchor,
            layout.map_or(Size::new(props.width, 160.0), |l| {
                Size::new(l.popover.content_rect.width(), l.popover.content_rect.height())
            }),
            props.viewport,
        )
        .scrim(props.scrim)
        .close_on_outside_click(props.close_on_outside_click)
        .close_on_escape(false);
        let pop_out = popover::handle_input(
            &mut state.popover,
            &pop_props,
            layout.map(|l| &l.popover),
            input,
        );
        out.effects.merge(pop_out.effects);
        out.occludes_pointer |= pop_out.occludes_pointer;
        out.consumed_keyboard |= pop_out.consumed_keyboard;
        if pop_out.dismissed {
            state.input.blur();
            out.dismissed = true;
            out.restore_focus = true;
        }

        out
    }

    /// **Phase 2 — Measure & place combobox popover (`&State`, `&Props`, pure)**.
    pub fn layout(state: &State, props: &Props<'_>, m: &MeasureCtx<'_>) -> Option<Layout> {
        if !state.is_visible(m.time()) {
            return None;
        }

        let pad = Insets::uniform(Space::S8.pts());
        let inner_w = props
            .width
            .min((props.viewport.width() - popover::VIEWPORT_MARGIN * 2.0 - pad.horizontal()).max(160.0));

        let search_props = props.search_props();
        let measured_input = text_input::measure_width(&state.input, &search_props, inner_w, m);
        let input_h = measured_input.rect.height();

        let (filtered_items, match_count) = build_option_items(&state.input.text, props.items);
        let list_props = option_list::Props::new(&filtered_items)
            .width(inner_w)
            .max_height(props.max_list_height)
            .density(props.density)
            .empty_label(props.empty_label);
        let measured_list = option_list::measure(&state.list, &list_props, m);

        let content_h = input_h + DIVIDER_GAP * 2.0 + 1.0 + measured_list.rect.height();
        let pop_props = popover::Props::new(props.anchor, Size::new(inner_w, content_h), props.viewport)
            .padding(pad)
            .scrim(props.scrim)
            .close_on_outside_click(props.close_on_outside_click);
        let pop_lay = popover::layout(&pop_props);
        let cr = pop_lay.content_rect;

        let input_lay = text_input::layout(&state.input, &search_props, cr.min, cr.width(), m);
        let divider_y = (input_lay.rect.bottom() + DIVIDER_GAP).round();
        let list_origin = pos2(cr.left(), divider_y + DIVIDER_GAP + 1.0);
        let list_lay = option_list::layout(&state.list, &list_props, list_origin, m);

        Some(Layout {
            popover: pop_lay,
            input: input_lay,
            divider_y,
            list: list_lay,
            match_count,
        })
    }

    /// **Phase 3 — Paint combobox popover (`&State`, `&Props`, `&Layout`, pure)**.
    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let pop_props = popover::Props::new(
            props.anchor,
            Size::new(layout.popover.content_rect.width(), layout.popover.content_rect.height()),
            props.viewport,
        )
        .scrim(props.scrim);
        let search_props = props.search_props();
        let list_props = option_list::Props::new(&[])
            .width(layout.list.rect.width())
            .max_height(props.max_list_height)
            .density(props.density)
            .empty_label(props.empty_label);

        popover::paint(&state.popover, &pop_props, &layout.popover, cs, p, |p| {
            text_input::paint(&state.input, &search_props, &layout.input, cs, p);
            p.line_segment(
                [
                    pos2(layout.popover.content_rect.left(), layout.divider_y),
                    pos2(layout.popover.content_rect.right(), layout.divider_y),
                ],
                hairline(cs),
            );
            option_list::paint(&state.list, &list_props, &layout.list, cs, p);
        });
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Inline Caret-Anchored Slash / Completion Picker
// ─────────────────────────────────────────────────────────────────────────────

/// Caret-anchored `/` slash & inline completion picker (`inline::{Props, State, Layout, Output, InlineItem}`).
///
/// Attaches to an external editor or composer without ever stealing text focus:
/// intercepts ONLY `ArrowUp`/`ArrowDown`/`Home`/`End`/`Enter`/`Tab`/`Escape`
/// while open, passing all normal typing and horizontal caret keys straight
/// through to the host editor.
pub mod inline {
    use egui::{Key, Rect};

    use super::{FilteredOption, group_filtered_by_section, match_candidate};
    use crate::containers::overlay::{option_list, popover};
    use crate::core::{FrameEffects, FrameInput, Insets, MeasureCtx, PaintCtx, Size};
    use crate::tokens::{ColorSystem, Space};

    const DEFAULT_WIDTH: f32 = 276.0;
    const DEFAULT_MAX_HEIGHT: f32 = 240.0;

    /// One command or completion entry in an [`super::inline`] caret picker.
    #[derive(Clone, Copy, Debug)]
    pub struct InlineItem<'a> {
        pub id: usize,
        pub label: &'a str,
        pub keywords: &'a [&'a str],
        pub subtitle: Option<&'a str>,
        pub icon: Option<&'static str>,
        pub section: Option<&'a str>,
        pub trailing_keycap: Option<&'a str>,
        pub disabled: bool,
    }

    impl<'a> InlineItem<'a> {
        pub const fn new(id: usize, label: &'a str) -> Self {
            Self {
                id,
                label,
                keywords: &[],
                subtitle: None,
                icon: None,
                section: None,
                trailing_keycap: None,
                disabled: false,
            }
        }

        pub const fn keywords(mut self, keywords: &'a [&'a str]) -> Self {
            self.keywords = keywords;
            self
        }

        pub const fn subtitle(mut self, subtitle: &'a str) -> Self {
            self.subtitle = Some(subtitle);
            self
        }

        pub const fn icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub const fn section(mut self, section: &'a str) -> Self {
            self.section = Some(section);
            self
        }

        pub const fn trailing_keycap(mut self, keycap: &'a str) -> Self {
            self.trailing_keycap = Some(keycap);
            self
        }

        pub const fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }
    }

    /// Filter inline commands by `label`, `keywords`, and `subtitle`.
    pub fn filter_items(query: &str, items: &[InlineItem<'_>]) -> Vec<FilteredOption> {
        let mut results: Vec<FilteredOption> = items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let (score, match_range) =
                    match_candidate(query, item.label, item.keywords, item.subtitle)?;
                Some(FilteredOption { source_index: idx, id: item.id, score, match_range })
            })
            .collect();
        if !query.trim().is_empty() {
            results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.source_index.cmp(&b.source_index)));
        }
        results
    }

    fn build_option_items<'a>(
        query: &str,
        items: &'a [InlineItem<'a>],
    ) -> (Vec<option_list::Item<'a>>, usize) {
        let filtered = filter_items(query, items);
        let count = filtered.len();
        let list_items = group_filtered_by_section(
            &filtered,
            items,
            |it| it.section,
            |it, match_range| {
                let mut row = option_list::OptionRow::new(it.id, it.label).disabled(it.disabled);
                if let Some(sub) = it.subtitle {
                    row = row.subtitle(sub);
                }
                if let Some(ic) = it.icon {
                    row = row.icon(ic);
                }
                if let Some(kc) = it.trailing_keycap {
                    row = row.trailing_keycap(kc);
                }
                if let Some((lo, hi)) = match_range {
                    row = row.match_range(lo, hi);
                }
                row
            },
        );
        (list_items, count)
    }

    /// Declarative configuration for a caret-anchored inline picker (`inline::Props`).
    #[derive(Clone, Copy, Debug)]
    pub struct Props<'a> {
        pub caret_rect: Rect,
        pub query: &'a str,
        pub items: &'a [InlineItem<'a>],
        pub viewport: Rect,
        pub width: f32,
        pub max_height: f32,
        pub density: option_list::Density,
        pub empty_label: &'a str,
    }

    impl<'a> Props<'a> {
        pub const fn new(
            caret_rect: Rect,
            query: &'a str,
            items: &'a [InlineItem<'a>],
            viewport: Rect,
        ) -> Self {
            Self {
                caret_rect,
                query,
                items,
                viewport,
                width: DEFAULT_WIDTH,
                max_height: DEFAULT_MAX_HEIGHT,
                density: option_list::Density::Default,
                empty_label: "No commands",
            }
        }

        pub const fn width(mut self, width: f32) -> Self {
            self.width = width;
            self
        }

        pub const fn max_height(mut self, max_height: f32) -> Self {
            self.max_height = max_height;
            self
        }

        pub const fn density(mut self, density: option_list::Density) -> Self {
            self.density = density;
            self
        }

        pub const fn empty_label(mut self, label: &'a str) -> Self {
            self.empty_label = label;
            self
        }
    }

    /// Retained inline picker state — mutated ONLY by [`handle_input`].
    #[derive(Clone, Debug, Default)]
    pub struct State {
        pub popover: popover::State,
        pub list: option_list::State,
        last_query: String,
    }

    impl State {
        pub const fn new() -> Self {
            Self {
                popover: popover::State::new(),
                list: option_list::State::new(),
                last_query: String::new(),
            }
        }

        #[inline]
        pub const fn is_open(&self) -> bool {
            self.popover.is_open()
        }

        #[inline]
        pub fn is_visible(&self, now: f64) -> bool {
            self.popover.is_visible(now)
        }

        pub fn open(&mut self, now: f64) {
            self.popover.open(now);
            self.list.reset();
            self.list.highlighted = Some(0);
        }

        pub fn open_instant(&mut self) {
            self.popover.open_instant();
            self.list.reset();
            self.list.highlighted = Some(0);
        }

        pub fn close(&mut self, now: f64) {
            self.popover.close(now);
        }

        pub fn close_instant(&mut self) {
            self.popover.close_instant();
        }
    }

    /// Output emitted by [`handle_input`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Output {
        pub accepted: Option<usize>,
        pub dismissed: bool,
        /// True ONLY when `ArrowUp`/`ArrowDown`/`Home`/`End`/`Enter`/`Tab`/`Escape`
        /// was intercepted; normal typing always passes through with `false`.
        pub consumed_keyboard: bool,
        pub occludes_pointer: bool,
        pub effects: FrameEffects,
    }

    /// Placed caret-anchored picker geometry produced by [`layout`].
    #[derive(Clone)]
    pub struct Layout {
        pub popover: popover::Layout,
        pub list: option_list::Layout,
        pub match_count: usize,
    }

    /// Strip only the keys owned by an open [`super::inline`] picker so a host editor
    /// can safely receive every other key and typed character in the same frame.
    pub fn strip_consumed_keys(input: &FrameInput) -> FrameInput {
        let mut out = input.clone();
        out.keys.retain(|k| {
            !(k.modifiers.is_none()
                && matches!(
                    k.key,
                    Key::ArrowUp
                        | Key::ArrowDown
                        | Key::Home
                        | Key::End
                        | Key::Enter
                        | Key::Tab
                        | Key::Escape
                ))
        });
        out
    }

    /// **Phase 1 — Input (`&mut State`)**.
    ///
    /// Intercepts ONLY `ArrowUp`/`ArrowDown`/`Home`/`End`/`Enter`/`Tab`/`Escape`
    /// while open; never steals focus or swallows normal text input.
    pub fn handle_input(
        state: &mut State,
        props: &Props<'_>,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut out = Output::default();
        if !state.is_open() {
            return out;
        }

        if input.key_pressed(Key::Escape) {
            state.close(input.time);
            out.dismissed = true;
            out.consumed_keyboard = true;
            out.effects.request_repaint();
            return out;
        }

        let (filtered_items, match_count) = build_option_items(props.query, props.items);
        let query_changed = state.last_query != props.query;
        if query_changed {
            state.last_query.clear();
            state.last_query.push_str(props.query);
            state.list.highlighted = (match_count > 0).then_some(0);
            state.list.scroll.offset = 0.0;
            out.effects.request_repaint();
        } else if state.list.highlighted.is_none() && match_count > 0 {
            state.list.highlighted = Some(0);
        }

        // Only forward the exact non-focus-stealing navigation/accept keys to option_list.
        let mut list_frame = input.clone();
        list_frame.text.clear();
        list_frame.keys.retain(|k| {
            k.modifiers.is_none()
                && matches!(
                    k.key,
                    Key::ArrowUp | Key::ArrowDown | Key::Home | Key::End | Key::Enter | Key::Tab
                )
        });

        let list_props = option_list::Props::new(&filtered_items)
            .width(props.width)
            .max_height(props.max_height)
            .density(props.density)
            .empty_label(props.empty_label)
            .keyboard_active(true);
        let list_lay = if query_changed { None } else { layout.map(|l| &l.list) };
        let list_out = option_list::handle_input(&mut state.list, &list_props, list_lay, &list_frame);
        out.effects.merge(list_out.effects);
        out.consumed_keyboard |= list_out.consumed_keyboard;

        if let Some(id) = list_out.activated {
            state.close(input.time);
            out.accepted = Some(id);
            out.occludes_pointer = true;
            out.effects.request_repaint();
            return out;
        }

        // Pointer occlusion inside panel + outside-click dismissal (never touches Escape).
        let pop_props = popover::Props::new(
            popover::Anchor::Caret(props.caret_rect),
            layout.map_or(Size::new(props.width, 120.0), |l| {
                Size::new(l.popover.content_rect.width(), l.popover.content_rect.height())
            }),
            props.viewport,
        )
        .close_on_escape(false)
        .close_on_outside_click(true);
        let pop_out = popover::handle_input(
            &mut state.popover,
            &pop_props,
            layout.map(|l| &l.popover),
            input,
        );
        out.effects.merge(pop_out.effects);
        out.occludes_pointer |= pop_out.occludes_pointer;
        if pop_out.dismissed {
            out.dismissed = true;
        }

        out
    }

    /// **Phase 2 — Measure & anchor inline picker at `props.caret_rect` (`&State`, pure)**.
    pub fn layout(state: &State, props: &Props<'_>, m: &MeasureCtx<'_>) -> Option<Layout> {
        if !state.is_visible(m.time()) {
            return None;
        }

        let pad = Insets::uniform(Space::S4.pts());
        let inner_w = props
            .width
            .min((props.viewport.width() - popover::VIEWPORT_MARGIN * 2.0 - pad.horizontal()).max(140.0));
        let (filtered_items, match_count) = build_option_items(props.query, props.items);
        let list_props = option_list::Props::new(&filtered_items)
            .width(inner_w)
            .max_height(props.max_height)
            .density(props.density)
            .empty_label(props.empty_label);
        let measured = option_list::measure(&state.list, &list_props, m);

        let pop_props = popover::Props::new(
            popover::Anchor::Caret(props.caret_rect),
            Size::new(inner_w, measured.rect.height()),
            props.viewport,
        )
        .padding(pad);
        let pop_lay = popover::layout(&pop_props);
        let list_lay = option_list::layout(&state.list, &list_props, pop_lay.content_rect.min, m);

        Some(Layout { popover: pop_lay, list: list_lay, match_count })
    }

    /// **Phase 3 — Paint inline caret picker (`&State`, `&Props`, `&Layout`, pure)**.
    pub fn paint(
        state: &State,
        props: &Props<'_>,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let pop_props = popover::Props::new(
            popover::Anchor::Caret(props.caret_rect),
            Size::new(layout.popover.content_rect.width(), layout.popover.content_rect.height()),
            props.viewport,
        );
        let list_props = option_list::Props::new(&[])
            .width(layout.list.rect.width())
            .max_height(props.max_height)
            .density(props.density)
            .empty_label(props.empty_label);
        popover::paint(&state.popover, &pop_props, &layout.popover, cs, p, |p| {
            option_list::paint(&state.list, &list_props, &layout.list, cs, p);
        });
    }
}

#[cfg(test)]
mod tests {
    use egui::{Key, LayerId, Modifiers, Order, Rect, pos2, vec2};
    use workspace_rs::style::phosphor;
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;
    use crate::containers::overlay::{option_list, popover};
    use crate::controls::value::slider;
    use crate::core::{FrameInput, MeasureCtx, PaintCtx};
    use crate::primitives::button;
    use crate::tokens::{ColorSystem, Contrast, ThemeSeed};

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        workspace_rs::register_fonts(&mut fonts);
        crate::tokens::register_icon_fonts(&mut fonts);
        ctx.set_fonts(fonts);
        let _fs = workspace_rs::register_font_system(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        ctx.end_pass().textures_delta.clear();
        ctx
    }

    #[test]
    fn combobox_filter_ranking_and_exact_match_ranges() {
        let items = [
            combobox::Item::new(1, "New Folder").keywords(&["dir", "create"]),
            combobox::Item::new(2, "Folder Settings").keywords(&["config"]),
            combobox::Item::new(3, "Archive Note").subtitle("Move into folder"),
            combobox::Item::new(4, "Formatting Guide"),
        ];

        let res = combobox::filter_options("fol", &items);
        assert_eq!(res.len(), 3);
        // Exact prefix "Folder Settings" ranks ahead of word-boundary "New Folder" and subtitle match.
        assert_eq!(res[0].id, 2);
        assert_eq!(res[0].match_range, Some((0, 3)));
        assert_eq!(&items[res[0].source_index].label[0..3], "Fol");

        assert_eq!(res[1].id, 1);
        assert_eq!(res[1].match_range, Some((4, 7)));
        assert_eq!(&items[res[1].source_index].label[4..7], "Fol");

        // Subtitle match carries None label range.
        assert_eq!(res[2].id, 3);
        assert_eq!(res[2].match_range, None);

        // Fuzzy subsequence match ("fmg" -> "Formatting Guide") produces valid UTF-8 byte bounds.
        let fuzzy = combobox::filter_options("fmg", &items);
        assert_eq!(fuzzy.len(), 1);
        assert_eq!(fuzzy[0].id, 4);
        let (lo, hi) = fuzzy[0].match_range.expect("fuzzy match range");
        assert!(lo < hi && hi <= items[3].label.len());
    }

    #[test]
    fn combobox_typing_arrows_enter_and_two_stage_escape() {
        let ctx = test_ctx();
        let m = MeasureCtx::new(&ctx, 1.0);
        let vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let items = [
            combobox::Item::new(10, "Roadmap").section("NOTES"),
            combobox::Item::new(11, "Architecture").section("NOTES"),
            combobox::Item::new(12, "Archive All").section("COMMANDS"),
        ];
        let props = combobox::Props::new(popover::Anchor::command_palette(), "Filter…", &items, vp);

        let mut st = combobox::State::new();
        st.open_instant(1.0);
        let lay = combobox::layout(&st, &props, &m).expect("open combobox has layout");
        assert_eq!(lay.match_count, 3);

        // Type "arc" -> filters to Archive All (12, shorter exact prefix) & Architecture (11),
        // keeps focus, and highlights first match.
        let mut type_in = FrameInput::idle(1.1, 0.016, vp.size());
        type_in.text = "arc".to_owned();
        let o1 = combobox::handle_input(&mut st, &props, Some(&lay), &type_in);
        assert!(o1.query_changed);
        assert!(o1.consumed_keyboard);
        assert!(st.input.focused);
        assert_eq!(st.query(), "arc");
        assert_eq!(st.list.highlighted, Some(0));

        // ArrowDown roves to index 1 (Architecture = 11) without losing text focus.
        let lay2 = combobox::layout(&st, &props, &MeasureCtx::new(&ctx, 1.15)).unwrap();
        assert_eq!(lay2.match_count, 2);
        let down = FrameInput::idle(1.2, 0.016, vp.size()).with_key(Key::ArrowDown, Modifiers::NONE);
        let o2 = combobox::handle_input(&mut st, &props, Some(&lay2), &down);
        assert!(o2.consumed_keyboard);
        assert!(st.input.focused);
        assert_eq!(st.list.highlighted, Some(1));

        // Enter activates Architecture (11) and emits restore_focus.
        let enter = FrameInput::idle(1.25, 0.016, vp.size()).with_key(Key::Enter, Modifiers::NONE);
        let o3 = combobox::handle_input(&mut st, &props, Some(&lay2), &enter);
        assert_eq!(o3.activated, Some(11));
        assert!(o3.restore_focus);
        assert!(!st.is_open());

        // Re-open with query: first Esc clears query; second Esc closes with restore_focus.
        st.open_instant(2.0);
        st.input.set_text("road");
        let esc1 = FrameInput::idle(2.1, 0.016, vp.size()).with_key(Key::Escape, Modifiers::NONE);
        let o4 = combobox::handle_input(&mut st, &props, Some(&lay), &esc1);
        assert!(o4.query_changed);
        assert!(!o4.dismissed);
        assert!(st.is_open());
        assert_eq!(st.query(), "");

        let esc2 = FrameInput::idle(2.2, 0.016, vp.size()).with_key(Key::Escape, Modifiers::NONE);
        let o5 = combobox::handle_input(&mut st, &props, Some(&lay), &esc2);
        assert!(o5.dismissed);
        assert!(o5.restore_focus);
        assert!(!st.is_open());
    }

    #[test]
    fn inline_picker_never_steals_typing_and_matches_keywords_and_flips_caret() {
        let ctx = test_ctx();
        let vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 400.0));
        // Caret near bottom so popover flips ABOVE caret automatically.
        let caret = Rect::from_min_size(pos2(120.0, 360.0), vec2(2.0, 18.0));
        let items = [
            inline::InlineItem::new(1, "Table").keywords(&["grid", "columns"]).section("INSERT"),
            inline::InlineItem::new(2, "Callout").keywords(&["alert", "note"]).section("INSERT"),
            inline::InlineItem::new(3, "Clear thread").keywords(&["reset"]).section("THREAD"),
        ];

        let mut st = inline::State::new();
        st.open_instant();

        // Keyword match "alert" finds Callout (2) and flips above caret.
        let props_kw = inline::Props::new(caret, "alert", &items, vp);
        let lay = inline::layout(&st, &props_kw, &MeasureCtx::new(&ctx, 1.0)).expect("visible");
        assert_eq!(lay.match_count, 1);
        assert_eq!(lay.popover.resolved_placement, Some(popover::Placement::Above));
        assert!(lay.popover.panel_rect.bottom() <= caret.top());

        // Normal typing & ArrowLeft pass straight through with consumed_keyboard == false.
        let mut typing = FrameInput::idle(1.1, 0.016, vp.size()).with_key(Key::ArrowLeft, Modifiers::NONE);
        typing.text = "x".to_owned();
        let o_type = inline::handle_input(&mut st, &props_kw, Some(&lay), &typing);
        assert!(!o_type.consumed_keyboard);
        assert_eq!(o_type.accepted, None);
        assert!(st.is_open());

        // Tab accepts the highlighted item (Callout = 2).
        let tab = FrameInput::idle(1.2, 0.016, vp.size()).with_key(Key::Tab, Modifiers::NONE);
        let o_tab = inline::handle_input(&mut st, &props_kw, Some(&lay), &tab);
        assert_eq!(o_tab.accepted, Some(2));
        assert!(o_tab.consumed_keyboard);
        assert!(!st.is_open());

        // Esc dismisses cleanly.
        st.open_instant();
        let esc = FrameInput::idle(1.3, 0.016, vp.size()).with_key(Key::Escape, Modifiers::NONE);
        let o_esc = inline::handle_input(&mut st, &props_kw, Some(&lay), &esc);
        assert!(o_esc.dismissed);
        assert!(o_esc.consumed_keyboard);
        assert!(!st.is_open());
    }

    #[test]
    fn select_trigger_slider_safe_triangle_submenu_and_paint() {
        let ctx = test_ctx();
        let vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
        let root_items = [
            option_list::Item::Header("MODELS"),
            option_list::Item::Option(option_list::OptionRow::new(1, "Claude Sonnet 4.6").checked(true)),
            option_list::Item::Option(option_list::OptionRow::new(2, "Claude Opus 4.6")),
            option_list::Item::Separator,
            option_list::Item::Option(option_list::OptionRow::new(99, "More models").has_submenu(true)),
        ];
        let sub_items = [
            option_list::Item::Option(option_list::OptionRow::new(101, "Gemini 2.5 Pro")),
            option_list::Item::Option(option_list::OptionRow::new(102, "Local Llama 4")),
        ];
        let steps = ["Low", "Medium", "High", "Max"];
        let sl_props = slider::Props::new("Reasoning effort", &steps)
            .selected(1)
            .action(phosphor::LIGHTNING, "Ultrafast", false);
        let trig_props = button::Props::secondary("Claude Sonnet 4.6")
            .compact()
            .trailing_icon(phosphor::CARET_DOWN);
        let props = select::Props::new(trig_props, &root_items, vp)
            .slider(sl_props)
            .submenu(select::Submenu::new(99, "Models", &sub_items));

        let mut st = select::State::new();
        let lay0 = select::layout(&st, &props, pos2(40.0, 40.0), &MeasureCtx::new(&ctx, 1.0));
        assert!(lay0.popover.is_none());

        // Click trigger -> opens popover.
        let tc = lay0.trigger.rect.center();
        select::handle_input(&mut st, &props, Some(&lay0), &FrameInput::idle(1.0, 0.016, vp.size()).with_primary_down(tc, true));
        let o_open = select::handle_input(&mut st, &props, Some(&lay0), &FrameInput::idle(1.05, 0.016, vp.size()).with_primary_release(tc));
        assert!(o_open.opened);
        assert!(st.is_open());

        let lay1 = select::layout(&st, &props, pos2(40.0, 40.0), &MeasureCtx::new(&ctx, 1.1));
        assert!(lay1.popover.is_some());
        assert!(lay1.slider.is_some());

        // Click slider's Ultrafast toggle -> toggles without closing menu.
        let ac = lay1.slider.as_ref().unwrap().action_rect.unwrap().center();
        select::handle_input(&mut st, &props, Some(&lay1), &FrameInput::idle(1.2, 0.016, vp.size()).with_primary_down(ac, true));
        let o_act = select::handle_input(&mut st, &props, Some(&lay1), &FrameInput::idle(1.25, 0.016, vp.size()).with_primary_release(ac));
        assert!(o_act.slider_action_toggled);
        assert!(st.is_open());

        // Navigate via keyboard to "More models" (row index 2) and press ArrowRight to open submenu.
        st.list.highlighted = Some(2);
        let right = FrameInput::idle(1.3, 0.016, vp.size()).with_key(Key::ArrowRight, Modifiers::NONE);
        let _ = select::handle_input(&mut st, &props, Some(&lay1), &right);
        assert!(st.submenu_open);

        let lay2 = select::layout(&st, &props, pos2(40.0, 40.0), &MeasureCtx::new(&ctx, 1.35));
        assert!(lay2.submenu_popover.is_some());
        assert!(lay2.submenu_list.is_some());

        // Paint cleanly across Dark/Light & Standard/High Contrast.
        for mode in [Mode::Dark, Mode::Light] {
            for contrast in [Contrast::Standard, Contrast::High] {
                let cs = ColorSystem::derive_with_contrast(ThemeSeed::mnemonic(), mode, contrast);
                let painter = ctx.layer_painter(LayerId::new(
                    Order::Foreground,
                    egui::Id::unique(("picker_paint", mode as u8, contrast as u8)),
                ));
                let mut p = PaintCtx::new(painter, 2.5);
                select::paint(&st, &props, &lay2, &cs, &mut p);
            }
        }

        // Press Enter in submenu -> selects Gemini 2.5 Pro (101) and closes with restore_focus.
        let enter = FrameInput::idle(1.4, 0.016, vp.size()).with_key(Key::Enter, Modifiers::NONE);
        let o_sel = select::handle_input(&mut st, &props, Some(&lay2), &enter);
        assert_eq!(o_sel.selected_id, Some(101));
        assert!(o_sel.closed);
        assert!(o_sel.restore_focus);
        assert!(!st.is_open());
    }

    #[test]
    fn select_compact_touch_uses_page_slide_and_back_navigation() {
        let ctx = test_ctx();
        let vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 500.0));
        let root_items = [
            option_list::Item::Option(option_list::OptionRow::new(1, "Default")),
            option_list::Item::Option(option_list::OptionRow::new(99, "More").has_submenu(true)),
        ];
        let sub_items = [option_list::Item::Option(option_list::OptionRow::new(201, "Extra"))];
        let trig_props = button::Props::secondary("Model").compact();
        let props = select::Props::new(trig_props, &root_items, vp)
            .submenu(select::Submenu::new(99, "Models", &sub_items))
            .compact_touch(true);

        let mut st = select::State::new();
        st.open(1.0);
        st.popover.open_instant();
        st.list.highlighted = Some(1);
        let lay1 = select::layout(&st, &props, pos2(20.0, 20.0), &MeasureCtx::new(&ctx, 1.0));

        // ArrowRight slides in-place to page 1.
        let right = FrameInput::idle(1.1, 0.016, vp.size()).with_key(Key::ArrowRight, Modifiers::NONE);
        let _ = select::handle_input(&mut st, &props, Some(&lay1), &right);
        assert!(st.submenu_open);
        assert_eq!(st.page_slide.page, 1);

        let lay2 = select::layout(&st, &props, pos2(20.0, 20.0), &MeasureCtx::new(&ctx, 1.15));
        assert!(lay2.compact_submenu_active);
        assert!(lay2.back_row.is_some());
        assert!(lay2.submenu_popover.is_none());

        // Clicking the back row returns smoothly to page 0.
        let bc = lay2.back_row.as_ref().unwrap().rect.center();
        select::handle_input(&mut st, &props, Some(&lay2), &FrameInput::idle(1.2, 0.016, vp.size()).with_primary_down(bc, true));
        let _ = select::handle_input(&mut st, &props, Some(&lay2), &FrameInput::idle(1.25, 0.016, vp.size()).with_primary_release(bc));
        assert!(!st.submenu_open);
        assert_eq!(st.page_slide.page, 0);
        assert!(st.is_open());
    }

    #[test]
    fn select_cascading_submenu_flips_left_without_overlapping_root() {
        let ctx = test_ctx();
        let vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let root_items = [
            option_list::Item::Option(option_list::OptionRow::new(1, "Claude Sonnet 4.6")),
            option_list::Item::Option(option_list::OptionRow::new(99, "More models").has_submenu(true)),
        ];
        let sub_items = [
            option_list::Item::Option(option_list::OptionRow::new(101, "Gemini 2.5 Pro")),
            option_list::Item::Option(option_list::OptionRow::new(102, "o3-mini")),
        ];
        let trig_props = button::Props::secondary("Claude Sonnet 4.6").compact();
        let props = select::Props::new(trig_props, &root_items, vp)
            .submenu(select::Submenu::new(99, "Models", &sub_items).width(196.0))
            .menu_width(268.0);

        // Place trigger near the right edge (e.g., right-docked inspector panel).
        let mut st = select::State::new();
        st.open(1.0);
        st.popover.open_instant();
        let lay1 = select::layout(&st, &props, pos2(960.0, 140.0), &MeasureCtx::new(&ctx, 1.0));
        let row_rect = lay1.list.as_ref().unwrap().selectable_screen_rect(1).unwrap();
        let _ = select::handle_input(
            &mut st,
            &props,
            Some(&lay1),
            &FrameInput::idle(1.1, 0.016, vp.size()).with_pointer(row_rect.center()),
        );
        st.submenu_popover.open_instant();

        let lay2 = select::layout(&st, &props, pos2(960.0, 140.0), &MeasureCtx::new(&ctx, 1.2));
        let root_panel = lay2.popover.as_ref().unwrap().panel_rect;
        let sub_panel = lay2.submenu_popover.as_ref().unwrap().panel_rect;
        assert!(!root_panel.intersects(sub_panel), "submenu {sub_panel:?} overlapped root {root_panel:?}");
        assert!(
            sub_panel.right() <= root_panel.left() - popover::ANCHOR_GAP + 0.5,
            "flipped submenu should clear root left border by ANCHOR_GAP: sub={sub_panel:?}, root={root_panel:?}"
        );
    }
}
