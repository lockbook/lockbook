//! Native macOS menu bar and AppKit termination hook for `clients/desktop`.
//!
//! Replaces winit's minimal single-menu stub with standard `Lockbook`, `File`,
//! `Edit`, `View`, `Window`, and `Help` menus, and routes both `⌘Q` and Dock /
//! system Quit (`applicationShouldTerminate:`) through the shell's dirty-tab
//! save flush before exiting.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, Sel};
use objc2::{ClassType, DeclaredClass, declare_class, msg_send, msg_send_id, mutability, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSString};

use crate::shell::commands::{CommandId, KeyChord, Keymap};

/// High-level commands delivered from the macOS menu bar to the host loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(isize)]
pub enum MenuCommand {
    OpenSettings = 1,
    OpenShortcuts = 2,
    Quit = 3,
    QuitFromAppKit = 4,
    NewNote = 10,
    NewThread = 11,
    NewFolder = 12,
    NewDrawing = 13,
    SaveAll = 14,
    SyncNow = 15,
    Import = 16,
    Export = 17,
    ExportPdf = 18,
    CloseTabOrWindow = 19,
    Undo = 30,
    Redo = 31,
    Cut = 32,
    Copy = 33,
    Paste = 34,
    SelectAll = 35,
    CommandPalette = 40,
    Search = 41,
    ToggleSidebar = 42,
    ToggleOutline = 43,
    ToggleSource = 45,
    NavBack = 46,
    NavForward = 47,
}

impl MenuCommand {
    fn from_tag(tag: isize) -> Option<Self> {
        Some(match tag {
            1 => Self::OpenSettings,
            2 => Self::OpenShortcuts,
            3 => Self::Quit,
            4 => Self::QuitFromAppKit,
            10 => Self::NewNote,
            11 => Self::NewThread,
            12 => Self::NewFolder,
            13 => Self::NewDrawing,
            14 => Self::SaveAll,
            15 => Self::SyncNow,
            16 => Self::Import,
            17 => Self::Export,
            18 => Self::ExportPdf,
            19 => Self::CloseTabOrWindow,
            30 => Self::Undo,
            31 => Self::Redo,
            32 => Self::Cut,
            33 => Self::Copy,
            34 => Self::Paste,
            35 => Self::SelectAll,
            40 => Self::CommandPalette,
            41 => Self::Search,
            42 => Self::ToggleSidebar,
            43 => Self::ToggleOutline,
            45 => Self::ToggleSource,
            46 => Self::NavBack,
            47 => Self::NavForward,
            _ => return None,
        })
    }
}

static PENDING_MENU_COMMANDS: Mutex<Vec<MenuCommand>> = Mutex::new(Vec::new());
static WAKE_MENU: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static SHORTCUT_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);
static TERMINATE_HOOK_ONCE: Once = Once::new();

thread_local! {
    static MENU_TARGET: RefCell<Option<Retained<LbMenuTarget>>> = const { RefCell::new(None) };
    static BOUND_ITEMS: RefCell<Vec<(CommandId, Retained<NSMenuItem>)>> = const { RefCell::new(Vec::new()) };
    static LAST_KEYMAP: RefCell<Option<BTreeMap<CommandId, Option<KeyChord>>>> = const { RefCell::new(None) };
}

fn push_menu_command(cmd: MenuCommand) {
    if let Ok(mut q) = PENDING_MENU_COMMANDS.lock() {
        q.push(cmd);
    }
    if let Some(wake) = WAKE_MENU.get() {
        wake();
    }
}

/// Drain menu commands triggered since the previous frame.
pub fn take_pending_menu_commands() -> Vec<MenuCommand> {
    PENDING_MENU_COMMANDS
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// While Settings → Shortcuts is recording a chord, disable app menu items so
/// AppKit's `performKeyEquivalent:` lets the keystroke reach egui.
pub fn set_shortcut_capture_active(active: bool) {
    SHORTCUT_CAPTURE_ACTIVE.store(active, Ordering::Relaxed);
}

declare_class!(
    struct LbMenuTarget;

    unsafe impl ClassType for LbMenuTarget {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "LockbookDesktopMenuTarget";
    }

    impl DeclaredClass for LbMenuTarget {}

    unsafe impl LbMenuTarget {
        #[method(menuAction:)]
        fn menu_action(&self, sender: &NSMenuItem) {
            let tag = unsafe { sender.tag() };
            if let Some(cmd) = MenuCommand::from_tag(tag) {
                push_menu_command(cmd);
            }
        }

        #[method(validateMenuItem:)]
        fn validate_menu_item(&self, item: &NSMenuItem) -> Bool {
            let tag = unsafe { item.tag() };
            if tag == MenuCommand::Quit as isize {
                return Bool::YES;
            }
            if SHORTCUT_CAPTURE_ACTIVE.load(Ordering::Relaxed) {
                return Bool::NO;
            }
            Bool::YES
        }
    }
);

impl LbMenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send_id![super(this), init] }
    }
}

