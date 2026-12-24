//! The selection's highlight, as painted: each wrap unit paints its part
//! over its backgrounds and under its content, in an opaque color mixed
//! from what it lies over.

use egui::epaint::{ClippedShape, RectShape};
use egui::{Color32, Rect, Shape};
use lb_rs::model::text::offset_types::Grapheme;

use super::super::input::{Event, Location, Region};
use super::harness::TestEditor;
use crate::theme::palette_v2::{Theme, ThemeExt as _, translucent_over};

/// `text` with `start..end` selected, and what the frame that shows it paints.
fn selected(text: &str, start: usize, end: usize) -> (TestEditor, Vec<Shape>) {
    let mut ws = TestEditor::new(text);
    ws.push(Event::Select {
        region: Region::BetweenLocations {
            start: Location::Grapheme(Grapheme(start)),
            end: Location::Grapheme(Grapheme(end)),
        },
    });
    ws.enter_frame();
    let painted = leaves(&ws.enter_frame());
    (ws, painted)
}

/// `doc` with the text between its two `^`s selected.
fn marked(doc: &str) -> (TestEditor, Vec<Shape>) {
    let start = doc.find('^').unwrap();
    let end = doc.rfind('^').unwrap() - 1;
    selected(&doc.replace('^', ""), start, end)
}

/// Every shape painted, in paint order.
fn leaves(shapes: &[ClippedShape]) -> Vec<Shape> {
    fn walk(shape: &Shape, out: &mut Vec<Shape>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
            Shape::Noop => {}
            shape => out.push(shape.clone()),
        }
    }
    let mut out = Vec::new();
    shapes
        .iter()
        .for_each(|clipped| walk(&clipped.shape, &mut out));
    out
}

fn theme(ws: &TestEditor) -> Theme {
    ws.editor.edit.renderer.ctx.get_lb_theme()
}

/// The selection's rects, from the fragments the frame left.
fn selection_rects(ws: &TestEditor) -> Vec<Rect> {
    let edit = &ws.editor.edit;
    edit.range_rects(edit.renderer.buffer.current.selection)
}

/// The fill on top at `at`, among the rects painted.
fn fill_at(painted: &[Shape], at: egui::Pos2) -> Option<&RectShape> {
    let fills = painted.iter().rev().filter_map(|shape| match shape {
        Shape::Rect(rect) if rect.fill.a() > 0 => Some(rect),
        _ => None,
    });
    fills.into_iter().find(|rect| rect.rect.contains(at))
}

/// Where the last rect filled `fill` over `at` is, in paint order.
fn painted_at(painted: &[Shape], at: egui::Pos2, fill: Color32) -> usize {
    let found = painted.iter().rposition(
        |shape| matches!(shape, Shape::Rect(r) if r.fill == fill && r.rect.contains(at)),
    );
    found.unwrap_or_else(|| panic!("no highlight at {at:?}"))
}

#[test]
fn highlight_paints_over_code_backgrounds() {
    // each with whether the code is a block's, which has the block's fill
    // under it, or a span's, which has its pill over the page
    let docs = [
        ("A `let ^value^ = 1`", false),
        ("```rust\nlet ^value^ = 1;\n```", true),
        ("    let ^value^ = 1;", true),
    ];
    for (doc, block) in docs {
        let (ws, painted) = marked(doc);
        let theme = theme(&ws);
        let ground = if block {
            theme.neutral_bg_secondary()
        } else {
            let pill = translucent_over(theme.neutral_bg_secondary(), theme.neutral_bg(), 0.5);
            theme.neutral_bg().blend(pill)
        };
        let rect = selection_rects(&ws)[0];
        let top = fill_at(&painted, rect.center()).unwrap();
        assert_eq!(top.fill, theme.selection_on(ground), "{doc}");
        assert_eq!(top.fill.a(), 255, "{doc}");
        assert_ne!(top.fill, theme.selection_on(theme.neutral_bg()), "{doc}");
        assert!((top.rect.width() - rect.width()).abs() < 0.5, "{doc}");
    }
}

#[test]
fn highlight_paints_over_a_table_header() {
    let (ws, painted) = selected("| head | b |\n|---|---|\n| body | d |", 2, 6);
    let theme = theme(&ws);
    let rect = selection_rects(&ws)[0];
    let top = fill_at(&painted, rect.center()).unwrap();
    assert_eq!(top.fill, theme.selection_on(theme.neutral_bg_secondary()));
    assert_eq!(top.rect, rect);
}

