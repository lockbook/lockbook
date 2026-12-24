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

/// True while the macOS window is in native full-screen mode (traffic lights hidden).
pub fn is_window_fullscreen(window: &impl HasWindowHandle) -> bool {
    use objc2_app_kit::NSWindowStyleMask;
    let Some(ns_window) = ns_window(window) else {
        return false;
    };
    ns_window.styleMask().contains(NSWindowStyleMask::FullScreen)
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

/// Read macOS `NSColor.controlAccentColor` resolved for both Aqua (light) and
/// Dark Aqua (dark) in sRGB. Must be called on the main thread.
pub fn system_accent_colors() -> Option<(egui::Color32, egui::Color32)> {
    use block2::RcBlock;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSColorSpace,
    };

    fn resolve(name: &objc2_app_kit::NSAppearanceName) -> Option<egui::Color32> {
        let appearance = NSAppearance::appearanceNamed(name)?;
        let out = std::rc::Rc::new(Cell::new(None::<egui::Color32>));
        let out_clone = out.clone();
        let block = RcBlock::new(move || unsafe {
            let accent = NSColor::controlAccentColor();
            let srgb = NSColorSpace::sRGBColorSpace();
            let Some(c) = accent.colorUsingColorSpace(&srgb) else {
                return;
            };
            let r = (c.redComponent().clamp(0.0, 1.0) * 255.0).round() as u8;
            let g = (c.greenComponent().clamp(0.0, 1.0) * 255.0).round() as u8;
            let b = (c.blueComponent().clamp(0.0, 1.0) * 255.0).round() as u8;
            out_clone.set(Some(egui::Color32::from_rgb(r, g, b)));
        });
        unsafe {
            appearance.performAsCurrentDrawingAppearance(&block);
        }
        out.get()
    }

    let light = unsafe { resolve(NSAppearanceNameAqua) }?;
    let dark = unsafe { resolve(NSAppearanceNameDarkAqua) }?;
    Some((light, dark))
}

static ACCENT_OBSERVER_ONCE: Once = Once::new();

/// Observe `NSSystemColorsDidChangeNotification` so changing macOS System Settings →
/// Appearance → Accent Color wakes the event loop and updates the UI live.
pub fn install_system_accent_observer(wake: impl Fn() + Send + Sync + 'static) {
    use block2::RcBlock;
    use objc2_app_kit::NSSystemColorsDidChangeNotification;
    use objc2_foundation::{NSNotification, NSNotificationCenter};

    ACCENT_OBSERVER_ONCE.call_once(|| unsafe {
        let center = NSNotificationCenter::defaultCenter();
        let block = RcBlock::new(move |_notif: std::ptr::NonNull<NSNotification>| {
            wake();
        });
        // Retained for process lifetime by NSNotificationCenter.
        let observer = center.addObserverForName_object_queue_usingBlock(
            Some(NSSystemColorsDidChangeNotification),
            None,
            None,
            &block,
        );
        std::mem::forget(observer);
    });
}

/// An external macOS `NSTextInputClient` text commit delivered outside `keyDown:`
/// (Emoji & Symbols picker, Dictation, Press-and-Hold accent click, Voice Control).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacosImeInsert {
    /// Leading Unicode scalar characters to delete before inserting `text`
    /// (e.g. Press-and-Hold replacing `'e'` with `'é'` or Dictation revising a
    /// committed word via a non-empty `replacementRange`).
    pub backspaces: usize,
    pub text: String,
}

/// Read-only snapshot of the focused editor's UTF-16 selection, active marked
/// (preedit) range, and nearby text for macOS `NSTextInputClient`
/// (`selectedRange`, `markedRange`, `attributedSubstringForProposedRange:`,
/// `setMarkedText:selectedRange:replacementRange:`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacosImeSnapshot {
    pub selected_start: usize,
    pub selected_len: usize,
    /// Document-relative UTF-16 `(start, len)` of active uncommitted preedit text.
    pub marked_range: Option<(usize, usize)>,
    pub window_start: usize,
    pub window_text: String,
}

