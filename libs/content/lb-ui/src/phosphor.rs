//! Phosphor UI icon codepoints (IcoMoon PUA).

#![allow(dead_code)]

pub const COMMAND: &str = "\u{e1c4}";
/// Return corner (`ph-arrow-elbow-down-left`).
pub const KEY_RETURN: &str = "\u{e044}";
/// Create-sheet “Alongside …” (`ph-arrow-bend-down-right`).
pub const ARROW_BEND_DOWN_RIGHT: &str = "\u{e01a}";
pub const FOLDER: &str = "\u{e24a}";
/// Account root (“Home”) wherever folders are named.
pub const HOUSE: &str = "\u{e2c2}";
/// Open folder.
pub const FOLDER_OPEN: &str = "\u{e256}";
pub const FILE: &str = "\u{e230}";
/// Document type glyphs.
pub const FILE_TEXT: &str = "\u{e23a}";
pub const FILE_PDF: &str = "\u{e702}";
pub const CODE: &str = "\u{e1bc}";
pub const IMAGE_SQUARE: &str = "\u{e2cc}";
pub const PAINT_BRUSH: &str = "\u{e6f0}";
/// SVG / drawing docs.
pub const PEN_NIB: &str = "\u{e3ac}";
/// Settings appearance (theme / colors).
pub const PALETTE: &str = "\u{e6c8}";

pub const MARKDOWN_LOGO: &str = "\u{e508}";
pub const CHAT: &str = "\u{e15c}";
pub const CHATS: &str = "\u{e17c}";
/// `ph-phone` (IcoMoon 2.1). Not U+E3D4.
pub const PHONE: &str = "\u{e3b8}";
/// `ph-phone-disconnect`.
pub const PHONE_DISCONNECT: &str = "\u{e3bc}";
/// `ph-phone-slash`.
pub const PHONE_SLASH: &str = "\u{e3c2}";
/// `ph-qr-code`.
pub const QR_CODE: &str = "\u{e3e6}";
/// `ph-microphone`. U+E328 is `microphone-slash`.
pub const MICROPHONE: &str = "\u{e326}";
/// `ph-microphone-slash`.
pub const MICROPHONE_SLASH: &str = "\u{e328}";
/// `ph-paper-plane-tilt` (regular). Not U+E38A (`number-square-zero`).
pub const PAPER_PLANE_TILT: &str = "\u{e398}";
pub const SEARCH: &str = "\u{e30c}";
/// Web search tool row (`ph-globe`).
pub const GLOBE: &str = "\u{e288}";
/// X search tool row (`ph-x-logo`).
pub const X_LOGO: &str = "\u{e4bc}";
/// Zoom out (`ph-magnifying-glass-minus`).
pub const MAGNIFYING_GLASS_MINUS: &str = "\u{e30e}";
/// Zoom in (`ph-magnifying-glass-plus`).
pub const MAGNIFYING_GLASS_PLUS: &str = "\u{e310}";
/// Filter / funnel.
pub const FUNNEL: &str = "\u{e268}";
pub const GEAR: &str = "\u{e270}";
pub const TRASH: &str = "\u{e4a6}";
/// Phosphor pencil (drawing docs).
pub const PENCIL: &str = "\u{e3ae}";
/// Phosphor `pencil-circle` — Can-edit access on share roster.
pub const PENCIL_CIRCLE: &str = "\u{e3b0}";
/// Can-view access (share roster). Distinct from slash-eye.
pub const EYE: &str = "\u{e220}";
/// Sidebar view toggles (Files / Recents / Shared).
pub const CLOCK: &str = "\u{e19a}";
pub const USERS: &str = "\u{e4d6}";
/// Settings rail categories.
pub const USER: &str = "\u{e4c2}";
pub const USER_PLUS: &str = "\u{e4d0}";
/// Found username (share field leading) — no `user-x` in the set for the fail case.
pub const USER_CHECK: &str = "\u{eafa}";
pub const CLOUD_ARROW_UP: &str = "\u{e1ae}";
pub const WARNING_CIRCLE: &str = "\u{e4e2}";
pub const CHECK_CIRCLE: &str = "\u{e184}";
/// Horizontal ellipsis (`ph-dots-three`).
pub const DOTS_THREE: &str = "\u{e1fe}";
/// Drag grips (`ph-dots-six` / `ph-dots-six-vertical`).
pub const DOTS_SIX: &str = "\u{e794}";
pub const DOTS_SIX_VERTICAL: &str = "\u{eae2}";
/// GFM alert / status.
pub const INFO: &str = "\u{e2ce}";
pub const LIGHTBULB: &str = "\u{e2dc}";
pub const MEGAPHONE: &str = "\u{e324}";
pub const WARNING: &str = "\u{e4e0}";
pub const WARNING_OCTAGON: &str = "\u{e4e4}";
pub const IMAGE: &str = "\u{e2ca}";
pub const IMAGE_BROKEN: &str = "\u{e7a8}";
pub const FLOPPY_DISK: &str = "\u{e248}";
/// Bare check (confirm checkbox fill).
pub const CHECK: &str = "\u{e182}";
/// Not-found / clear fail (share field) — improvise; phosphor has no `user-x`.
pub const X_CIRCLE: &str = "\u{e4f8}";
pub const SPINNER_GAP: &str = "\u{e66c}";

