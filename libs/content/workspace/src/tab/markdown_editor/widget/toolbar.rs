use crate::widgets::GlyphonLabel;
use std::mem;
use web_time::{Duration, Instant};

use comrak::nodes::{AstNode, ListType, NodeHeading, NodeList, NodeValue, TableAlignment};
use egui::scroll_area::{ScrollBarVisibility, ScrollSource};
use egui::{
    Color32, Frame, Layout, Margin, Pos2, Rect, Response, ScrollArea, Separator, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, Widget,
};
use lb_rs::model::text::offset_types::{IntoRangeExt, RangeExt as _};
use lb_rs::model::text::operation_types::Operation;
use serde::{Deserialize, Serialize};

use crate::style::{
    CHROME_BAND_GLYPH, CHROME_BAND_H, STROKE_HAIRLINE, ThemeExt, control_height, icon_button_glyph,
    icon_button_mark, phosphor, place_at, tip_text,
};
use crate::tab::markdown_editor::table::TableAction;
use crate::tab::markdown_editor::widget::utils::NodeValueExt;
use crate::tab::markdown_editor::{Arena, MdRender, TouchTarget};
use crate::tab::{ExtendedInput as _, ExtendedOutput as _};

use crate::tab::markdown_editor::{self, Editor};
use markdown_editor::Event;
use markdown_editor::input::{FrontMatterAction, Region};

pub const MOBILE_TOOL_BAR_SIZE: f32 = CHROME_BAND_H;
pub const MENU_SPACE: f32 = 20.; // space used for separators between menu sections
pub const MENU_MARGIN: f32 = 20.; // space on left and right side

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub enum MarkdownToolbarAction {
    Undo,
    Redo,
    Heading,
    Bold,
    Italic,
    Code,
    Strikethrough,
    Highlight,
    Underline,
    Spoiler,
    Subscript,
    Superscript,
    NumberedList,
    BulletedList,
    TaskList,
    Quote,
    Link,
    Image,
    Indent,
    Outdent,
    /// Inserts a table.
    Table,
    // the table set, for the table the selection ends in
    PreviousCell,
    NextCell,
    NextRow,
    RowAbove,
    RowBelow,
    ColumnLeft,
    ColumnRight,
    DeleteRow,
    DeleteColumn,
    MoveRowUp,
    MoveRowDown,
    MoveColumnLeft,
    MoveColumnRight,
    AlignLeft,
    AlignCenter,
    AlignRight,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownToolbarState {
    pub active: Vec<MarkdownToolbarAction>,
    pub heading_level: Option<u8>,
    /// Whether the selection ends in a table: the table set stands in for
    /// the block styles.
    pub in_table: bool,
    /// Tools of the table set that would do nothing where the selection is.
    pub disabled: Vec<MarkdownToolbarAction>,
    /// Whether the selection is in the header, where Delete row deletes the table.
    pub on_header: bool,
}

/// A tool of the table set, as it stands where the selection ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TableTool {
    pub action: MarkdownToolbarAction,
    /// Marked as the current choice, as a column's alignment is.
    pub applied: bool,
    /// False where the tool would do nothing.
    pub enabled: bool,
    /// What it does where the selection is.
    pub tip: &'static str,
}

fn toolbar_icon(
    ui: &mut Ui, t: &crate::style::Theme, icon: &'static str, applied: bool, menu_open: bool,
    tip: &str,
) -> bool {
    toolbar_icon_at(ui, t, icon, applied, menu_open, tip).0
}

/// [`toolbar_icon`], and where it stands.
fn toolbar_icon_at(
    ui: &mut Ui, t: &crate::style::Theme, icon: &'static str, applied: bool, menu_open: bool,
    tip: &str,
) -> (bool, egui::Rect) {
    let r = icon_button_glyph(
        ui,
        t,
        icon,
        applied && !menu_open,
        t.neutral_bg(),
        control_height(),
        CHROME_BAND_GLYPH,
    );
    tip_text(ui.ctx(), &r, tip);
    (!menu_open && r.clicked(), r.rect)
}

/// What a table tool's button shows: a Phosphor glyph, or one of the two
/// marks Phosphor lacks.
#[derive(Clone, Copy)]
enum Mark {
    Glyph(&'static str),
    RemoveRow,
    RemoveColumn,
}

impl Mark {
    fn paint(self, painter: &egui::Painter, rect: Rect, color: Color32) {
        let rows = match self {
            Mark::Glyph(icon) => {
                GlyphonLabel::icon(icon, color, CHROME_BAND_GLYPH)
                    .build(painter.ctx())
                    .paint_centered(painter, rect.center());
                return;
            }
            Mark::RemoveRow => true,
            Mark::RemoveColumn => false,
        };

        // Phosphor's rows-plus-bottom and columns-plus-right, on its
        // 256-unit grid, with a minus where the plus is
        let unit = CHROME_BAND_GLYPH / 256.0;
        let origin = rect.center() - Vec2::splat(CHROME_BAND_GLYPH / 2.0);
        for bar in [40.0, 112.0] {
            let (min, size) = (egui::vec2(32.0, bar), egui::vec2(192.0, 56.0));
            let (min, size) = if rows { (min, size) } else { (min.yx(), size.yx()) };
            let bar = Rect::from_min_size(origin + min * unit, size * unit);
            let stroke = Stroke::new(16.0 * unit, color);
            painter.rect_stroke(bar, 16.0 * unit, stroke, StrokeKind::Inside);
        }
        let minus = if rows { egui::vec2(96.0, 208.0) } else { egui::vec2(184.0, 120.0) };
        let minus = Rect::from_min_size(origin + minus * unit, egui::vec2(64.0, 16.0) * unit);
        painter.rect_filled(minus, 8.0 * unit, color);
    }
}

/// The table set in toolbar groups: each tool's mark and tooltip. The first
/// group stands in for keys a touch keyboard lacks.
const TABLE_TOOLS: &[&[(MarkdownToolbarAction, Mark, &str)]] = {
    use Mark::Glyph;
    use MarkdownToolbarAction::*;
    &[
        &[
            (PreviousCell, Glyph(phosphor::ARROW_LINE_LEFT), "Previous cell"),
            (NextCell, Glyph(phosphor::ARROW_LINE_RIGHT), "Next cell"),
            (NextRow, Glyph(phosphor::KEY_RETURN), "Next row"),
        ],
        &[
            (RowAbove, Glyph(phosphor::ROWS_PLUS_TOP), "Insert row above"),
            (RowBelow, Glyph(phosphor::ROWS_PLUS_BOTTOM), "Insert row below"),
            (ColumnLeft, Glyph(phosphor::COLUMNS_PLUS_LEFT), "Insert column left"),
            (ColumnRight, Glyph(phosphor::COLUMNS_PLUS_RIGHT), "Insert column right"),
        ],
        &[
            (DeleteRow, Mark::RemoveRow, "Delete row"),
            (DeleteColumn, Mark::RemoveColumn, "Delete column"),
        ],
        &[
            (AlignLeft, Glyph(phosphor::TEXT_ALIGN_LEFT), "Align left"),
            (AlignCenter, Glyph(phosphor::TEXT_ALIGN_CENTER), "Align center"),
            (AlignRight, Glyph(phosphor::TEXT_ALIGN_RIGHT), "Align right"),
        ],
    ]
};

/// A table tool's button. One that would do nothing shows muted.
fn toolbar_table_tool(
    ui: &mut Ui, t: &crate::style::Theme, tool: TableTool, menu_open: bool,
) -> bool {
    let mark = TABLE_TOOLS
        .iter()
        .flat_map(|tools| tools.iter())
        .find(|(action, ..)| *action == tool.action)
        .map(|&(_, mark, _)| mark)
        .expect("a table tool");
    let tip = tool.tip;
    let hit = control_height();
    if !tool.enabled {
        let (rect, r) = ui.allocate_exact_size(Vec2::splat(hit), egui::Sense::hover());
        mark.paint(ui.painter(), rect, t.neutral());
        tip_text(ui.ctx(), &r, tip);
        return false;
    }
    let applied = tool.applied && !menu_open;
    let r = icon_button_mark(ui, t, applied, t.neutral_bg(), hit, |painter, rect, color| {
        mark.paint(painter, rect, color)
    });
    tip_text(ui.ctx(), &r, tip);
    !menu_open && r.clicked()
}

pub struct Toolbar {
    pub menu_open: bool,
    heading_last_click_at: Instant,
    /// Whether the table set was shown last frame: entering or leaving a
    /// table scrolls the toolbar back to its start.
    in_table: bool,
    /// The size picker under the insert-table button, while open.
    pub table_picker_open: bool,
    /// The picker's grid as last painted, for a test to click in.
    pub table_picker_grid: Option<Rect>,
    /// Floating `SM4` selection menu: active sub-dropdown (`Block` or `More`).
    sel_menu_popup: SelectionPopup,
    /// Last selection range for which `sel_menu_popup` was open (auto-closes on change).
    sel_menu_range: Option<(
        lb_rs::model::text::offset_types::Grapheme,
        lb_rs::model::text::offset_types::Grapheme,
    )>,
    /// Last painted pill + dropdown rects for pointer-drag gating.
    pub(crate) sel_menu_rects: Vec<Rect>,
    /// True while a mouse drag started outside the selection menu (suppresses flicker while sweeping).
    sel_menu_dragging: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SelectionPopup {
    #[default]
    None,
    Block,
    More,
}

impl Default for Toolbar {
    fn default() -> Self {
        Self {
            menu_open: false,
            heading_last_click_at: Instant::now(),
            in_table: false,
            table_picker_open: false,
            table_picker_grid: None,
            sel_menu_popup: SelectionPopup::None,
            sel_menu_range: None,
            sel_menu_rects: Vec::new(),
            sel_menu_dragging: false,
        }
    }
}

/// The insert-table picker's grid, in cells.
pub const TABLE_PICKER: (usize, usize) = (10, 8);

/// The size picker by the insert-table button — under it, or on a `phone`
/// over it, where the keyboard is under the toolbar, and sized for a
/// finger: the block of cells up to the one under the pointer lights up,
/// a caption says its size, and a click or a lift inserts a table of it.
/// Any other click, or Escape, puts it away.
fn show_table_picker(
    ui: &mut Ui, t: &crate::style::Theme, anchor: Rect, phone: bool,
) -> (Option<Event>, Option<Rect>, Rect, bool) {
    use crate::style::Space;
    let (columns, rows) = TABLE_PICKER;
    let (cell_side, gap, caption_size, padding) =
        if phone { (22.0, 5.0, 15.0, Space::Sm) } else { (14.0, 4.0, 12.0, Space::Xs) };
    let above = phone;
    let step = cell_side + gap;
    let grid_size = Vec2::new(columns as f32 * step - gap, rows as f32 * step - gap);
    let mut chosen = None;
    let mut grid_rect = None;
    let area = egui::Area::new(egui::Id::unique("md_table_picker"))
        .order(egui::Order::Foreground)
        .pivot(if above { egui::Align2::LEFT_BOTTOM } else { egui::Align2::LEFT_TOP })
        .fixed_pos(if above {
            anchor.left_top() - Vec2::new(0.0, 4.0)
        } else {
            anchor.left_bottom() + Vec2::new(0.0, 4.0)
        })
        .constrain(true)
        .show(ui.ctx(), |ui| {
            crate::style::chrome::canvas_overlay_frame(t, padding).show(ui, |ui| {
                let (rect, resp) = ui.allocate_exact_size(grid_size, egui::Sense::click());
                grid_rect = Some(rect);
                // a lifted finger has no hover position in the frame it clicks
                let pos = resp.interact_pointer_pos().or(resp.hover_pos());
                let picked = pos.map(|pos| {
                    let cell = ((pos - rect.min) / step).floor();
                    (
                        cell.x.clamp(0.0, columns as f32 - 1.0) as usize + 1,
                        cell.y.clamp(0.0, rows as f32 - 1.0) as usize + 1,
                    )
                });
                let painter = ui.painter();
                for row in 0..rows {
                    for column in 0..columns {
                        let min = rect.min + Vec2::new(column as f32 * step, row as f32 * step);
                        let cell = Rect::from_min_size(min, Vec2::splat(cell_side));
                        let lit = picked.is_some_and(|(c, r)| column < c && row < r);
                        let fill = if lit {
                            t.accent().gamma_multiply(0.25)
                        } else {
                            t.neutral_bg_secondary()
                        };
                        let edge = if lit { t.accent() } else { t.neutral_bg_tertiary() };
                        painter.rect_filled(cell, 2.0, fill);
                        painter.rect_stroke(
                            cell,
                            2.0,
                            Stroke::new(1.0_f32, edge),
                            StrokeKind::Inside,
                        );
                    }
                }
                let caption = match picked {
                    Some((c, r)) => format!("{c} × {r}"),
                    None => "Table size".to_string(),
                };
                ui.add_space(gap);
                ui.add(
                    GlyphonLabel::new(&caption, t.neutral_fg_secondary())
                        .font_size(caption_size)
                        .interface(),
                );
                // a finger slid to its size and lifted is no click to egui
                let lifted = ui.input(|i| {
                    i.pointer.any_released() && pos.is_some_and(|pos| rect.contains(pos))
                });
                if resp.clicked() || lifted {
                    if let Some((c, r)) = picked {
                        chosen =
                            Some(Event::Table(TableAction::Insert { columns: c, rows: r - 1 }));
                    }
                }
            });
        });
    let outside = ui.input(|i| {
        let clicked = i.pointer.any_click();
        let pos = i.pointer.interact_pos();
        clicked && pos.is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p))
    });
    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
    (chosen, grid_rect, area.response.rect, outside || escape)
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ToolbarPersistence {
    undo: bool,
    redo: bool,
    heading: bool,
    bold: bool,
    emph: bool,
    code: bool,
    strikethrough: bool,
    highlight: bool,
    underline: bool,
    spoiler: bool,
    subscript: bool,
    superscript: bool,
    ordered_list: bool,
    unordered_list: bool,
    task_list: bool,
    #[serde(default)]
    quote: bool,
    #[serde(default)]
    code_block: bool,
    #[serde(default)]
    rule: bool,
    link: bool,
    image: bool,
    #[serde(default)]
    front_matter: bool,
    indent: bool,
    deindent: bool,
    search: bool,
    #[serde(default)]
    table: bool,
}

impl<'ast> Editor {
    pub fn android_toolbar_state(&mut self) -> MarkdownToolbarState {
        let arena = Arena::new();
        let root = self.edit.renderer.reparse(&arena);
        self.toolbar_state_for(root)
    }

