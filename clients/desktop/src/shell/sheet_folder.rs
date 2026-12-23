use egui::{Area, Id, Order};
use lb::Uuid;
use workspace_rs::file_cache::{Change, FilesExt};

use crate::components::{
    SheetFooterOpts, Space, Spacer, Theme, TypeRole, display_file_name, sheet_dim, sheet_footer,
    sheet_panel_fit, sheet_title_muted, shortcut_enter, shortcut_return,
};

use super::ShellApp;
use super::action::Action as A;
use super::action::Action;

pub(crate) fn folder_path_slash(app: &ShellApp, id: Option<Uuid>) -> String {
    app.session
        .ready()
        .map(|r| {
            let files = r.workspace.files.read().unwrap();
            let id = id.unwrap_or_else(|| files.root().id);
            let p = files.path(id);
            if p.is_empty() || p == "/" {
                "/".to_owned()
            } else {
                let t = p.trim_matches('/');
                format!("/{t}/")
            }
        })
        .unwrap_or_else(|| "/".into())
}

/// Move sheet summary: **name** / count will be moved to **path** (+ size like delete).
///
/// Layout preference (same idea as create summary):
/// 1. One line only if the **full** path fits with the prose (never pre-condense
///    the path into a one-line residual — that always “fits” as `/…/leaf/`).
/// 2. Else prose on line 1, path on line 2 at full sheet width; middle-ellipsis
///    only when the path alone exceeds that width. Size shares line 2 when it
///    fits after the path; otherwise path keeps the full width.
pub(crate) fn move_summary_line(
    ui: &mut egui::Ui, t: &Theme, app: &ShellApp, ids: &[Uuid], dest: Option<Uuid>,
) {
    use workspace_rs::widgets::GlyphonLabel;

    let Some(dest) = dest else {
        return;
    };

    let max_w = crate::components::ui_width(ui).max(1.0);
    let fs = TypeRole::Body.size();
    let lh = TypeRole::Body.line_height();
    let ink = t.neutral_fg();

    let mw = |ui: &egui::Ui, text: &str, bold: bool| -> f32 {
        GlyphonLabel::new_rich(vec![(text, bold)], ink)
            .font_size(fs)
            .line_height(lh)
            .measure(ui)
            .x
    };

    let dest_path = folder_path_slash(app, Some(dest));
    let (single_name, n_items, bytes) = move_cascade_stats(app, ids);
    let size = super::sheets::delete_size_paren(bytes);
    let mid = " will be moved to ";
    // Size paren + sentence period, or just "." when size is omitted.
    let tail = format!("{size}.");
    let path_w = mw(ui, &dest_path, true);
    let mid_w = mw(ui, mid, false);
    let tail_w = mw(ui, &tail, false);

    // Path line: fit path to a budget that **already reserves** the suffix
    // (size or "."). Never paint path+suffix into max_w with Clip — that
    // chops the leaf (`dev-journal/` → `dev-`).
    let paint_path_line = |ui: &mut egui::Ui| {
        let period_w = mw(ui, ".", false);
        // Prefer path + size on one line; else path + period; size on next line.
        let (path_budget, suffix, size_below) = if path_w + tail_w <= max_w {
            ((max_w - tail_w).max(8.0), tail.as_str(), false)
        } else {
            ((max_w - period_w).max(8.0), ".", !size.is_empty())
        };
        let path_shown = fit_slash_path(ui, &dest_path, path_budget, fs, lh, ink);
        ui.add(
            GlyphonLabel::new_rich(vec![(&path_shown, true), (suffix, false)], ink)
                .font_size(fs)
                .line_height(lh)
                // No max_width Clip: string is already budgeted to fit.
                .max_width(f32::MAX),
        );
        if size_below {
            ui.add(
                GlyphonLabel::new(size.trim(), t.neutral_fg_secondary())
                    .font_size(fs)
                    .line_height(lh),
            );
        }
    };

    if let Some(name) = single_name {
        let name_w = mw(ui, &name, true);
        // Decision uses **full** path width — not a pre-ellipsized residual.
        let one_line = name_w + mid_w + path_w + tail_w <= max_w;
        if one_line {
            ui.add(
                GlyphonLabel::new_rich(
                    vec![(&name, true), (mid, false), (&dest_path, true), (&tail, false)],
                    ink,
                )
                .font_size(fs)
                .line_height(lh)
                .max_width(f32::MAX),
            );
        } else {
            // Line 1: name + “ will be moved to ”
            let name_budget = (max_w - mid_w).max(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                ui.add(
                    GlyphonLabel::new_rich(vec![(&name, true)], ink)
                        .font_size(fs)
                        .line_height(lh)
                        .max_width(name_budget)
                        .text_overflow(workspace_rs::widgets::TextOverflow::EndEllipsis),
                );
                ui.add(GlyphonLabel::new(mid, ink).font_size(fs).line_height(lh));
            });
            // Line 2: full-width destination path.
            paint_path_line(ui);
        }
    } else {
        let head = format!(
            "These {} will be moved to ",
            super::sheets::delete_count_noun(n_items, "item", "items")
        );
        let head_w = mw(ui, &head, false);
        let one_line = head_w + path_w + tail_w <= max_w;
        if one_line {
            ui.add(
                GlyphonLabel::new_rich(
                    vec![(&head, false), (&dest_path, true), (&tail, false)],
                    ink,
                )
                .font_size(fs)
                .line_height(lh)
                .max_width(f32::MAX),
            );
        } else {
            ui.add(
                GlyphonLabel::new(&head, ink)
                    .font_size(fs)
                    .line_height(lh)
                    .max_width(max_w)
                    .text_overflow(workspace_rs::widgets::TextOverflow::EndEllipsis),
            );
            paint_path_line(ui);
        }
    }
}

/// Single display name when one root is moving; else `None` + total cascade count.
fn move_cascade_stats(app: &ShellApp, ids: &[Uuid]) -> (Option<String>, usize, u64) {
    let Some(ready) = app.session.ready() else {
        return (None, ids.len().max(1), 0);
    };
    let files = ready.workspace.files.read().unwrap();
    let roots: Vec<Uuid> = ids
        .iter()
        .copied()
        .filter(|&id| {
            !ids.iter().any(|&other| {
                other != id && super::sheets::delete_is_strict_ancestor(&*files, other, id)
            })
        })
        .collect();
    if roots.is_empty() {
        return (None, 1, 0);
    }

    let mut cascade = 0usize;
    let mut bytes = 0u64;
    for id in &roots {
        cascade += 1 + files.descendents(*id).len();
        bytes += files.size_bytes_recursive.get(id).copied().unwrap_or(0);
    }

    let single = if roots.len() == 1 {
        files
            .get_by_id(roots[0])
            .map(|f| display_file_name(&f.name).to_owned())
    } else {
        None
    };
    (single, cascade, bytes)
}