/// Convert a Lockbook [`KeyChord`] into an AppKit `(keyEquivalent, modifierMask)` pair.
fn chord_to_menu_equivalent(chord: &KeyChord) -> Option<(&'static str, NSEventModifierFlags)> {
    let key = match chord.key.as_str() {
        "A" => "a",
        "B" => "b",
        "C" => "c",
        "D" => "d",
        "E" => "e",
        "F" => "f",
        "G" => "g",
        "H" => "h",
        "I" => "i",
        "J" => "j",
        "K" => "k",
        "L" => "l",
        "M" => "m",
        "N" => "n",
        "O" => "o",
        "P" => "p",
        "Q" => "q",
        "R" => "r",
        "S" => "s",
        "T" => "t",
        "U" => "u",
        "V" => "v",
        "W" => "w",
        "X" => "x",
        "Y" => "y",
        "Z" => "z",
        "0" => "0",
        "1" => "1",
        "2" => "2",
        "3" => "3",
        "4" => "4",
        "5" => "5",
        "6" => "6",
        "7" => "7",
        "8" => "8",
        "9" => "9",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Backslash" => "\\",
        "OpenBracket" => "[",
        "CloseBracket" => "]",
        "Minus" => "-",
        "Equals" => "=",
        "Semicolon" => ";",
        "Quote" => "'",
        "Backtick" => "`",
        _ => return None,
    };
    let mut flags = NSEventModifierFlags::empty();
    if chord.cmd {
        flags |= NSEventModifierFlags::NSEventModifierFlagCommand;
    }
    if chord.shift {
        flags |= NSEventModifierFlags::NSEventModifierFlagShift;
    }
    if chord.alt {
        flags |= NSEventModifierFlags::NSEventModifierFlagOption;
    }
    // Menu bar key equivalents should always involve Command or Option so bare
    // typing keys (like `F2` or `Backspace`) are never stolen by the menu bar.
    if !flags.contains(NSEventModifierFlags::NSEventModifierFlagCommand)
        && !flags.contains(NSEventModifierFlags::NSEventModifierFlagOption)
    {
        return None;
    }
    Some((key, flags))
}

unsafe fn apply_chord_to_item(item: &NSMenuItem, chord: Option<KeyChord>) {
    if let Some((eq, mask)) = chord.as_ref().and_then(chord_to_menu_equivalent) {
        item.setKeyEquivalent(&NSString::from_str(eq));
        item.setKeyEquivalentModifierMask(mask);
    } else {
        item.setKeyEquivalent(&NSString::from_str(""));
        item.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
    }
}

/// Sync dynamic menu bar shortcuts with the user's persisted keymap overrides.
pub fn sync_menu_shortcuts(overrides: &BTreeMap<CommandId, Option<KeyChord>>) {
    let unchanged = LAST_KEYMAP.with(|last| last.borrow().as_ref() == Some(overrides));
    if unchanged {
        return;
    }
    let keymap = Keymap::with_overrides(overrides);
    BOUND_ITEMS.with(|items| {
        for (cmd_id, item) in items.borrow().iter() {
            unsafe { apply_chord_to_item(item, keymap.chord(*cmd_id)) };
        }
    });
    LAST_KEYMAP.with(|last| *last.borrow_mut() = Some(overrides.clone()));
}

unsafe fn make_action_item(
    mtm: MainThreadMarker, title: &str, key: &str, mask: NSEventModifierFlags,
    target: &LbMenuTarget, cmd: MenuCommand,
) -> Retained<NSMenuItem> {
    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
        mtm.alloc(),
        &NSString::from_str(title),
        Some(sel!(menuAction:)),
        &NSString::from_str(key),
    );
    item.setKeyEquivalentModifierMask(mask);
    item.setTarget(Some(target));
    item.setTag(cmd as isize);
    item
}

