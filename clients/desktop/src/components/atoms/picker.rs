//! Single-value menu picker — color theme, landing page, etc.
//!
//! Trigger is a **canvas plate** quiet control ([`quiet_canvas_fills`] +
//! [`interact_fill`]). Menu is a canvas plate too. Keyboard: focus the
//! trigger, Space/Enter open, arrows move highlight, Enter commits, Esc closes.
//! The pointer moves the same highlight as the arrows.

use egui::{
    Color32, CornerRadius, InnerResponse, Key, Modifiers, Popup, PopupCloseBehavior, Stroke, Ui,
    pos2, vec2,
};

use crate::components::ds::{
    DesktopDs,
    kit::elements::paint_icon_centered,
};
use crate::components::foundation::chrome::{
    STROKE_HAIRLINE, control_height, phosphor, phosphor_ui_font_id,
};
use crate::components::foundation::color::Theme;
use crate::components::foundation::space::Space;
use crate::components::foundation::space::control as control_space;
use crate::components::foundation::typography::TypeRole;

/// Compact picker (form trailing slot or standalone).
///
/// Shows `options[*selected]` with a caret; click or Space/Enter opens a menu.
/// Marks the response `.changed()` when the selection updates. The inner
/// value is the highlighted option while the menu is open.
pub fn picker(
    ui: &mut Ui, t: &Theme, options: &[&str], selected: &mut usize,
) -> InnerResponse<Option<usize>> {
    let fonts = vec![OptionFont::Ui(TypeRole::Body.font_id()); options.len()];
    picker_fonts(ui, t, options, &fonts, None, selected)
}

/// Widest a closed picker grows, so a long option name ends in an ellipsis.
const MAX_W: f32 = Space::Xl.pts() * 6.0;

