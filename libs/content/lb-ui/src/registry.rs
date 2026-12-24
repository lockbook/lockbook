//! Programmatic component graph — the single source of truth behind the
//! spatial dependency map and Pokédex-style Component Index.
//!
//! Each component declares its direct ingredients (`requires`), review status,
//! non-obvious rationale (*why* it is the way it is), and real-world reference
//! apps whose choices match ours.

use std::collections::{BTreeSet, VecDeque};

use serde::Serialize;

/// Every node in the Lockbook desktop component graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum ComponentId {
    // Tier 0 — Foundations
    Color,
    Space,
    Typography,
    Icon,
    Surface,
    Motion,

    // Tier 1 — Core Primitives
    Layout,
    Interact,
    FocusActions,
    Button,
    Checkbox,
    Status,

    // Tier 2 — Inputs & Rows
    TextInput,
    Controls,
    Callout,
    FileRow,

    // Tier 3 — Containers & Overlays
    Disclosure,
    ScrollView,
    StickyViewport,
    Overlay,
    Picker,
    Dnd,

    // Tier 4 — Compositions
    Composer,
    ToolActivity,
    ToolPermissions,
    FileTree,
    Sidebar,
    CommandPalette,
    Settings,

    // Tier 5 — Product Surfaces
    FolderHome,
    TabsBar,
    Threads,
    Comments,
    FileHistory,
    Presence,
}

impl ComponentId {
    pub const ALL: &'static [Self] = &[
        Self::Color,
        Self::Space,
        Self::Typography,
        Self::Icon,
        Self::Surface,
        Self::Motion,
        Self::Layout,
        Self::Interact,
        Self::FocusActions,
        Self::Button,
        Self::Checkbox,
        Self::Status,
        Self::TextInput,
        Self::Controls,
        Self::Callout,
        Self::FileRow,
        Self::Disclosure,
        Self::ScrollView,
        Self::StickyViewport,
        Self::Overlay,
        Self::Picker,
        Self::Dnd,
        Self::Composer,
        Self::ToolActivity,
        Self::ToolPermissions,
        Self::FileTree,
        Self::Sidebar,
        Self::CommandPalette,
        Self::Settings,
        Self::FolderHome,
        Self::TabsBar,
        Self::Threads,
        Self::Comments,
        Self::FileHistory,
        Self::Presence,
    ];

    pub fn spec(self) -> &'static ComponentSpec {
        CATALOG
            .iter()
            .find(|s| s.id == self)
            .expect("every ComponentId is registered in CATALOG")
    }
}

/// Architectural tier (used for validation and Pokédex metadata).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum Tier {
    Foundation = 0,
    Primitive = 1,
    Control = 2,
    Container = 3,
    Composition = 4,
    Product = 5,
}

impl Tier {
    pub const fn short(self) -> &'static str {
        match self {
            Self::Foundation => "T0 · Foundations",
            Self::Primitive => "T1 · Primitives",
            Self::Control => "T2 · Controls",
            Self::Container => "T3 · Containers",
            Self::Composition => "T4 · Compositions",
            Self::Product => "Product",
        }
    }
}

/// Review & build progress along the component roadmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum ComponentStatus {
    /// Inspected, refined, and signed off.
    Reviewed,
    /// Built on the 3-phase pattern as a draft; awaiting review.
    Unreviewed,
    /// Mapped on the graph; not built yet.
    Planned,
}

impl ComponentStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Reviewed => "Reviewed",
            Self::Unreviewed => "Unreviewed",
            Self::Planned => "Planned",
        }
    }

    pub const fn is_built(self) -> bool {
        matches!(self, Self::Reviewed | Self::Unreviewed)
    }
}

/// Structured design record sized on the Fibonacci ladder (`1, 2, 3, 5, 8`).
///
/// Mirrors Lockbook's PR authoring discipline: plain universal concepts from
/// zero context, explicit actors, and sections that drop out below 100 words.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct DesignRecord {
    pub points: u8,
    pub goals: Option<&'static str>,
    pub alternatives: Option<&'static str>,
    pub approach: Option<&'static str>,
    pub implementation: &'static str,
    pub code: &'static str,
}

impl DesignRecord {
    pub const fn draft(code: &'static str) -> Self {
        Self {
            points: 1,
            goals: None,
            alternatives: None,
            approach: None,
            implementation: PENDING_REVIEW,
            code,
        }
    }

    pub const fn planned(code: &'static str) -> Self {
        Self {
            points: 1,
            goals: None,
            alternatives: None,
            approach: None,
            implementation: PLANNED_NOTE,
            code,
        }
    }
}

/// Static specification of one component node.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ComponentSpec {
    pub id: ComponentId,
    pub tier: Tier,
    pub status: ComponentStatus,
    pub name: &'static str,
    pub tagline: &'static str,
    pub module_path: &'static str,
    pub requires: &'static [ComponentId],
    /// Structured PR-style design record explaining goals, tradeoffs, approach, and code.
    pub design: DesignRecord,
    /// Real-world apps whose visual/interaction choices match ours here.
    pub references: &'static [&'static str],
}

const PENDING_REVIEW: &str = "Initial draft — design record pending review together.";
const PLANNED_NOTE: &str = "Not built yet.";

