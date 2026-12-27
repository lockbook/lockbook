//! Blocks wider than the note — tables, code blocks, diagrams, and formulas — scroll
//! along their rows: a wheel over one, a touch drag that sets out sideways,
//! or the platform's own pan recognizer moves it, and it coasts after a
//! fling. It follows what the user is shown: a find or preview match, or the
//! end of a selection the user moved. An edge with more beyond it fades out.

use egui::{Color32, Event, MouseWheelSource, Pos2, Rangef, Rect, TouchPhase, Ui, Vec2};
use lb_rs::model::text::offset_types::{Grapheme, RangeExt as _};

use crate::style::{EDGE_FADE, overlay_scroll, paint_fade};
use crate::tab::markdown_editor::{MdEdit, MdRender};
use crate::theme::palette_v2::ThemeExt as _;
use crate::widgets::affine_scroll::{COAST_DECAY_PER_SEC, COAST_STOP};

/// How near a scrolled block's edge a drag pans it: a fingertip, Apple's
/// smallest touch target.
const EDGE_PAN_ZONE: f32 = 44.0;
/// How fast a drag at or past the edge pans, in the block's shown widths a second.
const EDGE_PAN_SPEED: f32 = 3.0;

/// A block that scrolls along its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowScroller {
    /// A table, by its place among the tables.
    Table(usize),
    /// A block drawn as code, by its place among them.
    Code(usize),
    /// A collapsed diagram, by its place among the diagrams.
    Diagram(usize),
    /// A formula wider than its row, by its place among the formulas.
    Math(usize),
}

/// Where a block wider than the note is scrolled to along its rows.
#[derive(Clone, Copy, Debug, Default)]
pub struct RowScroll {
    pub offset: f32,
    /// How fast it is coasting after a touch pan, in points a second of
    /// offset, decaying frame by frame.
    pub velocity: f32,
    /// The pan's speed while a finger drives it, which it coasts from.
    pub tracked: f32,
    /// The find and preview matches it last scrolled to show.
    pub shown: [Option<(Grapheme, Grapheme)>; 2],
    /// Only the program moved it this frame — to show the caret or a match,
    /// or back inside its bounds — which leaves its bar hidden.
    pub quiet: bool,
}

/// How far a touch drag or a wheel gesture over a block moves before it
/// picks the axis it keeps.
const SLOP: f32 = 6.0;

/// A wheel or trackpad gesture, from its first event through the coast the
/// OS adds after the fingers lift.
#[derive(Clone, Copy, Debug)]
pub struct WheelGesture {
    /// The block wider than the note it began on and, once it has moved,
    /// whether along the rows. None: it's the page's.
    pan: Option<(RowScroller, Option<bool>)>,
    /// How far it has moved while picking its axis. Once along the rows,
    /// its distance along them and its travel down the page.
    travel: Vec2,
    /// Between a start and an end, for platforms that send them.
    phased: bool,
    /// When its latest event came.
    at: f64,
}

impl Default for WheelGesture {
    fn default() -> Self {
        Self { pan: None, travel: Vec2::ZERO, phased: false, at: f64::NEG_INFINITY }
    }
}

impl MdRender {
    /// Forgets what the last frame painted of scrolled blocks and the
    /// chrome over them.
    pub fn clear_row_scroll_frame(&mut self) {
        self.row_scrollers.clear();
        self.code_line_clips.clear();
        self.edge_fades.clear();
        self.selected_rects.clear();
        self.copy_buttons.clear();
    }

