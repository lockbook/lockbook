//! Egui host adapter bridging Lockbook Desktop onto `lb-ui`'s strict 3-phase
//! primitives (`handle_input` → `measure`/`layout` → `paint`).
//!
//! Persists per-instance `lb-ui` retained state + previous-frame layouts in
//! `egui::Context` temp data keyed by widget `Id`, applies `FrameEffects` and
//! `valid_until` repaint scheduling, and registers hit rects with `ui.interact`
//! so existing egui tooltips, focus, layer occlusion, and headless tests work
//! seamlessly.

use egui::{
    Area, Color32, Context, CursorIcon, Id, Key, Modifiers, Order, Pos2, Rect, Response, Sense, Ui,
    Vec2, pos2, vec2,
};
use lb_ui::containers::overlay::{option_list, popover};
use lb_ui::containers::picker::select;
use lb_ui::controls::callout;
use lb_ui::controls::value::{chip, segmented, slider, switch};
use lb_ui::core::{FrameInput, MeasureCtx, PaintCtx, earliest_time};
use lb_ui::primitives::{button, checkbox, status};
use lb_ui::tokens::ColorSystem;
use workspace_rs::theme::palette_v2::Mode;

const KB_FOCUS_VISIBLE_KEY: &str = "design_lab_kb_focus_visible";

/// Track globally whether the last navigation input was keyboard (`Tab` / arrows)
/// vs. pointer click so focus rings appear cleanly ONLY for keyboard focus.
pub fn update_focus_modality(ctx: &Context) {
    let key_nav = ctx.input(|i| {
        i.key_pressed(Key::Tab)
            || i.key_pressed(Key::ArrowUp)
            || i.key_pressed(Key::ArrowDown)
            || i.key_pressed(Key::ArrowLeft)
            || i.key_pressed(Key::ArrowRight)
    });
    let ptr_down = ctx.input(|i| i.pointer.any_pressed());
    let id = Id::unique(KB_FOCUS_VISIBLE_KEY);
    if key_nav {
        ctx.data_mut(|d| d.insert_temp(id, true));
    } else if ptr_down {
        ctx.data_mut(|d| d.insert_temp(id, false));
    }
}

/// Whether keyboard focus rings should currently be visible (`:focus-visible`).
pub fn keyboard_focus_visible(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(Id::unique(KB_FOCUS_VISIBLE_KEY)).unwrap_or(false))
}

#[derive(Clone)]
struct CachedFrameInput {
    pass: u64,
    viewport_size: Vec2,
    input: FrameInput,
}

/// Snapshot the current egui frame into a pure [`FrameInput`], cached once per
/// egui pass so any number of `lb-ui` primitives share one snapshot.
pub fn frame_input(ctx: &Context) -> FrameInput {
    let pass = ctx.cumulative_pass_nr();
    let viewport_size = ctx.content_rect().size();
    let cache_id = Id::unique("lb_ui_host_frame_input");
    if let Some(cached) = ctx.data(|d| d.get_temp::<CachedFrameInput>(cache_id)) {
        if cached.pass == pass && cached.viewport_size == viewport_size {
            return cached.input;
        }
    }
    let prev_kb = keyboard_focus_visible(ctx);
    let input = FrameInput::from_egui(ctx, viewport_size, prev_kb);
    if input.keyboard_focus_visible != prev_kb {
        ctx.data_mut(|d| {
            d.insert_temp(Id::unique(KB_FOCUS_VISIBLE_KEY), input.keyboard_focus_visible);
        });
    }
    ctx.data_mut(|d| {
        d.insert_temp(
            cache_id,
            CachedFrameInput { pass, viewport_size, input: input.clone() },
        );
    });
    input
}

/// Returns `true` when the button was triggered by pointer click or keyboard
/// `Enter` / `Space` while focused.
#[inline]
pub fn activated(resp: &Response) -> bool {
    resp.clicked() || resp.changed()
}

/// Schedule an egui repaint when a `lb-ui` `MeasureCtx` or `PaintCtx` reports
/// a `valid_until` timestamp (`None` = settled, sleep until next input).
pub fn schedule_valid_until(ctx: &Context, now: f64, valid_until: Option<f64>) {
    if let Some(at) = valid_until {
        let wait = (at - now).max(0.0);
        if wait <= 1e-4 {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after_secs(wait as f32);
        }
    }
}

#[derive(Clone, Default)]
struct RetainedButton {
    state: button::State,
    layout: Option<button::Layout>,
}

fn button_state_key(id: Id) -> Id {
    id.with("lb_ui_btn_state")
}

/// Trigger a transient width-locked checkmark feedback animation on the button
/// owning `id`.
#[allow(dead_code)]
pub fn trigger_button_feedback(ctx: &Context, id: Id) {
    let now = ctx.input(|i| i.time);
    let key = button_state_key(id);
    ctx.data_mut(|d| {
        let mut retained = d.get_temp::<RetainedButton>(key).unwrap_or_default();
        retained.state.trigger_feedback(now);
        d.insert_temp(key, retained);
    });
    ctx.request_repaint();
}

/// Pure measurement of an `lb-ui` button at its natural intrinsic size.
pub fn measure_button(ctx: &Context, props: &button::Props<'_>) -> Vec2 {
    let now = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, now);
    button::measure(props, &m).size().to_vec2()
}

/// Pure measurement of an `lb-ui` button capped at `max_w`.
#[allow(dead_code)]
pub fn measure_button_max_width(ctx: &Context, props: &button::Props<'_>, max_w: f32) -> Vec2 {
    let now = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, now);
    button::measure_max_width(props, max_w, &m).size().to_vec2()
}

/// Render an `lb-ui` button at its natural intrinsic size in egui flow layout.
pub fn show_button(
    ui: &mut Ui, id: Id, props: &button::Props<'_>, cs: &ColorSystem,
) -> Response {
    run_button(ui, id, None, false, props, cs)
}

