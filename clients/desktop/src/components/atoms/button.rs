//! Desktop button adapter backed by Lockbook's Design System
//! (`design_lab::kit::button::Button` via [`DesktopDs`]).
//!
//! Preserves the ergonomic desktop sheet / settings / onboarding builder API
//! while rendering every button through the unified `DesktopDs` button grammar
//! (OKLCH 12-step ramps, tactile press feel, focus rings, copy feedback, and
//! overflow-safe slot clamping).

use egui::{Color32, Id, Rect, Response, Ui, pos2, vec2};
use lb_ui::tokens::SurfaceGround;
use workspace_rs::style::chrome::{KbdPart, Shortcut, control_height, phosphor};
use workspace_rs::style::color::Theme;

use crate::components::ds::{
    DesktopDs,
    kit::button::{Button as DsButton, ButtonSize, Emphasis},
};

#[derive(Clone, Copy)]
enum Treatment {
    Primary,
    Secondary,
    Quiet,
}

#[derive(Clone, Copy)]
enum Tone {
    Brand,
    Danger,
    Accent,
}

pub struct Button<'a> {
    _tokens: &'a Theme,
    label: String,
    treatment: Treatment,
    tone: Tone,
    enabled: bool,
    height: Option<f32>,
    min_width: Option<f32>,
    max_width: Option<f32>,
    shortcut: Option<Shortcut>,
    icon: Option<&'static str>,
    copy_feedback: Option<Id>,
}

impl<'a> Button<'a> {
    pub fn primary(t: &'a Theme, label: impl Into<String>) -> Self {
        Self::new(t, label, Treatment::Primary)
    }

    pub fn secondary(t: &'a Theme, label: impl Into<String>) -> Self {
        Self::new(t, label, Treatment::Secondary)
    }

    pub fn quiet(t: &'a Theme, label: impl Into<String>) -> Self {
        Self::new(t, label, Treatment::Quiet)
    }

    fn new(tokens: &'a Theme, label: impl Into<String>, treatment: Treatment) -> Self {
        Self {
            _tokens: tokens,
            label: label.into(),
            treatment,
            tone: Tone::Brand,
            enabled: true,
            height: None,
            min_width: None,
            max_width: None,
            shortcut: None,
            icon: None,
            copy_feedback: None,
        }
    }

    pub fn danger(mut self) -> Self {
        self.tone = Tone::Danger;
        self
    }

    pub fn accent(mut self) -> Self {
        self.tone = Tone::Accent;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn height(mut self, h: f32) -> Self {
        self.height = Some(h);
        self
    }

    pub fn max_width(mut self, w: f32) -> Self {
        self.max_width = Some(w);
        self
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn shortcut(mut self, s: Shortcut) -> Self {
        self.shortcut = Some(s);
        self
    }

    pub fn copy_feedback(mut self, id: impl Into<Id>) -> Self {
        self.copy_feedback = Some(id.into());
        self
    }

    fn resolve_size(&self) -> ButtonSize {
        match self.height {
            Some(h) if h >= 36.0 => ButtonSize::Large,
            Some(h) if h <= 30.0 => ButtonSize::Compact,
            _ => ButtonSize::Default,
        }
    }

    fn build<'b>(
        &'b self, ds: &'b DesktopDs, shortcut_str: &'b Option<String>,
    ) -> DsButton<'b> {
        let emphasis = match self.treatment {
            Treatment::Primary => Emphasis::Primary,
            Treatment::Secondary => Emphasis::Secondary,
            Treatment::Quiet => Emphasis::Ghost,
        };
        let mut b = DsButton::new(&ds.cs, emphasis)
            .style(ds.btn)
            .size(self.resolve_size())
            .ground(SurfaceGround::Canvas)
            .disabled(!self.enabled);

        if !self.label.is_empty() {
            b = b.label(&self.label);
        }
        if let Some(ic) = self.icon {
            b = b.icon(ic);
        }
        b = match self.tone {
            Tone::Brand => b,
            Tone::Danger => b.danger(),
            Tone::Accent => b.accent(),
        };
        if let Some(min_w) = self.min_width {
            b = b.min_width(min_w);
        }
        if let Some(sc) = shortcut_str.as_deref() {
            if !sc.is_empty() {
                b = b.shortcut(sc);
            }
        }
        if let Some(id) = self.copy_feedback {
            b = b.copy_feedback(id);
        }
        b
    }

    pub fn measure_width(&self, ui: &Ui) -> f32 {
        let ds = DesktopDs::resolve(ui.ctx());
        let sc = self.shortcut.map(shortcut_to_string);
        let mut w = self.build(&ds, &sc).measure_size(ui).x;
        if let Some(mw) = self.max_width {
            w = w.min(mw).max(0.0);
        }
        w.ceil()
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let ds = DesktopDs::resolve(ui.ctx());
        let sc = self.shortcut.map(shortcut_to_string);
        let auto_id = if self.copy_feedback.is_none() {
            let id = ui.next_auto_id();
            ui.skip_ahead_auto_ids(1);
            Some(id)
        } else {
            None
        };
        let mut btn = self.build(&ds, &sc);
        if let Some(id) = auto_id {
            btn = btn.id(id);
        }
        if self.max_width.is_some() || self.height.is_some() {
            let nat = btn.measure_size(ui);
            let mut w = nat.x;
            if let Some(min_w) = self.min_width {
                w = w.max(min_w);
            }
            if let Some(mw) = self.max_width {
                w = w.min(mw).max(1.0);
            }
            let h = self.height.unwrap_or(nat.y);
            let (slot, _) = ui.allocate_exact_size(vec2(w, h), egui::Sense::hover());
            btn.show_in(ui, slot)
        } else {
            btn.show(ui)
        }
    }
}

/// Square icon button on the control height ladder, backed by `DesktopDs`.
pub fn icon_button(
    ui: &mut Ui, _t: &Theme, glyph: &'static str, active: bool, surface: Color32,
) -> Response {
    icon_button_hit(ui, _t, glyph, active, surface, control_height())
}

/// Square icon button at an explicit `hit` size, backed by `DesktopDs`.
pub fn icon_button_hit(
    ui: &mut Ui, _t: &Theme, glyph: &'static str, active: bool, surface: Color32, hit: f32,
) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let ground = if surface == ds.cs.neutral.canvas {
        SurfaceGround::Canvas
    } else {
        SurfaceGround::Chrome
    };
    let size = if hit <= 30.0 { ButtonSize::Compact } else { ButtonSize::Default };
    let auto_id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let (slot, _) = ui.allocate_exact_size(vec2(hit, hit), egui::Sense::hover());
    let btn = DsButton::icon_only(&ds.cs, Emphasis::Ghost, glyph)
        .style(ds.btn)
        .size(size)
        .ground(ground)
        .selected(active)
        .id(auto_id);
    let _ = (pos2, Rect::NOTHING);
    btn.show_in(ui, slot)
}

fn shortcut_to_string(s: Shortcut) -> String {
    let mut out = String::new();
    for part in s.parts {
        match *part {
            KbdPart::Icon(g) if g == phosphor::COMMAND => out.push('⌘'),
            KbdPart::Icon(g) if g == phosphor::KEY_RETURN => out.push('⏎'),
            KbdPart::Icon(g) => out.push_str(g),
            KbdPart::Mono(t) => out.push_str(t),
            KbdPart::MonoSm(t) if t.eq_ignore_ascii_case("esc") => out.push_str("Esc"),
            KbdPart::MonoSm(t) => out.push_str(t),
        }
    }
    out
}
