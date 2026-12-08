//! Scroll page — what a scroll view's edges, bar, and motion say, each as a
//! choice, above live views in the situations Lockbook scrolls: a list under
//! a pinned header, a sheet with pinned actions, floating lists sized by
//! their content, prose, and a horizontal strip.

use egui::{Color32, Id, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{CardCtx, captioned, context_label, option_list, section_head};
use crate::design_lab::kit::button::{Button, ButtonSize, ButtonStyle, SurfaceGround, activated};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::{DesignElements, paint_icon_centered};
use crate::design_lab::kit::file_icons::FileIcon;
use crate::design_lab::kit::file_row::{FileRow, FileRowState, FileStyle};
use crate::design_lab::kit::scroll::{
    BarLook, Edge, Extent, Frozen, GrabInk, OpenEdgeCue, RevealMotion, RevealPlacement,
    ScrollChain, ScrollStyle, ScrollUnderCue, ScrollView, Scrollbar, TailRoom, ThumbShape,
    reveal_ease, reveal_offset, reveal_secs,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

const CARD_H: f32 = 104.0;
const SPECIMEN_H: f32 = 304.0;
const HEADER_H: f32 = 40.0;
const FOOTER_H: f32 = 52.0;
const SHEET_ROW_H: f32 = 38.0;
const SIZED_ROW_H: f32 = 30.0;
/// Five and a half rows: the cut-off row says the list goes on.
const SIZED_CAP: f32 = SIZED_ROW_H * 5.5;
const SIZED_PAD: f32 = 4.0;
const STRIP_H: f32 = 48.0;

const LIST_ROWS: [(FileIcon, &str); 30] = [
    (FileIcon::Folder, "Architecture"),
    (FileIcon::Note, "Roadmap.md"),
    (FileIcon::Note, "Sync protocol.md"),
    (FileIcon::Drawing, "Tree states.svg"),
    (FileIcon::Note, "Release notes.md"),
    (FileIcon::Pdf, "Security audit.pdf"),
    (FileIcon::Folder, "Design"),
    (FileIcon::Image, "Onboarding.png"),
    (FileIcon::Note, "Brand voice.md"),
    (FileIcon::Drawing, "Sidebar sketch.svg"),
    (FileIcon::Code, "theme.toml"),
    (FileIcon::Note, "Scroll areas.md"),
    (FileIcon::Folder, "Journal"),
    (FileIcon::Note, "Monday.md"),
    (FileIcon::Note, "Tuesday.md"),
    (FileIcon::Note, "Wednesday.md"),
    (FileIcon::Image, "Whiteboard.jpg"),
    (FileIcon::Note, "Thursday.md"),
    (FileIcon::Note, "Friday.md"),
    (FileIcon::Folder, "Recipes"),
    (FileIcon::Note, "Sourdough.md"),
    (FileIcon::Note, "Ramen broth.md"),
    (FileIcon::Pdf, "Knife guide.pdf"),
    (FileIcon::Folder, "Taxes"),
    (FileIcon::Pdf, "Return 2025.pdf"),
    (FileIcon::Code, "ledger.csv"),
    (FileIcon::Note, "Receipts.md"),
    (FileIcon::Folder, "Archive"),
    (FileIcon::Note, "Old ideas.md"),
    (FileIcon::Note, "Someday.md"),
];

const SHEET_ROWS: [(&str, &str); 12] = [
    ("Format", "PDF"),
    ("Paper size", "A4"),
    ("Orientation", "Portrait"),
    ("Margins", "Normal"),
    ("Page numbers", "Footer, centered"),
    ("Include images", "Full resolution"),
    ("Include drawings", "As vectors"),
    ("Code blocks", "Wrap long lines"),
    ("Links", "Keep clickable"),
    ("Table of contents", "From headings"),
    ("Header", "Document title"),
    ("Appearance", "Always light"),
];

const SIZED_ROWS: [&str; 12] = [
    "Rename",
    "Duplicate",
    "Move to…",
    "Share",
    "Copy link",
    "Export as PDF",
    "Export as Markdown",
    "Show history",
    "Pin to sidebar",
    "Open in new tab",
    "Reveal in tree",
    "Delete",
];

const STRIP: [&str; 14] = [
    "All notes",
    "Shared with me",
    "Pinned",
    "Recently edited",
    "Drawings",
    "Images",
    "PDFs",
    "Journal",
    "Architecture",
    "Design",
    "Recipes",
    "Taxes",
    "Archive",
    "Trash",
];

const PROSE: [&str; 4] = [
    "A scroll view is honest about three things: whether there is more, where you are in it, and how far is left. Everything else it does should stay out of the way.",
    "Edges answer the first. Where content slides under something pinned, the pinned thing lifts off it. Where content simply runs off its container, it dissolves, or is cut mid-row so the cut itself says there is more.",
    "The bar answers the second, and only when asked: it shows while you scroll and steps back when you stop. A bar that is not showing takes no clicks.",
    "Room past the last line answers the third. With none, the end of a document sits pinned to the bottom of the window; with some, you can bring the last paragraph up to where you were reading.",
];

/// Rows of the mini list drawn inside option cards.
const MINI_NAMES: [&str; 8] = [
    "Roadmap",
    "Sync protocol",
    "Release notes",
    "Brand voice",
    "Scroll areas",
    "Journal",
    "Recipes",
    "Archive",
];
const MINI_ROW_H: f32 = 20.0;
const MINI_HEADER_H: f32 = 20.0;

#[derive(Clone, Copy)]
struct ScrollLabState {
    selected: usize,
}

impl Default for ScrollLabState {
    fn default() -> Self {
        Self { selected: 3 }
    }
}

pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: &mut FileStyle,
    style: &mut ScrollStyle, left_x: f32, col_w: f32,
) {
    let el = btn_style.elements;
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    let state_id = Id::unique("design_lab_scroll_page_state");
    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<ScrollLabState>(state_id).unwrap_or_default());

    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Scroll", col_w, 2);
    vgap(ui, Space::S12);
    let intro = "Most of Lockbook is longer than its window. These choices tell you there is more, show where you are, and keep the view steady when it moves for you.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 5);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · EDGES",
        "Whether there is more: one cue under pinned chrome, one where content runs off its container",
    );
    show_edge_options(ui, cs, el, file_style, style, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · SCROLLBAR",
        "Where you are: when the bar shows, its weight, and its ink while held",
    );
    show_bar_options(ui, cs, el, style, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "03 · ROOM, REVEAL & NESTING",
        "Room past the end, where a reveal lands, and what a nested view does at its end",
    );
    show_motion_options(ui, cs, el, style, col_w);
    vgap(ui, Space::S12);
    let nesting = "Feel the nesting choice below: scroll this page so a list slides under the pointer, then scroll a list to its end and keep going.";
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, nesting, col_w, 2);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "04 · IN CONTEXT",
        "Live scrolling areas from real Lockbook views",
    );
    show_specimens(ui, cs, btn_style, *file_style, &mut st, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, st));
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

