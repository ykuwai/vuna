//! macOS drag source: `NSView beginDraggingSessionWithItems:event:source:` with file URLs.
//!
//! The session runs on the main run loop and returns at once, so vuna keeps rendering. AppKit
//! owns the pointer from then on and swallows the button release, so the caller tells Slint the
//! button went up right after starting. Only `NSDragOperationCopy` is offered: a move would make
//! Finder delete the original, and vuna never deletes or moves the user's files.
//!
//! The session needs the mouse event that is being handled, so this must be called
//! synchronously from the winit event handler of the `mouseDragged` that crossed the threshold
//! (`NSApp.currentEvent` is that event). Deferring it through a timer can leave the event stale.
//!
//! Only compile-checked (`cargo check --target aarch64-apple-darwin` with the C build steps
//! stubbed out), never run on a Mac yet; see D-046.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEventType, NSImage, NSPasteboardWriting, NSView, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use slint::winit_030::winit;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{CursorSink, Outcome};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Width of the drag image, in points.
const IMAGE_WIDTH: f64 = 128.0;

declare_class!(
    /// Tells AppKit what the drag may do: copy, nothing else.
    struct DragSource;

    unsafe impl ClassType for DragSource {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "VunaDragSource";
    }

    impl DeclaredClass for DragSource {
        type Ivars = ();
    }

    unsafe impl NSObjectProtocol for DragSource {}

    unsafe impl NSDraggingSource for DragSource {
        #[method(draggingSession:sourceOperationMaskForDraggingContext:)]
        fn source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }
);

impl DragSource {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        // SAFETY: `init` of the NSObject superclass.
        unsafe { msg_send_id![super(this), init] }
    }
}

thread_local! {
    /// One source for the life of the app, so the session never outlives it.
    static SOURCE: OnceCell<Retained<DragSource>> = const { OnceCell::new() };
}

pub fn start(
    window: &winit::window::Window,
    paths: &[PathBuf],
    thumbnail: Option<&Path>,
    _cursor: &CursorSink,
) -> Result<Outcome, Error> {
    let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
        return Ok(Outcome::Unsupported);
    };
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    // SAFETY: winit's view of a live window, used on the main thread while it is handling an
    // event of that window.
    let view: &NSView = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };

    let event = NSApplication::sharedApplication(mtm)
        .currentEvent()
        .ok_or("no current event")?;
    // SAFETY: a plain getter on a live event.
    let kind = unsafe { event.r#type() };
    if kind != NSEventType::LeftMouseDragged && kind != NSEventType::LeftMouseDown {
        // E.g. the `mouseExited` behind winit's `CursorLeft`: not an event a session can start
        // from. The next `CursorMoved` outside the window is one, and asks again.
        return Ok(Outcome::Unsupported);
    }
    // SAFETY: as above.
    let at = view.convertPoint_fromView(unsafe { event.locationInWindow() }, None);

    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let text = NSString::from_str(&path.to_string_lossy());
        // SAFETY: plain constructors; the item retains what it is given.
        let (url, image) = unsafe {
            let url = NSURL::fileURLWithPath(&text);
            let image = thumbnail
                .and_then(|p| {
                    NSImage::initWithContentsOfFile(
                        NSImage::alloc(),
                        &NSString::from_str(&p.to_string_lossy()),
                    )
                })
                .unwrap_or_else(|| NSWorkspace::sharedWorkspace().iconForFile(&text));
            (url, image)
        };
        // SAFETY: as above.
        let size = unsafe { image.size() };
        let width = IMAGE_WIDTH;
        let height = if size.width > 0.0 {
            width * size.height / size.width
        } else {
            width * 9.0 / 16.0
        };
        let frame = NSRect::new(
            NSPoint::new(at.x - width / 2.0, at.y - height / 2.0),
            NSSize::new(width, height),
        );
        let writer: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*url);
        // SAFETY: `writer` is a file URL, which is a pasteboard writer; the frame and image
        // are ordinary values.
        let item = unsafe {
            let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer);
            item.setDraggingFrame_contents(frame, Some(&image));
            item
        };
        items.push(item);
    }
    let items = NSArray::from_vec(items);

    let source = SOURCE.with(|s| s.get_or_init(|| DragSource::new(mtm)).clone());
    // SAFETY: on the main thread, with the event being handled (see the module docs).
    unsafe {
        view.beginDraggingSessionWithItems_event_source(
            &items,
            &event,
            ProtocolObject::from_ref(&*source),
        );
    }
    Ok(Outcome::Handed)
}

/// AppKit owns the drag after `start`, so there is nothing to feed.
pub fn running() -> bool {
    false
}

pub fn window_event(_event: &winit::event::WindowEvent) {}
