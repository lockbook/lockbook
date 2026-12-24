//! System Settings–style modal: rail + form pages.
//!
//! ## Spacing (all F2-visible [`Spacer`]s)
//!
//! ```text
//! plate
//! ├─ header band = Sm · row(control) · Sm     (L/R Sm on the row)
//! └─ body
//!    ├─ rail: Sm top · [Sm | nav | Sm]     (secondary, continuous with header)
//!    └─ content: canvas + L hairline (top + left) — same idea as shell
//!         tab strip vs workspace (separator only under the strip)
//!         Lg · [Lg | heading · Md · page | Lg] · Lg
//!           page: section_label · Xs · form_group · …
//!           form_group: Sm · row · (Xs · row)* · Sm
//!           form_row: Md | label · trailing | Sm   (height = control)
//!           form_row detail: label · Xs · detail
//!           sections: Lg between groups
//! ```

use lb_ui::primitives::button::Props as BtnProps;
use lb_ui::tokens::{Contrast, Hue, SurfaceGround, Weight};

use crate::components::ds::{
    DesktopDs,
    kit::chrome::SelectionChrome,
    kit::scroll::{Edge, Extent, ScrollView},
};
use crate::components::foundation::text_paint::{paint_on_baseline, prepare_custom};
use crate::components::foundation::ui_host::{
    activated, keyboard_focus_visible, show_button,
};
use crate::components::{
    Button, FixedPadContent, NavItem, STROKE_HAIRLINE, Space, Spacer, Theme, ThemeFamily,
    TypeRole, control_height, form_group, form_picker, form_row, form_segmented,
    form_segmented_detail, form_toggle, form_toggle_detail, form_value, icon_button, phosphor,
    section_label, sheet_dim, theme_family, ui_width, with_h_pad,
};
use egui::{
    Align, Area, CornerRadius, Id, Layout, Order, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    UiBuilder, vec2,
};

use workspace_rs::theme::palette_v2::Palette;

use super::ShellApp;
use super::action::Action as A;
use super::action::{Action, Modal, SettingsCat};

pub use crate::components::domain::settings_plate::{
    plate_origin_for_screen, plate_size_for_screen,
};

const RAIL_W: f32 = 188.0;

/// Geometry after a settings layout pass (tests + diagnostics).
#[derive(Clone, Debug)]
pub struct SettingsLayoutReadout {
    /// Full viewport used for the pass (asserted in layout tests).
    #[allow(dead_code)]
    pub screen: Rect,
    pub plate: Rect,
    pub header: Rect,
    pub body: Rect,
    pub rail: Rect,
    pub content: Rect,
    pub page_heading: Option<Rect>,
    pub first_nav: Option<Rect>,
}

impl Default for SettingsLayoutReadout {
    fn default() -> Self {
        Self {
            screen: Rect::NOTHING,
            plate: Rect::NOTHING,
            header: Rect::NOTHING,
            body: Rect::NOTHING,
            rail: Rect::NOTHING,
            content: Rect::NOTHING,
            page_heading: None,
            first_nav: None,
        }
    }
}

fn layout_readout_id() -> Id {
    Id::unique("shell_settings_layout_readout")
}

/// Last frame’s settings geometry (headless tests read this after `show`).
#[cfg(test)]
pub fn take_layout_readout(ctx: &egui::Context) -> Option<SettingsLayoutReadout> {
    ctx.data_mut(|d| d.remove_temp::<SettingsLayoutReadout>(layout_readout_id()))
}

/// Header content row (title + close) — same ladder as controls.
fn header_row_h() -> f32 {
    control_height().max(TypeRole::Heading.line_height())
}

/// Title bar: `Spacer Sm` · row · `Spacer Sm` (all F2-visible; not Align-center air).
fn header_band_h() -> f32 {
    Space::Sm.pts() * 2.0 + header_row_h()
}

/// A theme preview lives only while the theme picker is on screen.
pub fn end_hidden_theme_preview(app: &ShellApp, ctx: &egui::Context, queue: &mut Vec<Action>) {
    let app_page = matches!(app.modal, Some(Modal::Settings { cat: SettingsCat::App }));
    if !app_page && theme_family(ctx) != app.settings.theme_family {
        queue.push(A::PreviewThemeFamily(None));
    }
}

