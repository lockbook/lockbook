//! Thin desktop sheet / settings / onboarding button adapter backed 100% by
//! `lb_ui::primitives::button` via [`crate::components::foundation::ui_host`].

use egui::{Color32, Id, Response, Ui, vec2};
use lb_ui::primitives::button::{Props, Size, Variant};
use workspace_rs::style::chrome::{KbdPart, Shortcut, control_height, phosphor};
use workspace_rs::style::color::Theme;

use crate::components::ds::DesktopDs;
use crate::components::foundation::ui_host::{
    measure_button, show_button, show_button_exact, show_icon_button_at,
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

    fn build_props<'b>(&'b self, shortcut_str: &'b Option<String>) -> Props<'b> {
        let variant = match (self.treatment, self.tone) {
            (Treatment::Primary, Tone::Brand) => Variant::Primary,
            (Treatment::Primary, Tone::Accent) => Variant::PrimaryAccent,
            (Treatment::Primary, Tone::Danger) => Variant::PrimaryDanger,
            (Treatment::Secondary, Tone::Danger) | (Treatment::Quiet, Tone::Danger) => {
                Variant::GhostDanger
            }
            (Treatment::Secondary, _) => Variant::Secondary,
            (Treatment::Quiet, _) => Variant::Ghost,
        };
        let size = match self.height {
            Some(h) if h <= 30.0 => Size::Compact,
            _ => Size::Default,
        };
        let mut p = Props::new(variant)
            .size(size)
            .disabled(!self.enabled)
            .copy_feedback(self.copy_feedback.is_some());
        if !self.label.is_empty() {
            p = p.label(&self.label);
        }
        if let Some(ic) = self.icon {
            p = p.icon(ic);
        }
        if let Some(sc) = shortcut_str.as_deref().filter(|s| !s.is_empty()) {
            p = p.shortcut(sc);
        }
        p
    }

    pub fn measure_width(&self, ui: &Ui) -> f32 {
        let sc = self.shortcut.map(shortcut_to_string);
        let mut w = measure_button(ui.ctx(), &self.build_props(&sc)).x;
        if let Some(mw) = self.max_width {
            w = w.min(mw).max(0.0);
        }
        w.ceil()
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let ds = DesktopDs::resolve(ui.ctx());
        let sc = self.shortcut.map(shortcut_to_string);
        let props = self.build_props(&sc);
        let id = self.copy_feedback.unwrap_or_else(|| {
            let id = ui.next_auto_id();
            ui.skip_ahead_auto_ids(1);
            id
        });
        if self.max_width.is_some() || self.height.is_some() {
            let nat = measure_button(ui.ctx(), &props);
            let w = self.max_width.map_or(nat.x, |mw| nat.x.min(mw).max(1.0));
            let h = self.height.unwrap_or(nat.y);
            let (_, slot) = ui.allocate_space(vec2(w, h));
            show_button_exact(ui, id, slot, &props, &ds.cs)
        } else {
            show_button(ui, id, &props, &ds.cs)
        }
    }
}

/// Square icon button on the control height ladder, backed by `lb-ui`.
pub fn icon_button(
    ui: &mut Ui, _t: &Theme, glyph: &'static str, active: bool, surface: Color32,
) -> Response {
    icon_button_hit(ui, _t, glyph, active, surface, control_height())
}

/// Square icon button at an explicit `hit` size, backed by `lb-ui`.
pub fn icon_button_hit(
    ui: &mut Ui, _t: &Theme, glyph: &'static str, active: bool, _surface: Color32, hit: f32,
) -> Response {
    let ds = DesktopDs::resolve(ui.ctx());
    let size = if hit <= 30.0 { Size::Compact } else { Size::Default };
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let (_, slot) = ui.allocate_space(vec2(hit, hit));
    show_icon_button_at(ui, id, slot, Variant::Ghost, glyph, size, active, false, false, &ds.cs)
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
