//! Programmatic component graph — the structural dependency map behind the
//! spatial graph and Pokédex-style Component Index.
//!
//! Built components keep their tagline, rationale, and code snippet directly in
//! their module-level `//!` doc comments; `build.rs` compiles those comments
//! into [`CATALOG`] so Rust source, `cargo doc`, and the `component-library` app
//! share a single source of truth.

use std::collections::{BTreeSet, VecDeque};

use serde::Serialize;

#[allow(dead_code)]
mod docs {
    include!(concat!(env!("OUT_DIR"), "/component_docs.rs"));
}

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
    MessageBubble,
    WorkTrace,
    AssistantReply,
    TurnMinimap,
    ApprovalDeck,
    StatusBanner,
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
        Self::MessageBubble,
        Self::WorkTrace,
        Self::AssistantReply,
        Self::TurnMinimap,
        Self::ApprovalDeck,
        Self::StatusBanner,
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
/// For built components, populated directly from each module's `//!` docs.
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
    const fn from_doc(points: u8, doc: &docs::ModuleDoc) -> Self {
        Self {
            points,
            goals: doc.goals,
            alternatives: doc.alternatives,
            approach: doc.approach,
            implementation: doc.implementation,
            code: doc.code,
        }
    }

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
        tagline: docs::COLOR.tagline,
        module_path: "lb_ui::tokens::color",
        requires: &[],
        design: DesignRecord::from_doc(3, &docs::COLOR),
        references: &["Radix Colors", "Tailwind", "Linear", "Apple HIG"],
    },
    ComponentSpec {
        id: ComponentId::Space,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Space & Radii",
        tagline: docs::SPACE.tagline,
        module_path: "lb_ui::tokens::space",
        requires: &[],
        design: DesignRecord::from_doc(2, &docs::SPACE),
        references: &["macOS Sequoia", "Raycast", "Linear", "Things 3"],
    },
    ComponentSpec {
        id: ComponentId::Typography,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Typography",
        tagline: docs::TYPOGRAPHY.tagline,
        module_path: "lb_ui::tokens::typography",
        requires: &[ComponentId::Color, ComponentId::Space],
        design: DesignRecord::from_doc(2, &docs::TYPOGRAPHY),
        references: &["macOS Sequoia", "Craft", "Linear", "Raycast"],
    },
    ComponentSpec {
        id: ComponentId::Icon,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Icon",
        tagline: docs::ICON.tagline,
        module_path: "lb_ui::tokens::icon",
        requires: &[ComponentId::Color, ComponentId::Space],
        design: DesignRecord::from_doc(3, &docs::ICON),
        references: &["Twemoji", "macOS Finder", "Things 3", "Slack", "Phosphor"],
    },
    ComponentSpec {
        id: ComponentId::Surface,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Surface",
        tagline: docs::SURFACE.tagline,
        module_path: "lb_ui::tokens::surface",
        requires: &[ComponentId::Color, ComponentId::Space],
        design: DesignRecord::from_doc(3, &docs::SURFACE),
        references: &["macOS Sequoia", "Things 3", "Linear", "Craft"],
    },
    ComponentSpec {
        id: ComponentId::Motion,
        tier: Tier::Foundation,
        status: ComponentStatus::Reviewed,
        name: "Motion",
        tagline: docs::MOTION.tagline,
        module_path: "lb_ui::core::motion",
        requires: &[],
        design: DesignRecord::from_doc(3, &docs::MOTION),
        references: &["macOS Sequoia", "Things 3", "Linear", "Raycast"],
    },

    // ── Tier 1 · Primitives ──────────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::Layout,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Layout",
        tagline: docs::LAYOUT.tagline,
        module_path: "lb_ui::core::layout",
        requires: &[ComponentId::Space],
        design: DesignRecord::from_doc(3, &docs::LAYOUT),
        references: &["Foundry", "SwiftUI", "Clay"],
    },
    ComponentSpec {
        id: ComponentId::Interact,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Interact",
        tagline: docs::INTERACT.tagline,
        module_path: "lb_ui::primitives::interact",
        requires: &[ComponentId::Motion],
        design: DesignRecord::from_doc(2, &docs::INTERACT),
        references: &["macOS AppKit", "Radix Primitives", "Foundry"],
    },
    ComponentSpec {
        id: ComponentId::FocusActions,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Focus & Actions",
        tagline: docs::FOCUS_ACTIONS.tagline,
        module_path: "lb_ui::core::focus",
        requires: &[ComponentId::Surface],
        design: DesignRecord::from_doc(3, &docs::FOCUS_ACTIONS),
        references: &["Foundry", "macOS AppKit", "Zed GPUI", "VS Code"],
    },
    ComponentSpec {
        id: ComponentId::Button,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Button",
        tagline: docs::BUTTON.tagline,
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
        design: DesignRecord::from_doc(3, &docs::BUTTON),
        references: &["macOS Sequoia", "Linear", "Notion", "Things 3", "Raycast"],
    },
    ComponentSpec {
        id: ComponentId::Checkbox,
        tier: Tier::Primitive,
        status: ComponentStatus::Unreviewed,
        name: "Checkbox",
        tagline: docs::CHECKBOX.tagline,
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
        design: DesignRecord::from_doc(2, &docs::CHECKBOX),
        references: &["Lockbook Editor", "Things 3", "Linear", "macOS Sequoia"],
    },
    ComponentSpec {
        id: ComponentId::Status,
        tier: Tier::Primitive,
        status: ComponentStatus::Reviewed,
        name: "Status & Badges",
        tagline: docs::STATUS.tagline,
        module_path: "lb_ui::primitives::status",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Typography,
            ComponentId::Icon,
            ComponentId::Motion,
            ComponentId::Layout,
        ],
        design: DesignRecord::from_doc(2, &docs::STATUS),
        references: &["Linear", "macOS Sequoia", "GitHub"],
    },

    // ── Tier 2 · Controls & Rows ─────────────────────────────────────────
    ComponentSpec {
        id: ComponentId::TextInput,
        tier: Tier::Control,
        status: ComponentStatus::Unreviewed,
        name: "Text Input",
        tagline: docs::TEXT_INPUT.tagline,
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
        design: DesignRecord::from_doc(2, &docs::TEXT_INPUT),
        references: &["macOS Sequoia", "Linear", "Raycast", "Notion"],
    },
    ComponentSpec {
        id: ComponentId::Controls,
        tier: Tier::Control,
        status: ComponentStatus::Unreviewed,
        name: "Value Controls",
        tagline: docs::CONTROLS.tagline,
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
        design: DesignRecord::from_doc(3, &docs::CONTROLS),
        references: &["macOS Sequoia", "Linear", "Raycast", "Lockbook Threads"],
    },
    ComponentSpec {
        id: ComponentId::Callout,
        tier: Tier::Control,
        status: ComponentStatus::Unreviewed,
        name: "Callout & Feedback",
        tagline: docs::CALLOUT.tagline,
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
        design: DesignRecord::from_doc(2, &docs::CALLOUT),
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
        tagline: docs::DISCLOSURE.tagline,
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
        design: DesignRecord::from_doc(2, &docs::DISCLOSURE),
        references: &["Linear", "Zed", "Xcode", "Claude Desktop"],
    },
    ComponentSpec {
        id: ComponentId::ScrollView,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Scroll View",
        tagline: docs::SCROLL_VIEW.tagline,
        module_path: "lb_ui::containers::scroll",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
        ],
        design: DesignRecord::from_doc(2, &docs::SCROLL_VIEW),
        references: &["macOS Sequoia", "Linear", "Things 3", "Zed"],
    },
    ComponentSpec {
        id: ComponentId::StickyViewport,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Sticky Viewport",
        tagline: docs::STICKY_VIEWPORT.tagline,
        module_path: "lb_ui::containers::sticky_viewport",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::ScrollView,
        ],
        design: DesignRecord::from_doc(3, &docs::STICKY_VIEWPORT),
        references: &["Claude Desktop", "Linear", "Slack", "iMessage"],
    },
    ComponentSpec {
        id: ComponentId::Overlay,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Overlays & Menus",
        tagline: docs::OVERLAY.tagline,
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
        design: DesignRecord::from_doc(3, &docs::OVERLAY),
        references: &["Radix UI", "Floating UI", "Linear", "Raycast", "Apple HIG"],
    },
    ComponentSpec {
        id: ComponentId::Picker,
        tier: Tier::Container,
        status: ComponentStatus::Unreviewed,
        name: "Picker & Combobox",
        tagline: docs::PICKER.tagline,
        module_path: "lb_ui::containers::picker",
        requires: &[
            ComponentId::Button,
            ComponentId::TextInput,
            ComponentId::Controls,
            ComponentId::Overlay,
            ComponentId::ScrollView,
        ],
        design: DesignRecord::from_doc(3, &docs::PICKER),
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
        tagline: docs::COMPOSER.tagline,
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
        design: DesignRecord::from_doc(3, &docs::COMPOSER),
        references: &["Claude Desktop", "Cursor", "Linear", "ChatGPT"],
    },
    ComponentSpec {
        id: ComponentId::ToolActivity,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Tool Activity",
        tagline: docs::TOOL_ACTIVITY.tagline,
        module_path: "lb_ui::compositions::tool_activity",
        requires: &[
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Status,
            ComponentId::Disclosure,
            ComponentId::Callout,
        ],
        design: DesignRecord::from_doc(3, &docs::TOOL_ACTIVITY),
        references: &["Claude Desktop", "Linear", "Zed", "GitHub Actions"],
    },
    ComponentSpec {
        id: ComponentId::ToolPermissions,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Tool Permissions",
        tagline: docs::TOOL_PERMISSIONS.tagline,
        module_path: "lb_ui::compositions::tool_permissions",
        requires: &[
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Controls,
            ComponentId::Status,
            ComponentId::Picker,
            ComponentId::Disclosure,
        ],
        design: DesignRecord::from_doc(3, &docs::TOOL_PERMISSIONS),
        references: &["iOS Privacy Settings", "macOS Privacy & Security", "GitHub Permissions", "Linear"],
    },
    ComponentSpec {
        id: ComponentId::MessageBubble,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Message Bubble",
        tagline: docs::MESSAGE_BUBBLE.tagline,
        module_path: "lb_ui::compositions::thread::message_bubble",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::Button,
        ],
        design: DesignRecord::from_doc(2, &docs::MESSAGE_BUBBLE),
        references: &["Claude Desktop", "ChatGPT", "iMessage", "Linear"],
    },
    ComponentSpec {
        id: ComponentId::WorkTrace,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Work Trace",
        tagline: docs::WORK_TRACE.tagline,
        module_path: "lb_ui::compositions::thread::work_trace",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
            ComponentId::Status,
            ComponentId::Disclosure,
            ComponentId::ToolActivity,
        ],
        design: DesignRecord::from_doc(3, &docs::WORK_TRACE),
        references: &["Claude Desktop", "Cursor", "Zed", "Linear"],
    },
    ComponentSpec {
        id: ComponentId::AssistantReply,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Assistant Reply",
        tagline: docs::ASSISTANT_REPLY.tagline,
        module_path: "lb_ui::compositions::thread::assistant_reply",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Button,
            ComponentId::Callout,
        ],
        design: DesignRecord::from_doc(2, &docs::ASSISTANT_REPLY),
        references: &["Claude Desktop", "ChatGPT", "Craft", "Linear"],
    },
    ComponentSpec {
        id: ComponentId::TurnMinimap,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Turn Minimap",
        tagline: docs::TURN_MINIMAP.tagline,
        module_path: "lb_ui::compositions::thread::turn_minimap",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Motion,
            ComponentId::Layout,
            ComponentId::Interact,
        ],
        design: DesignRecord::from_doc(3, &docs::TURN_MINIMAP),
        references: &["VS Code", "Xcode", "Linear", "macOS Dock"],
    },
    ComponentSpec {
        id: ComponentId::ApprovalDeck,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Approval Deck",
        tagline: docs::APPROVAL_DECK.tagline,
        module_path: "lb_ui::compositions::thread::approval_deck",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Layout,
            ComponentId::Button,
            ComponentId::Status,
        ],
        design: DesignRecord::from_doc(3, &docs::APPROVAL_DECK),
        references: &["Claude Desktop", "Cursor", "Raycast", "macOS Security"],
    },
    ComponentSpec {
        id: ComponentId::StatusBanner,
        tier: Tier::Composition,
        status: ComponentStatus::Unreviewed,
        name: "Status Banner",
        tagline: docs::STATUS_BANNER.tagline,
        module_path: "lb_ui::compositions::thread::status_banner",
        requires: &[
            ComponentId::Color,
            ComponentId::Space,
            ComponentId::Surface,
            ComponentId::Typography,
            ComponentId::Layout,
            ComponentId::Button,
            ComponentId::Status,
            ComponentId::Callout,
        ],
        design: DesignRecord::from_doc(2, &docs::STATUS_BANNER),
        references: &["Linear", "Slack", "Claude Desktop", "Apple HIG"],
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
        status: ComponentStatus::Unreviewed,
        name: "Threads",
        tagline: docs::THREAD_MACHINE.tagline,
        module_path: "lb_ui::compositions::thread::machine",
        requires: &[
            ComponentId::StickyViewport,
            ComponentId::MessageBubble,
            ComponentId::WorkTrace,
            ComponentId::AssistantReply,
            ComponentId::TurnMinimap,
            ComponentId::ApprovalDeck,
            ComponentId::StatusBanner,
            ComponentId::Composer,
            ComponentId::ToolActivity,
            ComponentId::ToolPermissions,
            ComponentId::Callout,
            ComponentId::ScrollView,
            ComponentId::Overlay,
        ],
        design: DesignRecord::from_doc(5, &docs::THREAD_MACHINE),
        references: &["Claude Desktop", "Cursor", "Linear", "Zed"],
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
    fn built_components_carry_module_doc_records() {
        for spec in CATALOG {
            if spec.status.is_built() {
                assert!(
                    !spec.tagline.is_empty(),
                    "{:?} is missing a tagline from its `//!` module doc",
                    spec.id
                );
                assert!(
                    spec.design.goals.is_some(),
                    "{:?} is missing `# Goals & Challenges` in its `//!` module doc",
                    spec.id
                );
                assert!(
                    spec.design.approach.is_some(),
                    "{:?} is missing `# Approach` in its `//!` module doc",
                    spec.id
                );
                assert!(
                    !spec.design.implementation.is_empty()
                        && spec.design.implementation != PENDING_REVIEW
                        && spec.design.implementation != PLANNED_NOTE,
                    "{:?} is missing `# Implementation` in its `//!` module doc",
                    spec.id
                );
                assert!(
                    !spec.design.code.is_empty(),
                    "{:?} is missing a fenced code example in its `//!` module doc",
                    spec.id
                );
            }
        }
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