pub fn show(app: &mut ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>) {
    let cat = match &app.modal {
        Some(Modal::Settings { cat }) => *cat,
        _ => return,
    };

    let layer = egui::LayerId::new(Order::Foreground, Id::unique("shell_settings"));
    if sheet_dim(ctx, Id::unique("shell_settings_dim"), layer) {
        queue.push(A::CloseModal);
    }

    let screen = ctx.content_rect();
    let (settings_w, settings_h) = plate_size_for_screen(screen);
    let plate_origin = plate_origin_for_screen(screen, settings_w, settings_h);

    let mut readout = SettingsLayoutReadout {
        screen,
        plate: Rect::NOTHING,
        header: Rect::NOTHING,
        body: Rect::NOTHING,
        rail: Rect::NOTHING,
        content: Rect::NOTHING,
        page_heading: None,
        first_nav: None,
    };

    let ds = DesktopDs::resolve(ctx);
    let el = ds.el();
    let plate_radius = el.corner.surface_radius();
    let plate_corners = CornerRadius::same(plate_radius.round() as u8);
    let rail_fill = ds.sidebar_fill();
    let canvas_fill = ds.cs.neutral.canvas;

    Area::new(Id::unique("shell_settings"))
        .order(Order::Foreground)
        // Pivot = top-left; we already did the center/clamp math.
        .fixed_pos(plate_origin)
        .fade_in(false)
        .show(ctx, |ui| {
            let (plate_rect, _) =
                ui.allocate_exact_size(vec2(settings_w, settings_h), Sense::hover());
            readout.plate = plate_rect;

            ui.painter()
                .add(el.surface.overlay_shadow_shape(plate_rect, plate_radius, &ds.cs));
            ui.painter()
                .rect_filled(plate_rect, plate_corners, rail_fill);

            let header_h = header_band_h().min(settings_h * 0.45).max(1.0);
            let header_rect = Rect::from_min_size(plate_rect.min, vec2(settings_w, header_h));
            let body_rect = Rect::from_min_max(
                Pos2::new(plate_rect.left(), header_rect.bottom()),
                plate_rect.max,
            );
            readout.header = header_rect;
            readout.body = body_rect;

            // ── Header ─────────────────────────────────────────────────────
            // Stack (F2): Sm · [Sm | title … close | Sm] · Sm — absolute place.
            ui.scope_builder(UiBuilder::new().max_rect(header_rect), |ui| {
                ui.set_clip_rect(header_rect.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let pad = Space::Sm;
                let p = pad.pts();
                let row_h = header_row_h();
                let origin = header_rect.min;
                // Top / bottom pad bands
                Spacer::paint_at(ui, pad, Rect::from_min_size(origin, vec2(settings_w, p)));
                Spacer::paint_at(
                    ui,
                    pad,
                    Rect::from_min_size(
                        Pos2::new(origin.x, origin.y + p + row_h),
                        vec2(settings_w, p),
                    ),
                );
                let row_top = origin.y + p;
                Spacer::paint_at(
                    ui,
                    pad,
                    Rect::from_min_size(Pos2::new(origin.x, row_top), vec2(p, row_h)),
                );
                Spacer::paint_at(
                    ui,
                    pad,
                    Rect::from_min_size(
                        Pos2::new(origin.x + settings_w - p, row_top),
                        vec2(p, row_h),
                    ),
                );
                let mid = Rect::from_min_size(
                    Pos2::new(origin.x + p, row_top),
                    vec2((settings_w - p * 2.0).max(1.0), row_h),
                );
                // Title left, close right — no horizontal Center residual.
                let t_sh = prepare_custom(
                    ui.ctx(),
                    "Settings",
                    14.0,
                    18.0,
                    Weight::Strong,
                    (mid.width() - 40.0).max(40.0),
                    1,
                    false,
                );
                paint_on_baseline(
                    ui.painter(),
                    &t_sh,
                    mid.left() + 4.0,
                    mid.center().y + t_sh.metrics.ascender_h * 0.5,
                    ds.cs.neutral.text_secondary,
                );
                let close_sz = control_height();
                let close_r = Rect::from_min_size(
                    Pos2::new(mid.right() - close_sz, mid.center().y - close_sz / 2.0),
                    vec2(close_sz, close_sz),
                );
                let _ = crate::components::place_at(
                    ui,
                    close_r,
                    Layout::top_down(Align::Center),
                    |ui| {
                        if icon_button(ui, t, phosphor::X, false, rail_fill).clicked() {
                            queue.push(A::CloseModal);
                        }
                    },
                );
            });

            // ── Body: rail + content (exact rects) ─────────────────────────
            let body_h = body_rect.height().max(1.0);
            let body_w = body_rect.width().max(1.0);
            let r = plate_radius.round() as u8;
            let rail_radius = CornerRadius { nw: 0, ne: 0, sw: r, se: 0 };
            let content_radius = CornerRadius { nw: 0, ne: 0, sw: 0, se: r };

            let rail_w = RAIL_W.min(body_w * 0.45).max(1.0);
            let content_w = (body_w - rail_w).max(1.0);
            let rail_rect = Rect::from_min_size(body_rect.min, vec2(rail_w, body_h));
            let content_rect =
                Rect::from_min_size(body_rect.min + vec2(rail_w, 0.0), vec2(content_w, body_h));
            readout.rail = rail_rect;
            readout.content = content_rect;

            ui.painter().rect_filled(rail_rect, rail_radius, rail_fill);
            ui.painter()
                .rect_filled(content_rect, content_radius, canvas_fill);

            // ── Rail: Spacer Sm · with_h_pad(Sm) content-driven nav stack
            ui.scope_builder(UiBuilder::new().max_rect(rail_rect), |ui| {
                ui.set_clip_rect(rail_rect.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let pad = Space::Sm;
                ui.add(Spacer::new(pad));
                let nav_h = SettingsCat::ALL.len() as f32 * control_height();
                let mut nav = FixedPadContent::new(nav_h, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    for c in SettingsCat::ALL {
                        let resp = NavItem::new(t, c.title(), c.icon())
                            .selected(c == cat)
                            .show(ui);
                        if readout.first_nav.is_none() {
                            readout.first_nav = Some(resp.rect);
                        }
                        if resp.clicked() {
                            queue.push(A::SetSettingsCat(c));
                        }
                    }
                });
                with_h_pad(ui, pad, &mut nav);
            });

            // Scroll content is clipped *inside* the L-hairlines so glyphs don’t
            // paint over the stroke.
            let hair = STROKE_HAIRLINE;
            let scroll_slot = Rect::from_min_max(
                Pos2::new(content_rect.left() + hair, content_rect.top() + hair),
                content_rect.max,
            );

            ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| {
                ui.set_clip_rect(scroll_slot.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let scroll_h = scroll_slot.height().max(1.0);
                ScrollView::vertical(&ds.cs, el, Id::unique(("settings_body_scroll", cat.title())))
                    .extent(Extent::Fixed(scroll_h))
                    .cross(content_w)
                    .ground(canvas_fill)
                    .edges(Edge::ChromeRuled, Edge::Open)
                    .show(ui, |ui, _| {
                        ui.set_width(content_w);
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                        crate::components::with_pad_fit(ui, Space::Lg, |ui| {
                            let h_w = ui_width(ui).max(40.0);
                            let h_sh = prepare_custom(
                                ui.ctx(),
                                cat.title(),
                                18.0,
                                24.0,
                                Weight::Strong,
                                h_w,
                                1,
                                false,
                            );
                            let (h_rect, _) =
                                ui.allocate_exact_size(vec2(h_w, 24.0), Sense::hover());
                            paint_on_baseline(
                                ui.painter(),
                                &h_sh,
                                h_rect.left(),
                                h_rect.center().y + h_sh.metrics.ascender_h * 0.5,
                                ds.cs.neutral.text_primary,
                            );
                            readout.page_heading = Some(h_rect);
                            ui.add(Spacer::new(Space::Md));
                            match cat {
                                SettingsCat::Account => {
                                    super::settings_account::page_account(app, ui, t, queue)
                                }
                                SettingsCat::Storage => {
                                    super::settings_storage::page_storage(app, ui, t, queue)
                                }
                                SettingsCat::App => page_app(app, ui, t, queue),
                                SettingsCat::Editor => page_editor(app, ui, t, queue),
                                SettingsCat::Shortcuts => page_shortcuts(app, ui, t, queue),
                                SettingsCat::Debug => page_debug(app, ui, t, queue),
                            }
                        });
                    });
            });

            // Hairlines + outer DS overlay border last so scroll content cannot cover them.
            let edge = Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle);
            let top_y = content_rect.top() + STROKE_HAIRLINE * 0.5;
            let left_x = content_rect.left() + STROKE_HAIRLINE * 0.5;
            ui.painter().hline(content_rect.x_range(), top_y, edge);
            ui.painter().vline(left_x, content_rect.y_range(), edge);
            let outer_stroke = el.overlay_stroke(&ds.cs);
            if outer_stroke != Stroke::NONE {
                ui.painter().rect_stroke(
                    plate_rect,
                    plate_corners,
                    outer_stroke,
                    StrokeKind::Inside,
                );
            }
        });

    ctx.data_mut(|d| d.insert_temp(layout_readout_id(), readout));
}

