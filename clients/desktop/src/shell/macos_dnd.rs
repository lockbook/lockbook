//! macOS native drag-and-drop bridge for `clients/desktop`:
//! - **Drag OUT to Finder / Mail / Desktop** via `NSDraggingSource` + `NSFilePromiseProvider`
//!   when a sidebar file/folder drag leaves the Lockbook window.
//! - **Drag IN non-file images and text** (from Safari, Chrome, Notes, Slack, etc.)
//!   by registering image/webarchive/string pasteboard types on `WinitView` while
//!   delegating `NSPasteboardTypeFileURL` drops to winit's existing handler.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use lb::Uuid;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{ClassType, DeclaredClass, declare_class, msg_send, msg_send_id, mutability, sel};
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSDragOperation, NSDraggingContext,
    NSDraggingItem, NSDraggingSession, NSDraggingSource, NSEvent, NSEventType,
    NSFilePromiseProvider, NSFilePromiseProviderDelegate, NSPasteboard, NSPasteboardType,
    NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    NSView, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSCopying, NSData, NSDictionary, NSError, NSOperationQueue,
    NSPoint, NSPropertyListMutabilityOptions, NSPropertyListSerialization, NSRect, NSSize,
    NSString, NSURL,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Metadata for a Lockbook file or folder being dragged out to macOS.
#[derive(Clone, Debug)]
pub struct DragOutFile {
    pub id: Uuid,
    pub name: String,
    pub is_folder: bool,
}

/// Non-file content dropped into the Lockbook window from another macOS app.
#[derive(Clone, Debug)]
pub enum MacosExternalDrop {
    Image { bytes: Vec<u8>, pos: egui::Pos2 },
    Text { text: String, pos: egui::Pos2 },
}

static PENDING_EXTERNAL_DROPS: Mutex<Vec<MacosExternalDrop>> = Mutex::new(Vec::new());
static WAKE_DND: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static ORIG_DRAGGING_ENTERED: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_DRAGGING_UPDATED: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_PERFORM_DRAG: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static DND_SWIZZLE_ONCE: Once = Once::new();

thread_local! {
    /// Keep the active `NSDraggingSource` alive for the duration of the drag session.
    static ACTIVE_DRAG_SOURCE: RefCell<Option<Retained<LbDragSource>>> = const { RefCell::new(None) };
    static EXPORT_QUEUE: RefCell<Option<Retained<NSOperationQueue>>> = const { RefCell::new(None) };
}

/// Drain non-file drops (images / text) delivered since the last frame.
pub fn take_pending_external_drops() -> Vec<MacosExternalDrop> {
    PENDING_EXTERNAL_DROPS
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

fn push_external_drop(drop: MacosExternalDrop) {
    if let Ok(mut q) = PENDING_EXTERNAL_DROPS.lock() {
        q.push(drop);
    }
    if let Some(wake) = WAKE_DND.get() {
        wake();
    }
}

fn ns_view(window: &impl HasWindowHandle) -> Option<Retained<NSView>> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let ptr = appkit.ns_view.as_ptr();
    if ptr.is_null() {
        return None;
    }
    unsafe { Retained::retain(ptr.cast::<NSView>()) }
}

// ---------------------------------------------------------------------------
// Drag OUT to Finder / other macOS apps (`NSFilePromiseProvider`)
// ---------------------------------------------------------------------------

struct PromiseIvars {
    core: lb::blocking::Lb,
    file: DragOutFile,
    queue: Retained<NSOperationQueue>,
}