/// Render an `lb-ui` button centered inside `slot`, clamping height to
/// `slot.height().min(props.size.height()).max(16.0)` so bar/toolbar controls
/// never overflow their container.
pub fn show_button_at(
    ui: &mut Ui, id: Id, slot: Rect, props: &button::Props<'_>, cs: &ColorSystem,
) -> Response {
    run_button(ui, id, Some(slot), true, props, cs)
}

/// Render an `lb-ui` button filling `rect` verbatim (without clamping height
/// down to `props.size.height()`).
pub fn show_button_exact(
    ui: &mut Ui, id: Id, rect: Rect, props: &button::Props<'_>, cs: &ColorSystem,
) -> Response {
    run_button(ui, id, Some(rect), false, props, cs)
}

/// Render an icon-only `lb-ui` button in egui flow layout.
#[allow(clippy::too_many_arguments)]
pub fn show_icon_button(
    ui: &mut Ui, id: Id, variant: button::Variant, icon: &'static str, size: button::Size,
    selected: bool, icon_morph: bool, disabled: bool, cs: &ColorSystem,
) -> Response {
    let props = button::Props::icon_only(variant, icon)
        .size(size)
        .selected(selected)
        .icon_morph(icon_morph)
        .disabled(disabled);
    show_button(ui, id, &props, cs)
}

/// Render an icon-only `lb-ui` button centered inside `slot`.
#[allow(clippy::too_many_arguments)]
pub fn show_icon_button_at(
    ui: &mut Ui, id: Id, slot: Rect, variant: button::Variant, icon: &'static str,
    size: button::Size, selected: bool, icon_morph: bool, disabled: bool, cs: &ColorSystem,
) -> Response {
    let props = button::Props::icon_only(variant, icon)
        .size(size)
        .selected(selected)
        .icon_morph(icon_morph)
        .disabled(disabled);
    show_button_at(ui, id, slot, &props, cs)
}

fn run_button(
    ui: &mut Ui, id: Id, slot: Option<Rect>, clamp_height: bool, props: &button::Props<'_>,
    cs: &ColorSystem,
) -> Response {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let interactive = !props.disabled && !props.loading;
    let sense = if interactive { Sense::click() } else { Sense::hover() };

    let key = button_state_key(id);
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedButton>(key))
        .unwrap_or_default();

    let base_input = frame_input(&ctx);

    // Phase 1: Input against previous frame's layout (respecting egui layer occlusion).
    let focused_prev = interactive && ctx.memory(|m| m.has_focus(id));
    let kb_activate = focused_prev
        && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        button::handle_input_focused(
            &mut retained.state,
            props,
            Some(prev_layout),
            focused_prev,
            kb_activate,
            &eff_input,
        )
    } else {
        button::Output::default()
    };

    // Phase 2: Measure & Layout.
    let m = MeasureCtx::new(&ctx, now);
    let layout = if let Some(slot_r) = slot {
        let h = if clamp_height {
            slot_r.height().min(props.size.height()).max(16.0)
        } else {
            slot_r.height().max(16.0)
        };
        let rect = Rect::from_center_size(slot_r.center(), vec2(slot_r.width().max(1.0), h));
        button::layout_in(props, rect, &m)
    } else {
        let measured = button::measure(props, &m);
        let (_, rect) = ui.allocate_space(measured.size().to_vec2());
        measured.at(rect.min)
    };

    let mut resp = ui.interact(layout.rect, id, sense);

    // First-frame bootstrap: if no previous layout existed, run input against
    // the freshly placed layout so single-frame headless tests work immediately.
    if retained.layout.is_none() {
        let focused = interactive && resp.has_focus();
        let kb_act =
            focused && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = button::handle_input_focused(
            &mut retained.state,
            props,
            Some(&layout),
            focused,
            kb_act,
            &eff_input,
        );
    }

    if out.clicked && !resp.clicked() {
        resp.mark_changed();
    } else if interactive && resp.clicked() && !out.clicked && props.copy_feedback {
        retained.state.trigger_feedback(now);
        ctx.request_repaint();
    }

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }
    if interactive && resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }

    // Phase 3: Paint.
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    button::paint(&retained.state, props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    resp
}

// ---------------------------------------------------------------------------
// Checkbox (`lb_ui::primitives::checkbox`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedCheckbox {
    state: checkbox::State,
    layout: Option<checkbox::Layout>,
}

fn checkbox_state_key(id: Id) -> Id {
    id.with("lb_ui_cb_state")
}

/// Render an `lb-ui` checkbox in egui flow layout.
/// Marks the returned `Response` as `.changed()` when toggled.
pub fn show_checkbox(
    ui: &mut Ui, id: Id, props: &checkbox::Props<'_>, cs: &ColorSystem,
) -> Response {
    run_checkbox(ui, id, None, props, cs)
}

/// Render an `lb-ui` checkbox placed inside `rect`.
/// Marks the returned `Response` as `.changed()` when toggled.
pub fn show_checkbox_at(
    ui: &mut Ui, id: Id, rect: Rect, props: &checkbox::Props<'_>, cs: &ColorSystem,
) -> Response {
    run_checkbox(ui, id, Some(rect), props, cs)
}

fn run_checkbox(
    ui: &mut Ui, id: Id, slot: Option<Rect>, props: &checkbox::Props<'_>, cs: &ColorSystem,
) -> Response {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let interactive = !props.disabled;
    let sense = if interactive { Sense::click() } else { Sense::hover() };

    let key = checkbox_state_key(id);
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedCheckbox>(key))
        .unwrap_or_default();
    let base_input = frame_input(&ctx);

    let focused_prev = interactive && ctx.memory(|m| m.has_focus(id));
    let kb_activate = focused_prev
        && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        checkbox::handle_input_focused(
            &mut retained.state,
            props,
            Some(prev_layout),
            focused_prev,
            kb_activate,
            &eff_input,
        )
    } else {
        checkbox::Output::default()
    };

    let m = MeasureCtx::new(&ctx, now);
    let layout = if let Some(slot_r) = slot {
        checkbox::layout_in(props, slot_r, &m)
    } else {
        let measured = checkbox::measure(props, &m);
        let (_, rect) = ui.allocate_space(measured.size().to_vec2());
        measured.at(rect.min)
    };

    let mut resp = ui.interact(layout.rect, id, sense);

    if retained.layout.is_none() {
        let focused = interactive && resp.has_focus();
        let kb_act =
            focused && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = checkbox::handle_input_focused(
            &mut retained.state,
            props,
            Some(&layout),
            focused,
            kb_act,
            &eff_input,
        );
    }

    if out.toggled {
        resp.mark_changed();
    } else if interactive && resp.clicked() {
        retained.state.anim.trigger(props.state.toggled(), now);
        ctx.request_repaint();
        resp.mark_changed();
    }

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }
    if interactive && resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    checkbox::paint(&retained.state, props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    resp
}