impl MacosImeSnapshot {
    /// Build a snapshot covering up to ~2 KiB before and after `[lo_byte, hi_byte]`.
    pub fn from_utf8_text(text: &str, lo_byte: usize, hi_byte: usize) -> Self {
        Self::from_utf8_text_with_marked(text, lo_byte, hi_byte, None)
    }

    /// Build a snapshot covering `[lo_byte, hi_byte]` and optional active
    /// marked/preedit UTF-8 byte range `marked_bytes`.
    pub fn from_utf8_text_with_marked(
        text: &str, lo_byte: usize, hi_byte: usize, marked_bytes: Option<(usize, usize)>,
    ) -> Self {
        const WINDOW_BYTES: usize = 2048;
        let mut lo = lo_byte.min(text.len());
        while lo > 0 && !text.is_char_boundary(lo) {
            lo -= 1;
        }
        let mut hi = hi_byte.clamp(lo, text.len());
        while hi < text.len() && !text.is_char_boundary(hi) {
            hi += 1;
        }
        let marked = marked_bytes.and_then(|(mut m_lo, mut m_hi)| {
            m_lo = m_lo.min(text.len());
            while m_lo > 0 && !text.is_char_boundary(m_lo) {
                m_lo -= 1;
            }
            m_hi = m_hi.clamp(m_lo, text.len());
            while m_hi < text.len() && !text.is_char_boundary(m_hi) {
                m_hi += 1;
            }
            (m_hi > m_lo).then_some((m_lo, m_hi))
        });

        let focus_lo = marked.map_or(lo, |(m_lo, _)| lo.min(m_lo));
        let focus_hi = marked.map_or(hi, |(_, m_hi)| hi.max(m_hi));

        let mut win_lo = focus_lo.saturating_sub(WINDOW_BYTES);
        while win_lo > 0 && !text.is_char_boundary(win_lo) {
            win_lo -= 1;
        }
        let mut win_hi = (focus_hi + WINDOW_BYTES).min(text.len());
        while win_hi < text.len() && !text.is_char_boundary(win_hi) {
            win_hi += 1;
        }

        let window_start = text[..win_lo].encode_utf16().count();
        let selected_start = window_start + text[win_lo..lo].encode_utf16().count();
        let selected_len = text[lo..hi].encode_utf16().count();
        let marked_range = marked.map(|(m_lo, m_hi)| {
            let m_start = window_start + text[win_lo..m_lo].encode_utf16().count();
            let m_len = text[m_lo..m_hi].encode_utf16().count();
            (m_start, m_len)
        });
        Self {
            selected_start,
            selected_len,
            marked_range,
            window_start,
            window_text: text[win_lo..win_hi].to_string(),
        }
    }

    /// Slice `window_text` to the UTF-16 range requested by AppKit, snapping safely
    /// to scalar boundaries so astral characters (emoji) never split a surrogate pair.
    fn slice_utf16(&self, location: usize, length: usize) -> Option<(NSRange, &str)> {
        if location == NSNotFound as usize {
            return None;
        }
        let prop_end = location.saturating_add(length);
        let window_u16_len = self.window_text.encode_utf16().count();
        let window_end = self.window_start.saturating_add(window_u16_len);

        // If the requested range lies completely outside our cached window, return None.
        if prop_end < self.window_start || location > window_end {
            return None;
        }

        let req_start = location.max(self.window_start).min(window_end);
        let req_end = prop_end.max(req_start).min(window_end);

        let mut u16_pos = self.window_start;
        let mut byte_start = self.window_text.len();
        let mut actual_start = window_end;
        let mut found_start = false;
        let mut byte_end = 0;
        let mut actual_end = self.window_start;

        for (idx, ch) in self.window_text.char_indices() {
            if !found_start && u16_pos >= req_start {
                byte_start = idx;
                actual_start = u16_pos;
                found_start = true;
            }
            let next_u16 = u16_pos + ch.len_utf16();
            if next_u16 <= req_end {
                byte_end = idx + ch.len_utf8();
                actual_end = next_u16;
            }
            u16_pos = next_u16;
        }
        if !found_start {
            byte_start = self.window_text.len();
            actual_start = window_end;
        }
        if byte_end < byte_start {
            byte_end = byte_start;
            actual_end = actual_start;
        }

        Some((
            NSRange { location: actual_start, length: actual_end.saturating_sub(actual_start) },
            &self.window_text[byte_start..byte_end],
        ))
    }
}

