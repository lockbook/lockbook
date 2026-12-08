//! Files page — what one file looks like, before any tree.
//!
//! 01 · File Options (vault icons, icon color, extensions, row density, row
//!      spacing, subtitle gap, folder indent, indent guides, folder weight,
//!      unfocused active), and
//! 02 · File Representation Forms (Single row, Subtitle row, Pinned chip,
//!      Folder Home card, Static identity header).
//!
//! The scrolling tree these rows form, its sticky folders, and the tree-like
//! widgets live on the File Tree page, after Scroll.

use egui::{Id, Rect, Stroke, Ui, pos2, vec2};
use workspace_rs::style::phosphor;

use super::scaffold::{captioned, option_list, section_head};
use crate::design_lab::kit::button::{ButtonStyle, SurfaceGround};
use crate::design_lab::kit::color::ColorSystem;
use crate::design_lab::kit::elements::{FileIconPalette, FolderIconStyle, paint_icon_centered};
use crate::design_lab::kit::file_icons::{FileIcon, FileIconVariant, paint_file_icon};
use crate::design_lab::kit::file_row::{
    ExtensionStyle, FileCard, FileChip, FileRow, FileRowDensity, FileRowState, FileStyle,
    FolderWeight, IndentGuides, RowGap, SubtitleGap, TreeIndent, UnfocusedSelection,
    chevron_center_x, paint_vault_icon, split_display_name,
};
use crate::design_lab::kit::space::{Space, vgap};
use crate::design_lab::kit::surface::{hairline, surface_box};
use crate::design_lab::kit::text::{
    Ink, TextRole, Weight, measure_ch_width, paint_on_baseline, paint_role, prepare_custom,
};

#[derive(Clone, Debug)]
struct FormsState {
    folder_open: bool,
    single_sel: Option<usize>,
    sub_sel: Option<usize>,
    chip_sel: Option<usize>,
    card_sel: Option<usize>,
}

impl Default for FormsState {
    fn default() -> Self {
        Self { folder_open: true, single_sel: None, sub_sel: None, chip_sel: None, card_sel: None }
    }
}

pub fn show(
    ui: &mut Ui, cs: &ColorSystem, btn_style: &mut ButtonStyle, file_style: &mut FileStyle,
    left_x: f32, col_w: f32,
) {
    let ch_prose =
        measure_ch_width(ui.ctx(), TextRole::Prose.size(), TextRole::Prose.line_height(), false);
    let measure_65 = (ch_prose * 65.0).round();

    let state_id = Id::unique("design_lab_files_forms_state");
    let mut forms = ui
        .ctx()
        .data(|d| d.get_temp::<FormsState>(state_id).unwrap_or_default());

    // ---------------------------------------------------------------
    // Page Header
    // ---------------------------------------------------------------
    paint_role(ui, cs, TextRole::Display, Ink::Primary, Some(Weight::Strong), "Files", col_w, 2);
    vgap(ui, Space::S12);

    let intro = "Files are what people come to Lockbook for. Set how a single one looks here, and every list, tree, and card follows.";
    paint_role(ui, cs, TextRole::Prose, Ink::Secondary, None, intro, measure_65.min(col_w), 4);

    // ---------------------------------------------------------------
    // 01 · File & Tree Options
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "01 · ROW OPTIONS",
        "Everything that shapes one file or folder row",
    );
    show_file_options(ui, cs, btn_style, file_style, col_w);

    // ---------------------------------------------------------------
    // 02 · File Representation Forms
    // ---------------------------------------------------------------
    vgap(ui, Space::SECTION);
    section_head(
        ui,
        cs,
        left_x,
        col_w,
        "02 · FIVE LAYOUTS",
        "Tree row, recent, search result, folder header, card",
    );
    show_representation_forms(ui, cs, *btn_style, *file_style, &mut forms, col_w);

    ui.ctx().data_mut(|d| d.insert_temp(state_id, forms));
}

// ---------------------------------------------------------------------------
// 01 · File & Tree Options
// ---------------------------------------------------------------------------