    fn toolbar_state_for(&self, root: &'ast AstNode<'ast>) -> MarkdownToolbarState {
        let selection = self.edit.renderer.buffer.current.selection;
        let mut state = MarkdownToolbarState::default();
        let styles = [
            (MarkdownToolbarAction::Bold, NodeValue::Strong),
            (MarkdownToolbarAction::Italic, NodeValue::Emph),
            (MarkdownToolbarAction::Code, NodeValue::Code(Default::default())),
            (MarkdownToolbarAction::Strikethrough, NodeValue::Strikethrough),
            (MarkdownToolbarAction::Highlight, NodeValue::Highlight),
            (MarkdownToolbarAction::Underline, NodeValue::Underline),
            (MarkdownToolbarAction::Spoiler, NodeValue::SpoileredText),
            (MarkdownToolbarAction::Subscript, NodeValue::Subscript),
            (MarkdownToolbarAction::Superscript, NodeValue::Superscript),
            (MarkdownToolbarAction::Link, NodeValue::Link(Default::default())),
            (MarkdownToolbarAction::Image, NodeValue::Image(Default::default())),
        ];
        for (action, style) in styles {
            if self.edit.inline_styled(root, selection, &style) {
                state.active.push(action);
            }
        }
        for (action, style) in [
            (
                MarkdownToolbarAction::NumberedList,
                NodeValue::List(NodeList { list_type: ListType::Ordered, ..Default::default() }),
            ),
            (
                MarkdownToolbarAction::BulletedList,
                NodeValue::List(NodeList { list_type: ListType::Bullet, ..Default::default() }),
            ),
            (
                MarkdownToolbarAction::TaskList,
                NodeValue::List(NodeList {
                    list_type: ListType::Bullet,
                    is_task_list: true,
                    ..Default::default()
                }),
            ),
            (MarkdownToolbarAction::Quote, NodeValue::BlockQuote),
        ] {
            if self.edit.unapply_block(root, &style) {
                state.active.push(action);
            }
        }
        for node in root.descendants() {
            if let NodeValue::Heading(heading) = &node.data.borrow().value {
                if self
                    .edit
                    .renderer
                    .node_range(node)
                    .contains_range(&selection, true, true)
                {
                    state.active.push(MarkdownToolbarAction::Heading);
                    state.heading_level = Some(heading.level);
                    break;
                }
            }
        }
        for tool in self.table_tools().into_iter().flatten().flatten() {
            state.in_table = true;
            if tool.applied {
                state.active.push(tool.action);
            }
            if !tool.enabled {
                state.disabled.push(tool.action);
            }
        }
        let position = self.edit.renderer.table_position();
        state.on_header = position.is_some_and(|(_, row, _)| row == 0);
        state
    }