/// What a [`picker_fonts`] option draws in.
#[derive(Clone)]
pub enum OptionFont {
    Ui(egui::FontId),
    /// An installed family, loaded when its row first shows.
    Family(&'static str),
}

/// [`picker`] with each option drawn in its own font, and a rule under
/// option `divider_after`.
pub fn picker_fonts(
    ui: &mut Ui, t: &Theme, options: &[&str], fonts: &[OptionFont], divider_after: Option<usize>,
    selected: &mut usize,
) -> InnerResponse<Option<usize>> {
    let n = options.len().max(1);
    *selected = (*selected).min(n - 1);
    let label = options.get(*selected).copied().unwrap_or("—");

    let font = TypeRole::Body.font_id();
    let option_font = |i: usize| {
        fonts
            .get(i)
            .cloned()
            .unwrap_or(OptionFont::Ui(font.clone()))
    };
    let caret_g = ui.painter().layout_no_wrap(
        phosphor::CARET_DOWN.to_owned(),
        phosphor_ui_font_id(),
        Color32::PLACEHOLDER,
    );
    let gap = control_space::ICON_GAP.pts();
    let pad_x = control_space::PAD_X.pts();
    // a long name ends in an ellipsis inside the width the parent gives
    let max_w = crate::components::ui_width(ui).min(MAX_W);
    let label_max = (max_w - gap - caret_g.size().x - pad_x * 2.0).max(1.0);
    let ds = DesktopDs::resolve(ui.ctx());
    let label_g = OptionLabel::measure(ui, &ds.cs, label, &option_font(*selected), label_max);
    let h = control_height();
    let min_w = Space::Xl.pts() * 3.0;
    let w = (label_g.width() + gap + caret_g.size().x + pad_x * 2.0).max(min_w);

    let (rect, mut resp) = ui.allocate_exact_size(vec2(w, h), crate::components::sense_click());
    if resp.clicked() {
        resp.request_focus();
    }

    let popup_id = Popup::default_response_id(&resp);
    let mut open = Popup::is_id_open(ui.ctx(), popup_id);
    let highlight_key = popup_id.with("hl");

    // Keyboard on the focused trigger (when menu closed).
    if resp.has_focus() && !open {
        let open_key = ui.ctx().input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Enter)
                || i.consume_key(Modifiers::NONE, Key::Space)
                || i.consume_key(Modifiers::NONE, Key::ArrowDown)
        });
        if open_key {
            Popup::open_id(ui.ctx(), popup_id);
            open = true;
            ui.ctx()
                .data_mut(|d| d.insert_temp(highlight_key, *selected));
        }
    }

    // A list taller than the room below the trigger scrolls, and typing filters it.
    let row_h = control_height();
    let menu_pad = Space::Xxs.pts();
    let content = ui.ctx().content_rect();
    let below = content.bottom() - rect.bottom() - Space::Lg.pts() - menu_pad * 2.0;
    let above = rect.top() - content.top() - Space::Lg.pts() - menu_pad * 2.0;
    let long = n as f32 * row_h > below;
    // a long list opens toward the larger room
    let up = long && above > below;
    let room = if up { above } else { below };
    let query_key = popup_id.with("query");
    let query: String = ui
        .ctx()
        .data(|d| d.get_temp::<String>(query_key))
        .unwrap_or_default()
        .to_lowercase();
    let shown: Vec<usize> = (0..options.len())
        .filter(|&i| options[i].to_lowercase().contains(&query))
        .collect();

    // A menu opened this frame, or whose options just arrived, scrolls its
    // selection into view.
    let count_key = popup_id.with("n");
    let grew = open
        && ui
            .ctx()
            .data(|d| d.get_temp::<usize>(count_key))
            .is_some_and(|n| n != options.len());
    if grew {
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(highlight_key));
    }
    ui.ctx()
        .data_mut(|d| d.insert_temp(count_key, options.len()));
    let fresh = open
        && ui
            .ctx()
            .data(|d| d.get_temp::<usize>(highlight_key))
            .is_none();

    // Keyboard while menu open (arrows / enter / esc).
    let mut pick_from_keys: Option<usize> = None;
    let mut close_menu = false;
    let mut moved = false;
    if open {
        let hl = ui
            .ctx()
            .data(|d| d.get_temp::<usize>(highlight_key))
            .unwrap_or(*selected);
        let mut at = shown.iter().position(|&i| i == hl).unwrap_or(0);
        let m = shown.len();
        ui.ctx().input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                close_menu = true;
            } else if m > 0 && i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                at = (at + 1) % m;
                moved = true;
            } else if m > 0 && i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                at = if at == 0 { m - 1 } else { at - 1 };
                moved = true;
            } else if i.consume_key(Modifiers::NONE, Key::Enter)
                || (!long && i.consume_key(Modifiers::NONE, Key::Space))
            {
                pick_from_keys = shown.get(at).copied();
            }
        });
        if close_menu {
            Popup::close_id(ui.ctx(), popup_id);
            open = false;
            ui.ctx().data_mut(|d| d.remove_temp::<usize>(highlight_key));
        } else if let Some(&hl) = shown.get(at) {
            ui.ctx().data_mut(|d| d.insert_temp(highlight_key, hl));
        }
    }

    // Design System Plate trigger (`DesktopDs::btn.secondary` + `el.focus_ring`).
    let ds = DesktopDs::resolve(ui.ctx());
    let el = ds.el();
    let pointer_over = ui.ctx().rect_contains_pointer(ui.layer_id(), rect) || open;
    let fill = if resp.is_pointer_button_down_on() {
        ds.cs.neutral.ui_bg_active()
    } else if pointer_over {
        ds.cs.neutral.ui_bg_hover()
    } else {
        ds.cs.neutral.ui_bg()
    };
    let radius = el.corner.control_radius(h);
    let corners = CornerRadius::same(radius.round() as u8);
    ui.painter().rect_filled(rect, corners, fill);

    if resp.has_focus() {
        el.focus_ring.paint(ui.painter(), rect, radius, &ds.cs);
    }

    let caret_ink = if pointer_over || open {
        ds.cs.neutral.text_high()
    } else {
        ds.cs.muted_text
    };
    let cy = rect.center().y;
    let x = rect.left() + pad_x;
    label_g.paint(ui, &ds.cs, x, cy, ui.clip_rect());
    paint_icon_centered(
        ui.painter(),
        pos2(rect.right() - pad_x - caret_g.size().x * 0.5, cy),
        phosphor::CARET_DOWN,
        12.0,
        el.icon_style,
        caret_ink,
    );

    // Seed highlight when opened by click (toggle path).
    if open && resp.clicked() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(highlight_key, *selected));
    }

    let highlight = ui
        .ctx()
        .data(|d| d.get_temp::<usize>(highlight_key))
        .unwrap_or(*selected)
        .min(n - 1);

    let mut menu_w = w.max(Space::Xl.pts() * 4.0);
    if open && long {
        let widest = options
            .iter()
            .enumerate()
            .map(|(i, o)| {
                // a family is measured in the body font, as loading each would stall
                let f = match fonts.get(i) {
                    Some(OptionFont::Ui(f)) => f.clone(),
                    _ => font.clone(),
                };
                ui.painter()
                    .layout_no_wrap(o.to_string(), f, t.neutral_fg())
                    .size()
                    .x
            })
            .fold(0.0, f32::max);
        menu_w = menu_w.max((widest + control_space::PAD_X.pts() * 2.0).min(MAX_W));
    }
    let mut changed = false;
    let mut pick = pick_from_keys;

    let popup_radius = el.corner.surface_radius().min(10.0);
    let popup_frame = egui::Frame::new()
        .fill(el.surface.card_fill(&ds.cs))
        .stroke(el.overlay_stroke(&ds.cs))
        .shadow(el.surface.shadow(&ds.cs))
        .corner_radius(CornerRadius::same(popup_radius.round() as u8))
        .inner_margin(egui::Margin::same(Space::Xxs.pts() as i8));

    if let Some(inner) = Popup::from_toggle_button_response(&resp)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(match (long, up) {
            (true, true) => egui::RectAlign::TOP_END,
            (true, false) => egui::RectAlign::BOTTOM_END,
            _ => egui::RectAlign::BOTTOM_START,
        })
        .width(menu_w)
        .frame(popup_frame)
        .show(|ui| {
            ui.set_min_width(menu_w);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let rows = |ui: &mut Ui| {
                let mut click_pick = None;
                let mut pointed = None;
                if shown.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(crate::components::ui_width(ui).max(1.0), row_h),
                        egui::Sense::hover(),
                    );
                    let g = ui.painter().layout_no_wrap(
                        "No matches".into(),
                        font.clone(),
                        ds.cs.muted_text,
                    );
                    let at = pos2(rect.left() + control_space::PAD_X.pts(), rect.center().y);
                    ui.painter().galley(
                        at - vec2(0., g.size().y / 2.),
                        g,
                        ds.cs.muted_text,
                    );
                }
                for &i in &shown {
                    let (clicked, row, over) =
                        menu_row(ui, &ds, options[i], option_font(i), i == *selected, i == highlight);
                    if clicked {
                        click_pick = Some(i);
                    }
                    if over {
                        pointed = Some(i);
                    }
                    if i == highlight && (moved || resp.clicked() || fresh) {
                        ui.scroll_to_rect(row, None);
                    }
                    if divider_after == Some(i) && query.is_empty() {
                        let (rule, _) = ui.allocate_exact_size(
                            vec2(crate::components::ui_width(ui).max(1.0), menu_pad * 2.0 + 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().hline(
                            rule.x_range().shrink(control_space::PAD_X.pts()),
                            rule.center().y,
                            Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
                        );
                    }
                }
                (click_pick, pointed)
            };
            if !long {
                return rows(ui);
            }
            let field = popup_id.with("field");
            let mut typed = ui
                .ctx()
                .data(|d| d.get_temp::<String>(query_key))
                .unwrap_or_default();
            crate::components::Field::new(t, &mut typed)
                .id(field)
                .hint("Search")
                .leading(phosphor::SEARCH)
                .clearable(true)
                .width(crate::components::ui_width(ui))
                .show(ui);
            if resp.clicked() || resp.has_focus() {
                ui.memory_mut(|m| m.request_focus(field.with("edit")));
            }
            ui.ctx().data_mut(|d| d.insert_temp(query_key, typed));
            ui.add(workspace_rs::style::Spacer::new(Space::Xxs));
            let max_h = (room - row_h - Space::Xxs.pts()).max(row_h * 3.0);
            let ds = crate::components::ds::DesktopDs::resolve(ui.ctx());
            let el = ds.el();
            crate::components::ds::kit::scroll::ScrollView::vertical(
                &ds.cs,
                el,
                popup_id.with("scroll"),
            )
            .extent(crate::components::ds::kit::scroll::Extent::UpTo(max_h))
            .cross(crate::components::ui_width(ui))
            .ground(el.surface.card_fill(&ds.cs))
            .edges(
                crate::components::ds::kit::scroll::Edge::ChromeRuled,
                crate::components::ds::kit::scroll::Edge::Open,
            )
            .tail(false)
            .keyboard_nav(false)
            .show(ui, |ui, _| rows(ui))
            .inner
        })
    {
        // The menu sits right above its sheet, even when a tap raises both in one frame.
        let menu_layer = inner.response.layer_id;
        if menu_layer.order == ui.layer_id().order {
            ui.ctx().set_sublayer(ui.layer_id(), menu_layer);
        }
        let (click_pick, pointed) = inner.inner;
        if let Some(i) = click_pick {
            pick = Some(i);
        }
        let pointer_moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
        if let Some(i) = pointed.filter(|&i| pointer_moved && i != highlight) {
            ui.ctx().data_mut(|d| d.insert_temp(highlight_key, i));
            ui.ctx().request_repaint();
        }
    }

    if let Some(i) = pick {
        if i != *selected {
            *selected = i;
            changed = true;
        }
        Popup::close_id(ui.ctx(), popup_id);
        ui.ctx().data_mut(|d| d.remove_temp::<usize>(highlight_key));
    }

    let highlighted = if Popup::is_id_open(ui.ctx(), popup_id) {
        ui.ctx().data(|d| d.get_temp::<usize>(highlight_key))
    } else {
        ui.ctx().data_mut(|d| {
            d.remove_temp::<usize>(highlight_key);
            d.remove_temp::<String>(query_key);
        });
        None
    };

    if changed {
        resp.mark_changed();
    }
    InnerResponse::new(highlighted, resp)
}

