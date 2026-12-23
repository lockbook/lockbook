//! Unified side-by-side Component Library workspace (`ThreePhaseApp`).
//!
//! Left: organic dependency-shaped pan/zoom Map Canvas.
//! Right (when a node is selected): Pokédex-style Component Inspector.

use egui::{Color32, Key, Rect, pos2};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::Mode;

use lb_ui::core::{
    ActionCatalog, ActionId, FrameEffects, FrameInput, KeyChord, MeasureCtx, PaintCtx, ScopeId,
    Slot, col_place,
};
use lb_ui::host::{FrameTelemetry, ThreePhaseApp};
use lb_ui::primitives::button::{self, Variant};
use lb_ui::registry::{CATALOG, ComponentId, ComponentStatus};
use lb_ui::tokens::{
    Accent, ColorSystem, Contrast, Ink, ShapedText, Space, TextRole, ThemeSeed, Weight, hairline,
    shape_role,
};

use crate::dossier;
use crate::tech_tree;

/// Phosphor 2.1 PUA glyphs for appearance controls (Light/Dark + High Contrast).
const PH_SUN: &str = "\u{e472}";
const PH_MOON: &str = "\u{e330}";
const PH_CIRCLE_HALF: &str = "\u{e18c}";

const ACCENT_ORDER: [Accent; 7] = [
    Accent::Yellow,
    Accent::Blue,
    Accent::Ink,
    Accent::Green,
    Accent::Magenta,
    Accent::Cyan,
    Accent::Red,
];

pub struct ComponentLibraryApp {
    /// Currently inspected component in the side Index (`None` = full-width map).
    pub selected: Option<ComponentId>,

    pub theme_idx: usize,
    pub accent_idx: usize,
    pub mode: Mode,
    pub contrast: Contrast,
    pub cs: ColorSystem,

    // Minimal top bar buttons
    btn_fit: button::State,
    btn_mode: button::State,
    btn_contrast: button::State,
    btn_theme: button::State,
    btn_accent: button::State,

    pub map: tech_tree::State,
    pub index: dossier::State,
    pub telemetry: FrameTelemetry,
}

impl Default for ComponentLibraryApp {
    fn default() -> Self {
        let mut seed = ThemeSeed::mnemonic();
        seed.accent = ACCENT_ORDER[0];
        let mode = Mode::Dark;
        let contrast = Contrast::Standard;
        let cs = ColorSystem::derive_with_contrast(seed, mode, contrast);
        Self {
            selected: None,
            theme_idx: 0,
            accent_idx: 0,
            mode,
            contrast,
            cs,
            btn_fit: button::State::new(),
            btn_mode: button::State::new(),
            btn_contrast: button::State::new(),
            btn_theme: button::State::new(),
            btn_accent: button::State::new(),
            map: tech_tree::State::default(),
            index: dossier::State::default(),
            telemetry: FrameTelemetry::default(),
        }
    }
}

const S_APP: ScopeId = ScopeId("component_library.app");
const S_INDEX: ScopeId = ScopeId("component_library.index");

const A_CLOSE_INDEX: ActionId = ActionId("component_library.close_index");
const A_TOGGLE_MODE: ActionId = ActionId("component_library.toggle_mode");
const A_TOGGLE_CONTRAST: ActionId = ActionId("component_library.toggle_contrast");
const A_CYCLE_THEME: ActionId = ActionId("component_library.cycle_theme");

impl ComponentLibraryApp {
    fn build_action_catalog(&self) -> ActionCatalog {
        let mut cat = ActionCatalog::new();
        cat.scope(S_APP, "Component Library")
            .action(A_TOGGLE_MODE, "Toggle Dark / Light", Some(KeyChord::key(Key::M)))
            .action(A_TOGGLE_CONTRAST, "Toggle High Contrast", Some(KeyChord::key(Key::C)))
            .action(A_CYCLE_THEME, "Cycle Theme", Some(KeyChord::key(Key::T)));
        if self.selected.is_some() {
            cat.scope(S_INDEX, "Component Index").action(
                A_CLOSE_INDEX,
                "Close Index",
                Some(KeyChord::key(Key::Escape)),
            );
        }
        cat
    }