    /// The event a toolbar action stands for.
    pub fn toolbar_action(&mut self, action: MarkdownToolbarAction) -> Event {
        use TableAction::*;

        let style = match action {
            MarkdownToolbarAction::Undo => return Event::Undo,
            MarkdownToolbarAction::Redo => return Event::Redo,
            MarkdownToolbarAction::Heading => {
                let level = if self.toolbar.heading_last_click_at.elapsed() > Duration::from_secs(1)
                {
                    1
                } else {
                    let arena = Arena::new();
                    let root = self.edit.renderer.reparse(&arena);
                    let selection = self.edit.renderer.buffer.current.selection;
                    let current = root
                        .descendants()
                        .find_map(|node| {
                            if let NodeValue::Heading(heading) = &node.data.borrow().value {
                                self.edit
                                    .renderer
                                    .node_range(node)
                                    .contains_range(&selection, true, true)
                                    .then_some(heading.level)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    current.min(5) + 1
                };
                self.toolbar.heading_last_click_at = Instant::now();
                NodeValue::Heading(NodeHeading { level, ..Default::default() })
            }
            MarkdownToolbarAction::Bold => NodeValue::Strong,
            MarkdownToolbarAction::Italic => NodeValue::Emph,
            MarkdownToolbarAction::Code => NodeValue::Code(Default::default()),
            MarkdownToolbarAction::Strikethrough => NodeValue::Strikethrough,
            MarkdownToolbarAction::Highlight => NodeValue::Highlight,
            MarkdownToolbarAction::Underline => NodeValue::Underline,
            MarkdownToolbarAction::Spoiler => NodeValue::SpoileredText,
            MarkdownToolbarAction::Subscript => NodeValue::Subscript,
            MarkdownToolbarAction::Superscript => NodeValue::Superscript,
            MarkdownToolbarAction::NumberedList => {
                NodeValue::List(NodeList { list_type: ListType::Ordered, ..Default::default() })
            }
            MarkdownToolbarAction::BulletedList => {
                NodeValue::List(NodeList { list_type: ListType::Bullet, ..Default::default() })
            }
            MarkdownToolbarAction::TaskList => NodeValue::List(NodeList {
                list_type: ListType::Bullet,
                is_task_list: true,
                ..Default::default()
            }),
            MarkdownToolbarAction::Quote => NodeValue::BlockQuote,
            MarkdownToolbarAction::Link => NodeValue::Link(Default::default()),
            MarkdownToolbarAction::Image => NodeValue::Image(Default::default()),
            MarkdownToolbarAction::Indent | MarkdownToolbarAction::NextCell => {
                return Event::Indent { deindent: false };
            }
            MarkdownToolbarAction::Outdent | MarkdownToolbarAction::PreviousCell => {
                return Event::Indent { deindent: true };
            }
            MarkdownToolbarAction::NextRow => return Event::Newline { shift: false },
            MarkdownToolbarAction::Table => return Event::Table(Insert { columns: 3, rows: 1 }),
            MarkdownToolbarAction::RowAbove => return Event::Table(InsertRow { below: false }),
            MarkdownToolbarAction::RowBelow => return Event::Table(InsertRow { below: true }),
            MarkdownToolbarAction::ColumnLeft => {
                return Event::Table(InsertColumn { right: false });
            }
            MarkdownToolbarAction::ColumnRight => {
                return Event::Table(InsertColumn { right: true });
            }
            MarkdownToolbarAction::DeleteRow => return Event::Table(DeleteRow),
            MarkdownToolbarAction::DeleteColumn => return Event::Table(DeleteColumn),
            MarkdownToolbarAction::MoveRowUp => return Event::Table(MoveRow { down: false }),
            MarkdownToolbarAction::MoveRowDown => return Event::Table(MoveRow { down: true }),
            MarkdownToolbarAction::MoveColumnLeft => {
                return Event::Table(MoveColumn { right: false });
            }
            MarkdownToolbarAction::MoveColumnRight => {
                return Event::Table(MoveColumn { right: true });
            }
            MarkdownToolbarAction::AlignLeft => {
                return self.table_align_event(TableAlignment::Left);
            }
            MarkdownToolbarAction::AlignCenter => {
                return self.table_align_event(TableAlignment::Center);
            }
            MarkdownToolbarAction::AlignRight => {
                return self.table_align_event(TableAlignment::Right);
            }
        };
        Event::ToggleStyle { region: Region::Selection, style }
    }
    pub fn show_toolbar(&mut self, root: &'ast AstNode<'ast>, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let w = ui.available_width();
        let (band, _) = ui.allocate_exact_size(egui::vec2(w, CHROME_BAND_H), egui::Sense::hover());
        let t = ui.ctx().get_lb_theme();
        ui.painter().rect_filled(band, 0.0, t.neutral_bg());
        place_at(ui, band, Layout::left_to_right(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            self.show_toolbar_inner(root, ui);
        });
    }

    /// Computes the toolbar's content width without drawing it.
    pub fn toolbar_width(&self) -> f32 {
        let btn = control_height();
        let sep = 20.; // separator with .spacing(20.)
        let gap = 5.; // explicit add_space(5.) between buttons
        let margin = 10.; // padding on each side

        let persistence = self.persistence.get_markdown().toolbar;
        let is_default = persistence == Default::default();
        let is_ios = cfg!(target_os = "ios");
        let supports_attachments = cfg!(any(target_os = "ios", target_os = "android"));

        // width of a group of n buttons with intra-group spacing + trailing separator
        let group = |n: usize| -> f32 {
            if n > 0 { btn * n as f32 + gap * (n - 1) as f32 + sep } else { 0. }
        };
        let count =
            |flags: &[bool]| -> usize { flags.iter().filter(|&&on| on || is_default).count() };
        // a group with nothing after it
        let last = |n: usize| -> f32 { (group(n) - sep).max(0.) };

        let table_tools = self.table_tools();
        // a table has no place for the block styles
        let block =
            |flags: &[bool]| -> usize { if table_tools.is_some() { 0 } else { count(flags) } };

        let mut w = 2. * margin;

        // search, then the outline on a phone, one group
        let search = is_ios && (persistence.search || is_default);
        let outline = is_ios && self.edit.phone_mode && self.outline_offered;
        w += group(search as usize + outline as usize);

        w += group(count(&[persistence.undo, persistence.redo]));
        for tools in table_tools.iter().flatten() {
            w += group(tools.len());
        }
        w += group(count(&[
            persistence.bold,
            persistence.emph,
            persistence.code,
            persistence.strikethrough,
            persistence.highlight,
            persistence.underline,
            persistence.spoiler,
            persistence.subscript,
            persistence.superscript,
        ]));
        w += group(block(&[
            persistence.heading,
            persistence.ordered_list,
            persistence.unordered_list,
            persistence.task_list,
            persistence.quote,
            persistence.code_block,
            persistence.rule,
            persistence.table,
        ]));

        // link, front matter, and image
        let mut media = 2 * count(&[persistence.link])
            + if markdown_editor::front_matter::FRONT_MATTER_ENABLED {
                count(&[persistence.front_matter])
            } else {
                0
            };
        if (persistence.image || is_default) && supports_attachments {
            media += 1;
        }
        let indents = block(&[persistence.indent, persistence.deindent]);
        w += if indents > 0 { group(media) + last(indents) } else { last(media) };

        w
    }

    /// The toolbar's table set, in groups: what it offers in place of the
    /// block styles while the selection ends in a table. `None` off one.
    pub fn table_tools(&self) -> Option<Vec<Vec<TableTool>>> {
        use MarkdownToolbarAction::*;

        let r = &self.edit.renderer;
        let (table, row, column) = r.table_position()?;
        let alignment = table.delimiter.alignments[column];
        let tool = |action, tip| TableTool {
            action,
            applied: match action {
                AlignLeft => alignment == TableAlignment::Left,
                AlignCenter => alignment == TableAlignment::Center,
                AlignRight => alignment == TableAlignment::Right,
                _ => false,
            },
            enabled: true,
            // the header is the table
            tip: if action == DeleteRow && row == 0 { "Delete table" } else { tip },
        };
        let groups = TABLE_TOOLS.iter().skip(if r.touch_mode { 0 } else { 1 });
        Some(
            groups
                .map(|tools| {
                    tools
                        .iter()
                        .map(|&(action, _, tip)| tool(action, tip))
                        .collect()
                })
                .collect(),
        )
    }

    /// The event for an alignment tool: it sets the alignment of the
    /// selection's column, or takes it away if the column has it.
    fn table_align_event(&self, to: TableAlignment) -> Event {
        let position = self.edit.renderer.table_position();
        let current = position.map(|(table, _, column)| table.delimiter.alignments[column]);
        let to = if current == Some(to) { TableAlignment::None } else { to };
        Event::Table(TableAction::Align(to))
    }

    #[allow(clippy::option_map_unit_fn)] // use of .map() reduces line wrapping, improving readability
    pub fn show_toolbar_inner(&mut self, root: &'ast AstNode<'ast>, ui: &mut Ui) {
        // center the toolbar content horizontally
        let toolbar_w = self.toolbar_width();
        let available = ui.available_width();
        let offset = ((available - toolbar_w) / 2.).max(0.);

        let in_table = self.table_tools().is_some();
        let swapped = mem::replace(&mut self.toolbar.in_table, in_table) != in_table;
        let mut scroll = ScrollArea::horizontal()
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
            .max_height(control_height());
        if swapped {
            scroll = scroll.horizontal_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                let t = ui.ctx().get_lb_theme();
                let menu_open = self.toolbar.menu_open;
                let is_ios = cfg!(target_os = "ios");
                let supports_attachments = cfg!(any(target_os = "ios", target_os = "android"));

                let toolbar_margin = 10.;
                // offset centers the full toolbar_w (including margins);
                // add margin so buttons start after the leading margin
                ui.add_space(offset + toolbar_margin);

                let persistence = self.persistence.get_markdown().toolbar;
                let toolbar_is_default = persistence == Default::default();

                let table_tools = self.table_tools();
                // a table has no place for the block styles
                let in_table = table_tools.is_some();
                let block = |on: bool| (on || toolbar_is_default) && !in_table;
                let indents = block(persistence.indent) || block(persistence.deindent);

                let mut events = Vec::new();

                // search, then the outline on a phone, one group as the
                // floating buttons are
                let search = is_ios && (persistence.search || toolbar_is_default);
                let outline = is_ios && self.edit.phone_mode && self.outline_offered;
                if search {
                    let find_open = self.find.term.is_some();
                    if toolbar_icon(ui, &t, phosphor::SEARCH, find_open, menu_open, "Search") {
                        if find_open {
                            self.find.term = None;
                            self.find.matches.clear();
                            self.find.current_match = None;
                        } else {
                            self.find.open_requested = true;
                        }
                    }
                }
                if outline {
                    if search {
                        ui.add_space(5.);
                    }
                    let (clicked, rect) = toolbar_icon_at(
                        ui,
                        &t,
                        phosphor::INFO,
                        self.outline.is_open(),
                        menu_open,
                        "Outline",
                    );
                    if clicked {
                        self.outline.toggle();
                    }
                    self.edit
                        .renderer
                        .touch_targets
                        .push((rect, crate::tab::markdown_editor::TouchTarget::Popup));
                }
                if search || outline {
                    add_seperator(ui);
                }

                let mut any_undo_redo = false;
                if persistence.undo || toolbar_is_default {
                    if toolbar_icon(
                        ui,
                        &t,
                        phosphor::ARROW_COUNTER_CLOCKWISE,
                        false,
                        menu_open,
                        "Undo",
                    ) {
                        events.push(Event::Undo);
                    }
                    any_undo_redo = true;
                }
                if persistence.redo || toolbar_is_default {
                    if any_undo_redo {
                        ui.add_space(5.);
                    }
                    if toolbar_icon(ui, &t, phosphor::ARROW_CLOCKWISE, false, menu_open, "Redo") {
                        events.push(Event::Redo);
                    }
                    any_undo_redo = true;
                }
                if any_undo_redo {
                    add_seperator(ui);
                }

                for tools in table_tools.into_iter().flatten() {
                    for (i, tool) in tools.into_iter().enumerate() {
                        if i > 0 {
                            ui.add_space(5.);
                        }
                        if toolbar_table_tool(ui, &t, tool, menu_open) {
                            events.push(self.toolbar_action(tool.action));
                        }
                    }
                    add_seperator(ui);
                }

                let mut any_style = false;
                if persistence.bold || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::TEXT_B, NodeValue::Strong, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.emph || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::TEXT_ITALIC, NodeValue::Emph, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.code || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::CODE, NodeValue::Code(Default::default()), root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.strikethrough || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::TEXT_STRIKETHROUGH, NodeValue::Strikethrough, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.highlight || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::HIGHLIGHTER, NodeValue::Highlight, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.underline || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::TEXT_UNDERLINE, NodeValue::Underline, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.spoiler || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::EYE_SLASH, NodeValue::SpoileredText, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.subscript || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::TEXT_SUBSCRIPT, NodeValue::Subscript, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if persistence.superscript || toolbar_is_default {
                    if any_style {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::TEXT_SUPERSCRIPT, NodeValue::Superscript, root, ui)
                        .map(|e| events.push(e));
                    any_style = true;
                }
                if any_style {
                    add_seperator(ui);
                }

                let mut any_list = false;
                if block(persistence.heading) {
                    self.heading_button(root, ui).map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.ordered_list) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    self.style(
                        phosphor::LIST_NUMBERS,
                        NodeValue::List(NodeList {
                            list_type: ListType::Ordered,
                            ..Default::default()
                        }),
                        root,
                        ui,
                    )
                    .map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.unordered_list) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    self.style(
                        phosphor::LIST_BULLETS,
                        NodeValue::List(NodeList {
                            list_type: ListType::Bullet,
                            ..Default::default()
                        }),
                        root,
                        ui,
                    )
                    .map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.task_list) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    self.style(
                        phosphor::CHECK_SQUARE,
                        NodeValue::List(NodeList {
                            list_type: ListType::Bullet,
                            is_task_list: true,
                            ..Default::default()
                        }),
                        root,
                        ui,
                    )
                    .map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.quote) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    self.style(phosphor::QUOTES, NodeValue::BlockQuote, root, ui)
                        .map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.code_block) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    self.style(
                        phosphor::CODE_BLOCK,
                        NodeValue::CodeBlock(Default::default()),
                        root,
                        ui,
                    )
                    .map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.rule) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    self.style(
                        phosphor::ARROWS_OUT_LINE_VERTICAL,
                        NodeValue::ThematicBreak,
                        root,
                        ui,
                    )
                    .map(|e| events.push(e));
                    any_list = true;
                }
                if block(persistence.table) {
                    if any_list {
                        ui.add_space(5.);
                    }
                    let open = self.toolbar.table_picker_open;
                    let r = icon_button_glyph(
                        ui,
                        &t,
                        phosphor::TABLE,
                        open && !menu_open,
                        t.neutral_bg(),
                        control_height(),
                        CHROME_BAND_GLYPH,
                    );
                    tip_text(ui.ctx(), &r, "Table");
                    if !menu_open && r.clicked() {
                        self.toolbar.table_picker_open = !open;
                    }
                    if self.toolbar.table_picker_open && !menu_open {
                        let phone = self.edit.phone_mode;
                        let (chosen, grid, rect, close) = show_table_picker(ui, &t, r.rect, phone);
                        self.toolbar.table_picker_grid = grid;
                        // its touches stay with egui, not the iOS text page
                        self.edit
                            .renderer
                            .touch_targets
                            .push((rect, TouchTarget::Popup));
                        let caret = self.edit.renderer.buffer.current.selection.1;
                        let caret = self.edit.cursor_line(caret);
                        self.next_resp.caret_covered |= caret.is_some_and(|[top, bottom]| {
                            rect.intersects(Rect::from_two_pos(top, bottom))
                        });
                        if chosen.is_some() || close {
                            self.toolbar.table_picker_open = false;
                        }
                        events.extend(chosen);
                    } else {
                        self.toolbar.table_picker_grid = None;
                    }
                    any_list = true;
                }
                if any_list {
                    add_seperator(ui);
                }

                let mut any_media = false;
                if persistence.link || toolbar_is_default {
                    self.style(phosphor::LINK, NodeValue::Link(Default::default()), root, ui)
                        .map(|e| events.push(e));
                    ui.add_space(5.);
                    self.style(phosphor::IMAGE, NodeValue::Image(Default::default()), root, ui)
                        .map(|e| events.push(e));
                    any_media = true;
                }
                if markdown_editor::front_matter::FRONT_MATTER_ENABLED
                    && (persistence.front_matter || toolbar_is_default)
                {
                    if any_media {
                        ui.add_space(5.);
                    }
                    let in_block = self.edit.in_front_matter();
                    if toolbar_icon(ui, &t, phosphor::TAG, in_block, menu_open, "Add Property") {
                        events.push(Event::FrontMatter(FrontMatterAction::Add));
                    }
                    any_media = true;
                }
                if (persistence.image || toolbar_is_default) && supports_attachments {
                    if any_media {
                        ui.add_space(5.);
                    }
                    // Accent only when the cursor is inside an image, matching link.
                    let applied = self.edit.inline_styled(
                        root,
                        self.edit.renderer.buffer.current.selection,
                        &NodeValue::Image(Default::default()),
                    );
                    let tooltip =
                        if cfg!(target_os = "android") { "Insert photo" } else { "Camera" };
                    if toolbar_icon(ui, &t, phosphor::CAMERA, applied, menu_open, tooltip) {
                        events.push(Event::Camera);
                    }
                    any_media = true;
                }
                if any_media && (indents || self.edit.phone_mode) {
                    add_seperator(ui);
                }

                let mut any_indent = false;
                if block(persistence.indent) {
                    if toolbar_icon(ui, &t, phosphor::TEXT_INDENT, false, menu_open, "Indent") {
                        events.push(Event::Indent { deindent: false });
                    }
                    any_indent = true;
                }
                if block(persistence.deindent) {
                    if any_indent {
                        ui.add_space(5.);
                    }
                    if toolbar_icon(ui, &t, phosphor::TEXT_OUTDENT, false, menu_open, "De-indent") {
                        events.push(Event::Indent { deindent: true });
                    }
                    any_indent = true;
                }

                if self.edit.phone_mode {
                    if any_indent {
                        add_seperator(ui);
                    }

                    // fill remaining space
                    const MENU_TOGGLE_SPACE: f32 = 40.;
                    if ui.available_width() > MENU_TOGGLE_SPACE {
                        ui.add_space(ui.available_width() - MENU_TOGGLE_SPACE);
                    }

                    let chevron = if self.toolbar.menu_open {
                        phosphor::CARET_DOWN
                    } else {
                        phosphor::CARET_UP
                    };
                    if toolbar_icon(
                        ui,
                        &t,
                        chevron,
                        self.toolbar.menu_open,
                        false,
                        "Toolbar Settings",
                    ) {
                        self.toolbar.menu_open = !self.toolbar.menu_open;
                        ui.ctx().set_virtual_keyboard_shown(false);
                    }
                    ui.add_space(5.);
                }

                ui.add_space(toolbar_margin);
                ui.add_space(ui.available_width());

                for event in events {
                    ui.ctx().push_markdown_event(event);
                    if self.edit.phone_mode {
                        // bottom toolbar painted after editor events processed
                        ui.ctx().request_repaint();
                    }
                }
            })
        });
    }

    fn heading_button(&mut self, root: &'ast AstNode<'ast>, ui: &mut Ui) -> Option<Event> {
        let mut current_heading_level = 0;
        let mut applied = false;

        for node in root.descendants() {
            if let NodeValue::Heading(NodeHeading { level, .. }) = &node.data.borrow().value {
                if self.edit.renderer.node_range(node).contains_range(
                    &self.edit.renderer.buffer.current.selection,
                    true,
                    true,
                ) {
                    current_heading_level = *level;
                    applied = true;
                    break;
                }
            }
        }

        let level = if self.toolbar.heading_last_click_at.elapsed() > Duration::from_secs(1) {
            1
        } else {
            current_heading_level.min(5) + 1
        };
        let style = NodeValue::Heading(NodeHeading { level, ..Default::default() });

        let t = ui.ctx().get_lb_theme();
        if toolbar_icon(ui, &t, phosphor::TEXT_H_ONE, applied, self.toolbar.menu_open, style.name())
        {
            self.toolbar.heading_last_click_at = Instant::now();
            Some(Event::ToggleStyle { region: Region::Selection, style })
        } else {
            None
        }
    }

    fn style(
        &self, icon: &'static str, style: NodeValue, root: &'ast AstNode<'ast>, ui: &mut Ui,
    ) -> Option<Event> {
        let applied = if style.is_inline() {
            self.edit
                .inline_styled(root, self.edit.renderer.buffer.current.selection, &style)
        } else {
            self.edit.unapply_block(root, &style)
        };

        self.button(icon, style, applied, ui)
    }

    fn button(
        &self, icon: &'static str, style: NodeValue, applied: bool, ui: &mut Ui,
    ) -> Option<Event> {
        let t = ui.ctx().get_lb_theme();
        if toolbar_icon(ui, &t, icon, applied, self.toolbar.menu_open, style.name()) {
            Some(Event::ToggleStyle { region: Region::Selection, style })
        } else {
            None
        }
    }

    pub fn show_toolbar_menu(&mut self, ui: &mut Ui) {
        let margin: Margin =
            if cfg!(target_os = "android") { Margin::symmetric(0, 60) } else { Margin::ZERO };
        ScrollArea::vertical()
            .scroll_source(ScrollSource::ALL)
            .id_salt("toolbar_settings")
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.vertical_centered_justified(|ui| {
                    Frame::canvas(ui.style())
                        .inner_margin(margin)
                        .stroke(Stroke::NONE)
                        .fill(self.edit.renderer.ctx.get_lb_theme().neutral_bg())
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);

                            let is_android = cfg!(target_os = "android");
                            let is_ios = cfg!(target_os = "ios");
                            let supports_attachments = is_ios || is_android;

                            let persistence = self.persistence.get_markdown().toolbar;

                            let scroll_view_height = ui.max_rect().height();
                            ui.allocate_space(Vec2 { x: ui.available_width(), y: 0. });
                            let padding = (ui.available_width() - self.edit.renderer.width) / 2.;

                            let mut top_left =
                                ui.max_rect().min + (padding + MENU_MARGIN) * Vec2::X;
                            let md_width = self.edit.renderer.width - 2. * MENU_MARGIN;

                            // store values
                            let source_lines =
                                mem::take(&mut self.edit.renderer.bounds.source_lines);
                            let buffer = mem::take(&mut self.edit.renderer.buffer);
                            let inline_paragraphs =
                                mem::take(&mut self.edit.renderer.bounds.inline_paragraphs);

                            let fragments = mem::take(&mut self.edit.renderer.fragments);
                            let wrap_lines = mem::take(&mut self.edit.renderer.bounds.wrap_lines);
                            let touch_targets = mem::take(&mut self.edit.renderer.touch_targets);

                            // menu labels: force blue links + plain image-link text
                            let link_resolver =
                                mem::replace(&mut self.edit.renderer.link_resolver, Box::new(()));
                            self.edit.renderer.disable_images = true;

                            // labels are static exemplars — never reveal syntax
                            // at the editor's (unrelated) selection offsets
                            let reveal_selection =
                                mem::take(&mut self.edit.renderer.reveal_selection);

                            self.edit.renderer.layout_cache.clear();

                            // page title
                            ui.add_space(MENU_SPACE);
                            top_left.y += MENU_SPACE;

                            ui.vertical_centered(|ui| {
                                let title = "Show / Hide Toolbar Buttons";
                                ui.add(
                                    GlyphonLabel::new_rich(
                                        vec![(title, true)],
                                        ui.visuals().text_color(),
                                    )
                                    .font_size(16.0)
                                    .interface(),
                                )
                            });
                            top_left.y += ui.text_style_height(&egui::TextStyle::Heading)
                                + ui.spacing().item_spacing.y;

                            ui.add_space(MENU_SPACE);
                            top_left.y += MENU_SPACE;

                            if !is_android {
                                // search
                                if self
                                    .menu_toggle(
                                        ui,
                                        top_left,
                                        md_width,
                                        "Search",
                                        phosphor::SEARCH,
                                        persistence.search,
                                    )
                                    .clicked()
                                {
                                    let mut persistence = self.persistence.data.write().unwrap();
                                    let persistence = &mut persistence.markdown.toolbar;
                                    persistence.search ^= true;
                                    self.persistence.write_to_file();
                                }
                                top_left.y += self.menu_toggle_height("Search");

                                Separator::default().spacing(MENU_SPACE).ui(ui);
                                top_left.y += MENU_SPACE;
                            }

                            // undo / redo
                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "Undo",
                                    phosphor::ARROW_COUNTER_CLOCKWISE,
                                    persistence.undo,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.undo ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("Undo");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "Redo",
                                    phosphor::ARROW_CLOCKWISE,
                                    persistence.redo,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.redo ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("Redo");

                            Separator::default().spacing(MENU_SPACE).ui(ui);
                            top_left.y += MENU_SPACE;

                            // styles
                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "**Bold**",
                                    phosphor::TEXT_B,
                                    persistence.bold,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.bold ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("**Bold**");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "*Italic*",
                                    phosphor::TEXT_ITALIC,
                                    persistence.emph,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.emph ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("*Italic*");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "`Code`",
                                    phosphor::CODE,
                                    persistence.code,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.code ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("`Code`");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "~~Strikethrough~~",
                                    phosphor::TEXT_STRIKETHROUGH,
                                    persistence.strikethrough,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.strikethrough ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("~~Strikethrough~~");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "==Highlight==",
                                    phosphor::HIGHLIGHTER,
                                    persistence.highlight,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.highlight ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("==Highlight==");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "__Underline__",
                                    phosphor::TEXT_UNDERLINE,
                                    persistence.underline,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.underline ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("__Underline__");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "||Spoiler||",
                                    phosphor::EYE_SLASH,
                                    persistence.spoiler,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.spoiler ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("||Spoiler||");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "~Subscript~",
                                    phosphor::TEXT_SUBSCRIPT,
                                    persistence.subscript,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.subscript ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("~Subscript~");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "^Superscript^",
                                    phosphor::TEXT_SUPERSCRIPT,
                                    persistence.superscript,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.superscript ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("^Superscript^");

                            Separator::default().spacing(MENU_SPACE).ui(ui);
                            top_left.y += MENU_SPACE;

                            // blocks
                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "### Heading",
                                    phosphor::TEXT_H_ONE,
                                    persistence.heading,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.heading ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("### Heading");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "1. Ordered List",
                                    phosphor::LIST_NUMBERS,
                                    persistence.ordered_list,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.ordered_list ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("1. Ordered List");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "- Unordered List",
                                    phosphor::LIST_BULLETS,
                                    persistence.unordered_list,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.unordered_list ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("- Unordered List");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "- [ ] Task List",
                                    phosphor::CHECK_SQUARE,
                                    persistence.task_list,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.task_list ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("- [ ] Task List");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "> Quote",
                                    phosphor::QUOTES,
                                    persistence.quote,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.quote ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("> Quote");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "``` Code Block",
                                    phosphor::CODE_BLOCK,
                                    persistence.code_block,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.code_block ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("``` Code Block");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "--- Divider",
                                    phosphor::ARROWS_OUT_LINE_VERTICAL,
                                    persistence.rule,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.rule ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("--- Divider");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "Table",
                                    phosphor::TABLE,
                                    persistence.table,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.table ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("Table");

                            Separator::default().spacing(MENU_SPACE).ui(ui);
                            top_left.y += MENU_SPACE;

                            // media
                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "[Link](url)",
                                    phosphor::LINK,
                                    persistence.link,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.link ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("[Link](url)");

                            if markdown_editor::front_matter::FRONT_MATTER_ENABLED {
                                if self
                                    .menu_toggle(
                                        ui,
                                        top_left,
                                        md_width,
                                        "Property",
                                        phosphor::TAG,
                                        persistence.front_matter,
                                    )
                                    .clicked()
                                {
                                    let mut persistence = self.persistence.data.write().unwrap();
                                    let persistence = &mut persistence.markdown.toolbar;
                                    persistence.front_matter ^= true;
                                    self.persistence.write_to_file();
                                }
                                top_left.y += self.menu_toggle_height("Property");
                            }

                            if supports_attachments {
                                if self
                                    .menu_toggle(
                                        ui,
                                        top_left,
                                        md_width,
                                        "![Image](url)",
                                        phosphor::CAMERA,
                                        persistence.image,
                                    )
                                    .clicked()
                                {
                                    let mut persistence = self.persistence.data.write().unwrap();
                                    let persistence = &mut persistence.markdown.toolbar;
                                    persistence.image ^= true;
                                    self.persistence.write_to_file();
                                }
                                top_left.y += self.menu_toggle_height("![Image](url)");
                            }

                            Separator::default().spacing(MENU_SPACE).ui(ui);
                            top_left.y += MENU_SPACE;

                            // indent
                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "Indent",
                                    phosphor::TEXT_INDENT,
                                    persistence.indent,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.indent ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("Indent");

                            if self
                                .menu_toggle(
                                    ui,
                                    top_left,
                                    md_width,
                                    "De-indent",
                                    phosphor::TEXT_OUTDENT,
                                    persistence.deindent,
                                )
                                .clicked()
                            {
                                let mut persistence = self.persistence.data.write().unwrap();
                                let persistence = &mut persistence.markdown.toolbar;
                                persistence.deindent ^= true;
                                self.persistence.write_to_file();
                            }
                            top_left.y += self.menu_toggle_height("De-indent");

                            // fill remaining space
                            let cumulative_height = top_left.y - ui.max_rect().min.y;
                            let height = if cumulative_height < scroll_view_height {
                                scroll_view_height - cumulative_height
                            } else {
                                0.
                            };
                            let rect = Rect::from_min_size(
                                top_left,
                                Vec2::new(self.edit.renderer.width, height),
                            );

                            ui.advance_cursor_after_rect(rect);

                            // submit shaped text — `MdEdit::show` (which
                            // normally drains text_areas) doesn't run while
                            // the menu is open
                            let text_areas = mem::take(&mut self.edit.renderer.text_areas);
                            if !text_areas.is_empty() {
                                crate::paint_text(ui.painter(), ui.clip_rect(), text_areas);
                            }

                            // restore stored values
                            self.edit.renderer.buffer = buffer;
                            self.edit.renderer.bounds.source_lines = source_lines;
                            self.edit.renderer.bounds.inline_paragraphs = inline_paragraphs;
                            self.edit.renderer.calc_words();

                            self.edit.renderer.fragments = fragments;
                            self.edit.renderer.bounds.wrap_lines = wrap_lines;
                            self.edit.renderer.touch_targets = touch_targets;

                            self.edit.renderer.link_resolver = link_resolver;
                            self.edit.renderer.disable_images = false;
                            self.edit.renderer.reveal_selection = reveal_selection;
                        });
                });
            });
    }

    pub fn menu_toggle_height(&mut self, md: &str) -> f32 {
        let md_height = self.markdown_label_height(md);
        md_height.max(40.)
    }

    pub fn menu_toggle(
        &mut self, ui: &mut Ui, top_left: Pos2, width: f32, md: &str, icon: &'static str, on: bool,
    ) -> Response {
        let md_height = self.markdown_label_height(md);
        let height = md_height.max(40.);

        let margin = (height - md_height) / 2.;
        let md_top_left = top_left + margin * Vec2::Y;
        self.markdown_label(ui, md_top_left, width, md);

        let padding = (ui.max_rect().width() - width) / 2.;
        let t = ui.ctx().get_lb_theme();
        let resp = ui.allocate_ui_with_layout(
            Vec2::new(width, height),
            Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.add_space(padding);
                let r = icon_button_glyph(
                    ui,
                    &t,
                    icon,
                    on,
                    t.neutral_bg(),
                    control_height(),
                    CHROME_BAND_GLYPH,
                );
                tip_text(ui.ctx(), &r, md);
                r
            },
        );

        resp.inner
    }

    pub fn markdown_label_height(&mut self, md: &str) -> f32 {
        self.edit.renderer.buffer = md.into();

        // place cursor (affects capture)
        self.edit.renderer.buffer.queue(
            vec![Operation::Select(
                self.edit
                    .renderer
                    .buffer
                    .current
                    .segs
                    .last_cursor_position()
                    .into_range(),
            )],
            self.edit.renderer.now(),
        );
        self.edit.renderer.buffer.update();

        // parse
        let arena = comrak::Arena::new();
        let options = MdRender::comrak_options();
        let text_with_newline = self.edit.renderer.buffer.current.text.to_string() + "\n";
        let root = comrak::parse_document(&arena, &text_with_newline, &options);

        // pre-render work
        self.edit.renderer.calc_source_lines();
        self.edit.renderer.calc_fold_bounds(root);
        self.edit.renderer.calc_atom_bounds(root);
        self.edit.renderer.populate_hidden_by_fold(root);
        self.edit.renderer.compute_bounds(root);
        self.edit.renderer.bounds.inline_paragraphs.sort();
        self.edit.renderer.calc_words();

        let height = self.edit.renderer.height(root);

        self.edit.renderer.layout_cache.clear();

        height
    }

    pub fn markdown_label(&mut self, ui: &mut Ui, top_left: Pos2, width: f32, md: &str) {
        self.edit.renderer.buffer = md.into();

        // place cursor (affects capture)
        self.edit.renderer.buffer.queue(
            vec![Operation::Select(
                self.edit
                    .renderer
                    .buffer
                    .current
                    .segs
                    .last_cursor_position()
                    .into_range(),
            )],
            self.edit.renderer.now(),
        );
        self.edit.renderer.buffer.update();

        // parse
        let arena = comrak::Arena::new();
        let options = MdRender::comrak_options();
        let text_with_newline = self.edit.renderer.buffer.current.text.to_string() + "\n";
        let root = comrak::parse_document(&arena, &text_with_newline, &options);

        // pre-render work
        self.edit.renderer.calc_source_lines();
        self.edit.renderer.calc_fold_bounds(root);
        self.edit.renderer.calc_atom_bounds(root);
        self.edit.renderer.populate_hidden_by_fold(root);
        self.edit.renderer.compute_bounds(root);
        self.edit.renderer.bounds.inline_paragraphs.sort();
        self.edit.renderer.calc_words();

        let height = self.edit.renderer.height(root);
        let rect = Rect::from_min_size(top_left, Vec2::new(width, height));

        self.edit.renderer.show_block(
            &mut ui.new_child(UiBuilder::new().max_rect(rect).layout(*ui.layout())),
            root,
            top_left,
        );

        self.edit.renderer.layout_cache.clear();
    }
}