// ---------------------------------------------------------------------------
// Switch (`lb_ui::controls::value::switch`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedSwitch {
    state: switch::State,
    layout: Option<switch::Layout>,
}

fn switch_state_key(id: Id) -> Id {
    id.with("lb_ui_sw_state")
}

/// Render an `lb-ui` toggle switch in egui flow layout.
/// Updates `*on` and marks the returned `Response` as `.changed()` when toggled.
pub fn show_switch(ui: &mut Ui, id: Id, on: &mut bool, cs: &ColorSystem) -> Response {
    let props = switch::Props::new(*on);
    let resp = run_switch(ui, id, None, &props, cs);
    if resp.changed() {
        *on = !*on;
    }
    resp
}

/// Render an `lb-ui` toggle switch placed inside `rect`.
/// Updates `*on` and marks the returned `Response` as `.changed()` when toggled.
pub fn show_switch_at(
    ui: &mut Ui, id: Id, rect: Rect, on: &mut bool, cs: &ColorSystem,
) -> Response {
    let props = switch::Props::new(*on);
    let resp = run_switch(ui, id, Some(rect), &props, cs);
    if resp.changed() {
        *on = !*on;
    }
    resp
}

fn run_switch(
    ui: &mut Ui, id: Id, slot: Option<Rect>, props: &switch::Props<'_>, cs: &ColorSystem,
) -> Response {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let interactive = !props.disabled;
    let sense = if interactive { Sense::click() } else { Sense::hover() };

    let key = switch_state_key(id);
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedSwitch>(key))
        .unwrap_or_default();
    let base_input = frame_input(&ctx);

    let focused_prev = interactive && ctx.memory(|m| m.has_focus(id));
    let kb_activate = focused_prev
        && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        switch::handle_input_focused(
            &mut retained.state,
            props,
            Some(prev_layout),
            focused_prev,
            kb_activate,
            &eff_input,
        )
    } else {
        switch::Output::default()
    };

    let m = MeasureCtx::new(&ctx, now);
    let layout = if let Some(slot_r) = slot {
        switch::layout_in(props, slot_r, &m)
    } else {
        let measured = switch::measure(props, &m);
        let (_, rect) = ui.allocate_space(measured.size().to_vec2());
        measured.at(rect.min)
    };

    let mut resp = ui.interact(layout.rect, id, sense);

    if retained.layout.is_none() {
        let focused = interactive && resp.has_focus();
        let kb_act =
            focused && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = switch::handle_input_focused(
            &mut retained.state,
            props,
            Some(&layout),
            focused,
            kb_act,
            &eff_input,
        );
    }

    if out.toggled || (interactive && resp.clicked()) {
        resp.mark_changed();
    }

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }
    if interactive && resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    switch::paint(&retained.state, props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    resp
}

// ---------------------------------------------------------------------------
// Segmented (`lb_ui::controls::value::segmented`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedSegmented {
    state: segmented::State,
    layout: Option<segmented::Layout>,
}

fn segmented_state_key(id: Id) -> Id {
    id.with("lb_ui_seg_state")
}

/// Render an `lb-ui` `RaisedThumb` segmented control in egui flow layout.
/// Updates `*selected` and marks the returned `Response` as `.changed()` on change.
pub fn show_segmented(
    ui: &mut Ui, id: Id, options: &[&str], selected: &mut usize, compact: bool, cs: &ColorSystem,
) -> Response {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let key = segmented_state_key(id);
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedSegmented>(key))
        .unwrap_or_default();
    let base_input = frame_input(&ctx);

    let init_props = segmented::Props::new(options).selected(*selected).compact(compact);
    let focused_prev = ctx.memory(|m| m.has_focus(id));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        segmented::handle_input_focused(
            &mut retained.state,
            &init_props,
            Some(prev_layout),
            focused_prev,
            &eff_input,
        )
    } else {
        segmented::Output::default()
    };

    let mut changed = out.changed;
    if changed {
        *selected = out.selected;
    }

    let props = segmented::Props::new(options).selected(*selected).compact(compact);
    let m = MeasureCtx::new(&ctx, now);
    let measured = segmented::measure(&props, &m);
    let (_, rect) = ui.allocate_space(measured.size().to_vec2());
    let layout = measured.at(rect.min);

    let mut resp = ui.interact(layout.rect, id, Sense::click());

    if retained.layout.is_none() {
        let focused = resp.has_focus();
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = segmented::handle_input_focused(
            &mut retained.state,
            &props,
            Some(&layout),
            focused,
            &eff_input,
        );
        if out.changed {
            *selected = out.selected;
            changed = true;
        }
    }

    if changed {
        resp.mark_changed();
    }

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }
    if resp.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }

    let final_props = segmented::Props::new(options).selected(*selected).compact(compact);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    segmented::paint(&retained.state, &final_props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    resp
}

// ---------------------------------------------------------------------------
// Discrete step slider (`lb_ui::controls::value::slider`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedSlider {
    state: slider::State,
    layout: Option<slider::Layout>,
}

/// Output from [`show_slider`].
#[allow(dead_code)]
pub struct SliderOutput {
    pub response: Response,
    pub changed: bool,
    pub selected: usize,
    pub action_toggled: bool,
}