    pub fn rebuild_colors(&mut self) {
        let presets = ThemeSeed::presets();
        let mut seed = presets[self.theme_idx % presets.len()];
        seed.accent = ACCENT_ORDER[self.accent_idx % ACCENT_ORDER.len()];
        self.cs = ColorSystem::derive_with_contrast(seed, self.mode, self.contrast);
    }

    pub fn select(&mut self, id: ComponentId, glide_overlay_w: Option<f32>, now: f64) {
        self.selected = Some(id);
        self.index.scroll_y = 0.0;
        if let Some(ow) = glide_overlay_w {
            self.map.focus_node(id, ow, now);
        }
    }

    fn top_bar_props(&self) -> TopBarProps {
        let presets = ThemeSeed::presets();
        let theme_name = presets[self.theme_idx % presets.len()].name;
        let accent_name = ACCENT_ORDER[self.accent_idx % ACCENT_ORDER.len()].name();
        let mode_glyph = match self.mode {
            Mode::Dark => PH_MOON,
            Mode::Light => PH_SUN,
        };
        TopBarProps {
            fit: button::Props::ghost("Fit")
                .compact()
                .icon(phosphor::ARROWS_IN_SIMPLE),
            mode: button::Props::icon_only(Variant::Ghost, mode_glyph)
                .compact(),
            contrast: button::Props::icon_only(Variant::Ghost, PH_CIRCLE_HALF)
                .compact()
                .selected(self.contrast == Contrast::High)
                .icon_morph(true),
            theme: button::Props::ghost(theme_name)
                .compact(),
            accent: button::Props::ghost(accent_name)
                .compact()
                .selected(true),
        }
    }
}

struct TopBarProps {
    fit: button::Props<'static>,
    mode: button::Props<'static>,
    contrast: button::Props<'static>,
    theme: button::Props<'static>,
    accent: button::Props<'static>,
}

pub struct Layout {
    pub topbar_rect: Rect,
    pub brand_label: ShapedText,
    pub progress_label: ShapedText,
    pub btn_fit: button::Layout,
    pub btn_mode: button::Layout,
    pub btn_contrast: button::Layout,
    pub btn_theme: button::Layout,
    pub btn_accent: button::Layout,
    pub map: tech_tree::Layout,
    pub index: Option<dossier::Layout>,
}

impl ThreePhaseApp for ComponentLibraryApp {
    type Layout = Layout;