fn add_seperator(ui: &mut Ui) {
    let t = ui.ctx().get_lb_theme();
    // Fixed to the icon row. Stock Separator in a horizontal layout uses
    // available_height (the leftover editor), which stretched the strip.
    let hit = control_height();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(20.0, hit), egui::Sense::hover());
    let h = hit * 0.7;
    ui.painter().vline(
        rect.center().x,
        rect.center().y - h / 2.0..=rect.center().y + h / 2.0,
        Stroke::new(STROKE_HAIRLINE, t.neutral()),
    );
}

impl Editor {
    /// Floating desktop selection menu (`SM4`): appears above non-empty Markdown
    /// text selections with a block-style switcher (`Text / H1–H3 / Lists / Quote`)
    /// that automatically adapts to table alignment/row controls inside tables,
    /// core inline styles with live shortcut tooltips, and `•••` overflow.
    pub fn show_selection_menu<'a>(
        &mut self, ui: &mut Ui, root: &'a AstNode<'a>, canvas_rect: Rect,
    ) {
        self.comment_requested_range = None;
        let editor_focused = ui.ctx().memory(|m| m.has_focus(self.id()));
        let r = &self.edit.renderer;
        let eligible = !r.touch_mode
            && !r.readonly
            && !self.embedded
            && !self.in_preview
            && !self.suppress_selection_toolbar
            && r.interactive
            && r.kind == markdown_editor::Syntax::Markdown
            && editor_focused
            && !crate::style::context_menu::is_any_open(ui.ctx());

        let selection = r.buffer.current.selection;
        let has_selection = eligible && selection.0 != selection.1;

        // Track pointer drags that originate outside the floating pill so sweeping
        // a new selection never flashes the menu underneath the cursor.
        let (primary_pressed, primary_down, pointer_pos) = ui.ctx().input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.interact_pos().or(i.pointer.hover_pos()),
            )
        });
        let on_menu = pointer_pos
            .is_some_and(|p| self.toolbar.sel_menu_rects.iter().any(|r| r.contains(p)));
        if primary_pressed && !on_menu {
            self.toolbar.sel_menu_dragging = true;
            self.toolbar.sel_menu_popup = SelectionPopup::None;
        }
        if !primary_down {
            self.toolbar.sel_menu_dragging = false;
        }

        if !has_selection || self.toolbar.sel_menu_dragging {
            self.toolbar.sel_menu_popup = SelectionPopup::None;
            self.toolbar.sel_menu_range = None;
            self.toolbar.sel_menu_rects.clear();
            return;
        }

        if self.toolbar.sel_menu_range != Some(selection) {
            self.toolbar.sel_menu_popup = SelectionPopup::None;
            self.toolbar.sel_menu_range = Some(selection);
        }

        if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.toolbar.sel_menu_popup != SelectionPopup::None {
                ui.ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            }
            self.toolbar.sel_menu_popup = SelectionPopup::None;
            return;
        }

        let sel_rects = self.edit.selection_rects(selection);
        let visible_rects: Vec<Rect> = sel_rects
            .into_iter()
            .filter_map(|r| {
                let inter = r.intersect(canvas_rect);
                (inter.width() > 0.0 && inter.height() > 0.0).then_some(inter)
            })
            .collect();
        if visible_rects.is_empty() {
            self.toolbar.sel_menu_rects.clear();
            return;
        }

        let first_line = visible_rects[0];
        let mut union = first_line;
        for r in &visible_rects[1..] {
            union = union.union(*r);
        }

        let state = self.toolbar_state_for(root);
        let t = ui.ctx().get_lb_theme();
        let cmd_sym = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };

        let active_has = |a: MarkdownToolbarAction| state.active.contains(&a);
        let current_block_label = if let Some(lvl) = state.heading_level {
            match lvl {
                1 => "H1",
                2 => "H2",
                3 => "H3",
                4 => "H4",
                5 => "H5",
                _ => "H6",
            }
        } else if active_has(MarkdownToolbarAction::TaskList) {
            "Tasks"
        } else if active_has(MarkdownToolbarAction::BulletedList) {
            "List"
        } else if active_has(MarkdownToolbarAction::NumberedList) {
            "1. List"
        } else if active_has(MarkdownToolbarAction::Quote) {
            "Quote"
        } else {
            "Text"
        };

        let pill_h = 40.0;
        let est_w = if state.in_table { 520.0 } else { 464.0 };
        let anchor_cx = first_line.center().x;
        let desired_x = (anchor_cx - est_w * 0.5).clamp(
            canvas_rect.left() + 8.0,
            (canvas_rect.right() - est_w - 8.0).max(canvas_rect.left() + 8.0),
        );
        let above_y = union.top() - pill_h - 8.0;
        let place_above = above_y >= canvas_rect.top() + 6.0;
        let pill_y = if place_above {
            above_y
        } else {
            (union.bottom() + 8.0).min(canvas_rect.bottom() - pill_h - 6.0)
        };

        let mut events: Vec<Event> = Vec::new();
        let mut block_anchor: Option<Rect> = None;
        let mut more_anchor: Option<Rect> = None;
        self.toolbar.sel_menu_rects.clear();

        let pill_id = egui::Id::unique(("md_selection_menu", self.id()));
        let pill_area = egui::Area::new(pill_id)
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(desired_x, pill_y))
            .constrain(true)
            .fade_in(false)
            .show(ui.ctx(), |ui| {
                let frame = Frame::new()
                    .fill(t.neutral_bg_secondary())
                    .stroke(Stroke::new(1.0, t.neutral_bg_tertiary()))
                    .corner_radius(crate::style::Radius::Control.corner())
                    .shadow(crate::style::pin_shadow(&t))
                    .inner_margin(Margin::symmetric(6, 5));
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(3.0, 0.0);

                        if state.in_table {
                            let table_btns = [
                                (MarkdownToolbarAction::AlignLeft, phosphor::TEXT_ALIGN_LEFT, "Align left"),
                                (MarkdownToolbarAction::AlignCenter, phosphor::TEXT_ALIGN_CENTER, "Align center"),
                                (MarkdownToolbarAction::AlignRight, phosphor::TEXT_ALIGN_RIGHT, "Align right"),
                                (MarkdownToolbarAction::RowBelow, phosphor::ROWS_PLUS_BOTTOM, "Insert row below"),
                                (MarkdownToolbarAction::ColumnRight, phosphor::COLUMNS_PLUS_RIGHT, "Insert column right"),
                            ];
                            for (act, glyph, tip) in table_btns {
                                let applied = active_has(act);
                                let disabled = state.disabled.contains(&act);
                                if !disabled && sel_menu_icon_btn(ui, &t, glyph, applied, tip) {
                                    events.push(self.toolbar_action(act));
                                }
                            }
                        } else {
                            let block_open = self.toolbar.sel_menu_popup == SelectionPopup::Block;
                            let resp = sel_menu_dropdown_btn(
                                ui,
                                &t,
                                current_block_label,
                                block_open,
                                "Paragraph & block style",
                            );
                            block_anchor = Some(resp.rect);
                            if resp.clicked() {
                                self.toolbar.sel_menu_popup = if block_open {
                                    SelectionPopup::None
                                } else {
                                    SelectionPopup::Block
                                };
                            }
                        }

                        sel_menu_divider(ui, &t);

                        let bold_tip = format!("Bold · {cmd_sym}B");
                        let italic_tip = format!("Italic · {cmd_sym}I");
                        let under_tip = format!("Underline · {cmd_sym}U");
                        let code_tip = format!("Inline code · {cmd_sym}E");
                        let cmd_shift_sym = if cfg!(target_os = "macos") { "⇧⌘" } else { "Ctrl+Shift+" };
                        let link_tip = format!("Link · {cmd_shift_sym}K");

                        let core_styles: [(&str, MarkdownToolbarAction, NodeValue, &str); 5] = [
                            (phosphor::TEXT_B, MarkdownToolbarAction::Bold, NodeValue::Strong, &bold_tip),
                            (phosphor::TEXT_ITALIC, MarkdownToolbarAction::Italic, NodeValue::Emph, &italic_tip),
                            (phosphor::TEXT_UNDERLINE, MarkdownToolbarAction::Underline, NodeValue::Underline, &under_tip),
                            (phosphor::TEXT_STRIKETHROUGH, MarkdownToolbarAction::Strikethrough, NodeValue::Strikethrough, "Strikethrough"),
                            (phosphor::CODE, MarkdownToolbarAction::Code, NodeValue::Code(Default::default()), &code_tip),
                        ];
                        for (glyph, act, style, tip) in core_styles {
                            if sel_menu_icon_btn(ui, &t, glyph, active_has(act), tip) {
                                events.push(Event::ToggleStyle { region: Region::Selection, style });
                            }
                        }

                        sel_menu_divider(ui, &t);

                        if sel_menu_icon_btn(
                            ui,
                            &t,
                            phosphor::HIGHLIGHTER,
                            active_has(MarkdownToolbarAction::Highlight),
                            "Highlight",
                        ) {
                            events.push(Event::ToggleStyle {
                                region: Region::Selection,
                                style: NodeValue::Highlight,
                            });
                        }
                        if sel_menu_icon_btn(
                            ui,
                            &t,
                            phosphor::LINK,
                            active_has(MarkdownToolbarAction::Link),
                            &link_tip,
                        ) {
                            events.push(Event::ToggleStyle {
                                region: Region::Selection,
                                style: NodeValue::Link(Default::default()),
                            });
                        }

                        sel_menu_divider(ui, &t);

                        let comment_tip = format!("Comment · {cmd_shift_sym}M");
                        if sel_menu_comment_btn(ui, &t, &comment_tip) {
                            let (lo, hi) = if selection.0 <= selection.1 {
                                (selection.0, selection.1)
                            } else {
                                (selection.1, selection.0)
                            };
                            let (s, e) = self
                                .edit
                                .renderer
                                .buffer
                                .current
                                .segs
                                .range_to_byte((lo, hi));
                            if e.0 > s.0 {
                                self.comment_requested_range = Some(s.0..e.0);
                                self.toolbar.sel_menu_popup = SelectionPopup::None;
                                self.surrender_focus(ui.ctx());
                                ui.ctx().request_repaint();
                            }
                        }

                        let more_open = self.toolbar.sel_menu_popup == SelectionPopup::More;
                        let more_resp = sel_menu_icon_btn_resp(
                            ui,
                            &t,
                            phosphor::DOTS_THREE,
                            more_open
                                || active_has(MarkdownToolbarAction::Spoiler)
                                || active_has(MarkdownToolbarAction::Subscript)
                                || active_has(MarkdownToolbarAction::Superscript),
                            "More styles",
                        );
                        more_anchor = Some(more_resp.rect);
                        if more_resp.clicked() {
                            self.toolbar.sel_menu_popup = if more_open {
                                SelectionPopup::None
                            } else {
                                SelectionPopup::More
                            };
                        }
                    });
                });
            });

        self.toolbar.sel_menu_rects.push(pill_area.response.rect);
        self.edit
            .renderer
            .touch_targets
            .push((pill_area.response.rect, TouchTarget::Popup));

        // Block style switcher dropdown (`Paragraph / H1–H3 / Lists / Quote`)
        if self.toolbar.sel_menu_popup == SelectionPopup::Block {
            if let Some(anchor) = block_anchor {
                let drop_id = pill_id.with("block_dd");
                let drop_area = egui::Area::new(drop_id)
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::new(anchor.left(), anchor.bottom() + 4.0))
                    .constrain(true)
                    .fade_in(false)
                    .show(ui.ctx(), |ui| {
                        let frame = Frame::new()
                            .fill(t.neutral_bg_secondary())
                            .stroke(Stroke::new(1.0, t.neutral_bg_tertiary()))
                            .corner_radius(crate::style::Radius::Control.corner())
                            .shadow(crate::style::pin_shadow(&t))
                            .inner_margin(Margin::same(4));
                        frame.show(ui, |ui| {
                            ui.set_width(184.0);
                            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                            let is_plain = state.heading_level.is_none()
                                && !active_has(MarkdownToolbarAction::BulletedList)
                                && !active_has(MarkdownToolbarAction::NumberedList)
                                && !active_has(MarkdownToolbarAction::TaskList)
                                && !active_has(MarkdownToolbarAction::Quote);
                            if sel_menu_row(ui, &t, "¶", "Paragraph", "", is_plain) {
                                if let Some(lvl) = state.heading_level {
                                    events.push(Event::ToggleStyle {
                                        region: Region::Selection,
                                        style: NodeValue::Heading(NodeHeading {
                                            level: lvl,
                                            ..Default::default()
                                        }),
                                    });
                                } else if active_has(MarkdownToolbarAction::TaskList) {
                                    events.push(self.toolbar_action(MarkdownToolbarAction::TaskList));
                                } else if active_has(MarkdownToolbarAction::BulletedList) {
                                    events.push(
                                        self.toolbar_action(MarkdownToolbarAction::BulletedList),
                                    );
                                } else if active_has(MarkdownToolbarAction::NumberedList) {
                                    events.push(
                                        self.toolbar_action(MarkdownToolbarAction::NumberedList),
                                    );
                                } else if active_has(MarkdownToolbarAction::Quote) {
                                    events.push(self.toolbar_action(MarkdownToolbarAction::Quote));
                                }
                                self.toolbar.sel_menu_popup = SelectionPopup::None;
                            }
                            for (lvl, label, hint) in [
                                (1u8, "Heading 1", "#"),
                                (2u8, "Heading 2", "##"),
                                (3u8, "Heading 3", "###"),
                            ] {
                                let badge = match lvl {
                                    1 => "H1",
                                    2 => "H2",
                                    _ => "H3",
                                };
                                if sel_menu_row(
                                    ui,
                                    &t,
                                    badge,
                                    label,
                                    hint,
                                    state.heading_level == Some(lvl),
                                ) {
                                    events.push(Event::ToggleStyle {
                                        region: Region::Selection,
                                        style: NodeValue::Heading(NodeHeading {
                                            level: lvl,
                                            ..Default::default()
                                        }),
                                    });
                                    self.toolbar.sel_menu_popup = SelectionPopup::None;
                                }
                            }
                            if sel_menu_row(
                                ui,
                                &t,
                                "•",
                                "Bulleted list",
                                "-",
                                active_has(MarkdownToolbarAction::BulletedList)
                                    && !active_has(MarkdownToolbarAction::TaskList),
                            ) {
                                events.push(self.toolbar_action(MarkdownToolbarAction::BulletedList));
                                self.toolbar.sel_menu_popup = SelectionPopup::None;
                            }
                            if sel_menu_row(
                                ui,
                                &t,
                                "1.",
                                "Numbered list",
                                "1.",
                                active_has(MarkdownToolbarAction::NumberedList),
                            ) {
                                events.push(self.toolbar_action(MarkdownToolbarAction::NumberedList));
                                self.toolbar.sel_menu_popup = SelectionPopup::None;
                            }
                            if sel_menu_row(
                                ui,
                                &t,
                                "☑",
                                "Checklist",
                                "[]",
                                active_has(MarkdownToolbarAction::TaskList),
                            ) {
                                events.push(self.toolbar_action(MarkdownToolbarAction::TaskList));
                                self.toolbar.sel_menu_popup = SelectionPopup::None;
                            }
                            if sel_menu_row(
                                ui,
                                &t,
                                "❝",
                                "Quote",
                                ">",
                                active_has(MarkdownToolbarAction::Quote),
                            ) {
                                events.push(self.toolbar_action(MarkdownToolbarAction::Quote));
                                self.toolbar.sel_menu_popup = SelectionPopup::None;
                            }
                        });
                    });
                self.toolbar.sel_menu_rects.push(drop_area.response.rect);
                self.edit
                    .renderer
                    .touch_targets
                    .push((drop_area.response.rect, TouchTarget::Popup));
            }
        }

        // Overflow inline styles (`Spoiler`, `Subscript`, `Superscript`)
        if self.toolbar.sel_menu_popup == SelectionPopup::More {
            if let Some(anchor) = more_anchor {
                let drop_id = pill_id.with("more_dd");
                let drop_area = egui::Area::new(drop_id)
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::new(
                        (anchor.right() - 164.0).max(canvas_rect.left() + 8.0),
                        anchor.bottom() + 4.0,
                    ))
                    .constrain(true)
                    .fade_in(false)
                    .show(ui.ctx(), |ui| {
                        let frame = Frame::new()
                            .fill(t.neutral_bg_secondary())
                            .stroke(Stroke::new(1.0, t.neutral_bg_tertiary()))
                            .corner_radius(crate::style::Radius::Control.corner())
                            .shadow(crate::style::pin_shadow(&t))
                            .inner_margin(Margin::same(5));
                        frame.show(ui, |ui| {
                            ui.set_width(160.0);
                            ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                            for (badge, label, act, style) in [
                                ("||", "Spoiler", MarkdownToolbarAction::Spoiler, NodeValue::SpoileredText),
                                ("x₂", "Subscript", MarkdownToolbarAction::Subscript, NodeValue::Subscript),
                                ("x²", "Superscript", MarkdownToolbarAction::Superscript, NodeValue::Superscript),
                            ] {
                                if sel_menu_row(ui, &t, badge, label, "", active_has(act)) {
                                    events.push(Event::ToggleStyle {
                                        region: Region::Selection,
                                        style,
                                    });
                                    self.toolbar.sel_menu_popup = SelectionPopup::None;
                                }
                            }
                        });
                    });
                self.toolbar.sel_menu_rects.push(drop_area.response.rect);
                self.edit
                    .renderer
                    .touch_targets
                    .push((drop_area.response.rect, TouchTarget::Popup));
            }
        }

        if !events.is_empty() {
            for ev in events {
                ui.ctx().push_markdown_event(ev);
            }
            ui.ctx().request_repaint();
        }
    }
}

