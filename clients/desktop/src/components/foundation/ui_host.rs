//! Egui host adapter bridging Lockbook Desktop onto `lb-ui`'s strict 3-phase
//! primitives (`handle_input` → `measure`/`layout` → `paint`).
//!
//! Persists per-instance `lb-ui` retained state + previous-frame layouts in
//! `egui::Context` temp data keyed by widget `Id`, applies `FrameEffects` and
//! `valid_until` repaint scheduling, and registers hit rects with `ui.interact`
//! so existing egui tooltips, focus, layer occlusion, and headless tests work
//! seamlessly.

use egui::{Context, CursorIcon, Id, Key, Rect, Response, Sense, Ui, Vec2, vec2};
use lb_ui::core::{FrameInput, MeasureCtx, PaintCtx, earliest_time};
use lb_ui::primitives::button;
use lb_ui::tokens::ColorSystem;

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
}