unsafe fn make_selector_item(
    mtm: MainThreadMarker, title: &str, action: Sel, key: &str, mask: NSEventModifierFlags,
) -> Retained<NSMenuItem> {
    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
        mtm.alloc(),
        &NSString::from_str(title),
        Some(action),
        &NSString::from_str(key),
    );
    item.setKeyEquivalentModifierMask(mask);
    item
}

unsafe fn add_submenu(mtm: MainThreadMarker, bar: &NSMenu, title: &str) -> Retained<NSMenu> {
    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
        mtm.alloc(),
        &NSString::from_str(title),
        None,
        &NSString::from_str(""),
    );
    let sub = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(title));
    item.setSubmenu(Some(&sub));
    bar.addItem(&item);
    sub
}

/// Install the native macOS menu bar and safe-quit termination hook.
/// Must be called on the main thread after window creation.
pub fn install_macos_menu(
    overrides: &BTreeMap<CommandId, Option<KeyChord>>, wake: impl Fn() + Send + Sync + 'static,
) {
    let _ = WAKE_MENU.set(Box::new(wake));
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let target = LbMenuTarget::new(mtm);
    let cmd_mask = NSEventModifierFlags::NSEventModifierFlagCommand;
    let cmd_shift = cmd_mask | NSEventModifierFlags::NSEventModifierFlagShift;
    let cmd_opt = cmd_mask | NSEventModifierFlags::NSEventModifierFlagOption;
    let cmd_ctrl = cmd_mask | NSEventModifierFlags::NSEventModifierFlagControl;
    let empty = NSEventModifierFlags::empty();

    let mut bound: Vec<(CommandId, Retained<NSMenuItem>)> = Vec::new();
    let keymap = Keymap::with_overrides(overrides);

    unsafe {
        let main_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("MainMenu"));

        // 1. Lockbook (Application) menu
        let app_menu = add_submenu(mtm, &main_menu, "Lockbook");
        app_menu.addItem(&make_selector_item(
            mtm,
            "About Lockbook",
            sel!(orderFrontStandardAboutPanel:),
            "",
            empty,
        ));
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let settings_item =
            make_action_item(mtm, "Settings…", ",", cmd_mask, &target, MenuCommand::OpenSettings);
        apply_chord_to_item(&settings_item, keymap.chord(CommandId::AppSettings));
        app_menu.addItem(&settings_item);
        bound.push((CommandId::AppSettings, settings_item));

        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let services_item = NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str("Services"),
            None,
            &NSString::from_str(""),
        );
        let services_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Services"));
        services_item.setSubmenu(Some(&services_menu));
        app_menu.addItem(&services_item);
        app.setServicesMenu(Some(&services_menu));

        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        app_menu.addItem(&make_selector_item(mtm, "Hide Lockbook", sel!(hide:), "h", cmd_mask));
        app_menu.addItem(&make_selector_item(
            mtm,
            "Hide Others",
            sel!(hideOtherApplications:),
            "h",
            cmd_opt,
        ));
        app_menu.addItem(&make_selector_item(
            mtm,
            "Show All",
            sel!(unhideAllApplications:),
            "",
            empty,
        ));
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        app_menu.addItem(&make_action_item(
            mtm,
            "Quit Lockbook",
            "q",
            cmd_mask,
            &target,
            MenuCommand::Quit,
        ));

        // 2. File menu
        let file_menu = add_submenu(mtm, &main_menu, "File");
        for (title, cmd_id, menu_cmd) in [
            ("New Note", CommandId::AppNewNote, MenuCommand::NewNote),
            ("New Thread", CommandId::AppNewThread, MenuCommand::NewThread),
            ("New Folder", CommandId::AppNewFolder, MenuCommand::NewFolder),
            ("New Drawing", CommandId::AppNewDrawing, MenuCommand::NewDrawing),
        ] {
            let item = make_action_item(mtm, title, "", empty, &target, menu_cmd);
            apply_chord_to_item(&item, keymap.chord(cmd_id));
            file_menu.addItem(&item);
            bound.push((cmd_id, item));
        }
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        for (title, cmd_id, menu_cmd) in [
            ("Save All", CommandId::AppSaveAll, MenuCommand::SaveAll),
            ("Sync Now", CommandId::AppSyncNow, MenuCommand::SyncNow),
        ] {
            let item = make_action_item(mtm, title, "", empty, &target, menu_cmd);
            apply_chord_to_item(&item, keymap.chord(cmd_id));
            file_menu.addItem(&item);
            bound.push((cmd_id, item));
        }
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        file_menu.addItem(&make_action_item(
            mtm,
            "Import Files…",
            "",
            empty,
            &target,
            MenuCommand::Import,
        ));
        file_menu.addItem(&make_action_item(
            mtm,
            "Export…",
            "",
            empty,
            &target,
            MenuCommand::Export,
        ));
        file_menu.addItem(&make_action_item(
            mtm,
            "Export as PDF…",
            "",
            empty,
            &target,
            MenuCommand::ExportPdf,
        ));
        file_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let close_item = make_action_item(
            mtm,
            "Close Tab",
            "w",
            cmd_mask,
            &target,
            MenuCommand::CloseTabOrWindow,
        );
        apply_chord_to_item(&close_item, keymap.chord(CommandId::TabClose));
        file_menu.addItem(&close_item);
        bound.push((CommandId::TabClose, close_item));

        // 3. Edit menu (macOS appends Start Dictation & Emoji & Symbols automatically)
        let edit_menu = add_submenu(mtm, &main_menu, "Edit");
        edit_menu.addItem(&make_action_item(mtm, "Undo", "z", cmd_mask, &target, MenuCommand::Undo));
        edit_menu.addItem(&make_action_item(
            mtm,
            "Redo",
            "z",
            cmd_shift,
            &target,
            MenuCommand::Redo,
        ));
        edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
        edit_menu.addItem(&make_action_item(mtm, "Cut", "x", cmd_mask, &target, MenuCommand::Cut));
        edit_menu.addItem(&make_action_item(mtm, "Copy", "c", cmd_mask, &target, MenuCommand::Copy));
        edit_menu.addItem(&make_action_item(
            mtm,
            "Paste",
            "v",
            cmd_mask,
            &target,
            MenuCommand::Paste,
        ));
        edit_menu.addItem(&make_action_item(
            mtm,
            "Select All",
            "a",
            cmd_mask,
            &target,
            MenuCommand::SelectAll,
        ));

        // 4. View menu
        let view_menu = add_submenu(mtm, &main_menu, "View");
        for (title, cmd_id, menu_cmd) in [
            ("Actions Palette…", CommandId::NavCommandPalette, MenuCommand::CommandPalette),
            ("Search Vault…", CommandId::NavSearch, MenuCommand::Search),
        ] {
            let item = make_action_item(mtm, title, "", empty, &target, menu_cmd);
            apply_chord_to_item(&item, keymap.chord(cmd_id));
            view_menu.addItem(&item);
            bound.push((cmd_id, item));
        }
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        for (title, cmd_id, menu_cmd) in [
            ("Toggle Sidebar", CommandId::ViewToggleSidebar, MenuCommand::ToggleSidebar),
            ("Toggle Outline", CommandId::ViewToggleOutline, MenuCommand::ToggleOutline),
            ("Toggle Markdown Source", CommandId::ViewToggleSource, MenuCommand::ToggleSource),
        ] {
            let item = make_action_item(mtm, title, "", empty, &target, menu_cmd);
            apply_chord_to_item(&item, keymap.chord(cmd_id));
            view_menu.addItem(&item);
            bound.push((cmd_id, item));
        }
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        for (title, cmd_id, menu_cmd) in [
            ("Back", CommandId::NavBack, MenuCommand::NavBack),
            ("Forward", CommandId::NavForward, MenuCommand::NavForward),
        ] {
            let item = make_action_item(mtm, title, "", empty, &target, menu_cmd);
            apply_chord_to_item(&item, keymap.chord(cmd_id));
            view_menu.addItem(&item);
            bound.push((cmd_id, item));
        }
        view_menu.addItem(&NSMenuItem::separatorItem(mtm));
        view_menu.addItem(&make_selector_item(
            mtm,
            "Enter Full Screen",
            sel!(toggleFullScreen:),
            "f",
            cmd_ctrl,
        ));

        // 5. Window menu (macOS adds Tile/Fill/Move and the live window list)
        let window_menu = add_submenu(mtm, &main_menu, "Window");
        window_menu.addItem(&make_selector_item(
            mtm,
            "Minimize",
            sel!(performMiniaturize:),
            "m",
            cmd_mask,
        ));
        window_menu.addItem(&make_selector_item(mtm, "Zoom", sel!(performZoom:), "", empty));
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        window_menu.addItem(&make_selector_item(
            mtm,
            "Bring All to Front",
            sel!(arrangeInFront:),
            "",
            empty,
        ));
        app.setWindowsMenu(Some(&window_menu));

        // 6. Help menu (macOS adds the native Help search field)
        let help_menu = add_submenu(mtm, &main_menu, "Help");
        help_menu.addItem(&make_action_item(
            mtm,
            "Actions Palette…",
            "",
            empty,
            &target,
            MenuCommand::CommandPalette,
        ));
        let shortcuts_item = make_action_item(
            mtm,
            "Keyboard Shortcuts",
            "",
            empty,
            &target,
            MenuCommand::OpenShortcuts,
        );
        apply_chord_to_item(&shortcuts_item, keymap.chord(CommandId::AppHelp));
        help_menu.addItem(&shortcuts_item);
        bound.push((CommandId::AppHelp, shortcuts_item));
        app.setHelpMenu(Some(&help_menu));

        app.setMainMenu(Some(&main_menu));
    }

    MENU_TARGET.with(|cell| *cell.borrow_mut() = Some(target));
    BOUND_ITEMS.with(|cell| *cell.borrow_mut() = bound);
    LAST_KEYMAP.with(|cell| *cell.borrow_mut() = Some(overrides.clone()));

    install_application_should_terminate_hook(mtm);
}