/// All registered component specifications in catalog order.
pub const CATALOG: &[ComponentSpec] = &[
    // ── Tier 0 · Foundations ─────────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::Color,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Color",
        tagline: "Peak-aligned 12-step OKLCH palettes + APCA-verified semantic role layer.",
        module_path: "lb_ui::tokens::color",
        requires: &[],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Lockbook supports multiple themes, light and dark modes, custom accents, and per-folder colors. Every surface, border, button, icon, and label must stay readable across all of them—and no component or icon should ever have to invent ad-hoc color mixes.\n\nTwo optical traps get in the way. First, pure sRGB hues peak in saturation at very different lightnesses (yellow peaks near 0.83, while red peaks near 0.63): forcing every hue onto identical brightness numbers turns red into pastel salmon or yellow into olive. Second, letting text-contrast rules bend the underlying palette can invert icon lighting or flatten two-tone folders on non-OLED screens.",
            ),
            alternatives: Some(
                "Hand-picking every shade gives full control, but each new theme means maintaining dozens of colors across both modes.\n\nSolving standalone roles without a shared ladder works for flat text and buttons, but forces icons and multi-tone graphics into runtime color mixing and causes lighting inversions when button contrast pushes solid fills darker than borders.\n\nSplitting the system into a tidy monotonic 12-step palette computed once up front, with semantic role assignments layered on top, gives every component clean pre-baked tones and keeps contrast rules isolated.",
            ),
            approach: Some(
                "Each theme supplies only a tiny seed: canvas and ink poles for light and dark mode, six canonical hue colors, and an accent. From that seed plus a Contrast setting (Standard for calm non-OLED comfort, High for pitch-black OLED and crisp edges), ColorSystem builds two layers.\n\nLayer 1 computes a strictly monotonic 12-step OKLCH ramp (1 = background pole to 12 = foreground pole) for neutral and each hue. Every chromatic ramp centers its vibrant core on that hue's natural sRGB chroma band—purely from gamut math, with zero hardcoded hue names. Layer 2 assigns named roles directly to steps of that ladder: APCA selects readable text, ink, and solid/on_solid button pairs (raising contrast floors under High without cranking neon saturation), while icon lighting roles pick strictly ordered steps so lit faces stay brighter than shaded sides in every hue.",
            ),
            implementation: "Peak lightness is scanned directly against the sRGB gamut boundary for any hue angle, then interpolated monotonically to both poles. Role assignment picks exact indices from Scale12 and verifies APCA contrast across all 6 theme presets and monochrome Ink.",
            code: "let pal = cs.accent();\nlet step9 = pal.scale.step(9);      // Layer 1: monotonic 12-step palette\nlet fill = pal.solid;               // Layer 2: APCA-verified role\nlet (top, side) = (pal.icon_front, pal.icon_back);",
        },
        references: &["Radix Colors", "Tailwind", "Linear", "Apple HIG"],
    },
    ComponentSpec {
        id: ComponentId::Space,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Space & Radii",
        tagline: "Standard 4pt spacing ramp and Soft concentric corner radii.",
        module_path: "lb_ui::tokens::space",
        requires: &[],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Gaps, padding, and rounded corners need to look sharp on both normal and scaled displays and line up with our icons and text. Lockbook's older 5pt scale landed on half-pixels at 1.5x scaling and didn't match 16/20/24pt icons. Corners also need to feel softer than sharp developer tools without looking bubbly, and nested boxes shouldn't clash at the corners.",
            ),
            alternatives: None,
            approach: Some(
                "Use a standard 4pt spacing scale (plus a 2pt nudge for tight pairs) that lines up cleanly with 16/20/24pt icons and 20/24pt text lines. Corner radii grow gently with control height—6pt for compact controls, 8pt for default, 10pt for large, and 12pt for cards and sheets. When a box sits inside another rounded box, its radius shrinks by the padding between them (down to 4pt) so the curves stay parallel.",
            ),
            implementation: "Spacing and corner sizes live as plain numbers and helpers with no UI framework dependencies, so layout math stays simple and repeatable.",
            code: "let pad = Insets::vh(Space::S8.pts(), Space::S16.pts());\nlet radius = Radii::control(34.0); // 8pt\nlet inner = Radii::inner(Radii::SURFACE, Space::S8.pts()); // 4pt",
        },
        references: &["macOS Sequoia", "Raycast", "Linear", "Things 3"],
    },
    ComponentSpec {
        id: ComponentId::Typography,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Typography",
        tagline: "Five UI text roles in platform UI sans + monospace, 12pt floor.",
        module_path: "lb_ui::tokens::typography",
        requires: &[ComponentId::Color, ComponentId::Space],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "UI text needs clear hierarchy without dozens of nearly identical styles, and a user's note font should never spill into buttons or sidebars. Earlier 11–12.5pt labels felt tiny next to modern desktop apps. Centering text by its full line box also looked slightly off inside buttons because the empty space above and below letters isn't even.",
            ),
            alternatives: None,
            approach: Some(
                "Stick to five UI styles in the system sans font plus monospace: Title (24/28), Heading (16/20), Body (14/20), Caption (12/16), and Mono (12/16), with nothing smaller than 12pt. Instead of adding more sizes, we create hierarchy with three text colors (primary, secondary, muted) and two weights (regular and bold). Labels are centered using real letter height rather than the outer line box.",
            ),
            implementation: "Each label is laid out once through Lockbook's Glyphon text shaper, saving its real baseline and letter height so painting only applies color without reshaping.",
            code: "let label = shape_role(m, TextRole::Body, None, \"Save\", 240.0, 1);\nlet top = label.metrics.box_top_for_optical_center(center_y);\nlabel.paint_at(p, pos2(x, top), Ink::Primary.resolve(cs));",
        },
        references: &["macOS Sequoia", "Craft", "Linear", "Raycast"],
    },
    ComponentSpec {
        id: ComponentId::Icon,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Icon",
        tagline: "Phosphor Regular + Duotone UI chrome paired with 9 layered SVG vault object icons.",
        module_path: "lb_ui::tokens::icon",
        requires: &[ComponentId::Color, ComponentId::Space],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Icons do two different jobs in Lockbook. Most are small UI controls—buttons, menus, and toolbar toggles—that need to read like part of the same sentence as 14pt text. The other nine are the user's own stuff (root Lockbook mark, folders, notes, drawings, images, PDFs, code, and threads), scanned hundreds of times a day in sidebars and tabs.\n\nBecause users also name files with emojis and customize themes, our file icons need to sit comfortably alongside Twemoji folders, follow the active theme accent instead of a fixed rainbow, and still tell every file type apart at 16pt.",
            ),
            alternatives: Some(
                "Using Phosphor for everything adds zero custom assets, but Phosphor's duotone folder leaves the main pocket hollow so folders blend into notes.\n\nPer-type rainbow colors separate file types quickly, but clash with custom themes and pull focus away from notes.\n\nKeeping Phosphor for UI controls, keeping our authentic isometric Lockbook mark at the root, and authoring the 8 file/folder icons in a cohesive borderless Twemoji-inspired Accent family gives instant 16pt recognition in any theme.",
            ),
            approach: Some(
                "UI controls stay 100% in Phosphor 2.1 on our 4pt grid (12, 16, 20, 24pt). Resting icons use Regular weight in secondary ink so they don't shout louder than labels. Closed-silhouette active toggles (Pin, History, Comments, Sidebar) morph to bundled 2-layer Duotone in accent ink; open strokes (+, ×, chevrons) stay Regular.\n\nVault objects follow one visual rule using only pre-baked palette steps (zero color mixing): containers (Lockbook's isometric brand mark, closed and open Twemoji-scooped folders) use solid accent tones with guaranteed top-brighter-than-side lighting, while all six leaf file types (Note, Drawing, Image, PDF, Code, Thread) sit on mode-native neutral cards—crisp white in Light mode, quiet dark slate with a subtle rim in Dark mode to prevent non-OLED white bloom—with one single vivid accent tone.",
            ),
            implementation: "Phosphor Duotone draws two font layers at the same center: the base codepoint at 24% alpha for the wash, and codepoint + 1 at full alpha for the outline. Vault object SVGs substitute resolved hex colors from the active ColorSystem, rasterize once per physical pixel size and theme hash via resvg, and cache as GPU textures that honor PaintCtx opacity and offset.",
            code: "// UI chrome (Phosphor Regular resting / Duotone active):\npaint_icon_centered(p, center, phosphor::PUSH_PIN, 16.0, IconVariant::Duotone, Ink::Accent.resolve(cs));\n// Vault object (Accent-driven 24x24 SVG, cached GPU texture):\npaint_file_icon(p, center, 18.0, FileIcon::Folder, FileIconTone::Color, None, cs);",
        },
        references: &["Twemoji", "macOS Finder", "Things 3", "Slack", "Phosphor"],
    },
    ComponentSpec {
        id: ComponentId::Surface,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Surface",
        tagline: "Ground hierarchy, Borderless + Contact shadows, hairlines, and keyboard Focus Halo.",
        module_path: "lb_ui::tokens::surface",
        requires: &[ComponentId::Color, ComponentId::Space],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "A writing app has layers—the note canvas, sidebars, floating popovers, and focused controls—that need to separate cleanly without turning the window into a busy grid of boxes. Dark and light modes also behave differently: a soft drop shadow grounds a white card on light chrome, while a dark card on a dark canvas disappears unless its surface tone steps up.\n\nKeyboard focus needs to feel just as unified: moving Tab from a text field to a button or card should show one calm, recognizable ring without shifting any surrounding layout.",
            ),
            alternatives: Some(
                "Drawing a 1pt border around every card works in both modes, but makes sidebars and settings feel boxy and noisy next to long-form prose.\n\nWide ambient shadows float cards gently in light mode, but feel hazy over dense desktop panes and barely register on dark themes.\n\nUsing borderless surfaces with tight Contact shadows—backed by stepped neutral grounds, reserving 1pt hairlines for pane seams, and upgrading cards to explicit outlines in High Contrast—keeps standard chrome quiet while staying razor sharp on OLED blacks.",
            ),
            approach: Some(
                "Define four named grounds: Canvas (primary reading surface), Chrome (recessed sidebar/toolbar well), Elevated (white canvas in Light, stepped-up fill in Dark so floating cards never vanish), and Tinted (soft accent wash). Floating cards and popovers use Borderless + Contact shadow under Standard contrast and automatically gain a crisp 1pt border under High contrast where shadows vanish on pitch-black backgrounds.\n\n1pt neutral hairlines are reserved for structural seams between panes rather than boxing cards. Keyboard-only focus shares one Focus Halo across buttons, cards, and inputs: a crisp accent border (1pt Standard, 1.5pt High) inside a soft 3pt outer glow that paints over neighbors without moving layout.",
            ),
            implementation: "Surface helpers paint directly through PaintCtx—automatically inheriting parent opacity and offset transforms—using resolved ColorSystem roles so Dark and Light shadows, elevated fills, High Contrast outlines, and focus halos stay synchronized across every theme preset.",
            code: "// Borderless elevated card (auto-outlined in High Contrast):\npaint_card(p, rect, Radii::SURFACE, SurfaceGround::Elevated.fill(cs), false, cs);\n// Shared keyboard-only Focus Halo (zero layout shift):\nif focused { paint_focus_halo(p, rect, Radii::SURFACE, cs); }",
        },
        references: &["macOS Sequoia", "Things 3", "Linear", "Craft"],
    },
    ComponentSpec {
        id: ComponentId::Motion,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Motion",
        tagline: "Three zero-bounce spring speeds, two presence styles, and composable paint transforms.",
        module_path: "lb_ui::core::motion",
        requires: &[],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Motion has two jobs: confirming an action and showing where things came from or went. When every widget picks its own timing, the app feels uneven, and simple curves snap awkwardly when you reverse them mid-flight.\n\nMotion also needs to stay out of your way—keyboard shortcuts, folder switches, and lists should cut instantly—while letting any parent fade or reveal any child without modifying the child.",
            ),
            alternatives: Some(
                "Fixed ease-out curves are simple, but reversing mid-flight snaps velocity backward and leaves a mechanical kink.\n\nStaggered list cascades and dropping paper exits look lively in demos, but add lag to everyday keyboard work and feel dated on desktop.\n\nClosed-form zero-bounce springs with two presence styles stay calm, reverse smoothly, and keep idle phases asleep.",
            ),
            approach: Some(
                "Every animated change uses one of three critically damped (zero-bounce) spring speeds: Quick (120ms) for hover-in, press, and fast exits; Smooth (220ms) for hover settle, anchored surfaces, and sliding thumbs; and Gentle (320ms) for larger moves like sidebars and camera glides. Keyboard actions, folder switches, and tree expansion stay instant (0ms), and spinners wait 160ms before appearing.\n\nShowing and hiding uses two styles: Fade (opacity in place for hover chrome, tooltips, modals, and presence avatars) and Anchored (a 4–6pt slide from its trigger or screen edge on enter, then a quick in-place fade on exit). The paint context carries nested opacity and offset so any parent wraps any child transparently.",
            ),
            implementation: "Each channel stores a closed-form spring rule updated only on real input events, preserving velocity on reversals. Paint evaluates rules at the frame clock, applies nested opacity and offset across child shapes and text, and reports valid_until so input and layout stay asleep while visuals animate.",
            code: "// Input (runs only on events):\nstate.toast.set_open(true, input.time); // or snap_open(true) for 0ms keyboard\n// Paint (abstract parent-to-child composition):\np.with_presence(&state.toast, |p| {\n    badge::paint(&badge_props, &layout.badge, cs, p);\n    button::paint(&state.undo, &btn_props, &layout.undo, cs, p);\n});",
        },
        references: &["macOS Sequoia", "Things 3", "Linear", "Raycast"],
    },

    // ── Tier 1 · Primitives ──────────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::Layout,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Layout",
        tagline: "Parent-owned layout trees, component-specific measurement, and partitioning math.",
        module_path: "lb_ui::core::layout",
        requires: &[ComponentId::Space],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Immediate-mode UIs often paint a child before knowing how big its neighbors are, which leads to one-frame flicker, right-alignment jumps, and hit-testing that drifts out of sync with what's on screen. Meanwhile, per-widget cached rects invite stale ghost hits whenever a modal closes or a panel hides.",
            ),
            alternatives: Some(
                "A universal Offer or flexbox protocol pretends every widget negotiates space the same way, when buttons have discrete heights, file rows take a forced width, text blocks derive height from width, scroll views fill a viewport, and popovers anchor-flip.\n\nStoring rects inside widgets forces mutation during layout and causes Rust dual-borrow conflicts when hit-testing while mutating state.\n\nParent-owned typed Layout trees with component-specific measurement keep layout and paint pure &self, guarantee atomic frame consistency, and match each widget's real geometry.",
            ),
            approach: Some(
                "Each component exposes the exact layout face its geometry speaks (Button::measure / layout_in, width-forced rows, viewport-filling containers, anchored overlays) and returns a plain Layout struct owned by its parent. The host retains last_layout between frames and threads sub-layouts back down hierarchically so handle_input gets disjoint &mut self and &Layout loans.\n\nDisjoint siblings live as struct fields partitioned with col_place, row_place, and pad. Overlapping layers (popovers, sticky headers, modals) live in one canonical back-to-front list—walked forward in paint and reversed in handle_input with FrameInput::occlude_* so paint and hit order never drift.",
            ),
            implementation: "core::layout stays intentionally thin: pure Rect arithmetic (Size, Insets, pad, center_in, col_place, row_place). Each component module names its recurring types unqualified (button::Layout, editor::Layout, sidebar::Layout) rather than repeating prefixes. Clipped viewports pair PaintCtx::with_clip with FrameInput::occlude_outside so off-screen rows never catch clicks.",
            code: "let rows = col_place(pad(viewport, Insets::uniform(Space::S12.pts())), Space::S8.pts(), &[Slot::Fixed(34.0), Slot::Grow(1.0)]);\nlet btn: button::Layout = button::layout_in(&props, rows[0], m);\n// Paint back->front: base, then overlays.iter()\n// Input front->back: overlays.iter().rev() with input.occlude_*()",
        },
        references: &["Foundry", "SwiftUI", "Clay"],
    },
    ComponentSpec {
        id: ComponentId::Interact,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Interact",
        tagline: "Leaf pointer hover, press capture, drag-off cancel, and spring feel.",
        module_path: "lb_ui::primitives::interact",
        requires: &[ComponentId::Motion],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Buttons, list rows, tabs, and icon toggles all need the exact same pointer feel: pressing then dragging off must cancel a click, hovering or releasing should ease smoothly without mutating state during paint, and hover physics must stay isolated from the action surface so multiple controls can bind to one action independently.",
            ),
            alternatives: None,
            approach: Some(
                "Keep Interact strictly leaf-scoped with a clean commit boundary: it owns pointer hover, press capture, cursor hints, and two closed-form spring channels (Quick on hover-in/press, Smooth on hover-out), while knowing nothing about ActionIds, shortcuts, or modals. Only two tiny signals cross the seam: interactive (!disabled) and read-only focused flow down, while pressed_down (focus claim) and clicked (semantic commit) flow up.",
            ),
            implementation: "handle_input runs strictly in the input phase against the previous frame's Rect (respecting occluded pointer snapshots from overlays) and returns a plain interact::Output. Hover and canceled drags stay local; only clicked crosses into ActionId dispatch.",
            code: "let out = state.interact.handle_input(rect, interactive, focused, input);\nif out.pressed_down { focus_slot.focus(id); }\nif out.clicked { dispatch(action_id); }",
        },
        references: &["macOS AppKit", "Radix Primitives", "Foundry"],
    },
    ComponentSpec {
        id: ComponentId::FocusActions,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Focus & Actions",
        tagline: "Tree-owned focus slots, bottom-up keymaps, modal trapping, and contextual actions.",
        module_path: "lb_ui::core::focus",
        requires: &[ComponentId::Surface],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Desktop apps nest panes, file trees, editors, popovers, and dialogs. When focus lives in a separate global table, reordering a list or closing a modal easily leaves focus pointing at the wrong control. Meanwhile, duplicating shortcuts across key handlers, toolbar buttons, menus, and a command palette guarantees they drift out of sync.",
            ),
            alternatives: Some(
                "Letting each leaf own a focused flag breaks under nesting: two panes can both claim focus, and leaves cannot tell whether a modal above them should swallow Enter or Escape.\n\nA global focus-ID registry fixes uniqueness, but duplicates tree structure and breaks when dynamic lists reorder or filter.\n\nTree-owned focus slots paired with one contextual action catalog keep focus, keyboard routing, and the command palette driven by the same active path.",
            ),
            approach: Some(
                "Each container owns a FocusSlot keyed by a stable child ID (never a slice index), so sorting or deleting siblings never shifts focus. Walking active slots from root to leaf builds the active FocusPath. Tab jumps between macro regions (escaping to the parent at the ends), while composite lists and trees use roving tabindex—one Tab stop for the whole region, with arrow keys stepping inside—and modals pass wrap=true to trap focus and occlude input behind them without touching underlying slots.\n\nEach active scope registers its contextual actions once into an ActionCatalog. Key presses resolve bottom-up (skipping bare typing keys when a text field has focus and stopping at modal barriers), while the Command Palette lists the exact same catalog innermost-first.",
            ),
            implementation: "FocusSlot<Id> handles stable ID reconciliation, roving-tabindex arrow stepping, pane escape, and modal wrap. ActionCatalog collects ScopeBuilder layers outermost-to-innermost, resolves KeyChords bottom-up via resolve_input_gated, and emits deduplicated innermost-first palette_items.",
            code: "let mut cat = ActionCatalog::new();\ncat.scope(S_APP, \"Workspace\").action(A_PALETTE, \"Command Palette\", Some(KeyChord::cmd(Key::K)));\ncat.scope(S_TREE, \"File Tree\").subject(\"roadmap.md\")\n    .action(A_DUP, \"Duplicate File\", Some(KeyChord::cmd(Key::D)));\nif let Some(act) = cat.resolve_input(input) { dispatch(act); }",
        },
        references: &["Foundry", "macOS AppKit", "Zed GPUI", "VS Code"],
    },
    ComponentSpec {
        id: ComponentId::Button,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Button",
        tagline: "Six earned variants, two desktop sizes, circular pills, and compound Split buttons.",
        module_path: "lb_ui::primitives::button",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::FocusActions,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Buttons carry almost every commitment in a desktop app—from quiet sidebar icons to destructive confirmations and split create menus. When a library exposes an unconstrained Emphasis × Tone × Size grid, unused cells creep in and dilute hierarchy; when loading or copy-confirmation swaps labels, neighboring controls jump.",
            ),
            alternatives: Some(
                "A full 9-cell Emphasis × Tone matrix plus a 38pt web-hero Large size went unused across Lockbook Desktop—zero sites needed Secondary Accent, Secondary Danger, Ghost Accent, or Large.\n\nHand-drawing the Folder Home split button and circular composer send button outside the primitive duplicated hit-testing and palette rules.\n\nSix explicit variants, two desktop heights, a pill flag, and a first-class Split button cover 100% of real usage with zero dead combinations.",
            ),
            approach: Some(
                "Collapse to six earned variants—Primary (restrained ink), PrimaryAccent (rare brand highlight / circular Send), PrimaryDanger (final modal confirmation), Secondary (neutral plate), Ghost (quiet chrome & sidebar icon toggles with Duotone icon_morph), and GhostDanger (quiet destructive triggers)—across two desktop heights: Compact (30pt, ~85% of chrome) and Default (34pt, dialogs & forms).\n\nbutton::split composes two independent Interact hit zones on one shared plate with an inset hairline divider (Folder Home's New note | ▾). Checkmarks and spinners stay width-locked, and Props::from_action binds title, shortcut chord, and enabled state directly from ActionCatalog.",
            ),
            implementation: "button::{Props, State, Layout, Output} and button::split::{Props, State, Layout, Output} follow the strict 3-phase split with 100% pre-baked ColorSystem roles: Secondary and Split buttons render as borderless tonal plates (neutral.fill) in Standard contrast and add crisp 1pt borders in High Contrast.",
            code: "let props = button::Props::from_action(Variant::Primary, &spec);\nlet out = button::handle_input_focused(&mut btn, &props, last.as_ref(), focused, act, input);\nlet split_lay = button::split::layout(&split_props, origin, m);\nbutton::split::paint(&split_state, &split_props, &split_lay, cs, p);",
        },
        references: &["macOS Sequoia", "Linear", "Notion", "Things 3", "Raycast"],
    },
    ComponentSpec {
        id: ComponentId::Checkbox,
        tier: Tier::Primitive,
        status: ComponentStatus::Unreviewed,
        name: "Checkbox",
        tagline: "Tri-state editor-matched checkbox with spring pop, checkmark draw-in, and focus halo.",
        module_path: "lb_ui::primitives::checkbox",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Surface,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::FocusActions,
        ],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Checkboxes appear across Lockbook's task lists, artifact import drawers, and settings forms. They should share the exact tactile feel of the markdown editor's task checkbox—press shrink, spring overshoot pop, centered fill bloom, progressive checkmark draw-in, and faint hover ghost preview—while supporting tri-state indeterminate parents, keyboard activation, and crisp High Contrast boundaries.",
            ),
            alternatives: None,
            approach: Some(
                "Model the checkbox as a strict 3-phase primitive (checkbox::{Props, State, Layout, Output}) with a 16pt box (4pt radius) inside a 24pt hit row. CheckboxAnim stores a closed-form transition timestamp updated only during input and sampled purely during paint via valid_until, so idle checkboxes consume zero frames. Every border, fill, checkmark ink, ghost preview, and disabled token resolves strictly from ColorSystem roles.",
            ),
            implementation: "Unchecked boxes draw a crisp 1pt neutral.border_strong outline that shifts toward accent on hover with a faint ghost checkmark. Checking runs the 220ms pop and 140ms fill/draw curves; unchecking collapses the fill over 140ms while preserving the outgoing check or indeterminate dash.",
            code: "let props = checkbox::Props::new(state).label(\"Sync offline\");\nlet out = checkbox::handle_input_focused(&mut cb, &props, lay.as_ref(), focused, act, input);\nif out.toggled { state = out.next_state; }\ncheckbox::paint(&cb, &props, &lay, cs, p);",
        },
        references: &["Lockbook Editor", "Things 3", "Linear", "macOS Sequoia"],
    },
    ComponentSpec {
        id: ComponentId::Status,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Status & Badges",
        tagline: "Quiet-at-rest status dots, tinted pills, progress bars, and delayed spinners.",
        module_path: "lb_ui::primitives::status",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Motion,
            ComponentId::Layout,
        ],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Sync health, quota usage, badges, and loading indicators need to stay legible at a glance without turning the chrome into a dashboard of flashing lights. Short local operations also shouldn't flash a spinner for two frames before finishing.",
            ),
            alternatives: None,
            approach: Some(
                "Use quiet tinted pill badges (tint_fill + ink, upgrading to a crisp 1pt border in High Contrast) with optional 6pt status dots or 12pt icons across six semantic tones. Progress bars use rounded pill tracks with solid fills, and paint_spinner_delayed honors Motion's 160ms grace period—sleeping via invalid_after until work actually takes noticeable time.",
            ),
            implementation: "Pure 2-phase (measure -> paint) display atoms with zero interaction state: badge::{Props, Layout, measure, layout, paint}, paint_status_dot, paint_progress_bar, paint_spinner, and paint_spinner_delayed.",
            code: "let props = badge::Props::new(\"Synced\", status::Tone::Success).with_dot();\nlet lay = badge::layout(&props, origin, m);\nbadge::paint(&props, &lay, cs, p);",
        },
        references: &["Linear", "macOS Sequoia", "GitHub"],
    },

    // ── Tier 2 · Controls & Rows ─────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::TextInput,
        tier: Tier::Control,
        status: ComponentStatus::Unreviewed,
        name: "Text Input",
        tagline: "Single-line Glyphon text field and borderless pill SearchInput with SoftGlow focus.",
        module_path: "lb_ui::controls::text_input",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::Button,
        ],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Single-line fields appear everywhere—renaming files, inviting collaborators, filtering command palettes, and searching vaults. Text inside them must render with the same crisp Glyphon typography as surrounding chrome, place the caret accurately on click, scroll horizontally when queries grow long, and never trigger bare single-key shortcuts while typing.",
            ),
            alternatives: None,
            approach: Some(
                "Share one 3-phase primitive across standard form fields (tonal surface shifting to canvas on focus with SoftGlow focus halo and optional inline error caption) and borderless capsule search bars (leading magnifying glass, trailing hint badge, and one-click clear button). Layout builds a character-boundary hit table once per frame so pointer clicks, word jumps, selections, and caret blink wakeups stay pure and zero-CPU when unfocused.",
            ),
            implementation: "handle_input owns pointer focus, hit-index caret placement, clear button priority, selection, word/line jumps, and signals consumed_keyboard so parents gate bare shortcuts cleanly. paint draws strictly from pre-shaped runs and schedules caret blinks via invalid_after.",
            code: "let props = text_input::Props::search(\"Search vault…\").trailing_hint(\"⌘K\");\nlet out = text_input::handle_input(&mut state, &props, lay.as_ref(), input);\nlet lay = text_input::layout(&state, &props, origin, width, m);\ntext_input::paint(&state, &props, &lay, cs, p);",
        },
        references: &["macOS Sequoia", "Linear", "Raycast", "Notion"],
    },
    ComponentSpec {
        id: ComponentId::Controls,
        tier: Tier::Control,
        status: ComponentStatus::Unreviewed,
        name: "Value Controls",
        tagline: "Switch, RaisedThumb segmented control, discrete step slider, semantic chips, and rebindable keycaps.",
        module_path: "lb_ui::controls::value",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::Button,
            ComponentId::Checkbox,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Settings panes, toolbars, filter bars, and agent model menus all edit compact discrete values—on/off switches, view-mode tabs, reasoning-effort steps, removable tag pills, and keyboard shortcut bindings. Each control needs immediate spring feedback, full keyboard stepping, and clear boundaries in both Standard and High Contrast.",
            ),
            alternatives: Some(
                "Wrapping generic framework sliders and toggle widgets splits styling across ad-hoc color overrides and breaks our strict input/layout/paint split.\n\nAuthoring five focused submodules—switch, segmented, slider, chip, and keycap—keeps every value editor on shared Interact springs, Focus Halo, and pre-baked ColorSystem roles.",
            ),
            approach: Some(
                "Switch pairs a 36×20pt pill track with a spring-animated thumb that subtly stretches on press. Segmented places a raised elevated thumb sliding across equal or natural-width tabs. Slider snaps across discrete labeled steps with a live value readout and an optional inline toggle action (like Reasoning Effort + Ultrafast). Chips separate body selection from dismiss clicks, and Keycap supports both static display and a pulsing capture state for rebinding.",
            ),
            implementation: "Every submodule exposes unqualified Props, State, Layout, and Output plus handle_input_focused, measure/layout/layout_in, and paint. Closed-form AnimChannel springs animate thumbs without busy-looping when settled.",
            code: "let props = slider::Props::new(\"Reasoning effort\", &[\"Low\", \"Medium\", \"High\", \"Max\"])\n    .selected(effort)\n    .action(phosphor::LIGHTNING, \"Ultrafast\", ultrafast);\nlet out = slider::handle_input(&mut sl, &props, lay.as_ref(), input);\nslider::paint(&sl, &props, &lay, cs, p);",
        },
        references: &["macOS Sequoia", "Linear", "Raycast", "Lockbook Threads"],
    },
    ComponentSpec {
        id: ComponentId::Callout,
        tier: Tier::Control,
        status: ComponentStatus::Unreviewed,
        name: "Callout & Feedback",
        tagline: "Accent-rail callouts, empty states, Presence-animated toasts, and tonal property sheets.",
        module_path: "lb_ui::controls::callout",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Button,
            ComponentId::Status,
        ],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Status notices, blank views, transient confirmations, and file-metadata tables need to communicate clearly without looking like heavy alert boxes or interrupting reading flow. Narrow containers also need callout actions to wrap cleanly instead of crushing prose.",
            ),
            alternatives: None,
            approach: Some(
                "Inline callouts use a tinted surface anchored by a 3pt solid tone rail and automatically stack their action button below body copy when width drops below 200pt. EmptyState centers an icon plate, heading, description, and primary action inside any viewport. Toast wraps an elevated pill with Presence entrance/exit, Undo action, and optional progress bar. PropertySheet renders a quiet tonal key/value card with click-to-copy checkmark feedback.",
            ),
            implementation: "Four composable submodules (callout, empty_state, toast, property_sheet) reuse Tier 1 Button, Status Tone, and Presence while maintaining zero-CPU idle invalidation.",
            code: "let props = callout::Props::new(Tone::Warning, \"Offline changes pending\")\n    .body(\"3 notes will sync automatically.\").with_default_icon().action_label(\"Retry\");\nlet lay = callout::layout(&props, origin, width, m);\ncallout::paint(&state, &props, &lay, cs, p);",
        },
        references: &["Notion", "Linear", "Apple HIG", "GitHub"],
    },
    ComponentSpec {
        id: ComponentId::FileRow,
        tier: Tier::Control,
        status: ComponentStatus::Planned,
        name: "File Row",
        tagline: "Core Lockbook file/folder row, FileChip, and FileCard with multi-select chrome.",
        module_path: "lb_ui::controls::file_row",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::Status,
        ],
        design: DesignRecord::planned("// Planned — Tier 2"),
        references: &[],
    },

    // ── Tier 3 · Containers & Overlays ───────────────────────────────────
    ComponentSpec {
        id: ComponentId::Disclosure,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Disclosure",
        tagline: "Collapsible section header with leading status atom, guide rail, and metadata slot.",
        module_path: "lb_ui::containers::disclosure",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::Status,
        ],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Thread work traces, collapsed tool batches, script inspectors, and advanced settings all need a quiet collapsible header that reveals indented details without hand-rolling chevrons, hover fills, and guide lines in every view.",
            ),
            alternatives: None,
            approach: Some(
                "Pair a compact single-row header (chevron, optional leading dot/spinner/icon, title, muted inline summary, and right-aligned mono caption or pill badge) with an indented body slot and optional hairline guide rail. Hover fills and keyboard focus halos follow standard SurfaceGround and Contrast rules.",
            ),
            implementation: "handle_input / handle_input_focused step pointer and Space/Enter activation; layout computes header geometry and optional body_rect; paint_with_body draws header, guide rail, and caller body content.",
            code: "let props = disclosure::Props::new(\"4 tool calls\", open)\n    .summary(\"Read 2, Searched 1, Listed 1\")\n    .meta_badge(\"82 ms · 4×\", Tone::Neutral)\n    .guide_line(true);\nlet lay = disclosure::layout(&props, origin, width, body_h, m);\ndisclosure::paint_with_body(&state, &props, &lay, cs, p, |rect, p| paint_rows(rect, p));",
        },
        references: &["Linear", "Zed", "Xcode", "Claude Desktop"],
    },
    ComponentSpec {
        id: ComponentId::ScrollView,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Scroll View",
        tagline: "1:1 wheel/trackpad scroller with open-edge fade masks, OnHover bar, and scroll_into_view.",
        module_path: "lb_ui::containers::scroll",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
        ],
        design: DesignRecord {
            points: 2,
            goals: Some(
                "Lists, menus, sidebars, and inspector panels must scroll 1:1 with macOS trackpads without stealing space for permanent scroll gutters, while still signaling when more content sits above or below and never letting scrolled-off rows receive phantom clicks.",
            ),
            alternatives: None,
            approach: Some(
                "Clip children to the viewport rect while masking pointer input outside it via child_input. Open edges blend smoothly into the enclosing SurfaceGround with soft 16pt vertical fade masks whenever content extends past the top or bottom. A 6pt floating pill scrollbar fades in on hover or scroll via a closed-form spring, supports direct thumb dragging and track jump-scroll, and exposes scroll_into_view for keyboard roving lists.",
            ),
            implementation: "handle_input updates offset, thumb drag, and scrollbar spring opacity; layout computes clipped viewport and thumb geometry; paint_clipped draws scrolled children and paint_chrome overlays edge fades and scrollbar chrome.",
            code: "let props = scroll::Props::new(viewport.height(), content_h);\nlet out = scroll::handle_input(&mut sc, &props, lay.as_ref(), input);\nscroll::paint_clipped(&lay, p, |p| paint_rows(p));\nscroll::paint_chrome(&sc, &props, &lay, SurfaceGround::Canvas, cs, p);",
        },
        references: &["macOS Sequoia", "Linear", "Things 3", "Zed"],
    },
    ComponentSpec {
        id: ComponentId::StickyViewport,
        tier: Tier::Container,
        status: ComponentStatus::Planned,
        name: "Sticky Viewport",
        tagline: "Virtualized sticky ancestor headers (Max 3) with boundary-push physics.",
        module_path: "lb_ui::containers::sticky",
        requires: &[
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::ScrollView,
            ComponentId::FileRow,
        ],
        design: DesignRecord::planned("// Planned — Tier 3"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::Overlay,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Overlays & Menus",
        tagline: "Smart-flip popovers, canonical OptionList, split-footer modal dialogs, and delayed tooltips.",
        module_path: "lb_ui::containers::overlay",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Surface,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::FocusActions,
            ComponentId::Button,
            ComponentId::ScrollView,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Floating menus, tooltips, and confirmation dialogs are where desktop UIs most easily feel fragile: panels clip off window edges, stationary mice steal keyboard highlights, stray separators appear at menu edges, and closing a modal forgets where focus belongs.",
            ),
            alternatives: Some(
                "Building separate list renderers for context menus, slash pickers, and command palettes duplicates keyboard roving, scroll-into-view, and match highlighting.\n\nUnifying floating surfaces around four composable building blocks—popover, option_list, dialog, and tooltip—gives every overlay identical flip math, dismissal occlusion, and row ergonomics.",
            ),
            approach: Some(
                "Popover computes Floating-UI-style smart placement (prefer, flip when room runs short, clamp inside viewport margins), emits one-shot restore_focus on close, and provides SafeTriangle submenu corridors plus PageSlide cross-slides. OptionList normalizes separators automatically, auto-collapses the icon gutter when unused, highlights matched substrings, and enforces strict pointer-vs-keyboard arbitration. Dialog adds a modal scrim and split Cancel/Confirm footer; Tooltip waits 450ms via invalid_after with zero idle CPU.",
            ),
            implementation: "All floating plates render borderless elevated surfaces with layered contact + ambient shadows under Standard contrast, upgrading to 1pt border_strong under High Contrast. Callers run overlays front-to-back in handle_input and back-to-front in paint.",
            code: "let pop = popover::Props::new(popover::Anchor::below(anchor), size, viewport);\nlet out = popover::handle_input(&mut st, &pop, lay.as_ref(), input);\npopover::paint(&st, &pop, &lay, cs, p, |p| option_list::paint(&lst, &lp, &ll, cs, p));",
        },
        references: &["Radix UI", "Floating UI", "Linear", "Raycast", "Apple HIG"],
    },
    ComponentSpec {
        id: ComponentId::Picker,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Picker & Combobox",
        tagline: "Trigger select (with slider & cascading submenu), filterable combobox, and inline / slash picker.",
        module_path: "lb_ui::containers::picker",
        requires: &[
            ComponentId::Button,
            ComponentId::TextInput,
            ComponentId::Controls,
            ComponentId::Overlay,
            ComponentId::ScrollView,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Lockbook uses three distinct selection patterns: button-triggered menus (like the Thread model & reasoning-effort picker with cascading submenus), filterable search palettes for jumping to folders or commands, and caret-anchored slash/completion menus inside editors that must never steal text focus.",
            ),
            alternatives: Some(
                "Forcing slash menus and comboboxes through a single focus-trapping dropdown breaks typing flow in editors, while building each picker from scratch forks fuzzy filtering, safe-triangle aiming, and keyboard navigation.\n\nComposing three thin picker flavors on top of shared popover, option_list, text_input, and slider primitives keeps interaction contracts crisp and consistent.",
            ),
            approach: Some(
                "picker::select pairs a trigger button with an anchored option_list, an optional non-closing discrete slider section, and a 1-level cascading submenu guarded by SafeTriangle (falling back to in-place PageSlide on compact viewports). picker::combobox keeps a search TextInput focused while ↑/↓/Home/End rove live-filtered matches with automatic match_range highlighting and two-stage Esc (clear query, then close). picker::inline anchors to the live text caret and intercepts only navigation/accept/Esc keys, passing all typing straight through to the host editor.",
            ),
            implementation: "Shared Unicode-safe fuzzy/substring ranking (filter_options / filter_items) computes exact UTF-8 byte ranges for option_list highlighting and groups sections without duplicate headers. select exposes split paint_trigger and paint_overlay passes so floating menus paint unclipped above scroll containers.",
            code: "let out = picker::combobox::handle_input(&mut cb, &props, lay.as_ref(), input);\nif let Some(id) = out.activated { run_command(id); }\nif let Some(lay) = picker::combobox::layout(&cb, &props, m) {\n    picker::combobox::paint(&cb, &props, &lay, cs, p);\n}",
        },
        references: &["Linear", "Raycast", "Notion", "Zed", "Lockbook Threads"],
    },
    ComponentSpec {
        id: ComponentId::Dnd,
        tier: Tier::Container,
        status: ComponentStatus::Planned,
        name: "Drag & Drop",
        tagline: "Typed drag session with CompactPill preview, AccentRing targets, and ReturnFlight.",
        module_path: "lb_ui::containers::dnd",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
        ],
        design: DesignRecord::planned("// Planned — Tier 3"),
        references: &[],
    },

    // ── Tier 4 · Compositions ────────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::Composer,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Composer",
        tagline: "Thread prompt deck separating model picker, Tools switch popover, scope trigger, keycaps, and Send/Stop/Queue.",
        module_path: "lb_ui::compositions::composer",
        requires: &[
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Button,
            ComponentId::TextInput,
            ComponentId::Controls,
            ComponentId::Overlay,
            ComponentId::Picker,
            ComponentId::Status,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "The Thread composer packs prompt authoring, attachment chips, model/effort selection, tool capabilities (like Web search and Auto-attach embeds), workspace permissions, and Send/Stop/Queue controls into one compact card. Overloading the permissions trigger with tool toggles or showing a grey spinner box beside Stop makes the bar harder to scan.",
            ),
            alternatives: Some(
                "Folding tool toggles inside the permissions menu keeps the toolbar to two triggers, but mixes unrelated concerns (access permissions vs. execution capabilities) and hides active tool modes behind a permissions label.\n\nGiving Tools its own compact trigger with switch rows and collapsing Stop + Send into a single contextual action cluster keeps every control honest to one job.",
            ),
            approach: Some(
                "Structure the composer into four clear zones: an optional top Chip strip for attachments, a borderless tonal draft well (gaining a 1pt border under High Contrast and a subtle code-block well when inside an open fence), a left toolbar pairing the Model picker with a dedicated Tools & Capabilities switch popover, and a right toolbar pairing Scope/Permissions, live Keycap cues when Cmd+Return is required, and a unified action cluster (disabled Send, active Send, single Stop while running, or Stop + Queue when typing mid-turn).",
            ),
            implementation: "Split paint_body and paint_overlays let anchored Model, Tools, and Scope popovers float cleanly above scroll viewports while keeping strict 3-phase input occlusion.",
            code: "let out = composer::handle_input(&mut state, &props, lay.as_ref(), input);\nlet lay = composer::layout(&state, &props, origin, width, m);\ncomposer::paint_body(&state, &props, &lay, cs, p);\ncomposer::paint_overlays(&state, &props, &lay, cs, p);",
        },
        references: &["Claude Desktop", "Cursor", "Linear", "ChatGPT"],
    },
    ComponentSpec {
        id: ComponentId::ToolActivity,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Tool Activity",
        tagline: "Parallel tool wave lanes, collapsible verb-counted batch summaries, and structured run_script inspectors.",
        module_path: "lb_ui::compositions::tool_activity",
        requires: &[
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Status,
            ComponentId::Disclosure,
            ComponentId::Callout,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "When an agent fans out four read-only vault calls in parallel or executes a batched TypeScript script, flat lines with identical pulsing dots hide which calls run concurrently, which finished early, where write barriers wait, and what a script actually returned.",
            ),
            alternatives: Some(
                "Rendering every tool call as an independent flat line works for serial runs but loses wave structure during concurrent fan-out and dumps unreadable single-line JSON for run_script output.\n\nGrouping concurrent calls behind a parallel rail with independent per-lane completion states, collapsing settled waves into one disclosure badge, and formatting script output as clean key/value rows makes parallelism immediately legible.",
            ),
            approach: Some(
                "Compose Disclosure, Status spinners/dots, and Badges into three progressive views: an in-flight parallel wave bound by a 2pt accent rail where each lane flips from spinner to green check + exact millisecond timing as it settles, a settled collapsed Disclosure summary (`4 tool calls · Read 2, Searched 1, Listed 1` + `82 ms · 4×`), and an expandable detail card separating Script source from structured Output rows and sequential write barriers.",
            ),
            implementation: "Strict 3-phase handle_input -> layout -> paint owns turn fold, batch fold, and per-call detail expansion with zero ad-hoc color mixing.",
            code: "let props = tool_activity::Props::new(\"Working for 6s\", &items)\n    .running(true)\n    .parallel_rail(true);\nlet lay = tool_activity::layout(&state, &props, origin, width, m);\ntool_activity::paint(&state, &props, &lay, cs, p);",
        },
        references: &["Claude Desktop", "Linear", "Zed", "GitHub Actions"],
    },
    ComponentSpec {
        id: ComponentId::ToolPermissions,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Tool Permissions",
        tagline: "Grouped 3-way (Allow / Ask / Deny) policy matrix for the lb.* TypeScript API with mixed-group summaries and mobile-first stacking.",
        module_path: "lb_ui::compositions::tool_permissions",
        requires: &[
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Controls,
            ComponentId::Status,
            ComponentId::Picker,
            ComponentId::Disclosure,
        ],
        design: DesignRecord {
            points: 3,
            goals: Some(
                "Lockbook's TypeScript agent API maps 1:1 onto logical lb-rs capabilities, each needing an Allow, Ask, or Deny policy (plus an is_admin-gated section). Users shouldn't have to scroll 25 raw toggles on a 390pt phone screen, nor fight a confusing indeterminate 4th state on a 3-way segmented bar when functions inside a group have mixed settings.",
            ),
            alternatives: Some(
                "Putting a 3-way Allow/Ask/Deny segmented control directly on each group header forces an awkward indeterminate state whenever children disagree and cramps mobile row labels.\n\nShowing a compact summary trigger on multi-function group headers (`Allow`, `Ask`, `Deny`, or explicit counts like `1 Allow · 3 Ask` / `Mixed`) that opens a 3-choice bulk menu, flattening single-function groups like `Delete`, and stacking full-width segmented bars on mobile keeps every state unambiguous.",
            ),
            approach: Some(
                "Group logical lb.* methods into scannable collapsible sections on a raised surface card. Multi-function headers separate row-tap expand/collapse from a right-aligned policy dropdown (`Allow all`, `Ask for all`, `Deny all`, unchecked when mixed). Single-function groups skip the chevron entirely. Below 430pt, expanded child rows stack a thumb-friendly full-width `Allow | Ask | Deny` bar below each method's signature and description. A permanent footer anchors the hard security floor (private keys and recovery phrases are never toggleable).",
            ),
            implementation: "Pure 3-phase handle_input -> layout -> paint_body + paint_overlays keeps group bulk popovers floating above ScrollView clips while computing GroupSummary purely from child policies.",
            code: "let out = tool_permissions::handle_input(&mut state, &props, lay.as_ref(), input);\nlet lay = tool_permissions::layout(&state, &props, origin, width, m);\ntool_permissions::paint_body(&state, &props, &lay, cs, p);\ntool_permissions::paint_overlays(&state, &props, &lay, cs, p);",
        },
        references: &["iOS Privacy Settings", "macOS Privacy & Security", "GitHub Permissions", "Linear"],
    },
    ComponentSpec {
        id: ComponentId::FileTree,
        tier: Tier::Composition,
        status: ComponentStatus::Planned,
        name: "File Tree",
        tagline: "Virtualized vault tree with sticky ancestors, hover guides, rename, and DnD.",
        module_path: "lb_ui::compositions::file_tree",
        requires: &[
            ComponentId::FileRow,
            ComponentId::TextInput,
            ComponentId::ScrollView,
            ComponentId::StickyViewport,
            ComponentId::Overlay,
            ComponentId::Dnd,
            ComponentId::Status,
        ],
        design: DesignRecord::planned("// Planned — Tier 4"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::Sidebar,
        tier: Tier::Composition,
        status: ComponentStatus::Planned,
        name: "Sidebar Shell",
        tagline: "PushSlide resizable sidebar collapsing to IconRail with HairlineGlow edge.",
        module_path: "lb_ui::compositions::sidebar",
        requires: &[
            ComponentId::Surface,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Button,
            ComponentId::Controls,
            ComponentId::FileTree,
        ],
        design: DesignRecord::planned("// Planned — Tier 4"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::CommandPalette,
        tier: Tier::Composition,
        status: ComponentStatus::Planned,
        name: "Command Palette",
        tagline: "Context-aware action search, file jump, and Quick Open from the active focus path.",
        module_path: "lb_ui::compositions::command_palette",
        requires: &[
            ComponentId::FocusActions,
            ComponentId::Overlay,
            ComponentId::TextInput,
            ComponentId::ScrollView,
            ComponentId::FileRow,
            ComponentId::Button,
        ],
        design: DesignRecord::planned("// Planned — Tier 4"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::Settings,
        tier: Tier::Composition,
        status: ComponentStatus::Planned,
        name: "Settings",
        tagline: "Tile-grouped settings lists composing Controls, Picker, and Theme swatches.",
        module_path: "lb_ui::compositions::settings",
        requires: &[
            ComponentId::Surface,
            ComponentId::Layout,
            ComponentId::Controls,
            ComponentId::Picker,
            ComponentId::TextInput,
            ComponentId::ScrollView,
        ],
        design: DesignRecord::planned("// Planned — Tier 4"),
        references: &[],
    },

    // ── Tier 5 · Product Surfaces ────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::FolderHome,
        tier: Tier::Product,
        status: ComponentStatus::Planned,
        name: "Folder Home",
        tagline: "Folder overview grid, pinned strip, and quick actions.",
        module_path: "desktop::folder_home",
        requires: &[
            ComponentId::Button,
            ComponentId::FileRow,
            ComponentId::ScrollView,
            ComponentId::Overlay,
            ComponentId::Dnd,
        ],
        design: DesignRecord::planned("// Product surface destination"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::TabsBar,
        tier: Tier::Product,
        status: ComponentStatus::Planned,
        name: "Tabs & Object Bar",
        tagline: "Top tab strip, breadcrumb bar, and document action controls.",
        module_path: "desktop::tabs",
        requires: &[
            ComponentId::Button,
            ComponentId::Icon,
            ComponentId::Status,
            ComponentId::ScrollView,
            ComponentId::Overlay,
            ComponentId::Dnd,
        ],
        design: DesignRecord::planned("// Product surface destination"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::Threads,
        tier: Tier::Product,
        status: ComponentStatus::Planned,
        name: "Threads",
        tagline: "Agent thread timeline, approval cards, tool activity waves, and prompt composer.",
        module_path: "desktop::threads",
        requires: &[
            ComponentId::Composer,
            ComponentId::ToolActivity,
            ComponentId::ToolPermissions,
            ComponentId::Callout,
            ComponentId::ScrollView,
            ComponentId::Overlay,
        ],
        design: DesignRecord::planned("// Product surface destination"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::Comments,
        tier: Tier::Product,
        status: ComponentStatus::Planned,
        name: "Comments Sidecar",
        tagline: "Anchored document & thread message comments with quoted ranges.",
        module_path: "desktop::comments",
        requires: &[
            ComponentId::Button,
            ComponentId::TextInput,
            ComponentId::Callout,
            ComponentId::ScrollView,
            ComponentId::Overlay,
        ],
        design: DesignRecord::planned("// Product surface destination"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::FileHistory,
        tier: Tier::Product,
        status: ComponentStatus::Planned,
        name: "File History (v3)",
        tagline: "v3 document revision rail, scrubber, and blame view.",
        module_path: "desktop::file_history",
        requires: &[
            ComponentId::Button,
            ComponentId::Status,
            ComponentId::Controls,
            ComponentId::ScrollView,
            ComponentId::Overlay,
        ],
        design: DesignRecord::planned("// Product surface destination"),
        references: &[],
    },
    ComponentSpec {
        id: ComponentId::Presence,
        tier: Tier::Product,
        status: ComponentStatus::Planned,
        name: "Live Presence",
        tagline: "Active viewer avatar ring-stacks, gutter presence tooltips, and live cursors.",
        module_path: "desktop::presence",
        requires: &[
            ComponentId::Color,
            ComponentId::Status,
            ComponentId::Overlay,
            ComponentId::FileRow,
        ],
        design: DesignRecord::planned("// Product surface destination"),
        references: &[],
    },
];

/// Direct ingredients of `id` (full dependency list).
pub fn built_from(id: ComponentId) -> &'static [ComponentId] {
    id.spec().requires
}

/// Direct consumers of `id` (full reverse dependency list).
pub fn builds_into(id: ComponentId) -> Vec<ComponentId> {
    CATALOG
        .iter()
        .filter(|spec| spec.requires.contains(&id))
        .map(|spec| spec.id)
        .collect()
}

/// All upstream ingredients reachable from `id` (excluding `id` itself).
pub fn transitive_ingredients(id: ComponentId) -> BTreeSet<ComponentId> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for &dep in built_from(id) {
        if visited.insert(dep) {
            queue.push_back(dep);
        }
    }
    while let Some(cur) = queue.pop_front() {
        for &dep in built_from(cur) {
            if visited.insert(dep) {
                queue.push_back(dep);
            }
        }
    }
    visited
}

/// All downstream dependents & product surfaces reachable from `id` (excluding `id` itself).
pub fn transitive_dependents(id: ComponentId) -> BTreeSet<ComponentId> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for dep in builds_into(id) {
        if visited.insert(dep) {
            queue.push_back(dep);
        }
    }
    while let Some(cur) = queue.pop_front() {
        for dep in builds_into(cur) {
            if visited.insert(dep) {
                queue.push_back(dep);
            }
        }
    }
    visited
}

/// All directed edges `(ingredient, consumer)` in the full graph.
pub fn edges() -> Vec<(ComponentId, ComponentId)> {
    let mut out = Vec::new();
    for spec in CATALOG {
        for &req in spec.requires {
            out.push((req, spec.id));
        }
    }
    out
}

/// Transitive reduction of the dependency DAG: keeps `(u, v)` iff `v` requires
/// `u` and no other direct ingredient `w` of `v` already depends on `u`.
pub fn reduced_edges() -> Vec<(ComponentId, ComponentId)> {
    let mut out = Vec::new();
    for spec in CATALOG {
        for &u in spec.requires {
            let redundant = spec
                .requires
                .iter()
                .any(|&w| w != u && transitive_ingredients(w).contains(&u));
            if !redundant {
                out.push((u, spec.id));
            }
        }
    }
    out
}

/// Direct craft ingredients in the transitive reduction ("From").
pub fn reduced_built_from(id: ComponentId) -> Vec<ComponentId> {
    let reqs = id.spec().requires;
    reqs.iter()
        .copied()
        .filter(|&u| !reqs.iter().any(|&w| w != u && transitive_ingredients(w).contains(&u)))
        .collect()
}

/// Direct consumers in the transitive reduction ("Into").
pub fn reduced_builds_into(id: ComponentId) -> Vec<ComponentId> {
    reduced_edges()
        .into_iter()
        .filter_map(|(u, v)| (u == id).then_some(v))
        .collect()
}

/// JSON-serializable graph export for tooling / inspection.
#[derive(Serialize)]
pub struct GraphExport {
    pub nodes: &'static [ComponentSpec],
    pub edges: Vec<(ComponentId, ComponentId)>,
}

pub fn export_graph() -> GraphExport {
    GraphExport { nodes: CATALOG, edges: edges() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_component_id_registered_once() {
        assert_eq!(CATALOG.len(), ComponentId::ALL.len());
        let unique: BTreeSet<ComponentId> = CATALOG.iter().map(|s| s.id).collect();
        assert_eq!(unique.len(), ComponentId::ALL.len());
    }

    #[test]
    fn graph_is_acyclic_and_strictly_layered() {
        for spec in CATALOG {
            let upstream = transitive_ingredients(spec.id);
            assert!(
                !upstream.contains(&spec.id),
                "cycle detected involving {:?}",
                spec.id
            );
            for &req in spec.requires {
                assert!(
                    req.spec().tier <= spec.tier,
                    "{:?} ({:?}) cannot depend on higher tier {:?} ({:?})",
                    spec.id,
                    spec.tier,
                    req,
                    req.spec().tier
                );
            }
        }
    }

    #[test]
    fn button_graph_queries_match_expectations() {
        let up = built_from(ComponentId::Button);
        assert!(up.contains(&ComponentId::Color));
        assert!(up.contains(&ComponentId::Interact));
        assert!(up.contains(&ComponentId::Typography));

        let down = transitive_dependents(ComponentId::Button);
        assert!(down.contains(&ComponentId::Picker));
        assert!(down.contains(&ComponentId::Sidebar));
        assert!(down.contains(&ComponentId::Threads));
    }

    #[test]
    fn transitive_reduction_preserves_reachability_and_cuts_clutter() {
        let full = edges();
        let red = reduced_edges();
        assert!(
            red.len() < full.len() / 2,
            "expected significant clutter reduction: {} vs {}",
            red.len(),
            full.len()
        );

        for spec in CATALOG {
            let mut visited = BTreeSet::new();
            let mut q = VecDeque::new();
            for &(u, v) in &red {
                if v == spec.id && visited.insert(u) {
                    q.push_back(u);
                }
            }
            while let Some(cur) = q.pop_front() {
                for &(u, v) in &red {
                    if v == cur && visited.insert(u) {
                        q.push_back(u);
                    }
                }
            }
            assert_eq!(
                visited,
                transitive_ingredients(spec.id),
                "reachability mismatch for {:?}",
                spec.id
            );
        }
    }
}