fn show_edge_options(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, file_style: &mut FileStyle,
    style: &mut ScrollStyle, col_w: f32,
) {
    option_list(ui, cs, el, col_w, |ui, list| {
        // Saved per mode: a shadow that reads in Light can vanish in Dark.
        // Pinned folders in a file tree draw this same cue beneath them.
        list.choice(
            ui,
            "Scroll-under cue",
            "Per Light / Dark",
            CARD_H,
            &mut file_style.sticky_separator,
            &captioned(ScrollUnderCue::ALL, ScrollUnderCue::label),
            |ui, c, cue| {
                let mut pel = el;
                pel.scroll_under = cue;
                let mini = Mini { header: true, start: Edge::Chrome, ..Mini::new(pel, 26.0) };
                mini_scroll(ui, cs, mini_frame(&c), c.fill, ("under", cue), mini);
                false
            },
        );

        list.choice(
            ui,
            "Open-edge cue",
            "Nothing pinned",
            CARD_H,
            &mut style.open_cue,
            &captioned(OpenEdgeCue::ALL, OpenEdgeCue::label),
            |ui, c, cue| {
                let mut pel = el;
                pel.scroll.open_cue = cue;
                let mini = Mini { start: Edge::Open, end: Edge::Open, ..Mini::new(pel, 30.0) };
                mini_scroll(ui, cs, mini_frame(&c), c.fill, ("open", cue), mini);
                false
            },
        );
    });
}