/// Theme and window prefs.
fn page_app(app: &mut ShellApp, ui: &mut Ui, t: &Theme, queue: &mut Vec<Action>) {
    section_label(ui, t, "Appearance");
    form_group(ui, t, |ui| {
        let mut mode = match app.settings.theme_mode {
            crate::components::ModePreference::System => 0,
            crate::components::ModePreference::Light => 1,
            crate::components::ModePreference::Dark => 2,
        };
        if form_segmented(ui, t, "Mode", &["System", "Light", "Dark"], &mut mode).changed() {
            let pref = match mode {
                1 => crate::components::ModePreference::Light,
                2 => crate::components::ModePreference::Dark,
                _ => crate::components::ModePreference::System,
            };
            queue.push(A::SetThemeMode(pref));
        }
        let mut contrast_idx = match app.settings.contrast {
            Contrast::Standard => 0,
            Contrast::High => 1,
        };
        if form_segmented(ui, t, "Contrast", &["Standard", "High"], &mut contrast_idx).changed() {
            let next = if contrast_idx == 1 {
                Contrast::High
            } else {
                Contrast::Standard
            };
            queue.push(A::SetThemeContrast(next));
        }
        let names: Vec<&str> = ThemeFamily::ALL.iter().map(|f| f.label()).collect();
        let saved = app.settings.theme_family;
        let mut fam = ThemeFamily::ALL
            .iter()
            .position(|&f| f == saved)
            .unwrap_or(0);
        let picked = form_picker(ui, t, "Theme", &names, &mut fam);
        if picked.response.changed() {
            queue.push(A::SetThemeFamily(ThemeFamily::ALL[fam]));
        } else {
            let want = picked.inner.map_or(saved, |i| ThemeFamily::ALL[i]);
            if want != theme_family(ui.ctx()) {
                queue.push(A::PreviewThemeFamily((want != saved).then_some(want)));
            }
        }
        const ACCENTS: [Palette; 7] = [
            Palette::Black,
            Palette::Red,
            Palette::Yellow,
            Palette::Green,
            Palette::Cyan,
            Palette::Blue,
            Palette::Magenta,
        ];
        let ds = DesktopDs::resolve(ui.ctx());
        let sw_list: [egui::Color32; 7] = ACCENTS.map(|p| {
            let sc = match p {
                Palette::Black | Palette::White => ds.cs.ink_accent,
                other => ds.cs.hue(Hue::from_palette(other)),
            };
            sc.solid
        });
        let cur_palette = match t.accent_hue {
            Palette::White => Palette::Black,
            other => other,
        };
        let using_system = app.settings.use_system_accent;
        let has_system_accent = crate::components::system_accent_colors(ui.ctx()).is_some();
        let mut hue = if using_system && has_system_accent {
            usize::MAX
        } else {
            ACCENTS.iter().position(|&p| p == cur_palette).unwrap_or(5)
        };
        form_row(ui, t, "Accent", |ui| {
            if accent_swatch_group(
                ui,
                &ds,
                ui.make_persistent_id("settings_accent_swatches"),
                &sw_list,
                &mut hue,
            ) && hue < ACCENTS.len()
            {
                queue.push(A::SetThemeAccent(ACCENTS[hue]));
            }
            if has_system_accent {
                ui.add_space(Space::Sm.pts());
                let props = BtnProps::secondary("System").compact().selected(using_system);
                let resp = show_button(
                    ui,
                    ui.make_persistent_id("settings_accent_system"),
                    &props,
                    &ds.cs,
                );
                if activated(&resp) && !using_system {
                    queue.push(A::SetUseSystemAccent(true));
                }
            }
        });
        if let Some(family) = text_font_picker(ui, t, &app.settings.text_font) {
            queue.push(A::SetTextFont(family));
        }
        if let Some(family) = code_font_picker(ui, t, &app.settings.code_font) {
            queue.push(A::SetCodeFont(family));
        }
    });

    ui.add(Spacer::new(Space::Lg));
    section_label(ui, t, "Tabs");
    form_group(ui, t, |ui| {
        let mut open_in_new_tab = app
            .session
            .ready()
            .map(|r| r.workspace.cfg.get_open_in_new_tab())
            .unwrap_or(true);
        if form_toggle_detail(
            ui,
            t,
            "Open files in new tabs",
            "When off, files open in the current tab by default.",
            &mut open_in_new_tab,
        )
        .changed()
        {
            queue.push(A::SetPrefOpenInNewTab(open_in_new_tab));
        }
        let mut prefer_in_app = app.settings.prefer_in_app_local_files;
        let local_files_detail = if cfg!(target_os = "macos") {
            "When off, local file links in threads reveal the file in Finder."
        } else if cfg!(target_os = "windows") {
            "When off, local file links in threads show the file in Explorer."
        } else {
            "When off, local file links in threads show the file in Files."
        };
        if form_toggle_detail(
            ui,
            t,
            "Open local files in Lockbook tabs",
            local_files_detail,
            &mut prefer_in_app,
        )
        .changed()
        {
            queue.push(A::SetPrefPreferInAppLocalFiles(prefer_in_app));
        }
    });

    ui.add(Spacer::new(Space::Lg));
    section_label(ui, t, "Threads");
    form_group(ui, t, |ui| {
        let mut send_idx = usize::from(app.settings.composer_send_with_cmd_enter);
        #[cfg(target_os = "macos")]
        let options = ["Return", "⌘ Return"];
        #[cfg(not(target_os = "macos"))]
        let options = ["Enter", "Ctrl+Enter"];
        #[cfg(target_os = "macos")]
        let detail = if send_idx == 0 {
            "Press Return to send. Shift+Return behaves like Return in the editor."
        } else {
            "Press ⌘ Return to send. Plain Return behaves like Return in the editor."
        };
        #[cfg(not(target_os = "macos"))]
        let detail = if send_idx == 0 {
            "Press Enter to send. Shift+Enter behaves like Enter in the editor."
        } else {
            "Press Ctrl+Enter to send. Plain Enter behaves like Enter in the editor."
        };
        if form_segmented_detail(ui, t, "Send shortcut", detail, &options, &mut send_idx).changed()
        {
            queue.push(A::SetPrefComposerSendWithCmdEnter(send_idx == 1));
        }
    });

    ui.add(Spacer::new(Space::Lg));
    section_label(ui, t, "Window");
    form_group(ui, t, |ui| {
        let mut collapsed_idx = match app.settings.collapsed_sidebar {
            crate::settings::CollapsedSidebarStyle::IconRail => 0,
            crate::settings::CollapsedSidebarStyle::Hidden => 1,
        };
        if form_segmented(ui, t, "Collapsed sidebar", &["Icon rail", "Hidden"], &mut collapsed_idx)
            .changed()
        {
            let style = if collapsed_idx == 0 {
                crate::settings::CollapsedSidebarStyle::IconRail
            } else {
                crate::settings::CollapsedSidebarStyle::Hidden
            };
            queue.push(A::SetPrefCollapsedSidebar(style));
        }
        let mut usage = app.settings.sidebar_usage;
        if form_toggle(ui, t, "Show usage in sidebar", &mut usage).changed() {
            queue.push(A::SetPrefSidebarUsage(usage));
        }
        #[cfg(target_os = "linux")]
        {
            let mut wayland = app.settings.allow_wayland;
            if form_toggle_detail(
                ui,
                t,
                "Allow Wayland",
                "Enables fractional scaling; disables drag-and-drop. Restart required.",
                &mut wayland,
            )
            .changed()
            {
                queue.push(A::SetPrefAllowWayland(wayland));
            }
        }
    });
}

