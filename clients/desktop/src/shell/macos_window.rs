//! macOS NSWindow tweaks for custom chrome under a transparent titlebar.

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSView, NSWindow};
use objc2_foundation::{NSNotFound, NSRange, NSString};

fn ns_window(window: &impl HasWindowHandle) -> Option<Retained<NSWindow>> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let ns_view_ptr = appkit.ns_view.as_ptr();
    if ns_view_ptr.is_null() {
        return None;
    }
    // SAFETY: host's AppKit handle is a live NSView on the main thread.
    unsafe {
        let view = Retained::retain(ns_view_ptr.cast::<NSView>())?;
        view.window()
    }
}

/// Turn off AppKit's automatic "drag anywhere in the titlebar band" behavior.
///
/// With `fullSizeContentView` + transparent titlebar, macOS still treats the
/// top strip as a window-move region even when tabs/toolbar paint there, which
/// races with tab reorder DnD. `isMovable = false` disables that path; free
/// chrome still moves the window via `performWindowDragWithEvent` (`StartDrag`).
///
/// Call once after the window exists (desktop host or eframe).
pub fn disable_automatic_titlebar_drag(window: &impl HasWindowHandle) {
    let Some(ns_window) = ns_window(window) else {
        return;
    };
    ns_window.setMovable(false);
    ns_window.setMovableByWindowBackground(false);
}

/// AppKit resets the titlebar container each layout — re-pin every frame.
pub fn pin_traffic_lights(window: &impl HasWindowHandle) {
    center_traffic_lights(window, crate::shell::titlebar::HEADER_H as f64);
}

/// Vertically center close / miniaturize / zoom in a `header_h`-tall band.
pub fn center_traffic_lights(window: &impl HasWindowHandle, header_h: f64) {
    use objc2_app_kit::{NSTitlebarSeparatorStyle, NSWindowButton, NSWindowStyleMask};
    use objc2_foundation::NSPoint;

    let Some(ns_window) = ns_window(window) else {
        return;
    };

    unsafe {
        if ns_window
            .styleMask()
            .contains(NSWindowStyleMask::FullScreen)
        {
            return;
        }
        ns_window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);

        let Some(close) = ns_window.standardWindowButton(NSWindowButton::NSWindowCloseButton)
        else {
            return;
        };
        let Some(titlebar_view) = close.superview() else {
            return;
        };
        // NSTitlebarContainerView — sibling of the content view, top of the theme frame.
        let Some(container) = titlebar_view.superview() else {
            return;
        };

        let win_h = ns_window.frame().size.height;
        if win_h <= 0.0 || header_h <= 0.0 {
            return;
        }

        container.setClipsToBounds(false);
        titlebar_view.setClipsToBounds(false);

        let mut container_f = container.frame();
        container_f.size.height = header_h;
        container_f.origin.y = win_h - header_h;
        if !rect_near(container.frame(), container_f) {
            log::debug!("traffic lights: container {:?} → {:?}", container.frame(), container_f);
            container.setFrame(container_f);
        }

        // Grow height so the lights are not clipped; keep AppKit's x/width so
        // the container does not eat hits across the whole titleband.
        let mut title_f = titlebar_view.frame();
        title_f.origin.y = 0.0;
        title_f.size.height = header_h;
        if !rect_near(titlebar_view.frame(), title_f) {
            titlebar_view.setFrame(title_f);
        }

        let close_f = close.frame();
        let close_h = close_f.size.height;
        if close_h <= 0.0 {
            return;
        }
        // Absolute origin (Electron): never add a window-coord delta onto
        // possibly-reset frames — that one-frame mismatch is a visible jump.
        let inset = (header_h - close_h) / 2.0;
        let base_x = close_f.origin.x;

        let buttons = [
            NSWindowButton::NSWindowCloseButton,
            NSWindowButton::NSWindowMiniaturizeButton,
            NSWindowButton::NSWindowZoomButton,
        ];
        for b in buttons {
            let Some(btn) = ns_window.standardWindowButton(b) else {
                continue;
            };
            let frame = btn.frame();
            let h = frame.size.height;
            if h <= 0.0 {
                continue;
            }
            // Unflipped: y=0 is the bottom of the (now HEADER_H-tall) titlebar
            // view. Centering pad from bottom == pad from top.
            let y = (header_h - h) / 2.0;
            let x = inset + (frame.origin.x - base_x);
            if (frame.origin.x - x).abs() < 0.25 && (frame.origin.y - y).abs() < 0.25 {
                continue;
            }
            log::debug!(
                "traffic lights: button {} ({:.1}, {:.1}) → ({:.1}, {:.1})",
                b.0,
                frame.origin.x,
                frame.origin.y,
                x,
                y
            );
            btn.setFrameOrigin(NSPoint::new(x, y));
        }
    }
}