fn sel_menu_divider(ui: &mut Ui, t: &crate::style::Theme) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(6.0, 30.0), egui::Sense::hover());
    ui.painter().vline(
        r.center().x,
        (r.top() + 5.0)..=(r.bottom() - 5.0),
        Stroke::new(1.0, t.neutral_bg_tertiary()),
    );
}

fn sel_menu_tip_above(ctx: &egui::Context, resp: &Response, text: &str) {
    if text.is_empty() || !resp.hovered() || resp.clicked() {
        return;
    }
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let delay = ctx.global_style().interaction.tooltip_delay;
    let state_id = egui::Id::unique("sel_menu_tip_above_gate");
    #[derive(Clone, Copy, Default)]
    struct Gate {
        host: Option<egui::Id>,
        since: f64,
        warm_until: f64,
        last_pass: u64,
    }
    let mut gate = ctx.data(|d| d.get_temp::<Gate>(state_id)).unwrap_or_default();
    let fresh = gate.host != Some(resp.id) || pass.saturating_sub(gate.last_pass) > 2;
    if fresh {
        let warm = now <= gate.warm_until;
        gate.host = Some(resp.id);
        gate.since = if warm || delay <= 0.001 { now - f64::from(delay) } else { now };
    }
    gate.last_pass = pass;
    let elapsed = (now - gate.since) as f32;
    if elapsed < delay {
        ctx.request_repaint_after_secs((delay - elapsed).max(0.016));
        ctx.data_mut(|d| d.insert_temp(state_id, gate));
        return;
    }
    gate.warm_until = now + 0.30;
    ctx.data_mut(|d| d.insert_temp(state_id, gate));

    let t = ctx.get_lb_theme();
    let screen = ctx.content_rect();
    let gap = crate::style::Space::Xs.pts();
    let host = resp.rect;
    // Always prefer ABOVE the floating selection toolbar so tooltips never cover selected text (`L19`).
    let place_above = host.top() - 36.0 >= screen.top() + 4.0;
    let (pos, pivot) = if place_above {
        (Pos2::new(host.center().x, host.top() - gap), egui::Align2::CENTER_BOTTOM)
    } else {
        (Pos2::new(host.center().x, host.bottom() + gap), egui::Align2::CENTER_TOP)
    };
    egui::Area::new(resp.id.with("sel_menu_tip_above"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .pivot(pivot)
        .fixed_pos(pos)
        .constrain_to(screen.shrink(4.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(t.neutral_bg_secondary())
                .stroke(Stroke::new(1.0, t.neutral_bg_tertiary()))
                .corner_radius(crate::style::Radius::Sm.corner())
                .inner_margin(crate::style::TIP_MARGIN)
                .shadow(crate::style::pin_shadow(&t))
                .show(ui, |ui| {
                    ui.set_max_width(280.0);
                    ui.label(crate::style::TypeRole::Body.rich(text).color(t.neutral_fg()));
                });
        });
}

fn sel_menu_icon_btn_resp(
    ui: &mut Ui, t: &crate::style::Theme, glyph: &'static str, applied: bool, tip: &str,
) -> Response {
    let r = icon_button_glyph(ui, t, glyph, applied, t.neutral_bg_secondary(), 30.0, 16.5);
    sel_menu_tip_above(ui.ctx(), &r, tip);
    r
}

fn sel_menu_icon_btn(
    ui: &mut Ui, t: &crate::style::Theme, glyph: &'static str, applied: bool, tip: &str,
) -> bool {
    sel_menu_icon_btn_resp(ui, t, glyph, applied, tip).clicked()
}

fn sel_menu_dropdown_btn(
    ui: &mut Ui, t: &crate::style::Theme, label: &str, open: bool, tip: &str,
) -> Response {
    let lbl = GlyphonLabel::new(label, if open { t.accent() } else { t.neutral_fg() })
        .font_size(13.5)
        .interface()
        .build(ui.ctx());
    let lbl_sz = lbl.size;
    let w = (lbl_sz.x + 30.0).max(56.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), egui::Sense::click());
    if open || resp.hovered() {
        let wash = if open {
            t.accent().gamma_multiply(0.14)
        } else {
            t.wash_toward_neutral_fg(t.neutral_bg_secondary(), crate::style::FG_HOVER)
        };
        ui.painter()
            .rect_filled(rect, crate::style::Radius::Sm.corner(), wash);
    }
    lbl.paint(
        ui.painter(),
        Pos2::new(rect.left() + 8.0, rect.center().y - lbl_sz.y * 0.5),
    );
    let caret = ui.painter().layout_no_wrap(
        phosphor::CARET_DOWN.into(),
        crate::style::phosphor_font_id(11.5),
        Color32::PLACEHOLDER,
    );
    ui.painter().galley(
        Pos2::new(rect.right() - 8.0 - caret.size().x, rect.center().y - caret.size().y * 0.5),
        caret,
        if open { t.accent() } else { t.neutral_fg_secondary() },
    );
    sel_menu_tip_above(ui.ctx(), &resp, tip);
    resp
}

fn sel_menu_comment_btn(ui: &mut Ui, t: &crate::style::Theme, tip: &str) -> bool {
    let icon = ui.painter().layout_no_wrap(
        phosphor::CHAT.into(),
        crate::style::phosphor_font_id(15.5),
        Color32::PLACEHOLDER,
    );
    let lbl = GlyphonLabel::new("Comment", t.neutral_fg())
        .font_size(13.5)
        .interface()
        .build(ui.ctx());
    let lbl_sz = lbl.size;
    let icon_sz = icon.size();
    let w = 8.0 + icon_sz.x + 6.0 + lbl_sz.x + 10.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        let wash = t.wash_toward_neutral_fg(t.neutral_bg_secondary(), crate::style::FG_HOVER);
        ui.painter()
            .rect_filled(rect, crate::style::Radius::Sm.corner(), wash);
    }
    ui.painter().galley(
        Pos2::new(rect.left() + 8.0, rect.center().y - icon_sz.y * 0.5),
        icon,
        t.neutral_fg(),
    );
    lbl.paint(
        ui.painter(),
        Pos2::new(rect.left() + 8.0 + icon_sz.x + 6.0, rect.center().y - lbl_sz.y * 0.5),
    );
    sel_menu_tip_above(ui.ctx(), &resp, tip);
    resp.clicked()
}