fn show_bar_options(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, style: &mut ScrollStyle, col_w: f32,
) {
    let cur = *style;
    option_list(ui, cs, el, col_w, |ui, list| {
        list.choice(
            ui,
            "Scrollbar",
            "When it shows",
            CARD_H,
            &mut style.bar,
            &captioned(Scrollbar::ALL, Scrollbar::label),
            |ui, c, bar| {
                let mut pel = el;
                pel.scroll.bar = bar;
                // The hover bar previews itself: point at its card.
                let look = match bar {
                    Scrollbar::Hidden => BarLook::Hidden,
                    Scrollbar::OnHover if !c.hovered => BarLook::Hidden,
                    Scrollbar::OnScroll | Scrollbar::OnHover | Scrollbar::Always => BarLook::Idle,
                };
                let mini = Mini { bar: look, ..Mini::new(pel, 30.0) };
                mini_scroll(ui, cs, mini_frame(&c), c.fill, ("bar", bar), mini);
                false
            },
        );

        list.choice(
            ui,
            "Thumb",
            "Point at a card",
            CARD_H,
            &mut style.thumb,
            &captioned(ThumbShape::ALL, ThumbShape::label),
            |ui, c, thumb| {
                let mut pel = el;
                pel.scroll.thumb = thumb;
                pel.scroll.bar = Scrollbar::OnScroll;
                let look = if c.hovered { BarLook::Hover } else { BarLook::Idle };
                let mini = Mini { bar: look, ..Mini::new(pel, 30.0) };
                mini_scroll(ui, cs, mini_frame(&c), c.fill, ("thumb", thumb), mini);
                false
            },
        );

        list.choice(
            ui,
            "Held thumb",
            "While dragging",
            CARD_H,
            &mut style.grab_ink,
            &captioned(GrabInk::ALL, GrabInk::label),
            |ui, c, ink| {
                let mut pel = el;
                pel.scroll = cur;
                pel.scroll.grab_ink = ink;
                pel.scroll.bar = Scrollbar::OnScroll;
                let mini = Mini { bar: BarLook::Grabbed, ..Mini::new(pel, 30.0) };
                mini_scroll(ui, cs, mini_frame(&c), c.fill, ("grab", ink), mini);
                false
            },
        );
    });
}