/// Flowing summary via glyphon (file names / folder paths can include emoji).
///
/// Same path layout rule as [`move_summary_line`]: one line only if the **full**
/// path fits with the prose; else path on its own line at full sheet width;
/// middle-ellipsis only when the path alone exceeds that width.
pub(crate) fn fit_slash_path(
    ui: &egui::Ui, path: &str, max_w: f32, font_size: f32, line_height: f32, color: egui::Color32,
) -> String {
    use workspace_rs::widgets::GlyphonLabel;

    let measure = |s: &str| {
        GlyphonLabel::new_rich(vec![(s, true)], color)
            .font_size(font_size)
            .line_height(line_height)
            .measure(ui)
            .x
    };
    let max_w = max_w.max(1.0);
    if path.is_empty() || measure(path) <= max_w {
        return path.to_owned();
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return "/".to_owned();
    }

    let last = parts[parts.len() - 1];
    let n = parts.len();

    // Drop middle segments one at a time; always keep the leaf whole while possible.
    if n >= 2 {
        for keep_left in (0..n - 1).rev() {
            let cand = if keep_left == 0 {
                format!("/…/{last}/")
            } else {
                format!("/{}/…/{last}/", parts[..keep_left].join("/"))
            };
            if measure(&cand) <= max_w {
                return cand;
            }
        }
    }

    // Leaf alone still too wide — end-ellipsis the leaf (guaranteed ≤ max_w).
    let with_leaf = |leaf: &str| -> String {
        if n == 1 { format!("/{leaf}/") } else { format!("/…/{leaf}/") }
    };

    if measure(&with_leaf(last)) <= max_w {
        return with_leaf(last);
    }

    const ELLIP: &str = "…";
    let chars: Vec<char> = last.chars().collect();
    if chars.is_empty() {
        return if n == 1 { "/".into() } else { "/…/".into() };
    }
    // Smallest leaf chrome
    if measure(&with_leaf(ELLIP)) > max_w {
        // Even `/…/…/` is too wide — return shortest and accept overflow only here.
        return if n == 1 { "/…/".into() } else { "/…/…/".into() };
    }

    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut leaf: String = chars[..mid].iter().collect();
        leaf.push_str(ELLIP);
        if measure(&with_leaf(&leaf)) <= max_w {
            lo = mid;
        } else {
            hi = mid.saturating_sub(1);
        }
    }
    let mut leaf: String = chars[..lo].iter().collect();
    leaf.push_str(ELLIP);
    // Final clamp (measure edge cases).
    while measure(&with_leaf(&leaf)) > max_w {
        let mut v: Vec<char> = leaf.chars().collect();
        if v.len() <= ELLIP.chars().count() {
            return with_leaf(ELLIP);
        }
        // Pop ellipsis, pop one char, re-append ellipsis.
        for _ in 0..ELLIP.chars().count() {
            v.pop();
        }
        if v.is_empty() {
            return with_leaf(ELLIP);
        }
        v.pop();
        leaf = v.into_iter().collect();
        leaf.push_str(ELLIP);
    }
    with_leaf(&leaf)
}

pub(crate) fn show_move(
    app: &ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>, ids: &[Uuid],
    dest: Option<Uuid>, _unused: bool,
) {
    let subject = match ids {
        [one] => format!("\"{}\"", super::sheets::file_name(app, *one)),
        many => format!("{} items", many.len()),
    };
    show_fuzzy_destination_palette(
        app,
        ctx,
        t,
        queue,
        "shell_move_palette",
        &format!("Move {subject} to…"),
        dest,
        FuzzyMoveTarget::Move(ids),
    );
}

pub(crate) fn show_accept_share(
    app: &ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>, id: Uuid, name: &str,
    dest: Option<Uuid>,
) {
    let shown = display_file_name(name);
    show_fuzzy_destination_palette(
        app,
        ctx,
        t,
        queue,
        "shell_accept_palette",
        &format!("Save \"{shown}\" to…"),
        dest,
        FuzzyMoveTarget::AcceptShare { id, name },
    );
}