declare_class!(
    struct LbFilePromiseDelegate;

    unsafe impl ClassType for LbFilePromiseDelegate {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "LockbookDesktopFilePromiseDelegate";
    }

    impl DeclaredClass for LbFilePromiseDelegate {
        type Ivars = OnceLock<PromiseIvars>;
    }

    unsafe impl NSObjectProtocol for LbFilePromiseDelegate {}

    unsafe impl NSFilePromiseProviderDelegate for LbFilePromiseDelegate {
        #[method_id(filePromiseProvider:fileNameForType:)]
        unsafe fn file_promise_file_name(
            &self, _provider: &NSFilePromiseProvider, _file_type: &NSString,
        ) -> Retained<NSString> {
            let name = self
                .ivars()
                .get()
                .map(|iv| iv.file.name.as_str())
                .unwrap_or("untitled");
            NSString::from_str(name)
        }

        #[method(filePromiseProvider:writePromiseToURL:completionHandler:)]
        unsafe fn file_promise_write(
            &self, _provider: &NSFilePromiseProvider, url: &NSURL,
            completion_handler: &block2::Block<dyn Fn(*mut NSError)>,
        ) {
            let Some(iv) = self.ivars().get() else {
                let err = make_ns_error("Drag-out lost file context");
                completion_handler.call((Retained::as_ptr(&err) as *mut NSError,));
                return;
            };
            let Some(dest_ns) = url.path() else {
                let err = make_ns_error("Destination URL has no filesystem path");
                completion_handler.call((Retained::as_ptr(&err) as *mut NSError,));
                return;
            };
            let dest_path = PathBuf::from(dest_ns.to_string());
            match export_file_to_promise_dest(&iv.core, &iv.file, &dest_path) {
                Ok(()) => completion_handler.call((std::ptr::null_mut(),)),
                Err(msg) => {
                    let err = make_ns_error(&msg);
                    completion_handler.call((Retained::as_ptr(&err) as *mut NSError,));
                }
            }
        }

        #[method_id(operationQueueForFilePromiseProvider:)]
        unsafe fn file_promise_queue(
            &self, _provider: &NSFilePromiseProvider,
        ) -> Retained<NSOperationQueue> {
            match self.ivars().get() {
                Some(iv) => iv.queue.clone(),
                None => NSOperationQueue::new(),
            }
        }
    }
);

impl LbFilePromiseDelegate {
    fn new(
        core: lb::blocking::Lb, file: DragOutFile, queue: Retained<NSOperationQueue>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OnceLock::new());
        let obj: Retained<Self> = unsafe { msg_send_id![super(this), init] };
        let _ = obj.ivars().set(PromiseIvars { core, file, queue });
        obj
    }
}

declare_class!(
    struct LbDragSource;

    unsafe impl ClassType for LbDragSource {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "LockbookDesktopDragSource";
    }

    impl DeclaredClass for LbDragSource {}

    unsafe impl NSObjectProtocol for LbDragSource {}

    unsafe impl NSDraggingSource for LbDragSource {
        #[method(draggingSession:sourceOperationMaskForDraggingContext:)]
        unsafe fn dragging_session_mask(
            &self, _session: &NSDraggingSession, context: NSDraggingContext,
        ) -> NSDragOperation {
            if context == NSDraggingContext::OutsideApplication {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }
    }
);

impl LbDragSource {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send_id![super(this), init] }
    }
}

fn export_queue() -> Retained<NSOperationQueue> {
    EXPORT_QUEUE.with(|cell| {
        cell.borrow_mut()
            .get_or_insert_with(|| unsafe {
                let q = NSOperationQueue::new();
                q.setMaxConcurrentOperationCount(2);
                q
            })
            .clone()
    })
}

fn make_ns_error(msg: &str) -> Retained<NSError> {
    unsafe {
        let domain = NSString::from_str("net.lockbook.desktop");
        let key = NSString::from_str("NSLocalizedDescription");
        let val = NSString::from_str(msg);
        let info = NSDictionary::<NSString, AnyObject>::from_vec(
            &[&*key],
            vec![Retained::into_super(Retained::into_super(val))],
        );
        NSError::errorWithDomain_code_userInfo(&domain, -1, Some(&info))
    }
}