fn rect_near(a: objc2_foundation::NSRect, b: objc2_foundation::NSRect) -> bool {
    (a.origin.x - b.origin.x).abs() < 0.25
        && (a.origin.y - b.origin.y).abs() < 0.25
        && (a.size.width - b.size.width).abs() < 0.25
        && (a.size.height - b.size.height).abs() < 0.25
}

/// `AppleActionOnDoubleClick` from global defaults (`Maximize` / `Minimize` /
/// `None` / `Fill`). `None` if unset — caller treats that as zoom.
fn apple_action_on_double_click() -> Option<String> {
    use objc2_foundation::{NSString, NSUserDefaults};

    // SAFETY: AppKit main thread; `standardUserDefaults` is process-global.
    unsafe {
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str("AppleActionOnDoubleClick");
        defaults.stringForKey(&key).map(|s| s.to_string())
    }
}

/// User's double-click interval (System Settings → Mouse / Trackpad).
pub fn double_click_interval_secs() -> f64 {
    // SAFETY: class method; AppKit main thread.
    unsafe { objc2_app_kit::NSEvent::doubleClickInterval() }.max(0.2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TitlebarDoubleClick {
    Zoom,
    Miniaturize,
    Ignore,
}

fn titlebar_double_click_action(pref: Option<&str>) -> TitlebarDoubleClick {
    match pref {
        Some("Minimize") => TitlebarDoubleClick::Miniaturize,
        Some("None") => TitlebarDoubleClick::Ignore,
        // `Maximize` is Settings “Zoom”; `Fill` (Sonoma+) ≈ zoom for 80/20.
        _ => TitlebarDoubleClick::Zoom,
    }
}

/// Run the system titlebar double-click action on this window.
pub fn perform_titlebar_double_click(window: &impl HasWindowHandle) {
    let Some(ns_window) = ns_window(window) else {
        return;
    };
    match titlebar_double_click_action(apple_action_on_double_click().as_deref()) {
        TitlebarDoubleClick::Miniaturize => unsafe { ns_window.performMiniaturize(None) },
        TitlebarDoubleClick::Ignore => {}
        TitlebarDoubleClick::Zoom => unsafe { ns_window.performZoom(None) },
    }
}

/// An open panel that takes files and folders together, as Finder's own Open does.
/// Call it off the UI thread: the panel runs modally on the main queue.
pub fn pick_files_and_folders() -> Option<Vec<std::path::PathBuf>> {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::MainThreadMarker;
    dispatch2::run_on_main(|_| {
        // SAFETY: `run_on_main` runs this on the main thread.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        unsafe {
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(true);
            if panel.runModal() != NSModalResponseOK {
                return None;
            }
            let urls = panel.URLs();
            Some(
                urls.iter()
                    .filter_map(|u| u.path())
                    .map(|p| std::path::PathBuf::from(p.to_string()))
                    .collect(),
            )
        }
    })
}

/// An external macOS `NSTextInputClient` text commit delivered outside `keyDown:`
/// (Emoji & Symbols picker, Dictation, Press-and-Hold accent click, Voice Control).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacosImeInsert {
    /// Leading characters to delete before inserting `text` (e.g. Press-and-Hold
    /// replacing a base `'e'` with `'é'` via a non-empty `replacementRange`).
    pub backspaces: usize,
    pub text: String,
}