enum FuzzyMoveTarget<'a> {
    Move(&'a [Uuid]),
    AcceptShare { id: Uuid, name: &'a str },
}

#[derive(Clone)]
struct FolderCandidate {
    id: Uuid,
    label: String,
    parent_trail: String,
    search_text: String,
    is_root: bool,
    effective_color: Option<lb::model::meta::FileColor>,
}

/// M1 Fuzzy Destination Palette — reuses `⌘K` muscle memory for Move & filing incoming shares,
/// with fuzzy folder path matching, keyboard navigation, and inline `+ New folder` creation.
#[allow(clippy::too_many_arguments)]
fn show_fuzzy_destination_palette(
    app: &ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>, key: &'static str,
    placeholder: &str, initial_dest: Option<Uuid>, target: FuzzyMoveTarget<'_>,
) {
    use crate::components::ds::{
        self, DesktopDs,
        kit::button::SurfaceGround,
        kit::elements::paint_icon_centered,
        kit::file_icons::{FileIcon, FileIconVariant, paint_file_icon},
        kit::input::{InputSize, TextInput},
        kit::scroll::{Edge, Extent, ScrollView},
        kit::text::{TextRole, Weight, paint_on_baseline, prepare_custom},
    };
    use crate::components::phosphor;
    use egui::{Align2, Color32, CornerRadius, Key, Modifiers, Sense, Stroke, StrokeKind, pos2, vec2};

    let ds = DesktopDs::resolve(ctx);
    let el = ds.el();

    let layer = egui::LayerId::new(Order::Foreground, Id::unique(key));
    if sheet_dim(ctx, Id::unique((key, "dim")), layer) {
        clear_fuzzy_palette_state(ctx, key);
        queue.push(A::CloseModal);
        return;
    }

    let query_id = Id::unique((key, "query"));
    let idx_id = Id::unique((key, "idx"));
    let focus_id = Id::unique((key, "need_focus"));

    let mut query: String = ctx.data(|d| d.get_temp(query_id)).unwrap_or_default();
    let stored_idx: Option<usize> = ctx.data(|d| d.get_temp(idx_id));
    let need_focus: bool = ctx.data(|d| d.get_temp(focus_id)).unwrap_or(true);

    // Collect valid destination folders (excluding moved folders & their descendants to prevent cycles).
    let (root_id, candidates) = {
        let Some(r) = app.session.ready() else {
            return;
        };
        let files = r.workspace.files.read().unwrap();
        let root_id = files.root().id;
        let excluded: std::collections::HashSet<Uuid> = match target {
            FuzzyMoveTarget::Move(ids) => {
                let mut ex = std::collections::HashSet::new();
                for &id in ids {
                    ex.insert(id);
                    for d in files.descendents(id) {
                        ex.insert(d.id);
                    }
                }
                ex
            }
            FuzzyMoveTarget::AcceptShare { .. } => std::collections::HashSet::new(),
        };

        let mut folders: Vec<FolderCandidate> = Vec::new();
        for f in files.iter_files() {
            if !f.is_folder() || excluded.contains(&f.id) || app.is_archived_file(f) {
                continue;
            }
            let is_root = f.id == root_id;
            if is_root {
                folders.push(FolderCandidate {
                    id: f.id,
                    label: "Home".to_owned(),
                    parent_trail: String::new(),
                    search_text: "home root".to_owned(),
                    is_root: true,
                    effective_color: None,
                });
            } else {
                let raw = files.path(f.id);
                let trimmed = raw.trim_matches('/');
                let segs: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
                let label = segs.last().copied().unwrap_or(f.name.as_str()).to_owned();
                let parent_trail = if segs.len() <= 1 {
                    "Home".to_owned()
                } else {
                    segs[..segs.len() - 1].join(" / ")
                };
                let search_text = if segs.is_empty() {
                    label.clone()
                } else {
                    segs.join(" / ")
                };
                let effective_color =
                    ds::effective_file_color(&*files, &app.settings.local_file_colors, f.id);
                folders.push(FolderCandidate {
                    id: f.id,
                    label,
                    parent_trail,
                    search_text,
                    is_root: false,
                    effective_color,
                });
            }
        }
        folders.sort_by(|a, b| {
            b.is_root
                .cmp(&a.is_root)
                .then_with(|| a.search_text.to_ascii_lowercase().cmp(&b.search_text.to_ascii_lowercase()))
        });
        (root_id, folders)
    };

    let q_trim = query.trim();
    let mut matched: Vec<FolderCandidate> = if q_trim.is_empty() {
        // Put initial_dest (current parent) & Home at the top when empty.
        let mut list = candidates;
        if let Some(pref) = initial_dest {
            if let Some(pos) = list.iter().position(|c| c.id == pref) {
                let item = list.remove(pos);
                list.insert(0, item);
            }
        }
        list
    } else {
        let mut scored: Vec<(i32, FolderCandidate)> = candidates
            .into_iter()
            .filter_map(|c| {
                let s_lbl = super::commands::fuzzy_score(q_trim, &c.label);
                let s_path = (super::commands::fuzzy_score(q_trim, &c.search_text) * 4) / 5;
                let score = s_lbl.max(s_path);
                (score > 0).then_some((score, c))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.search_text.cmp(&b.1.search_text)));
        scored.into_iter().map(|(_, c)| c).collect()
    };
    matched.truncate(40);

    // Inline "+ New folder <query>" option when query is a valid folder name not already exact-matched.
    let new_folder_name = (!q_trim.is_empty()
        && !q_trim.contains('/')
        && !matched.iter().any(|c| c.label.eq_ignore_ascii_case(q_trim)))
    .then(|| q_trim.to_owned());
    let total_rows = matched.len() + usize::from(new_folder_name.is_some());
    let is_move = matches!(target, FuzzyMoveTarget::Move(_));
    let current_parent_id = is_move.then_some(initial_dest).flatten();
    let default_idx = if q_trim.is_empty()
        && current_parent_id.is_some_and(|pref| matched.first().is_some_and(|c| c.id == pref))
        && matched.len() > 1
    {
        1
    } else {
        0
    };
    let mut selected_idx = stored_idx.unwrap_or(default_idx);
    if total_rows > 0 {
        selected_idx = selected_idx.min(total_rows - 1);
    } else {
        selected_idx = 0;
    }

    // Keyboard nav inside the palette (`↑`/`↓` and `Tab`/`Shift+Tab`).
    // Check `Shift+Tab` BEFORE plain `Tab` because egui's `consume_key(NONE, Tab)`
    // matches logically even when `Shift` is held.
    let mut kb_moved = false;
    if total_rows > 0 {
        let up = ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::ArrowUp)
                || i.consume_key(Modifiers::SHIFT, Key::Tab)
        });
        let down = !up
            && ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::ArrowDown)
                    || i.consume_key(Modifiers::NONE, Key::Tab)
            });
        if down {
            selected_idx = (selected_idx + 1) % total_rows;
            kb_moved = true;
        }
        if up {
            selected_idx = (selected_idx + total_rows - 1) % total_rows;
            kb_moved = true;
        }
    }
    let enter_pressed = ctx.input_mut(|i| {
        i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::COMMAND, Key::Enter)
    });

    let mut commit_existing: Option<Uuid> = None;
    let mut commit_new_folder: Option<(Uuid, String)> = None;
    if enter_pressed && total_rows > 0 {
        if let Some(cand) = matched.get(selected_idx) {
            commit_existing = Some(cand.id);
        } else if let Some(new_name) = &new_folder_name {
            let parent = matched.first().map(|c| c.id).or(initial_dest).unwrap_or(root_id);
            commit_new_folder = Some((parent, new_name.clone()));
        }
    }

    let screen = ctx.content_rect();
    let pal_w = (screen.width() - 32.0).clamp(300.0, 440.0);
    let radius = el.corner.surface_radius().min(12.0);
    let corners = CornerRadius::same(radius.round() as u8);
    let bg = el.surface.card_fill(&ds.cs);
    let stroke = el.overlay_stroke(&ds.cs);

    Area::new(Id::unique(key))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 84.0))
        .fade_in(false)
        .show(ctx, |ui| {
            let frame_idx = ui.painter().add(egui::Shape::Noop);
            let inner = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(pal_w - 20.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                    let input_id = Id::unique((key, "input"));
                    let prev_q = query.clone();
                    let inp_resp = TextInput::new(&ds.cs, el, ds.input, &mut query)
                        .id(input_id)
                        .size(InputSize::Compact)
                        .ground(SurfaceGround::Chrome)
                        .leading(phosphor::FOLDERS)
                        .hint(placeholder)
                        .clearable(true)
                        .claim_tab_when_nonempty(false)
                        .request_focus(need_focus)
                        .show(ui, pal_w - 20.0);
                    if need_focus && ui.memory(|m| m.has_focus(inp_resp.edit_id)) {
                        ui.ctx().data_mut(|d| d.insert_temp(focus_id, false));
                    }
                    if query != prev_q {
                        selected_idx = 0;
                        kb_moved = true;
                    }

                    ui.add_space(6.0);
                    let row_h = 32.0;
                    let visible = total_rows.clamp(1, 7) as f32;
                    let list_h = visible * row_h + 4.0;
                    let list_w = ui.available_width().max(120.0);
                    let pointer_moved = ui.input(|i| i.pointer.delta().length_sq() > 0.01);

                    ScrollView::vertical(&ds.cs, el, Id::unique((key, "scroll")))
                        .extent(Extent::Fixed(list_h))
                        .cross(list_w)
                        .content_hint(total_rows as f32 * row_h)
                        .ground(bg)
                        .edges(Edge::ChromeRuled, Edge::Open)
                        .row(row_h)
                        .tail(false)
                        .keyboard_nav(false)
                        .show(ui, |ui, port| {
                            ui.set_width(list_w);
                            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                            if total_rows == 0 {
                                let (r, _) = ui.allocate_exact_size(vec2(list_w, row_h), Sense::hover());
                                let (sh, m) = prepare_custom(
                                    ui.ctx(),
                                    "No matching folders",
                                    TextRole::Ui.size(),
                                    TextRole::Ui.line_height(),
                                    Weight::Regular,
                                    ds.cs.muted_text,
                                    list_w - 16.0,
                                    1,
                                    false,
                                    false,
                                );
                                paint_on_baseline(
                                    ui.painter(),
                                    sh,
                                    m,
                                    r.left() + 8.0,
                                    r.center().y + m.ascender_h * 0.5,
                                );
                            }
                            for (i, cand) in matched.iter().enumerate() {
                                let (r, resp) =
                                    ui.allocate_exact_size(vec2(list_w, row_h), Sense::click());
                                if resp.hovered() && pointer_moved {
                                    selected_idx = i;
                                }
                                let is_sel = i == selected_idx;
                                if is_sel && kb_moved {
                                    port.reveal(r);
                                }
                                if is_sel {
                                    ui.painter().rect_filled(
                                        r,
                                        CornerRadius::same(6),
                                        ds.cs.accent().ui_bg(),
                                    );
                                }
                                let icon_center = pos2(r.left() + 16.0, r.center().y);
                                if cand.is_root {
                                    ds::paint_lockbook_mark(ui, &ds, icon_center, 15.0, !is_sel);
                                } else {
                                    let cand_ds = ds.with_file_color(cand.effective_color);
                                    let variant = if is_sel || cand.effective_color.is_some() {
                                        FileIconVariant::LayeredSvg
                                    } else {
                                        FileIconVariant::LayeredSvgNeutral
                                    };
                                    paint_file_icon(
                                        ui,
                                        icon_center,
                                        15.0,
                                        FileIcon::Folder,
                                        variant,
                                        el.file_icon_palette,
                                        &cand_ds.cs,
                                    );
                                }

                                // Trailing muted parent trail + optional `"Current"` tag on the item's current parent.
                                let is_current_parent =
                                    current_parent_id.is_some_and(|pref| pref == cand.id);
                                let mut right_edge = r.right() - 10.0;
                                if is_current_parent {
                                    let (csh, cm) = prepare_custom(
                                        ui.ctx(),
                                        "Current",
                                        TextRole::Kicker.size(),
                                        TextRole::Kicker.line_height(),
                                        Weight::Strong,
                                        if is_sel {
                                            ds.cs.accent().text_low()
                                        } else {
                                            ds.cs.muted_text
                                        },
                                        72.0,
                                        1,
                                        false,
                                        false,
                                    );
                                    let cw = cm.box_rect.width() + 10.0;
                                    let pill_r = egui::Rect::from_min_size(
                                        pos2(right_edge - cw, r.center().y - 9.0),
                                        vec2(cw, 18.0),
                                    );
                                    let pill_bg = if is_sel {
                                        ds.cs.accent().ui_bg_hover()
                                    } else {
                                        ds.cs.neutral.ui_bg()
                                    };
                                    ui.painter().rect_filled(pill_r, CornerRadius::same(4), pill_bg);
                                    paint_on_baseline(
                                        ui.painter(),
                                        csh,
                                        cm,
                                        pill_r.left() + 5.0,
                                        pill_r.center().y + cm.ascender_h * 0.5,
                                    );
                                    right_edge = pill_r.left() - 8.0;
                                }
                                if !cand.parent_trail.is_empty() {
                                    let max_trail = ((right_edge - r.left() - 96.0).min(list_w * 0.42))
                                        .max(0.0);
                                    if max_trail >= 40.0 {
                                        let (t_sh, t_m) = prepare_custom(
                                            ui.ctx(),
                                            &cand.parent_trail,
                                            TextRole::Caption.size(),
                                            TextRole::Caption.line_height(),
                                            Weight::Regular,
                                            ds.cs.muted_text,
                                            max_trail,
                                            1,
                                            false,
                                            false,
                                        );
                                        let tw = t_m.box_rect.width();
                                        paint_on_baseline(
                                            ui.painter(),
                                            t_sh,
                                            t_m,
                                            right_edge - tw,
                                            r.center().y + t_m.ascender_h * 0.5,
                                        );
                                        right_edge -= tw + 8.0;
                                    }
                                }

                                let text_w = (right_edge - (r.left() + 30.0)).max(40.0);
                                let (sh, m) = prepare_custom(
                                    ui.ctx(),
                                    &cand.label,
                                    TextRole::Ui.size(),
                                    TextRole::Ui.line_height(),
                                    if is_sel { Weight::Strong } else { Weight::Regular },
                                    ds.cs.neutral.text_high(),
                                    text_w,
                                    1,
                                    false,
                                    false,
                                );
                                paint_on_baseline(
                                    ui.painter(),
                                    sh,
                                    m,
                                    r.left() + 30.0,
                                    r.center().y + m.ascender_h * 0.5,
                                );

                                if resp.clicked() {
                                    commit_existing = Some(cand.id);
                                }
                            }

                            if let Some(new_name) = &new_folder_name {
                                let row_i = matched.len();
                                let parent =
                                    matched.first().map(|c| c.id).or(initial_dest).unwrap_or(root_id);
                                let (r, resp) =
                                    ui.allocate_exact_size(vec2(list_w, row_h), Sense::click());
                                if resp.hovered() && pointer_moved {
                                    selected_idx = row_i;
                                }
                                let is_sel = row_i == selected_idx;
                                if is_sel && kb_moved {
                                    port.reveal(r);
                                }
                                if is_sel {
                                    ui.painter().rect_filled(
                                        r,
                                        CornerRadius::same(6),
                                        ds.cs.accent().ui_bg(),
                                    );
                                }
                                paint_icon_centered(
                                    ui.painter(),
                                    pos2(r.left() + 16.0, r.center().y),
                                    phosphor::FOLDER_PLUS,
                                    14.5,
                                    el.icon_style,
                                    ds.cs.accent().solid(),
                                );
                                let label = format!("New folder \"{new_name}\"");
                                let (sh, m) = prepare_custom(
                                    ui.ctx(),
                                    &label,
                                    TextRole::Ui.size(),
                                    TextRole::Ui.line_height(),
                                    Weight::Strong,
                                    ds.cs.accent().text_low(),
                                    (list_w - 40.0).max(40.0),
                                    1,
                                    false,
                                    false,
                                );
                                paint_on_baseline(
                                    ui.painter(),
                                    sh,
                                    m,
                                    r.left() + 30.0,
                                    r.center().y + m.ascender_h * 0.5,
                                );
                                if resp.clicked() {
                                    commit_new_folder = Some((parent, new_name.clone()));
                                }
                            }
                        });

                    // Quiet link-update note for Move when wiki-links are affected.
                    if let FuzzyMoveTarget::Move(ids) = target {
                        if let Some(cand) = matched.get(selected_idx) {
                            let change = Change::Move { ids: ids.to_vec(), to: cand.id };
                            super::sheet_links::show_link_plan(app, ui, t, queue, &change);
                        }
                    }

                    // 28pt keyboard footer legend matching the `⌘K` Command Palette.
                    ui.add_space(4.0);
                    let foot_w = pal_w - 20.0;
                    let (fsep, _) = ui.allocate_exact_size(vec2(foot_w, 1.0), Sense::hover());
                    ui.painter().hline(
                        fsep.left()..=fsep.right(),
                        fsep.top() + 0.5,
                        Stroke::new(1.0, ds.cs.neutral.border_subtle()),
                    );
                    let (foot_r, _) = ui.allocate_exact_size(vec2(foot_w, 28.0), Sense::hover());
                    let verb = if is_move { "Move" } else { "Save" };
                    let footer_txt = format!(
                        "↑↓ Navigate  ·  ⏎ {verb}  ·  Esc Close     {} folder{}",
                        matched.len(),
                        if matched.len() == 1 { "" } else { "s" }
                    );
                    let (fsh, fm) = prepare_custom(
                        ui.ctx(),
                        &footer_txt,
                        TextRole::Kicker.size(),
                        TextRole::Kicker.line_height(),
                        Weight::Regular,
                        ds.cs.muted_text,
                        (foot_w - 4.0).max(60.0),
                        1,
                        false,
                        false,
                    );
                    paint_on_baseline(
                        ui.painter(),
                        fsh,
                        fm,
                        foot_r.left() + 2.0,
                        foot_r.center().y + fm.ascender_h * 0.5,
                    );
                })
                .response;

            let r = inner.rect;
            let mut shapes = vec![
                el.surface.overlay_shadow_shape(r, radius, &ds.cs),
                egui::Shape::rect_filled(r, corners, bg),
            ];
            if stroke != Stroke::NONE {
                shapes.push(egui::Shape::rect_stroke(r, corners, stroke, StrokeKind::Inside));
            }
            ui.painter().set(frame_idx, egui::Shape::Vec(shapes));
        });

    if let Some(dest_id) = commit_existing {
        clear_fuzzy_palette_state(ctx, key);
        match target {
            FuzzyMoveTarget::Move(_) => {
                queue.push(A::MoveSelect(dest_id));
                queue.push(A::ConfirmMove);
            }
            FuzzyMoveTarget::AcceptShare { .. } => {
                queue.push(A::AcceptShareDest(dest_id));
                queue.push(A::ConfirmAcceptShare);
            }
        }
    } else if let Some((parent, folder_name)) = commit_new_folder {
        clear_fuzzy_palette_state(ctx, key);
        match target {
            FuzzyMoveTarget::Move(ids) => {
                queue.push(A::MoveToNewFolder { ids: ids.to_vec(), parent, name: folder_name });
            }
            FuzzyMoveTarget::AcceptShare { id, name } => {
                queue.push(A::AcceptShareToNewFolder {
                    id,
                    share_name: name.to_owned(),
                    parent,
                    folder_name,
                });
            }
        }
    } else {
        ctx.data_mut(|d| {
            d.insert_temp(query_id, query);
            d.insert_temp(idx_id, selected_idx);
        });
    }
}

