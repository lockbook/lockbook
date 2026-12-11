//! `SW2` Animated Hybrid Expansion Folder View Switcher (`Files | Activity | Mind Map`).
//!
//! Lives inside the `38pt` Universal Object Bar whenever the active destination is a
//! Folder (`BrowseMode::Folder`, `BrowseMode::FolderActivity`, or `Destination::MindMap`).
//! Inactive segments sit as quiet icon-only pills (`~28pt`); the active segment smoothly
//! expands to `[Icon] Label` (~200ms cubic ease-out) while the accent-tinted capsule glides
//! between segments in track-relative coordinates so window resizes never cause drift.

use egui::{CornerRadius, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use lb::Uuid;
use workspace_rs::search::BrowseMode;
use workspace_rs::tab::Destination;

use crate::components::ds::{
    self, DesktopDs,
    kit::button::{ButtonSize, keyboard_focus_visible},
    kit::elements::{SelectionBorder, paint_icon_centered},
    kit::text::{TextRole, Weight, paint_on_baseline, prepare_custom},
};
use crate::components::{STROKE_HAIRLINE, phosphor};
use crate::shell::ShellApp;
use crate::shell::action::{Action, Action as A};

use super::object_bar::ObjectBarTarget;

const TRACK_H: f32 = ButtonSize::Compact.height();
const TRACK_PAD: f32 = 2.0;
const COLLAPSED_SEG_W: f32 = 28.0;
const ICON_SIZE: f32 = 13.5;
const ICON_LABEL_GAP: f32 = 5.5;
const EXPANDED_PAD_L: f32 = 9.0;
const EXPANDED_PAD_R: f32 = 10.5;
const ANIM_SECS: f32 = 0.20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FolderViewMode {
    Files,
    Activity,
    MindMap,
}

impl FolderViewMode {
    const ALL: [Self; 3] = [Self::Files, Self::Activity, Self::MindMap];

    const fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Activity => "Activity",
            Self::MindMap => "Mind Map",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Files => phosphor::SQUARES_FOUR,
            Self::Activity => phosphor::PULSE,
            Self::MindMap => phosphor::GRAPH,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Files => 0,
            Self::Activity => 1,
            Self::MindMap => 2,
        }
    }

    fn action(self, folder_id: Uuid) -> Action {
        match self {
            Self::Files => A::OpenFolder(folder_id),
            Self::Activity => A::OpenFolderActivity(folder_id),
            Self::MindMap => A::OpenFolderMindMap(folder_id),
        }
    }
}

/// Resolve the active folder id and view mode when the Object Bar should display the
/// `SW2` folder view switcher (`Files | Activity | Mind Map`).
pub fn active_folder_view(
    app: &ShellApp, target: ObjectBarTarget,
) -> Option<(Uuid, FolderViewMode)> {
    let ObjectBarTarget::File(folder_id) = target else {
        return None;
    };
    let ready = app.session.ready()?;
    let dest = ready.workspace.current_dest()?;
    let mode = match dest {
        Destination::Search(st) if st.browse == BrowseMode::Folder => FolderViewMode::Files,
        Destination::Search(st) if st.browse == BrowseMode::FolderActivity => {
            FolderViewMode::Activity
        }
        Destination::MindMap(_) => FolderViewMode::MindMap,
        _ => return None,
    };
    Some((folder_id, mode))
}

fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    1.0 - (1.0 - clamped).powi(3)
}