    /// How far `key`, `content` wide and showing in `viewport`, is scrolled
    /// along its rows: where a wheel over it or a touch drag has left it, or
    /// where it shows the span `reveal` gives (in content coordinates) for an
    /// offset the user is shown — a match, or the end of a selection the user
    /// moved (`true`).
    pub fn row_scroll(
        &mut self, ui: &Ui, key: RowScroller, viewport: Rect, content: f32,
        reveal: impl Fn(&Self, Grapheme, bool) -> Option<Rangef>,
    ) -> f32 {
        let scrolled = self.row_scrolls.get(&key).copied();
        let mut scroll = scrolled.unwrap_or_default();

        if ui.rect_contains_pointer(viewport) {
            let wheel = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.x));
            scroll.offset -= wheel;
            if wheel != 0.0 {
                scroll.velocity = 0.0;
            }
        }
        // coasting after a pan, slowing as the page does
        if scroll.velocity.abs() > COAST_STOP {
            let dt = ui.input(|i| i.stable_dt).max(0.0001);
            scroll.offset += scroll.velocity * dt;
            scroll.velocity *= (-COAST_DECAY_PER_SEC * dt).exp();
            ui.ctx().request_repaint();
        } else {
            scroll.velocity = 0.0;
        }

        let shown = [self.find_current_match, self.preview_match];
        let span = if shown != scroll.shown {
            let shown = shown.iter().flatten().next();
            shown.and_then(|shown| reveal(self, shown.start(), false))
        } else if self.caret_moved || scrolled.is_none() {
            reveal(self, self.buffer.current.selection.1, true)
        } else {
            None
        };
        scroll.shown = shown;
        let users = scroll.offset;
        if let Some(span) = span {
            if span.min < scroll.offset {
                scroll.offset = span.min;
            } else if span.max > scroll.offset + viewport.width() {
                scroll.offset = span.max - viewport.width();
            }
            scroll.velocity = 0.0;
        }

        let clamped = scroll
            .offset
            .clamp(0.0, (content - viewport.width()).max(0.0));
        // an edge stops a coast
        if clamped != scroll.offset {
            scroll.velocity = 0.0;
        }
        scroll.offset = clamped;
        scroll.quiet = scroll.offset != users;
        self.row_scrolls.insert(key, scroll);
        scroll.offset
    }

    /// Stops every block coasting along its rows, as a finger landing on
    /// the note does. Returns whether one was.
    pub fn stop_row_coasts(&mut self) -> bool {
        let mut coasting = false;
        for scroll in self.row_scrolls.values_mut() {
            coasting |= scroll.velocity.abs() > COAST_STOP;
            scroll.velocity = 0.0;
        }
        coasting
    }

    /// How far `key` is scrolled along its rows.
    pub fn row_scrolled(&self, key: RowScroller) -> f32 {
        self.row_scrolls
            .get(&key)
            .map_or(0.0, |scroll| scroll.offset)
    }

    /// The chrome of `key`, `content` wide and showing in `rect` within
    /// `clip`: its rows fade out at an edge with more beyond it — painted
    /// over the text, once it is — each band `(top, bottom, color)` in its
    /// own color, and the design system's bar runs along the bottom while
    /// the user scrolls.
    pub fn row_scroll_chrome(
        &mut self, ui: &mut Ui, key: RowScroller, rect: Rect, clip: Rect, content: f32,
        bands: &[(f32, f32, Color32)],
    ) {
        let (width, fade) = (rect.width(), EDGE_FADE.pts());
        let scroll = self.row_scrolled(key);
        let edges = [
            (scroll > 0.5, rect.left(), rect.left() + fade),
            (scroll + width < content - 0.5, rect.right() - fade, rect.right()),
        ];
        for (more, x0, x1) in edges {
            for (y0, y1, color) in bands.iter().filter(|_| more) {
                let fade = Rect::from_x_y_ranges(x0..=x1, *y0..=*y1);
                let (left, right) = if x0 == rect.left() {
                    (*color, Color32::TRANSPARENT)
                } else {
                    (Color32::TRANSPARENT, *color)
                };
                self.edge_fades.push((fade.intersect(clip), left, right));
            }
        }

        if self.painting_drag_float {
            return;
        }
        let Some(row_scroll) = self.row_scrolls.get_mut(&key) else { return };
        let id = ui.scope_id().with(("row_scroll", key));
        let mut offset = row_scroll.offset;
        overlay_scroll::scroller_bar_x(ui, id, rect, content, &mut offset, row_scroll.quiet);
        if offset != row_scroll.offset {
            (row_scroll.offset, row_scroll.velocity) = (offset, 0.0);
        }
    }

    /// Paints the fades over the text: into the selection where it shows,
    /// which goes on to the edge, and into each fade's own color elsewhere.
    pub fn paint_edge_fades(&mut self, ui: &Ui) {
        let selection = self.ctx.get_lb_theme().selection();
        let selected = std::mem::take(&mut self.selected_rects);
        for (rect, left, right) in std::mem::take(&mut self.edge_fades) {
            let paint = |part: Rect, left, right| {
                let painter = ui.painter().with_clip_rect(part.intersect(ui.clip_rect()));
                paint_fade(&painter, rect, left, right, false);
            };
            let into_selection = |color| {
                if color == Color32::TRANSPARENT { color } else { selection }
            };
            let mut rest = vec![rect];
            for selected in &selected {
                for part in std::mem::take(&mut rest) {
                    let taken = part.intersect(*selected);
                    if !taken.is_positive() {
                        rest.push(part);
                        continue;
                    }
                    paint(taken, into_selection(left), into_selection(right));
                    let beside = part.with_min_y(taken.top()).with_max_y(taken.bottom());
                    let around = [
                        part.with_max_y(taken.top()),
                        part.with_min_y(taken.bottom()),
                        beside.with_max_x(taken.left()),
                        beside.with_min_x(taken.right()),
                    ];
                    rest.extend(around.into_iter().filter(|part| part.is_positive()));
                }
            }
            for part in rest {
                paint(part, left, right);
            }
        }
    }

    /// Scrolls the block wider than the note level with `pointer` as a drag
    /// comes within [`EDGE_PAN_ZONE`] of its edge: deeper in, faster, to
    /// [`EDGE_PAN_SPEED`] at the edge and past it, out to the screen's,
    /// whatever the frame rate.
    pub fn reveal_along_row(&mut self, pointer: Pos2) {
        let pad = EDGE_PAN_ZONE;
        let Some(&(rect, key)) = self
            .row_scrollers
            .iter()
            .find(|(rect, _)| rect.y_range().contains(pointer.y))
        else {
            return;
        };
        let Some(scroll) = self.row_scrolls.get_mut(&key) else { return };
        let past =
            (pointer.x + pad - rect.right()).max(0.0) - (rect.left() - pointer.x + pad).max(0.0);
        if past != 0.0 {
            let depth = (past / pad).clamp(-1.0, 1.0);
            let dt = self.ctx.input(|i| i.stable_dt).min(0.1);
            let speed = EDGE_PAN_SPEED * rect.width();
            (scroll.offset, scroll.velocity) = (scroll.offset + depth * speed * dt, 0.0);
            self.ctx.request_repaint();
        }
    }

    /// The block wider than the note that shows at `pos`.
    pub fn row_scroller_at(&self, pos: Pos2) -> Option<RowScroller> {
        let mut scrollers = self.row_scrollers.iter();
        let found = scrollers.find(|(rect, _)| rect.contains(pos))?.1;
        self.row_scrolls.contains_key(&found).then_some(found)
    }

    /// What shows of `rect`, painted for `source`: a block too wide for the
    /// note hides the rest. `None` if nothing does. A rect off every such
    /// block is as it was.
    pub fn row_showing(&self, source: (Grapheme, Grapheme), rect: Rect) -> Option<Rect> {
        let y = rect.center().y;
        let code_line = self.code_line_clips.iter().find(|(clip, line)| {
            clip.y_range().contains(y) && line.contains_range(&source, true, true)
        });
        let Some((clip, _)) = code_line else { return self.table_showing(rect) };
        let x = rect.x_range().intersection(clip.x_range());
        (x.min <= x.max).then(|| Rect::from_x_y_ranges(x, rect.y_range()))
    }

    /// Whether a scrolled block hides where the caret at `offset` is: it
    /// isn't drawn then, until a move or an edit scrolls back to it.
    pub fn caret_scrolled_out(&self, offset: Grapheme) -> bool {
        let Some(frag) = self.fragment_at_offset(offset) else { return false };
        let x = self.fragment_x(frag, offset);
        let caret = Rect::from_x_y_ranges(x..=x, frag.rect.y_range());
        self.row_showing(frag.source_range, caret).is_none()
    }

    /// `rect`, painted for `source`, as far as a pointer can reach it: a
    /// code block too wide for the note squeezes what it hides to the edge
    /// it is hidden past.
    pub fn row_reachable(&self, source: (Grapheme, Grapheme), rect: Rect) -> Rect {
        let y = rect.center().y;
        let code_line = self.code_line_clips.iter().find(|(clip, line)| {
            clip.y_range().contains(y) && line.contains_range(&source, true, true)
        });
        let Some((clip, _)) = code_line else { return rect };
        let x = |x: f32| x.clamp(clip.left(), clip.right());
        Rect::from_x_y_ranges(x(rect.left())..=x(rect.right()), rect.y_range())
    }
}