fn export_file_to_promise_dest(
    core: &lb::blocking::Lb, file: &DragOutFile, dest: &Path,
) -> Result<(), String> {
    let temp_dir = std::env::temp_dir()
        .join("lb-export")
        .join(Uuid::new_v4().to_string());
    std::fs::create_dir_all(&temp_dir).map_err(|e| format!("create temp dir: {e}"))?;

    let result = (|| {
        core.export_files(file.id, temp_dir.clone(), true, &None)
            .map_err(|e| format!("export {}: {e:?}", file.name))?;
        let exported = temp_dir.join(&file.name);
        if !exported.exists() {
            return Err(format!("exported item missing at {}", exported.display()));
        }
        move_exported_item(&exported, dest)
    })();

    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

fn move_exported_item(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_recursively(src, dst).map_err(|e| format!("copy exported item: {e}"))?;
    if src.is_dir() {
        let _ = std::fs::remove_dir_all(src);
    } else {
        let _ = std::fs::remove_file(src);
    }
    Ok(())
}

fn copy_recursively(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_recursively(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

/// Best-effort macOS UTI string for `NSFilePromiseProvider` (`public.folder` for
/// folders, common document/image UTIs for known extensions, `public.data` fallback).
fn uti_for_file(name: &str, is_folder: bool) -> &'static str {
    if is_folder {
        return "public.folder";
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("md" | "markdown") => "net.daringfireball.markdown",
        Some("txt") => "public.plain-text",
        Some("pdf") => "com.adobe.pdf",
        Some("png") => "public.png",
        Some("jpg" | "jpeg") => "public.jpeg",
        Some("gif") => "com.compuserve.gif",
        Some("webp") => "org.webmproject.webp",
        Some("svg") => "public.svg-image",
        Some("json") => "public.json",
        Some("html" | "htm") => "public.html",
        Some("csv") => "public.comma-separated-values-text",
        Some("mp4") => "public.mpeg-4",
        Some("mov") => "com.apple.quicktime-movie",
        _ => "public.data",
    }
}

/// Start a native AppKit `NSDraggingSession` carrying `NSFilePromiseProvider`s
/// for `files` so the user can drop Lockbook files/folders onto Finder, Desktop,
/// Mail, Slack, etc. Returns `true` if a dragging session was started.
pub fn begin_file_drag_out(
    window: &impl HasWindowHandle, core: lb::blocking::Lb, files: Vec<DragOutFile>,
) -> bool {
    if files.is_empty() {
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(view) = ns_view(window) else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let event = unsafe {
        let cur = app.currentEvent();
        match cur {
            Some(ev)
                if matches!(
                    ev.r#type(),
                    NSEventType::LeftMouseDragged | NSEventType::LeftMouseDown
                ) =>
            {
                ev
            }
            _ => {
                let win_num = view.window().map(|w| w.windowNumber()).unwrap_or(0);
                let loc = view
                    .window()
                    .map(|w| w.mouseLocationOutsideOfEventStream())
                    .unwrap_or(NSPoint::new(0.0, 0.0));
                let Some(synth) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    NSEventType::LeftMouseDragged,
                    loc,
                    objc2_app_kit::NSEventModifierFlags::empty(),
                    0.0,
                    win_num,
                    None,
                    0,
                    1,
                    1.0,
                ) else {
                    return false;
                };
                synth
            }
        }
    };

    let queue = export_queue();
    let source = LbDragSource::new(mtm);
    let mut items: Vec<Retained<NSDraggingItem>> = Vec::with_capacity(files.len());

    unsafe {
        let loc = view.convertPoint_fromView(event.locationInWindow(), None);
        let ws = NSWorkspace::sharedWorkspace();
        for (idx, file) in files.into_iter().enumerate() {
            let uti = uti_for_file(&file.name, file.is_folder);
            let icon_type = if file.is_folder {
                NSString::from_str("public.folder")
            } else {
                let ext = Path::new(&file.name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("data");
                NSString::from_str(ext)
            };
            #[allow(deprecated)]
            let icon = ws.iconForFileType(&icon_type);
            let delegate = LbFilePromiseDelegate::new(core.clone(), file, queue.clone());
            let delegate_proto = ProtocolObject::from_ref(&*delegate);
            let provider = NSFilePromiseProvider::initWithFileType_delegate(
                NSFilePromiseProvider::alloc(),
                &NSString::from_str(uti),
                delegate_proto,
            );
            let writer_proto: &ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting> =
                ProtocolObject::from_ref(&*provider);
            let item =
                NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer_proto);
            let offset = (idx as f64) * 6.0;
            let frame = NSRect::new(
                NSPoint::new(loc.x - 16.0 + offset, loc.y - 16.0 - offset),
                NSSize::new(32.0, 32.0),
            );
            item.setDraggingFrame_contents(frame, Some(&icon));
            items.push(item);
        }

        let ns_items = NSArray::from_vec(items);
        let source_proto: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(&*source);
        let _session =
            view.beginDraggingSessionWithItems_event_source(&ns_items, &event, source_proto);
    }

    ACTIVE_DRAG_SOURCE.with(|cell| *cell.borrow_mut() = Some(source));
    true
}

// ---------------------------------------------------------------------------
// Drag IN non-file images & text from Safari / Chrome / other macOS apps
// ---------------------------------------------------------------------------

type DraggingEnteredImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;
type DraggingUpdatedImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;
type PerformDragImp = unsafe extern "C" fn(*mut AnyObject, Sel, *mut AnyObject) -> Bool;

unsafe fn pasteboard_from_sender(sender: *mut AnyObject) -> Option<Retained<NSPasteboard>> {
    if sender.is_null() {
        return None;
    }
    let pb: *mut NSPasteboard = msg_send![sender, draggingPasteboard];
    if pb.is_null() {
        return None;
    }
    Retained::retain(pb)
}

unsafe fn pasteboard_has_file_urls(pb: &NSPasteboard) -> bool {
    pb.dataForType(NSPasteboardTypeFileURL).is_some()
}

unsafe fn pasteboard_has_non_file_drop(pb: &NSPasteboard) -> bool {
    let gif_type = NSString::from_str("com.compuserve.gif");
    let webarchive_type = NSString::from_str("com.apple.webarchive");
    pb.dataForType(&gif_type).is_some()
        || pb.dataForType(NSPasteboardTypePNG).is_some()
        || pb.dataForType(NSPasteboardTypeTIFF).is_some()
        || pb.dataForType(&webarchive_type).is_some()
        || pb.stringForType(NSPasteboardTypeString).is_some()
}

unsafe fn extract_webarchive_image(data: &NSData) -> Option<Vec<u8>> {
    let plist = NSPropertyListSerialization::propertyListWithData_options_format_error(
        data,
        NSPropertyListMutabilityOptions::NSPropertyListImmutable,
        std::ptr::null_mut(),
    )
    .ok()?;
    let is_dict: bool =
        msg_send![&*plist, isKindOfClass: NSDictionary::<AnyObject, AnyObject>::class()];
    if !is_dict {
        return None;
    }
    let subresources_key = NSString::from_str("WebSubresources");
    let subresources: *mut AnyObject = msg_send![&*plist, objectForKey: &*subresources_key];
    if subresources.is_null() {
        return None;
    }
    let count: usize = msg_send![subresources, count];
    let mime_key = NSString::from_str("WebResourceMIMEType");
    let data_key = NSString::from_str("WebResourceData");
    for i in 0..count {
        let entry: *mut AnyObject = msg_send![subresources, objectAtIndex: i];
        if entry.is_null() {
            continue;
        }
        let mime: *mut NSString = msg_send![entry, objectForKey: &*mime_key];
        if mime.is_null() {
            continue;
        }
        if !(&*mime).to_string().starts_with("image/") {
            continue;
        }
        let res_data: *mut NSData = msg_send![entry, objectForKey: &*data_key];
        if !res_data.is_null() {
            return Some((&*res_data).bytes().to_vec());
        }
    }
    None
}

unsafe fn tiff_to_png(tiff: &NSData) -> Option<Vec<u8>> {
    let rep = NSBitmapImageRep::imageRepWithData(tiff)?;
    let props = NSDictionary::new();
    let png = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)?;
    Some(png.bytes().to_vec())
}

unsafe fn extract_non_file_drop(pb: &NSPasteboard, pos: egui::Pos2) -> Option<MacosExternalDrop> {
    let gif_type = NSString::from_str("com.compuserve.gif");
    if let Some(data) = pb.dataForType(&gif_type) {
        return Some(MacosExternalDrop::Image { bytes: data.bytes().to_vec(), pos });
    }
    if let Some(data) = pb.dataForType(NSPasteboardTypePNG) {
        return Some(MacosExternalDrop::Image { bytes: data.bytes().to_vec(), pos });
    }
    let webarchive_type = NSString::from_str("com.apple.webarchive");
    if let Some(data) = pb.dataForType(&webarchive_type) {
        if let Some(bytes) = extract_webarchive_image(&data) {
            return Some(MacosExternalDrop::Image { bytes, pos });
        }
    }
    if let Some(data) = pb.dataForType(NSPasteboardTypeTIFF) {
        if let Some(bytes) = tiff_to_png(&data) {
            return Some(MacosExternalDrop::Image { bytes, pos });
        }
    }
    if let Some(text) = pb.stringForType(NSPasteboardTypeString) {
        let s = text.to_string();
        if !s.is_empty() {
            return Some(MacosExternalDrop::Text { text: s, pos });
        }
    }
    None
}

unsafe fn drop_pos_in_view(this: *mut AnyObject, sender: *mut AnyObject) -> egui::Pos2 {
    let view: &NSView = &*(this.cast::<NSView>());
    let win_loc: NSPoint = msg_send![sender, draggingLocation];
    let local = view.convertPoint_fromView(win_loc, None);
    let h = view.frame().size.height;
    egui::pos2(local.x as f32, (h - local.y) as f32)
}

unsafe extern "C" fn swizzled_dragging_entered(
    this: *mut AnyObject, cmd: Sel, sender: *mut AnyObject,
) -> usize {
    if let Some(pb) = pasteboard_from_sender(sender) {
        if !pasteboard_has_file_urls(&pb) {
            return if pasteboard_has_non_file_drop(&pb) {
                NSDragOperation::Copy.0
            } else {
                NSDragOperation::None.0
            };
        }
    }
    let orig = ORIG_DRAGGING_ENTERED.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: DraggingEnteredImp = std::mem::transmute(orig);
        return f(this, cmd, sender);
    }
    NSDragOperation::None.0
}