/// Render an `lb-ui` discrete step slider at `width`.
#[allow(dead_code)]
pub fn show_slider(
    ui: &mut Ui, id: Id, width: f32, props: &slider::Props<'_>, cs: &ColorSystem,
) -> SliderOutput {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let interactive = !props.disabled;
    let sense = if interactive { Sense::click_and_drag() } else { Sense::hover() };

    let key = id.with("lb_ui_slider_state");
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedSlider>(key))
        .unwrap_or_default();
    let base_input = frame_input(&ctx);
    let focused_prev = interactive && ctx.memory(|m| m.has_focus(id));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded || retained.state.dragging {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        slider::handle_input_focused(
            &mut retained.state,
            props,
            Some(prev_layout),
            focused_prev,
            &eff_input,
        )
    } else {
        slider::Output { selected: props.selected, ..Default::default() }
    };

    let m = MeasureCtx::new(&ctx, now);
    let measured = slider::measure_width(props, width, &m);
    let (_, rect) = ui.allocate_space(measured.size().to_vec2());
    let layout = measured.at(rect.min);

    let mut resp = ui.interact(layout.rect, id, sense);

    if retained.layout.is_none() {
        let focused = interactive && resp.has_focus();
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = slider::handle_input_focused(
            &mut retained.state,
            props,
            Some(&layout),
            focused,
            &eff_input,
        );
    }

    if out.changed {
        resp.mark_changed();
    }
    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }

    let paint_props = props.selected(out.selected);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    slider::paint(&retained.state, &paint_props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    SliderOutput {
        response: resp,
        changed: out.changed,
        selected: out.selected,
        action_toggled: out.action_toggled,
    }
}

// ---------------------------------------------------------------------------
// Status primitives (`lb_ui::primitives::status`)
// ---------------------------------------------------------------------------

/// Capacity warning threshold (80%, matching storage warnings).
pub const CAPACITY_WARN_FRAC: f32 = 0.80;
/// Capacity over-limit threshold (100%).
pub const CAPACITY_DANGER_FRAC: f32 = 1.00;

/// Resolve the semantic tone of a capacity bar from its fill fraction.
pub const fn capacity_tone(fraction: f32) -> status::Tone {
    if fraction >= CAPACITY_DANGER_FRAC {
        status::Tone::Danger
    } else if fraction >= CAPACITY_WARN_FRAC {
        status::Tone::Warning
    } else {
        status::Tone::Accent
    }
}

/// Paint a semantic status dot via `lb_ui::primitives::status::paint_status_dot`,
/// with an optional soft halo ring for error/out-of-space attention states.
pub fn paint_status_dot(
    ui: &Ui, center: Pos2, radius: f32, tone: status::Tone, cs: &ColorSystem, ring: bool,
) {
    let now = ui.ctx().input(|i| i.time);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    if ring {
        let (_, _, _, solid) = tone.colors(cs);
        let halo_alpha = if cs.mode == Mode::Dark { 0.24 } else { 0.18 };
        pctx.circle_filled(center, radius + 2.5, solid.gamma_multiply(halo_alpha));
    }
    status::paint_status_dot(&mut pctx, center, radius, tone, cs);
}

/// Paint a continuously animating vector arc spinner via `lb_ui::primitives::status::paint_spinner`.
pub fn paint_spinner(
    ui: &Ui, center: Pos2, radius: f32, color: Color32, track: Option<Color32>,
) {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    status::paint_spinner(&mut pctx, center, radius, now, color, track);
    schedule_valid_until(ctx, now, pctx.valid_until);
}

/// Paint a determinate progress bar into `rect` via `lb_ui::primitives::status::paint_progress_bar`.
pub fn paint_progress_bar(
    ui: &Ui, rect: Rect, fraction: f32, tone: status::Tone, cs: &ColorSystem,
) {
    let now = ui.ctx().input(|i| i.time);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    status::paint_progress_bar(&mut pctx, rect, fraction, tone, cs);
}

/// Allocate and paint a determinate progress bar at `width × height`.
pub fn show_progress_bar(
    ui: &mut Ui, width: f32, height: f32, fraction: f32, tone: status::Tone, cs: &ColorSystem,
) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(16.0), height), Sense::hover());
    paint_progress_bar(ui, rect, fraction, tone, cs);
    rect
}

/// Pure measurement of an `lb-ui` pill badge.
pub fn measure_badge(ctx: &Context, props: &status::badge::Props<'_>) -> Vec2 {
    let now = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, now);
    status::badge::measure(props, &m).size().to_vec2()
}

/// Render an `lb-ui` pill badge in egui flow layout.
pub fn show_badge(ui: &mut Ui, props: &status::badge::Props<'_>, cs: &ColorSystem) -> Response {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, now);
    let measured = status::badge::measure(props, &m);
    let (_, rect) = ui.allocate_space(measured.size().to_vec2());
    let layout = measured.at(rect.min);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    status::badge::paint(props, &layout, cs, &mut pctx);
    ui.interact(layout.rect, ui.next_auto_id(), Sense::hover())
}

/// Paint an `lb-ui` pill badge centered at `center`, returning its bounding rect.
pub fn show_badge_at(
    ui: &Ui, center: Pos2, props: &status::badge::Props<'_>, cs: &ColorSystem,
) -> Rect {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, now);
    let measured = status::badge::measure(props, &m);
    let origin = pos2(
        center.x - measured.rect.width() * 0.5,
        center.y - measured.rect.height() * 0.5,
    );
    let layout = measured.at(origin);
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    status::badge::paint(props, &layout, cs, &mut pctx);
    layout.rect
}

// ---------------------------------------------------------------------------
// Callout (`lb_ui::controls::callout::callout`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedCallout {
    state: callout::State,
    layout: Option<callout::Layout>,
}

/// Output from [`show_callout`].
pub struct CalloutOutput {
    #[allow(dead_code)]
    pub response: Response,
    pub action_clicked: bool,
}