static IME_ALLOWED: AtomicBool = AtomicBool::new(false);
static IME_SNAPSHOT: Mutex<Option<MacosImeSnapshot>> = Mutex::new(None);
static PENDING_PRE_IME_DELETES: Mutex<usize> = Mutex::new(0);
static PENDING_IME_INSERTS: Mutex<Vec<MacosImeInsert>> = Mutex::new(Vec::new());
static WAKE_IME: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static ORIG_KEY_DOWN: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_INSERT_TEXT: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_MARKED_TEXT: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_MARKED_RANGE: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_FLAGS_CHANGED: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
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
    if !allowed {
        if let Ok(mut snap) = IME_SNAPSHOT.lock() {
            *snap = None;
        }
    }
}

/// Publish the focused editor's UTF-16 selection, marked range, and surrounding
/// text window so AppKit's `selectedRange`, `markedRange`, and
/// `attributedSubstringForProposedRange:` answer accurately.
pub fn set_ime_text_snapshot(snapshot: Option<MacosImeSnapshot>) {
    if let Ok(mut slot) = IME_SNAPSHOT.lock() {
        *slot = snapshot;
    }
}

/// Drain leading Unicode scalar deletions queued by `setMarkedText:selectedRange:replacementRange:`
/// (e.g. macOS Dictation revising an already-committed word). Must be applied
/// ahead of `raw_input.events` so the replaced characters are removed before
/// the incoming `ImeEvent::Preedit` lands.
pub fn take_pending_pre_ime_deletes() -> usize {
    PENDING_PRE_IME_DELETES
        .lock()
        .map(|mut n| std::mem::take(&mut *n))
        .unwrap_or(0)
}

/// Drain external macOS `insertText:replacementRange:` commits queued since last frame.
pub fn take_pending_ime_inserts() -> Vec<MacosImeInsert> {
    PENDING_IME_INSERTS
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Compute the document-relative UTF-16 `markedRange` given winit's live AppKit
/// marked length and the latest editor snapshot.
fn resolve_marked_range(live_marked_len: usize, snap: Option<&MacosImeSnapshot>) -> NSRange {
    if live_marked_len == 0 {
        return NSRange { location: NSNotFound as usize, length: 0 };
    }
    let start = match snap {
        Some(s) => s.marked_range.map_or(s.selected_start, |(m_start, _)| m_start),
        None => 0,
    };
    NSRange { location: start, length: live_marked_len }
}

/// Compute the document-relative UTF-16 `selectedRange` consistent with
/// [`resolve_marked_range`] even in the synchronous window after `setMarkedText`
/// before the next frame paints.
fn resolve_selected_range(
    ime_allowed: bool, live_marked_len: usize, snap: Option<&MacosImeSnapshot>,
) -> NSRange {
    if !ime_allowed {
        return NSRange { location: NSNotFound as usize, length: 0 };
    }
    let Some(snap) = snap else {
        return NSRange { location: live_marked_len, length: 0 };
    };
    if live_marked_len > 0 {
        let start = snap.marked_range.map_or(snap.selected_start, |(m_start, _)| m_start);
        return NSRange { location: start.saturating_add(live_marked_len), length: 0 };
    }
    NSRange { location: snap.selected_start, length: snap.selected_len }
}

/// Compute exact Unicode scalar (`char`) count to delete for a non-empty AppKit
/// `replacementRange` when no marked range is currently active. Uses the UTF-16
/// snapshot when available so surrogate pairs (emoji) delete the exact number
/// of scalars rather than UTF-16 code units.
fn resolve_replacement_deletes(
    snap: Option<&MacosImeSnapshot>, has_marked: bool, replacement_location: usize,
    replacement_length: usize,
) -> usize {
    if has_marked || replacement_location == NSNotFound as usize || replacement_length == 0 {
        return 0;
    }
    if let Some((_, slice)) = snap.and_then(|s| s.slice_utf16(replacement_location, replacement_length))
    {
        if !slice.is_empty() {
            return slice.chars().count().min(256);
        }
    }
    replacement_length.min(64)
}

/// Pure filter/normalization for external `insertText:replacementRange:` deliveries
/// arriving outside `keyDown:`.
fn filter_external_ime_insert(
    text: String, has_marked: bool, replacement_location: usize, replacement_length: usize,
    snap: Option<&MacosImeSnapshot>,
) -> Option<MacosImeInsert> {
    if text.is_empty() {
        return None;
    }
    let text = if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    };
    let is_control = text
        .chars()
        .next()
        .is_some_and(|c| c.is_control() && !matches!(c, '\n' | '\t'));
    if is_control {
        return None;
    }
    let backspaces =
        resolve_replacement_deletes(snap, has_marked, replacement_location, replacement_length);
    Some(MacosImeInsert { backspaces, text })
}

type KeyDownImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject);
type InsertTextImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, NSRange);
type SetMarkedTextImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, NSRange, NSRange);
type MarkedRangeImp = unsafe extern "C" fn(*mut AnyObject, Sel) -> NSRange;
type SelectedRangeImp = unsafe extern "C" fn(*mut AnyObject, Sel) -> NSRange;
type AttrSubstringImp = unsafe extern "C" fn(
    *mut AnyObject,
    Sel,
    NSRange,
    *mut NSRange,
) -> *mut objc2_foundation::NSAttributedString;
type FlagsChangedImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject);

unsafe fn live_marked_len(this: *mut AnyObject) -> usize {
    let orig = ORIG_MARKED_RANGE.load(Ordering::Acquire);
    if orig.is_null() {
        return 0;
    }
    let f: MarkedRangeImp = unsafe { std::mem::transmute(orig) };
    let r = unsafe { f(this, sel!(markedRange)) };
    if r.location == NSNotFound as usize { 0 } else { r.length }
}

unsafe extern "C" fn swizzled_marked_range(this: *mut AnyObject, _cmd: Sel) -> NSRange {
    let live_len = unsafe { live_marked_len(this) };
    let guard = IME_SNAPSHOT.lock().ok();
    resolve_marked_range(live_len, guard.as_deref().and_then(Option::as_ref))
}

unsafe extern "C" fn swizzled_selected_range(this: *mut AnyObject, _cmd: Sel) -> NSRange {
    let allowed = IME_ALLOWED.load(Ordering::Relaxed);
    let live_len = if allowed { unsafe { live_marked_len(this) } } else { 0 };
    let guard = IME_SNAPSHOT.lock().ok();
    resolve_selected_range(allowed, live_len, guard.as_deref().and_then(Option::as_ref))
}

unsafe extern "C" fn swizzled_attributed_substring(
    _this: *mut AnyObject, _cmd: Sel, proposed_range: NSRange, actual_range: *mut NSRange,
) -> *mut objc2_foundation::NSAttributedString {
    use objc2::ClassType;
    use objc2_foundation::NSAttributedString;

    if !IME_ALLOWED.load(Ordering::Relaxed) {
        return std::ptr::null_mut();
    }
    let sliced = IME_SNAPSHOT.lock().ok().and_then(|guard| {
        let snap = guard.as_ref()?;
        let (actual, text) = snap.slice_utf16(proposed_range.location, proposed_range.length)?;
        Some((actual, text.to_string()))
    });
    let Some((actual, text)) = sliced else {
        return std::ptr::null_mut();
    };
    if !actual_range.is_null() {
        unsafe { *actual_range = actual };
    }
    let ns_str = NSString::from_str(&text);
    let attr = NSAttributedString::initWithString(NSAttributedString::alloc(), &ns_str);
    Retained::autorelease_return(attr)
}