// Context menu / list actions.
/// Open document.
pub const ARROW_SQUARE_OUT: &str = "\u{e5de}";
/// Open in new tab.
pub const APP_WINDOW: &str = "\u{e5da}";
/// Multiple browser-style tabs (strip / “close all”).
pub const TABS: &str = "\u{e778}";
/// Copy share link.
pub const LINK: &str = "\u{e2e2}";
pub const FILE_PLUS: &str = "\u{e236}";
/// New note.
pub const NOTE_PENCIL: &str = "\u{e34c}";
pub const FOLDER_PLUS: &str = "\u{e258}";
/// Phosphor 2.1 IcoMoon PUA (`folder-minus` / `folder-notch-minus`).
pub const FOLDER_MINUS: &str = "\u{e254}";
pub const CARET_DOWN: &str = "\u{e136}";
pub const CARET_LEFT: &str = "\u{e138}";
pub const CARET_RIGHT: &str = "\u{e13a}";
pub const CARET_UP: &str = "\u{e13c}";
/// Undo (`ph-arrow-counter-clockwise`).
pub const ARROW_COUNTER_CLOCKWISE: &str = "\u{e038}";
/// Redo (`ph-arrow-clockwise`).
pub const ARROW_CLOCKWISE: &str = "\u{e036}";
/// Markdown toolbar.
pub const TEXT_B: &str = "\u{e5be}";
pub const TEXT_ITALIC: &str = "\u{e5c0}";
pub const TEXT_H_ONE: &str = "\u{e6bc}";
pub const TEXT_STRIKETHROUGH: &str = "\u{e5c2}";
pub const TEXT_UNDERLINE: &str = "\u{e5c4}";
pub const TEXT_SUBSCRIPT: &str = "\u{ec98}";
pub const TEXT_SUPERSCRIPT: &str = "\u{ec9a}";
pub const TEXT_INDENT: &str = "\u{ea1e}";
pub const TEXT_OUTDENT: &str = "\u{ea1c}";
pub const QUOTES: &str = "\u{e660}";
pub const CODE_BLOCK: &str = "\u{eafe}";
/// Horizontal rule (`ph-arrows-out-line-vertical`).
pub const ARROWS_OUT_LINE_VERTICAL: &str = "\u{e536}";
pub const TABLE: &str = "\u{e476}";
pub const ROWS_PLUS_TOP: &str = "\u{e5a0}";
pub const ROWS_PLUS_BOTTOM: &str = "\u{e59e}";
pub const COLUMNS_PLUS_LEFT: &str = "\u{e544}";
pub const COLUMNS_PLUS_RIGHT: &str = "\u{e542}";
pub const TEXT_ALIGN_LEFT: &str = "\u{e484}";
pub const TEXT_ALIGN_CENTER: &str = "\u{e480}";
pub const TEXT_ALIGN_RIGHT: &str = "\u{e486}";
/// Tab and back-tab (`ph-arrow-line-right` / `ph-arrow-line-left`).
pub const ARROW_LINE_RIGHT: &str = "\u{e064}";
pub const ARROW_LINE_LEFT: &str = "\u{e062}";
/// Nested lines — document outline (`ph-list`).
pub const LIST: &str = "\u{e2f0}";
/// Lines with dashes — the outline button (`ph-list-dashes`).
pub const LIST_DASHES: &str = "\u{e2f4}";
/// `#` — a note's headings in the link picker (`ph-hash`).
pub const HASH: &str = "\u{e2a2}";
pub const LIST_BULLETS: &str = "\u{e2f2}";
pub const LIST_NUMBERS: &str = "\u{e2f6}";
pub const CHECK_SQUARE: &str = "\u{e186}";
pub const TAG: &str = "\u{e478}";
pub const HIGHLIGHTER: &str = "\u{ec76}";
pub const EYE_SLASH: &str = "\u{e224}";
pub const CAMERA: &str = "\u{e10e}";
/// Find bar: match case / whole word / regex / replace.
pub const TEXT_AA: &str = "\u{e6ee}";
pub const TEXT_T: &str = "\u{e48a}";
pub const FUNCTION: &str = "\u{ebe4}";
pub const SWAP: &str = "\u{e83c}";
pub const REPEAT: &str = "\u{e3f6}";
/// Content-search “Show N matches” (`ph-arrows-vertical`).
pub const ARROWS_VERTICAL: &str = "\u{eb04}";
/// Fit width (`ph-arrows-horizontal`).
pub const ARROWS_HORIZONTAL: &str = "\u{eb06}";
/// Titleband back / forward.
pub const ARROW_LEFT: &str = "\u{e058}";
pub const ARROW_RIGHT: &str = "\u{e06c}";
pub const ARROW_UP: &str = "\u{e08e}";
pub const ARROW_DOWN: &str = "\u{e03e}";
pub const FOLDERS: &str = "\u{e260}";
pub const PUSH_PIN: &str = "\u{e3e2}";
pub const SCISSORS: &str = "\u{eae0}";
pub const COPY: &str = "\u{e1ca}";
/// Paste (`ph-clipboard-text`).
pub const CLIPBOARD_TEXT: &str = "\u{e198}";
/// Select all (`ph-selection-all`).
pub const SELECTION_ALL: &str = "\u{e746}";
/// Sync / refresh (sidebar footer).
pub const ARROWS_CLOCKWISE: &str = "\u{e094}";
/// Panel with a leading strip (`ph-sidebar-simple`).
pub const SIDEBAR_SIMPLE: &str = "\u{ec24}";
/// Dismiss / close sheet.
pub const X: &str = "\u{e4f6}";
/// Help / shortcuts.
pub const QUESTION: &str = "\u{e3e8}";
/// Import / download.
pub const DOWNLOAD_SIMPLE: &str = "\u{e20c}";
/// Window chrome (borderless title bar).
pub const MINUS: &str = "\u{e32a}";
pub const SQUARE: &str = "\u{e45e}";
/// Linux maximize / restore (two diagonal arrows).
pub const ARROWS_OUT_SIMPLE: &str = "\u{e0a6}";
pub const ARROWS_IN_SIMPLE: &str = "\u{e09e}";
/// Canvas tools.
pub const HAND: &str = "\u{e298}";
/// Select tool (`ph-cursor`).
pub const CURSOR: &str = "\u{e1dc}";
pub const ERASER: &str = "\u{e21e}";
pub const POLYGON: &str = "\u{e6d0}";
pub const LOCK_SIMPLE: &str = "\u{e308}";
pub const LOCK_SIMPLE_OPEN: &str = "\u{e30a}";
/// Shape tools (`ph-rectangle` / `ph-circle` / `ph-line-segment`).
pub const RECTANGLE: &str = "\u{e3f0}";
pub const CIRCLE: &str = "\u{e18a}";
pub const LINE_SEGMENT: &str = "\u{e6d2}";
/// Where a linked issue or pull request stands (with `CIRCLE`, `CHECK_CIRCLE`).
pub const GIT_BRANCH: &str = "\u{e27a}";
pub const GIT_MERGE: &str = "\u{e280}";
pub const GIT_PULL_REQUEST: &str = "\u{e282}";
pub const PROHIBIT: &str = "\u{e3de}";
/// Layer order (`ph-arrow-line-up` / `ph-arrow-line-down`).
pub const ARROW_LINE_UP: &str = "\u{e066}";
pub const ARROW_LINE_DOWN: &str = "\u{e05c}";
/// Mind map tab (connected nodes).
pub const GRAPH: &str = "\u{eb58}";
pub const FLOW_ARROW: &str = "\u{e6ec}";
/// Space inspector tab (share of disk).
pub const CHART_PIE_SLICE: &str = "\u{e15a}";
/// Fast mode toggle (`ph-lightning`).
pub const LIGHTNING: &str = "\u{e2de}";
pub const ROCKET_LAUNCH: &str = "\u{e3fe}";