/// Render an `lb-ui` accent-rail inline callout at `width`.
pub fn show_callout(
    ui: &mut Ui, id: Id, width: f32, props: &callout::Props<'_>, cs: &ColorSystem,
) -> CalloutOutput {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let key = id.with("lb_ui_callout_state");
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedCallout>(key))
        .unwrap_or_default();
    let base_input = frame_input(&ctx);
    let act_id = id.with("action");
    let focused_prev = props.action_label.is_some() && ctx.memory(|m| m.has_focus(act_id));
    let kb_activate = focused_prev
        && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        callout::handle_input_focused(
            &mut retained.state,
            props,
            Some(prev_layout),
            focused_prev,
            kb_activate,
            &eff_input,
        )
    } else {
        callout::Output::default()
    };

    let m = MeasureCtx::new(&ctx, now);
    let measured = callout::measure_width(props, width, &m);
    let (_, rect) = ui.allocate_space(measured.size().to_vec2());
    let layout = measured.at(rect.min);

    let response = ui.interact(layout.rect, id, Sense::hover());
    let mut action_clicked = out.action_clicked;
    if let Some(btn_lay) = &layout.action_btn {
        let btn_resp = ui.interact(btn_lay.rect, act_id, Sense::click());
        if btn_resp.hovered() {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        if retained.layout.is_none() {
            let focused = btn_resp.has_focus();
            let kb_act =
                focused && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
            let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
            let eff_input = if ptr_unoccluded {
                base_input
            } else {
                base_input.occlude_pointer()
            };
            out = callout::handle_input_focused(
                &mut retained.state,
                props,
                Some(&layout),
                focused,
                kb_act,
                &eff_input,
            );
            action_clicked |= out.action_clicked;
        }
        if btn_resp.clicked() {
            action_clicked = true;
        }
    }

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }

    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    callout::paint(&retained.state, props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    CalloutOutput { response, action_clicked }
}

// ---------------------------------------------------------------------------
// Chip (`lb_ui::controls::value::chip`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedChip {
    state: chip::State,
    layout: Option<chip::Layout>,
}

/// Output from [`show_chip`].
pub struct ChipOutput {
    #[allow(dead_code)]
    pub response: Response,
    #[allow(dead_code)]
    pub clicked: bool,
    pub dismissed: bool,
}

/// Pure measurement of an `lb-ui` semantic chip.
#[allow(dead_code)]
pub fn measure_chip(ctx: &Context, props: &chip::Props<'_>) -> Vec2 {
    let now = ctx.input(|i| i.time);
    let m = MeasureCtx::new(ctx, now);
    chip::measure(props, &m).size().to_vec2()
}

/// Render an `lb-ui` semantic chip in egui flow layout.
pub fn show_chip(
    ui: &mut Ui, id: Id, props: &chip::Props<'_>, cs: &ColorSystem,
) -> ChipOutput {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let interactive = !props.disabled && (props.clickable || props.dismissible);
    let sense = if !props.disabled && props.clickable { Sense::click() } else { Sense::hover() };

    let key = id.with("lb_ui_chip_state");
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedChip>(key))
        .unwrap_or_default();
    let base_input = frame_input(&ctx);
    let focused_prev = interactive && ctx.memory(|m| m.has_focus(id));
    let kb_activate = focused_prev
        && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));

    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input.clone()
        } else {
            base_input.occlude_pointer()
        };
        chip::handle_input_focused(
            &mut retained.state,
            props,
            Some(prev_layout),
            focused_prev,
            kb_activate,
            &eff_input,
        )
    } else {
        chip::Output::default()
    };

    let m = MeasureCtx::new(&ctx, now);
    let measured = chip::measure(props, &m);
    let (_, rect) = ui.allocate_space(measured.size().to_vec2());
    let layout = measured.at(rect.min);

    let response = ui.interact(layout.rect, id, sense);
    let dismiss_resp = layout.dismiss_rect.map(|dr| {
        ui.interact(
            dr,
            id.with("dismiss"),
            if props.disabled { Sense::hover() } else { Sense::click() },
        )
    });

    if retained.layout.is_none() {
        let focused = interactive && response.has_focus();
        let kb_act =
            focused && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = chip::handle_input_focused(
            &mut retained.state,
            props,
            Some(&layout),
            focused,
            kb_act,
            &eff_input,
        );
    }

    let dismissed = out.dismissed
        || (!props.disabled && dismiss_resp.as_ref().is_some_and(|r| r.clicked()));
    let clicked = !dismissed && (out.clicked || (!props.disabled && props.clickable && response.clicked()));

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }
    if !props.disabled
        && ((props.clickable && response.hovered())
            || dismiss_resp.as_ref().is_some_and(|r| r.hovered()))
    {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    chip::paint(&retained.state, props, &layout, cs, &mut pctx);

    schedule_valid_until(&ctx, now, earliest_time(m.valid_until(), pctx.valid_until));

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    ChipOutput { response, clicked, dismissed }
}

// ---------------------------------------------------------------------------
// Select (`lb_ui::containers::picker::select`)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RetainedSelect {
    state: select::State,
    layout: Option<select::Layout>,
}

#[derive(Clone, Copy)]
struct ActiveSelect {
    id: Id,
    pass: u64,
}

impl Default for ActiveSelect {
    fn default() -> Self {
        Self { id: Id::NULL, pass: 0 }
    }
}

fn select_state_key(id: Id) -> Id {
    id.with("lb_ui_select_state")
}

fn active_select_key() -> Id {
    Id::unique("lb_ui_active_select")
}

/// True when any `lb_ui::containers::picker::select` popover is open this frame
/// (or was open on the immediately preceding pass, for pre-paint Escape handling).
pub fn is_any_select_open(ctx: &Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<ActiveSelect>(active_select_key()))
        .is_some_and(|a| a.pass + 1 >= pass)
}

/// Programmatically open (or keep open) the select popover owned by `id`.
pub fn open_select(ctx: &Context, id: Id) {
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let key = select_state_key(id);
    ctx.data_mut(|d| {
        let mut retained = d.get_temp::<RetainedSelect>(key).unwrap_or_default();
        retained.state.open(now);
        d.insert_temp(key, retained);
        d.insert_temp(active_select_key(), ActiveSelect { id, pass });
    });
    ctx.request_repaint();
}