impl MdRender {
    /// Keeps a wheel or trackpad gesture over the note to one axis, as
    /// macOS scroll views do. One that begins on a block wider than the
    /// note picks the axis it first moves along, a touch drag's slop away,
    /// and keeps it through its coast, unless it goes on to travel twice as
    /// far down the page as along the rows, which makes it the page's. One
    /// that begins elsewhere is the page's, and no block it passes over
    /// scrolls.
    pub fn latch_wheel_axis(&mut self, ui: &mut Ui, rect: Rect) {
        // egui's: this long without an event ends a scroll action, or with
        // fingers resting on a trackpad between its start and end
        const SCROLL_ACTION_TIMEOUT: f64 = 0.150;
        const RESTING_FINGER_TIMEOUT: f64 = 1.0;
        let hovered = ui.rect_contains_pointer(rect);
        let under = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|_| hovered)
            .and_then(|pos| self.row_scroller_at(pos));
        let gesture = &mut self.wheel;
        ui.input_mut(|i| {
            for event in &i.events {
                let Event::MouseWheel { phase, source, .. } = *event else { continue };
                let begins = match phase {
                    TouchPhase::Start => {
                        gesture.phased = true;
                        source != MouseWheelSource::Momentum
                    }
                    TouchPhase::Move => {
                        let resting = gesture.phased && source == MouseWheelSource::Trackpad;
                        let timeout =
                            if resting { RESTING_FINGER_TIMEOUT } else { SCROLL_ACTION_TIMEOUT };
                        i.time - gesture.at > timeout
                    }
                    TouchPhase::End | TouchPhase::Cancel => {
                        gesture.phased = false;
                        false
                    }
                };
                if begins {
                    gesture.pan = under.map(|block| (block, None));
                    gesture.travel = Vec2::ZERO;
                }
                gesture.at = i.time;
            }

            let delta = &mut i.smooth_scroll_delta;
            if !hovered || *delta == Vec2::ZERO {
                return;
            }
            let Some((_, along)) = &mut gesture.pan else {
                if under.is_some() {
                    delta.x = 0.0;
                }
                return;
            };
            match *along {
                None => {
                    gesture.travel += *delta;
                    if gesture.travel.length() < SLOP {
                        *delta = Vec2::ZERO;
                        return;
                    }
                    *along = Some(gesture.travel.x.abs() > gesture.travel.y.abs());
                    *delta = gesture.travel;
                    gesture.travel.x = gesture.travel.x.abs();
                }
                Some(true) => {
                    gesture.travel += Vec2::new(delta.x.abs(), delta.y);
                    *along = Some(gesture.travel.y.abs() <= 2.0 * gesture.travel.x);
                }
                Some(false) => {}
            }
            if *along == Some(true) {
                delta.y = 0.0;
            } else {
                delta.x = 0.0;
            }
        });
    }
}

