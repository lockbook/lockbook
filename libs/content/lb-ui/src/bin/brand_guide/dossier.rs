//! Side-by-side Component Index (Pokédex-style inspector).
//!
//! Opens beside the spatial dependency map whenever a component is selected.
//! Deliberately quiet and editorial: clean Pokédex entry header, inline
//! Dota-Shop `From` / `Into` recipe pills (hovering highlights the
//! corresponding node on the map), live interactive specimen, and concise
//! design notes.

use std::collections::VecDeque;

use egui::{CursorIcon, Key, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use workspace_rs::style::phosphor;

use lb_ui::core::{
    ActionCatalog, ActionId, AnimChannel, FocusAxis, FocusSlot, FocusStep, FrameEffects,
    FrameInput, Insets, KeyChord, MeasureCtx, MotionToken, PaintCtx, Presence, PresenceStyle,
    ScopeId, Slot, arrow_direction, col_place, is_activate_key, pad, row_place,
    tab_direction,
};
use lb_ui::primitives::{
    Interact, badge,
    button::{self, Variant},
    checkbox::{self, CheckState},
    status::{self, paint_progress_bar, paint_spinner, paint_status_dot},
};
use lb_ui::registry::{
    CATALOG, ComponentId, ComponentStatus, reduced_builds_into, reduced_built_from,
};
use lb_ui::tokens::{
    ColorSystem, FileIcon, FileIconTone, Hue, IconVariant, Ink, Radii, ShapedText, Space, SurfaceGround, TextRole, Weight, hairline, lerp_color, paint_card,
    paint_file_icon, paint_focus_halo, paint_icon_centered, shape_role,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoPane {
    FileTree,
    Editor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoTreeItem {
    Roadmap,
    Ideas,
}

impl DemoTreeItem {
    const ALL: [Self; 2] = [Self::Roadmap, Self::Ideas];

    const fn label(self) -> &'static str {
        match self {
            Self::Roadmap => "roadmap.md",
            Self::Ideas => "ideas.md",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoEditorItem {
    Bold,
    Copy,
}

impl DemoEditorItem {
    const ALL: [Self; 2] = [Self::Bold, Self::Copy];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoModalItem {
    Cancel,
    Confirm,
}

impl DemoModalItem {
    const ALL: [Self; 2] = [Self::Cancel, Self::Confirm];
}

const S_DEMO_APP: ScopeId = ScopeId("demo.workspace");
const S_DEMO_TREE: ScopeId = ScopeId("demo.file_tree");
const S_DEMO_EDITOR: ScopeId = ScopeId("demo.editor");
const S_DEMO_MODAL: ScopeId = ScopeId("demo.modal");

const A_DEMO_MODAL_OPEN: ActionId = ActionId("demo.modal.open");
const A_DEMO_DUP_FILE: ActionId = ActionId("demo.file.duplicate");
const A_DEMO_RENAME: ActionId = ActionId("demo.file.rename");
const A_DEMO_DUP_LINE: ActionId = ActionId("demo.editor.duplicate_line");
const A_DEMO_COPY_MD: ActionId = ActionId("demo.editor.copy_md");
const A_DEMO_MODAL_CONFIRM: ActionId = ActionId("demo.modal.confirm");
const A_DEMO_MODAL_CANCEL: ActionId = ActionId("demo.modal.cancel");

pub struct FocusDemoState {
    pub pane_focus: FocusSlot<DemoPane>,
    pub tree_focus: FocusSlot<DemoTreeItem>,
    pub editor_focus: FocusSlot<DemoEditorItem>,
    pub modal_open: bool,
    pub modal_focus: FocusSlot<DemoModalItem>,
    pub tree_btns: [button::State; 2],
    pub editor_btns: [button::State; 2],
    pub modal_trigger: button::State,
    pub modal_btns: [button::State; 2],
    pub palette_rows: [Interact; 4],
    pub last_dispatch: String,
}

impl Default for FocusDemoState {
    fn default() -> Self {
        Self {
            pane_focus: FocusSlot::with(DemoPane::FileTree),
            tree_focus: FocusSlot::with(DemoTreeItem::Roadmap),
            editor_focus: FocusSlot::with(DemoEditorItem::Bold),
            modal_open: false,
            modal_focus: FocusSlot::with(DemoModalItem::Confirm),
            tree_btns: [button::State::new(); 2],
            editor_btns: [button::State::new(); 2],
            modal_trigger: button::State::new(),
            modal_btns: [button::State::new(); 2],
            palette_rows: [Interact::new(); 4],
            last_dispatch: "Tab panes · ↑↓ tree · ⌘D context · ⇧⌘M modal".to_owned(),
        }
    }
}

impl FocusDemoState {
    pub fn active_file_name(&self) -> &'static str {
        self.tree_focus.current().unwrap_or(DemoTreeItem::Roadmap).label()
    }

    pub fn build_catalog(&self) -> ActionCatalog {
        let mut cat = ActionCatalog::new();
        cat.scope(S_DEMO_APP, "Workspace").action(
            A_DEMO_MODAL_OPEN,
            "Open Modal",
            Some(KeyChord::cmd_shift(Key::M)),
        );
        match self.pane_focus.current().unwrap_or(DemoPane::FileTree) {
            DemoPane::FileTree => {
                cat.scope(S_DEMO_TREE, "File Tree")
                    .subject(self.active_file_name())
                    .action(A_DEMO_DUP_FILE, "Duplicate File", Some(KeyChord::cmd(Key::D)))
                    .action(A_DEMO_RENAME, "Rename File", Some(KeyChord::key(Key::F2)));
            }
            DemoPane::Editor => {
                cat.scope(S_DEMO_EDITOR, "Editor")
                    .subject(self.active_file_name())
                    .action(A_DEMO_DUP_LINE, "Duplicate Line", Some(KeyChord::cmd(Key::D)))
                    .action(A_DEMO_COPY_MD, "Copy Markdown", Some(KeyChord::cmd_shift(Key::C)));
            }
        }
        if self.modal_open {
            cat.modal_scope(S_DEMO_MODAL, "Confirm Delete")
                .subject(self.active_file_name())
                .action(A_DEMO_MODAL_CONFIRM, "Delete File", Some(KeyChord::key(Key::Enter)))
                .action(A_DEMO_MODAL_CANCEL, "Cancel", Some(KeyChord::key(Key::Escape)));
        }
        cat
    }

    pub fn dispatch(&mut self, action: ActionId) -> String {
        let file = self.active_file_name();
        let msg = match action {
            A_DEMO_MODAL_OPEN => {
                self.modal_open = true;
                self.modal_focus.focus(DemoModalItem::Confirm);
                "Modal opened (Tab trapped, background occluded)".to_owned()
            }
            A_DEMO_DUP_FILE => format!("File Tree → Duplicate File ({file})"),
            A_DEMO_RENAME => format!("File Tree → Rename ({file})"),
            A_DEMO_DUP_LINE => format!("Editor → Duplicate Line in {file}"),
            A_DEMO_COPY_MD => format!("Editor → Copy Markdown ({file})"),
            A_DEMO_MODAL_CONFIRM => {
                self.modal_open = false;
                format!("Modal → Deleted {file} (focus restored)")
            }
            A_DEMO_MODAL_CANCEL => {
                self.modal_open = false;
                "Modal → Cancelled (focus restored)".to_owned()
            }
            other => format!("Action {}", other.0),
        };
        self.last_dispatch = msg.clone();
        msg
    }
}

pub struct State {
    pub scroll_y: f32,
    pub recipe_hovered: Option<ComponentId>,
    pub recipe_pressed: Option<ComponentId>,
    pub btn_close: button::State,

    // Live interactive specimen states
    pub btn_variants: [button::State; 6],
    pub btn_compact: button::State,
    pub btn_default: button::State,
    pub btn_copy: button::State,
    pub btn_shortcut: button::State,
    pub btn_sb_search: button::State,
    pub sb_search_selected: bool,
    pub btn_sb_new: button::State,
    pub sb_new_selected: bool,
    pub btn_split: button::split::State,
    pub split_menu_open: bool,
    pub btn_send: button::State,
    pub btn_pin: button::State,
    pub pin_selected: bool,
    pub btn_disabled: button::State,
    pub btn_loading: button::State,

    pub motion_trigger: button::State,
    pub motion_active: bool,
    pub motion_quick: AnimChannel,
    pub motion_smooth: AnimChannel,
    pub motion_gentle: AnimChannel,
    pub motion_fade_btn: button::State,
    pub motion_fade: Presence,
    pub motion_fade_child: button::State,
    pub motion_anchored_btn: button::State,
    pub motion_anchored: Presence,
    pub motion_anchored_child: button::State,

    pub interact_pad: Interact,
    pub interact_clicks: u32,
    pub focus_demo: FocusDemoState,

    // Live interactive Checkbox specimen states
    pub cb_live_states: [checkbox::State; 3],
    pub cb_live_vals: [CheckState; 3],
    pub cb_list_parent: checkbox::State,
    pub cb_list_items: [checkbox::State; 3],
    pub cb_list_vals: [bool; 3],

    pub event_log: VecDeque<String>,
}

impl Default for State {
    fn default() -> Self {
        let mut event_log = VecDeque::with_capacity(6);
        event_log.push_front("input -> layout -> paint".to_owned());
        Self {
            scroll_y: 0.0,
            recipe_hovered: None,
            recipe_pressed: None,
            btn_close: button::State::new(),
            btn_variants: [button::State::new(); 6],
            btn_compact: button::State::new(),
            btn_default: button::State::new(),
            btn_copy: button::State::new(),
            btn_shortcut: button::State::new(),
            btn_sb_search: button::State::new(),
            sb_search_selected: false,
            btn_sb_new: button::State::new(),
            sb_new_selected: false,
            btn_split: button::split::State::new(),
            split_menu_open: false,
            btn_send: button::State::new(),
            btn_pin: button::State::new(),
            pin_selected: true,
            btn_disabled: button::State::new(),
            btn_loading: button::State::new(),
            motion_trigger: button::State::new(),
            motion_active: false,
            motion_quick: AnimChannel::settled(0.0),
            motion_smooth: AnimChannel::settled(0.0),
            motion_gentle: AnimChannel::settled(0.0),
            motion_fade_btn: button::State::new(),
            motion_fade: Presence::new(true, PresenceStyle::FADE),
            motion_fade_child: button::State::new(),
            motion_anchored_btn: button::State::new(),
            motion_anchored: Presence::new(true, PresenceStyle::TOAST),
            motion_anchored_child: button::State::new(),
            interact_pad: Interact::new(),
            interact_clicks: 0,
            focus_demo: FocusDemoState::default(),
            cb_live_states: [
                checkbox::State::settled(CheckState::Unchecked),
                checkbox::State::settled(CheckState::Checked),
                checkbox::State::settled(CheckState::Indeterminate),
            ],
            cb_live_vals: [CheckState::Unchecked, CheckState::Checked, CheckState::Indeterminate],
            cb_list_parent: checkbox::State::settled(CheckState::Indeterminate),
            cb_list_items: [
                checkbox::State::settled(CheckState::Checked),
                checkbox::State::settled(CheckState::Checked),
                checkbox::State::settled(CheckState::Unchecked),
            ],
            cb_list_vals: [true, true, false],
            event_log,
        }
    }
}

impl State {
    pub fn push_event(&mut self, msg: impl Into<String>) {
        self.event_log.push_front(msg.into());
        while self.event_log.len() > 4 {
            self.event_log.pop_back();
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub select_component: Option<ComponentId>,
    pub close_index: bool,
    /// True when an active specimen inside the Index (such as `Focus & Actions`)
    /// already handled a keyboard gesture (`Tab`, `Esc`, `⌘D`) this frame.
    pub consumed_keyboard: bool,
    pub effects: FrameEffects,
}

pub struct RecipeChipLayout {
    pub id: ComponentId,
    pub rect: Rect,
    pub label: ShapedText,
    pub is_ingredient: bool,
}

pub struct DesignSectionLayout {
    pub heading: (ShapedText, Pos2),
    pub points_tag: Option<(ShapedText, Pos2)>,
    pub paragraphs: Vec<(ShapedText, Pos2)>,
}

pub struct Layout {
    pub panel_rect: Rect,
    pub scroll_viewport: Rect,
    pub content_h: f32,

    // Header (pinned at top of side panel)
    pub header_rect: Rect,
    pub entry_dot: Pos2,
    pub entry_kicker: (ShapedText, Pos2),
    pub title: (ShapedText, Pos2),
    pub module_path: (ShapedText, Pos2),
    pub tagline: (ShapedText, Pos2),
    pub btn_close: (button::Props<'static>, button::Layout),

    // Scrollable body
    pub from_kicker: (ShapedText, Pos2),
    pub from_chips: Vec<RecipeChipLayout>,
    pub into_kicker: (ShapedText, Pos2),
    pub into_chips: Vec<RecipeChipLayout>,

    pub specimen_well: Rect,
    pub specimen: SpecimenLayout,

    pub notes_divider_y: f32,
    pub design_sections: Vec<DesignSectionLayout>,
    pub snippet_box: Rect,
    pub snippet_lines: Vec<(ShapedText, Pos2)>,
    pub refs_kicker: Option<(ShapedText, Pos2)>,
    pub ref_chips: Vec<(ShapedText, Rect)>,

    // Optional X-Ray footer (only painted when X-Ray is ON)
}

pub struct ButtonSpecimenLayout {
    pub row_labels: Vec<(ShapedText, Pos2)>,
    pub variants: Vec<(button::Props<'static>, button::Layout)>,
    pub compact: (button::Props<'static>, button::Layout),
    pub default_btn: (button::Props<'static>, button::Layout),
    pub copy: (button::Props<'static>, button::Layout),
    pub shortcut: (button::Props<'static>, button::Layout),
    pub patterns_kicker: (ShapedText, Pos2),
    pub sb_search: (button::Props<'static>, button::Layout),
    pub sb_new: (button::Props<'static>, button::Layout),
    pub split_btn: (button::split::Props<'static>, button::split::Layout),
    pub send_pill: (button::Props<'static>, button::Layout),
    pub pin: (button::Props<'static>, button::Layout),
    pub disabled: (button::Props<'static>, button::Layout),
    pub loading: (button::Props<'static>, button::Layout),
    pub focus_preview: (button::Props<'static>, button::Layout),
}

pub struct MotionSpecimenLayout {
    pub trigger: (button::Props<'static>, button::Layout),
    pub fade_btn: (button::Props<'static>, button::Layout),
    pub anchored_btn: (button::Props<'static>, button::Layout),
    pub quick_label: (ShapedText, Pos2),
    pub quick_track: Rect,
    pub smooth_label: (ShapedText, Pos2),
    pub smooth_track: Rect,
    pub gentle_label: (ShapedText, Pos2),
    pub gentle_track: Rect,
    pub fade_caption: (ShapedText, Pos2),
    pub fade_stage: Rect,
    pub fade_card: Rect,
    pub fade_badge: (badge::Props<'static>, badge::Layout),
    pub fade_child_btn: (button::Props<'static>, button::Layout),
    pub anchored_caption: (ShapedText, Pos2),
    pub anchored_stage: Rect,
    pub anchored_card: Rect,
    pub anchored_badge: (badge::Props<'static>, badge::Layout),
    pub anchored_child_btn: (button::Props<'static>, button::Layout),
}

pub struct FocusActionsDemoLayout {
    pub path_rect: Rect,
    pub path_label: ShapedText,
    pub stage_rect: Rect,
    pub tree_card: Rect,
    pub tree_title: (ShapedText, Pos2),
    pub tree_btns: [(button::Props<'static>, button::Layout); 2],
    pub editor_card: Rect,
    pub editor_title: (ShapedText, Pos2),
    pub editor_btns: [(button::Props<'static>, button::Layout); 2],
    pub modal_trigger: (button::Props<'static>, button::Layout),
    pub modal_overlay: Option<FocusDemoModalLayout>,
    pub palette_heading: (ShapedText, Pos2),
    pub palette_rows: Vec<FocusDemoActionRow>,
    pub last_line: (ShapedText, Pos2),
}

pub struct CheckboxSpecimenLayout {
    pub live_kicker: (ShapedText, Pos2),
    pub live_items: [(checkbox::Props<'static>, checkbox::Layout); 3],
    pub matrix_kicker: (ShapedText, Pos2),
    pub matrix_row_labels: [(ShapedText, Pos2); 3],
    pub matrix_cells: Vec<(checkbox::State, checkbox::Props<'static>, checkbox::Layout)>,
    pub checklist_kicker: (ShapedText, Pos2),
    pub checklist_card: Rect,
    pub checklist_divider_y: f32,
    pub checklist_parent: (checkbox::Props<'static>, checkbox::Layout),
    pub checklist_count: (ShapedText, Pos2),
    pub checklist_rows: [(Rect, checkbox::Props<'static>, checkbox::Layout, ShapedText, Pos2); 3],
}

pub enum SpecimenLayout {
    Button(Box<ButtonSpecimenLayout>),
    Checkbox(Box<CheckboxSpecimenLayout>),
    Color {
        neutral_headers: Vec<(ShapedText, Pos2)>,
        neutral_label: (ShapedText, Pos2),
        neutral_cells: Vec<Rect>,
        hue_headers: Vec<(ShapedText, Pos2)>,
        hue_rows: Vec<(ShapedText, Pos2, Vec<Rect>)>,
        on_solid_glyph: ShapedText,
    },
    Space {
        bars: Vec<(ShapedText, Rect, Rect)>,
        radii_boxes: Vec<(ShapedText, ShapedText, Rect, f32)>,
    },
    Typography {
        rows: Vec<(ShapedText, ShapedText, Pos2, Pos2)>,
    },
    Icon {
        chrome_kicker: (ShapedText, Pos2),
        chrome_cells: Vec<(Rect, &'static str, ShapedText)>,
        object_kicker: (ShapedText, Pos2),
        object_cells: Vec<(Rect, FileIcon, ShapedText)>,
    },
    Surface {
        grounds_kicker: (ShapedText, Pos2),
        grounds_strip: Rect,
        grounds: Vec<(Rect, ShapedText, ShapedText, SurfaceGround)>,
        elev_kicker: (ShapedText, Pos2),
        elev_stage: Rect,
        elev_cards: Vec<(Rect, ShapedText, ShapedText, bool)>,
    },
    Motion(Box<MotionSpecimenLayout>),
    LayoutDemo {
        budget: Rect,
        row_rects: Vec<(Rect, ShapedText)>,
        col_rects: Vec<(Rect, ShapedText)>,
    },
    InteractDemo {
        pad_rect: Rect,
        pad_label: ShapedText,
        stats_line: (ShapedText, Pos2),
    },
    FocusActionsDemo(Box<FocusActionsDemoLayout>),
    Status {
        badges: Vec<(badge::Props<'static>, badge::Layout)>,
        progress_rects: Vec<(ShapedText, Pos2, Rect, f32, status::Tone)>,
        spinner_center: Pos2,
        spinner_label: (ShapedText, Pos2),
        status_dots: Vec<(Pos2, status::Tone)>,
        status_dots_label: (ShapedText, Pos2),
    },
    Planned {
        title: (ShapedText, Pos2),
        rows: Vec<(ShapedText, badge::Props<'static>, badge::Layout, Pos2)>,
    },
}

pub struct FocusDemoModalLayout {
    pub card: Rect,
    pub title: (ShapedText, Pos2),
    pub subtitle: (ShapedText, Pos2),
    pub btns: [(button::Props<'static>, button::Layout); 2],
}

pub struct FocusDemoActionRow {
    pub action: ActionId,
    pub is_innermost: bool,
    pub rect: Rect,
    pub scope: (ShapedText, Pos2),
    pub title: (ShapedText, Pos2),
    pub shortcut: Option<(ShapedText, Pos2)>,
}

    /// **Phase 1 — Input (`&mut State`)**.
    pub fn handle_input(
        state: &mut State,
        layout: Option<&Layout>,
        input: &FrameInput,
    ) -> Output {
        let mut out = Output::default();
        let Some(lay) = layout else {
            return out;
        };

        // 1. Close button
        let r_close = button::handle_input(&mut state.btn_close, &lay.btn_close.0, Some(&lay.btn_close.1), input);
        out.effects.merge(r_close.effects);
        if r_close.clicked {
            out.close_index = true;
            return out;
        }

        // 2. Vertical scroll inside panel (1:1 trackpad wheel)
        let in_scroll = input.pointer.pos.is_some_and(|p| lay.scroll_viewport.contains(p));
        if in_scroll && input.pointer.wheel_delta.y.abs() > 0.01 {
            let max_scroll = (lay.content_h - lay.scroll_viewport.height()).max(0.0);
            state.scroll_y = (state.scroll_y - input.pointer.wheel_delta.y).clamp(0.0, max_scroll);
            out.effects.request_repaint();
        }

        // 3. Recipe chip hover & click
        let prev_hover = state.recipe_hovered;
        state.recipe_hovered = if in_scroll {
            input.pointer.pos.and_then(|pos| {
                lay.from_chips
                    .iter()
                    .chain(lay.into_chips.iter())
                    .find(|c| c.rect.contains(pos))
                    .map(|c| c.id)
            })
        } else {
            None
        };
        if state.recipe_hovered != prev_hover {
            out.effects.request_repaint();
        }
        if state.recipe_hovered.is_some() {
            out.effects.set_cursor(CursorIcon::PointingHand);
        }
        if input.pointer.primary_pressed {
            state.recipe_pressed = state.recipe_hovered;
        }
        if input.pointer.primary_released {
            if let (Some(p), Some(h)) = (state.recipe_pressed, state.recipe_hovered) {
                if p == h {
                    out.select_component = Some(h);
                    state.scroll_y = 0.0;
                    state.push_event(format!("Jump -> {}", h.spec().name));
                    out.effects.request_repaint();
                }
            }
            state.recipe_pressed = None;
        }

        // 4. Interactive specimens (occluded cleanly when pointer is outside clipped viewport)
        let panel_input = input.occlude_outside(lay.scroll_viewport);

        match &lay.specimen {
            SpecimenLayout::Button(btn) => {
                let ButtonSpecimenLayout {
                    variants,
                    compact,
                    default_btn,
                    copy,
                    shortcut,
                    sb_search,
                    sb_new,
                    split_btn,
                    send_pill,
                    pin,
                    disabled,
                    loading,
                    ..
                } = btn.as_ref();
                for (idx, (props, blay)) in variants.iter().enumerate() {
                    let res = button::handle_input(&mut state.btn_variants[idx], props, Some(blay), &panel_input);
                    out.effects.merge(res.effects);
                    if res.clicked {
                        state.push_event(format!("Button({:?}) clicked", props.variant));
                    }
                }
                let mut clicked_tag: Option<&'static str> = None;
                for (st, (props, blay), tag) in [
                    (&mut state.btn_compact, compact, "Compact 30pt"),
                    (&mut state.btn_default, default_btn, "Default 34pt"),
                    (&mut state.btn_copy, copy, "Copy link"),
                    (&mut state.btn_shortcut, shortcut, "Cancel Esc"),
                    (&mut state.btn_send, send_pill, "Send ↑"),
                    (&mut state.btn_disabled, disabled, "Disabled"),
                    (&mut state.btn_loading, loading, "Saving"),
                ] {
                    let res = button::handle_input(st, props, Some(blay), &panel_input);
                    out.effects.merge(res.effects);
                    if res.clicked {
                        clicked_tag = Some(tag);
                    }
                }
                if let Some(tag) = clicked_tag {
                    state.push_event(format!("{tag} clicked"));
                }
                let r_search = button::handle_input(&mut state.btn_sb_search, &sb_search.0, Some(&sb_search.1), &panel_input);
                out.effects.merge(r_search.effects);
                if r_search.clicked {
                    state.sb_search_selected = !state.sb_search_selected;
                    state.push_event(format!("Search -> {}", state.sb_search_selected));
                }
                let r_new = button::handle_input(&mut state.btn_sb_new, &sb_new.0, Some(&sb_new.1), &panel_input);
                out.effects.merge(r_new.effects);
                if r_new.clicked {
                    state.sb_new_selected = !state.sb_new_selected;
                    state.push_event(format!("New -> {}", state.sb_new_selected));
                }
                let r_split = button::split::handle_input(&mut state.btn_split, &split_btn.0, Some(&split_btn.1), &panel_input);
                out.effects.merge(r_split.effects);
                if r_split.main_clicked {
                    state.split_menu_open = false;
                    state.push_event("Split -> New note");
                }
                if r_split.menu_clicked {
                    state.split_menu_open = !state.split_menu_open;
                    state.push_event(format!("Split menu -> {}", state.split_menu_open));
                }
                let r_pin = button::handle_input(&mut state.btn_pin, &pin.0, Some(&pin.1), &panel_input);
                out.effects.merge(r_pin.effects);
                if r_pin.clicked {
                    state.pin_selected = !state.pin_selected;
                    state.push_event(format!("Pin -> {}", state.pin_selected));
                }
            }
            SpecimenLayout::Checkbox(cb) => {
                let CheckboxSpecimenLayout {
                    live_items,
                    checklist_parent,
                    checklist_rows,
                    ..
                } = cb.as_ref();
                for (i, (props, clay)) in live_items.iter().enumerate() {
                    let res = checkbox::handle_input(
                        &mut state.cb_live_states[i],
                        props,
                        Some(clay),
                        &panel_input,
                    );
                    out.effects.merge(res.effects);
                    if res.toggled {
                        state.cb_live_vals[i] = res.next_state;
                        state.push_event(format!("Checkbox[{i}] -> {:?}", res.next_state));
                    }
                }
                let r_parent = checkbox::handle_input(
                    &mut state.cb_list_parent,
                    &checklist_parent.0,
                    Some(&checklist_parent.1),
                    &panel_input,
                );
                out.effects.merge(r_parent.effects);
                if r_parent.toggled {
                    let next_bool = r_parent.next_state.is_checked();
                    for (i, v) in state.cb_list_vals.iter_mut().enumerate() {
                        *v = next_bool;
                        state.cb_list_items[i].anim.sync(CheckState::from_bool(next_bool), input.time);
                    }
                    state.push_event(format!("Checklist all -> {next_bool}"));
                }
                let mut child_changed = false;
                for (i, (_, props, clay, _, _)) in checklist_rows.iter().enumerate() {
                    let res = checkbox::handle_input(
                        &mut state.cb_list_items[i],
                        props,
                        Some(clay),
                        &panel_input,
                    );
                    out.effects.merge(res.effects);
                    if res.toggled {
                        state.cb_list_vals[i] = res.next_state.is_checked();
                        child_changed = true;
                        state.push_event(format!("Checklist[{i}] -> {}", state.cb_list_vals[i]));
                    }
                }
                if child_changed {
                    let checked_cnt = state.cb_list_vals.iter().filter(|&&v| v).count();
                    let next_parent = match checked_cnt {
                        0 => CheckState::Unchecked,
                        3 => CheckState::Checked,
                        _ => CheckState::Indeterminate,
                    };
                    if state.cb_list_parent.anim.sync(next_parent, input.time) {
                        out.effects.request_repaint();
                    }
                }
            }
            SpecimenLayout::Motion(mot) => {
                let MotionSpecimenLayout {
                    trigger,
                    fade_btn,
                    anchored_btn,
                    fade_child_btn,
                    anchored_child_btn,
                    ..
                } = mot.as_ref();
                let res = button::handle_input(&mut state.motion_trigger, &trigger.0, Some(&trigger.1), &panel_input);
                out.effects.merge(res.effects);
                if res.clicked {
                    state.motion_active = !state.motion_active;
                    let target = if state.motion_active { 1.0 } else { 0.0 };
                    state.motion_quick.set_target(target, input.time, MotionToken::Quick);
                    state.motion_smooth.set_target(target, input.time, MotionToken::Smooth);
                    state.motion_gentle.set_target(target, input.time, MotionToken::Gentle);
                    state.push_event(format!("Spring -> {}", if state.motion_active { "1.0" } else { "0.0" }));
                    out.effects.request_repaint();
                }
                let r_fade = button::handle_input(&mut state.motion_fade_btn, &fade_btn.0, Some(&fade_btn.1), &panel_input);
                out.effects.merge(r_fade.effects);
                if r_fade.clicked {
                    let next = !state.motion_fade.is_open();
                    state.motion_fade.set_open(next, input.time);
                    state.push_event(format!("Fade -> {}", if next { "show" } else { "hide" }));
                    out.effects.request_repaint();
                }
                if state.motion_fade.is_open() {
                    let r_child = button::handle_input(
                        &mut state.motion_fade_child,
                        &fade_child_btn.0,
                        Some(&fade_child_btn.1),
                        &panel_input,
                    );
                    out.effects.merge(r_child.effects);
                    if r_child.clicked {
                        state.push_event("Child button inside Fade clicked");
                    }
                }
                let r_anc = button::handle_input(
                    &mut state.motion_anchored_btn,
                    &anchored_btn.0,
                    Some(&anchored_btn.1),
                    &panel_input,
                );
                out.effects.merge(r_anc.effects);
                if r_anc.clicked {
                    let next = !state.motion_anchored.is_open();
                    state.motion_anchored.set_open(next, input.time);
                    state.push_event(format!("Anchored -> {}", if next { "enter" } else { "exit" }));
                    out.effects.request_repaint();
                }
                if state.motion_anchored.is_open() {
                    let r_child = button::handle_input(
                        &mut state.motion_anchored_child,
                        &anchored_child_btn.0,
                        Some(&anchored_child_btn.1),
                        &panel_input,
                    );
                    out.effects.merge(r_child.effects);
                    if r_child.clicked {
                        state.push_event("Child button inside Anchored clicked");
                    }
                }
            }
            SpecimenLayout::InteractDemo { pad_rect, .. } => {
                let res = state
                    .interact_pad
                    .handle_input(Some(*pad_rect), true, false, &panel_input);
                out.effects.merge(res.effects);
                if res.clicked {
                    state.interact_clicks += 1;
                    state.push_event(format!("Interact click #{}", state.interact_clicks));
                }
            }
            SpecimenLayout::FocusActionsDemo(fad) => {
                let FocusActionsDemoLayout {
                    tree_card,
                    tree_btns,
                    editor_card,
                    editor_btns,
                    modal_trigger,
                    modal_overlay,
                    palette_rows,
                    ..
                } = fad.as_ref();
                let demo = &mut state.focus_demo;
                let catalog = demo.build_catalog();
                let activate = is_activate_key(input);

                // 1. Front-to-back modal handling: when modal is open, background
                //    panes receive occluded input and Tab traps inside [Cancel, Confirm].
                let bg_input = if demo.modal_open {
                    panel_input.occlude_all()
                } else {
                    panel_input.clone()
                };

                let mut dispatched: Option<ActionId> = None;

                if demo.modal_open {
                    if let Some(dir) = tab_direction(input) {
                        demo.modal_focus.cycle(&DemoModalItem::ALL, dir, true);
                        out.consumed_keyboard = true;
                        out.effects.request_repaint();
                    }
                    if let Some(mlay) = modal_overlay {
                        for (i, item) in DemoModalItem::ALL.iter().enumerate() {
                            let focused = demo.modal_focus.is_focused(*item);
                            let res = button::handle_input_focused(
                                &mut demo.modal_btns[i],
                                &mlay.btns[i].0,
                                Some(&mlay.btns[i].1),
                                focused,
                                activate,
                                &panel_input,
                            );
                            out.effects.merge(res.effects);
                            if res.pressed_down {
                                demo.modal_focus.focus(*item);
                                out.effects.request_repaint();
                            }
                            if res.clicked {
                                dispatched = Some(match item {
                                    DemoModalItem::Cancel => A_DEMO_MODAL_CANCEL,
                                    DemoModalItem::Confirm => A_DEMO_MODAL_CONFIRM,
                                });
                            }
                        }
                    }
                    if dispatched.is_none() {
                        if let Some(act) = catalog.resolve_input(input) {
                            dispatched = Some(act);
                            out.consumed_keyboard = true;
                        }
                    } else if activate {
                        out.consumed_keyboard = true;
                    }
                } else {
                    // 2. Roving tabindex + region navigation:
                    //    - File Tree is ONE Tab stop (↑/↓ moves inside it; Tab jumps to Note Editor)
                    //    - Note Editor is a small toolbar group (Tab walks Bold -> Copy, then escapes back)
                    if let Some(dir) = tab_direction(input) {
                        let panes = [DemoPane::FileTree, DemoPane::Editor];
                        let escaped = match demo.pane_focus.current().unwrap_or(DemoPane::FileTree) {
                            // Composite list: Tab always leaves the region in one hop, preserving tree_focus!
                            DemoPane::FileTree => true,
                            DemoPane::Editor => matches!(
                                demo.editor_focus.cycle(&DemoEditorItem::ALL, dir, false),
                                FocusStep::Escaped(_)
                            ),
                        };
                        if escaped {
                            if let FocusStep::Moved(next_pane) =
                                demo.pane_focus.cycle(&panes, dir, true)
                            {
                                match next_pane {
                                    DemoPane::FileTree => {
                                        // Roving tabindex: restore last active tree item if valid.
                                        demo.tree_focus.reconcile_or_first(&DemoTreeItem::ALL);
                                    }
                                    DemoPane::Editor => {
                                        demo.editor_focus.enter(&DemoEditorItem::ALL, dir);
                                    }
                                }
                            }
                        }
                        out.consumed_keyboard = true;
                        out.effects.request_repaint();
                    }

                    // ↑ / ↓ moves between items inside the roving-tabindex File Tree.
                    if demo.pane_focus.is_focused(DemoPane::FileTree) {
                        if let Some(dir) = arrow_direction(input, FocusAxis::Vertical) {
                            if let FocusStep::Moved(item) =
                                demo.tree_focus.cycle(&DemoTreeItem::ALL, dir, false)
                            {
                                demo.last_dispatch = format!("File Tree ↑↓ → {}", item.label());
                            }
                            out.consumed_keyboard = true;
                            out.effects.request_repaint();
                        }
                    }

                    // Clicking anywhere inside a pane card activates that pane.
                    if bg_input.pointer.primary_pressed {
                        if let Some(pos) = bg_input.pointer.pos {
                            if tree_card.contains(pos) {
                                demo.pane_focus.focus(DemoPane::FileTree);
                                out.effects.request_repaint();
                            } else if editor_card.contains(pos) {
                                demo.pane_focus.focus(DemoPane::Editor);
                                out.effects.request_repaint();
                            }
                        }
                    }

                    // Bottom-up contextual keymap dispatch (e.g. Cmd+D differs by pane!).
                    if let Some(act) = catalog.resolve_input(input) {
                        dispatched = Some(act);
                        out.consumed_keyboard = true;
                    }
                }

                // 3. Background pane buttons (always receive `bg_input`, which is
                //    occluded while modal is open so hover/press cleanly release).
                let tree_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::FileTree);
                for (i, item) in DemoTreeItem::ALL.iter().enumerate() {
                    let focused = tree_active && demo.tree_focus.is_focused(*item);
                    let res = button::handle_input_focused(
                        &mut demo.tree_btns[i],
                        &tree_btns[i].0,
                        Some(&tree_btns[i].1),
                        focused,
                        activate,
                        &bg_input,
                    );
                    out.effects.merge(res.effects);
                    if res.pressed_down {
                        demo.pane_focus.focus(DemoPane::FileTree);
                        demo.tree_focus.focus(*item);
                        out.effects.request_repaint();
                    }
                    if res.clicked {
                        demo.pane_focus.focus(DemoPane::FileTree);
                        demo.tree_focus.focus(*item);
                        demo.last_dispatch = format!("Selected {}", item.label());
                        if activate {
                            out.consumed_keyboard = true;
                        }
                        out.effects.request_repaint();
                    }
                }

                let editor_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::Editor);
                for (i, item) in DemoEditorItem::ALL.iter().enumerate() {
                    let focused = editor_active && demo.editor_focus.is_focused(*item);
                    let res = button::handle_input_focused(
                        &mut demo.editor_btns[i],
                        &editor_btns[i].0,
                        Some(&editor_btns[i].1),
                        focused,
                        activate,
                        &bg_input,
                    );
                    out.effects.merge(res.effects);
                    if res.pressed_down {
                        demo.pane_focus.focus(DemoPane::Editor);
                        demo.editor_focus.focus(*item);
                        out.effects.request_repaint();
                    }
                    if res.clicked {
                        let label = match item {
                            DemoEditorItem::Bold => "Editor → Toggle Bold",
                            DemoEditorItem::Copy => "Editor → Copy Selection",
                        };
                        demo.last_dispatch = label.to_owned();
                        if activate {
                            out.consumed_keyboard = true;
                        }
                        out.effects.request_repaint();
                    }
                }

                let r_modal = button::handle_input(
                    &mut demo.modal_trigger,
                    &modal_trigger.0,
                    Some(&modal_trigger.1),
                    &bg_input,
                );
                out.effects.merge(r_modal.effects);
                if r_modal.clicked {
                    dispatched = Some(A_DEMO_MODAL_OPEN);
                }

                // 4. Contextual Action Surface rows (always clickable to dispatch).
                for (idx, row) in palette_rows.iter().enumerate() {
                    if let Some(inter) = demo.palette_rows.get_mut(idx) {
                        let res = inter.handle_input(Some(row.rect), true, false, &panel_input);
                        out.effects.merge(res.effects);
                        if res.clicked {
                            dispatched = Some(row.action);
                        }
                    }
                }

                if let Some(act) = dispatched {
                    let msg = state.focus_demo.dispatch(act);
                    state.push_event(msg);
                    out.effects.request_repaint();
                }
            }
            _ => {}
        }

        out
    }

    /// **Phase 2 — Measure & Layout (`&State`, pure)**.
    pub fn layout(
        state: &State,
        selected: ComponentId,
        panel_rect: Rect,
        m: &MeasureCtx<'_>,
    ) -> Layout {
        let spec = selected.spec();
        let index_num = CATALOG.iter().position(|s| s.id == selected).map_or(1, |i| i + 1);
        let pad_x = Space::S24.pts();
        let inner_w = (panel_rect.width() - pad_x * 2.0).max(240.0);

        // ── Pinned Pokédex Header ────────────────────────────────────────
        let x0 = panel_rect.left() + pad_x;
        let close_props = button::Props::icon_only(Variant::Ghost, phosphor::X).compact();
        let close_m = button::measure(&close_props, m);
        let close_pos = pos2(
            panel_rect.right() - Space::S16.pts() - close_m.rect.width(),
            panel_rect.top() + Space::S16.pts(),
        );
        let btn_close = (close_props, close_m.at(close_pos));
        let top_text_w = (inner_w - btn_close.1.rect.width() - Space::S8.pts()).max(160.0);

        let entry_str = format!("#{:02}  ·  {}  ·  {}", index_num, spec.tier.short(), spec.status.label());
        let entry_kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), &entry_str, top_text_w - Space::S16.pts(), 1);
        let title_sh = shape_role(m, TextRole::Title, Some(Weight::Strong), spec.name, top_text_w, 1);
        let module_path_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), spec.module_path, inner_w, 1);
        let tagline_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), spec.tagline, inner_w, 2);

        let mut hy = panel_rect.top() + Space::S16.pts();
        let dot_cy = hy + entry_kicker_sh.height() * 0.5;
        let entry_dot = pos2(x0 + 3.0, dot_cy);
        let entry_kicker = (
            entry_kicker_sh,
            pos2(x0 + 6.0 + Space::S8.pts(), hy),
        );
        hy += entry_kicker.0.height() + Space::S4.pts();
        let title = (title_sh, pos2(x0, hy));
        hy += title.0.height() + Space::S4.pts();
        let module_path = (module_path_sh, pos2(x0, hy));
        hy += module_path.0.height() + Space::S8.pts();
        let tagline = (tagline_sh, pos2(x0, hy));
        hy += tagline.0.height() + Space::S16.pts();

        let header_rect = Rect::from_min_max(panel_rect.min, pos2(panel_rect.right(), hy));

        let scroll_viewport = Rect::from_min_max(
            pos2(panel_rect.left(), header_rect.bottom()),
            panel_rect.max,
        );

        // ── Scrollable Content ───────────────────────────────────────────
        let mut y = scroll_viewport.top() + Space::S16.pts() - state.scroll_y;
        let chip_h = Space::S24.pts();

        // Compact Dota-Shop recipe flow (wrapping cleanly so nothing hides!)
        let from_ids = reduced_built_from(selected);
        let into_ids = reduced_builds_into(selected);

        let from_kicker_txt = if from_ids.is_empty() { "FROM  ·  Atomic root" } else { "FROM" };
        let from_kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), from_kicker_txt, 160.0, 1);
        let from_kicker_y = from_kicker_sh.metrics.box_top_for_optical_center(y + chip_h * 0.5);
        let from_kicker = (from_kicker_sh, pos2(x0, from_kicker_y));
        let (from_chips, from_end_y) = if from_ids.is_empty() {
            (Vec::new(), y + chip_h)
        } else {
            layout_wrapped_chips(&from_ids, pos2(x0 + Space::S48.pts(), y), panel_rect.right() - pad_x, true, m)
        };
        y = from_end_y + Space::S8.pts();

        let into_kicker_txt = if into_ids.is_empty() { "INTO  ·  Product destination" } else { "INTO" };
        let into_kicker_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), into_kicker_txt, 200.0, 1);
        let into_kicker_y = into_kicker_sh.metrics.box_top_for_optical_center(y + chip_h * 0.5);
        let into_kicker = (into_kicker_sh, pos2(x0, into_kicker_y));
        let (into_chips, into_end_y) = if into_ids.is_empty() {
            (Vec::new(), y + chip_h)
        } else {
            layout_wrapped_chips(&into_ids, pos2(x0 + Space::S48.pts(), y), panel_rect.right() - pad_x, false, m)
        };
        y = into_end_y + Space::S24.pts();

        // Live Interactive Specimen well
        let well_pad = Space::S16.pts();
        let spec_origin = pos2(x0 + well_pad, y + well_pad);
        let spec_w = (inner_w - well_pad * 2.0).max(200.0);
        let (specimen, spec_h) = layout_specimen(state, selected, spec_origin, spec_w, m);
        let specimen_well = Rect::from_min_size(
            pos2(x0, y),
            vec2(inner_w, (spec_h + well_pad * 2.0).max(Space::S64.pts() + Space::S32.pts())),
        );
        y = specimen_well.bottom() + Space::S24.pts();

        // Structured Design Record (PR-style: Goals, Alternatives, Approach, Implementation + Code)
        let notes_divider_y = y;
        y += Space::S16.pts();

        let design = spec.design;
        let mut raw_sections: Vec<(&'static str, &'static str)> = Vec::with_capacity(4);
        if let Some(g) = design.goals {
            raw_sections.push(("GOALS & CHALLENGES", g));
        }
        if let Some(a) = design.alternatives {
            raw_sections.push(("ALTERNATIVES CONSIDERED", a));
        }
        if let Some(ap) = design.approach {
            raw_sections.push(("APPROACH", ap));
        }
        raw_sections.push(("IMPLEMENTATION", design.implementation));

        let mut design_sections = Vec::with_capacity(raw_sections.len());
        let last_idx = raw_sections.len().saturating_sub(1);
        for (idx, (heading_txt, body_txt)) in raw_sections.into_iter().enumerate() {
            let heading_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), heading_txt, inner_w - Space::S48.pts(), 1);
            let heading_h = heading_sh.height();
            let points_tag = if idx == 0 && design.goals.is_some() {
                let tag_str = format!("{} pts", design.points);
                let tag_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &tag_str, Space::S64.pts(), 1);
                let tag_x = x0 + inner_w - tag_sh.width();
                let tag_y = tag_sh.metrics.box_top_for_optical_center(y + heading_h * 0.5);
                Some((tag_sh, pos2(tag_x, tag_y)))
            } else {
                None
            };
            let heading = (heading_sh, pos2(x0, y));
            y += heading_h + Space::S8.pts();

            let mut paragraphs = Vec::new();
            let para_list: Vec<&str> = body_txt.split("\n\n").collect();
            for (p_idx, para) in para_list.iter().enumerate() {
                let p_sh = shape_role(m, TextRole::Body, Some(Weight::Regular), para, inner_w, 32);
                let p_h = p_sh.height();
                paragraphs.push((p_sh, pos2(x0, y)));
                y += p_h;
                if p_idx + 1 < para_list.len() {
                    y += Space::S12.pts();
                }
            }
            design_sections.push(DesignSectionLayout { heading, points_tag, paragraphs });
            if idx < last_idx {
                y += Space::S24.pts();
            } else {
                y += Space::S12.pts();
            }
        }

        let snip_top = y;
        let snip_pad = Space::S12.pts();
        let mut snippet_lines = Vec::new();
        let mut sy = snip_top + snip_pad;
        for line in design.code.lines() {
            let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), line, inner_w - snip_pad * 2.0, 3);
            let h = sh.height();
            snippet_lines.push((sh, pos2(x0 + snip_pad, sy)));
            sy += h + Space::Micro.pts();
        }
        let snippet_box = Rect::from_min_max(
            pos2(x0, snip_top),
            pos2(x0 + inner_w, (sy - Space::Micro.pts()) + snip_pad),
        );
        y = snippet_box.bottom() + Space::S24.pts();

        let mut refs_kicker = None;
        let mut ref_chips = Vec::new();
        if !spec.references.is_empty() {
            let rk_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "REFERENCE APPS", 160.0, 1);
            let rk_h = rk_sh.height();
            refs_kicker = Some((rk_sh, pos2(x0, y)));
            y += rk_h + Space::S8.pts();
            let mut rx = x0;
            let ch = Space::S24.pts();
            let gap = Space::S8.pts();
            for &app_name in spec.references {
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), app_name, 160.0, 1);
                let cw = (sh.width() + Space::S16.pts()).ceil();
                if rx > x0 && rx + cw > panel_rect.right() - pad_x {
                    rx = x0;
                    y += ch + gap;
                }
                ref_chips.push((sh, Rect::from_min_size(pos2(rx, y), vec2(cw, ch))));
                rx += cw + gap;
            }
            y += ch + Space::S24.pts();
        }

        let content_h = (y + state.scroll_y) - scroll_viewport.top();

        Layout {
            panel_rect,
            scroll_viewport,
            content_h,
            header_rect,
            entry_dot,
            entry_kicker,
            title,
            module_path,
            tagline,
            btn_close,
            from_kicker,
            from_chips,
            into_kicker,
            into_chips,
            specimen_well,
            specimen,
            notes_divider_y,
            design_sections,
            snippet_box,
            snippet_lines,
            refs_kicker,
            ref_chips,
        }
    }

    /// **Phase 3 — Paint (`&State`, `&Layout`, pure)**.
    pub fn paint(
        state: &State,
        selected: ComponentId,
        layout: &Layout,
        cs: &ColorSystem,
        p: &mut PaintCtx<'_>,
    ) {
        let spec = selected.spec();
        let pad_x = Space::S24.pts();
        let x0 = layout.panel_rect.left() + pad_x;

        // Floating overlay sheet: Contact shadow + subtle ground + crisp 1pt border
        paint_card(p, layout.panel_rect, Radii::SURFACE, cs.neutral.subtle, true, cs);

        // 1. Pinned Header
        let dot_tone = match spec.status {
            ComponentStatus::Reviewed => status::Tone::Success,
            ComponentStatus::Unreviewed => status::Tone::Warning,
            ComponentStatus::Planned => status::Tone::Neutral,
        };
        paint_status_dot(p, layout.entry_dot, 3.0, dot_tone, cs);
        layout.entry_kicker.0.paint_at(p, layout.entry_kicker.1, Ink::Tertiary.resolve(cs));
        layout.title.0.paint_at(p, layout.title.1, Ink::Primary.resolve(cs));
        layout.module_path.0.paint_at(p, layout.module_path.1, Ink::Tertiary.resolve(cs));
        layout.tagline.0.paint_at(p, layout.tagline.1, Ink::Secondary.resolve(cs));

        button::paint(&state.btn_close, &layout.btn_close.0, &layout.btn_close.1, cs, p);
        p.line_segment(
            [pos2(layout.header_rect.left(), layout.header_rect.bottom()), pos2(layout.header_rect.right(), layout.header_rect.bottom())],
            hairline(cs),
        );

        // 2. Scrollable Body
        p.with_clip(layout.scroll_viewport, |p| {
            // Recipe pills
            layout.from_kicker.0.paint_at(p, layout.from_kicker.1, Ink::Tertiary.resolve(cs));
            layout.into_kicker.0.paint_at(p, layout.into_kicker.1, Ink::Tertiary.resolve(cs));

            for chip in layout.from_chips.iter().chain(layout.into_chips.iter()) {
                let hov = state.recipe_hovered == Some(chip.id);
                let cspec = chip.id.spec();
                let fill = if hov {
                    if chip.is_ingredient { cs.hue(Hue::Cyan).tint_fill } else { cs.accent().tint_fill }
                } else {
                    cs.neutral.canvas
                };
                let bdr = if hov {
                    if chip.is_ingredient { cs.hue(Hue::Cyan).border_strong } else { cs.accent().border_strong }
                } else {
                    cs.neutral.border_subtle
                };
                p.rect_filled(chip.rect, Radii::CHIP, fill);
                p.rect_stroke(chip.rect, Radii::CHIP, Stroke::new(1.0, bdr), StrokeKind::Inside);
                let dt = match cspec.status {
                    ComponentStatus::Reviewed => status::Tone::Success,
                    ComponentStatus::Unreviewed => status::Tone::Warning,
                    ComponentStatus::Planned => status::Tone::Neutral,
                };
                let dot_r = 3.0;
                let dot_x = chip.rect.left() + Space::S8.pts() + dot_r;
                paint_status_dot(p, pos2(dot_x, chip.rect.center().y), dot_r, dt, cs);
                let ly = chip.label.metrics.box_top_for_optical_center(chip.rect.center().y);
                chip.label.paint_at(p, pos2(dot_x + dot_r + Space::S4.pts(), ly), Ink::Primary.resolve(cs));
            }

            // Specimen canvas well
            p.rect_filled(layout.specimen_well, Radii::SURFACE, cs.neutral.canvas);
            p.rect_stroke(layout.specimen_well, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            paint_specimen(state, &layout.specimen, cs, p);

            // Structured Design Record + Code + Reference Apps
            p.line_segment(
                [pos2(x0, layout.notes_divider_y), pos2(layout.panel_rect.right() - pad_x, layout.notes_divider_y)],
                hairline(cs),
            );
            for sec in &layout.design_sections {
                sec.heading.0.paint_at(p, sec.heading.1, Ink::Tertiary.resolve(cs));
                if let Some((tag, tpos)) = &sec.points_tag {
                    tag.paint_at(p, *tpos, Ink::Tertiary.resolve(cs));
                }
                for (para, ppos) in &sec.paragraphs {
                    para.paint_at(p, *ppos, Ink::Secondary.resolve(cs));
                }
            }

            p.rect_filled(layout.snippet_box, Radii::SURFACE, cs.neutral.canvas);
            p.rect_stroke(layout.snippet_box, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            for (sh, pos) in &layout.snippet_lines {
                sh.paint_at(p, *pos, Ink::Primary.resolve(cs));
            }

            if let Some((rk, rpos)) = &layout.refs_kicker {
                rk.paint_at(p, *rpos, Ink::Tertiary.resolve(cs));
                for (sh, rect) in &layout.ref_chips {
                    p.rect_filled(*rect, Radii::CHIP, cs.neutral.canvas);
                    p.rect_stroke(*rect, Radii::CHIP, hairline(cs), StrokeKind::Inside);
                    sh.paint_centered(p, *rect, Ink::Secondary.resolve(cs));
                }
            }

            // Quiet scrollbar thumb when Design Record extends below the fold
            let view_h = layout.scroll_viewport.height();
            if layout.content_h > view_h + 1.0 {
                let track_top = layout.scroll_viewport.top() + Space::S8.pts();
                let track_h = (view_h - Space::S16.pts()).max(24.0);
                let thumb_h = (track_h * (view_h / layout.content_h)).clamp(24.0, track_h);
                let max_scroll = (layout.content_h - view_h).max(1.0);
                let frac = (state.scroll_y / max_scroll).clamp(0.0, 1.0);
                let thumb_y = track_top + (track_h - thumb_h) * frac;
                let thumb_w = Space::S4.pts();
                let thumb = Rect::from_min_size(
                    pos2(layout.scroll_viewport.right() - Space::S4.pts() - thumb_w, thumb_y),
                    vec2(thumb_w, thumb_h),
                );
                p.rect_filled(thumb, Radii::pill(thumb_w), cs.neutral.border.gamma_multiply(0.7));
            }
        });
    }

fn layout_wrapped_chips(
    ids: &[ComponentId],
    origin: Pos2,
    max_x: f32,
    is_ingredient: bool,
    m: &MeasureCtx<'_>,
) -> (Vec<RecipeChipLayout>, f32) {
    let mut chips = Vec::with_capacity(ids.len());
    let h = Space::S24.pts();
    let gap = Space::S8.pts();
    let mut x = origin.x;
    let mut y = origin.y;
    for &id in ids {
        let label = shape_role(m, TextRole::Caption, Some(Weight::Strong), id.spec().name, 144.0, 1);
        // S8 left pad + 6pt dot + S4 gap + label + S8 right pad
        let w = (Space::S8.pts() + 6.0 + Space::S4.pts() + label.width() + Space::S8.pts()).ceil();
        if x > origin.x && x + w > max_x {
            x = origin.x;
            y += h + gap;
        }
        chips.push(RecipeChipLayout {
            id,
            rect: Rect::from_min_size(pos2(x, y), vec2(w, h)),
            label,
            is_ingredient,
        });
        x += w + gap;
    }
    (chips, y + h)
}

fn layout_specimen(
    state: &State,
    selected: ComponentId,
    origin: Pos2,
    width: f32,
    m: &MeasureCtx<'_>,
) -> (SpecimenLayout, f32) {
    match selected {
        ComponentId::Button => {
            let rows: [(&'static str, [(&'static str, Variant); 3]); 2] = [
                (
                    "Primary",
                    [
                        ("Save note", Variant::Primary),
                        ("Publish", Variant::PrimaryAccent),
                        ("Delete", Variant::PrimaryDanger),
                    ],
                ),
                (
                    "Quiet",
                    [
                        ("Secondary", Variant::Secondary),
                        ("Ghost", Variant::Ghost),
                        ("Delete…", Variant::GhostDanger),
                    ],
                ),
            ];
            let mut row_labels = Vec::with_capacity(2);
            let mut variants = Vec::with_capacity(6);
            let mut y = origin.y;

            for (row_name, items) in rows {
                let lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), row_name, 72.0, 1);
                let lbl_y = lbl.metrics.box_top_for_optical_center(y + 17.0);
                row_labels.push((lbl, pos2(origin.x, lbl_y)));
                let mut x = origin.x + Space::S64.pts() + Space::S8.pts();
                for (text, variant) in items {
                    let props = button::Props::new(variant).label(text);
                    let blay = button::layout(&props, pos2(x, y), m);
                    x += blay.rect.width() + Space::S8.pts();
                    variants.push((props, blay));
                }
                y += 34.0 + Space::S8.pts();
            }

            // Row 3: 2 desktop heights (30pt Compact vs 34pt Default) + copy feedback + disabled
            y += Space::S8.pts();
            let mut x = origin.x;
            let p_compact = button::Props::secondary("Compact").compact();
            let l_compact = button::layout(&p_compact, pos2(x, y + Space::Micro.pts()), m);
            x += l_compact.rect.width() + Space::S8.pts();

            let p_default = button::Props::secondary("Default");
            let l_default = button::layout(&p_default, pos2(x, y), m);
            x += l_default.rect.width() + Space::S8.pts();

            let p_copy = button::Props::secondary("Copy link").icon(phosphor::COPY).copy_feedback(true);
            let l_copy = button::layout(&p_copy, pos2(x, y), m);
            x += l_copy.rect.width() + Space::S8.pts();

            let p_dis = button::Props::secondary("Disabled").disabled(true);
            let l_dis = button::layout(&p_dis, pos2(x, y), m);

            // Row 4: Real Lockbook patterns (Sidebar header icons, Folder Home Split, Composer Send, Pin)
            y += 34.0 + Space::S16.pts();
            let kicker_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "LOCKBOOK PATTERNS",
                width,
                1,
            );
            let patterns_kicker = (kicker_sh, pos2(origin.x, y));
            y += patterns_kicker.0.height() + Space::S8.pts();

            let mut x2 = origin.x;
            let p_sb_search = button::Props::icon_only(Variant::Ghost, phosphor::SEARCH)
                .compact()
                .selected(state.sb_search_selected)
                .icon_morph(true);
            let l_sb_search = button::layout(&p_sb_search, pos2(x2, y), m);
            x2 += l_sb_search.rect.width() + Space::S4.pts();

            let p_sb_new = button::Props::icon_only(Variant::Ghost, phosphor::NOTE_PENCIL)
                .compact()
                .selected(state.sb_new_selected)
                .icon_morph(true);
            let l_sb_new = button::layout(&p_sb_new, pos2(x2, y), m);
            x2 += l_sb_new.rect.width() + Space::S12.pts();

            let p_split = button::split::Props::secondary("New note")
                .icon(phosphor::NOTE_PENCIL)
                .menu_open(state.split_menu_open);
            let l_split = button::split::layout(&p_split, pos2(x2, y), m);
            x2 += l_split.rect.width() + Space::S12.pts();

            let p_send = button::Props::icon_only(Variant::PrimaryAccent, phosphor::ARROW_UP)
                .compact()
                .pill(true);
            let l_send = button::layout(&p_send, pos2(x2, y), m);
            x2 += l_send.rect.width() + Space::S12.pts();

            let p_pin = button::Props::ghost("Pinned")
                .compact()
                .icon(phosphor::PUSH_PIN)
                .selected(state.pin_selected)
                .icon_morph(true);
            let l_pin = button::layout(&p_pin, pos2(x2, y), m);

            // Row 5: Width-locked loading, keyboard focus halo, shortcut button
            y += 30.0 + Space::S12.pts();
            let mut x3 = origin.x;
            let p_load = button::Props::primary("Saving").compact().loading(true);
            let l_load = button::layout(&p_load, pos2(x3, y), m);
            x3 += l_load.rect.width() + Space::S12.pts();

            let p_focus = button::Props::secondary("Focus Halo").compact();
            let l_focus = button::layout(&p_focus, pos2(x3, y), m);
            x3 += l_focus.rect.width() + Space::S12.pts();

            let p_sc = button::Props::secondary("Cancel").compact().shortcut("Esc");
            let l_sc = button::layout(&p_sc, pos2(x3, y), m);

            (
                SpecimenLayout::Button(Box::new(ButtonSpecimenLayout {
                    row_labels,
                    variants,
                    compact: (p_compact, l_compact),
                    default_btn: (p_default, l_default),
                    copy: (p_copy, l_copy),
                    shortcut: (p_sc, l_sc),
                    patterns_kicker,
                    sb_search: (p_sb_search, l_sb_search),
                    sb_new: (p_sb_new, l_sb_new),
                    split_btn: (p_split, l_split),
                    send_pill: (p_send, l_send),
                    pin: (p_pin, l_pin),
                    disabled: (p_dis, l_dis),
                    loading: (p_load, l_load),
                    focus_preview: (p_focus, l_focus),
                })),
                (y + 30.0) - origin.y,
            )
        }
        ComponentId::Color => {
            let label_w = Space::S64.pts();
            let cell_gap = Space::S4.pts();
            let swatch_h = Space::S16.pts() + Space::S4.pts();
            let cols = 12usize;
            let sw = ((width - label_w - (cols - 1) as f32 * cell_gap) / cols as f32).max(16.0);

            // Single aligned 1..12 step header across Neutral and all 6 chromatic hues.
            let header_y = origin.y;
            let mut neutral_headers = Vec::with_capacity(cols);
            for i in 0..cols {
                let x = origin.x + label_w + i as f32 * (sw + cell_gap);
                let num = format!("{}", i + 1);
                let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &num, sw.max(20.0), 1);
                let tx = x + (sw - sh.width()) * 0.5;
                neutral_headers.push((sh, pos2(tx, header_y)));
            }

            // 1. Neutral 12-step monotonic ramp
            let n_row_y = header_y + Space::S16.pts() + Space::S4.pts();
            let n_lbl_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Neutral", label_w - Space::S4.pts(), 1);
            let n_lbl_y = n_lbl_sh.metrics.box_top_for_optical_center(n_row_y + swatch_h * 0.5);
            let mut neutral_cells = Vec::with_capacity(cols);
            for i in 0..cols {
                let x = origin.x + label_w + i as f32 * (sw + cell_gap);
                let r = Rect::from_min_size(pos2(x, n_row_y), vec2(sw, swatch_h));
                neutral_cells.push(r);
            }

            // 2. Six peak-aligned 12-step chromatic hue ramps
            let mut y = n_row_y + swatch_h + Space::S12.pts();
            let hue_headers = Vec::new();
            let mut hue_rows = Vec::with_capacity(6);
            for name in ["Red", "Green", "Yellow", "Blue", "Magenta", "Cyan"] {
                let row_y = y;
                let lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), name, label_w - Space::S4.pts(), 1);
                let lbl_y = lbl.metrics.box_top_for_optical_center(row_y + swatch_h * 0.5);
                let mut cells = Vec::with_capacity(cols);
                for i in 0..cols {
                    let x = origin.x + label_w + i as f32 * (sw + cell_gap);
                    let r = Rect::from_min_size(pos2(x, row_y), vec2(sw, swatch_h));
                    cells.push(r);
                }
                hue_rows.push((lbl, pos2(origin.x, lbl_y), cells));
                y += swatch_h + Space::S4.pts();
            }
            let on_solid_glyph = shape_role(m, TextRole::Caption, Some(Weight::Strong), "A", 24.0, 1);

            (
                SpecimenLayout::Color {
                    neutral_headers,
                    neutral_label: (n_lbl_sh, pos2(origin.x, n_lbl_y)),
                    neutral_cells,
                    hue_headers,
                    hue_rows,
                    on_solid_glyph,
                },
                (y - Space::S4.pts()) - origin.y,
            )
        }
        ComponentId::Space => {
            let mut bars = Vec::new();
            let mut y = origin.y;
            let row_h = Space::S16.pts() + Space::S4.pts();
            let bar_h = Space::S8.pts();
            for sp in Space::ALL {
                let name = shape_role(
                    m,
                    TextRole::Mono,
                    Some(Weight::Strong),
                    &format!("{:<5} {:>2}pt", sp.name(), sp.pts() as u32),
                    96.0,
                    1,
                );
                // True 1:1 logical pt width so each step shows its real on-screen size.
                let bar_rect = Rect::from_min_size(
                    pos2(origin.x + 104.0, y + (row_h - bar_h) * 0.5),
                    vec2(sp.pts(), bar_h),
                );
                let row_rect = Rect::from_min_size(pos2(origin.x, y), vec2(width, row_h));
                bars.push((name, bar_rect, row_rect));
                y += row_h + Space::S4.pts();
            }
            y += Space::S12.pts();
            let gap = Space::S8.pts();
            let bw = ((width - gap * 3.0) / 4.0).max(76.0);
            let mut radii_boxes = Vec::new();
            for (i, (val, kind, rad)) in [
                ("6pt", "Compact", 6.0),
                ("8pt", "Control", 8.0),
                ("10pt", "Large", 10.0),
                ("12pt", "Surface", Radii::SURFACE),
            ]
            .into_iter()
            .enumerate()
            {
                let r = Rect::from_min_size(pos2(origin.x + i as f32 * (bw + gap), y), vec2(bw, Space::S48.pts()));
                let v_sh = shape_role(m, TextRole::Mono, Some(Weight::Strong), val, bw - Space::S8.pts(), 1);
                let k_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), kind, bw - Space::S8.pts(), 1);
                radii_boxes.push((v_sh, k_sh, r, rad));
            }
            (SpecimenLayout::Space { bars, radii_boxes }, (y + Space::S48.pts()) - origin.y)
        }
        ComponentId::Typography => {
            let mut rows = Vec::new();
            let mut y = origin.y;
            let meta_col = 144.0;
            for role in TextRole::ALL {
                let meta_str = format!("{} · {}/{}", role.name(), role.size(), role.line_height());
                let meta = shape_role(m, TextRole::Mono, Some(Weight::Regular), &meta_str, meta_col - Space::S8.pts(), 1);
                let sample = shape_role(m, role, None, "Lockbook 0123", (width - meta_col).max(120.0), 1);
                let h = sample.height().max(Space::S16.pts() + Space::S4.pts());
                let sample_pos = pos2(origin.x + meta_col, y);
                let sample_cy = sample_pos.y + sample.height() * 0.5;
                let meta_y = meta.metrics.box_top_for_optical_center(sample_cy);
                rows.push((meta, sample, pos2(origin.x, meta_y), sample_pos));
                y += h + Space::S8.pts();
            }
            (SpecimenLayout::Typography { rows }, (y - Space::S8.pts()) - origin.y)
        }
        ComponentId::Icon => {
            let cols = 3usize;
            let gap = Space::S8.pts();
            let cw = ((width - gap * 2.0) / 3.0).max(80.0);
            let ch = Space::S48.pts() + Space::S8.pts();

            // 1. UI Chrome — Phosphor Regular (resting) + Duotone (active toggle)
            let chrome_kicker_sh =
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "UI Chrome · Regular / Duotone", width, 1);
            let mut y = origin.y + chrome_kicker_sh.height() + Space::S8.pts();
            let chrome_kicker = (chrome_kicker_sh, origin);
            let chrome_icons = [
                ("Pin", phosphor::PUSH_PIN),
                ("History", phosphor::CLOCK),
                ("Thread", phosphor::CHATS),
                ("Sidebar", phosphor::SIDEBAR_SIMPLE),
                ("Search", phosphor::SEARCH),
                ("Settings", phosphor::GEAR),
            ];
            let mut chrome_cells = Vec::with_capacity(chrome_icons.len());
            for (i, (name, glyph)) in chrome_icons.into_iter().enumerate() {
                let r = i / cols;
                let c = i % cols;
                let rect = Rect::from_min_size(pos2(origin.x + c as f32 * (cw + gap), y + r as f32 * (ch + gap)), vec2(cw, ch));
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), name, cw - Space::S8.pts(), 1);
                chrome_cells.push((rect, glyph, sh));
            }
            y += 2.0 * ch + gap + Space::S16.pts();

            // 2. Vault Objects — 9 layered 24x24 SVGs (Color / Neutral inactive-tab)
            let object_kicker_sh =
                shape_role(m, TextRole::Caption, Some(Weight::Strong), "Vault Objects · Color / Neutral", width, 1);
            let object_kicker = (object_kicker_sh, pos2(origin.x, y));
            y += object_kicker.0.height() + Space::S8.pts();
            let mut object_cells = Vec::with_capacity(FileIcon::ALL.len());
            for (i, icon) in FileIcon::ALL.into_iter().enumerate() {
                let r = i / cols;
                let c = i % cols;
                let rect = Rect::from_min_size(pos2(origin.x + c as f32 * (cw + gap), y + r as f32 * (ch + gap)), vec2(cw, ch));
                let sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), icon.label(), cw - Space::S8.pts(), 1);
                object_cells.push((rect, icon, sh));
            }
            let total_h = (y + 3.0 * ch + 2.0 * gap) - origin.y;
            (SpecimenLayout::Icon { chrome_kicker, chrome_cells, object_kicker, object_cells }, total_h)
        }
        ComponentId::Surface => {
            // 1. Flat ground hierarchy separated by structural 1pt hairlines
            let g_kicker_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Grounds · Hairline pane seams",
                width,
                1,
            );
            let mut y = origin.y + g_kicker_sh.height() + Space::S8.pts();
            let grounds_kicker = (g_kicker_sh, origin);

            let strip_h = Space::S64.pts();
            let grounds_strip = Rect::from_min_size(pos2(origin.x, y), vec2(width, strip_h));
            let col_w = width / 3.0;
            let ground_specs = [
                ("Canvas", "neutral.canvas", SurfaceGround::Canvas),
                ("Chrome", "neutral.subtle", SurfaceGround::Chrome),
                ("Tinted", "accent.tint_bg", SurfaceGround::Tinted),
            ];
            let mut grounds = Vec::with_capacity(3);
            for (i, (t, s, g)) in ground_specs.into_iter().enumerate() {
                let r = Rect::from_min_size(pos2(origin.x + i as f32 * col_w, y), vec2(col_w, strip_h));
                let title = shape_role(m, TextRole::Body, Some(Weight::Strong), t, col_w - Space::S24.pts(), 1);
                let sub = shape_role(m, TextRole::Caption, Some(Weight::Regular), s, col_w - Space::S24.pts(), 1);
                grounds.push((r, title, sub, g));
            }
            y = grounds_strip.bottom() + Space::S16.pts();

            // 2. Borderless + Contact shadow Elevated cards & Focus Halo over a recessed Chrome stage
            let e_kicker_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "Elevation · Borderless + Contact shadow & Focus Halo",
                width,
                1,
            );
            let elev_kicker = (e_kicker_sh, pos2(origin.x, y));
            y += elev_kicker.0.height() + Space::S8.pts();

            let stage_pad = Space::S16.pts();
            let card_h = Space::S64.pts() + Space::S8.pts();
            let elev_stage = Rect::from_min_size(pos2(origin.x, y), vec2(width, card_h + stage_pad * 2.0));
            let gap = Space::S16.pts();
            let cw = ((width - stage_pad * 2.0 - gap) * 0.5).max(100.0);
            let elev_specs = [
                ("Elevated", "Borderless + Contact", false),
                ("Focus Halo", "Keyboard focus only", true),
            ];
            let mut elev_cards = Vec::with_capacity(2);
            for (i, (t, s, halo)) in elev_specs.into_iter().enumerate() {
                let r = Rect::from_min_size(
                    pos2(origin.x + stage_pad + i as f32 * (cw + gap), y + stage_pad),
                    vec2(cw, card_h),
                );
                let title = shape_role(m, TextRole::Body, Some(Weight::Strong), t, cw - Space::S24.pts(), 1);
                let sub = shape_role(m, TextRole::Caption, Some(Weight::Regular), s, cw - Space::S24.pts(), 1);
                elev_cards.push((r, title, sub, halo));
            }

            (
                SpecimenLayout::Surface {
                    grounds_kicker,
                    grounds_strip,
                    grounds,
                    elev_kicker,
                    elev_stage,
                    elev_cards,
                },
                elev_stage.bottom() - origin.y,
            )
        }
        ComponentId::Motion => {
            let mut bx = origin.x;
            let p_trig = button::Props::primary(if state.motion_active { "Reverse" } else { "Trigger" }).compact();
            let l_trig = button::layout(&p_trig, pos2(bx, origin.y), m);
            bx += l_trig.rect.width() + Space::S8.pts();

            let p_fade = button::Props::secondary(if state.motion_fade.is_open() { "Hide fade" } else { "Show fade" }).compact();
            let l_fade = button::layout(&p_fade, pos2(bx, origin.y), m);
            bx += l_fade.rect.width() + Space::S8.pts();

            let p_anc = button::Props::secondary(if state.motion_anchored.is_open() { "Hide anchored" } else { "Show anchored" }).compact();
            let l_anc = button::layout(&p_anc, pos2(bx, origin.y), m);

            let y1 = l_trig.rect.bottom() + Space::S16.pts();
            let track_h = Space::S8.pts();
            let row_h = Space::S16.pts();
            let lbl_w = 112.0;
            let track_x = origin.x + lbl_w + Space::S8.pts();
            let track_w = (width - lbl_w - Space::S8.pts()).max(64.0);

            let q_lbl = (shape_role(m, TextRole::Mono, Some(Weight::Regular), "Quick  · 120ms", lbl_w, 1), pos2(origin.x, y1));
            let q_track = Rect::from_min_size(pos2(track_x, y1 + (row_h - track_h) * 0.5), vec2(track_w, track_h));

            let y2 = y1 + Space::S24.pts();
            let s_lbl = (shape_role(m, TextRole::Mono, Some(Weight::Regular), "Smooth · 220ms", lbl_w, 1), pos2(origin.x, y2));
            let s_track = Rect::from_min_size(pos2(track_x, y2 + (row_h - track_h) * 0.5), vec2(track_w, track_h));

            let y3 = y2 + Space::S24.pts();
            let g_lbl = (shape_role(m, TextRole::Mono, Some(Weight::Regular), "Gentle · 320ms", lbl_w, 1), pos2(origin.x, y3));
            let g_track = Rect::from_min_size(pos2(track_x, y3 + (row_h - track_h) * 0.5), vec2(track_w, track_h));

            // Side-by-side live abstract parent-to-child Presence stages: Fade vs Anchored
            let cap_y = y3 + row_h + Space::S16.pts();
            let cap_cols = row_place(
                Rect::from_min_size(pos2(origin.x, cap_y), vec2(width, Space::S16.pts())),
                Space::S12.pts(),
                &[Slot::Grow(1.0), Slot::Grow(1.0)],
            );
            let fade_cap_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "Fade · in place", cap_cols[0].width(), 1);
            let anc_cap_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "Anchored · 6pt from edge", cap_cols[1].width(), 1);
            let stage_top = cap_y + fade_cap_sh.height().max(anc_cap_sh.height()) + Space::S4.pts();
            let stage_h = Space::S64.pts() + Space::S16.pts();
            let stage_rect = Rect::from_min_size(pos2(origin.x, stage_top), vec2(width, stage_h));
            let cols = row_place(stage_rect, Space::S12.pts(), &[Slot::Grow(1.0), Slot::Grow(1.0)]);
            let fade_stage = cols[0];
            let anchored_stage = cols[1];

            let layout_pair = |stage: Rect, badge_txt: &'static str, badge_tone: status::Tone, btn_txt: &'static str| {
                let card = pad(stage, Insets::uniform(Space::S8.pts()));
                let bp = badge::Props::new(badge_txt, badge_tone).with_dot();
                let bm = badge::measure(&bp, m);
                let btn_p = button::Props::secondary(btn_txt).compact();
                let btn_m = button::measure(&btn_p, m);
                let btn_h = btn_m.rect.height();
                let gap = Space::S8.pts();
                let pair_w = bm.rect.width() + gap + btn_m.rect.width();
                let px = card.center().x - pair_w * 0.5;
                let bl = bm.at(pos2(px, card.center().y - badge::HEIGHT * 0.5));
                let btn_l = btn_m.at(pos2(px + bl.rect.width() + gap, card.center().y - btn_h * 0.5));
                (card, (bp, bl), (btn_p, btn_l))
            };

            let (fade_card, fade_badge, fade_child_btn) = layout_pair(fade_stage, "Synced", status::Tone::Success, "Open");
            let (anchored_card, anchored_badge, anchored_child_btn) =
                layout_pair(anchored_stage, "Saved", status::Tone::Accent, "Undo");
            (
                SpecimenLayout::Motion(Box::new(MotionSpecimenLayout {
                    trigger: (p_trig, l_trig),
                    fade_btn: (p_fade, l_fade),
                    anchored_btn: (p_anc, l_anc),
                    quick_label: q_lbl,
                    quick_track: q_track,
                    smooth_label: s_lbl,
                    smooth_track: s_track,
                    gentle_label: g_lbl,
                    gentle_track: g_track,
                    fade_caption: (fade_cap_sh, cap_cols[0].min),
                    fade_stage,
                    fade_card,
                    fade_badge,
                    fade_child_btn,
                    anchored_caption: (anc_cap_sh, cap_cols[1].min),
                    anchored_stage,
                    anchored_card,
                    anchored_badge,
                    anchored_child_btn,
                })),
                stage_rect.bottom() - origin.y,
            )
        }
        ComponentId::Layout => {
            let budget = Rect::from_min_size(origin, vec2(width, Space::S64.pts() + Space::S48.pts()));
            let halves = col_place(pad(budget, Insets::uniform(Space::S8.pts())), Space::S8.pts(), &[Slot::Fixed(44.0), Slot::Grow(1.0)]);
            let row_slots = row_place(halves[0], Space::S8.pts(), &[Slot::Fixed(72.0), Slot::Grow(1.0), Slot::Grow(2.0)]);
            let row_rects: Vec<_> = row_slots
                .into_iter()
                .zip(["Fix 72", "Grow 1", "Grow 2"])
                .map(|(r, n)| {
                    (r, shape_role(m, TextRole::Mono, Some(Weight::Strong), n, r.width() - Space::S8.pts(), 1))
                })
                .collect();
            let col_slots = row_place(halves[1], Space::S8.pts(), &[Slot::Grow(1.0), Slot::Fixed(112.0)]);
            let col_rects: Vec<_> = col_slots
                .into_iter()
                .zip(["Grow 1", "Fix 112"])
                .map(|(r, n)| {
                    (r, shape_role(m, TextRole::Mono, Some(Weight::Strong), n, r.width() - Space::S8.pts(), 1))
                })
                .collect();
            (SpecimenLayout::LayoutDemo { budget, row_rects, col_rects }, budget.height())
        }
        ComponentId::Interact => {
            let pad_rect = Rect::from_min_size(origin, vec2(width.min(352.0), Space::S64.pts()));
            let pad_label = shape_role(m, TextRole::Body, Some(Weight::Strong), "Hover, press, drag off, or click", 288.0, 1);
            let stats = format!(
                "hov={}  prs={}  clicks={}",
                state.interact_pad.hovered(),
                state.interact_pad.pressed(),
                state.interact_clicks
            );
            let stats_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &stats, width, 1);
            let stats_y = pad_rect.bottom() + Space::S8.pts();
            let total_h = (stats_y + stats_sh.height()) - origin.y;
            let stats_line = (stats_sh, pos2(origin.x, stats_y));
            (SpecimenLayout::InteractDemo { pad_rect, pad_label, stats_line }, total_h)
        }
        ComponentId::FocusActions => {
            let demo = &state.focus_demo;
            let catalog = demo.build_catalog();
            let gap = Space::S8.pts();

            // 1. Live Active Focus Path breadcrumb bar
            let path_rect = Rect::from_min_size(origin, vec2(width, Space::S32.pts()));
            let crumbs = catalog.focus_path().breadcrumbs();
            let path_label = shape_role(
                m,
                TextRole::Mono,
                Some(Weight::Strong),
                &crumbs,
                (width - Space::S16.pts()).max(120.0),
                1,
            );

            // 2. Interactive two-pane stage (+ optional trapped modal overlay)
            let stage_y = path_rect.bottom() + gap;
            let pane_h = 108.0_f32;
            let footer_h = 30.0_f32;
            let stage_h = Space::S12.pts() + pane_h + Space::S8.pts() + footer_h + Space::S12.pts();
            let stage_rect = Rect::from_min_size(pos2(origin.x, stage_y), vec2(width, stage_h));
            let stage_inner = pad(stage_rect, Insets::uniform(Space::S12.pts()));
            let stage_rows = col_place(
                stage_inner,
                Space::S8.pts(),
                &[Slot::Fixed(pane_h), Slot::Fixed(footer_h)],
            );
            let pane_cols = row_place(stage_rows[0], gap, &[Slot::Grow(1.0), Slot::Grow(1.0)]);
            let tree_card = pane_cols[0];
            let editor_card = pane_cols[1];

            let tree_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::FileTree);
            let tree_inner = pad(tree_card, Insets::uniform(Space::S8.pts()));
            let tree_title_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "FILE TREE · ↑↓", tree_inner.width(), 1);
            let tree_title = (tree_title_sh, tree_inner.min);
            let tree_btn_slots = col_place(
                Rect::from_min_max(
                    pos2(tree_inner.left(), tree_inner.top() + Space::S24.pts()),
                    tree_inner.max,
                ),
                Space::S4.pts(),
                &[Slot::Fixed(30.0), Slot::Fixed(30.0)],
            );
            // Active selection uses AccentTint when File Tree is focused; when focus
            // moves to Note Editor, File Tree keeps its selection in a quiet neutral fill.
            let p_road = button::Props::ghost("roadmap.md")
                .compact()
                .selected(tree_active && demo.tree_focus.is_focused(DemoTreeItem::Roadmap));
            let p_ideas = button::Props::ghost("ideas.md")
                .compact()
                .selected(tree_active && demo.tree_focus.is_focused(DemoTreeItem::Ideas));
            let tree_btns = [
                (p_road, button::layout_in(&p_road, tree_btn_slots[0], m)),
                (p_ideas, button::layout_in(&p_ideas, tree_btn_slots[1], m)),
            ];

            let ed_inner = pad(editor_card, Insets::uniform(Space::S8.pts()));
            let editor_title_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "NOTE EDITOR", ed_inner.width(), 1);
            let editor_title = (editor_title_sh, ed_inner.min);
            let ed_btn_slots = col_place(
                Rect::from_min_max(
                    pos2(ed_inner.left(), ed_inner.top() + Space::S24.pts()),
                    ed_inner.max,
                ),
                Space::S4.pts(),
                &[Slot::Fixed(30.0), Slot::Fixed(30.0)],
            );
            let p_bold = button::Props::ghost("Bold")
                .compact()
                .shortcut("⌘B");
            let p_copy = button::Props::ghost("Copy")
                .compact()
                .copy_feedback(true)
                .shortcut("⌘C");
            let editor_btns = [
                (p_bold, button::layout_in(&p_bold, ed_btn_slots[0], m)),
                (p_copy, button::layout_in(&p_copy, ed_btn_slots[1], m)),
            ];

            let p_modal_btn = button::Props::secondary("Open Modal")
                .compact()
                .shortcut("⇧⌘M");
            let m_modal = button::measure(&p_modal_btn, m);
            let modal_trigger = (
                p_modal_btn,
                m_modal.at(pos2(stage_rows[1].left(), stage_rows[1].top())),
            );

            let modal_overlay = demo.modal_open.then(|| {
                let card = Rect::from_center_size(
                    stage_rect.center(),
                    vec2((stage_rect.width() - Space::S48.pts()).min(264.0), 120.0),
                );
                let inner = pad(card, Insets::uniform(Space::S12.pts()));
                let title_sh = shape_role(
                    m,
                    TextRole::Body,
                    Some(Weight::Strong),
                    &format!("Delete {}?", demo.active_file_name()),
                    inner.width(),
                    1,
                );
                let sub_sh = shape_role(
                    m,
                    TextRole::Caption,
                    Some(Weight::Regular),
                    "Tab trapped · background occluded",
                    inner.width(),
                    1,
                );
                let title = (title_sh, inner.min);
                let subtitle = (sub_sh, pos2(inner.left(), inner.top() + Space::S24.pts()));

                let p_cancel = button::Props::secondary("Cancel").compact();
                let p_confirm = button::Props::primary_danger("Delete").compact();
                let m_cancel = button::measure(&p_cancel, m);
                let m_confirm = button::measure(&p_confirm, m);
                let btn_y = inner.bottom() - 30.0;
                let confirm_x = inner.right() - m_confirm.rect.width();
                let cancel_x = confirm_x - Space::S8.pts() - m_cancel.rect.width();
                FocusDemoModalLayout {
                    card,
                    title,
                    subtitle,
                    btns: [
                        (p_cancel, m_cancel.at(pos2(cancel_x, btn_y))),
                        (p_confirm, m_confirm.at(pos2(confirm_x, btn_y))),
                    ],
                }
            });

            // 3. Live Contextual Action Surface (exact output of ActionCatalog::palette_items)
            let pal_y = stage_rect.bottom() + Space::S12.pts();
            let pal_head_sh = shape_role(
                m,
                TextRole::Caption,
                Some(Weight::Strong),
                "ACTIVE ACTION SURFACE · INNERMOST FIRST",
                width,
                1,
            );
            let palette_heading = (pal_head_sh, pos2(origin.x, pal_y));

            let innermost_scope = catalog.focus_path().innermost().map(|e| e.id);
            let items = catalog.palette_items();
            let mut row_y = pal_y + Space::S24.pts();
            let row_h = Space::S32.pts();
            let mut palette_rows = Vec::with_capacity(items.len().min(4));
            for act in items.into_iter().take(4) {
                let rect = Rect::from_min_size(pos2(origin.x, row_y), vec2(width, row_h));
                let cy = rect.center().y;
                let scope_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), act.scope_label, 112.0, 1);
                let scope_pos = pos2(rect.left() + Space::S8.pts(), scope_sh.metrics.box_top_for_optical_center(cy));
                let title_x = rect.left() + 116.0;
                let title_sh = shape_role(
                    m,
                    TextRole::Body,
                    Some(Weight::Regular),
                    act.title,
                    (width - 172.0).max(80.0),
                    1,
                );
                let title_pos = pos2(title_x, title_sh.metrics.box_top_for_optical_center(cy));
                let shortcut = act.shortcut.map(|ch| {
                    let lbl = ch.display_label();
                    let sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &lbl, 64.0, 1);
                    let pos = pos2(
                        rect.right() - Space::S8.pts() - sh.width(),
                        sh.metrics.box_top_for_optical_center(cy),
                    );
                    (sh, pos)
                });
                palette_rows.push(FocusDemoActionRow {
                    action: act.id,
                    is_innermost: Some(act.scope) == innermost_scope,
                    rect,
                    scope: (scope_sh, scope_pos),
                    title: (title_sh, title_pos),
                    shortcut,
                });
                row_y += row_h + Space::S4.pts();
            }

            let last_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), &demo.last_dispatch, width, 1);
            let last_y = row_y + Space::S4.pts();
            let total_h = (last_y + last_sh.height()) - origin.y;
            let last_line = (last_sh, pos2(origin.x, last_y));

            (
                SpecimenLayout::FocusActionsDemo(Box::new(FocusActionsDemoLayout {
                    path_rect,
                    path_label,
                    stage_rect,
                    tree_card,
                    tree_title,
                    tree_btns,
                    editor_card,
                    editor_title,
                    editor_btns,
                    modal_trigger,
                    modal_overlay,
                    palette_heading,
                    palette_rows,
                    last_line,
                })),
                total_h,
            )
        }
        ComponentId::Checkbox => {
            let mut y = origin.y;

            // 1. Live interactive tri-state row
            let live_k_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "INTERACTIVE STATES", width, 1);
            let live_kicker = (live_k_sh, pos2(origin.x, y));
            y += live_kicker.0.height() + Space::S8.pts();

            let live_labels = ["Unchecked", "Checked", "Mixed"];
            let col_w = (width / 3.0).floor();
            let live_items: [(checkbox::Props<'static>, checkbox::Layout); 3] =
                std::array::from_fn(|i| {
                    let props = checkbox::Props::new(state.cb_live_vals[i]).label(live_labels[i]);
                    let lay = checkbox::layout(&props, pos2(origin.x + col_w * i as f32, y), m);
                    (props, lay)
                });
            y += checkbox::ROW_HEIGHT + Space::S16.pts();

            // 2. State Matrix (Rest / Hover / Focus / Pressed / Disabled)
            let mat_k_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "STATE MATRIX", width, 1);
            let matrix_kicker = (mat_k_sh, pos2(origin.x, y));
            y += matrix_kicker.0.height() + Space::S8.pts();

            let row_label_w = 84.0;
            let cell_col_w = ((width - row_label_w) / 3.0).floor();
            let row_names = ["Unchecked", "Checked", "Disabled"];
            let mut matrix_row_labels = Vec::with_capacity(3);
            let mut matrix_cells = Vec::with_capacity(9);

            let matrix_spec: [[(checkbox::State, checkbox::Props<'static>); 3]; 3] = [
                [
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::unchecked().label("Rest")),
                    (checkbox::State::preview(1.0, 0.0, false), checkbox::Props::unchecked().label("Hover")),
                    (checkbox::State::preview(0.0, 0.0, true), checkbox::Props::unchecked().label("Focus")),
                ],
                [
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::checked().label("Rest")),
                    (checkbox::State::preview(1.0, 0.0, false), checkbox::Props::checked().label("Hover")),
                    (checkbox::State::preview(1.0, 1.0, false), checkbox::Props::checked().label("Press")),
                ],
                [
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::unchecked().label("Off").disabled(true)),
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::checked().label("On").disabled(true)),
                    (checkbox::State::preview(0.0, 0.0, false), checkbox::Props::indeterminate().label("Mixed").disabled(true)),
                ],
            ];

            for (r_idx, (r_name, cells)) in row_names.into_iter().zip(matrix_spec).enumerate() {
                let row_y = y + r_idx as f32 * (checkbox::ROW_HEIGHT + Space::S8.pts());
                let lbl = shape_role(m, TextRole::Caption, Some(Weight::Regular), r_name, row_label_w - Space::S8.pts(), 1);
                let lbl_y = lbl.metrics.box_top_for_optical_center(row_y + checkbox::ROW_HEIGHT * 0.5);
                matrix_row_labels.push((lbl, pos2(origin.x, lbl_y)));
                for (c_idx, (st, props)) in cells.into_iter().enumerate() {
                    let cx = origin.x + row_label_w + c_idx as f32 * cell_col_w;
                    let clay = checkbox::layout(&props, pos2(cx, row_y), m);
                    matrix_cells.push((st, props, clay));
                }
            }
            let matrix_row_labels: [(ShapedText, Pos2); 3] =
                matrix_row_labels.try_into().ok().expect("3 matrix rows");
            y += 3.0 * checkbox::ROW_HEIGHT + 2.0 * Space::S8.pts() + Space::S16.pts();

            // 3. Compact Checklist Row Example (editor / Import Artifacts pattern)
            let cl_k_sh = shape_role(m, TextRole::Caption, Some(Weight::Strong), "COMPACT CHECKLIST", width, 1);
            let checklist_kicker = (cl_k_sh, pos2(origin.x, y));
            y += checklist_kicker.0.height() + Space::S8.pts();

            let card_top = y;
            let card_pad_x = Space::S12.pts();
            let card_pad_y = Space::S8.pts();
            let row_h = 28.0;

            let checked_cnt = state.cb_list_vals.iter().filter(|&&v| v).count();
            let parent_state = match checked_cnt {
                0 => CheckState::Unchecked,
                3 => CheckState::Checked,
                _ => CheckState::Indeterminate,
            };
            let parent_props = checkbox::Props::new(parent_state).label("Select all artifacts");
            let parent_rect = Rect::from_min_size(
                pos2(origin.x + card_pad_x, card_top + card_pad_y),
                vec2((width - card_pad_x * 2.0 - 44.0).max(96.0), row_h),
            );
            let parent_lay = checkbox::layout_in(&parent_props, parent_rect, m);
            let count_sh = shape_role(
                m,
                TextRole::Mono,
                Some(Weight::Regular),
                &format!("{checked_cnt} / 3"),
                40.0,
                1,
            );
            let count_pos = pos2(
                origin.x + width - card_pad_x - count_sh.width(),
                count_sh.metrics.box_top_for_optical_center(parent_rect.center().y),
            );

            let checklist_divider_y = parent_rect.bottom() + Space::S4.pts();
            let items_top = checklist_divider_y + Space::S4.pts();

            let item_defs: [(&'static str, &'static str); 3] = [
                ("roadmap.md", "12 KB"),
                ("architecture.md", "8 KB"),
                ("scratchpad.md", "3 KB"),
            ];
            let checklist_rows: [(Rect, checkbox::Props<'static>, checkbox::Layout, ShapedText, Pos2); 3] =
                std::array::from_fn(|i| {
                    let (name, meta) = item_defs[i];
                    let ry = items_top + i as f32 * row_h;
                    let row_rect = Rect::from_min_size(
                        pos2(origin.x + Space::S4.pts(), ry),
                        vec2(width - Space::S8.pts(), row_h),
                    );
                    let meta_sh = shape_role(m, TextRole::Mono, Some(Weight::Regular), meta, 56.0, 1);
                    let meta_pos = pos2(
                        row_rect.right() - Space::S8.pts() - meta_sh.width(),
                        meta_sh.metrics.box_top_for_optical_center(row_rect.center().y),
                    );
                    let cb_props = checkbox::Props::from_bool(state.cb_list_vals[i]).label(name);
                    let cb_rect = Rect::from_min_size(
                        pos2(origin.x + card_pad_x, ry),
                        vec2((meta_pos.x - (origin.x + card_pad_x) - Space::S8.pts()).max(80.0), row_h),
                    );
                    let cb_lay = checkbox::layout_in(&cb_props, cb_rect, m);
                    (row_rect, cb_props, cb_lay, meta_sh, meta_pos)
                });

            let card_bot = items_top + 3.0 * row_h + card_pad_y;
            let checklist_card = Rect::from_min_max(
                pos2(origin.x, card_top),
                pos2(origin.x + width, card_bot),
            );

            (
                SpecimenLayout::Checkbox(Box::new(CheckboxSpecimenLayout {
                    live_kicker,
                    live_items,
                    matrix_kicker,
                    matrix_row_labels,
                    matrix_cells,
                    checklist_kicker,
                    checklist_card,
                    checklist_divider_y,
                    checklist_parent: (parent_props, parent_lay),
                    checklist_count: (count_sh, count_pos),
                    checklist_rows,
                })),
                card_bot - origin.y,
            )
        }
        ComponentId::Status => {
            let specs = [
                badge::Props::new("Synced", status::Tone::Success).with_dot(),
                badge::Props::new("Active", status::Tone::Accent).with_dot(),
                badge::Props::new("Offline", status::Tone::Warning).with_icon(phosphor::WARNING),
                badge::Props::new("Error", status::Tone::Danger).with_icon(phosphor::X_CIRCLE),
                badge::Props::new("v3", status::Tone::Info),
            ];
            let mut badges = Vec::new();
            let mut bx = origin.x;
            let mut by = origin.y;
            let gap = Space::S8.pts();
            for bp in specs {
                let bm = badge::measure(&bp, m);
                if bx > origin.x && bx + bm.rect.width() > origin.x + width {
                    bx = origin.x;
                    by += badge::HEIGHT + gap;
                }
                let bl = bm.at(pos2(bx, by));
                bx += bl.rect.width() + gap;
                badges.push((bp, bl));
            }
            let y1 = by + badge::HEIGHT + Space::S16.pts();
            let bar_w = (width - 120.0).max(96.0);
            let bar_h = Space::S8.pts();
            let l1 = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Sync · 68%", 112.0, 1);
            let l2 = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Quota · 92%", 112.0, 1);
            let cy1 = y1 + Space::S8.pts();
            let cy2 = y1 + Space::S24.pts() + Space::S8.pts();
            let progress_rects = vec![
                (
                    l1,
                    pos2(origin.x, y1),
                    Rect::from_min_size(pos2(origin.x + 116.0, cy1 - bar_h * 0.5), vec2(bar_w, bar_h)),
                    0.68,
                    status::Tone::Accent,
                ),
                (
                    l2,
                    pos2(origin.x, y1 + Space::S24.pts()),
                    Rect::from_min_size(pos2(origin.x + 116.0, cy2 - bar_h * 0.5), vec2(bar_w, bar_h)),
                    0.92,
                    status::Tone::Warning,
                ),
            ];
            let y2 = y1 + Space::S48.pts() + Space::S8.pts();
            let row_cy = y2 + Space::S8.pts();
            let spinner_center = pos2(origin.x + Space::S8.pts(), row_cy);
            let spin_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Spinner", 72.0, 1);
            let spin_y = spin_sh.metrics.box_top_for_optical_center(row_cy);
            let spinner_label = (spin_sh, pos2(origin.x + Space::S24.pts(), spin_y));
            let dx = origin.x + 128.0;
            let status_dots = vec![
                (pos2(dx, row_cy), status::Tone::Success),
                (pos2(dx + Space::S12.pts(), row_cy), status::Tone::Warning),
                (pos2(dx + Space::S24.pts(), row_cy), status::Tone::Danger),
            ];
            let dots_sh = shape_role(m, TextRole::Caption, Some(Weight::Regular), "Status dots", 120.0, 1);
            let dots_y = dots_sh.metrics.box_top_for_optical_center(row_cy);
            let status_dots_label = (dots_sh, pos2(dx + Space::S32.pts() + Space::S4.pts(), dots_y));
            (
                SpecimenLayout::Status {
                    badges,
                    progress_rects,
                    spinner_center,
                    spinner_label,
                    status_dots,
                    status_dots_label,
                },
                (y2 + Space::S16.pts()) - origin.y,
            )
        }
        _ => {
            let reqs = reduced_built_from(selected);
            let ready = reqs.iter().filter(|id| id.spec().status.is_built()).count();
            let title_sh = shape_role(
                m,
                TextRole::Body,
                Some(Weight::Strong),
                &format!("Planned · {ready} / {} direct ingredients drafted", reqs.len()),
                width,
                1,
            );
            let mut y = origin.y + title_sh.height() + Space::S12.pts();
            let title = (title_sh, origin);
            let mut rows = Vec::new();
            for dep in reqs {
                let dspec = dep.spec();
                let name = shape_role(m, TextRole::Caption, Some(Weight::Regular), dspec.name, 144.0, 1);
                let tone = match dspec.status {
                    ComponentStatus::Reviewed => status::Tone::Success,
                    ComponentStatus::Unreviewed => status::Tone::Warning,
                    ComponentStatus::Planned => status::Tone::Neutral,
                };
                let bp = badge::Props::new(dspec.status.label(), tone).with_dot();
                let bl = badge::layout(&bp, pos2(origin.x + 152.0, y), m);
                let name_y = name.metrics.box_top_for_optical_center(bl.rect.center().y);
                rows.push((name, bp, bl, pos2(origin.x, name_y)));
                y += badge::HEIGHT + Space::S4.pts();
            }
            (SpecimenLayout::Planned { title, rows }, (y - origin.y).max(Space::S64.pts()))
        }
    }
}