unsafe extern "C" fn swizzled_dragging_updated(
    this: *mut AnyObject, cmd: Sel, sender: *mut AnyObject,
) -> usize {
    if let Some(pb) = pasteboard_from_sender(sender) {
        if !pasteboard_has_file_urls(&pb) {
            return if pasteboard_has_non_file_drop(&pb) {
                NSDragOperation::Copy.0
            } else {
                NSDragOperation::None.0
            };
        }
    }
    let orig = ORIG_DRAGGING_UPDATED.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: DraggingUpdatedImp = std::mem::transmute(orig);
        return f(this, cmd, sender);
    }
    NSDragOperation::Copy.0
}

unsafe extern "C" fn swizzled_perform_drag_operation(
    this: *mut AnyObject, cmd: Sel, sender: *mut AnyObject,
) -> Bool {
    if let Some(pb) = pasteboard_from_sender(sender) {
        if !pasteboard_has_file_urls(&pb) {
            let pos = drop_pos_in_view(this, sender);
            if let Some(drop) = extract_non_file_drop(&pb, pos) {
                push_external_drop(drop);
                return Bool::YES;
            }
            return Bool::NO;
        }
    }
    let orig = ORIG_PERFORM_DRAG.load(Ordering::Acquire);
    if !orig.is_null() {
        let f: PerformDragImp = std::mem::transmute(orig);
        return f(this, cmd, sender);
    }
    Bool::NO
}