/// Render the `SW2` animated hybrid-expansion switcher right-aligned to `*right_x`
/// inside the `38pt` Object Bar, updating `*right_x` to the left of the switcher.
#[allow(clippy::too_many_arguments)]
pub fn show_in_bar(
    ui: &mut Ui, ds: &DesktopDs, right_x: &mut f32, cy: f32, gap: f32, folder_id: Uuid,
    active: FolderViewMode, queue: &mut Vec<Action>,
) {
    let ctx = ui.ctx();
    let el = ds.el();

    // Subtle hairline divider between the switcher and the trailing `•••` actions button.
    *right_x -= 4.0;
    ui.painter().vline(
        *right_x,
        (cy - 7.0)..=(cy + 7.0),
        Stroke::new(STROKE_HAIRLINE, ds.cs.neutral.border_subtle()),
    );
    *right_x -= 6.0;

    // Measure each segment's expanded width & animate its expansion factor smoothly.
    let mut seg_widths = [COLLAPSED_SEG_W; 3];
    let mut seg_ease = [0.0f32; 3];
    let mut shaped_labels = Vec::with_capacity(3);

    for (i, mode) in FolderViewMode::ALL.into_iter().enumerate() {
        let is_active = mode == active;
        let anim_id = Id::unique(("sw2_seg_expand", i));
        let raw_t = ctx.animate_value_with_time(anim_id, if is_active { 1.0 } else { 0.0 }, ANIM_SECS);
        let ease_t = ease_out_cubic(raw_t);
        seg_ease[i] = ease_t;

        let (sh, m) = prepare_custom(
            ctx,
            mode.label(),
            TextRole::Caption.size(),
            TextRole::Caption.line_height(),
            Weight::Strong,
            ds.cs.accent().text_high(),
            120.0,
            1,
            false,
            false,
        );
        let expanded_w =
            (EXPANDED_PAD_L + ICON_SIZE + ICON_LABEL_GAP + m.box_rect.width() + EXPANDED_PAD_R)
                .ceil();
        seg_widths[i] = COLLAPSED_SEG_W + (expanded_w - COLLAPSED_SEG_W) * ease_t;
        shaped_labels.push((sh, m));
    }

    let inner_w: f32 = seg_widths.iter().sum();
    let track_w = inner_w + TRACK_PAD * 2.0;
    let track_r = Rect::from_center_size(pos2(*right_x - track_w * 0.5, cy), vec2(track_w, TRACK_H));
    let outer_radius = el.corner.control_radius(TRACK_H).clamp(6.0, 9.0);
    let inner_radius = (outer_radius - 2.0).max(4.0);

    // Outer segmented track capsule (borderless surface fill matching `SecondaryStyle::Plate`).
    ui.painter().rect_filled(
        track_r,
        CornerRadius::same(outer_radius.round() as u8),
        ds.cs.neutral.subtle_bg(),
    );

    // Compute per-segment rects inside the track.
    let inner_h = TRACK_H - TRACK_PAD * 2.0;
    let inner_top = track_r.top() + TRACK_PAD;
    let mut seg_rects = [Rect::NOTHING; 3];
    let mut sx = track_r.left() + TRACK_PAD;
    for i in 0..3 {
        seg_rects[i] = Rect::from_min_size(pos2(sx, inner_top), vec2(seg_widths[i], inner_h));
        sx += seg_widths[i];
    }

    // Gliding accent capsule in track-relative coordinates so window resizes never jump.
    let active_r = seg_rects[active.index()];
    let target_rel_l = active_r.left() - track_r.left();
    let target_rel_r = active_r.right() - track_r.left();
    let rel_l_id = Id::unique("sw2_capsule_rel_l");
    let rel_r_id = Id::unique("sw2_capsule_rel_r");
    let cap_rel_l = ctx.animate_value_with_time(rel_l_id, target_rel_l, ANIM_SECS);
    let cap_rel_r = ctx.animate_value_with_time(rel_r_id, target_rel_r, ANIM_SECS);
    let cap_rect = Rect::from_min_max(
        pos2(track_r.left() + cap_rel_l, inner_top),
        pos2(track_r.left() + cap_rel_r.max(cap_rel_l + COLLAPSED_SEG_W), inner_top + inner_h),
    );

    let cap_corners = CornerRadius::same(inner_radius.round() as u8);
    ui.painter()
        .rect_filled(cap_rect, cap_corners, ds.cs.accent().ui_bg());
    let cap_stroke = match el.selection_border {
        SelectionBorder::None => Stroke::NONE,
        SelectionBorder::Subtle => Stroke::new(1.0, ds.cs.accent().border_subtle()),
        SelectionBorder::Crisp => Stroke::new(1.0, ds.cs.accent().border()),
    };
    if cap_stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(cap_rect, cap_corners, cap_stroke, StrokeKind::Inside);
    }

    // Interact & paint each segment's icon + smoothly fading label.
    for (i, (mode, (sh, m))) in FolderViewMode::ALL
        .into_iter()
        .zip(shaped_labels.into_iter())
        .enumerate()
    {
        let seg_r = seg_rects[i];
        let is_active = mode == active;
        let ease_t = seg_ease[i];
        let resp = ui.interact(
            seg_r,
            ui.scope_id().with(("sw2_seg", i)),
            Sense::click(),
        );
        if resp.hovered() {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        if !is_active && resp.hovered() {
            ui.painter()
                .rect_filled(seg_r, cap_corners, ds.cs.neutral.ui_bg_hover());
        }
        if resp.has_focus() && keyboard_focus_visible(ctx) {
            el.focus_ring.paint(ui.painter(), seg_r, inner_radius, &ds.cs);
        }

        let icon_ink = if is_active {
            ds.cs.accent().text_high()
        } else if resp.hovered() {
            ds.cs.neutral.text_high()
        } else {
            ds.cs.neutral.text_low()
        };

        // Smoothly interpolate icon center from centered (collapsed) to leading (expanded).
        let collapsed_cx = seg_r.center().x;
        let expanded_cx = seg_r.left() + EXPANDED_PAD_L + ICON_SIZE * 0.5;
        let icon_cx = collapsed_cx + (expanded_cx - collapsed_cx) * ease_t;
        paint_icon_centered(
            ui.painter(),
            pos2(icon_cx, seg_r.center().y),
            mode.icon(),
            ICON_SIZE,
            el.icon_active.resolve(el.icon_style, is_active),
            icon_ink,
        );

        // Fade label in cleanly once expansion crosses 45% width.
        let label_alpha = ((ease_t - 0.45) / 0.55).clamp(0.0, 1.0);
        if label_alpha > 0.01 {
            let label_x = expanded_cx + ICON_SIZE * 0.5 + ICON_LABEL_GAP;
            let clip_painter = ui.painter().with_clip_rect(seg_r);
            if label_alpha > 0.99 {
                paint_on_baseline(&clip_painter, sh, m, label_x, seg_r.center().y + m.ascender_h * 0.5);
            } else {
                let (faded_sh, faded_m) = prepare_custom(
                    ctx,
                    mode.label(),
                    TextRole::Caption.size(),
                    TextRole::Caption.line_height(),
                    Weight::Strong,
                    ds.cs.accent().text_high().gamma_multiply(label_alpha),
                    120.0,
                    1,
                    false,
                    false,
                );
                paint_on_baseline(
                    &clip_painter,
                    faded_sh,
                    faded_m,
                    label_x,
                    seg_r.center().y + faded_m.ascender_h * 0.5,
                );
            }
        }

        if !is_active {
            ds::show_tooltip(ctx, ds, &resp, mode.label(), None);
        }

        if resp.clicked() && !is_active {
            queue.push(mode.action(folder_id));
        }
    }

    *right_x = track_r.left() - gap;
}