fn show_file_options(
    ui: &mut Ui, cs: &ColorSystem, btn_style: &mut ButtonStyle, file_style: &mut FileStyle,
    col_w: f32,
) {
    let cur_btn = *btn_style;
    let cur_file = *file_style;
    let el = cur_btn.elements;

    option_list(ui, cs, el, col_w, |ui, list| {
        // 1. Vault file icons
        list.choice(
            ui,
            "File icons",
            "Outline or layered",
            104.0,
            &mut btn_style.elements.folder_icon,
            &[
                (FolderIconStyle::Phosphor, "Phosphor"),
                (FolderIconStyle::TwoTone, "Layered SVG · rich"),
            ],
            |ui, c, opt| {
                let variant = match opt {
                    FolderIconStyle::Phosphor => None,
                    FolderIconStyle::TwoTone => Some(FileIconVariant::LayeredSvg),
                };
                let pad_x = 18.0;
                let pad_y = 6.0;
                let inner = Rect::from_min_max(
                    pos2(c.preview_rect.left() + pad_x, c.preview_rect.top() + pad_y),
                    pos2(c.preview_rect.right() - pad_x, c.preview_rect.bottom() - pad_y),
                );
                let top_row = [FileIcon::Folder, FileIcon::FolderOpen, FileIcon::Note, FileIcon::Drawing];
                let bot_row = [FileIcon::Image, FileIcon::Pdf, FileIcon::Code];
                let row_h = inner.height() * 0.5;
                for (row_idx, row_icons) in [&top_row[..], &bot_row[..]].into_iter().enumerate() {
                    let count = row_icons.len() as f32;
                    let cell_w = inner.width() / 4.0;
                    let start_x = inner.center().x - (cell_w * count) * 0.5;
                    for (col_idx, &icon) in row_icons.iter().enumerate() {
                        let center = pos2(
                            start_x + cell_w * (col_idx as f32 + 0.5),
                            inner.top() + row_h * (row_idx as f32 + 0.5),
                        );
                        if let Some(v) = variant {
                            paint_file_icon(ui, center, 22.0, icon, v, el.file_icon_palette, cs);
                        } else {
                            paint_icon_centered(
                                ui.painter(),
                                center,
                                icon.phosphor_glyph(),
                                19.0,
                                el.icon_style,
                                icon.phosphor_color(cs, el.file_icon_palette),
                            );
                        }
                    }
                }
                false
            },
        );

        // 2. File icon color
        let active_variant = match el.folder_icon {
            FolderIconStyle::Phosphor => None,
            FolderIconStyle::TwoTone => Some(FileIconVariant::LayeredSvg),
        };
        let pairs: [(FileIcon, FileIcon); 3] = [
            (FileIcon::Folder, FileIcon::Pdf),
            (FileIcon::Note, FileIcon::Code),
            (FileIcon::Drawing, FileIcon::Image),
        ];
        list.choice(
            ui,
            "File icon color",
            "Hue assignment",
            112.0,
            &mut btn_style.elements.file_icon_palette,
            &[
                (FileIconPalette::Accent, "Accent · unified"),
                (FileIconPalette::PerType, "Per type · semantic"),
            ],
            |ui, c, pal| {
                let pad_x = 12.0;
                let pad_y = 6.0;
                let inner = Rect::from_min_max(
                    pos2(c.preview_rect.left() + pad_x, c.preview_rect.top() + pad_y),
                    pos2(c.preview_rect.right() - pad_x, c.preview_rect.bottom() - 2.0),
                );
                let half_w = (inner.width() - 10.0) * 0.5;
                let row_h = inner.height() / 3.0;
                for (ri, &(left_ic, right_ic)) in pairs.iter().enumerate() {
                    let cy = inner.top() + row_h * (ri as f32 + 0.5);
                    for (ci, icon) in [left_ic, right_ic].into_iter().enumerate() {
                        let x0 = inner.left() + (ci as f32) * (half_w + 10.0);
                        if let Some(v) = active_variant {
                            paint_file_icon(ui, pos2(x0 + 8.0, cy), 15.0, icon, v, pal, cs);
                        } else {
                            paint_icon_centered(
                                ui.painter(),
                                pos2(x0 + 8.0, cy),
                                icon.phosphor_glyph(),
                                14.0,
                                el.icon_style,
                                icon.phosphor_color(cs, pal),
                            );
                        }
                        let (n_sh, n_m) = prepare_custom(
                            ui.ctx(),
                            icon.sample_name(),
                            12.0,
                            16.0,
                            Weight::Regular,
                            cs.neutral.text_high(),
                            (half_w - 46.0).max(36.0),
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(
                            ui.painter(),
                            n_sh,
                            n_m,
                            x0 + 21.0,
                            cy + n_m.ascender_h * 0.5,
                        );
                        let (e_sh, e_m) = prepare_custom(
                            ui.ctx(),
                            icon.ext(),
                            10.5,
                            14.0,
                            Weight::Regular,
                            cs.muted_text,
                            36.0,
                            1,
                            true,
                            false,
                        );
                        paint_on_baseline(
                            ui.painter(),
                            e_sh,
                            e_m,
                            x0 + half_w - e_m.box_rect.width(),
                            cy + e_m.ascender_h * 0.5,
                        );
                    }
                }
                false
            },
        );

        // 3. File extensions
        let samples: &[(FileIcon, &str)] = &[
            (FileIcon::Note, "Roadmap.md"),
            (FileIcon::Pdf, "Spec.pdf"),
            (FileIcon::Code, "Parser.rs"),
        ];
        list.choice(
            ui,
            "File extensions",
            "Name formatting",
            98.0,
            &mut file_style.extension,
            &captioned(ExtensionStyle::ALL, ExtensionStyle::label),
            |ui, c, ext_opt| {
                let pad_x = 18.0;
                let inner = Rect::from_min_max(
                    pos2(c.preview_rect.left() + pad_x, c.preview_rect.top() + 4.0),
                    pos2(c.preview_rect.right() - pad_x, c.preview_rect.bottom() - 2.0),
                );
                let row_h = inner.height() / samples.len() as f32;
                for (ri, &(icon, raw)) in samples.iter().enumerate() {
                    let cy = inner.top() + row_h * (ri as f32 + 0.5);
                    paint_vault_icon(
                        ui,
                        pos2(inner.left() + 8.0, cy),
                        14.5,
                        icon,
                        el,
                        cs,
                        false,
                        None,
                    );
                    let (stem, ext) = split_display_name(raw, false, ext_opt);
                    let (s_sh, s_m) = prepare_custom(
                        ui.ctx(),
                        stem,
                        12.5,
                        16.0,
                        Weight::Regular,
                        cs.neutral.text_high(),
                        inner.width() - 52.0,
                        1,
                        false,
                        false,
                    );
                    let base_y = cy + s_m.ascender_h * 0.5;
                    let placed =
                        paint_on_baseline(ui.painter(), s_sh, s_m, inner.left() + 22.0, base_y);
                    if let Some(e) = ext {
                        let (e_sh, e_m) = prepare_custom(
                            ui.ctx(),
                            e,
                            12.5,
                            16.0,
                            Weight::Regular,
                            cs.muted_text,
                            44.0,
                            1,
                            false,
                            false,
                        );
                        paint_on_baseline(ui.painter(), e_sh, e_m, placed.box_rect.right(), base_y);
                    }
                }
                false
            },
        );

        // 4. Row density
        list.choice(
            ui,
            "Row density",
            "Height ramp",
            86.0,
            &mut file_style.density,
            &captioned(FileRowDensity::ALL, FileRowDensity::label),
            |ui, c, dens| {
                let mut fs = cur_file;
                fs.density = dens;
                let row_w = (c.preview_rect.width() - 20.0).max(100.0);
                let h = dens.single_height();
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(row_w, h));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let out = FileRow::new(cs, cur_btn, fs, FileIcon::Note, "Roadmap.md")
                    .ground(SurfaceGround::Canvas)
                    .state(FileRowState::SelectedFocused)
                    .id(Id::unique(("files_dens_row", dens)))
                    .show(&mut child, row_w);
                out.resp.clicked()
            },
        );

        // 5. Row spacing
        list.choice(
            ui,
            "Row spacing",
            "Gap between rows",
            96.0,
            &mut file_style.row_gap,
            &captioned(RowGap::ALL, RowGap::label),
            |ui, c, rg| {
                let mut fs = cur_file;
                fs.density = FileRowDensity::Compact;
                fs.row_gap = rg;
                fs.unfocused_selection = UnfocusedSelection::NeutralWash;
                let row_w = (c.preview_rect.width() - 18.0).max(88.0);
                let g = rg.pts();
                let total_h = 26.0 * 2.0 + g;
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(row_w, total_h));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.spacing_mut().item_spacing = vec2(0.0, g);
                let r1 = FileRow::new(cs, cur_btn, fs, FileIcon::Note, "Roadmap.md")
                    .ground(SurfaceGround::Chrome)
                    .state(FileRowState::SelectedFocused)
                    .id(Id::unique(("files_gap_r1", rg)))
                    .show(&mut child, row_w);
                let r2 = FileRow::new(cs, cur_btn, fs, FileIcon::Pdf, "Spec.pdf")
                    .ground(SurfaceGround::Chrome)
                    .state(FileRowState::SelectedUnfocused)
                    .id(Id::unique(("files_gap_r2", rg)))
                    .show(&mut child, row_w);
                r1.resp.clicked() || r2.resp.clicked()
            },
        );

        // 6. Subtitle gap
        list.choice(
            ui,
            "Subtitle gap",
            "Inside 2-line rows",
            88.0,
            &mut file_style.subtitle_gap,
            &captioned(SubtitleGap::ALL, SubtitleGap::label),
            |ui, c, sg| {
                let mut fs = cur_file;
                fs.density = FileRowDensity::Default;
                fs.subtitle_gap = sg;
                let row_w = (c.preview_rect.width() - 12.0).max(100.0);
                let h = fs.density.subtitle_height();
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(row_w, h));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let out = FileRow::new(cs, cur_btn, fs, FileIcon::Note, "Roadmap.md")
                    .ground(SurfaceGround::Chrome)
                    .subtitle("Work › Arch")
                    .state(FileRowState::SelectedFocused)
                    .id(Id::unique(("files_subgap_row", sg)))
                    .show(&mut child, row_w);
                out.resp.clicked()
            },
        );

        // 7. Folder indent
        list.choice(
            ui,
            "Folder indent",
            "Child nesting",
            96.0,
            &mut file_style.tree_indent,
            &captioned(TreeIndent::ALL, TreeIndent::label),
            |ui, c, ind| {
                let mut fs = cur_file;
                fs.density = FileRowDensity::Compact;
                fs.tree_indent = ind;
                let row_w = (c.preview_rect.width() - 8.0).max(108.0);
                let g = cur_file.row_gap.pts().min(4.0);
                let total_h = 26.0 * 2.0 + g;
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(row_w, total_h));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.spacing_mut().item_spacing = vec2(0.0, g);
                let r1 = FileRow::new(cs, cur_btn, fs, FileIcon::Folder, "Work")
                    .ground(SurfaceGround::Canvas)
                    .chevron(true)
                    .id(Id::unique(("files_ind_dir", ind)))
                    .show(&mut child, row_w);
                let r2 = FileRow::new(cs, cur_btn, fs, FileIcon::Note, "Plan.md")
                    .ground(SurfaceGround::Canvas)
                    .reserve_chevron(true)
                    .indent(ind.pts())
                    .id(Id::unique(("files_ind_doc", ind)))
                    .show(&mut child, row_w);
                let guide_x = chevron_center_x(r1.resp.rect.left(), 0.0);
                ui.painter().vline(
                    guide_x,
                    (r1.resp.rect.bottom() - 3.0)..=(r2.resp.rect.center().y + 3.0),
                    Stroke::new(1.0, cs.neutral.border_subtle()),
                );
                r1.resp.clicked() || r2.resp.clicked()
            },
        );

        // 8. Indent guides: None vs Hover vs ActiveBranch vs Always
        list.choice(
            ui,
            "Indent guides",
            "Nesting rails",
            104.0,
            &mut file_style.indent_guides,
            &captioned(IndentGuides::ALL, IndentGuides::label),
            |ui, c, ig| {
                // Clean schematic 3-level mini hierarchy inside preview_rect
                let inner = Rect::from_center_size(
                    c.preview_rect.center(),
                    vec2((c.preview_rect.width() - 20.0).max(96.0), 62.0),
                );
                let row_h = 20.0;
                let step = 13.0;
                let rows: &[(usize, FileIcon, &str, bool)] = &[
                    (0, FileIcon::Folder, "Work", false),
                    (1, FileIcon::Folder, "Arch", false),
                    (2, FileIcon::Note, "Plan", true),
                ];
                let guide0_x = inner.left() + 6.0;
                let guide1_x = inner.left() + 6.0 + step;

                // Paint rails per mode
                match ig {
                    IndentGuides::None => {}
                    IndentGuides::Hover => {
                        // Subtle dashed-feel short ticks signaling hover-reveal
                        let col = cs.neutral.border_subtle();
                        for y_off in [22.0_f32, 30.0, 38.0, 46.0, 54.0] {
                            ui.painter().vline(
                                guide0_x,
                                (inner.top() + y_off)..=(inner.top() + y_off + 3.5),
                                Stroke::new(1.0, col),
                            );
                        }
                        for y_off in [42.0_f32, 50.0] {
                            ui.painter().vline(
                                guide1_x,
                                (inner.top() + y_off)..=(inner.top() + y_off + 3.5),
                                Stroke::new(1.0, col),
                            );
                        }
                    }
                    IndentGuides::ActiveBranch => {
                        ui.painter().vline(
                            guide0_x,
                            (inner.top() + 20.0)..=(inner.bottom() - 2.0),
                            Stroke::new(1.0, cs.neutral.border_subtle()),
                        );
                        ui.painter().vline(
                            guide1_x,
                            (inner.top() + 40.0)..=(inner.bottom() - 2.0),
                            Stroke::new(1.5, cs.accent().border_hover()),
                        );
                    }
                    IndentGuides::Always => {
                        ui.painter().vline(
                            guide0_x,
                            (inner.top() + 20.0)..=(inner.bottom() - 2.0),
                            Stroke::new(1.0, cs.neutral.border()),
                        );
                        ui.painter().vline(
                            guide1_x,
                            (inner.top() + 40.0)..=(inner.bottom() - 2.0),
                            Stroke::new(1.0, cs.neutral.border()),
                        );
                    }
                }

                for (ri, &(depth, icon, lbl, active)) in rows.iter().enumerate() {
                    let ry = inner.top() + ri as f32 * row_h;
                    let r = Rect::from_min_size(pos2(inner.left(), ry), vec2(inner.width(), 19.0));
                    if active {
                        ui.painter().rect_filled(r, 4.0, cs.accent().ui_bg());
                    }
                    let mut x = inner.left() + depth as f32 * step;
                    if icon == FileIcon::Folder {
                        paint_icon_centered(
                            ui.painter(),
                            pos2(x + 6.0, r.center().y),
                            phosphor::CARET_DOWN,
                            9.0,
                            el.icon_style,
                            cs.muted_text,
                        );
                    }
                    x += 13.0;
                    paint_vault_icon(
                        ui,
                        pos2(x + 6.0, r.center().y),
                        12.5,
                        icon.with_open(icon == FileIcon::Folder),
                        el,
                        cs,
                        false,
                        None,
                    );
                    x += 17.0;
                    let (sh, m) = prepare_custom(
                        ui.ctx(),
                        lbl,
                        11.5,
                        15.0,
                        Weight::Regular,
                        if active { cs.accent().text_high() } else { cs.neutral.text_high() },
                        (r.right() - x - 4.0).max(20.0),
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(ui.painter(), sh, m, x, r.center().y + m.ascender_h * 0.5);
                }
                false
            },
        );

        // 11. Folder weight
        list.choice(
            ui,
            "Folder weight",
            "Container scan",
            98.0,
            &mut file_style.folder_weight,
            &captioned(FolderWeight::ALL, FolderWeight::label),
            |ui, c, fw| {
                let mut fs = cur_file;
                fs.folder_weight = fw;
                fs.density = FileRowDensity::Compact;
                let row_w = (c.preview_rect.width() - 28.0).max(120.0);
                let g = cur_file.row_gap.pts().min(4.0);
                let total_h = 26.0 * 2.0 + g;
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(row_w, total_h));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.spacing_mut().item_spacing = vec2(0.0, g);
                let r1 = FileRow::new(cs, cur_btn, fs, FileIcon::Folder, "Architecture")
                    .ground(SurfaceGround::Canvas)
                    .chevron(true)
                    .id(Id::unique(("files_fw_dir", fw)))
                    .show(&mut child, row_w);
                let r2 = FileRow::new(cs, cur_btn, fs, FileIcon::Note, "Roadmap.md")
                    .ground(SurfaceGround::Canvas)
                    .reserve_chevron(true)
                    .indent(cur_file.tree_indent.pts())
                    .id(Id::unique(("files_fw_doc", fw)))
                    .show(&mut child, row_w);
                r1.resp.clicked() || r2.resp.clicked()
            },
        );

        // 12. Unfocused active selection
        list.choice(
            ui,
            "Inactive selection",
            "While you're writing",
            86.0,
            &mut file_style.unfocused_selection,
            &captioned(UnfocusedSelection::ALL, UnfocusedSelection::label),
            |ui, c, uf| {
                let mut fs = cur_file;
                fs.unfocused_selection = uf;
                let row_w = (c.preview_rect.width() - 20.0).max(100.0);
                let h = fs.density.single_height();
                let sub = Rect::from_center_size(c.preview_rect.center(), vec2(row_w, h));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(sub)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                let out = FileRow::new(cs, cur_btn, fs, FileIcon::Note, "Roadmap.md")
                    .ground(SurfaceGround::Chrome)
                    .state(FileRowState::SelectedUnfocused)
                    .id(Id::unique(("files_uf_row", uf)))
                    .show(&mut child, row_w);
                out.resp.clicked()
            },
        );
    });
}