fn sel_menu_row(
    ui: &mut Ui, t: &crate::style::Theme, badge: &str, label: &str, hint: &str, active: bool,
) -> bool {
    let w = ui.available_width().max(112.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), egui::Sense::click());
    if active {
        ui.painter().rect_filled(
            rect,
            crate::style::Radius::Sm.corner(),
            t.accent().gamma_multiply(0.15),
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            crate::style::Radius::Sm.corner(),
            t.wash_toward_neutral_fg(t.neutral_bg_secondary(), crate::style::FG_HOVER),
        );
    }
    let ink = if active { t.accent() } else { t.neutral_fg() };
    let b = GlyphonLabel::new(badge, if active { t.accent() } else { t.neutral_fg_secondary() })
        .font_size(12.5)
        .interface()
        .build(ui.ctx());
    let b_sz = b.size;
    b.paint(ui.painter(), Pos2::new(rect.left() + 10.0, rect.center().y - b_sz.y * 0.5));
    let l = GlyphonLabel::new(label, ink)
        .font_size(13.5)
        .interface()
        .build(ui.ctx());
    let l_sz = l.size;
    l.paint(ui.painter(), Pos2::new(rect.left() + 36.0, rect.center().y - l_sz.y * 0.5));
    if !hint.is_empty() {
        let h = GlyphonLabel::new(hint, t.neutral_fg_secondary())
            .font_size(12.5)
            .interface()
            .build(ui.ctx());
        let h_sz = h.size;
        h.paint(
            ui.painter(),
            Pos2::new(rect.right() - 10.0 - h_sz.x, rect.center().y - h_sz.y * 0.5),
        );
    }
    resp.clicked()
}