/// Every family `system::families` lists, monospaced ones only for `mono`,
/// plus `extras` it hides, alphabetical by shown name: `(shown, family)`.
/// `None` until the background scan finishes.
fn font_list(
    mono: bool, extras: &[&'static str],
) -> Option<&'static [(&'static str, &'static str)]> {
    use std::sync::OnceLock;
    use workspace_rs::font::system;
    static TEXT: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    static CODE: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    let installed = system::families()?;
    let list = if mono { &CODE } else { &TEXT };
    Some(list.get_or_init(|| {
        let mut list: Vec<_> = installed
            .iter()
            .filter(|(_, monospaced)| *monospaced || !mono)
            .map(|(name, _)| (*name, *name))
            .collect();
        // a hidden family shows once, as the installed one by its name where there is one
        for &family in extras {
            let shown = system::shown_name(family);
            if !list.iter().any(|(s, f)| *f == family || *s == shown) {
                list.push((shown, family));
            }
        }
        list.sort_by_cached_key(|(shown, _)| shown.to_lowercase());
        list
    }))
}

/// The font slots by the fonts that fill them, then on request every
/// installed family; returns the new choice, where `None` is the platform's.
fn accent_swatch_group(
    ui: &mut Ui, ds: &DesktopDs, id: Id, swatches: &[egui::Color32], selected: &mut usize,
) -> bool {
    const CELL: f32 = 24.0;
    let el = ds.el();
    let cs = &ds.cs;
    let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
    let mut changed = false;

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
        for n in 0..swatches.len() {
            let idx = if rtl { swatches.len() - 1 - n } else { n };
            let solid = swatches[idx];
            let (cell, _) = ui.allocate_exact_size(vec2(CELL, CELL), Sense::hover());
            let resp = ui.interact(cell, id.with(idx), Sense::click());
            let hovered = resp.hovered();
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() && *selected != idx {
                *selected = idx;
                changed = true;
            }
            let active = *selected == idx;
            let dur = if hovered {
                el.motion_attack.duration_secs()
            } else {
                el.motion_settle.duration_secs()
            };
            let hover_t = ui
                .ctx()
                .animate_bool_with_time(id.with(("swatch_hover", idx)), hovered, dur);
            let cell_r = el.corner.control_radius(CELL);

            if active {
                SelectionChrome::resolve_static(cs, el, SurfaceGround::Elevated, cs.accent())
                    .paint(ui.painter(), cell, cell_r);
            } else if hover_t > 0.01 {
                ui.painter()
                    .rect_filled(cell, cell_r, cs.neutral.fill_hover.gamma_multiply(hover_t));
            }

            let r = 6.5 + hover_t;
            ui.painter().circle_filled(cell.center(), r, solid);

            if resp.has_focus() && keyboard_focus_visible(ui.ctx()) {
                el.focus_ring.paint(ui.painter(), cell, cell_r, cs);
            }
        }
    });
    changed
}

fn text_font_picker(ui: &mut Ui, t: &Theme, chosen: &Option<String>) -> Option<Option<String>> {
    use workspace_rs::font::slot::Slot;
    let slots: Vec<&'static str> = Slot::shown().map(Slot::drawn_family).collect();
    let platform = workspace_rs::font::system::platform_sans().unwrap_or("Noto Sans");
    font_picker(ui, t, "Text font", false, &slots, platform, chosen)
}

/// The platform's monospace family, then on request every installed
/// monospaced one; returns the new choice, where `None` is the platform's.
fn code_font_picker(ui: &mut Ui, t: &Theme, chosen: &Option<String>) -> Option<Option<String>> {
    let platform = workspace_rs::font::system::platform_mono().unwrap_or("Noto Sans Mono");
    font_picker(ui, t, "Code font", true, &[platform], platform, chosen)
}