/// Menu option on canvas. Idle `fg` (available). `selected` = value wash;
/// Design System menu option row: neutral hover wash (`MenuHighlight::Neutral`)
/// and trailing accent check (`ValueInk::Accent` + `MenuCheck::Row`).
fn menu_row(
    ui: &mut Ui, ds: &DesktopDs, label: &str, font: OptionFont, selected: bool, highlighted: bool,
) -> (bool, egui::Rect, bool) {
    let el = ds.el();
    let h = control_height();
    let (rect, resp) = ui.allocate_exact_size(
        vec2(crate::components::ui_width(ui).max(1.0), h),
        crate::components::sense_click(),
    );
    // clipped, so a row scrolled out of view never claims the pointer
    let pointer_over = ui.rect_contains_pointer(rect);

    let fill = if resp.is_pointer_button_down_on() {
        ds.cs.neutral.ui_bg_active()
    } else if highlighted || pointer_over {
        ds.cs.neutral.ui_bg_hover()
    } else if selected {
        ds.cs.neutral.ui_bg()
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        let r = el.corner.control_radius(h).min(6.0);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(r.round() as u8), fill);
    }

    if ui.is_rect_visible(rect) {
        let x = rect.left() + control_space::PAD_X.pts();
        let check_reserve = if selected { 18.0 } else { 0.0 };
        let max_w = (rect.right() - control_space::PAD_X.pts() - check_reserve - x).max(1.0);
        OptionLabel::measure(ui, &ds.cs, label, &font, max_w).paint(
            ui,
            &ds.cs,
            x,
            rect.center().y,
            rect.intersect(ui.clip_rect()),
        );
        if selected {
            let check_ink = ds.cs.accent().text_low();
            paint_icon_centered(
                ui.painter(),
                pos2(rect.right() - control_space::PAD_X.pts() - 6.0, rect.center().y),
                phosphor::CHECK,
                12.5,
                el.icon_style,
                check_ink,
            );
        }
    }

    (resp.clicked(), rect, pointer_over)
}