/// True when a `flagsChanged:` event is a bare Shift press or release (no Cmd/Opt/Ctrl),
/// which CJK input methods use to switch input language.
fn is_bare_shift_flags_event(key_code: u16, device_indep_flags: usize) -> bool {
    const SHIFT_LEFT: u16 = 56;
    const SHIFT_RIGHT: u16 = 60;
    const SHIFT_FLAG: usize = objc2_app_kit::NSEventModifierFlags::NSEventModifierFlagShift.0;
    let is_shift_key = key_code == SHIFT_LEFT || key_code == SHIFT_RIGHT;
    let only_shift_or_none = (device_indep_flags & !SHIFT_FLAG) == 0;
    is_shift_key && only_shift_or_none
}

unsafe extern "C" fn swizzled_flags_changed(
    this: *mut AnyObject, cmd: Sel, event: *mut AnyObject,
) {
    use objc2_app_kit::NSEventModifierFlags;
    if !event.is_null() && IME_ALLOWED.load(Ordering::Relaxed) {
        let key_code: u16 = unsafe { msg_send![event, keyCode] };
        let flags: NSEventModifierFlags = unsafe { msg_send![event, modifierFlags] };
        let indep = flags.0 & NSEventModifierFlags::NSEventModifierFlagDeviceIndependentFlagsMask.0;
        if is_bare_shift_flags_event(key_code, indep) {
            let input_ctx: *mut AnyObject = unsafe { msg_send![this, inputContext] };
            if !input_ctx.is_null() {
                let _: objc2::runtime::Bool = unsafe { msg_send![input_ctx, handleEvent: event] };
            }
        }
    }
    let orig = ORIG_FLAGS_CHANGED.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: FlagsChangedImp = unsafe { std::mem::transmute(orig) };
        unsafe { f(this, cmd, event) };
    }
}

unsafe extern "C" fn swizzled_key_down(this: *mut AnyObject, cmd: Sel, event: *mut AnyObject) {
    KEY_DOWN_DEPTH.with(|d| d.set(d.get().saturating_add(1)));
    let _guard = KeyDownDepthGuard;
    let orig = ORIG_KEY_DOWN.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: KeyDownImp = unsafe { std::mem::transmute(orig) };
        unsafe { f(this, cmd, event) };
    }
}

unsafe extern "C" fn swizzled_set_marked_text(
    this: *mut AnyObject, cmd: Sel, string: *mut AnyObject, selected_range: NSRange,
    replacement_range: NSRange,
) {
    if IME_ALLOWED.load(Ordering::Relaxed)
        && replacement_range.location != NSNotFound as usize
        && replacement_range.length > 0
    {
        let has_marked: bool = unsafe { msg_send![this, hasMarkedText] };
        if !has_marked {
            let deletes = if let Ok(mut guard) = IME_SNAPSHOT.lock() {
                let d = resolve_replacement_deletes(
                    guard.as_ref(),
                    false,
                    replacement_range.location,
                    replacement_range.length,
                );
                // Anchor the upcoming marked range at `replacement_range.location` so
                // immediate synchronous `markedRange`/`selectedRange` queries before
                // the next frame paints agree with the revised position.
                if d > 0 {
                    if let Some(snap) = guard.as_mut() {
                        snap.marked_range = Some((replacement_range.location, 0));
                    }
                }
                d
            } else {
                replacement_range.length.min(64)
            };
            if deletes > 0 {
                if let Ok(mut pending) = PENDING_PRE_IME_DELETES.lock() {
                    *pending = pending.saturating_add(deletes);
                }
            }
        }
    }

    let orig = ORIG_SET_MARKED_TEXT.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: SetMarkedTextImp = unsafe { std::mem::transmute(orig) };
        unsafe { f(this, cmd, string, selected_range, replacement_range) };
    }

    // Asynchronous `setMarkedText` outside `keyDown:` (macOS Dictation live preview):
    // wake the event loop so the preedit paints immediately.
    if KEY_DOWN_DEPTH.with(|d| d.get() == 0) {
        if let Some(wake) = WAKE_IME.get() {
            wake();
        }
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

    let insert = {
        let guard = IME_SNAPSHOT.lock().ok();
        filter_external_ime_insert(
            text,
            has_marked,
            replacement_range.location,
            replacement_range.length,
            guard.as_deref().and_then(Option::as_ref),
        )
    };
    if let Some(insert) = insert {
        if let Ok(mut q) = PENDING_IME_INSERTS.lock() {
            q.push(insert);
        }
        if let Some(wake) = WAKE_IME.get() {
            wake();
        }
    }
}

