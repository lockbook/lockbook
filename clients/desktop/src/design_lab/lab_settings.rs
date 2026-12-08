//! The lab's own global settings — note font, color theme, appearance, and
//! accent — as design-system controls.
//!
//! The top bar, the Controls page, and the Settings page all call these, so the
//! lab's chrome is the first real consumer of [`Picker`], [`segmented_with`],
//! and the tokens they resolve. Each returns the [`LabSetting`] chosen this
//! frame; [`DesignLabApp`](super::DesignLabApp) applies it.

use egui::{Id, Sense, Ui, vec2};
use workspace_rs::font::slot::Slot;
use workspace_rs::theme::palette_v2::Mode;

use super::kit::button::ButtonSize;
use super::kit::color::{Accent, Hue, ThemeSeed};
use super::kit::controls::{
    Ctl, HAlign, RowLead, Seg, Swatch, SwatchLayout, line, measure, segmented_with, swatch_group,
};
use super::kit::select::{Choice, Picker};
use super::kit::text::Weight;

/// Phosphor `monitor`, `sun`, and `moon` (not yet in the curated constant set).
const MONITOR: &str = "\u{e32e}";
const SUN: &str = "\u{e472}";
const MOON: &str = "\u{e330}";

const ACCENTS: [Accent; 7] = [
    Accent::Ink,
    Accent::Blue,
    Accent::Green,
    Accent::Yellow,
    Accent::Red,
    Accent::Magenta,
    Accent::Cyan,
];