impl MdEdit {
    /// Gives a touch drag on the note's body to the block wider than the
    /// note it began on, if it sets out along the rows: the block pans and
    /// the page stays where it is. One that sets out down the rows is the
    /// page's, as anywhere. True while the drag is not the page's.
    pub fn pan_rows(&mut self, ui: &Ui, body: &egui::Response) -> bool {
        let (origin, pos, delta) =
            ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos(), i.pointer.delta()));
        // a touch the platform cancels ends with no release: the pointer is
        // gone and the body is dragged still, through the next press
        let (pressed, gone) = ui.input(|i| (i.pointer.any_pressed(), !i.pointer.has_pointer()));
        if pressed && body.contains_pointer() {
            self.renderer.stop_row_coasts();
        }
        // a lift also takes the pointer away, so only a cancel says the platform claimed it
        let cancelled = ui.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Touch { phase: egui::TouchPhase::Cancel, .. }))
        });
        if body.drag_started() || (pressed && body.dragged()) {
            let scroller = origin.and_then(|origin| self.renderer.row_scroller_at(origin));
            self.row_pan = scroller.map(|scroller| (scroller, None));
            if let Some(scroll) = scroller.and_then(|key| self.renderer.row_scrolls.get_mut(&key)) {
                (scroll.velocity, scroll.tracked) = (0.0, 0.0);
            }
        } else if gone
            || !body.dragged()
            || self.in_progress_block_drag.is_some()
            || self.in_progress_image_drag.is_some()
        {
            // a finger lifted mid-motion leaves the block coasting
            if let Some((key, Some(true))) = self.row_pan.take() {
                if let Some(scroll) = self.renderer.row_scrolls.get_mut(&key) {
                    scroll.velocity = if cancelled { 0.0 } else { scroll.tracked };
                }
            }
            self.row_pan = None;
        }
        let Some((key, along)) = &mut self.row_pan else { return false };
        if along.is_none() {
            let moved = origin
                .zip(pos)
                .map_or(Vec2::ZERO, |(origin, pos)| pos - origin);
            if moved.length() < SLOP {
                return true;
            }
            *along = Some(moved.x.abs() > moved.y.abs());
        }
        let scroll = self.renderer.row_scrolls.get_mut(key);
        if let (Some(true), Some(scroll)) = (*along, scroll) {
            scroll.offset -= delta.x;
            let dt = ui.input(|i| i.stable_dt).max(0.001);
            scroll.tracked = 0.6 * scroll.tracked - 0.4 * delta.x / dt;
        }
        *along == Some(true)
    }
}