fn show_motion_options(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, style: &mut ScrollStyle, col_w: f32,
) {
    let cur = *style;
    option_list(ui, cs, el, col_w, |ui, list| {
        // Each card is scrolled to its end, so the room is what shows.
        list.choice(
            ui,
            "Tail room",
            "Past the last row",
            CARD_H + 28.0,
            &mut style.tail,
            &captioned(TailRoom::ALL, TailRoom::label),
            |ui, c, tail| {
                let mut pel = el;
                pel.scroll.tail = tail;
                pel.scroll.bar = Scrollbar::OnScroll;
                let mini = Mini { tail: true, bar: BarLook::Idle, ..Mini::new(pel, f32::INFINITY) };
                mini_scroll(ui, cs, mini_frame(&c), c.fill, ("tail", tail), mini);
                false
            },
        );

        // Each card shows where a row from below the view lands.
        const ROWS: usize = 14;
        const TARGET: usize = 10;
        let target = (TARGET as f32 * MINI_ROW_H, (TARGET + 1) as f32 * MINI_ROW_H);
        list.choice(
            ui,
            "Reveal placement",
            "Where a row lands",
            CARD_H + 28.0,
            &mut style.reveal_place,
            &captioned(RevealPlacement::ALL, RevealPlacement::label),
            |ui, c, place| {
                let frame = mini_frame(&c);
                let view_len = mini_view_len(frame, false);
                let limit = (ROWS as f32 * MINI_ROW_H - view_len).max(0.0);
                let offset = reveal_offset(place, target, 0.0, view_len, limit, 0.0, MINI_ROW_H);
                let mini = Mini { rows: ROWS, selected: Some(TARGET), ..Mini::new(el, offset) };
                mini_scroll(ui, cs, frame, c.fill, ("place", place), mini);
                false
            },
        );

        // Point at a card to watch the view travel between two rows.
        list.choice(
            ui,
            "Reveal motion",
            "Point at a card",
            CARD_H,
            &mut style.reveal_motion,
            &captioned(RevealMotion::ALL, RevealMotion::label),
            |ui, c, motion| {
                let frame = mini_frame(&c);
                let view_len = mini_view_len(frame, false);
                let limit = (ROWS as f32 * MINI_ROW_H - view_len).max(0.0);
                let far =
                    reveal_offset(cur.reveal_place, target, 0.0, view_len, limit, 0.0, MINI_ROW_H);
                let (offset, selected) = if c.hovered {
                    const HOLD: f64 = 1.1;
                    let t = ui.input(|i| i.time) % (HOLD * 2.0);
                    let (from, to, row, local) =
                        if t < HOLD { (0.0, far, TARGET, t) } else { (far, 0.0, 1, t - HOLD) };
                    ui.ctx().request_repaint();
                    let at = match motion {
                        RevealMotion::Jump => to,
                        RevealMotion::Ease => {
                            let done = local as f32 / reveal_secs(to - from);
                            from + (to - from) * reveal_ease(done)
                        }
                    };
                    (at, row)
                } else {
                    (0.0, 1)
                };
                let mini = Mini { rows: ROWS, selected: Some(selected), ..Mini::new(el, offset) };
                mini_scroll(ui, cs, frame, c.fill, ("motion", motion), mini);
                false
            },
        );

        // A list at its end inside a longer page. The arrow beside the list
        // is the gesture that got it there; the accent arrow is the page
        // moving, either as that gesture carries on or only for a new one.
        list.choice(
            ui,
            "Nested scroll",
            "Who gets the wheel",
            CARD_H,
            &mut style.chain,
            &captioned(ScrollChain::ALL, ScrollChain::label),
            |ui, c, chain| {
                let frame = mini_frame(&c);
                ui.painter().rect_stroke(
                    frame,
                    5.0,
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                    StrokeKind::Inside,
                );
                let inner = Rect::from_min_max(
                    pos2(frame.left() + 8.0, frame.top() + 8.0),
                    pos2(frame.right() - 34.0, frame.bottom() - 16.0),
                );
                let mut pel = el;
                pel.scroll.bar = Scrollbar::OnScroll;
                let mini = Mini { bar: BarLook::Idle, ..Mini::new(pel, f32::INFINITY) };
                mini_scroll(ui, cs, inner, c.fill, ("chain", chain), mini);

                let x = frame.right() - 17.0;
                let (glyph, ink) = match chain {
                    ScrollChain::Chain => (phosphor::ARROW_DOWN, cs.neutral.text_low()),
                    ScrollChain::Latch | ScrollChain::Contain => {
                        (phosphor::ARROW_LINE_DOWN, cs.neutral.text_high())
                    }
                };
                paint_icon_centered(
                    ui.painter(),
                    pos2(x, inner.bottom() - 10.0),
                    glyph,
                    14.0,
                    el.icon_style,
                    ink,
                );
                // Handing off continues in line with the gesture; a latched
                // page waits for a gesture of its own, drawn apart from it.
                let page_arrow = match chain {
                    ScrollChain::Chain => Some(x),
                    ScrollChain::Latch => Some(inner.center().x),
                    ScrollChain::Contain => None,
                };
                if let Some(x) = page_arrow {
                    paint_icon_centered(
                        ui.painter(),
                        pos2(x, frame.bottom() - 9.0),
                        phosphor::ARROW_DOWN,
                        14.0,
                        el.icon_style,
                        cs.accent().text_low(),
                    );
                }
                false
            },
        );
    });
}

// ---------------------------------------------------------------------------
// Mini scroll views for option cards
// ---------------------------------------------------------------------------

/// A small pinned scroll view that previews one option value.
struct Mini {
    el: DesignElements,
    header: bool,
    start: Edge,
    end: Edge,
    offset: f32,
    bar: BarLook,
    rows: usize,
    selected: Option<usize>,
    tail: bool,
}