/// A font menu: the `top` families under a rule, the current choice where
/// it isn't one of them, and a row that swaps in every installed family
/// (monospaced only for `mono`). Each row names a family in its own font.
/// Returns the new choice, where `None` is `platform`.
fn font_picker(
    ui: &mut Ui, t: &Theme, label: &str, mono: bool, top: &[&'static str], platform: &'static str,
    chosen: &Option<String>,
) -> Option<Option<String>> {
    use crate::components::atoms::picker::OptionFont;
    use workspace_rs::font::system;
    const ALL: &str = "All fonts…";
    let current = chosen.as_deref().unwrap_or(platform);
    let all_key = egui::Id::unique(label).with("all");
    let all = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(all_key))
        .unwrap_or(false);
    // what each row picks; none for the row that opens the full list
    let mut rows: Vec<(&str, OptionFont, Option<&str>)> = vec![];
    let families: Vec<&str> = if all {
        let list = font_list(mono, top);
        if list.is_none() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        list.unwrap_or_default().iter().map(|(_, f)| *f).collect()
    } else {
        top.to_vec()
    };
    for family in families {
        rows.push((system::shown_name(family), OptionFont::Family(family), Some(family)));
    }
    // the choice shows while the list loads, and before it's asked for
    if !rows.iter().any(|(_, _, pick)| *pick == Some(current)) {
        rows.push((system::shown_name(current), chosen_font(current), Some(current)));
    }
    if !all {
        rows.push((ALL, OptionFont::Ui(TypeRole::Body.font_id()), None));
    }
    let names: Vec<&str> = rows.iter().map(|(name, ..)| *name).collect();
    let fonts: Vec<OptionFont> = rows.iter().map(|(_, font, _)| font.clone()).collect();
    let divider = (!all).then(|| top.len().checked_sub(1)).flatten();
    let mut at = rows
        .iter()
        .position(|(_, _, pick)| *pick == Some(current))
        .unwrap_or(0);
    let mut out = None;
    form_row(ui, t, label, |ui| {
        let resp =
            crate::components::atoms::picker::picker_fonts(ui, t, &names, &fonts, divider, &mut at)
                .response;
        let popup = egui::Popup::default_response_id(&resp);
        let pick = rows[at].2;
        if resp.changed() && pick.is_none() {
            ui.ctx().data_mut(|d| d.insert_temp(all_key, true));
            egui::Popup::open_id(ui.ctx(), popup);
        } else if resp.changed() {
            let family = pick.unwrap_or(platform);
            out = Some((family != platform).then(|| family.to_owned()));
        } else if all && !egui::Popup::is_id_open(ui.ctx(), popup) {
            ui.ctx().data_mut(|d| d.remove_temp::<bool>(all_key));
        }
    });
    out
}

/// What the row for the chosen `family` draws in: the family itself, read
/// when it was chosen; the interface font while it's read, or where it
/// isn't installed.
fn chosen_font(family: &str) -> crate::components::atoms::picker::OptionFont {
    use crate::components::atoms::picker::OptionFont;
    use workspace_rs::font::loader::{self, Kind, Load};
    match loader::get(family, Kind::Text) {
        Load::Ready(read) => OptionFont::Family(read.name),
        Load::Loading | Load::Missing => OptionFont::Ui(TypeRole::Body.font_id()),
    }
}

/// Note-adjacent prefs — workspace.cfg only.
fn page_editor(app: &mut ShellApp, ui: &mut Ui, t: &Theme, queue: &mut Vec<Action>) {
    section_label(ui, t, "Links");
    form_group(ui, t, |ui| {
        let mut previews = app
            .session
            .ready()
            .map(|r| r.workspace.cfg.get_contact_linked_sites())
            .unwrap_or(false);
        if form_toggle_detail(
            ui,
            t,
            "Load web images and link previews",
            "Contacting a site reveals your IP and that you opened the note. While off, click an image to load it.",
            &mut previews,
        )
        .changed()
        {
            queue.push(A::SetPrefLinkPreviews(previews));
        }
    });
    section_label(ui, t, "Writing");
    form_group(ui, t, |ui| {
        let mut spell_check = app
            .session
            .ready()
            .map(|r| r.workspace.cfg.get_spell_check())
            .unwrap_or(true);
        if form_toggle_detail(
            ui,
            t,
            "Check spelling",
            "Misspelled words get a red dotted underline.",
            &mut spell_check,
        )
        .changed()
        {
            queue.push(A::SetPrefSpellCheck(spell_check));
        }
        let width = app
            .session
            .ready()
            .map(|r| r.workspace.cfg.get_column_width())
            .unwrap_or(COLUMN_WIDTHS[1]);
        let mut pick = COLUMN_WIDTHS.iter().position(|w| *w == width).unwrap_or(0);
        if form_segmented(ui, t, "Text width", &["Narrow", "Medium", "Wide"], &mut pick).changed() {
            queue.push(A::SetPrefColumnWidth(COLUMN_WIDTHS[pick]));
        }
    });
}

/// The text column's widest points: Narrow, Medium, Wide.
const COLUMN_WIDTHS: [f32; 3] = [600.0, 900.0, 1200.0];

fn page_debug(app: &ShellApp, ui: &mut Ui, t: &Theme, queue: &mut Vec<Action>) {
    // Integrity + panics load off-thread; Copy works without revealing the dump.
    let cache = app
        .debug_info
        .lock()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_default();
    if matches!(cache, super::DebugInfoCache::Idle) {
        queue.push(A::EnsureDebugInfo);
    }
    // Silent load: no "Generating…" row — it appeared for one frame then vanished
    // when the worker finished, which read as a layout flicker on first open.
    // Copy stays disabled until Ready; Refresh keeps that disabled while Loading.
    let (dump, can_copy) = match &cache {
        super::DebugInfoCache::Idle | super::DebugInfoCache::Loading => (None, false),
        super::DebugInfoCache::Ready(s) => (Some(s.as_str()), !s.is_empty()),
    };

    // Snapshot first — short, always useful; dump is long (panics) and last.
    section_label(ui, t, "Build");
    form_group(ui, t, |ui| {
        form_value(ui, t, "Version", env!("CARGO_PKG_VERSION"));
        form_value(
            ui,
            t,
            "Platform",
            &format!(
                "{}.{}.{}",
                std::env::consts::ARCH,
                std::env::consts::FAMILY,
                std::env::consts::OS
            ),
        );
    });

    let snap = debug_snapshot(app);
    ui.add(Spacer::new(Space::Lg));
    section_label(ui, t, "Account snapshot");
    form_group(ui, t, |ui| {
        form_value(ui, t, "Username", &snap.username);
        form_value(ui, t, "Server", &snap.server);
        form_value(ui, t, "Data folder", &snap.data_dir);
    });

    ui.add(Spacer::new(Space::Lg));
    section_label(ui, t, "Support");
    form_group(ui, t, |ui| {
        // RTL trailing: first = rightmost → Copy (primary) · Refresh · Reveal.
        form_row(ui, t, "Debug info", |ui| {
            if Button::primary(t, "Copy")
                .enabled(can_copy)
                .copy_feedback(egui::Id::unique("shell_copy_debug"))
                .show(ui)
                .clicked()
            {
                queue.push(A::CopyDebugInfo);
            }
            ui.add(Spacer::new(Space::Sm).fill_cross(control_height()));
            if Button::quiet(t, "Refresh").show(ui).clicked() {
                queue.push(A::RefreshDebugInfo);
            }
            ui.add(Spacer::new(Space::Sm).fill_cross(control_height()));
            if app.debug_info_revealed {
                if Button::quiet(t, "Hide").show(ui).clicked() {
                    queue.push(A::HideDebugInfo);
                }
            } else if Button::quiet(t, "Reveal").show(ui).clicked() {
                queue.push(A::RevealDebugInfo);
            }
        });
    });

    if app.debug_info_revealed {
        if let Some(dump) = dump {
            ui.add(Spacer::new(Space::Sm));
            let ds = DesktopDs::resolve(ui.ctx());
            let el = ds.el();
            let radius = el.corner.surface_radius();
            let corners = CornerRadius::same(radius.round() as u8);
            let fill = ds.cs.neutral.subtle;
            let bg_idx = ui.painter().add(Shape::Noop);
            let resp = egui::Frame::new()
                .fill(egui::Color32::TRANSPARENT)
                .inner_margin(egui::Margin::ZERO)
                .show(ui, |ui| {
                    ui.set_width(ui_width(ui).max(1.0));
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                    crate::components::with_pad_fit(ui, Space::Sm, |ui| {
                        let mid_w = crate::components::ui_width(ui).max(1.0);
                        ScrollView::horizontal(&ds.cs, el, Id::unique("settings_debug_dump"))
                            .extent(Extent::Fixed(mid_w))
                            .ground(fill)
                            .edges(Edge::Open, Edge::Open)
                            .tail(false)
                            .show(ui, |ui, _| {
                                super::text_helpers::show_lb_text_width(
                                    ui,
                                    lb_ui::tokens::TextRole::Mono,
                                    None,
                                    dump,
                                    ds.cs.neutral.text_primary,
                                    f32::MAX,
                                    super::text_helpers::WRAP_LINES,
                                );
                            });
                    });
                })
                .response;
            let r = resp.rect;
            ui.painter().set(
                bg_idx,
                Shape::Vec(vec![
                    Shape::rect_filled(r, corners, fill),
                    Shape::rect_stroke(
                        r,
                        corners,
                        Stroke::new(1.0, ds.cs.neutral.border_subtle),
                        StrokeKind::Inside,
                    ),
                ]),
            );
        }
    }
}