pub(crate) fn clear_fuzzy_palette_state(ctx: &egui::Context, key: &'static str) {
    ctx.data_mut(|d| {
        d.remove::<String>(Id::unique((key, "query")));
        d.remove::<usize>(Id::unique((key, "idx")));
        d.remove::<bool>(Id::unique((key, "need_focus")));
    });
}

pub(crate) fn show_decline_share(
    ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>, id: Uuid, name: &str,
) {
    let layer = egui::LayerId::new(Order::Foreground, Id::unique("shell_decline_share"));
    if sheet_dim(ctx, Id::unique("shell_decline_share_dim"), layer) {
        queue.push(A::CloseModal);
    }

    Area::new(Id::unique("shell_decline_share"))
        .order(Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .fade_in(false)
        .show(ctx, |ui| {
            // Pure confirm (delete): muted title · Md · bold summary · Md · danger footer.
            // Identity lives in the summary — no second title/subject line.
            sheet_panel_fit(ui, t, 340.0, |ui| {
                if sheet_title_muted(ui, t, "Decline") {
                    queue.push(A::CloseModal);
                }
                ui.add(Spacer::new(Space::Md));
                paint_decline_summary(ui, t, name);
                ui.add(Spacer::new(Space::Md));
                let foot = sheet_footer(
                    ui,
                    t,
                    "Decline",
                    SheetFooterOpts::default()
                        .danger(true)
                        .divider(false)
                        .primary_shortcut(shortcut_return()),
                );
                if foot.cancel {
                    queue.push(A::CloseModal);
                }
                if foot.primary {
                    queue.push(A::ConfirmDeclineShare(id));
                }
            });
        });
}

/// You will lose access to **name**.
fn paint_decline_summary(ui: &mut egui::Ui, t: &Theme, name: &str) {
    use workspace_rs::widgets::GlyphonLabel;
    let name = display_file_name(name);
    let ink = t.neutral_fg();
    let fs = TypeRole::Body.size();
    let lh = TypeRole::Body.line_height();
    let max_w = crate::components::ui_width(ui).max(1.0);
    ui.add(
        GlyphonLabel::new_rich(
            vec![("You will lose access to ", false), (name, true), (".", false)],
            ink,
        )
        .font_size(fs)
        .line_height(lh)
        .max_width(max_w),
    );
}

pub(crate) fn show_import_parent(
    app: &ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>,
    paths: &[std::path::PathBuf], dest: Option<Uuid>,
    plan: Option<&workspace_rs::import::ImportPlan>, planning: bool,
) {
    // Summary subject only (no second title line) — same as Move / Accept.
    let subject = match paths.len() {
        0 => "files".into(),
        1 => paths[0]
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into()),
        n => format!("{n} items"),
    };
    folder_picker_sheet(
        app,
        ctx,
        t,
        queue,
        "shell_import_parent",
        "Import",
        &subject,
        "Choose a folder to import into.",
        "Import",
        dest,
        &[],
        FolderPickKind::ImportParent,
        plan,
        planning,
    );
}