/// Register image, webarchive, and plain-text drag types on `WinitView` and
/// swizzle its `NSDraggingDestination` methods so dragging images or text from
/// Safari/browsers works alongside Finder file drops.
pub fn install_macos_dnd_bridge(
    window: &impl HasWindowHandle, wake: impl Fn() + Send + Sync + 'static,
) {
    let _ = WAKE_DND.set(Box::new(wake));
    let Some(view) = ns_view(window) else {
        return;
    };

    unsafe {
        let gif_type: Retained<NSPasteboardType> = NSString::from_str("com.compuserve.gif");
        let webarchive_type: Retained<NSPasteboardType> =
            NSString::from_str("com.apple.webarchive");
        let types = NSArray::from_vec(vec![
            NSPasteboardTypeFileURL.copy(),
            gif_type,
            NSPasteboardTypePNG.copy(),
            NSPasteboardTypeTIFF.copy(),
            webarchive_type,
            NSPasteboardTypeString.copy(),
        ]);
        view.registerForDraggedTypes(&types);
    }

    DND_SWIZZLE_ONCE.call_once(|| unsafe {
        let cls = objc2::ffi::object_getClass(Retained::as_ptr(&view).cast());
        if cls.is_null() {
            return;
        }

        let entered = objc2::ffi::class_getInstanceMethod(cls, sel!(draggingEntered:).as_ptr());
        if !entered.is_null() {
            let orig = objc2::ffi::method_setImplementation(
                entered,
                Some(std::mem::transmute::<DraggingEnteredImp, unsafe extern "C" fn()>(
                    swizzled_dragging_entered,
                )),
            );
            ORIG_DRAGGING_ENTERED.store(
                orig.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                Ordering::Release,
            );
        }

        let updated = objc2::ffi::class_getInstanceMethod(cls, sel!(draggingUpdated:).as_ptr());
        let updated_imp: unsafe extern "C" fn() =
            std::mem::transmute::<DraggingUpdatedImp, unsafe extern "C" fn()>(
                swizzled_dragging_updated,
            );
        if !updated.is_null() {
            let orig = objc2::ffi::method_setImplementation(updated, Some(updated_imp));
            ORIG_DRAGGING_UPDATED.store(
                orig.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                Ordering::Release,
            );
        } else {
            // `WinitView` doesn't override `draggingUpdated:` — add it so AppKit
            // shows the Copy badge continuously over the window for non-file drags.
            let types = c"Q@:@";
            objc2::ffi::class_addMethod(
                cls as *mut _,
                sel!(draggingUpdated:).as_ptr(),
                Some(updated_imp),
                types.as_ptr(),
            );
        }

        let perform =
            objc2::ffi::class_getInstanceMethod(cls, sel!(performDragOperation:).as_ptr());
        if !perform.is_null() {
            let orig = objc2::ffi::method_setImplementation(
                perform,
                Some(std::mem::transmute::<PerformDragImp, unsafe extern "C" fn()>(
                    swizzled_perform_drag_operation,
                )),
            );
            ORIG_PERFORM_DRAG.store(
                orig.map_or(std::ptr::null_mut(), |f| f as *mut std::ffi::c_void),
                Ordering::Release,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uti_maps_folders_and_common_file_extensions() {
        assert_eq!(uti_for_file("Notes", true), "public.folder");
        assert_eq!(uti_for_file("readme.md", false), "net.daringfireball.markdown");
        assert_eq!(uti_for_file("photo.PNG", false), "public.png");
        assert_eq!(uti_for_file("clip.gif", false), "com.compuserve.gif");
        assert_eq!(uti_for_file("report.pdf", false), "com.adobe.pdf");
        assert_eq!(uti_for_file("archive.unknown", false), "public.data");
    }
}