// ---------------------------------------------------------------------------
// 02 · File Representation Forms (5 Canonical Lockbook Forms)
// ---------------------------------------------------------------------------

fn show_representation_forms(
    ui: &mut Ui, cs: &ColorSystem, btn_style: ButtonStyle, file_style: FileStyle,
    st: &mut FormsState, col_w: f32,
) {
    let surface = btn_style.elements.surface;
    let surf_r = btn_style.elements.corner.surface_radius();
    let pad = Space::S16.pts();
    let fill = surface.card_fill(cs);

    surface_box(
        ui,
        cs,
        surface,
        col_w,
        pad,
        surf_r,
        fill,
        cs.neutral.border_subtle(),
        |ui, inner_w| {
            let label_w = 148.0;
            let body_w = (inner_w - label_w).max(200.0);

            // 1. Row · Single-line
            form_row(ui, cs, inner_w, label_w, "Row · Single", "Sidebar · Pickers", |ui| {
                let row_w = (body_w * 0.62).clamp(240.0, 340.0);
                ui.spacing_mut().item_spacing = vec2(0.0, file_style.row_gap.pts());
                let r_dir =
                    FileRow::new(cs, btn_style, file_style, FileIcon::Folder, "Architecture")
                        .ground(SurfaceGround::Canvas)
                        .chevron(st.folder_open)
                        .state(if st.single_sel == Some(0) {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .hover_actions(&[phosphor::FILE_PLUS, phosphor::DOTS_THREE])
                        .id(Id::unique("form_single_dir"))
                        .show(ui, row_w);
                if r_dir.chevron_clicked {
                    st.folder_open = !st.folder_open;
                } else if r_dir.resp.clicked() && r_dir.hover_action_clicked.is_none() {
                    st.single_sel = if st.single_sel == Some(0) { None } else { Some(0) };
                }
                if st.folder_open {
                    let r_note =
                        FileRow::new(cs, btn_style, file_style, FileIcon::Note, "Roadmap.md")
                            .ground(SurfaceGround::Canvas)
                            .reserve_chevron(true)
                            .indent(file_style.tree_indent.pts())
                            .state(if st.single_sel == Some(1) {
                                FileRowState::SelectedFocused
                            } else {
                                FileRowState::Rest
                            })
                            .hover_actions(&[phosphor::DOTS_THREE])
                            .id(Id::unique("form_single_note"))
                            .show(ui, row_w);
                    if r_note.resp.clicked() && r_note.hover_action_clicked.is_none() {
                        st.single_sel = if st.single_sel == Some(1) { None } else { Some(1) };
                    }
                    let r_pdf = FileRow::new(cs, btn_style, file_style, FileIcon::Pdf, "Spec.pdf")
                        .ground(SurfaceGround::Canvas)
                        .reserve_chevron(true)
                        .indent(file_style.tree_indent.pts())
                        .shared(true)
                        .state(if st.single_sel == Some(2) {
                            FileRowState::SelectedFocused
                        } else {
                            FileRowState::Rest
                        })
                        .hover_actions(&[phosphor::DOTS_THREE])
                        .id(Id::unique("form_single_pdf"))
                        .show(ui, row_w);
                    if r_pdf.resp.clicked() && r_pdf.hover_action_clicked.is_none() {
                        st.single_sel = if st.single_sel == Some(2) { None } else { Some(2) };
                    }
                }
            });
            hairline(ui, cs, inner_w);

            // 2. Row · Subtitle
            form_row(ui, cs, inner_w, label_w, "Row · Subtitle", "Recents · Search", |ui| {
                let row_w = (body_w * 0.72).clamp(260.0, 400.0);
                ui.spacing_mut().item_spacing = vec2(0.0, file_style.row_gap.pts());
                let s0 = FileRow::new(cs, btn_style, file_style, FileIcon::Note, "Roadmap.md")
                    .ground(SurfaceGround::Canvas)
                    .subtitle("Work › Architecture")
                    .trailing_meta("2h ago")
                    .state(if st.sub_sel == Some(0) {
                        FileRowState::SelectedFocused
                    } else {
                        FileRowState::Rest
                    })
                    .id(Id::unique("form_sub_note"))
                    .show(ui, row_w);
                if s0.resp.clicked() {
                    st.sub_sel = if st.sub_sel == Some(0) { None } else { Some(0) };
                }
                let s1 = FileRow::new(cs, btn_style, file_style, FileIcon::Code, "Parser.rs")
                    .ground(SurfaceGround::Canvas)
                    .subtitle("Work › Architecture")
                    .shared(true)
                    .trailing_meta("Yesterday")
                    .state(if st.sub_sel == Some(1) {
                        FileRowState::SelectedFocused
                    } else {
                        FileRowState::Rest
                    })
                    .id(Id::unique("form_sub_code"))
                    .show(ui, row_w);
                if s1.resp.clicked() {
                    st.sub_sel = if st.sub_sel == Some(1) { None } else { Some(1) };
                }
            });
            hairline(ui, cs, inner_w);

            // 3. Chip · Pinned
            form_row(ui, cs, inner_w, label_w, "Chip · Pinned", "Sidebar strip", |ui| {
                let gap = Space::S8.pts();
                let chip_w = ((body_w.min(360.0) - gap) * 0.5).floor();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                    let c0 =
                        FileChip::new(cs, btn_style, file_style, FileIcon::Folder, "Architecture")
                            .folder("Work")
                            .selected(st.chip_sel == Some(0))
                            .id(Id::unique("form_chip_dir"))
                            .show(ui, chip_w);
                    if c0.clicked() {
                        st.chip_sel = if st.chip_sel == Some(0) { None } else { Some(0) };
                    }
                    let c1 = FileChip::new(cs, btn_style, file_style, FileIcon::Note, "Roadmap.md")
                        .folder("Work › Arch")
                        .selected(st.chip_sel == Some(1))
                        .id(Id::unique("form_chip_note"))
                        .show(ui, chip_w);
                    if c1.clicked() {
                        st.chip_sel = if st.chip_sel == Some(1) { None } else { Some(1) };
                    }
                });
            });
            hairline(ui, cs, inner_w);

            // 4. Card · Folder Home
            form_row(ui, cs, inner_w, label_w, "Card · Grid", "Folder Home", |ui| {
                let gap = Space::S12.pts();
                let card_w = ((body_w - gap) * 0.5).floor().min(264.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(gap, 0.0);
                    let k0 = FileCard::new(
                        cs,
                        btn_style,
                        file_style,
                        FileIcon::Folder,
                        "Architecture",
                        "Design docs, RFCs, and system diagrams for Desktop v2.",
                        "6 notes · 2 drawings",
                    )
                    .selected(st.card_sel == Some(0))
                    .id(Id::unique("form_card_dir"))
                    .show(ui, card_w, 108.0);
                    if k0.clicked() {
                        st.card_sel = if st.card_sel == Some(0) { None } else { Some(0) };
                    }
                    let k1 = FileCard::new(
                        cs,
                        btn_style,
                        file_style,
                        FileIcon::Note,
                        "Roadmap.md",
                        "Milestones for File Tree, Folder Home, and unified Settings.",
                        "Edited 14m ago",
                    )
                    .shared(true)
                    .selected(st.card_sel == Some(1))
                    .id(Id::unique("form_card_note"))
                    .show(ui, card_w, 108.0);
                    if k1.clicked() {
                        st.card_sel = if st.card_sel == Some(1) { None } else { Some(1) };
                    }
                });
            });
            hairline(ui, cs, inner_w);

            // 5. Header · Static identity
            form_row(ui, cs, inner_w, label_w, "Header · Static", "Link sheet · Info", |ui| {
                let row_w = (body_w * 0.72).clamp(260.0, 400.0);
                FileRow::new(cs, btn_style, file_style, FileIcon::Pdf, "Spec.pdf")
                    .ground(SurfaceGround::Canvas)
                    .subtitle("Work › Architecture")
                    .trailing_meta("PDF · 2.4 MB")
                    .interactive(false)
                    .id(Id::unique("form_static_hdr"))
                    .show(ui, row_w);
            });
        },
    );
}

fn form_row(
    ui: &mut Ui, cs: &ColorSystem, inner_w: f32, label_w: f32, title: &str, subtitle: &str,
    content: impl FnOnce(&mut Ui),
) {
    vgap(ui, Space::S12);
    ui.horizontal_top(|ui| {
        ui.set_width(inner_w);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.allocate_ui_with_layout(
            vec2(label_w, 36.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_size(vec2(label_w, 36.0));
                ui.set_max_width(label_w);
                ui.add_space(2.0);
                paint_role(
                    ui,
                    cs,
                    TextRole::Ui,
                    Ink::Primary,
                    Some(Weight::Strong),
                    title,
                    label_w - 12.0,
                    1,
                );
                paint_role(
                    ui,
                    cs,
                    TextRole::Caption,
                    Ink::Tertiary,
                    None,
                    subtitle,
                    label_w - 12.0,
                    1,
                );
            },
        );
        ui.vertical(|ui| {
            let body_w = (inner_w - label_w).max(160.0);
            ui.set_width(body_w);
            ui.set_max_width(body_w);
            content(ui);
        });
    });
    vgap(ui, Space::S12);
}