fn kind_is_import(kind: FolderPickKind) -> bool {
    matches!(kind, FolderPickKind::ImportParent)
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
enum FolderPickKind {
    Move,
    AcceptShare,
    ImportParent,
}

fn folder_picker_sheet(
    app: &ShellApp, ctx: &egui::Context, t: &Theme, queue: &mut Vec<Action>, salt: &str,
    action: &str, subject: &str, hint: &str, primary: &str, dest: Option<Uuid>, exclude: &[Uuid],
    kind: FolderPickKind, plan: Option<&workspace_rs::import::ImportPlan>, planning: bool,
) {
    let layer = egui::LayerId::new(Order::Foreground, Id::unique(salt));
    if sheet_dim(ctx, Id::unique(format!("{salt}_dim")), layer) {
        queue.push(A::CloseModal);
    }

    // Expand state shared for this picker salt; seed once toward `dest` / exclude parents.
    let exp_id = Id::unique(("shell_folder_pick_exp", salt));
    let mut expanded: std::collections::HashSet<Uuid> =
        ctx.data(|d| d.get_temp(exp_id)).unwrap_or_default();
    if expanded.is_empty() {
        if let Some(ready) = app.session.ready() {
            let files = ready.workspace.files.read().unwrap();
            expanded.insert(files.root().id);
            if let Some(d) = dest {
                super::tree::expand_ancestors_of(&*files, d, &mut expanded);
            }
            // Expand ancestors so each moved item is visible in the dest tree.
            for id in exclude {
                super::tree::expand_ancestors_of(&*files, *id, &mut expanded);
            }
        }
    }

    Area::new(Id::unique(salt))
        .order(Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .fade_in(false)
        .show(ctx, |ui| {
            sheet_panel_fit(ui, t, 360.0, |ui| {
                if sheet_title_muted(ui, t, action) {
                    queue.push(A::CloseModal);
                }
                // Identity lives in the commit summary only (`subject` is for that
                // line — never a second title under the muted chrome).
                ui.add(Spacer::new(Space::Md));
                ui.label(TypeRole::Body.rich(hint).color(t.neutral_fg()));
                ui.add(Spacer::new(Space::Sm));
                // Flush sticky fills + Outside hairline (not Frame Inside).
                let tree_h = super::tree::folder_tree_default_height();
                let tw = crate::components::ui_width(ui);
                let (slot, _) =
                    ui.allocate_exact_size(egui::vec2(tw, tree_h), egui::Sense::hover());
                crate::components::paint_plate_shadow(
                    ui,
                    slot,
                    crate::components::Radius::Control.corner(),
                    t.neutral_bg(),
                    crate::components::pin_shadow(t),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(slot), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_clip_rect(slot.intersect(ui.clip_rect()));
                    if let Some(id) = super::tree::show_folder_tree(
                        app,
                        ui,
                        t,
                        &mut expanded,
                        dest,
                        exclude,
                        salt,
                        tree_h,
                    ) {
                        match kind {
                            FolderPickKind::Move => queue.push(A::MoveSelect(id)),
                            FolderPickKind::AcceptShare => queue.push(A::AcceptShareDest(id)),
                            FolderPickKind::ImportParent => queue.push(A::ImportParentSelect(id)),
                        }
                    }
                });
                // Commit copy when a folder is chosen (footer spacing: Xl · copy · Md · footer).
                // Move has its own cascade summary; Accept/Import use a simple dest line.
                let show_summary = dest.is_some();
                if show_summary {
                    ui.add(Spacer::new(Space::Xl));
                    match kind {
                        FolderPickKind::Move => {
                            move_summary_line(ui, t, app, exclude, dest);
                            if let Some(to) = dest {
                                let change = Change::Move { ids: exclude.to_vec(), to };
                                super::sheet_links::show_link_plan(app, ui, t, queue, &change);
                            }
                        }
                        FolderPickKind::AcceptShare => {
                            dest_action_summary(ui, t, app, subject, "will be saved to", dest)
                        }
                        FolderPickKind::ImportParent => match plan {
                            Some(plan) => import_plan_block(ui, t, app, queue, plan),
                            None => {
                                let name = display_file_name(subject);
                                sentence(ui, t, &format!("Counting the files in **{name}**…"))
                            }
                        },
                    }
                }
                ui.add(Spacer::new(Space::Md));
                let foot = sheet_footer(
                    ui,
                    t,
                    primary,
                    SheetFooterOpts::default()
                        .divider(false)
                        .primary_enabled(
                            dest.is_some()
                                && (!kind_is_import(kind)
                                    || (!planning
                                        && plan.is_some_and(|p| {
                                            p.writes() > 0 && p.over_cap().is_none()
                                        }))),
                        )
                        .primary_shortcut(shortcut_enter()),
                );
                if foot.cancel {
                    queue.push(A::CloseModal);
                }
                if foot.primary {
                    match kind {
                        FolderPickKind::Move => queue.push(A::ConfirmMove),
                        FolderPickKind::AcceptShare => queue.push(A::ConfirmAcceptShare),
                        FolderPickKind::ImportParent => queue.push(A::ConfirmImportParent),
                    }
                }
            });
        });

    ctx.data_mut(|d| d.insert_temp(exp_id, expanded));
}

/// **subject** {verb} **/path/**. — Accept / Import commit line (move has its own).
fn dest_action_summary(
    ui: &mut egui::Ui, t: &Theme, app: &ShellApp, subject: &str, verb: &str, dest: Option<Uuid>,
) {
    use workspace_rs::widgets::GlyphonLabel;

    let Some(dest) = dest else {
        return;
    };
    let path = folder_path_slash(app, Some(dest));
    let subject = display_file_name(subject);
    let ink = t.neutral_fg();
    let fs = TypeRole::Body.size();
    let lh = TypeRole::Body.line_height();
    let max_w = crate::components::ui_width(ui).max(1.0);
    let mid = format!(" {verb} ");
    ui.add(
        GlyphonLabel::new_rich(
            vec![(subject, true), (mid.as_str(), false), (path.as_str(), true), (".", false)],
            ink,
        )
        .font_size(fs)
        .line_height(lh)
        .max_width(max_w),
    );
}

/// What an import will do: what comes in and where, then what's skipped, then
/// how it sits against the account's cap with ways to make it fit.
fn import_plan_block(
    ui: &mut egui::Ui, t: &Theme, app: &ShellApp, queue: &mut Vec<Action>,
    plan: &workspace_rs::import::ImportPlan,
) {
    use crate::components::domain::import_card::count;
    use crate::components::{Button, form_group, form_row_detail, form_toggle_detail};
    use workspace_rs::import;

    let path = match folder_path_slash(app, Some(plan.dest())).as_str() {
        "/" => "Home".to_owned(),
        p => p.to_owned(),
    };
    let subject = display_file_name(&plan.subject).to_owned();
    let premium = plan.room.is_some_and(|r| r.premium());

    let sum = plan.summary();
    let writes = plan.writes();
    // Owned pieces first; the label borrows them.
    let (files, noun) = (count(writes), plural(writes, "file"));
    // Stored the way the account counts it: compressed, encrypted, a fee per new file.
    let size = si_bytes(sum.stored_bytes);
    let mut skips: Vec<String> = Vec::new();
    if sum.same > 0 {
        skips.push(format!("**{}** existing {}", count(sum.same), plural(sum.same, "file")));
    }
    for k in &plan.skip.kinds {
        let n = plan
            .kinds
            .iter()
            .find(|(x, _)| x == k)
            .map_or(0, |(_, s)| s.files);
        skips.push(format!("**{}** {}", count(n), import::noun(*k, n)));
    }
    let hidden = plan.ignored_names(import::IgnoreReason::Hidden);
    match hidden.len() {
        0 => {}
        1..=3 => skips.extend(hidden.iter().map(|n| format!("**{n}**"))),
        _ => skips.push(format!("**{}** hidden files", count(sum.hidden))),
    }

    // Once some of the folder is already here, the count and size are only what changes.
    let (added, replaced) = (sum.new, sum.changed);
    let mut text = if !plan.found_anything() {
        String::new()
    } else if writes == 0 {
        format!("**{subject}** in **{path}** is up to date.")
    } else if sum.same == 0 && replaced == 0 {
        format!("**{subject}** (**{files}** {noun}, **{size}**) will be imported into **{path}**.")
    } else {
        let mut parts = Vec::new();
        if added > 0 {
            parts.push(format!("adding **{}** {}", count(added), plural(added, "file")));
        }
        if replaced > 0 {
            parts.push(format!("replacing **{}** {}", count(replaced), plural(replaced, "file")));
        }
        format!(
            "**{subject}** will be imported into **{path}**, {} (**{size}**).",
            parts.join(" and ")
        )
    };
    if !skips.is_empty() {
        text.push_str(&format!(" {} will be skipped.", series(&skips)));
    }
    let unreadable = plan.ignored_names(import::IgnoreReason::Unreadable);
    match unreadable.len() {
        0 => {}
        1..=3 => {
            let names: Vec<_> = unreadable.iter().map(|n| format!("**{n}**")).collect();
            text.push_str(&format!(" {} couldn’t be read.", series(&names)));
        }
        _ => text.push_str(&format!(" **{}** files couldn’t be read.", count(sum.unreadable))),
    }
    let refused: Vec<_> = plan
        .refused_names()
        .iter()
        .map(|n| format!("**{n}**"))
        .collect();
    match refused.len() {
        0 => {}
        1 => text.push_str(&format!(" {} is a link, so it can’t be imported.", refused[0])),
        2..=3 => {
            text.push_str(&format!(" {} are links, so they can’t be imported.", series(&refused)))
        }
        n => text.push_str(&format!(" **{}** links can’t be imported.", count(n))),
    }
    sentence(ui, t, text.trim_start());
    if let Some((after, cap)) = plan.over_cap() {
        let over_text = if premium {
            let (after, cap) = (si_bytes(after), si_bytes(cap));
            format!(
                "This import brings your account to **{after}**, over its **{cap}** limit. Reduce the size of the import."
            )
        } else {
            // How far over, since the total and the cap can round to the same size.
            let (over, cap) = (si_bytes(after - cap), si_bytes(cap));
            format!(
                "This import goes over the **{cap}** free tier limit by **{over}**. Reduce the size of the import or upgrade to premium."
            )
        };
        ui.add(Spacer::new(Space::Sm));
        sentence(ui, t, &over_text);
    }

    if !plan.whole_over_cap() {
        return;
    }
    // Ways to fit: each kind there is, or Premium.
    ui.add(Spacer::new(Space::Md));
    form_group(ui, t, |ui| {
        for (i, (kind, total)) in plan.kinds.iter().enumerate() {
            if i > 0 {
                ui.add(Spacer::new(Space::Sm));
            }
            let mut on = plan.skip.kinds.contains(kind);
            let label = format!("Skip all {}", import::plural(*kind));
            let detail = format!(
                "{} {}, {}",
                count(total.files),
                plural(total.files, "file"),
                si_bytes(total.added_bytes)
            );
            if form_toggle_detail(ui, t, &label, &detail, &mut on).changed() {
                queue.push(A::ImportSkipKind(*kind));
            }
        }
        if premium {
            return;
        }
        ui.add(Spacer::new(Space::Sm));
        form_row_detail(ui, t, "Bring everything", "Premium holds 30 GB", |ui| {
            if Button::secondary(t, "Upgrade").show(ui).clicked() {
                queue.push(A::ImportUpgrade);
            }
        });
    });
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { one.to_owned() } else { format!("{one}s") }
}

/// "a", "a and b", "a, b, and c".
fn series(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// A paragraph with `**…**` spans bold, wrapped to the sheet.
fn sentence(ui: &mut egui::Ui, t: &Theme, text: &str) {
    use workspace_rs::widgets::GlyphonLabel;
    // A leading "." forbids a line break before it (UAX #14 LB13); ZWSP allows one.
    let text = text.replace(" **.", " \u{200B}**.");
    let spans: Vec<(&str, bool)> = text
        .split("**")
        .enumerate()
        .filter(|(_, s)| !s.is_empty())
        .map(|(i, s)| (s, i % 2 == 1))
        .collect();
    let max_w = crate::components::ui_width(ui).max(1.0);
    ui.add(
        GlyphonLabel::new_rich(spans, t.neutral_fg())
            .font_size(TypeRole::Body.size())
            .line_height(TypeRole::Body.line_height())
            .max_width(max_w),
    );
}

/// SI bytes the way the usage bar reads them: 142 MB, with a no-break space so the
/// number and its unit stay on one line.
fn si_bytes(b: u64) -> String {
    let units = [("GB", 1e9), ("MB", 1e6), ("KB", 1e3)];
    for (u, f) in units {
        if b as f64 >= f {
            let v = b as f64 / f;
            return if v < 10.0 { format!("{v:.1}\u{a0}{u}") } else { format!("{v:.0}\u{a0}{u}") };
        }
    }
    format!("{b}\u{a0}bytes")
}

#[cfg(test)]
mod tests {
    use egui::{Event, Id, Key, Modifiers, pos2};
    use workspace_rs::file_cache::FilesExt;

    use crate::shell::action::{Action as A, CreateKind, CreateLoc, Modal, SettingsCat};
    use crate::shell::test_harness::HeadlessShell;

    #[test]
    fn move_palette_keyboard_nav_and_modal_isolation() {
        let mut h = HeadlessShell::new();

        // Open a Folder Tab and focus its search input, then open Move modal over it.
        h.app.push(A::OpenFolderNewTab(h.vault.root_id));
        h.step(vec![]);
        let folder_search_edit = Id::unique("folder_tab_search_input").with("edit");
        h.ctx.memory_mut(|m| m.request_focus(folder_search_edit));
        h.step(vec![]);

        h.app.push(A::OpenMove(vec![h.vault.alpha_id]));
        h.step(vec![]);
        h.step(vec![]);
        assert!(matches!(h.app.modal, Some(Modal::Move { .. })));

        // Typing into the Move palette must NOT leak into the underlying Folder View search box!
        h.type_text("Proj");
        let folder_query = match h.ready().workspace.current_dest() {
            Some(workspace_rs::tab::Destination::Search(st)) => st.query.clone(),
            _ => String::new(),
        };
        assert!(
            folder_query.is_empty(),
            "typing in Move modal must never leak into underlying Folder View search input"
        );

        // Clear Move query and verify ↑/↓ and Tab/Shift+Tab cycle rows even with a stationary pointer.
        let q_id = Id::unique(("shell_move_palette", "query"));
        let sel_id = Id::unique(("shell_move_palette", "idx"));
        h.ctx.data_mut(|d| {
            d.insert_temp(q_id, String::new());
            d.insert_temp(sel_id, 0usize);
        });
        h.step(vec![Event::PointerMoved(pos2(600.0, 150.0))]);
        h.press_key(Key::ArrowDown, Modifiers::NONE);
        let idx1 = h.ctx.data(|d| d.get_temp::<usize>(sel_id)).unwrap_or(0);
        assert_eq!(idx1, 1, "ArrowDown must advance Move palette selection past stationary pointer");

        h.press_key(Key::Tab, Modifiers::NONE);
        let idx2 = h.ctx.data(|d| d.get_temp::<usize>(sel_id)).unwrap_or(0);
        assert_eq!(idx2, 2, "Tab must advance Move palette selection");

        h.press_key(Key::Tab, Modifiers::SHIFT);
        let idx3 = h.ctx.data(|d| d.get_temp::<usize>(sel_id)).unwrap_or(0);
        assert_eq!(idx3, 1, "Shift+Tab must step Move palette selection backward");

        // Escape closes the Move palette cleanly.
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.modal.is_none(), "Esc must close Move palette");

        // Reopen Move palette, filter to "Journal", press Enter -> moves `Alpha.md` into `Journal`.
        h.app.push(A::OpenMove(vec![h.vault.alpha_id]));
        h.step(vec![]);
        h.type_text("Journal");
        h.press_key(Key::Enter, Modifiers::NONE);
        assert!(h.app.modal.is_none(), "Enter must commit Move palette");
        let moved_parent = h
            .ready()
            .workspace
            .files
            .read()
            .unwrap()
            .get_by_id(h.vault.alpha_id)
            .unwrap()
            .parent;
        assert_eq!(moved_parent, h.vault.journal_id);

        // Modal::Create { picking: true }: Esc exits picker instead of dismissing the whole sheet,
        // and Enter does not commit while picking.
        h.app.modal = Some(Modal::Create {
            name: "Draft.md".into(),
            kind: CreateKind::Note,
            name_dirty: false,
            loc: CreateLoc::Root,
            alongside: None,
            chosen: None,
            parent: Some(h.vault.root_id),
            picking: true,
            error: None,
        });
        h.step(vec![]);
        h.press_key(Key::Enter, Modifiers::NONE);
        assert!(
            matches!(h.app.modal, Some(Modal::Create { picking: true, .. })),
            "Enter while Create folder picker is open must not commit creation"
        );
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(
            matches!(h.app.modal, Some(Modal::Create { picking: false, .. })),
            "Esc while Create folder picker is open must close the picker first"
        );
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.modal.is_none(), "second Esc closes Create sheet");

        // Modal::Settings (no confirm subpanel): Enter is NOT swallowed by process_keys, Esc closes.
        h.app.modal = Some(Modal::Settings { cat: SettingsCat::Account });
        h.step(vec![]);
        h.press_key(Key::Escape, Modifiers::NONE);
        assert!(h.app.modal.is_none(), "Esc must close Settings modal");
    }
}
