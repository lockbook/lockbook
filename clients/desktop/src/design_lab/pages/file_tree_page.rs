//! File Tree page — file rows in a scroll view: which ancestors stay pinned
//! as a tree scrolls and how their plates look, then the tree-like widgets
//! built the same way (Folder Picker, Quick Open, Document Outline, Shared).
//!
//! A composition: rows come from Files, the viewport and its edge cue from
//! Scroll, and the filter fields from Inputs. The tree inside the app's
//! sidebar is on the Sidebar page.

use egui::{Ui, vec2};

use super::scaffold::{context_label, section_head};
use super::sticky_page::show_sticky_showcase;
use crate::design_lab::kit::button::ButtonStyle;
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::file_row::FileStyle;
use crate::design_lab::kit::file_tree::{
    show_document_outline, show_folder_picker, show_quick_open, show_shared_tree,
};
use crate::design_lab::kit::input::InputStyle;
use crate::design_lab::kit::sidebar::SidebarGround;
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::text::{Ink, TextRole, Weight, measure_ch_width, paint_role};

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: &mut FileStyle,
    input_style: InputStyle, sidebar_ground: SidebarGround, left_x: f32, col_w: f32,
) {
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    paint_role(
        ui,
        cs,
        TextRole::Display,
        Ink::Primary,
        Some(Weight::Strong),
        "File Tree",
        col_w,
        2,
    );
    vgap(ui, Space::S12);
    let intro = "Deep in a long tree, it is easy to lose your place. Sticky parent folders keep it, and the same tree does quieter work in pickers and outlines.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 5);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · STICKY FOLDERS",
        "Parent folders stay in view as you scroll deep",
    );
    show_sticky_showcase(ui, cs, btn_style, file_style, sidebar_ground, col_w);

    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · OTHER TREES",
        "Folder picker, quick open, outline, shared with me",
    );
    show_tree_widgets(ui, cs, btn_style, *file_style, input_style, col_w);
}

// ---------------------------------------------------------------------------
// 02 · Tree-Like Widgets (Folder Picker, Quick Open, Outline, Shared)
// ---------------------------------------------------------------------------

fn show_tree_widgets(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    input_style: InputStyle, col_w: f32,
) {
    let gap = Space::S12.pts();
    let half_w = ((col_w - gap) * 0.5).floor();

    // Row 1: Folder Picker (Move sheet) beside Quick Open / Link Completion
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Folder picker", "Move · Create · Import");
            show_folder_picker(ui, cs, btn_style, file_style, input_style, half_w);
        });

        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Quick open & link", "⌘K · [[ completion");
            show_quick_open(ui, cs, btn_style, file_style, input_style, half_w);
        });
    });

    vgap(ui, Space::S24);

    // Row 2: Document Outline + Backlinks beside Shared With Me
    ui.horizontal_top(|ui| {
        ui.set_width(col_w);
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);

        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Document outline", "Headings + Backlinks");
            show_document_outline(ui, cs, btn_style, file_style, half_w);
        });

        ui.vertical(|ui| {
            ui.set_width(half_w);
            context_label(ui, cs, "Shared with me", "Pending + Owner groups");
            show_shared_tree(ui, cs, btn_style, file_style, half_w);
        });
    });
}