fn shortcuts_capture_key() -> Id {
    Id::unique("settings_shortcuts_capturing")
}

fn shortcuts_filter_key() -> Id {
    Id::unique("settings_shortcuts_filter")
}

/// True while Settings → Shortcuts is capturing a new key chord (Esc cancels capture, not modal).
pub(crate) fn shortcuts_capturing(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<Option<super::commands::CommandId>>(shortcuts_capture_key())
            .flatten()
            .is_some()
    })
}

/// Cancel an in-progress shortcut capture (e.g. when closing Settings).
pub(crate) fn clear_shortcuts_capture(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.insert_temp::<Option<super::commands::CommandId>>(shortcuts_capture_key(), None);
    });
}

/// Searchable, customizable keymap (`K1` — replaces static Help modal).
fn page_shortcuts(app: &mut ShellApp, ui: &mut Ui, t: &Theme, queue: &mut Vec<Action>) {
    use super::commands::{CommandId, KeyChord, Keymap};
    use crate::components::Field;

    let mut capturing = ui
        .ctx()
        .data(|d| {
            d.get_temp::<Option<CommandId>>(shortcuts_capture_key())
                .flatten()
        });
    let mut filter: String = ui
        .ctx()
        .data(|d| d.get_temp::<String>(shortcuts_filter_key()))
        .unwrap_or_default();

    // Capture incoming key event when a row is armed.
    if let Some(target_cmd) = capturing {
        let mut finished = false;
        let events: Vec<egui::Event> = ui.ctx().input(|i| i.events.clone());
        for ev in events {
            if let egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } = ev {
                if key == egui::Key::Escape {
                    capturing = None;
                    finished = true;
                    break;
                }
                if (key == egui::Key::Backspace || key == egui::Key::Delete)
                    && !modifiers.command
                    && !modifiers.shift
                    && !modifiers.alt
                {
                    queue.push(A::SetShortcut(target_cmd, None));
                    capturing = None;
                    finished = true;
                    break;
                }
                let chord = KeyChord::from_egui_key(key, modifiers);
                queue.push(A::SetShortcut(target_cmd, Some(chord)));
                capturing = None;
                finished = true;
                break;
            }
        }
        if finished {
            ui.ctx().input_mut(|i| {
                i.events
                    .retain(|e| !matches!(e, egui::Event::Key { pressed: true, .. }));
            });
        }
    }

    // Filter bar + Reset all (when customized).
    let has_overrides = !app.settings.keymap.is_empty();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(Space::Sm.pts(), 0.0);
        let reset_w = if has_overrides { 88.0 } else { 0.0 };
        let field_w = (ui_width(ui) - reset_w - if has_overrides { Space::Sm.pts() } else { 0.0 })
            .max(120.0);
        ui.allocate_ui_with_layout(
            vec2(field_w, control_height()),
            Layout::left_to_right(Align::Center),
            |ui| {
                let _ = Field::new(t, &mut filter)
                    .hint("Filter commands…")
                    .leading(phosphor::SEARCH)
                    .clearable(true)
                    .id(Id::unique("settings_shortcuts_filter_field"))
                    .show(ui);
            },
        );
        if has_overrides
            && Button::quiet(t, "Reset all")
                .height(control_height())
                .show(ui)
                .clicked()
        {
            capturing = None;
            queue.push(A::ResetAllShortcuts);
        }
    });

    ui.add(Spacer::new(Space::Sm));
    super::text_helpers::show_lb_text(
        ui,
        lb_ui::tokens::TextRole::Body,
        None,
        "Click any shortcut to rebind. Press Backspace to clear, or Esc to cancel.",
        t.neutral_fg_secondary(),
        super::text_helpers::WRAP_LINES,
    );
    ui.add(Spacer::new(Space::Md));

    let q = filter.trim().to_ascii_lowercase();
    let keymap = Keymap::with_overrides(&app.settings.keymap);
    let categories = ["Navigation & App", "Files", "Folder", "Thread", "View"];
    let mut any_shown = false;

    let is_beta = app.is_beta();
    for cat in categories {
        let rows: Vec<CommandId> = CommandId::ALL
            .iter()
            .copied()
            .filter(|cmd| cmd.category() == cat)
            .filter(|cmd| {
                is_beta || !matches!(cmd, CommandId::AppNewThread | CommandId::FolderNewThread)
            })
            .filter(|cmd| {
                if q.is_empty() {
                    return true;
                }
                let chord_match = keymap
                    .label(*cmd)
                    .is_some_and(|l| l.to_ascii_lowercase().contains(&q));
                cmd.title().to_ascii_lowercase().contains(&q)
                    || cmd.category().to_ascii_lowercase().contains(&q)
                    || chord_match
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        if any_shown {
            ui.add(Spacer::new(Space::Lg));
        }
        any_shown = true;
        section_label(ui, t, cat);
        form_group(ui, t, |ui| {
            for cmd in rows {
                let is_recording = capturing == Some(cmd);
                let is_custom = app.settings.keymap.contains_key(&cmd);
                let label = if is_recording {
                    "Press keys…".to_owned()
                } else {
                    keymap.label(cmd).unwrap_or_else(|| "Unbound".to_owned())
                };
                form_row(ui, t, cmd.title(), |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = vec2(Space::Xs.pts(), 0.0);
                        if is_custom
                            && !is_recording
                            && Button::quiet(t, "Reset")
                                .height(26.0)
                                .show(ui)
                                .clicked()
                        {
                            queue.push(A::ResetShortcut(cmd));
                        }
                        let btn = if is_recording {
                            Button::primary(t, &label).height(26.0).show(ui)
                        } else {
                            Button::secondary(t, &label).height(26.0).show(ui)
                        };
                        if btn.clicked() {
                            capturing = if is_recording { None } else { Some(cmd) };
                        }
                    });
                });
            }
        });
    }

    if !any_shown {
        super::text_helpers::show_lb_text(
            ui,
            lb_ui::tokens::TextRole::Body,
            None,
            "No matching commands.",
            t.neutral_fg_secondary(),
            super::text_helpers::WRAP_LINES,
        );
    }

    ui.ctx().data_mut(|d| {
        d.insert_temp(shortcuts_capture_key(), capturing);
        d.insert_temp(shortcuts_filter_key(), filter);
    });
}