    fn handle_input(&mut self, layout: Option<&Self::Layout>, input: &FrameInput) -> FrameEffects {
        let mut effects = FrameEffects::default();

        // 1. Floating Index overlay runs first (front-to-back occlusion & bottom-up keys).
        let overlay_rect = layout.and_then(|l| l.index.as_ref().map(|i| i.panel_rect));
        let pointer_in_overlay = overlay_rect
            .zip(input.pointer.pos)
            .is_some_and(|(r, p)| r.contains(p));

        let mut keyboard_consumed = false;
        let mut specimen_occludes_pointer = false;
        if let Some(idx_lay) = layout.and_then(|l| l.index.as_ref()) {
            let idx_out = dossier::handle_input(&mut self.index, Some(idx_lay), input);
            effects.merge(idx_out.effects);
            keyboard_consumed = idx_out.consumed_keyboard;
            specimen_occludes_pointer = idx_out.occludes_pointer;
            if idx_out.close_index {
                self.selected = None;
                effects.request_repaint();
            } else if let Some(id) = idx_out.select_component {
                let ow = idx_lay.panel_rect.width() + Space::S16.pts();
                self.select(id, Some(ow), input.time);
                effects.request_repaint();
            }
        }

        // 2. Contextual root/index shortcuts via ActionCatalog (skipped if a specimen consumed the key).
        if !keyboard_consumed {
            let catalog = self.build_action_catalog();
            if let Some(act) = catalog.resolve_input(input) {
                match act {
                    A_CLOSE_INDEX => {
                        self.selected = None;
                    }
                    A_TOGGLE_MODE => {
                        self.mode = if self.mode == Mode::Dark { Mode::Light } else { Mode::Dark };
                        self.rebuild_colors();
                    }
                    A_TOGGLE_CONTRAST => {
                        self.contrast = self.contrast.toggle();
                        self.rebuild_colors();
                    }
                    A_CYCLE_THEME => {
                        self.theme_idx = (self.theme_idx + 1) % ThemeSeed::presets().len();
                        self.rebuild_colors();
                    }
                    _ => {}
                }
                effects.request_repaint();
            }
        }

        // 3. Minimal top bar controls
        let props = self.top_bar_props();
        let r_fit = button::handle_input(&mut self.btn_fit, &props.fit, layout.map(|l| &l.btn_fit), input);
        effects.merge(r_fit.effects);
        if r_fit.clicked {
            if let Some(lay) = layout {
                self.map.fit_to_viewport(lay.map.viewport, input.time, false);
                effects.request_repaint();
            }
        }

        let r_mode = button::handle_input(&mut self.btn_mode, &props.mode, layout.map(|l| &l.btn_mode), input);
        effects.merge(r_mode.effects);
        if r_mode.clicked {
            self.mode = if self.mode == Mode::Dark { Mode::Light } else { Mode::Dark };
            self.rebuild_colors();
            effects.request_repaint();
        }

        let r_contrast = button::handle_input(
            &mut self.btn_contrast,
            &props.contrast,
            layout.map(|l| &l.btn_contrast),
            input,
        );
        effects.merge(r_contrast.effects);
        if r_contrast.clicked {
            self.contrast = self.contrast.toggle();
            self.rebuild_colors();
            effects.request_repaint();
        }

        let r_theme = button::handle_input(&mut self.btn_theme, &props.theme, layout.map(|l| &l.btn_theme), input);
        effects.merge(r_theme.effects);
        if r_theme.clicked {
            self.theme_idx = (self.theme_idx + 1) % ThemeSeed::presets().len();
            self.rebuild_colors();
            effects.request_repaint();
        }

        let r_accent = button::handle_input(&mut self.btn_accent, &props.accent, layout.map(|l| &l.btn_accent), input);
        effects.merge(r_accent.effects);
        if r_accent.clicked {
            self.accent_idx = (self.accent_idx + 1) % ACCENT_ORDER.len();
            self.rebuild_colors();
            effects.request_repaint();
        }

        // 4. Map canvas input (occluded when pointer is over the floating Index or any open specimen overlay)
        let map_input = if pointer_in_overlay || specimen_occludes_pointer {
            input.occlude_pointer()
        } else {
            input.clone()
        };
        let map_out = tech_tree::handle_input(&mut self.map, layout.map(|l| &l.map), &map_input);
        effects.merge(map_out.effects);
        if let Some(id) = map_out.select_component {
            // Opening/switching from the map NEVER shifts the graph's screen position!
            self.select(id, None, input.time);
            self.index.push_event(format!("Selected {}", id.spec().name));
            effects.request_repaint();
        }

        effects
    }