impl Mini {
    /// Edges bare and bar hidden, so a card shows only the option it is about.
    fn new(el: DesignElements, offset: f32) -> Self {
        Self {
            el,
            header: false,
            start: Edge::Bare,
            end: Edge::Bare,
            offset,
            bar: BarLook::Hidden,
            rows: 9,
            selected: None,
            tail: false,
        }
    }
}

fn mini_frame(card: &CardCtx) -> Rect {
    let size =
        vec2((card.preview_rect.width() - 16.0).min(168.0), card.preview_rect.height() - 8.0);
    Rect::from_center_size(card.preview_rect.center(), size)
}

fn mini_view_len(frame: Rect, header: bool) -> f32 {
    frame.height() - 2.0 - if header { MINI_HEADER_H } else { 0.0 }
}

fn mini_scroll(
    ui: &mut Ui, cs: &ColorSystem, frame: Rect, fill: Color32,
    salt: impl std::hash::Hash + std::fmt::Debug, m: Mini,
) {
    const RADIUS: f32 = 5.0;
    ui.painter().rect_filled(frame, RADIUS, fill);
    let inside = frame.shrink(1.0);
    let mut view = inside;
    if m.header {
        let head = Rect::from_min_size(inside.min, vec2(inside.width(), MINI_HEADER_H));
        let (shaped, tm) = prepare_custom(
            ui.ctx(),
            "Notes",
            10.5,
            14.0,
            Weight::Strong,
            cs.neutral.text_low(),
            head.width() - 16.0,
            1,
            false,
            false,
        );
        paint_on_baseline(
            ui.painter(),
            shaped,
            tm,
            head.left() + 8.0,
            head.center().y + tm.ascender_h * 0.5,
        );
        view.min.y = head.bottom();
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(view)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(view.intersect(ui.clip_rect()));
    ScrollView::vertical(cs, m.el, ui.make_persistent_id(("scroll_mini", salt)))
        .extent(Extent::Fixed(view.height()))
        .cross(view.width())
        .ground(fill)
        .edges(m.start, m.end)
        .tail(m.tail)
        .row(MINI_ROW_H)
        .content_hint(m.rows as f32 * MINI_ROW_H)
        .frozen(Frozen { offset: m.offset, bar: m.bar })
        .show(&mut child, |ui, _| mini_rows(ui, cs, m.rows, m.selected));
    ui.painter().rect_stroke(
        frame,
        RADIUS,
        Stroke::new(1.0, cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
}

fn mini_rows(ui: &mut Ui, cs: &ColorSystem, rows: usize, selected: Option<usize>) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let w = ui.available_width();
    for i in 0..rows {
        let (r, _) = ui.allocate_exact_size(vec2(w, MINI_ROW_H), Sense::hover());
        if !ui.is_rect_visible(r) {
            continue;
        }
        let on = selected == Some(i);
        if on {
            ui.painter()
                .rect_filled(r.shrink2(vec2(4.0, 1.0)), 4.0, cs.accent().ui_bg());
        }
        let (dot, ink) = if on {
            (cs.accent().solid(), cs.accent().text_high())
        } else {
            (cs.neutral.border_hover(), cs.neutral.text_low())
        };
        ui.painter()
            .circle_filled(pos2(r.left() + 13.0, r.center().y), 2.5, dot);
        line(ui, MINI_NAMES[i % MINI_NAMES.len()], 11.0, Weight::Regular, ink, r.left() + 23.0, r);
    }
}

/// One line of interface text, vertically centered in `row`, starting at `x`.
fn line(ui: &Ui, text: &str, size: f32, weight: Weight, ink: Color32, x: f32, row: Rect) {
    let (shaped, m) = prepare_custom(
        ui.ctx(),
        text,
        size,
        (size * 1.35).round(),
        weight,
        ink,
        // Never wrapped: the row's clip cuts what does not fit.
        f32::MAX,
        1,
        false,
        false,
    );
    paint_on_baseline(ui.painter(), shaped, m, x, row.center().y + m.ascender_h * 0.5);
}

/// [`line`], ending at `right`.
fn line_right(ui: &Ui, text: &str, size: f32, ink: Color32, right: f32, row: Rect) {
    let (shaped, m) = prepare_custom(
        ui.ctx(),
        text,
        size,
        (size * 1.35).round(),
        Weight::Regular,
        ink,
        row.width() * 0.6,
        1,
        false,
        false,
    );
    let x = right - m.box_rect.width();
    paint_on_baseline(ui.painter(), shaped, m, x, row.center().y + m.ascender_h * 0.5);
}

// ---------------------------------------------------------------------------
// Specimens
// ---------------------------------------------------------------------------

/// The ground a card presents to the components on it.
fn card_ground(cs: &ColorSystem, el: DesignElements) -> SurfaceGround {
    if el.surface.card_fill(cs) == cs.neutral.app_bg() {
        SurfaceGround::Canvas
    } else {
        SurfaceGround::Chrome
    }
}

/// A card of exactly `size` on the page canvas, with `body` laid out top-down
/// inside it and clipped to it.
fn panel(
    ui: &mut Ui, cs: &ColorSystem, el: DesignElements, size: Vec2, body: impl FnOnce(&mut Ui, Rect),
) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let radius = el.corner.surface_radius();
    el.surface.paint_shadow(ui.painter(), rect, radius, cs);
    ui.painter()
        .rect_filled(rect, radius, el.surface.card_fill(cs));
    let clip = rect.intersect(ui.clip_rect());
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(clip);
    child.spacing_mut().item_spacing = vec2(0.0, 0.0);
    body(&mut child, rect);
    // Content and its edge cues are square; trim them back to the card's
    // rounded corners before framing it.
    ui.painter().with_clip_rect(clip).rect_stroke(
        rect,
        radius,
        Stroke::new(radius, cs.neutral.app_bg()),
        StrokeKind::Outside,
    );
    ui.painter().rect_stroke(
        rect,
        radius,
        el.surface.stroke(cs.neutral.border_subtle()),
        StrokeKind::Inside,
    );
}

fn show_specimens(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    st: &mut ScrollLabState, col_w: f32,
) {
    let gap = Space::S16.pts();
    let cell_w = ((col_w - gap) * 0.5).floor();
    let cell = |ui: &mut Ui, body: &mut dyn FnMut(&mut Ui)| {
        ui.allocate_ui_with_layout(
            vec2(cell_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(cell_w);
                body(ui);
            },
        );
    };

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        cell(ui, &mut |ui| specimen_list(ui, cs, btn_style, file_style, st, cell_w));
        cell(ui, &mut |ui| specimen_sheet(ui, cs, btn_style, cell_w));
    });

    vgap(ui, Space::S24);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        cell(ui, &mut |ui| specimen_sized_lists(ui, cs, btn_style, cell_w));
        cell(ui, &mut |ui| specimen_prose(ui, cs, btn_style, cell_w));
    });

    vgap(ui, Space::S24);
    specimen_strip(ui, cs, btn_style, col_w);
}