/// Reply to AppKit after a deferred `applicationShouldTerminate:` once dirty
/// tabs and window geometry have been flushed.
pub fn reply_application_should_terminate(allow: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    unsafe { app.replyToApplicationShouldTerminate(allow) };
}

type ShouldTerminateImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;

/// `NSApplicationTerminateReply::TerminateLater` (`2`): hold termination until
/// `replyToApplicationShouldTerminate:` fires after `saves_settled()`.
const NS_TERMINATE_LATER: usize = 2;

unsafe extern "C" fn app_should_terminate(
    _this: *mut AnyObject, _cmd: Sel, _sender: *mut AnyObject,
) -> usize {
    push_menu_command(MenuCommand::QuitFromAppKit);
    NS_TERMINATE_LATER
}

/// Hook `applicationShouldTerminate:` on winit's `NSApplicationDelegate` so
/// Dock right-click → Quit, `⌘Tab → Q`, and macOS logout also flush dirty tabs.
fn install_application_should_terminate_hook(mtm: MainThreadMarker) {
    TERMINATE_HOOK_ONCE.call_once(|| unsafe {
        let app = NSApplication::sharedApplication(mtm);
        let delegate: *mut AnyObject = msg_send![&*app, delegate];
        if delegate.is_null() {
            return;
        }
        let cls = objc2::ffi::object_getClass(delegate.cast());
        if cls.is_null() {
            return;
        }
        let sel = sel!(applicationShouldTerminate:).as_ptr();
        let imp: unsafe extern "C" fn() =
            std::mem::transmute::<ShouldTerminateImp, unsafe extern "C" fn()>(app_should_terminate);
        let existing = objc2::ffi::class_getInstanceMethod(cls, sel);
        if !existing.is_null() {
            objc2::ffi::method_setImplementation(existing, Some(imp));
        } else {
            // ObjC type encoding: NSUInteger (Q on 64-bit) (id, SEL, id) -> "Q@:@"
            let types = c"Q@:@";
            objc2::ffi::class_addMethod(cls as *mut _, sel, Some(imp), types.as_ptr());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_key_equivalents_map_command_chords_and_skip_bare_keys() {
        let (k, flags) = chord_to_menu_equivalent(&KeyChord::cmd("N")).unwrap();
        assert_eq!(k, "n");
        assert_eq!(flags, NSEventModifierFlags::NSEventModifierFlagCommand);

        let (k, flags) = chord_to_menu_equivalent(&KeyChord::cmd_shift("O")).unwrap();
        assert_eq!(k, "o");
        assert_eq!(
            flags,
            NSEventModifierFlags::NSEventModifierFlagCommand
                | NSEventModifierFlags::NSEventModifierFlagShift
        );

        let (k, _) = chord_to_menu_equivalent(&KeyChord::cmd("Comma")).unwrap();
        assert_eq!(k, ",");

        // Bare keys like F2 or Backspace must not become menu bar equivalents.
        assert!(chord_to_menu_equivalent(&KeyChord::bare("F2")).is_none());
        assert!(chord_to_menu_equivalent(&KeyChord::bare("Backspace")).is_none());
    }
}
