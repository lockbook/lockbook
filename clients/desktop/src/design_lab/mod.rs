//! Lockbook Design Lab — living design system workbench.
//!
//! Module layout:
//! - [`kit`]: tokens, elements, and components with no knowledge of the lab's
//!   pages — what the product app would import
//! - [`pages`]: one page per area, in reading order, each presenting the
//!   kit's options and specimens through the shared [`pages::scaffold`]
//! - [`lab_settings`]: the lab's own font, theme, appearance, and accent controls,
//!   shared by the top bar and the Controls and Settings pages
//! - [`state`]: persisted preferences, `LabPage`, and polarity-resolved `LabStyles`
//! - [`host`] & [`snapshots`]: native winit+wgpu window host and headless 2× PNG
//!   snapshot harness
//!
//! This module is the app shell: sidebar, top bar, and page routing, built from
//! kit components so the lab's chrome follows the choices made on its pages.

pub mod host;
pub mod kit;
pub mod lab_settings;
pub mod pages;
pub mod snapshots;
pub mod state;

use std::sync::mpsc::Sender;
use std::thread;

use egui::{
    CentralPanel, Color32, Context, CursorIcon, Frame, Id, Key, Modifiers, Rect, Sense, Shadow,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use workspace_rs::style::phosphor;
use workspace_rs::theme::palette_v2::{Mode, ThemeExt};

use crate::components;

use self::kit::button;
use self::pages::{
    button_page, color_page, controls_page, dnd_page, elements_page, feedback_page, file_tree_page,
    files_page, inputs_page, overlays_page, scroll_page, settings_page, sidebar_page, type_page,
};

use self::kit::button::{Button, ButtonSize, Emphasis, activated};
use self::kit::color::{Accent, ColorSystem, ModePole, ThemeSeed};
use self::kit::controls::Ctl;
use self::kit::elements::{begin_reveal_scope, paint_icon_centered};
use self::kit::file_icons::FileIcon;
use self::kit::file_row::{FileRow, FileRowState};
use self::kit::scroll::{Edge, ScrollView};
use self::kit::sidebar::{
    CollapsedAccess, SidebarAnim, SidebarGround, SidebarMotion, SidebarResizeEdge, SidebarStyle,
};
use self::kit::space::{Space, vgap};
use self::kit::text::{Weight, paint_on_baseline, prepare_custom};
use self::lab_settings::LabSetting;
use self::pages::controls_page::ControlsPageAction;
use self::pages::elements_page::PolarityAction;
use self::pages::inputs_page::InputsPageAction;
use self::pages::settings_page::SettingsPageAction;
use self::pages::sidebar_page::SidebarPageAction;
use self::state::{PersistedLabState, PersistedMode, spawn_writer, state_file_path};

pub use self::host::run;
pub use self::state::{LabPage, LabStyles, ModeLook, SharedElements, SharedFileElements};

const MAX_COL_W: f32 = 760.0;
const LAB_SIDEBAR_DEFAULT_W: f32 = 216.0;

/// Show `btn` at an exact `rect` inside an absolutely positioned region.
fn place(ui: &mut Ui, rect: Rect, btn: Button<'_>) -> egui::Response {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    btn.show(&mut child)
}

/// Dependency key for memoizing [`ColorSystem::derive`] across frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ColorCacheKey {
    name: &'static str,
    light: ModePole,
    dark: ModePole,
    hues: [u32; 6],
    accent: Accent,
    is_dark: bool,
}

impl ColorCacheKey {
    fn new(seed: ThemeSeed, mode: Mode) -> Self {
        Self {
            name: seed.name,
            light: seed.light,
            dark: seed.dark,
            hues: seed.hues.map(f32::to_bits),
            accent: seed.accent,
            is_dark: mode == Mode::Dark,
        }
    }
}

pub struct DesignLabApp {
    pub page: LabPage,
    pub seed: ThemeSeed,
    pub mode_override: Option<Mode>,
    pub styles: LabStyles,
    pub(crate) text_font: Option<String>,
    last_saved: Option<PersistedLabState>,
    persist_tx: Option<Sender<PersistedLabState>>,
    writer_handle: Option<thread::JoinHandle<()>>,
    pub(crate) snapshot_scroll_y: Option<f32>,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_peeking: bool,
    pub(crate) sidebar_open_anim: SidebarAnim,
    pub(crate) sidebar_peek_anim: SidebarAnim,
    sidebar_width: f32,
    cached_cs: Option<(ColorCacheKey, ColorSystem)>,
}

impl Drop for DesignLabApp {
    fn drop(&mut self) {
        self.persist_tx.take();
        if let Some(h) = self.writer_handle.take() {
            let _ = h.join();
        }
    }
}

impl Default for DesignLabApp {
    fn default() -> Self {
        Self {
            page: LabPage::default(),
            seed: ThemeSeed::mnemonic(),
            mode_override: None,
            styles: LabStyles::default(),
            text_font: None,
            last_saved: None,
            persist_tx: None,
            writer_handle: None,
            snapshot_scroll_y: None,
            sidebar_open: true,
            sidebar_peeking: false,
            sidebar_open_anim: SidebarAnim::settled(1.0),
            sidebar_peek_anim: SidebarAnim::settled(0.0),
            sidebar_width: LAB_SIDEBAR_DEFAULT_W,
            cached_cs: None,
        }
    }
}