fn specimen_list(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    st: &mut ScrollLabState, w: f32,
) {
    let el = btn_style.elements;
    let ground = card_ground(cs, el);
    let fill = el.surface.card_fill(cs);
    let row_h = file_style.density.single_height();
    let row_gap = file_style.row_gap.pts();
    let pitch = row_h + row_gap;
    let pad_top = 4.0;
    let mut readout = (0.0, 0.0);

    context_label(ui, cs, "List, pinned header", "chrome above");
    panel(ui, cs, el, vec2(w, SPECIMEN_H), |ui, _| {
        // The header's buttons run before the view, so a reveal lands in the
        // frame it was asked for.
        let (head, _) = ui.allocate_exact_size(vec2(w, HEADER_H), Sense::hover());
        line(ui, "Notes", 13.5, Weight::Strong, cs.neutral.text_high(), head.left() + 14.0, head);
        let mut reveal = None;
        let mut actions = ui.new_child(
            UiBuilder::new()
                .max_rect(head.shrink2(vec2(8.0, 0.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        actions.spacing_mut().item_spacing = vec2(2.0, 0.0);
        for (label, row) in
            [("End", LIST_ROWS.len() - 1), ("Middle", LIST_ROWS.len() / 2), ("Top", 0)]
        {
            let resp = Button::ghost(cs, label)
                .style(btn_style)
                .ground(ground)
                .size(ButtonSize::Compact)
                .id(Id::unique(("scroll_list_reveal", label)))
                .show(&mut actions);
            if activated(&resp) {
                st.selected = row;
                reveal = Some(row);
            }
        }
        let range = reveal.map(|row| {
            let top = pad_top + row as f32 * pitch;
            (top, top + row_h)
        });

        let out = ScrollView::vertical(cs, el, Id::unique("scroll_specimen_list"))
            .extent(Extent::Fixed(SPECIMEN_H - HEADER_H))
            .cross(w)
            .ground(fill)
            .edges(Edge::Chrome, Edge::Open)
            .row(pitch)
            .initial_offset(44.0)
            .reveal(range)
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(pad_top);
                for (i, &(icon, name)) in LIST_ROWS.iter().enumerate() {
                    let (slot, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
                    if i + 1 < LIST_ROWS.len() {
                        ui.add_space(row_gap);
                    }
                    if !ui.is_rect_visible(slot) {
                        continue;
                    }
                    let rect = slot.shrink2(vec2(6.0, 0.0));
                    let state = if st.selected == i {
                        FileRowState::SelectedFocused
                    } else {
                        FileRowState::Rest
                    };
                    let row = FileRow::new(cs, btn_style, file_style, icon, name)
                        .ground(ground)
                        .state(state)
                        .id(Id::unique(("scroll_list_row", i)));
                    if row
                        .paint_at(ui, rect, rect.intersect(ui.clip_rect()))
                        .resp
                        .clicked()
                    {
                        st.selected = i;
                    }
                }
            });
        readout = (out.offset, out.limit);
    });
    vgap(ui, Space::S8);
    let note = format!(
        "{:.0} of {:.0}pt · Top, Middle and End reveal a row · Page Up, Page Down, Home and End page the view under the pointer",
        readout.0, readout.1
    );
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, &note, w, 3);
}

fn specimen_sheet(ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, w: f32) {
    let el = btn_style.elements;
    let ground = card_ground(cs, el);
    let fill = el.surface.card_fill(cs);

    context_label(ui, cs, "Sheet, pinned actions", "chrome both ends");
    panel(ui, cs, el, vec2(w, SPECIMEN_H), |ui, _| {
        let (head, _) = ui.allocate_exact_size(vec2(w, HEADER_H), Sense::hover());
        line(
            ui,
            "Export note",
            13.5,
            Weight::Strong,
            cs.neutral.text_high(),
            head.left() + 14.0,
            head,
        );

        ScrollView::vertical(cs, el, Id::unique("scroll_specimen_sheet"))
            .extent(Extent::Fixed(SPECIMEN_H - HEADER_H - FOOTER_H))
            .cross(w)
            .ground(fill)
            .edges(Edge::Chrome, Edge::Chrome)
            .tail(false)
            .row(SHEET_ROW_H)
            .initial_offset(14.0)
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let w = ui.available_width();
                for (label, value) in SHEET_ROWS {
                    let (row, _) = ui.allocate_exact_size(vec2(w, SHEET_ROW_H), Sense::hover());
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    line(
                        ui,
                        label,
                        13.0,
                        Weight::Regular,
                        cs.neutral.text_high(),
                        row.left() + 14.0,
                        row,
                    );
                    line_right(ui, value, 12.5, cs.neutral.text_low(), row.right() - 14.0, row);
                }
            });

        let (foot, _) = ui.allocate_exact_size(vec2(w, FOOTER_H), Sense::hover());
        let mut actions = ui.new_child(
            UiBuilder::new()
                .max_rect(foot.shrink2(vec2(12.0, 0.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        actions.spacing_mut().item_spacing = vec2(Space::S8.pts(), 0.0);
        Button::primary(cs, "Export")
            .style(btn_style)
            .ground(ground)
            .size(ButtonSize::Compact)
            .id(Id::unique("scroll_sheet_export"))
            .show(&mut actions);
        Button::ghost(cs, "Cancel")
            .style(btn_style)
            .ground(ground)
            .size(ButtonSize::Compact)
            .id(Id::unique("scroll_sheet_cancel"))
            .show(&mut actions);
    });
    vgap(ui, Space::S8);
    let note = "The header and the footer each lift off the rows only while rows are under them.";
    paint_role(ui, cs, TextRole::Caption, Ink::Tertiary, None, note, w, 3);
}

fn specimen_sized_lists(ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, w: f32) {
    let el = btn_style.elements;
    let fill = el.surface.card_fill(cs);
    let gap = Space::S12.pts();
    let list_w = ((w - gap) * 0.5).floor();

    context_label(ui, cs, "Lists sized by content", "up to a cap");
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        for (salt, rows, initial) in
            [("short", &SIZED_ROWS[..4], 0.0), ("long", &SIZED_ROWS[..], 18.0)]
        {
            let content = rows.len() as f32 * SIZED_ROW_H;
            let size = vec2(list_w, content.min(SIZED_CAP) + SIZED_PAD * 2.0);
            panel(ui, cs, el, size, |ui, _| {
                ui.add_space(SIZED_PAD);
                ScrollView::vertical(cs, el, Id::unique(("scroll_specimen_menu", salt)))
                    .extent(Extent::UpTo(SIZED_CAP))
                    .content_hint(content)
                    .cross(list_w)
                    .ground(fill)
                    .row(SIZED_ROW_H)
                    .initial_offset(initial)
                    .show(ui, |ui, _| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for (i, label) in rows.iter().enumerate() {
                            let (row, _) =
                                ui.allocate_exact_size(vec2(list_w, SIZED_ROW_H), Sense::hover());
                            if !ui.is_rect_visible(row) {
                                continue;
                            }
                            let id = Id::unique(("scroll_menu_row", salt, i));
                            if ui.interact(row, id, Sense::click()).hovered() {
                                let radius = el.corner.control_radius(SIZED_ROW_H - 2.0);
                                ui.painter().rect_filled(
                                    row.shrink2(vec2(SIZED_PAD, 1.0)),
                                    radius,
                                    cs.neutral.ui_bg_hover(),
                                );
                            }
                            let ink = cs.neutral.text_high();
                            line(ui, label, 13.0, Weight::Regular, ink, row.left() + 14.0, row);
                        }
                    });
            });
        }
    });
}

fn specimen_prose(ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, w: f32) {
    let el = btn_style.elements;
    let h = SIZED_CAP + SIZED_PAD * 2.0;

    context_label(ui, cs, "Prose", "open edges, tail room");
    panel(ui, cs, el, vec2(w, h), |ui, _| {
        ScrollView::vertical(cs, el, Id::unique("scroll_specimen_prose"))
            .extent(Extent::Fixed(h))
            .cross(w)
            .ground(el.surface.card_fill(cs))
            .row(TextRole::Prose.line_height())
            .initial_offset(40.0)
            .show(ui, |ui, _| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 14))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let text_w = ui.available_width();
                        for (i, paragraph) in PROSE.iter().enumerate() {
                            if i > 0 {
                                vgap(ui, Space::S12);
                            }
                            paint_role(
                                ui,
                                cs,
                                TextRole::Prose,
                                Ink::Secondary,
                                None,
                                paragraph,
                                text_w,
                                40,
                            );
                        }
                    });
            });
    });
}

fn specimen_strip(ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, w: f32) {
    let el = btn_style.elements;
    let ground = card_ground(cs, el);

    context_label(
        ui,
        cs,
        "Horizontal strip",
        "open edges, no bar · swipe sideways or shift-scroll",
    );
    panel(ui, cs, el, vec2(w, STRIP_H), |ui, _| {
        ScrollView::horizontal(cs, el, Id::unique("scroll_specimen_strip"))
            .extent(Extent::Fixed(w))
            .cross(STRIP_H)
            .ground(el.surface.card_fill(cs))
            .bar(Scrollbar::Hidden)
            .initial_offset(36.0)
            .show(ui, |ui, _| {
                ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                ui.allocate_exact_size(vec2(4.0, 1.0), Sense::hover());
                for (i, name) in STRIP.iter().enumerate() {
                    Button::secondary(cs, name)
                        .style(btn_style)
                        .ground(ground)
                        .size(ButtonSize::Compact)
                        .id(Id::unique(("scroll_strip_chip", i)))
                        .show(ui);
                }
                ui.allocate_exact_size(vec2(4.0, 1.0), Sense::hover());
            });
    });
}