static IME_ALLOWED: AtomicBool = AtomicBool::new(false);
static PENDING_IME_INSERTS: Mutex<Vec<MacosImeInsert>> = Mutex::new(Vec::new());
static WAKE_IME: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static ORIG_KEY_DOWN: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_INSERT_TEXT: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static SWIZZLE_ONCE: Once = Once::new();

thread_local! {
    /// Re-entrancy depth inside `WinitView::keyDown:` on the AppKit main thread.
    static KEY_DOWN_DEPTH: Cell<usize> = const { Cell::new(0) };
}

struct KeyDownDepthGuard;
impl Drop for KeyDownDepthGuard {
    fn drop(&mut self) {
        KEY_DOWN_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Mirror whether the focused egui widget currently accepts IME input.
pub fn set_ime_allowed_hint(allowed: bool) {
    IME_ALLOWED.store(allowed, Ordering::Relaxed);
}

/// Drain external macOS `insertText:replacementRange:` commits queued since last frame.
pub fn take_pending_ime_inserts() -> Vec<MacosImeInsert> {
    PENDING_IME_INSERTS
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Pure filter/normalization for external `insertText:replacementRange:` deliveries
/// arriving outside `keyDown:`.
fn filter_external_ime_insert(
    text: String, has_marked: bool, replacement_location: usize, replacement_length: usize,
) -> Option<MacosImeInsert> {
    if text.is_empty() {
        return None;
    }
    let is_control = text
        .chars()
        .next()
        .is_some_and(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'));
    if is_control {
        return None;
    }
    let backspaces = if !has_marked
        && replacement_location != NSNotFound as usize
        && replacement_length > 0
    {
        replacement_length.min(64)
    } else {
        0
    };
    Some(MacosImeInsert { backspaces, text })
}

type KeyDownImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject);
type InsertTextImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, NSRange);

unsafe extern "C" fn swizzled_key_down(this: *mut AnyObject, cmd: Sel, event: *mut AnyObject) {
    KEY_DOWN_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
    let _guard = KeyDownDepthGuard;
    let orig = ORIG_KEY_DOWN.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: KeyDownImp = unsafe { std::mem::transmute(orig) };
        unsafe { f(this, cmd, event) };
    }
}

unsafe extern "C" fn swizzled_insert_text(
    this: *mut AnyObject, cmd: Sel, string: *mut AnyObject, replacement_range: NSRange,
) {
    // Synchronous calls from `WinitView::keyDown:` -> `interpretKeyEvents:` stay on
    // winit's native path so normal typing and keyboard-driven CJK IME never double-insert.
    if KEY_DOWN_DEPTH.with(|d| d.get() > 0) {
        let orig = ORIG_INSERT_TEXT.load(Ordering::Acquire);
        if !orig.is_null() {
            let f: InsertTextImp = unsafe { std::mem::transmute(orig) };
            unsafe { f(this, cmd, string, replacement_range) };
        }
        return;
    }

    // Asynchronous AppKit text insertion outside `keyDown:` (macOS Emoji & Symbols
    // picker, Dictation, Press-and-Hold click, Voice Control, Services). winit 0.30.13
    // drops these whenever `hasMarkedText()` is false, and leaves `marked_text` stale
    // when `hasMarkedText()` is true because clearing only runs inside `keyDown:`.
    if string.is_null() || !IME_ALLOWED.load(Ordering::Relaxed) {
        return;
    }

    let text = unsafe {
        let is_attr: bool = msg_send![string, respondsToSelector: sel!(string)];
        let ns_str: *mut NSString =
            if is_attr { msg_send![string, string] } else { string.cast::<NSString>() };
        if ns_str.is_null() {
            return;
        }
        (&*ns_str).to_string()
    };

    let has_marked: bool = unsafe { msg_send![this, hasMarkedText] };
    if has_marked {
        // Clear winit's `marked_text`, tell `NSTextInputContext` to discard it, reset
        // `ime_state = Ground`, and queue `Ime::Preedit("")` before our commit lands.
        let _: () = unsafe { msg_send![this, unmarkText] };
    }

    if let Some(insert) = filter_external_ime_insert(
        text,
        has_marked,
        replacement_range.location,
        replacement_range.length,
    ) {
        if let Ok(mut q) = PENDING_IME_INSERTS.lock() {
            q.push(insert);
        }
        if let Some(wake) = WAKE_IME.get() {
            wake();
        }
    }
}

/// Patch `WinitView`'s `insertText:replacementRange:` once per process so macOS Emoji
/// Picker and Dictation commits (delivered outside `keyDown:`) reach egui cleanly.
pub fn install_macos_ime_bridge(
    window: &impl HasWindowHandle, wake: impl Fn() + Send + Sync + 'static,
) {
    let _ = WAKE_IME.set(Box::new(wake));
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    let ns_view_ptr = appkit.ns_view.as_ptr();
    if ns_view_ptr.is_null() {
        return;
    }

    SWIZZLE_ONCE.call_once(|| unsafe {
        let cls = objc2::ffi::object_getClass(ns_view_ptr.cast());
        if cls.is_null() {
            return;
        }
        let key_down_method =
            objc2::ffi::class_getInstanceMethod(cls, sel!(keyDown:).as_ptr());
        let insert_method = objc2::ffi::class_getInstanceMethod(
            cls,
            sel!(insertText:replacementRange:).as_ptr(),
        );
        if key_down_method.is_null() || insert_method.is_null() {
            return;
        }
        let orig_kd = objc2::ffi::method_setImplementation(
            key_down_method,
            Some(std::mem::transmute::<KeyDownImp, unsafe extern "C" fn()>(swizzled_key_down)),
        );
        ORIG_KEY_DOWN.store(
            orig_kd.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
            Ordering::Release,
        );

        let orig_it = objc2::ffi::method_setImplementation(
            insert_method,
            Some(std::mem::transmute::<InsertTextImp, unsafe extern "C" fn()>(
                swizzled_insert_text,
            )),
        );
        ORIG_INSERT_TEXT.store(
            orig_it.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
            Ordering::Release,
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_pref_maps() {
        assert_eq!(
            titlebar_double_click_action(Some("Minimize")),
            TitlebarDoubleClick::Miniaturize
        );
        assert_eq!(titlebar_double_click_action(Some("None")), TitlebarDoubleClick::Ignore);
        assert_eq!(titlebar_double_click_action(Some("Maximize")), TitlebarDoubleClick::Zoom);
        assert_eq!(titlebar_double_click_action(Some("Fill")), TitlebarDoubleClick::Zoom);
        assert_eq!(titlebar_double_click_action(None), TitlebarDoubleClick::Zoom);
    }

    #[test]
    fn external_ime_insert_filters_controls_and_preserves_emoji_dictation_and_accents() {
        let nf = NSNotFound as usize;
        assert_eq!(
            filter_external_ime_insert("🚀".into(), false, nf, 0),
            Some(MacosImeInsert { backspaces: 0, text: "🚀".into() })
        );
        assert_eq!(
            filter_external_ime_insert("👨‍👩‍👧‍👦".into(), false, nf, 0),
            Some(MacosImeInsert { backspaces: 0, text: "👨‍👩‍👧‍👦".into() })
        );
        assert_eq!(
            filter_external_ime_insert("Hello from dictation".into(), true, nf, 0),
            Some(MacosImeInsert { backspaces: 0, text: "Hello from dictation".into() })
        );
        assert_eq!(
            filter_external_ime_insert("\n".into(), false, nf, 0),
            Some(MacosImeInsert { backspaces: 0, text: "\n".into() })
        );
        assert_eq!(filter_external_ime_insert("\x1b".into(), false, nf, 0), None);
        assert_eq!(filter_external_ime_insert(String::new(), false, nf, 0), None);
        // Press-and-Hold replacing the typed base char when no marked range exists.
        assert_eq!(
            filter_external_ime_insert("é".into(), false, 0, 1),
            Some(MacosImeInsert { backspaces: 1, text: "é".into() })
        );
        // Marked text was already unmarked via `unmarkText`, so no extra backspaces.
        assert_eq!(
            filter_external_ime_insert("é".into(), true, 0, 1),
            Some(MacosImeInsert { backspaces: 0, text: "é".into() })
        );
    }
}