impl DesignLabApp {
    /// Load persisted preferences from disk (called once at startup, never in
    /// headless `--snapshot`) and enable background off-UI-thread saves.
    /// Read the persisted lab preferences, if a readable file exists.
    pub(crate) fn load_persisted() -> Option<PersistedLabState> {
        let s = std::fs::read_to_string(state_file_path()?).ok()?;
        serde_json::from_str::<PersistedLabState>(&s).ok()
    }

    pub fn load() -> Self {
        let path = state_file_path();
        let persisted = Self::load_persisted().unwrap_or_default();

        let mut app = Self::from_persisted(&persisted);
        workspace_rs::font::choose(app.text_font.as_deref(), None);
        app.last_saved = Some(app.to_persisted());
        if let Some(path) = path {
            let (tx, handle) = spawn_writer(path);
            app.persist_tx = Some(tx);
            app.writer_handle = handle;
        }
        app
    }

    pub(crate) fn from_persisted(p: &PersistedLabState) -> Self {
        let mut seed = ThemeSeed::presets()
            .iter()
            .copied()
            .find(|s| s.name == p.theme_name)
            .unwrap_or_else(ThemeSeed::mnemonic);
        seed.accent = p.accent;
        let mut app = Self::default();
        app.page = p.page;
        app.seed = seed;
        app.mode_override = p.mode.map(Mode::from);
        app.styles = p.styles;
        app.text_font = p.text_font.clone();
        app
    }

    fn to_persisted(&self) -> PersistedLabState {
        PersistedLabState {
            page: self.page,
            theme_name: self.seed.name.to_owned(),
            mode: self.mode_override.map(PersistedMode::from),
            accent: self.seed.accent,
            text_font: self.text_font.clone(),
            styles: self.styles,
        }
    }

    fn flush_prefs_if_dirty(&mut self) {
        let Some(tx) = &self.persist_tx else { return };
        let cur = self.to_persisted();
        if self.last_saved.as_ref() != Some(&cur) {
            self.last_saved = Some(cur.clone());
            let _ = tx.send(cur);
        }
    }

    fn color_system(&mut self, mode: Mode) -> ColorSystem {
        let key = ColorCacheKey::new(self.seed, mode);
        if let Some((cached_key, cs)) = self.cached_cs {
            if cached_key == key {
                return cs;
            }
        }
        let cs = ColorSystem::derive(self.seed, mode);
        self.cached_cs = Some((key, cs));
        cs
    }