trait Name {
    fn name(&self) -> &'static str;
}

impl Name for NodeValue {
    fn name(&self) -> &'static str {
        match self {
            NodeValue::Document => "",
            NodeValue::FrontMatter(_) => "",
            NodeValue::BlockQuote => "Quote",
            NodeValue::List(NodeList {
                list_type: ListType::Bullet, is_task_list: false, ..
            }) => "Bulleted List",
            NodeValue::List(NodeList { list_type: ListType::Ordered, .. }) => "Numbered List",
            NodeValue::List(NodeList {
                list_type: ListType::Bullet, is_task_list: true, ..
            }) => "Task List",
            NodeValue::Item(_) => "Item",
            NodeValue::DescriptionList => "",
            NodeValue::DescriptionItem(_) => "",
            NodeValue::DescriptionTerm => "",
            NodeValue::DescriptionDetails => "",
            NodeValue::CodeBlock(_) => "Code Block",
            NodeValue::HtmlBlock(_) => "",
            NodeValue::Paragraph => "",
            NodeValue::Heading(_) => "Heading",
            NodeValue::ThematicBreak => "Divider",
            NodeValue::FootnoteDefinition(_) => "",
            NodeValue::Table(_) => "",
            NodeValue::TableRow(_) => "",
            NodeValue::TableCell => "",
            NodeValue::Text(_) => "",
            NodeValue::TaskItem(_) => "",
            NodeValue::SoftBreak => "",
            NodeValue::LineBreak => "",
            NodeValue::Code(_) => "Code",
            NodeValue::HtmlInline(_) => "",
            NodeValue::Raw(_) => "",
            NodeValue::Emph => "Italic",
            NodeValue::Strong => "Bold",
            NodeValue::Strikethrough => "Strikethrough",
            NodeValue::Highlight => "Highlight",
            NodeValue::Superscript => "Superscript",
            NodeValue::Link(_) => "Link",
            NodeValue::Image(_) => "Image",
            NodeValue::FootnoteReference(_) => "",
            NodeValue::ShortCode(_) => "",
            NodeValue::Math(_) => "",
            NodeValue::BlockDirective(_) => "",
            NodeValue::MultilineComment(_) => "",
            NodeValue::MultilineBlockQuote(_) => "",
            NodeValue::Escaped => "",
            NodeValue::WikiLink(_) => "",
            NodeValue::Underline => "Underline",
            NodeValue::Subscript => "Subscript",
            NodeValue::SpoileredText => "Spoiler",
            NodeValue::EscapedTag(_) => "",
            NodeValue::Alert(_) => "",
            NodeValue::Insert => "",
            NodeValue::CommentInline(_) => "",
            NodeValue::Subtext => "",
        }
    }
}