/// An option's label shaped in its font, ready to place.
enum OptionLabel {
    Ui(std::sync::Arc<egui::Galley>),
    Family(workspace_rs::widgets::ShapedLabel),
}

impl OptionLabel {
    /// `label` in `font`, cut short with an ellipsis past `max_w`.
    fn measure(
        ui: &Ui, cs: &crate::components::ds::kit::color::ColorSystem, label: &str, font: &OptionFont,
        max_w: f32,
    ) -> Self {
        let ink = cs.neutral.text_high();
        let ui_label = |font: egui::FontId| {
            let mut job = egui::text::LayoutJob::single_section(
                label.to_owned(),
                egui::TextFormat::simple(font, ink),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
            Self::Ui(ui.fonts_mut(|f| f.layout_job(job)))
        };
        match font {
            OptionFont::Ui(font) => ui_label(font.clone()),
            OptionFont::Family(family) => {
                // the name shows in the interface font until its family is read
                let Some(adjust) = workspace_rs::font::load_family(ui.ctx(), family) else {
                    return ui_label(TypeRole::Body.font_id());
                };
                let size = TypeRole::Body.size() * adjust;
                Self::Family(
                    workspace_rs::widgets::GlyphonLabel::new(label, ink)
                        .family(family)
                        .font_size(size)
                        .line_height(TypeRole::Body.line_height().max(size * 1.4))
                        .max_width(max_w)
                        .text_overflow(workspace_rs::widgets::TextOverflow::EndEllipsis)
                        .build(ui.ctx()),
                )
            }
        }
    }

    fn width(&self) -> f32 {
        match self {
            Self::Ui(g) => g.size().x,
            Self::Family(shaped) => shaped.size.x,
        }
    }

    /// Paints from `x` with its baseline where body text centered on `cy`
    /// has its own.
    fn paint(
        self, ui: &Ui, cs: &crate::components::ds::kit::color::ColorSystem, x: f32, cy: f32,
        clip: egui::Rect,
    ) {
        match self {
            Self::Ui(g) => {
                let y = baseline_top(ui, cy, &g);
                ui.painter().galley(pos2(x, y), g, cs.neutral.text_high());
            }
            Self::Family(shaped) => {
                let body = ui.painter().layout_no_wrap(
                    "Hg".into(),
                    TypeRole::Body.font_id(),
                    Color32::PLACEHOLDER,
                );
                let target = cy - body.size().y / 2.0 + galley_baseline(&body);
                let top = target - shaped.baseline(ui.ctx()).unwrap_or(0.0);
                let at = egui::Rect::from_min_size(pos2(x, top), shaped.size);
                let area = shaped.text_area(at, ui.ctx(), clip);
                workspace_rs::paint_text(ui.painter(), clip, vec![area]);
            }
        }
    }
}

/// A galley's first baseline, from its top.
fn galley_baseline(g: &egui::Galley) -> f32 {
    g.rows
        .first()
        .map_or(0.0, |r| r.pos.y + r.row.glyphs.first().map_or(0.0, |gl| gl.pos.y))
}

/// Where `g` goes so its baseline sits where body text centered on `cy`
/// would have its own, whatever the font's line box.
fn baseline_top(ui: &Ui, cy: f32, g: &egui::Galley) -> f32 {
    let body =
        ui.painter()
            .layout_no_wrap("Hg".into(), TypeRole::Body.font_id(), Color32::PLACEHOLDER);
    cy - body.size().y / 2.0 + galley_baseline(&body) - galley_baseline(g)
}