    pub fn ui(&mut self, ctx: &Context) {
        components::install(ctx);
        workspace_rs::font::poll(ctx);
        button::update_focus_modality(ctx);

        let mode = self
            .mode_override
            .unwrap_or_else(|| ctx.get_lb_theme().current);
        let cs = self.color_system(mode);
        let sb_style = self.styles.resolve_sidebar(cs.mode);
        let active_btn = self.styles.resolve(cs.mode);
        let el = active_btn.elements;
        let now = ctx.input(|i| i.time);

        // ── Input phase: global keyboard shortcuts before layout/render ──
        if !ctx.egui_wants_keyboard_input() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Backslash)) {
                self.sidebar_open = !self.sidebar_open;
                self.sidebar_peeking = false;
            } else if (self.sidebar_peeking
                || (sb_style.motion == SidebarMotion::OverlayDrawer && self.sidebar_open))
                && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.sidebar_peeking = false;
                if sb_style.motion == SidebarMotion::OverlayDrawer {
                    self.sidebar_open = false;
                }
            } else {
                let pressed = LabPage::all().find(|page| {
                    page.shortcut()
                        .is_some_and(|(key, _)| ctx.input(|i| i.key_pressed(key)))
                });
                if let Some(page) = pressed {
                    self.page = page;
                }
            }
        }

        let (open_t, moving_o) = self.sidebar_open_anim.step(
            if self.sidebar_open { 1.0 } else { 0.0 },
            now,
            sb_style.motion,
        );
        let peek_target = if !self.sidebar_open
            && sb_style.collapsed_access == CollapsedAccess::EdgePeek
            && self.sidebar_peeking
        {
            1.0
        } else {
            0.0
        };
        let (peek_t, moving_p) =
            self.sidebar_peek_anim
                .step(peek_target, now, SidebarMotion::OverlayDrawer);
        if moving_o || moving_p {
            ctx.request_repaint();
        }

        let mat_fill = sb_style.ground.mat_fill(&cs);

        ctx.root_ui(|root| {
            CentralPanel::default()
                .frame(Frame::new().fill(mat_fill).inner_margin(0.0))
                .show(root, |ui| {
                    let win_rect = ui.available_rect_before_wrap();
                    ui.allocate_exact_size(win_rect.size(), Sense::hover());

                    let floating = sb_style.ground == SidebarGround::FloatingCard;
                    let mat_pad = if floating { 8.0 } else { 0.0 };
                    let card_gap = if floating { 8.0 } else { 0.0 };
                    let card_r =
                        if floating { (el.corner.surface_radius() - 2.0).max(8.0) } else { 0.0 };
                    let inner_win = win_rect.shrink(mat_pad);

                    let rail_w = if sb_style.collapsed_access == CollapsedAccess::IconRail {
                        44.0
                    } else {
                        0.0
                    };
                    let overlay_mode = sb_style.motion == SidebarMotion::OverlayDrawer;
                    let layout_sb_w = if overlay_mode {
                        rail_w
                    } else {
                        rail_w + (self.sidebar_width - rail_w) * open_t
                    };
                    let gap_eff = if layout_sb_w > 1.0 {
                        card_gap * (layout_sb_w / 36.0).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };

                    // ── 1. Main Canvas (pinned top bar + scrollable page column) ──
                    let main_rect = Rect::from_min_max(
                        pos2(inner_win.left() + layout_sb_w + gap_eff, inner_win.top()),
                        inner_win.max,
                    );
                    if floating {
                        let sh = Shadow {
                            offset: [0, 1],
                            blur: 6,
                            spread: 0,
                            color: Color32::from_rgba_unmultiplied(
                                0,
                                0,
                                0,
                                if cs.mode == Mode::Light { 16 } else { 75 },
                            ),
                        };
                        ui.painter().add(sh.as_shape(main_rect, card_r));
                    }
                    ui.painter()
                        .rect_filled(main_rect, card_r, cs.neutral.app_bg());

                    let bar_h = 44.0;
                    let bar_rect =
                        Rect::from_min_size(main_rect.min, vec2(main_rect.width(), bar_h));
                    let content_rect = Rect::from_min_max(
                        pos2(main_rect.left(), bar_rect.bottom()),
                        main_rect.max,
                    );

                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .id_salt("lab_main_top_bar")
                            .max_rect(bar_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_clip_rect(bar_rect.intersect(ui.clip_rect()));
                            self.show_top_chrome_bar(ui, &cs, bar_rect);
                        },
                    );

                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .id_salt("lab_main_scroll_area")
                            .max_rect(content_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_clip_rect(content_rect.intersect(ui.clip_rect()));
                            // The top bar is pinned chrome with a rule of its
                            // own; the page runs off the window's bottom edge.
                            let page_scroll = Id::unique(("design_lab_page_scroll", self.page));
                            ScrollView::vertical(&cs, el, page_scroll)
                                .edges(Edge::ChromeRuled, Edge::Open)
                                .scroll_to(self.snapshot_scroll_y)
                                .show(ui, |ui, _| self.show_column(ui, &cs));
                        },
                    );

                    if floating {
                        ui.painter().rect_stroke(
                            main_rect,
                            card_r,
                            Stroke::new(1.0, cs.neutral.border_subtle()),
                            StrokeKind::Inside,
                        );
                    }

                    // ── 2. Left-Edge Hover Peek trigger (when collapsed + EdgePeek) ──
                    if !self.sidebar_open && sb_style.collapsed_access == CollapsedAccess::EdgePeek
                    {
                        let trigger_r =
                            Rect::from_min_size(win_rect.min, vec2(14.0, win_rect.height()));
                        let drawer_hit = Rect::from_min_size(
                            win_rect.min,
                            vec2(self.sidebar_width + 18.0, win_rect.height()),
                        );
                        if let Some(ptr) = ui.ctx().pointer_latest_pos() {
                            if trigger_r.contains(ptr) {
                                self.sidebar_peeking = true;
                            } else if self.sidebar_peeking && !drawer_hit.contains(ptr) {
                                self.sidebar_peeking = false;
                            }
                        }
                        if peek_t < 0.05 {
                            let cue = Rect::from_center_size(
                                pos2(inner_win.left() + 4.0, inner_win.center().y),
                                vec2(3.0, 44.0),
                            );
                            ui.painter().rect_filled(cue, 1.5, cs.accent().border());
                        }
                    }

                    // ── 3. Collapsed 44pt Icon Rail ──
                    let show_rail =
                        sb_style.collapsed_access == CollapsedAccess::IconRail && open_t < 0.35;
                    if show_rail {
                        let rail_rect =
                            Rect::from_min_size(inner_win.min, vec2(44.0, inner_win.height()));
                        self.paint_lab_icon_rail(ui, &cs, sb_style, rail_rect, card_r, floating);
                    }

                    // ── 4. Full Design Lab Navigation Sidebar (Docked / Overlay / Peek) ──
                    let is_peek_drawer = !self.sidebar_open && peek_t > 0.01;
                    let is_overlay_open = overlay_mode && open_t > 0.01;
                    let is_docked_open =
                        !overlay_mode && open_t > 0.01 && (!show_rail || open_t >= 0.35);

                    if is_docked_open {
                        let vis_w = layout_sb_w.max(1.0);
                        let vis_rect =
                            Rect::from_min_size(inner_win.min, vec2(vis_w, inner_win.height()));
                        let full_rect = Rect::from_min_size(
                            pos2(vis_rect.right() - self.sidebar_width, vis_rect.top()),
                            vec2(self.sidebar_width, vis_rect.height()),
                        );
                        self.paint_lab_sidebar(
                            ui, &cs, sb_style, vis_rect, full_rect, card_r, floating, false, false,
                        );

                        if open_t > 0.98 {
                            self.paint_resize_sash(ui, &cs, sb_style, vis_rect, gap_eff, floating);
                        }
                    } else if is_overlay_open || is_peek_drawer {
                        let t = if is_peek_drawer { peek_t } else { open_t };
                        if is_overlay_open && !is_peek_drawer {
                            let scrim_a =
                                (if cs.mode == Mode::Light { 18.0 } else { 54.0 } * t) as u8;
                            let scrim_resp = ui.interact(
                                main_rect,
                                ui.make_persistent_id("lab_sb_overlay_scrim"),
                                Sense::click(),
                            );
                            if scrim_resp.clicked() {
                                self.sidebar_open = false;
                            }
                            ui.painter().rect_filled(
                                main_rect,
                                card_r,
                                Color32::from_rgba_unmultiplied(0, 0, 0, scrim_a),
                            );
                        }
                        let drawer_inset = if is_peek_drawer && !floating { 8.0 } else { 0.0 };
                        let drawer_h = inner_win.height() - drawer_inset * 2.0;
                        let slide_x =
                            inner_win.left() + drawer_inset - self.sidebar_width * (1.0 - t);
                        let full_rect = Rect::from_min_size(
                            pos2(slide_x, inner_win.top() + drawer_inset),
                            vec2(self.sidebar_width, drawer_h),
                        );
                        let vis_rect = full_rect.intersect(inner_win);
                        let drawer_r = if floating || is_peek_drawer {
                            (el.corner.surface_radius() - 2.0).max(8.0)
                        } else {
                            0.0
                        };
                        let sh = Shadow {
                            offset: [4, 2],
                            blur: 20,
                            spread: 0,
                            color: Color32::from_rgba_unmultiplied(
                                0,
                                0,
                                0,
                                ((if cs.mode == Mode::Light { 34.0 } else { 130.0 }) * t) as u8,
                            ),
                        };
                        ui.painter()
                            .with_clip_rect(inner_win)
                            .add(sh.as_shape(full_rect, drawer_r));
                        self.paint_lab_sidebar(
                            ui,
                            &cs,
                            sb_style,
                            vis_rect,
                            full_rect,
                            drawer_r,
                            floating || is_peek_drawer,
                            true,
                            is_peek_drawer,
                        );
                    }
                });
        });

        self.flush_prefs_if_dirty();
    }

    fn paint_resize_sash(
        &mut self, ui: &mut Ui, cs: &ColorSystem, sb_style: SidebarStyle, vis_rect: Rect,
        gap_eff: f32, floating: bool,
    ) {
        let split_x = vis_rect.right() + gap_eff * 0.5;
        let hit = Rect::from_center_size(
            pos2(split_x, vis_rect.center().y),
            vec2(8.0, vis_rect.height()),
        );
        let resp =
            ui.interact(hit, ui.make_persistent_id("lab_app_sb_resize"), Sense::click_and_drag());
        let active = resp.hovered() || resp.dragged();
        if active {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resp.dragged() {
            self.sidebar_width = (self.sidebar_width + resp.drag_delta().x).clamp(184.0, 300.0);
        }
        if resp.double_clicked() {
            self.sidebar_width = LAB_SIDEBAR_DEFAULT_W;
        }
        if !floating {
            ui.painter().vline(
                vis_rect.right(),
                vis_rect.top()..=vis_rect.bottom(),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
        }
        if active {
            match sb_style.resize_edge {
                SidebarResizeEdge::HairlineGlow => {
                    ui.painter().vline(
                        split_x,
                        (vis_rect.top() + 4.0)..=(vis_rect.bottom() - 4.0),
                        Stroke::new(2.0, cs.accent().solid()),
                    );
                }
                SidebarResizeEdge::PillHandle => {
                    let pill =
                        Rect::from_center_size(pos2(split_x, vis_rect.center().y), vec2(4.0, 42.0));
                    ui.painter()
                        .rect_filled(pill, 2.0, cs.neutral.border_hover());
                }
                SidebarResizeEdge::MinimalCursor => {}
            }
        }
    }

    fn show_column(&mut self, ui: &mut Ui, cs: &ColorSystem) {
        begin_reveal_scope(
            ui.ctx(),
            Id::unique(("design_lab_page_scope", self.page)),
            self.styles.shared.scroll_reveal,
        );
        let avail = ui.available_rect_before_wrap();
        let col_w = (avail.width() - Space::PAGE.pts() * 2.0).clamp(480.0, MAX_COL_W);
        let left_x = (avail.center().x - col_w * 0.5).max(avail.left() + Space::S24.pts());
        let left_pad = (left_x - avail.left()).max(0.0);

        vgap(ui, Space::S24);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(left_pad);
            ui.allocate_ui_with_layout(
                vec2(col_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(col_w);

                    match self.page {
                        LabPage::TypeAndSpace => {
                            let icon_style = self.styles.resolve(cs.mode).elements.icon_style;
                            type_page::show(ui, cs, icon_style, left_x, col_w);
                        }
                        LabPage::Color => color_page::show(ui, cs, left_x, col_w),
                        LabPage::Elements => {
                            let other_mode = match cs.mode {
                                Mode::Dark => Mode::Light,
                                Mode::Light => Mode::Dark,
                            };
                            let mut active_style = self.styles.resolve(cs.mode);
                            let other_style = self.styles.resolve(other_mode);
                            let action = elements_page::show(
                                ui,
                                cs,
                                &mut active_style,
                                other_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply(cs.mode, active_style);
                            match action {
                                PolarityAction::None => {}
                                PolarityAction::FlipMode => {
                                    self.mode_override = Some(other_mode);
                                    ui.ctx().request_repaint();
                                }
                                PolarityAction::CopyToOther => {
                                    self.styles.copy_to_other(cs.mode);
                                }
                            }
                        }
                        LabPage::Buttons => {
                            let mut active_style = self.styles.resolve(cs.mode);
                            button_page::show(ui, cs, &mut active_style, left_x, col_w);
                            self.styles.apply(cs.mode, active_style);
                        }
                        LabPage::Inputs => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let mut input_style = self.styles.resolve_input(cs.mode);
                            let action = inputs_page::show(
                                ui,
                                cs,
                                btn_style,
                                &mut input_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_input(cs.mode, input_style);
                            match action {
                                InputsPageAction::None => {}
                                InputsPageAction::SwitchMode(target) => {
                                    self.mode_override = Some(target);
                                    ui.ctx().request_repaint();
                                }
                                InputsPageAction::CopyModeToOther => {
                                    self.styles.copy_to_other(cs.mode);
                                }
                            }
                        }
                        LabPage::Files => {
                            let mut active_style = self.styles.resolve(cs.mode);
                            let mut file_style = self.styles.resolve_file(cs.mode);
                            files_page::show(
                                ui,
                                cs,
                                &mut active_style,
                                &mut file_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_file(cs.mode, file_style);
                            self.styles.apply(cs.mode, active_style);
                        }
                        LabPage::FileTree => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let mut file_style = self.styles.resolve_file(cs.mode);
                            let input_style = self.styles.resolve_input(cs.mode);
                            let sb_ground = self.styles.resolve_sidebar(cs.mode).ground;
                            file_tree_page::show(
                                ui,
                                cs,
                                btn_style,
                                &mut file_style,
                                input_style,
                                sb_ground,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_file(cs.mode, file_style);
                        }
                        LabPage::Settings => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let input_style = self.styles.resolve_input(cs.mode);
                            let ctrl_style = self.styles.resolve_controls();
                            let mut file_style = self.styles.resolve_file(cs.mode);
                            let action = settings_page::show(
                                ui,
                                cs,
                                btn_style,
                                input_style,
                                ctrl_style,
                                &mut file_style,
                                self.mode_override,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_file(cs.mode, file_style);
                            if let SettingsPageAction::Lab(setting) = action {
                                self.apply_setting(setting);
                                ui.ctx().request_repaint();
                            }
                        }
                        LabPage::Sidebar => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let mut file_style = self.styles.resolve_file(cs.mode);
                            let mut sidebar_style = self.styles.resolve_sidebar(cs.mode);
                            let action = sidebar_page::show(
                                ui,
                                cs,
                                btn_style,
                                &mut file_style,
                                &mut sidebar_style,
                                self.styles.resolve_input(cs.mode),
                                left_x,
                                col_w,
                            );
                            self.styles.apply_file(cs.mode, file_style);
                            self.styles.apply_sidebar(cs.mode, sidebar_style);
                            match action {
                                SidebarPageAction::None => {}
                                SidebarPageAction::SwitchMode(target) => {
                                    self.mode_override = Some(target);
                                    ui.ctx().request_repaint();
                                }
                                SidebarPageAction::CopyModeToOther => {
                                    self.styles.copy_to_other(cs.mode);
                                }
                            }
                        }
                        LabPage::Controls => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let input_style = self.styles.resolve_input(cs.mode);
                            let mut ctrl_style = self.styles.resolve_controls();
                            let action = controls_page::show(
                                ui,
                                cs,
                                btn_style,
                                input_style,
                                &mut ctrl_style,
                                self.mode_override,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_controls(ctrl_style);
                            if !matches!(action, ControlsPageAction::None) {
                                ui.ctx().request_repaint();
                            }
                            match action {
                                ControlsPageAction::None => {}
                                ControlsPageAction::SwitchMode(target) => {
                                    self.mode_override = Some(target);
                                }
                                ControlsPageAction::CopyModeToOther => {
                                    self.styles.copy_to_other(cs.mode);
                                }
                                ControlsPageAction::Lab(setting) => self.apply_setting(setting),
                            }
                        }
                        LabPage::Feedback => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let input_style = self.styles.resolve_input(cs.mode);
                            let ctrl_style = self.styles.resolve_controls();
                            let file_style = self.styles.resolve_file(cs.mode);
                            let mut fb_style = self.styles.resolve_feedback();
                            feedback_page::show(
                                ui,
                                cs,
                                btn_style,
                                input_style,
                                ctrl_style,
                                file_style,
                                &mut fb_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_feedback(fb_style);
                        }
                        LabPage::Overlays => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let input_style = self.styles.resolve_input(cs.mode);
                            let ctrl_style = self.styles.resolve_controls();
                            let fb_style = self.styles.resolve_feedback();
                            let mut ov_style = self.styles.resolve_overlays();
                            overlays_page::show(
                                ui,
                                cs,
                                btn_style,
                                input_style,
                                ctrl_style,
                                fb_style,
                                &mut ov_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_overlays(ov_style);
                        }
                        LabPage::Scroll => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let mut file_style = self.styles.resolve_file(cs.mode);
                            let mut scroll_style = self.styles.resolve_scroll();
                            scroll_page::show(
                                ui,
                                cs,
                                btn_style,
                                &mut file_style,
                                &mut scroll_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_file(cs.mode, file_style);
                            self.styles.apply_scroll(scroll_style);
                        }
                        LabPage::DragDrop => {
                            let btn_style = self.styles.resolve(cs.mode);
                            let input_style = self.styles.resolve_input(cs.mode);
                            let ctrl_style = self.styles.resolve_controls();
                            let file_style = self.styles.resolve_file(cs.mode);
                            let mut dnd_style = self.styles.resolve_dnd();
                            dnd_page::show(
                                ui,
                                cs,
                                btn_style,
                                input_style,
                                ctrl_style,
                                file_style,
                                &mut dnd_style,
                                left_x,
                                col_w,
                            );
                            self.styles.apply_dnd(dnd_style);
                        }
                    }
                },
            );
        });

        vgap(ui, Space::S64);
    }

    fn show_top_chrome_bar(&mut self, ui: &mut Ui, cs: &ColorSystem, bar_rect: Rect) {
        let active_style = self.styles.resolve(cs.mode);
        let el = active_style.elements;

        ui.painter().hline(
            bar_rect.left()..=bar_rect.right(),
            bar_rect.bottom(),
            Stroke::new(1.0, cs.neutral.border_subtle()),
        );

        // Left: Sidebar toggle button + section › page breadcrumb
        let cy = bar_rect.center().y;
        let toggle_rect = Rect::from_min_size(
            pos2(bar_rect.left() + 14.0, (cy - 14.0).round()),
            vec2(28.0, 28.0),
        );
        let toggle = Button::icon_only(cs, Emphasis::Ghost, phosphor::SIDEBAR_SIMPLE)
            .style(active_style)
            .size(ButtonSize::Compact)
            .icon_morph(self.sidebar_open)
            .id(ui.make_persistent_id("lab_sidebar_toggle_btn"));
        if activated(&place(ui, toggle_rect, toggle)) {
            self.sidebar_open = !self.sidebar_open;
            self.sidebar_peeking = false;
        }

        let mut bx = toggle_rect.right() + 10.0;
        let (sec_sh, sec_m) = prepare_custom(
            ui.ctx(),
            self.page.section(),
            12.5,
            16.0,
            Weight::Regular,
            cs.neutral.text_low(),
            160.0,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), sec_sh, sec_m, bx, cy + sec_m.ascender_h * 0.5);
        bx += sec_m.box_rect.width() + 8.0;

        paint_icon_centered(
            ui.painter(),
            pos2(bx + 3.5, cy),
            phosphor::CARET_RIGHT,
            10.0,
            el.icon_style,
            cs.neutral.text_low().gamma_multiply(0.65),
        );
        bx += 14.0;

        let (pg_sh, pg_m) = prepare_custom(
            ui.ctx(),
            self.page.label(),
            12.5,
            16.0,
            Weight::Strong,
            cs.neutral.text_high(),
            200.0,
            1,
            false,
            false,
        );
        paint_on_baseline(ui.painter(), pg_sh, pg_m, bx, cy + pg_m.ascender_h * 0.5);

        // Right: Font · Theme · Appearance · Accent, flush right. These are the
        // same controls the Controls and Settings pages show.
        let c = Ctl::new(
            cs,
            active_style,
            self.styles.resolve_input(cs.mode),
            self.styles.resolve_controls(),
        );
        let inset = Space::S16.pts();
        let controls_rect = Rect::from_min_max(
            pos2(bx + pg_m.box_rect.width() + inset, bar_rect.top()),
            pos2(bar_rect.right() - inset, bar_rect.bottom()),
        );
        let mode_override = self.mode_override;
        let mut picked = None;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(controls_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                ui.set_clip_rect(controls_rect.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
                // Right-to-left layout: the first control added sits rightmost.
                let [accent, appearance, theme, font] = ["accent", "appearance", "theme", "font"]
                    .map(|name| ui.make_persistent_id(("lab_top_bar", name)));
                let pickers = [
                    lab_settings::accent_picker(ui, &c, accent),
                    lab_settings::appearance_picker(ui, &c, appearance, mode_override, false),
                    lab_settings::theme_picker(ui, &c, theme),
                    lab_settings::font_picker(ui, &c, font),
                ];
                picked = pickers.into_iter().flatten().next();
            },
        );
        if let Some(setting) = picked {
            self.apply_setting(setting);
            ui.ctx().request_repaint();
        }
    }

    /// Apply a change made through any of the lab's settings controls.
    fn apply_setting(&mut self, setting: LabSetting) {
        match setting {
            LabSetting::Font(family) => {
                workspace_rs::font::choose(family.as_deref(), None);
                self.text_font = family;
            }
            LabSetting::Theme(name) => {
                if let Some(preset) = ThemeSeed::presets().into_iter().find(|s| s.name == name) {
                    let accent = self.seed.accent;
                    self.seed = ThemeSeed { accent, ..preset };
                }
            }
            LabSetting::Appearance(mode) => self.mode_override = mode,
            LabSetting::Accent(accent) => self.seed.accent = accent,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_lab_sidebar(
        &mut self, ui: &mut Ui, cs: &ColorSystem, sb_style: SidebarStyle, vis_rect: Rect,
        full_rect: Rect, card_r: f32, framed: bool, is_drawer: bool, show_pin_btn: bool,
    ) {
        let btn_style = self.styles.resolve(cs.mode);
        let file_style = self.styles.resolve_file(cs.mode);
        let ground = sb_style.ground.surface_ground();
        let bg_fill = sb_style.ground.sidebar_fill(cs);

        if framed && !is_drawer {
            let sh = Shadow {
                offset: [0, 1],
                blur: 6,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    if cs.mode == Mode::Light { 16 } else { 75 },
                ),
            };
            ui.painter()
                .with_clip_rect(vis_rect.expand(12.0))
                .add(sh.as_shape(full_rect, card_r));
        }

        let clip = vis_rect.intersect(ui.clip_rect());
        ui.painter()
            .with_clip_rect(clip)
            .rect_filled(full_rect, card_r, bg_fill);

        let bar_h = 44.0;
        let footer_h = 40.0;
        let header_rect = Rect::from_min_size(full_rect.min, vec2(full_rect.width(), bar_h));
        let footer_rect = Rect::from_min_size(
            pos2(full_rect.left(), full_rect.bottom() - footer_h),
            vec2(full_rect.width(), footer_h),
        );

        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt(("lab_app_sidebar_body", is_drawer))
                .max_rect(full_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                ui.set_clip_rect(clip);

                // Header (44pt — aligns with main top bar)
                ui.painter().hline(
                    header_rect.left()..=header_rect.right(),
                    header_rect.bottom(),
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                );
                let h_cy = header_rect.center().y;
                let (brand_sh, brand_m) = prepare_custom(
                    ui.ctx(),
                    "Design Lab",
                    13.5,
                    18.0,
                    Weight::Strong,
                    cs.neutral.text_high(),
                    160.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    brand_sh,
                    brand_m,
                    header_rect.left() + 14.0,
                    h_cy + brand_m.ascender_h * 0.5,
                );

                if show_pin_btn {
                    let pin = Button::secondary(cs, "Pin")
                        .style(btn_style)
                        .ground(ground)
                        .size(ButtonSize::Compact)
                        .icon(phosphor::PUSH_PIN)
                        .id(ui.make_persistent_id("lab_sidebar_pin_btn"));
                    let size = pin.measure_size(ui);
                    let pin_rect = Rect::from_min_size(
                        pos2(header_rect.right() - 10.0 - size.x, (h_cy - size.y * 0.5).round()),
                        size,
                    );
                    if activated(&place(ui, pin_rect, pin)) {
                        self.sidebar_open = true;
                        self.sidebar_peeking = false;
                    }
                } else {
                    let (hs, hm) = prepare_custom(
                        ui.ctx(),
                        "⌘\\",
                        10.5,
                        14.0,
                        Weight::Regular,
                        cs.neutral.text_low().gamma_multiply(0.65),
                        40.0,
                        1,
                        true,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        hs,
                        hm,
                        header_rect.right() - 12.0 - hm.box_rect.width(),
                        h_cy + hm.ascender_h * 0.5,
                    );
                }

                // Navigation groups
                let mut y = header_rect.bottom() + 14.0;
                let row_x = full_rect.left() + 8.0;
                let row_w = (full_rect.width() - 16.0).max(40.0);
                // Rows are the kit's file row, so they follow the Files page's
                // density, gap, and selection choices.
                let row_h = file_style.density.single_height();

                for (g_idx, (kicker, pages)) in LabPage::GROUPS.iter().enumerate() {
                    if g_idx > 0 {
                        y += 14.0;
                    }
                    let (ks, km) = prepare_custom(
                        ui.ctx(),
                        kicker,
                        10.5,
                        14.0,
                        Weight::Strong,
                        cs.neutral.text_low().gamma_multiply(0.78),
                        row_w - 16.0,
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(ui.painter(), ks, km, row_x + 10.0, y + 10.0);
                    y += 18.0;

                    for &page in *pages {
                        let rr = Rect::from_min_size(pos2(row_x, y), vec2(row_w, row_h));
                        let state = if self.page == page {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        };
                        let mut row =
                            FileRow::new(cs, btn_style, file_style, FileIcon::Folder, page.label())
                                .glyph(page.icon())
                                .ground(ground)
                                .state(state)
                                .id(ui.make_persistent_id(("lab_sb_nav_row", page, is_drawer)));
                        if let Some((_, digit)) = page.shortcut() {
                            row = row.trailing_meta(digit);
                        }
                        if row.paint_at(ui, rr, rr).resp.clicked() {
                            self.page = page;
                            if is_drawer {
                                self.sidebar_peeking = false;
                                if sb_style.motion == SidebarMotion::OverlayDrawer {
                                    self.sidebar_open = false;
                                }
                            }
                        }
                        y += row_h + file_style.row_gap.pts();
                    }
                }

                // Footer (40pt pinned to bottom)
                if footer_rect.top() > y + 8.0 {
                    ui.painter().hline(
                        footer_rect.left()..=footer_rect.right(),
                        footer_rect.top(),
                        Stroke::new(1.0, cs.neutral.border_subtle()),
                    );
                    let f_cy = footer_rect.center().y;

                    // The sidebar ground in use; opens the page that chooses it.
                    let ground_link = Button::ghost(cs, sb_style.ground.label())
                        .style(btn_style)
                        .ground(ground)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id(("lab_sb_footer_ground", is_drawer)));
                    let size = ground_link.measure_size(ui);
                    let link_rect = Rect::from_min_size(
                        pos2(footer_rect.left() + 6.0, (f_cy - size.y * 0.5).round()),
                        size,
                    );
                    if activated(&place(ui, link_rect, ground_link)) {
                        self.page = LabPage::Sidebar;
                    }

                    // Quick flip between the two polarities; the top bar's
                    // appearance control also offers System.
                    let (mode_txt, flipped) = match cs.mode {
                        Mode::Dark => ("Dark", Mode::Light),
                        Mode::Light => ("Light", Mode::Dark),
                    };
                    let flip = Button::secondary(cs, mode_txt)
                        .style(btn_style)
                        .ground(ground)
                        .size(ButtonSize::Compact)
                        .id(ui.make_persistent_id(("lab_sb_footer_mode", is_drawer)));
                    let size = flip.measure_size(ui);
                    let flip_rect = Rect::from_min_size(
                        pos2(footer_rect.right() - 10.0 - size.x, (f_cy - size.y * 0.5).round()),
                        size,
                    );
                    if activated(&place(ui, flip_rect, flip)) {
                        self.apply_setting(LabSetting::Appearance(Some(flipped)));
                        ui.ctx().request_repaint();
                    }
                }
            },
        );

        if framed {
            ui.painter().with_clip_rect(clip).rect_stroke(
                full_rect,
                card_r,
                Stroke::new(1.0, cs.neutral.border_subtle()),
                StrokeKind::Inside,
            );
        }
    }

    fn paint_lab_icon_rail(
        &mut self, ui: &mut Ui, cs: &ColorSystem, sb_style: SidebarStyle, rect: Rect, card_r: f32,
        framed: bool,
    ) {
        let btn_style = self.styles.resolve(cs.mode);
        let ground = sb_style.ground.surface_ground();
        let bg_fill = sb_style.ground.sidebar_fill(cs);

        if framed {
            let sh = Shadow {
                offset: [0, 1],
                blur: 6,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(
                    0,
                    0,
                    0,
                    if cs.mode == Mode::Light { 16 } else { 75 },
                ),
            };
            ui.painter().add(sh.as_shape(rect, card_r));
            ui.painter().rect_filled(rect, card_r, bg_fill);
        } else {
            ui.painter().rect_filled(rect, 0.0, bg_fill);
            ui.painter().vline(
                rect.right(),
                rect.top()..=rect.bottom(),
                Stroke::new(1.0, cs.neutral.border_subtle()),
            );
        }

        let header_h = 44.0;
        ui.painter().hline(
            rect.left()..=rect.right(),
            rect.top() + header_h,
            Stroke::new(1.0, cs.neutral.border_subtle()),
        );
        let exp_rect = Rect::from_center_size(
            pos2(rect.center().x, rect.top() + header_h * 0.5),
            vec2(28.0, 26.0),
        );
        let expand = Button::ghost(cs, "DL")
            .style(btn_style)
            .ground(ground)
            .size(ButtonSize::Compact)
            .id(ui.make_persistent_id("lab_rail_expand_btn"));
        let exp_rect = Rect::from_center_size(exp_rect.center(), expand.measure_size(ui));
        if activated(&place(ui, exp_rect, expand)) {
            self.sidebar_open = true;
            self.sidebar_peeking = false;
        }

        let mut y = rect.top() + header_h + 12.0;
        for (g_idx, (_, group)) in LabPage::GROUPS.iter().enumerate() {
            if g_idx > 0 {
                y += 4.0;
                ui.painter().hline(
                    (rect.center().x - 9.0)..=(rect.center().x + 9.0),
                    y,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                );
                y += 8.0;
            }
            for &page in *group {
                let btn = Button::icon_only(cs, Emphasis::Ghost, page.icon())
                    .style(btn_style)
                    .ground(ground)
                    .size(ButtonSize::Compact)
                    .selected(self.page == page)
                    .id(ui.make_persistent_id(("lab_rail_page_btn", page)));
                let br =
                    Rect::from_center_size(pos2(rect.center().x, y + 15.0), btn.measure_size(ui));
                if activated(&place(ui, br, btn)) {
                    self.page = page;
                }
                y += 33.0;
            }
        }

        if framed {
            ui.painter().rect_stroke(
                rect,
                card_r,
                Stroke::new(1.0, cs.neutral.border_subtle()),
                StrokeKind::Inside,
            );
        }
    }
}