struct DebugSnapshot {
    username: String,
    server: String,
    data_dir: String,
}

fn debug_snapshot(app: &ShellApp) -> DebugSnapshot {
    let Some(r) = app.session.ready() else {
        return DebugSnapshot {
            username: "—".into(), server: "—".into(), data_dir: "—".into()
        };
    };

    // Read cached in-memory account metadata rather than calling `core.get_account()`
    // (which hits the DB) every frame on the UI thread.
    let username = r.workspace.account.username.clone();
    let server = if r.workspace.account.api_url.is_empty() {
        "—".into()
    } else {
        r.workspace.account.api_url.clone()
    };
    let data_dir = r.workspace.core.get_config().writeable_path.clone();

    DebugSnapshot { username, server, data_dir }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{ThemeExt, install};
    use crate::shell::ShellApp;
    use egui::{Context, Pos2, RawInput, Vec2};

    fn layout_settings_at(screen_w: f32, screen_h: f32, cat: SettingsCat) -> SettingsLayoutReadout {
        let mut app = ShellApp { modal: Some(Modal::Settings { cat }), ..Default::default() };
        let ctx = Context::default();
        // as the host does: the font menus draw their names in the note fonts
        workspace_rs::register_font_system(&ctx);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(screen_w, screen_h))),
            ..Default::default()
        };
        // Fonts bind after the frame that calls set_fonts (Phosphor nav icons).
        ctx.run_pass(input.clone(), |ctx| {
            install(ctx);
        })
        .textures_delta
        .clear();
        ctx.run_pass(input, |ctx| {
            install(ctx);
            let t = ctx.get_lb_theme();
            let mut queue = Vec::new();
            show(&mut app, ctx, &t, &mut queue);
        })
        .textures_delta
        .clear();
        take_layout_readout(&ctx).expect("settings should publish layout readout")
    }

    fn assert_plate_sane(r: &SettingsLayoutReadout, screen_h: f32) {
        assert!(
            r.plate.width() > 1.0 && r.plate.height() > 1.0,
            "plate collapsed at screen_h={screen_h}: {:?}",
            r.plate
        );
        assert!(
            r.plate.height() <= r.screen.height() + 0.5,
            "plate taller than screen at h={screen_h}: plate={} screen={}",
            r.plate.height(),
            r.screen.height()
        );
        assert!(
            (r.plate.height() - (r.header.height() + r.body.height())).abs() < 1.0,
            "header+body must fill plate at screen_h={screen_h}: plate={} header={} body={}",
            r.plate.height(),
            r.header.height(),
            r.body.height()
        );
        assert!(
            (r.body.height() - r.content.height()).abs() < 0.5,
            "content canvas must match body height (no receding fill) at screen_h={screen_h}: body={} content={}",
            r.body.height(),
            r.content.height()
        );
        assert!(
            (r.content.bottom() - r.body.bottom()).abs() < 0.5,
            "content bottom must meet body bottom at screen_h={screen_h}: content.b={} body.b={}",
            r.content.bottom(),
            r.body.bottom()
        );
        assert!(
            (r.rail.height() - r.body.height()).abs() < 0.5,
            "rail must match body height at screen_h={screen_h}"
        );
        // Something interactive must still be laid out (not a blank plate).
        let heading = r
            .page_heading
            .expect("page heading should allocate at screen_h={screen_h}");
        assert!(
            heading.width() > 1.0 && heading.height() > 1.0,
            "page heading empty at screen_h={screen_h}: {heading:?}"
        );
        // Heading lives in the content column (may scroll, but origin is in plate).
        assert!(
            heading.min.x >= r.content.min.x - 1.0,
            "heading left of content plate at screen_h={screen_h}"
        );
        let nav = r
            .first_nav
            .expect("first nav item should allocate at screen_h={screen_h}");
        assert!(
            nav.width() > 1.0 && nav.height() > 1.0,
            "nav empty at screen_h={screen_h}: {nav:?}"
        );
    }

    #[test]
    fn plate_origin_centers_when_room() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1300.0, 900.0));
        let (w, h) = plate_size_for_screen(screen);
        let o = plate_origin_for_screen(screen, w, h);
        let plate = Rect::from_min_size(o, Vec2::new(w, h));
        // True vertical center when the plate fits below the top safe inset.
        assert!(
            (plate.center().y - screen.center().y).abs() < 0.5,
            "expected vertical center, plate.center.y={} screen.center.y={}",
            plate.center().y,
            screen.center().y
        );
        assert!((plate.center().x - screen.center().x).abs() < 0.5, "expected horizontal center");
        // On a tall screen the plate sits below y=0; never above the viewport.
        assert!(plate.top() >= screen.top() - 0.5, "top={}", plate.top());
    }

    #[test]
    fn plate_origin_clamps_top_when_center_would_hit_safe() {
        // Short window: centered plate would violate the top safe inset.
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 560.0));
        let (w, h) = plate_size_for_screen(screen);
        let o = plate_origin_for_screen(screen, w, h);
        let plate = Rect::from_min_size(o, Vec2::new(w, h));
        // Clamped origin is never above the screen top.
        assert!(plate.top() + 0.5 >= screen.top(), "top {} above screen", plate.top());
        // Prefer center when possible; when clamped, top is as close to center as allowed.
        let ideal_top = screen.center().y - h * 0.5;
        assert!(plate.top() + 0.5 >= ideal_top.min(screen.top()), "unexpected top={}", plate.top());
    }

    #[test]
    fn settings_plate_fills_at_default_height() {
        let r = layout_settings_at(1300.0, 800.0, SettingsCat::Account);
        assert_plate_sane(&r, 800.0);
        let (_, want_h) =
            plate_size_for_screen(Rect::from_min_size(Pos2::ZERO, Vec2::new(1300.0, 800.0)));
        assert!(
            (r.plate.height() - want_h).abs() < 1.0,
            "expected full preferred height {want_h}, got {}",
            r.plate.height()
        );
        // Live layout must match our math (not Area CENTER + half-offset).
        let want = plate_origin_for_screen(r.screen, r.plate.width(), r.plate.height());
        assert!(
            (r.plate.min.x - want.x).abs() < 1.0 && (r.plate.min.y - want.y).abs() < 1.0,
            "plate origin {:?} != expected {want:?}",
            r.plate.min
        );
    }

    /// Shrink the window from the bottom: content canvas must stay glued to the
    /// plate bottom (the “receding frame” bug).
    #[test]
    fn settings_content_tracks_body_as_height_shrinks() {
        // From comfortable down through “just past last rail tab” to cramped.
        let heights =
            [800.0, 600.0, 520.0, 480.0, 420.0, 360.0, 300.0, 260.0, 220.0, 180.0, 140.0, 100.0];
        for h in heights {
            let r = layout_settings_at(900.0, h, SettingsCat::Account);
            assert_plate_sane(&r, h);
            let (want_w, want_h) =
                plate_size_for_screen(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, h)));
            assert!(
                (r.plate.height() - want_h).abs() < 1.0,
                "plate height {} != expected {want_h} at screen_h={h}",
                r.plate.height()
            );
            assert!(
                (r.plate.width() - want_w).abs() < 1.0,
                "plate width {} != expected {want_w} at screen_h={h}",
                r.plate.width()
            );
            // Body must keep a usable share of the plate (not stolen by header pad).
            assert!(
                r.body.height() >= r.header.height() * 0.5 || r.plate.height() < 80.0,
                "body starved by header at screen_h={h}: header={} body={}",
                r.header.height(),
                r.body.height()
            );
        }
    }

    #[test]
    fn settings_layout_all_cats_at_cramped_height() {
        for cat in SettingsCat::ALL {
            let r = layout_settings_at(800.0, 280.0, cat);
            assert_plate_sane(&r, 280.0);
        }
    }

    #[test]
    fn settings_does_not_panic_at_tiny_screen() {
        for h in [80.0, 60.0, 40.0, 24.0] {
            let r = layout_settings_at(400.0, h, SettingsCat::App);
            assert!(r.plate.height() >= 1.0 && r.plate.width() >= 1.0, "collapsed plate at h={h}");
            // Geometry still partitions even when cramped.
            assert!(
                (r.plate.height() - (r.header.height() + r.body.height())).abs() < 1.5,
                "partition broken at h={h}"
            );
        }
    }

    #[test]
    fn settings_account_renders_chatgpt_signed_out_signing_in_and_signed_in_states() {
        let states = [
            (false, false, None, None),
            (true, false, None, None),
            (false, true, Some("travis@example.com".to_string()), Some("plus".to_string())),
        ];
        for (signing_in, signed_in, email, plan_type) in states {
            let mut app = ShellApp {
                modal: Some(Modal::Settings { cat: SettingsCat::Account }),
                ..Default::default()
            };
            app.chatgpt.loaded = true;
            app.chatgpt.signing_in = signing_in;
            app.chatgpt.status = lb_chat::chatgpt::Status {
                signed_in,
                email: email.clone(),
                label: email,
                plan_type,
                expires_at: None,
            };
            let ctx = Context::default();
            workspace_rs::register_font_system(&ctx);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
                ..Default::default()
            };
            ctx.run_pass(input.clone(), install).textures_delta.clear();
            ctx.run_pass(input, |ctx| {
                install(ctx);
                let t = ctx.get_lb_theme();
                let mut q = Vec::new();
                show(&mut app, ctx, &t, &mut q);
            })
            .textures_delta
            .clear();
            let r = take_layout_readout(&ctx).expect("settings readout recorded");
            assert_plate_sane(&r, 760.0);
        }
    }

    #[test]
    fn settings_app_renders_composer_send_shortcut_in_both_modes_and_apply_updates_setting() {
        for cmd_enter in [false, true] {
            let mut app = ShellApp {
                modal: Some(Modal::Settings { cat: SettingsCat::App }),
                ..Default::default()
            };
            app.settings.composer_send_with_cmd_enter = cmd_enter;
            let ctx = Context::default();
            workspace_rs::register_font_system(&ctx);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
                ..Default::default()
            };
            ctx.run_pass(input.clone(), install).textures_delta.clear();
            ctx.run_pass(input, |ctx| {
                install(ctx);
                let t = ctx.get_lb_theme();
                let mut q = Vec::new();
                show(&mut app, ctx, &t, &mut q);
            })
            .textures_delta
            .clear();
            let r = take_layout_readout(&ctx).expect("settings readout recorded");
            assert_plate_sane(&r, 760.0);
        }

        let mut h = crate::shell::test_harness::HeadlessShell::new();
        assert!(!h.app.settings.composer_send_with_cmd_enter);
        h.apply(A::SetPrefComposerSendWithCmdEnter(true));
        assert!(h.app.settings.composer_send_with_cmd_enter);
        h.apply(A::SetPrefComposerSendWithCmdEnter(false));
        assert!(!h.app.settings.composer_send_with_cmd_enter);
    }
}