fn paint_specimen(state: &State, specimen: &SpecimenLayout, cs: &ColorSystem, p: &mut PaintCtx<'_>) {
    match specimen {
        SpecimenLayout::Button(btn) => {
            let ButtonSpecimenLayout {
                row_labels,
                variants,
                compact,
                default_btn,
                copy,
                shortcut,
                patterns_kicker,
                sb_search,
                sb_new,
                split_btn,
                send_pill,
                pin,
                disabled,
                loading,
                focus_preview,
            } = btn.as_ref();
            for (lbl, pos) in row_labels {
                lbl.paint_at(p, *pos, cs.neutral.text_muted);
            }
            for (idx, (props, blay)) in variants.iter().enumerate() {
                button::paint(&state.btn_variants[idx], props, blay, cs, p);
            }
            button::paint(&state.btn_compact, &compact.0, &compact.1, cs, p);
            button::paint(&state.btn_default, &default_btn.0, &default_btn.1, cs, p);
            button::paint(&state.btn_copy, &copy.0, &copy.1, cs, p);
            button::paint(&state.btn_shortcut, &shortcut.0, &shortcut.1, cs, p);

            patterns_kicker.0.paint_at(p, patterns_kicker.1, cs.neutral.text_muted);
            button::paint(&state.btn_sb_search, &sb_search.0, &sb_search.1, cs, p);
            button::paint(&state.btn_sb_new, &sb_new.0, &sb_new.1, cs, p);
            button::split::paint(&state.btn_split, &split_btn.0, &split_btn.1, cs, p);
            button::paint(&state.btn_send, &send_pill.0, &send_pill.1, cs, p);
            button::paint(&state.btn_pin, &pin.0, &pin.1, cs, p);

            button::paint(&state.btn_disabled, &disabled.0, &disabled.1, cs, p);
            button::paint(&state.btn_loading, &loading.0, &loading.1, cs, p);
            let focus_st = button::State::preview(0.0, 0.0, true);
            button::paint(&focus_st, &focus_preview.0, &focus_preview.1, cs, p);
        }
        SpecimenLayout::Checkbox(cb) => {
            let CheckboxSpecimenLayout {
                live_kicker,
                live_items,
                matrix_kicker,
                matrix_row_labels,
                matrix_cells,
                checklist_kicker,
                checklist_card,
                checklist_divider_y,
                checklist_parent,
                checklist_count,
                checklist_rows,
            } = cb.as_ref();

            live_kicker.0.paint_at(p, live_kicker.1, Ink::Tertiary.resolve(cs));
            for (i, (props, clay)) in live_items.iter().enumerate() {
                checkbox::paint(&state.cb_live_states[i], props, clay, cs, p);
            }

            matrix_kicker.0.paint_at(p, matrix_kicker.1, Ink::Tertiary.resolve(cs));
            for (lbl, pos) in matrix_row_labels {
                lbl.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
            }
            for (st, props, clay) in matrix_cells {
                checkbox::paint(st, props, clay, cs, p);
            }

            checklist_kicker.0.paint_at(p, checklist_kicker.1, Ink::Tertiary.resolve(cs));
            let card_r = Radii::inner(Radii::SURFACE, Space::S4.pts());
            p.rect_filled(*checklist_card, card_r, cs.neutral.subtle);
            p.rect_stroke(*checklist_card, card_r, hairline(cs), StrokeKind::Inside);

            checkbox::paint(&state.cb_list_parent, &checklist_parent.0, &checklist_parent.1, cs, p);
            checklist_count.0.paint_at(p, checklist_count.1, Ink::Tertiary.resolve(cs));
            p.line_segment(
                [
                    pos2(checklist_card.left() + Space::S12.pts(), *checklist_divider_y),
                    pos2(checklist_card.right() - Space::S12.pts(), *checklist_divider_y),
                ],
                hairline(cs),
            );

            for (i, (row_rect, props, clay, meta, meta_pos)) in checklist_rows.iter().enumerate() {
                let hov_e = p.sample(state.cb_list_items[i].interact.hover_channel());
                if hov_e > 0.01 {
                    p.rect_filled(
                        *row_rect,
                        Radii::CHIP,
                        cs.neutral.fill.gamma_multiply(hov_e),
                    );
                }
                checkbox::paint(&state.cb_list_items[i], props, clay, cs, p);
                meta.paint_at(p, *meta_pos, Ink::Tertiary.resolve(cs));
            }
        }
        SpecimenLayout::Color {
            neutral_headers,
            neutral_label,
            neutral_cells,
            hue_headers,
            hue_rows,
            on_solid_glyph,
        } => {
            for (sh, pos) in neutral_headers {
                sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
            }
            neutral_label.0.paint_at(p, neutral_label.1, Ink::Secondary.resolve(cs));
            for (i, (rect, col)) in neutral_cells.iter().zip(cs.neutral.swatches()).enumerate() {
                p.rect_filled(*rect, Space::S4.pts(), col);
                if i == 0 {
                    // Canvas matches the well background, so outline it quietly.
                    p.rect_stroke(*rect, Space::S4.pts(), hairline(cs), StrokeKind::Inside);
                }
            }

            for (sh, pos) in hue_headers {
                sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
            }
            let palettes = [
                cs.hue(Hue::Red),
                cs.hue(Hue::Green),
                cs.hue(Hue::Yellow),
                cs.hue(Hue::Blue),
                cs.hue(Hue::Magenta),
                cs.hue(Hue::Cyan),
            ];
            for ((lbl, pos, cells), pal) in hue_rows.iter().zip(palettes) {
                lbl.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                for (i, (rect, col)) in cells.iter().zip(pal.swatches()).enumerate() {
                    p.rect_filled(*rect, Space::S4.pts(), col);
                    if i + 1 == pal.solid_step {
                        // Show `on_solid` directly over each hue's assigned `solid` step.
                        on_solid_glyph.paint_centered(p, *rect, pal.on_solid);
                    }
                }
            }
        }
        SpecimenLayout::Space { bars, radii_boxes } => {
            for (name, bar_rect, row_rect) in bars {
                let ny = name.metrics.box_top_for_optical_center(row_rect.center().y);
                name.paint_at(p, pos2(row_rect.left(), ny), Ink::Primary.resolve(cs));
                p.rect_filled(*bar_rect, Space::Micro.pts(), cs.accent().solid);
            }
            for (v_sh, k_sh, r, rad) in radii_boxes {
                p.rect_filled(*r, *rad, cs.neutral.fill);
                p.rect_stroke(*r, *rad, Stroke::new(1.0, cs.neutral.border), StrokeKind::Inside);
                let top_half = Rect::from_min_max(r.min, pos2(r.right(), r.center().y + Space::Micro.pts()));
                let bot_half = Rect::from_min_max(pos2(r.left(), r.center().y - Space::Micro.pts()), r.max);
                v_sh.paint_centered(p, top_half, Ink::Primary.resolve(cs));
                k_sh.paint_centered(p, bot_half, Ink::Tertiary.resolve(cs));
            }
        }
        SpecimenLayout::Typography { rows } => {
            for (meta, sample, p_meta, p_sample) in rows {
                meta.paint_at(p, *p_meta, Ink::Tertiary.resolve(cs));
                sample.paint_at(p, *p_sample, Ink::Primary.resolve(cs));
            }
        }
        SpecimenLayout::Icon { chrome_kicker, chrome_cells, object_kicker, object_cells } => {
            chrome_kicker.0.paint_at(p, chrome_kicker.1, Ink::Tertiary.resolve(cs));
            for (rect, glyph, sh) in chrome_cells {
                p.rect_filled(*rect, Radii::CHIP, cs.neutral.subtle);
                let cy = rect.top() + Space::S16.pts() + Space::S4.pts();
                paint_icon_centered(p, pos2(rect.center().x - Space::S16.pts(), cy), glyph, 16.0, IconVariant::Regular, Ink::Secondary.resolve(cs));
                paint_icon_centered(p, pos2(rect.center().x + Space::S16.pts(), cy), glyph, 16.0, IconVariant::Duotone, Ink::Accent.resolve(cs));
                sh.paint_centered(
                    p,
                    Rect::from_min_max(pos2(rect.left(), rect.bottom() - Space::S24.pts()), rect.max),
                    Ink::Tertiary.resolve(cs),
                );
            }
            object_kicker.0.paint_at(p, object_kicker.1, Ink::Tertiary.resolve(cs));
            for (rect, icon, sh) in object_cells {
                p.rect_filled(*rect, Radii::CHIP, cs.neutral.subtle);
                let cy = rect.top() + Space::S16.pts() + Space::S4.pts();
                paint_file_icon(p, pos2(rect.center().x - Space::S16.pts(), cy), 18.0, *icon, FileIconTone::Color, None, cs);
                paint_file_icon(p, pos2(rect.center().x + Space::S16.pts(), cy), 18.0, *icon, FileIconTone::Neutral, None, cs);
                sh.paint_centered(
                    p,
                    Rect::from_min_max(pos2(rect.left(), rect.bottom() - Space::S24.pts()), rect.max),
                    Ink::Tertiary.resolve(cs),
                );
            }
        }
        SpecimenLayout::Surface {
            grounds_kicker,
            grounds_strip,
            grounds,
            elev_kicker,
            elev_stage,
            elev_cards,
        } => {
            grounds_kicker.0.paint_at(p, grounds_kicker.1, Ink::Secondary.resolve(cs));
            let strip_r = Radii::inner(Radii::SURFACE, Space::S4.pts());
            // Paint left & right panes slightly extended with outer rounding, then cover the
            // overlap with the square middle pane so outer corners are rounded and seams are flush.
            if grounds.len() == 3 {
                let left_r = Rect::from_min_max(
                    grounds[0].0.min,
                    pos2(grounds[0].0.right() + strip_r, grounds[0].0.bottom()),
                );
                let right_r = Rect::from_min_max(
                    pos2(grounds[2].0.left() - strip_r, grounds[2].0.top()),
                    grounds[2].0.max,
                );
                p.rect_filled(left_r, strip_r, grounds[0].3.fill(cs));
                p.rect_filled(right_r, strip_r, grounds[2].3.fill(cs));
                p.rect_filled(grounds[1].0, 0.0, grounds[1].3.fill(cs));
            }
            for (i, (rect, title, sub, _)) in grounds.iter().enumerate() {
                if i > 0 {
                    p.line_segment(
                        [pos2(rect.left(), rect.top()), pos2(rect.left(), rect.bottom())],
                        hairline(cs),
                    );
                }
                let tx = rect.left() + Space::S12.pts();
                let ty = rect.top() + Space::S12.pts();
                title.paint_at(p, pos2(tx, ty), Ink::Primary.resolve(cs));
                sub.paint_at(p, pos2(tx, ty + title.height() + Space::S4.pts()), Ink::Tertiary.resolve(cs));
            }
            p.rect_stroke(*grounds_strip, strip_r, hairline(cs), StrokeKind::Inside);

            elev_kicker.0.paint_at(p, elev_kicker.1, Ink::Secondary.resolve(cs));
            p.rect_filled(*elev_stage, Radii::SURFACE, SurfaceGround::Chrome.fill(cs));
            let card_r = Radii::inner(Radii::SURFACE, Space::S8.pts());
            for (rect, title, sub, halo) in elev_cards {
                paint_card(p, *rect, card_r, SurfaceGround::Elevated.fill(cs), false, cs);
                if *halo {
                    paint_focus_halo(p, *rect, card_r, cs);
                }
                let tx = rect.left() + Space::S12.pts();
                let ty = rect.top() + Space::S12.pts();
                title.paint_at(p, pos2(tx, ty), Ink::Primary.resolve(cs));
                sub.paint_at(p, pos2(tx, ty + title.height() + Space::S4.pts()), Ink::Tertiary.resolve(cs));
            }
        }
        SpecimenLayout::Motion(mot) => {
            let MotionSpecimenLayout {
                trigger,
                fade_btn,
                anchored_btn,
                quick_label,
                quick_track,
                smooth_label,
                smooth_track,
                gentle_label,
                gentle_track,
                fade_caption,
                fade_stage,
                fade_card,
                fade_badge,
                fade_child_btn,
                anchored_caption,
                anchored_stage,
                anchored_card,
                anchored_badge,
                anchored_child_btn,
            } = mot.as_ref();
            button::paint(&state.motion_trigger, &trigger.0, &trigger.1, cs, p);
            button::paint(&state.motion_fade_btn, &fade_btn.0, &fade_btn.1, cs, p);
            button::paint(&state.motion_anchored_btn, &anchored_btn.0, &anchored_btn.1, cs, p);

            quick_label.0.paint_at(p, quick_label.1, Ink::Primary.resolve(cs));
            let qv = p.sample(&state.motion_quick);
            paint_progress_bar(p, *quick_track, qv, status::Tone::Accent, cs);

            smooth_label.0.paint_at(p, smooth_label.1, Ink::Primary.resolve(cs));
            let sv = p.sample(&state.motion_smooth);
            paint_progress_bar(p, *smooth_track, sv, status::Tone::Info, cs);

            gentle_label.0.paint_at(p, gentle_label.1, Ink::Primary.resolve(cs));
            let gv = p.sample(&state.motion_gentle);
            paint_progress_bar(p, *gentle_track, gv, status::Tone::Success, cs);

            fade_caption.0.paint_at(p, fade_caption.1, Ink::Tertiary.resolve(cs));
            anchored_caption.0.paint_at(p, anchored_caption.1, Ink::Tertiary.resolve(cs));

            let card_r = Radii::inner(Radii::SURFACE, Space::S8.pts());

            // Left stage: pure in-place Fade (`PresenceStyle::FADE`) wrapping real Badge + Button
            p.rect_filled(*fade_stage, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(*fade_stage, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            p.with_clip(*fade_stage, |p| {
                p.with_presence(&state.motion_fade, |p| {
                    paint_card(p, *fade_card, card_r, cs.neutral.canvas, true, cs);
                    badge::paint(&fade_badge.0, &fade_badge.1, cs, p);
                    button::paint(&state.motion_fade_child, &fade_child_btn.0, &fade_child_btn.1, cs, p);
                });
            });

            // Right stage: Anchored edge reveal (`PresenceStyle::TOAST`) wrapping real Badge + Button
            p.rect_filled(*anchored_stage, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(*anchored_stage, Radii::SURFACE, hairline(cs), StrokeKind::Inside);
            p.with_clip(*anchored_stage, |p| {
                p.with_presence(&state.motion_anchored, |p| {
                    paint_card(p, *anchored_card, card_r, cs.neutral.canvas, true, cs);
                    badge::paint(&anchored_badge.0, &anchored_badge.1, cs, p);
                    button::paint(
                        &state.motion_anchored_child,
                        &anchored_child_btn.0,
                        &anchored_child_btn.1,
                        cs,
                        p,
                    );
                });
            });
        }
        SpecimenLayout::LayoutDemo { budget, row_rects, col_rects } => {
            p.rect_filled(*budget, Radii::SURFACE, cs.neutral.subtle);
            let inner_r = Radii::inner(Radii::SURFACE, Space::S8.pts());
            for (r, lbl) in row_rects.iter().chain(col_rects.iter()) {
                p.rect_filled(*r, inner_r, cs.accent().tint_fill);
                p.rect_stroke(*r, inner_r, Stroke::new(1.0, cs.accent().border), StrokeKind::Inside);
                lbl.paint_centered(p, *r, cs.accent().ink);
            }
        }
        SpecimenLayout::InteractDemo { pad_rect, pad_label, stats_line } => {
            let hov_e = p.sample(state.interact_pad.hover_channel());
            let prs_e = p.sample(state.interact_pad.press_channel());
            let fill = lerp_color(
                lerp_color(cs.neutral.fill, cs.accent().tint_fill, hov_e),
                cs.accent().tint_active,
                prs_e,
            );
            let bdr = lerp_color(cs.neutral.border, cs.accent().border_strong, hov_e);
            let pad_r = Radii::control(pad_rect.height());
            p.rect_filled(*pad_rect, pad_r, fill);
            p.rect_stroke(*pad_rect, pad_r, Stroke::new(1.5, bdr), StrokeKind::Inside);
            pad_label.paint_centered(p, *pad_rect, Ink::Primary.resolve(cs));
            stats_line.0.paint_at(p, stats_line.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::FocusActionsDemo(fad) => {
            let FocusActionsDemoLayout {
                path_rect,
                path_label,
                stage_rect,
                tree_card,
                tree_title,
                tree_btns,
                editor_card,
                editor_title,
                editor_btns,
                modal_trigger,
                modal_overlay,
                palette_heading,
                palette_rows,
                last_line,
            } = fad.as_ref();
            let demo = &state.focus_demo;

            // 1. Active Focus Path bar
            let path_r = Radii::control(path_rect.height());
            p.rect_filled(*path_rect, path_r, cs.accent().tint_bg);
            p.rect_stroke(*path_rect, path_r, Stroke::new(1.0, cs.accent().border), StrokeKind::Inside);
            path_label.paint_at(
                p,
                pos2(
                    path_rect.left() + Space::S8.pts(),
                    path_label.metrics.box_top_for_optical_center(path_rect.center().y),
                ),
                cs.accent().ink,
            );

            // 2. Two-pane stage
            p.rect_filled(*stage_rect, Radii::SURFACE, cs.neutral.subtle);
            p.rect_stroke(
                *stage_rect,
                Radii::SURFACE,
                Stroke::new(1.0, cs.neutral.border_subtle),
                StrokeKind::Inside,
            );

            let tree_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::FileTree);
            let ed_active = !demo.modal_open && demo.pane_focus.is_focused(DemoPane::Editor);
            let pane_r = Radii::inner(Radii::SURFACE, Space::S4.pts());

            for (card, active, title, btns, states, is_tree) in [
                (*tree_card, tree_active, tree_title, tree_btns, &demo.tree_btns, true),
                (*editor_card, ed_active, editor_title, editor_btns, &demo.editor_btns, false),
            ] {
                paint_card(p, card, pane_r, SurfaceGround::Elevated.fill(cs), false, cs);
                let bdr = if active { cs.accent().border_strong } else { cs.neutral.border_subtle };
                p.rect_stroke(card, pane_r, Stroke::new(1.0, bdr), StrokeKind::Inside);
                let title_col = if active { cs.accent().ink } else { Ink::Tertiary.resolve(cs) };
                title.0.paint_at(p, title.1, title_col);
                for i in 0..2 {
                    if is_tree && !active && demo.tree_focus.is_focused(DemoTreeItem::ALL[i]) {
                        let r = btns[i].1.rect;
                        p.rect_filled(r, Radii::control(r.height()), cs.neutral.fill);
                    }
                    button::paint(&states[i], &btns[i].0, &btns[i].1, cs, p);
                }
            }

            button::paint(&demo.modal_trigger, &modal_trigger.0, &modal_trigger.1, cs, p);

            // Optional modal overlay drawn strictly in front of panes
            if let Some(mlay) = modal_overlay {
                p.rect_filled(*stage_rect, Radii::SURFACE, cs.neutral.canvas.gamma_multiply(0.62));
                paint_card(p, mlay.card, Radii::SURFACE, SurfaceGround::Elevated.fill(cs), false, cs);
                p.rect_stroke(
                    mlay.card,
                    Radii::SURFACE,
                    Stroke::new(1.0, cs.accent().border_strong),
                    StrokeKind::Inside,
                );
                mlay.title.0.paint_at(p, mlay.title.1, Ink::Primary.resolve(cs));
                mlay.subtitle.0.paint_at(p, mlay.subtitle.1, Ink::Secondary.resolve(cs));
                for i in 0..2 {
                    button::paint(&demo.modal_btns[i], &mlay.btns[i].0, &mlay.btns[i].1, cs, p);
                }
            }

            // 3. Live Contextual Action Surface (innermost-first)
            palette_heading.0.paint_at(p, palette_heading.1, Ink::Tertiary.resolve(cs));
            for (idx, row) in palette_rows.iter().enumerate() {
                let (hov_e, prs_e) = demo
                    .palette_rows
                    .get(idx)
                    .map_or((0.0, 0.0), |inter| {
                        (p.sample(inter.hover_channel()), p.sample(inter.press_channel()))
                    });
                let row_r = Radii::control(row.rect.height());
                let fill = if prs_e > 0.01 {
                    lerp_color(cs.neutral.fill, cs.neutral.fill_active, prs_e)
                } else if hov_e > 0.01 {
                    lerp_color(cs.neutral.subtle, cs.neutral.fill, hov_e)
                } else {
                    cs.neutral.subtle
                };
                p.rect_filled(row.rect, row_r, fill);
                let scope_col = if row.is_innermost { cs.accent().ink } else { Ink::Tertiary.resolve(cs) };
                row.scope.0.paint_at(p, row.scope.1, scope_col);
                row.title.0.paint_at(p, row.title.1, Ink::Primary.resolve(cs));
                if let Some((sh, pos)) = &row.shortcut {
                    sh.paint_at(p, *pos, Ink::Tertiary.resolve(cs));
                }
            }

            last_line.0.paint_at(p, last_line.1, Ink::Secondary.resolve(cs));
        }
        SpecimenLayout::Status {
            badges,
            progress_rects,
            spinner_center,
            spinner_label,
            status_dots,
            status_dots_label,
        } => {
            for (bp, bl) in badges {
                badge::paint(bp, bl, cs, p);
            }
            for (lbl, pos, rect, frac, tone) in progress_rects {
                lbl.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                paint_progress_bar(p, *rect, *frac, *tone, cs);
            }
            paint_spinner(
                p,
                *spinner_center,
                6.0,
                p.time,
                Ink::Accent.resolve(cs),
                Some(cs.neutral.border_subtle),
            );
            spinner_label.0.paint_at(p, spinner_label.1, Ink::Tertiary.resolve(cs));
            for &(c, tone) in status_dots {
                paint_status_dot(p, c, 3.25, tone, cs);
            }
            status_dots_label.0.paint_at(p, status_dots_label.1, Ink::Tertiary.resolve(cs));
        }
        SpecimenLayout::Planned { title, rows } => {
            title.0.paint_at(p, title.1, Ink::Primary.resolve(cs));
            for (name, bp, bl, pos) in rows {
                name.paint_at(p, *pos, Ink::Secondary.resolve(cs));
                badge::paint(bp, bl, cs, p);
            }
        }
    }
}