/// Patch `WinitView`'s `NSTextInputClient` methods once per process so macOS Emoji
/// Picker, Dictation (live preedit, word revisions, spacing/capitalization),
/// Press-and-Hold, and CJK Shift-switch reach egui cleanly.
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

        let set_marked_method = objc2::ffi::class_getInstanceMethod(
            cls,
            sel!(setMarkedText:selectedRange:replacementRange:).as_ptr(),
        );
        if !set_marked_method.is_null() {
            let orig_sm = objc2::ffi::method_setImplementation(
                set_marked_method,
                Some(std::mem::transmute::<SetMarkedTextImp, unsafe extern "C" fn()>(
                    swizzled_set_marked_text,
                )),
            );
            ORIG_SET_MARKED_TEXT.store(
                orig_sm.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                Ordering::Release,
            );
        }

        let marked_method =
            objc2::ffi::class_getInstanceMethod(cls, sel!(markedRange).as_ptr());
        if !marked_method.is_null() {
            let orig_mr = objc2::ffi::method_setImplementation(
                marked_method,
                Some(std::mem::transmute::<MarkedRangeImp, unsafe extern "C" fn()>(
                    swizzled_marked_range,
                )),
            );
            ORIG_MARKED_RANGE.store(
                orig_mr.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                Ordering::Release,
            );
        }

        let selected_method =
            objc2::ffi::class_getInstanceMethod(cls, sel!(selectedRange).as_ptr());
        if !selected_method.is_null() {
            objc2::ffi::method_setImplementation(
                selected_method,
                Some(std::mem::transmute::<SelectedRangeImp, unsafe extern "C" fn()>(
                    swizzled_selected_range,
                )),
            );
        }

        let attr_sub_method = objc2::ffi::class_getInstanceMethod(
            cls,
            sel!(attributedSubstringForProposedRange:actualRange:).as_ptr(),
        );
        if !attr_sub_method.is_null() {
            objc2::ffi::method_setImplementation(
                attr_sub_method,
                Some(std::mem::transmute::<AttrSubstringImp, unsafe extern "C" fn()>(
                    swizzled_attributed_substring,
                )),
            );
        }

        let flags_method =
            objc2::ffi::class_getInstanceMethod(cls, sel!(flagsChanged:).as_ptr());
        if !flags_method.is_null() {
            let orig_fc = objc2::ffi::method_setImplementation(
                flags_method,
                Some(std::mem::transmute::<FlagsChangedImp, unsafe extern "C" fn()>(
                    swizzled_flags_changed,
                )),
            );
            ORIG_FLAGS_CHANGED.store(
                orig_fc.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                Ordering::Release,
            );
        }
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
            filter_external_ime_insert("🚀".into(), false, nf, 0, None),
            Some(MacosImeInsert { backspaces: 0, text: "🚀".into() })
        );
        assert_eq!(
            filter_external_ime_insert("👨‍👩‍👧‍👦".into(), false, nf, 0, None),
            Some(MacosImeInsert { backspaces: 0, text: "👨‍👩‍👧‍👦".into() })
        );
        assert_eq!(
            filter_external_ime_insert("Hello from dictation".into(), true, nf, 0, None),
            Some(MacosImeInsert { backspaces: 0, text: "Hello from dictation".into() })
        );
        assert_eq!(
            filter_external_ime_insert("\n".into(), false, nf, 0, None),
            Some(MacosImeInsert { backspaces: 0, text: "\n".into() })
        );
        assert_eq!(
            filter_external_ime_insert("\r\n".into(), false, nf, 0, None),
            Some(MacosImeInsert { backspaces: 0, text: "\n".into() })
        );
        assert_eq!(filter_external_ime_insert("\x1b".into(), false, nf, 0, None), None);
        assert_eq!(filter_external_ime_insert(String::new(), false, nf, 0, None), None);
        // Press-and-Hold replacing the typed base char when no marked range exists.
        assert_eq!(
            filter_external_ime_insert("é".into(), false, 0, 1, None),
            Some(MacosImeInsert { backspaces: 1, text: "é".into() })
        );
        // Marked text was already unmarked via `unmarkText`, so no extra backspaces.
        assert_eq!(
            filter_external_ime_insert("é".into(), true, 0, 1, None),
            Some(MacosImeInsert { backspaces: 0, text: "é".into() })
        );
    }

    #[test]
    fn ime_snapshot_slices_utf16_around_ascii_and_surrogate_pairs() {
        // "Hi 🚀 world": 'H'(1) 'i'(1) ' '(1) '🚀'(2) ' '(1) 'w'(1) 'o'(1) 'r'(1) 'l'(1) 'd'(1) = 11 UTF-16 units
        let text = "Hi 🚀 world";
        let world_byte = text.find("world").unwrap();
        let snap = MacosImeSnapshot::from_utf8_text(text, world_byte, text.len());
        assert_eq!(snap.selected_start, 6);
        assert_eq!(snap.selected_len, 5);
        assert_eq!(snap.marked_range, None);

        // Full prefix before caret (what Dictation queries for spacing/capitals).
        let (r, s) = snap.slice_utf16(0, 6).unwrap();
        assert_eq!((r.location, r.length), (0, 6));
        assert_eq!(s, "Hi 🚀 ");

        // Mid-surrogate-pair boundary snaps cleanly without panicking.
        let (r, s) = snap.slice_utf16(4, 3).unwrap();
        assert_eq!(s, " w");
        assert_eq!((r.location, r.length), (5, 2));

        // NSNotFound returns None.
        assert!(snap.slice_utf16(NSNotFound as usize, 1).is_none());
    }

    #[test]
    fn marked_and_selected_ranges_agree_mid_document_with_and_without_emoji() {
        let nf = NSNotFound as usize;

        // No marked text: markedRange is NSNotFound, selectedRange falls back to {0, 0} when
        // IME is allowed but snapshot hasn't published yet (e.g. first frame or password field).
        assert_eq!(resolve_marked_range(0, None), NSRange { location: nf, length: 0 });
        assert_eq!(resolve_selected_range(true, 0, None), NSRange { location: 0, length: 0 });
        assert_eq!(resolve_selected_range(false, 0, None), NSRange { location: nf, length: 0 });

        // Existing text "Hi 🚀 " (6 UTF-16 units), caret at end, no marked text yet.
        let existing = "Hi 🚀 ";
        let before = MacosImeSnapshot::from_utf8_text(existing, existing.len(), existing.len());
        assert_eq!(before.selected_start, 6);
        assert_eq!(resolve_marked_range(0, Some(&before)), NSRange { location: nf, length: 0 });
        assert_eq!(
            resolve_selected_range(true, 0, Some(&before)),
            NSRange { location: 6, length: 0 }
        );

        // Synchronous window right after setMarkedText("hello") before frame renders:
        // live_len = 5 anchors at snap.selected_start (6), selectedRange advances to 11.
        assert_eq!(resolve_marked_range(5, Some(&before)), NSRange { location: 6, length: 5 });
        assert_eq!(
            resolve_selected_range(true, 5, Some(&before)),
            NSRange { location: 11, length: 0 }
        );

        // After frame renders "Hi 🚀 hello" with active marked range covering "hello":
        let with_marked = "Hi 🚀 hello";
        let m_start = with_marked.find("hello").unwrap();
        let after = MacosImeSnapshot::from_utf8_text_with_marked(
            with_marked,
            with_marked.len(),
            with_marked.len(),
            Some((m_start, with_marked.len())),
        );
        assert_eq!(after.marked_range, Some((6, 5)));
        assert_eq!(after.selected_start, 11);
        assert_eq!(resolve_marked_range(5, Some(&after)), NSRange { location: 6, length: 5 });
        assert_eq!(
            resolve_selected_range(true, 5, Some(&after)),
            NSRange { location: 11, length: 0 }
        );

        // Live preedit grows synchronously from "hello" (5) -> "hello world" (11) before render:
        assert_eq!(resolve_marked_range(11, Some(&after)), NSRange { location: 6, length: 11 });
        assert_eq!(
            resolve_selected_range(true, 11, Some(&after)),
            NSRange { location: 17, length: 0 }
        );
    }

    #[test]
    fn replacement_deletes_count_scalars_across_surrogate_pairs_and_words() {
        // "Hi 🚀 their": 'H'(0) 'i'(1) ' '(2) '🚀'(3..5) ' '(5) 't'(6)..'r'(10)
        let text = "Hi 🚀 their";
        let snap = MacosImeSnapshot::from_utf8_text(text, text.len(), text.len());

        // Dictation revising "their" (UTF-16 range 6..11 -> 5 scalars).
        assert_eq!(resolve_replacement_deletes(Some(&snap), false, 6, 5), 5);
        // Replacing across an emoji surrogate pair: "🚀 their" is 8 UTF-16 units but 7 scalars!
        assert_eq!(resolve_replacement_deletes(Some(&snap), false, 3, 8), 7);
        // Replacing just "🚀" (2 UTF-16 units) deletes 1 scalar, NOT 2!
        assert_eq!(resolve_replacement_deletes(Some(&snap), false, 3, 2), 1);
        // Replacing a ZWJ emoji family (11 UTF-16 units, 7 Unicode scalars):
        let family = "Hi 👨‍👩‍👧‍👦";
        let fam_snap = MacosImeSnapshot::from_utf8_text(family, family.len(), family.len());
        let fam_u16 = "👨‍👩‍👧‍👦".encode_utf16().count();
        assert_eq!(fam_u16, 11);
        assert_eq!(resolve_replacement_deletes(Some(&fam_snap), false, 3, fam_u16), 7);

        // insertText outside keyDown with non-empty replacementRange uses snapshot count.
        assert_eq!(
            filter_external_ime_insert("there".into(), false, 6, 5, Some(&snap)),
            Some(MacosImeInsert { backspaces: 5, text: "there".into() })
        );
        assert_eq!(
            filter_external_ime_insert("🎉".into(), false, 3, 2, Some(&snap)),
            Some(MacosImeInsert { backspaces: 1, text: "🎉".into() })
        );
        // Already marked -> no extra backspaces.
        assert_eq!(resolve_replacement_deletes(Some(&snap), true, 6, 5), 0);
    }

    #[test]
    fn bare_shift_detection_matches_only_unmodified_shift() {
        let shift = objc2_app_kit::NSEventModifierFlags::NSEventModifierFlagShift.0;
        let cmd = objc2_app_kit::NSEventModifierFlags::NSEventModifierFlagCommand.0;
        assert!(is_bare_shift_flags_event(56, shift));
        assert!(is_bare_shift_flags_event(60, 0));
        assert!(!is_bare_shift_flags_event(56, shift | cmd));
        assert!(!is_bare_shift_flags_event(55, shift)); // Cmd keycode
    }
}