/// Output from [`show_select`].
pub struct SelectOutput {
    pub response: Response,
    pub selected_id: Option<usize>,
    pub highlighted_id: Option<usize>,
    pub is_open: bool,
}

/// Render an `lb-ui` trigger select (`lb_ui::containers::picker::select`) with
/// trigger painted inline and floating option-list popover painted unclipped on
/// a foreground sublayer above the enclosing scroll view / sheet.
#[allow(clippy::too_many_arguments)]
pub fn show_select(
    ui: &mut Ui, id: Id, trigger_label: &str, items: &[option_list::Item<'_>], menu_width: f32,
    max_height: f32, cs: &ColorSystem,
) -> SelectOutput {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let viewport = ctx.content_rect();
    let key = select_state_key(id);
    let mut retained = ctx
        .data(|d| d.get_temp::<RetainedSelect>(key))
        .unwrap_or_default();

    let trigger_props = button::Props::secondary(trigger_label)
        .compact()
        .trailing_icon(lb_ui::phosphor::CARET_DOWN)
        .min_width(96.0);
    let props = select::Props::new(trigger_props, items, viewport)
        .prefer(popover::Placement::Below)
        .menu_width(menu_width)
        .max_height(max_height)
        .density(option_list::Density::Compact);

    let mut base_input = frame_input(&ctx);
    base_input.pointer.wheel_delta = ctx.input(|i| i.smooth_scroll_delta);

    // Phase 1: Input against previous frame's layout.
    let was_open = retained.state.is_open();
    let mut out = if let Some(prev_layout) = retained.layout.as_ref() {
        let eff_input = if was_open {
            base_input.clone()
        } else {
            let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), prev_layout.trigger.rect);
            if ptr_unoccluded {
                base_input.clone()
            } else {
                base_input.occlude_pointer()
            }
        };
        let mut o = select::handle_input(&mut retained.state, &props, Some(prev_layout), &eff_input);
        if !was_open && !o.opened && ctx.memory(|m| m.has_focus(id)) {
            let open_key = ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Enter)
                    || i.consume_key(Modifiers::NONE, Key::Space)
                    || i.consume_key(Modifiers::NONE, Key::ArrowDown)
            });
            if open_key {
                retained.state.open(now);
                o.opened = true;
                o.effects.request_repaint();
            }
        }
        o
    } else {
        select::Output::default()
    };

    if was_open {
        if let Some(panel) = retained
            .layout
            .as_ref()
            .and_then(|l| l.popover.as_ref())
            .map(|p| p.panel_rect)
        {
            if base_input.pointer.pos.is_some_and(|p| panel.contains(p))
                && base_input.pointer.wheel_delta.y.abs() > 1e-4
            {
                ctx.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
            }
        }
        if out.consumed_keyboard || out.closed {
            ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Escape);
                i.consume_key(Modifiers::NONE, Key::ArrowDown);
                i.consume_key(Modifiers::NONE, Key::ArrowUp);
                i.consume_key(Modifiers::NONE, Key::Enter);
            });
        }
    }

    // Phase 2: Measure trigger & layout trigger + floating popover.
    let m = MeasureCtx::new(&ctx, now);
    let max_trigger_w = ui.available_width().clamp(96.0, 192.0);
    let measured_trig = button::measure_max_width(&trigger_props, max_trigger_w, &m);
    let (_, trig_rect) = ui.allocate_space(measured_trig.size().to_vec2());
    let layout = select::layout_in(&retained.state, &props, trig_rect, &m);

    let mut response = ui.interact(layout.trigger.rect, id, Sense::click());
    if response.clicked() {
        response.request_focus();
    }

    if retained.layout.is_none() {
        let ptr_unoccluded = ctx.rect_contains_pointer(ui.layer_id(), layout.trigger.rect);
        let eff_input = if ptr_unoccluded {
            base_input
        } else {
            base_input.occlude_pointer()
        };
        out = select::handle_input(&mut retained.state, &props, Some(&layout), &eff_input);
    }

    if out.selected_id.is_some() {
        response.mark_changed();
    }
    if out.restore_focus {
        response.request_focus();
    }

    out.effects.apply_to_egui(&ctx);
    if out.effects.needs_repaint {
        ctx.request_repaint();
    }
    if response.hovered() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }

    // Phase 3a: Paint inline trigger button.
    let mut pctx = PaintCtx::new(ui.painter().clone(), now);
    select::paint_trigger(&retained.state, &props, &layout, cs, &mut pctx);
    let mut valid_until = earliest_time(m.valid_until(), pctx.valid_until);

    // Phase 3b: Paint floating popover unclipped above the enclosing scroll view & sheet.
    if let Some(pop_lay) = &layout.popover {
        let overlay_id = id.with("lb_ui_select_overlay");
        let area_resp = Area::new(overlay_id)
            .order(Order::Foreground)
            .fixed_pos(pop_lay.panel_rect.min)
            .interactable(true)
            .fade_in(false)
            .show(&ctx, |area_ui| {
                let _ = area_ui.allocate_exact_size(
                    pop_lay.panel_rect.size(),
                    Sense::click_and_drag(),
                );
                let painter = area_ui.painter().with_clip_rect(viewport);
                let mut ov_pctx = PaintCtx::new(painter, now);
                select::paint_overlay(&retained.state, &props, &layout, cs, &mut ov_pctx);
                valid_until = earliest_time(valid_until, ov_pctx.valid_until);
            });
        let ov_layer = area_resp.response.layer_id;
        if ov_layer.order == ui.layer_id().order {
            ctx.set_sublayer(ui.layer_id(), ov_layer);
        }
    }

    schedule_valid_until(&ctx, now, valid_until);

    let is_open = retained.state.is_open();
    if is_open {
        ctx.data_mut(|d| d.insert_temp(active_select_key(), ActiveSelect { id, pass }));
    } else if out.closed {
        ctx.data_mut(|d| {
            let same = d
                .get_temp::<ActiveSelect>(active_select_key())
                .is_some_and(|a| a.id == id);
            if same {
                d.remove_temp::<ActiveSelect>(active_select_key());
            }
        });
    }

    let highlighted_id = if is_open {
        retained
            .state
            .list
            .highlighted
            .or(retained.state.list.hovered_row)
            .and_then(|idx| layout.list.as_ref().and_then(|l| l.selectable_id(idx)))
    } else {
        None
    };

    retained.layout = Some(layout);
    ctx.data_mut(|d| d.insert_temp(key, retained));

    SelectOutput { response, selected_id: out.selected_id, highlighted_id, is_open }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, RawInput, pos2};
    use lb_ui::primitives::button::{Props, Size, Variant};
    use lb_ui::tokens::{ColorSystem, ThemeSeed};
    use workspace_rs::style::phosphor;
    use workspace_rs::theme::palette_v2::Mode;

    use super::*;

    #[test]
    fn show_button_at_clamps_tight_slot_without_overflow() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);

        let tight = Rect::from_min_size(pos2(10.0, 10.0), vec2(22.0, 22.0));
        let btn_h = Size::Compact.height();
        let standard = Rect::from_min_size(pos2(40.0, 10.0), vec2(btn_h, btn_h));
        let mut r_tight = Rect::NOTHING;
        let mut r_std = Rect::NOTHING;

        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            r_tight = show_icon_button_at(
                ui,
                ui.make_persistent_id("tight"),
                tight,
                Variant::Ghost,
                phosphor::PUSH_PIN,
                Size::Compact,
                false,
                false,
                false,
                &cs,
            )
            .rect;
            r_std = show_icon_button_at(
                ui,
                ui.make_persistent_id("std"),
                standard,
                Variant::Ghost,
                phosphor::DOTS_THREE,
                Size::Compact,
                false,
                false,
                false,
                &cs,
            )
            .rect;
        });
        out.textures_delta.clear();

        assert!(tight.contains_rect(r_tight), "tight={tight:?} r_tight={r_tight:?}");
        assert_eq!(r_tight.height(), 22.0);
        assert_eq!(r_std, standard);
    }

    #[test]
    fn show_button_click_and_copy_feedback_work_end_to_end() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);

        let props = Props::primary("Copy").compact().copy_feedback(true);
        let mut btn_rect = Rect::NOTHING;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 120.0))),
            time: Some(1.0),
            ..Default::default()
        };

        let mut out = ctx.run_ui(raw.clone(), |ui| {
            btn_rect = show_button(ui, ui.make_persistent_id("copy_btn"), &props, &cs).rect;
        });
        out.textures_delta.clear();

        // Press down at button center.
        raw.time = Some(1.1);
        raw.events = vec![
            egui::Event::PointerMoved(btn_rect.center()),
            egui::Event::PointerButton {
                pos: btn_rect.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let mut clicked = false;
        let mut out = ctx.run_ui(raw.clone(), |ui| {
            let r = show_button(ui, ui.make_persistent_id("copy_btn"), &props, &cs);
            clicked = activated(&r);
        });
        out.textures_delta.clear();
        assert!(!clicked);

        // Release at button center -> clicked!
        raw.time = Some(1.15);
        raw.events = vec![
            egui::Event::PointerMoved(btn_rect.center()),
            egui::Event::PointerButton {
                pos: btn_rect.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let mut out = ctx.run_ui(raw, |ui| {
            let r = show_button(ui, ui.make_persistent_id("copy_btn"), &props, &cs);
            clicked = activated(&r);
        });
        out.textures_delta.clear();
        assert!(clicked, "releasing inside button must activate it");
    }

    #[test]
    fn show_checkbox_switch_segmented_and_callout_work_end_to_end() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);

        let mut cb_on = false;
        let mut sw_on = false;
        let mut seg_idx = 0usize;
        let mut callout_clicked = false;
        let mut cb_rect = Rect::NOTHING;
        let mut sw_rect = Rect::NOTHING;
        let mut seg_rect = Rect::NOTHING;
        let mut callout_rect = Rect::NOTHING;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 320.0))),
            time: Some(1.0),
            ..Default::default()
        };

        let render_all = |ui: &mut Ui,
                          cb_on: &mut bool,
                          sw_on: &mut bool,
                          seg_idx: &mut usize,
                          callout_clicked: &mut bool,
                          cb_rect: &mut Rect,
                          sw_rect: &mut Rect,
                          seg_rect: &mut Rect,
                          callout_rect: &mut Rect| {
            let cb_props = checkbox::Props::from_bool(*cb_on).label("Encrypt");
            let cbr = show_checkbox(ui, ui.make_persistent_id("test_cb"), &cb_props, &cs);
            *cb_rect = cbr.rect;
            if cbr.changed() {
                *cb_on = !*cb_on;
            }
            *sw_rect = show_switch(ui, ui.make_persistent_id("test_sw"), sw_on, &cs).rect;
            *seg_rect = show_segmented(
                ui,
                ui.make_persistent_id("test_seg"),
                &["One", "Two"],
                seg_idx,
                true,
                &cs,
            )
            .rect;
            let badge_props = status::badge::Props::new("PRO", status::Tone::Accent);
            let br = show_badge(ui, &badge_props, &cs).rect;
            assert!(br.width() > 16.0 && br.height() >= 20.0);
            let callout_props = callout::Props::new(status::Tone::Warning, "Heads up")
                .body("Almost full")
                .with_default_icon()
                .action_label("Upgrade");
            let cr = show_callout(
                ui,
                ui.make_persistent_id("test_callout"),
                320.0,
                &callout_props,
                &cs,
            );
            *callout_rect = cr.response.rect;
            *callout_clicked |= cr.action_clicked;
        };

        // Frame 1: mount all controls.
        ctx.run_ui(raw.clone(), |ui| {
            render_all(
                ui,
                &mut cb_on,
                &mut sw_on,
                &mut seg_idx,
                &mut callout_clicked,
                &mut cb_rect,
                &mut sw_rect,
                &mut seg_rect,
                &mut callout_rect,
            );
        })
        .textures_delta
        .clear();

        let click_at = |raw: &mut RawInput, pos: Pos2, pressed: bool, t: f64| {
            raw.time = Some(t);
            raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
        };

        // Click checkbox -> toggles cb_on.
        for (pressed, t) in [(true, 1.1), (false, 1.15)] {
            click_at(&mut raw, cb_rect.center(), pressed, t);
            ctx.run_ui(raw.clone(), |ui| {
                render_all(
                    ui,
                    &mut cb_on,
                    &mut sw_on,
                    &mut seg_idx,
                    &mut callout_clicked,
                    &mut cb_rect,
                    &mut sw_rect,
                    &mut seg_rect,
                    &mut callout_rect,
                );
            })
            .textures_delta
            .clear();
        }
        assert!(cb_on, "clicking checkbox must toggle state");

        // Click switch -> toggles sw_on.
        for (pressed, t) in [(true, 1.2), (false, 1.25)] {
            click_at(&mut raw, sw_rect.center(), pressed, t);
            ctx.run_ui(raw.clone(), |ui| {
                render_all(
                    ui,
                    &mut cb_on,
                    &mut sw_on,
                    &mut seg_idx,
                    &mut callout_clicked,
                    &mut cb_rect,
                    &mut sw_rect,
                    &mut seg_rect,
                    &mut callout_rect,
                );
            })
            .textures_delta
            .clear();
        }
        assert!(sw_on, "clicking switch must toggle state");

        // Click right half of segmented -> selects index 1.
        let seg_two = pos2(seg_rect.right() - 10.0, seg_rect.center().y);
        for (pressed, t) in [(true, 1.3), (false, 1.35)] {
            click_at(&mut raw, seg_two, pressed, t);
            ctx.run_ui(raw.clone(), |ui| {
                render_all(
                    ui,
                    &mut cb_on,
                    &mut sw_on,
                    &mut seg_idx,
                    &mut callout_clicked,
                    &mut cb_rect,
                    &mut sw_rect,
                    &mut seg_rect,
                    &mut callout_rect,
                );
            })
            .textures_delta
            .clear();
        }
        assert_eq!(seg_idx, 1, "clicking second segment must select index 1");

        // Click callout's trailing Upgrade button -> fires action_clicked.
        let act_pt = pos2(callout_rect.right() - 32.0, callout_rect.center().y);
        for (pressed, t) in [(true, 1.4), (false, 1.45)] {
            click_at(&mut raw, act_pt, pressed, t);
            ctx.run_ui(raw.clone(), |ui| {
                render_all(
                    ui,
                    &mut cb_on,
                    &mut sw_on,
                    &mut seg_idx,
                    &mut callout_clicked,
                    &mut cb_rect,
                    &mut sw_rect,
                    &mut seg_rect,
                    &mut callout_rect,
                );
            })
            .textures_delta
            .clear();
        }
        assert!(callout_clicked, "clicking callout action button must fire action_clicked");
    }

    #[test]
    fn show_chip_dismiss_and_show_select_open_and_pick_work_end_to_end() {
        let ctx = Context::default();
        crate::components::install(&ctx);
        let _ = workspace_rs::register_font_system(&ctx);
        let cs = ColorSystem::derive(ThemeSeed::mnemonic(), Mode::Dark);

        let mut chip_rect = Rect::NOTHING;
        let mut sel_rect = Rect::NOTHING;
        let mut dismissed = false;
        let mut picked = None;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, 360.0))),
            time: Some(1.0),
            ..Default::default()
        };

        let items = [
            option_list::Item::Option(option_list::OptionRow::new(0, "Mnemonic").selected(true)),
            option_list::Item::Option(option_list::OptionRow::new(1, "Nord")),
        ];

        let step = |raw: &RawInput,
                    chip_rect: &mut Rect,
                    sel_rect: &mut Rect,
                    dismissed: &mut bool,
                    picked: &mut Option<usize>| {
            ctx.run_ui(raw.clone(), |ui| {
                let chip_props = chip::Props::new("alice")
                    .tone(status::Tone::Danger)
                    .dismissible(true);
                let co = show_chip(ui, ui.make_persistent_id("test_chip"), &chip_props, &cs);
                *chip_rect = co.response.rect;
                *dismissed |= co.dismissed;

                let so = show_select(
                    ui,
                    ui.make_persistent_id("test_sel"),
                    "Mnemonic",
                    &items,
                    180.0,
                    220.0,
                    &cs,
                );
                *sel_rect = so.response.rect;
                if let Some(id) = so.selected_id {
                    *picked = Some(id);
                }
            })
            .textures_delta
            .clear();
        };

        let click = |raw: &mut RawInput, pos: Pos2, t: f64,
                     chip_rect: &mut Rect, sel_rect: &mut Rect,
                     dismissed: &mut bool, picked: &mut Option<usize>| {
            for (pressed, dt) in [(true, 0.0), (false, 0.04)] {
                raw.time = Some(t + dt);
                raw.events = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                step(raw, chip_rect, sel_rect, dismissed, picked);
            }
        };

        // Mount.
        step(&raw, &mut chip_rect, &mut sel_rect, &mut dismissed, &mut picked);

        // Dismiss chip by clicking its trailing × button.
        let x_pt = pos2(chip_rect.right() - 10.0, chip_rect.center().y);
        click(&mut raw, x_pt, 1.1, &mut chip_rect, &mut sel_rect, &mut dismissed, &mut picked);
        assert!(dismissed, "clicking chip dismiss button must fire dismissed");

        // Open select by clicking its trigger.
        click(
            &mut raw,
            sel_rect.center(),
            1.3,
            &mut chip_rect,
            &mut sel_rect,
            &mut dismissed,
            &mut picked,
        );
        assert!(is_any_select_open(&ctx), "clicking select trigger must open popover");

        // Click second option ("Nord") below the trigger.
        let opt2 = pos2(sel_rect.left() + 40.0, sel_rect.bottom() + 46.0);
        click(&mut raw, opt2, 1.5, &mut chip_rect, &mut sel_rect, &mut dismissed, &mut picked);
        assert_eq!(picked, Some(1), "clicking second select option must pick id 1");
        assert!(!is_any_select_open(&ctx), "picking option must close popover");
    }
}