/// A row taken whole is highlighted cell by cell, joined, under the rules
/// between its cells.
#[test]
fn highlight_on_whole_cells_paints_under_the_rules() {
    let text = "| head | b |\n|---|---|\n| body | d |";
    let row = text.rfind("| body").unwrap();
    let (ws, painted) = selected(text, row, text.len());
    let theme = theme(&ws);
    let highlight = theme.selection_on(theme.neutral_bg());
    let cells: Vec<(usize, &RectShape)> = painted
        .iter()
        .enumerate()
        .filter_map(|(i, shape)| match shape {
            Shape::Rect(r) if r.fill == highlight && r.rect.height() > 20.0 => Some((i, r)),
            _ => None,
        })
        .collect();
    let [(_, first), (under, second)] = cells[..] else { panic!("{cells:?}") };
    assert_eq!(first.rect.right(), second.rect.left());
    assert_eq!((first.corner_radius.ne, second.corner_radius.nw), (0, 0));
    assert_eq!((first.corner_radius.nw, second.corner_radius.ne), (2, 2));
    let rule = painted.iter().rposition(|shape| match shape {
        Shape::LineSegment { points, .. } => {
            points[0].x == points[1].x && (points[0].x - second.rect.left()).abs() < 0.001
        }
        _ => false,
    });
    assert!(rule.unwrap() > under);
}

#[test]
fn highlight_paints_under_markers() {
    for doc in ["^- item^", "^1. item^", "^> quote^", "^- [ ] task^", "^> [!NOTE]\n> alert^"] {
        let (ws, painted) = marked(doc);
        let theme = theme(&ws);
        let highlight = theme.selection_on(theme.neutral_bg());
        // the marker's column is the first of the selection's rects
        let column = selection_rects(&ws)[0];
        let column = column.with_max_x(column.left() + ws.editor.edit.renderer.layout.indent);
        let under = painted_at(&painted, column.center(), highlight);
        let ink = |shape: &Shape| match shape {
            Shape::Circle(circle) => column.contains(circle.center),
            Shape::LineSegment { points, .. } => column.x_range().contains(points[0].x),
            Shape::Rect(rect) => rect.fill != highlight && column.contains(rect.rect.center()),
            _ => false,
        };
        let marker = painted.iter().rposition(ink);
        if doc.starts_with("^1.") {
            // a number is text: it paints with the rest, after every shape
            assert_eq!(marker, None, "{doc}");
        } else {
            assert!(marker.unwrap() > under, "{doc}");
        }
    }
}

/// The highlights painted along each of the selection's rows are that
/// row's rect: pieces painted apart touch, squared where they do and
/// rounded at the row's ends.
#[test]
fn highlight_joins_along_a_row() {
    let docs = [
        "^- item^",
        "^1. item^",
        "^> - nested\n>   more^",
        "^- [ ] task^",
        "^# heading\n\nparagraph\nand more^",
        "- ^item\n  - nest^ed",
        "^- item\n\n  more^",
        "^> quote\n>\n> more^",
        "^- \n- item^",
        "^1. one\n   > quoted\n2. two^",
    ];
    for doc in docs {
        let (ws, painted) = marked(doc);
        let theme = theme(&ws);
        let highlight = theme.selection_on(theme.neutral_bg());
        let rows = selection_rects(&ws);
        assert!(!rows.is_empty(), "{doc}");
        // nothing is highlighted but the selection's rows
        for shape in &painted {
            let Shape::Rect(piece) = shape else { continue };
            let on = |row: &Rect| {
                row.y_range() == piece.rect.y_range()
                    && row.left() - 0.001 <= piece.rect.left()
                    && piece.rect.right() <= row.right() + 0.001
            };
            assert!(
                piece.fill != highlight || rows.iter().any(on),
                "{doc}: stray {:?}",
                piece.rect
            );
        }
        for row in rows {
            let mut pieces: Vec<&RectShape> = painted
                .iter()
                .filter_map(|shape| match shape {
                    Shape::Rect(r) if r.fill == highlight => Some(r),
                    _ => None,
                })
                .filter(|r| r.rect.y_range() == row.y_range())
                .collect();
            pieces.sort_by(|a, b| a.rect.left().total_cmp(&b.rect.left()));
            assert!(!pieces.is_empty(), "{doc}: nothing painted on {row:?}");
            assert!((pieces[0].rect.left() - row.left()).abs() < 0.001, "{doc}");
            let last = pieces[pieces.len() - 1];
            assert!((last.rect.right() - row.right()).abs() < 0.001, "{doc}");
            for (i, piece) in pieces.iter().enumerate() {
                let corners = piece.corner_radius;
                let (first, last) = (i == 0, i == pieces.len() - 1);
                let expected = |end: bool| if end { 2 } else { 0 };
                assert_eq!((corners.nw, corners.sw), (expected(first), expected(first)), "{doc}");
                assert_eq!((corners.ne, corners.se), (expected(last), expected(last)), "{doc}");
                if let Some(next) = pieces.get(i + 1) {
                    assert!((piece.rect.right() - next.rect.left()).abs() < 0.001, "{doc}");
                }
            }
        }
    }
}

#[test]
fn highlight_is_painted_with_the_content_alone() {
    let (ws, painted) = marked("^some text^");
    let theme = theme(&ws);
    let highlight = theme.selection_on(theme.neutral_bg());
    let rect = selection_rects(&ws)[0];
    assert_eq!(fill_at(&painted, rect.center()).unwrap().fill, highlight);
    // nothing paints it once the frame's content has
    assert_eq!(ws.editor.edit.renderer.selection_paint, None);
}