    fn layout(&self, viewport: Rect, m: &MeasureCtx<'_>) -> Self::Layout {
        let rows = col_place(viewport, 0.0, &[Slot::Fixed(Space::S48.pts()), Slot::Grow(1.0)]);
        let topbar_rect = rows[0];
        let body_rect = rows[1];

        let props = self.top_bar_props();

        let brand_label = shape_role(m, TextRole::Body, Some(Weight::Strong), "Component Library", 180.0, 1);
        let reviewed = CATALOG.iter().filter(|s| s.status == ComponentStatus::Reviewed).count();
        let unreviewed = CATALOG.iter().filter(|s| s.status == ComponentStatus::Unreviewed).count();
        let progress_txt = format!("{reviewed} / {} reviewed · {unreviewed} unreviewed", CATALOG.len());
        let progress_label = shape_role(m, TextRole::Mono, Some(Weight::Regular), &progress_txt, 280.0, 1);

        let m_accent = button::measure(&props.accent, m);
        let m_theme = button::measure(&props.theme, m);
        let m_contrast = button::measure(&props.contrast, m);
        let m_mode = button::measure(&props.mode, m);
        let m_fit = button::measure(&props.fit, m);
        let btn_y = (topbar_rect.center().y - m_fit.rect.height() * 0.5).round();

        let mut rx = topbar_rect.right() - Space::S16.pts();
        rx -= m_accent.rect.width();
        let btn_accent = m_accent.at(pos2(rx, btn_y));
        rx -= Space::S4.pts() + m_theme.rect.width();
        let btn_theme = m_theme.at(pos2(rx, btn_y));
        rx -= Space::S4.pts() + m_contrast.rect.width();
        let btn_contrast = m_contrast.at(pos2(rx, btn_y));
        rx -= Space::S4.pts() + m_mode.rect.width();
        let btn_mode = m_mode.at(pos2(rx, btn_y));
        rx -= Space::S8.pts() + m_fit.rect.width();
        let btn_fit = m_fit.at(pos2(rx, btn_y));

        // Map ALWAYS owns the full body_rect so opening/closing the overlay causes 0pt shift!
        let map = tech_tree::layout(&self.map, self.selected, body_rect, m);

        // Floating Pokédex Index overlay anchored inset from the right edge.
        let index = self.selected.map(|sel| {
            let margin = Space::S16.pts();
            let panel_w = (body_rect.width() * 0.36)
                .clamp(432.0, 480.0)
                .min((body_rect.width() - margin * 2.0).max(256.0));
            let overlay_rect = Rect::from_min_max(
                pos2(body_rect.right() - margin - panel_w, body_rect.top() + margin),
                pos2(body_rect.right() - margin, body_rect.bottom() - margin),
            );
            dossier::layout(&self.index, sel, overlay_rect, body_rect, m)
        });

        Layout {
            topbar_rect,
            brand_label,
            progress_label,
            btn_fit,
            btn_mode,
            btn_contrast,
            btn_theme,
            btn_accent,
            map,
            index,
        }
    }

    fn paint(&self, layout: &Self::Layout, p: &mut PaintCtx<'_>) {
        let cs = &self.cs;
        let props = self.top_bar_props();

        // Quiet single-line top bar
        p.rect_filled(layout.topbar_rect, 0.0, cs.neutral.canvas);
        p.line_segment(
            [
                pos2(layout.topbar_rect.left(), layout.topbar_rect.bottom()),
                pos2(layout.topbar_rect.right(), layout.topbar_rect.bottom()),
            ],
            hairline(cs),
        );

        let cy = layout.topbar_rect.center().y;
        let bx = layout.topbar_rect.left() + Space::S16.pts();
        layout.brand_label.paint_at(
            p,
            pos2(bx, layout.brand_label.metrics.box_top_for_optical_center(cy)),
            Ink::Primary.resolve(cs),
        );
        layout.progress_label.paint_at(
            p,
            pos2(
                bx + layout.brand_label.width() + Space::S12.pts(),
                layout.progress_label.metrics.box_top_for_optical_center(cy),
            ),
            Ink::Tertiary.resolve(cs),
        );

        button::paint(&self.btn_fit, &props.fit, &layout.btn_fit, cs, p);
        button::paint(&self.btn_mode, &props.mode, &layout.btn_mode, cs, p);
        button::paint(&self.btn_contrast, &props.contrast, &layout.btn_contrast, cs, p);
        button::paint(&self.btn_theme, &props.theme, &layout.btn_theme, cs, p);
        button::paint(&self.btn_accent, &props.accent, &layout.btn_accent, cs, p);

        // Spatial Map on left (recipe chip hovers in the Index illuminate the map live!)
        tech_tree::paint(
            &self.map,
            self.selected,
            self.index.recipe_hovered,
            &layout.map,
            cs,
            p,
        );

        // Side Component Index on right
        if let (Some(sel), Some(idx_lay)) = (self.selected, &layout.index) {
            dossier::paint(&self.index, sel, idx_lay, cs, p);
        }
    }

    fn clear_color(&self) -> Color32 {
        self.cs.neutral.canvas
    }

    fn on_frame_telemetry(&mut self, telemetry: FrameTelemetry) {
        self.telemetry = telemetry;
    }
}