/// A change to one of the lab's global settings.
#[derive(Clone, PartialEq)]
pub enum LabSetting {
    /// Note font family; `None` is the platform default.
    Font(Option<String>),
    /// Theme preset by name; the accent carries over.
    Theme(&'static str),
    /// Light or dark; `None` follows the system.
    Appearance(Option<Mode>),
    Accent(Accent),
}

/// Combobox over the curated font slots and every installed text family.
pub fn font_picker(ui: &mut Ui, c: &Ctl, id: Id) -> Option<LabSetting> {
    let active = workspace_rs::font::note_family(false);
    let face = workspace_rs::font::system::shown_name(active);
    let slots: Vec<Slot> = Slot::shown().collect();
    let installed = workspace_rs::font::system::families();
    let device: Vec<&'static str> = installed
        .unwrap_or_default()
        .iter()
        .filter(|(_, mono)| !mono)
        .map(|&(family, _)| family)
        .collect();

    let mut choices: Vec<Choice> = slots
        .iter()
        .map(|slot| {
            Choice::new(slot.name())
                .meta(workspace_rs::font::system::shown_name(slot.drawn_family()))
                .group("CURATED")
        })
        .collect();
    choices.extend(
        device
            .iter()
            .map(|family| Choice::new(family).group("ON THIS DEVICE")),
    );
    let selected = slots
        .iter()
        .position(|slot| slot.drawn_family() == active)
        .or_else(|| {
            device
                .iter()
                .position(|&family| family == active)
                .map(|i| slots.len() + i)
        });

    // The installed-font scan runs off the UI thread; keep polling until it lands.
    let scanning = installed.is_none();
    if scanning {
        ui.ctx().request_repaint();
    }
    let idx = Picker::combobox(id, face, &choices, selected, "Filter fonts")
        .width(256.0)
        .note(scanning.then_some("SCANNING INSTALLED FONTS…"))
        .show(ui, c)?;
    let family = match slots.get(idx) {
        Some(&slot) if slot == Slot::platform() => None,
        Some(slot) => slot.family(),
        None => device.get(idx - slots.len()).copied(),
    };
    Some(LabSetting::Font(family.map(str::to_owned)))
}

/// Select over the theme presets, each previewed by its canvas and ink.
pub fn theme_picker(ui: &mut Ui, c: &Ctl, id: Id) -> Option<LabSetting> {
    let cs = c.cs;
    let pole = |seed: &ThemeSeed| match cs.mode {
        Mode::Dark => (seed.dark.canvas, seed.dark.ink),
        Mode::Light => (seed.light.canvas, seed.light.ink),
    };
    let presets = ThemeSeed::presets();
    let choices: Vec<Choice> = presets
        .iter()
        .map(|seed| {
            let (canvas, ink) = pole(seed);
            Choice::new(seed.name).lead(RowLead::Swatch(canvas, ink))
        })
        .collect();
    let selected = presets.iter().position(|seed| seed.name == cs.seed.name);
    let idx = Picker::select(id, cs.seed.name, &choices, selected)
        .swatch(pole(&cs.seed))
        .show(ui, c)?;
    Some(LabSetting::Theme(presets[idx].name))
}

/// System / Light / Dark segmented control. `labels` adds text beside the
/// icons where there is room for it.
pub fn appearance_picker(
    ui: &mut Ui, c: &Ctl, id: Id, current: Option<Mode>, labels: bool,
) -> Option<LabSetting> {
    const MODES: [(Option<Mode>, &str, &str); 3] = [
        (None, MONITOR, "System"),
        (Some(Mode::Light), SUN, "Light"),
        (Some(Mode::Dark), MOON, "Dark"),
    ];
    let segs = MODES.map(|(_, icon, label)| Seg {
        icon: (!labels).then_some(icon),
        label: if labels { label } else { "" },
    });
    let mut idx = MODES
        .iter()
        .position(|(mode, ..)| *mode == current)
        .unwrap_or(0);
    segmented_with(ui, c, id, &segs, &mut idx).then(|| LabSetting::Appearance(MODES[idx].0))
}

/// The swatch for one accent: its solid, and the tint and ink it lends the UI.
pub fn accent_swatch(c: &Ctl, accent: Accent) -> Swatch {
    let scale = c.cs.accent_scale(accent);
    Swatch {
        solid: scale.solid(),
        on_solid: scale.on_solid,
        tint: scale.ui_bg(),
        ink: scale.text_low(),
    }
}

fn accent_fill(c: &Ctl, accent: Accent) -> egui::Color32 {
    accent_swatch(c, accent).solid
}

/// Select over the accents, for places too tight for a swatch row.
pub fn accent_picker(ui: &mut Ui, c: &Ctl, id: Id) -> Option<LabSetting> {
    let cs = c.cs;
    let degrees: Vec<String> = Hue::ALL
        .iter()
        .map(|hue| format!("{:.0}°", cs.seed.hues[hue.index()]))
        .collect();
    let choices: Vec<Choice> = ACCENTS
        .iter()
        .map(|&accent| {
            let fill = accent_fill(c, accent);
            let choice = Choice::new(accent.name()).lead(RowLead::Swatch(fill, fill));
            match accent.hue() {
                None => choice.meta("Mono").group("MONOCHROME"),
                Some(hue) => choice.meta(&degrees[hue.index()]).group("ACCENT HUE"),
            }
        })
        .collect();
    let selected = ACCENTS.iter().position(|&a| a == cs.seed.accent);
    let fill = accent_fill(c, cs.seed.accent);
    let idx = Picker::select(id, cs.seed.accent.name(), &choices, selected)
        .swatch((fill, fill))
        .show(ui, c)?;
    Some(LabSetting::Accent(ACCENTS[idx]))
}

/// One swatch per accent, in the shape and selected cue the Controls page chose.
pub fn accent_swatches(ui: &mut Ui, c: &Ctl, id: Id) -> Option<LabSetting> {
    let swatches = ACCENTS.map(|accent| accent_swatch(c, accent));
    let mut idx = ACCENTS
        .iter()
        .position(|&a| a == c.cs.seed.accent)
        .unwrap_or(0);
    swatch_group(ui, c, id, &swatches, &mut idx).then(|| LabSetting::Accent(ACCENTS[idx]))
}

/// The accent control in whichever [`SwatchLayout`] the Controls page chose.
pub fn accent_control(ui: &mut Ui, c: &Ctl, id: Id) -> Option<LabSetting> {
    match c.ctrl.swatch_layout {
        SwatchLayout::Row => accent_swatches(ui, c, id),
        SwatchLayout::Select => accent_picker(ui, c, id),
        SwatchLayout::Named => {
            // The name leads the swatches in reading order under either
            // layout direction.
            let name = c.cs.seed.accent.name();
            if ui.layout().main_dir() == egui::Direction::RightToLeft {
                let picked = accent_swatches(ui, c, id);
                swatch_name(ui, c, name);
                picked
            } else {
                swatch_name(ui, c, name);
                accent_swatches(ui, c, id)
            }
        }
    }
}

/// The chosen swatch's name, set quietly beside its row.
pub fn swatch_name(ui: &mut Ui, c: &Ctl, name: &str) {
    let size = ButtonSize::Compact;
    let w = measure(ui, name, size.font_size(), size.line_height(), Weight::Regular, false);
    let (rect, _) = ui.allocate_exact_size(vec2(w.ceil(), size.height()), Sense::hover());
    line(
        ui,
        name,
        size.font_size(),
        size.line_height(),
        Weight::Regular,
        c.cs.neutral.text_low(),
        rect.left(),
        rect.center().y,
        w + 4.0,
        false,
        HAlign::Left,
    );
}
