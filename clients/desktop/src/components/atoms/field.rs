//! Desktop single-line field adapter backed by Lockbook's Design System
//! (`design_lab::kit::input::TextInput` via [`DesktopDs`]).
//!
//! Preserves the existing desktop sheet / settings / onboarding `Field` API
//! while rendering every input with `GlyphonTextEdit` baseline centering,
//! `InputFrame` × `InputFocus` rings, and DS clear/password/completion slots.

use egui::{Color32, Id, Response, Ui};
use workspace_rs::style::color::Theme;
use workspace_rs::widgets::GlyphonTextEdit;

use crate::components::ds::{
    DesktopDs,
    kit::button::SurfaceGround,
    kit::input::{InputSize, TextInput},
};

type FieldRewrite<'a> = dyn FnOnce(&str, usize, usize) -> (String, usize, usize) + 'a;

pub struct Field<'a> {
    _tokens: &'a Theme,
    text: &'a mut String,
    hint: String,
    width: Option<f32>,
    id_salt: Option<Id>,
    leading: Option<&'static str>,
    leading_ink: Option<Color32>,
    clearable: bool,
    trailing_static: Option<String>,
    select_all_on_focus: bool,
    request_focus: bool,
    completion_suffix: Option<String>,
    completion_full: Option<String>,
    password: bool,
    rewrite: Option<Box<FieldRewrite<'a>>>,
    _sticky: bool,
}

impl<'a> Field<'a> {
    pub fn new(tokens: &'a Theme, text: &'a mut String) -> Self {
        Self {
            _tokens: tokens,
            text,
            hint: String::new(),
            width: None,
            id_salt: None,
            leading: None,
            leading_ink: None,
            clearable: false,
            trailing_static: None,
            select_all_on_focus: false,
            request_focus: false,
            completion_suffix: None,
            completion_full: None,
            password: false,
            rewrite: None,
            _sticky: true,
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }

    /// Stable host id; edit id is `host.with("edit")`.
    pub fn id(mut self, id: impl Into<Id>) -> Self {
        self.id_salt = Some(id.into());
        self
    }

    pub fn leading(mut self, icon: &'static str) -> Self {
        self.leading = Some(icon);
        self
    }

    pub fn leading_ink(mut self, color: Color32) -> Self {
        self.leading_ink = Some(color);
        self
    }

    pub fn clearable(mut self, on: bool) -> Self {
        self.clearable = on;
        self
    }

    pub fn trailing_static(mut self, s: impl Into<String>) -> Self {
        self.trailing_static = Some(s.into());
        self
    }

    pub fn select_all_on_focus(mut self, on: bool) -> Self {
        self.select_all_on_focus = on;
        self
    }

    pub fn request_focus(mut self, on: bool) -> Self {
        self.request_focus = on;
        self
    }

    pub fn completion_suffix(mut self, suffix: impl Into<String>) -> Self {
        let s = suffix.into();
        self.completion_suffix = if s.is_empty() { None } else { Some(s) };
        self
    }

    pub fn completion_full(mut self, full: impl Into<String>) -> Self {
        let s = full.into();
        self.completion_full = if s.is_empty() { None } else { Some(s) };
        self
    }

    pub fn password(mut self, on: bool) -> Self {
        self.password = on;
        self
    }

    pub fn sticky(mut self, on: bool) -> Self {
        self._sticky = on;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let ds = DesktopDs::resolve(ui.ctx());
        let host = self.id_salt.unwrap_or_else(|| {
            let id = ui.next_auto_id();
            ui.skip_ahead_auto_ids(1);
            id
        });
        let edit_id = host.with("edit");
        let width = self
            .width
            .unwrap_or_else(|| crate::components::ui_width(ui).max(1.0));

        // If a caller provides a post-event rewrite (e.g. card number grouping),
        // pre-drain and rewrite right before `TextInput` paints so invalid chars
        // never flash for a frame.
        if let Some(rewrite) = self.rewrite {
            let _ = GlyphonTextEdit::process_events_ex(
                ui,
                edit_id,
                self.text,
                self.completion_full.as_deref(),
                true,
            );
            GlyphonTextEdit::rewrite_buffer(ui, edit_id, self.text, rewrite);
        }

        // Derive full completion string from either `completion_full` or `completion_suffix`.
        let derived_full: Option<String> = self.completion_full.or_else(|| {
            self.completion_suffix.and_then(|suf| {
                if self.text.is_empty() || suf.is_empty() {
                    None
                } else {
                    Some(format!("{}{}", self.text, suf))
                }
            })
        });

        let mut inp = TextInput::new(&ds.cs, ds.el(), ds.input, self.text)
            .id(host)
            .size(InputSize::Default)
            .ground(SurfaceGround::Canvas)
            .hint(&self.hint)
            .clearable(self.clearable)
            .password(self.password)
            .select_all_on_focus(self.select_all_on_focus)
            .request_focus(self.request_focus);

        if let Some(icon) = self.leading {
            inp = inp.leading(icon);
        }
        if let Some(col) = self.leading_ink {
            inp = inp.leading_ink(col);
        }
        if let Some(ref suf) = self.trailing_static {
            inp = inp.trailing_static(suf);
        }
        if let Some(ref full) = derived_full {
            inp = inp.completion_full(Some(full));
        }

        let out = inp.show(ui, width);
        let mut resp = out.resp;
        if out.changed || out.cleared {
            resp.mark_changed();
        }
        resp
    }
}
