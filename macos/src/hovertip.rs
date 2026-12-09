//! Hover tips for write's icons. AppKit shows a view's `toolTip` only while its app is active,
//! and write never activates (its windows are non-activating panels, so typing stays in the
//! writer's app), so the plain tool tips never appeared. Each icon gets a tracking area that is
//! active always, and the tip is drawn in a small panel of its own beside the pointer.
//!
//! AppKit sends `mouseExited:` only while the view is still in a visible window. A click that
//! rebuilds the page (a Humanizer voice, a rail icon) removes the view under the pointer, and
//! closing a window hides it, so no exit comes and the tip stayed on screen for good. `check`,
//! run on every tick, hides the tip once the pointer is no longer over a view carrying it.

use std::cell::RefCell;

use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSFont, NSPanel, NSScreen, NSTextField, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

const KEY: &str = "writeTip";

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WriteHoverTips"]
    pub struct Tips;

    unsafe impl NSObjectProtocol for Tips {}

    impl Tips {
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, event: &NSEvent) {
            let tip = unsafe { event.trackingArea() }
                .and_then(|a| unsafe { a.userInfo() })
                .and_then(|info| {
                    let v = info.objectForKey(&*NSString::from_str(KEY))?;
                    v.downcast::<NSString>().ok().map(|s| s.to_string())
                });
            if let Some(tip) = tip {
                let mtm = MainThreadMarker::new().unwrap();
                SOURCE.with(|w| *w.borrow_mut() = event.window(mtm).map(|win| Weak::from_retained(&win)));
                show(&tip);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn exited(&self, _event: &NSEvent) {
            hide();
        }
    }
);

struct Tip {
    owner: Retained<Tips>,
    panel: Retained<NSPanel>,
    label: Retained<NSTextField>,
}

thread_local! {
    static TIP: RefCell<Option<Tip>> = const { RefCell::new(None) };
    /// The text of the tip on screen, for the end-to-end test (`write` logs it too).
    static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
    /// The window of the view the pointer entered, to see whether the pointer is still on it.
    static SOURCE: RefCell<Option<Weak<NSWindow>>> = const { RefCell::new(None) };
}

fn with_tip<R>(f: impl FnOnce(&Tip) -> R) -> Option<R> {
    TIP.with(|t| {
        if t.borrow().is_none() {
            let mtm = MainThreadMarker::new()?;
            *t.borrow_mut() = Some(build(mtm));
        }
        t.borrow().as_ref().map(f)
    })
}

fn build(mtm: MainThreadMarker) -> Tip {
    let owner: Retained<Tips> = unsafe { msg_send![mtm.alloc::<Tips>(), init] };
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(200.0, 30.0)),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setLevel(1001);
    panel.setIgnoresMouseEvents(true);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    let label = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    label.setTextColor(Some(&NSColor::whiteColor()));
    label.setDrawsBackground(true);
    label.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.13, 0.14, 0.16, 0.96)));
    label.setWantsLayer(true);
    if let Some(layer) = label.layer() {
        layer.setCornerRadius(6.0);
        layer.setMasksToBounds(true);
    }
    panel.setContentView(Some(&label));
    Tip { owner, panel, label }
}

/// Give `view` a hover tip. Its own `toolTip` is set too, for VoiceOver and for the moments
/// write is active.
pub fn attach(view: &NSView, tip: &str) {
    view.setToolTip(Some(&NSString::from_str(tip)));
    let Some(owner) = with_tip(|t| t.owner.clone()) else { return };
    let key = NSString::from_str(KEY);
    let val = NSString::from_str(tip);
    let info: Retained<NSDictionary<AnyObject, AnyObject>> = unsafe {
        let d = NSDictionary::<NSString, NSString>::from_slices(&[&*key], &[&*val]);
        Retained::cast_unchecked(d)
    };
    let mtm = MainThreadMarker::new().unwrap();
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
            NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect,
            Some(&*owner as &AnyObject),
            Some(&info),
        )
    };
    view.addTrackingArea(&area);
}

/// Show `tip` beside the pointer: to its left when there is no room on the right (the
/// assistant's rail is at the screen's right edge).
pub fn show(tip: &str) {
    with_tip(|t| {
        t.label.setStringValue(&NSString::from_str(&format!(" {tip} ")));
        t.label.setPreferredMaxLayoutWidth(260.0);
        let size = t.label.fittingSize();
        let (w, h) = (size.width.min(272.0) + 8.0, size.height + 8.0);
        let mouse = NSEvent::mouseLocation();
        let screen = NSScreen::mainScreen(MainThreadMarker::new().unwrap()).map(|s| s.visibleFrame());
        let mut x = mouse.x + 16.0;
        if screen.is_some_and(|s| x + w > s.origin.x + s.size.width) {
            x = mouse.x - w - 16.0;
        }
        let y = mouse.y - h - 10.0;
        t.panel.setFrame_display(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), true);
        t.panel.orderFrontRegardless();
    });
    SHOWN.with(|s| *s.borrow_mut() = tip.to_string());
    crate::log(&format!("tip: {tip}"));
}

pub fn hide() {
    let shown = SHOWN.with(|s| !s.borrow().is_empty());
    with_tip(|t| t.panel.orderOut(None));
    SHOWN.with(|s| s.borrow_mut().clear());
    SOURCE.with(|w| *w.borrow_mut() = None);
    if shown {
        crate::log("tip: hidden");
    }
}

/// Hide the tip when nothing under the pointer carries it any more: its window closed, the
/// pointer left the window, or the view was removed (the page was rebuilt by a click).
pub fn check() {
    let tip = SHOWN.with(|s| s.borrow().clone());
    if tip.is_empty() {
        return;
    }
    if !still_over(&tip) {
        hide();
    }
}

fn still_over(tip: &str) -> bool {
    let Some(window) = SOURCE.with(|w| w.borrow().as_ref().and_then(|w| w.load())) else {
        return false;
    };
    if !window.isVisible() {
        return false;
    }
    let p = window.convertPointFromScreen(NSEvent::mouseLocation());
    let Some(content) = window.contentView() else { return false };
    let q = unsafe { content.superview() }.map_or(p, |s| s.convertPoint_fromView(p, None));
    let key = NSString::from_str(KEY);
    let mut view = content.hitTest(q);
    while let Some(v) = view {
        for area in v.trackingAreas().iter() {
            let carries = unsafe { area.userInfo() }
                .and_then(|info| info.objectForKey(&*key))
                .and_then(|o| o.downcast::<NSString>().ok())
                .is_some_and(|s| s.to_string() == tip);
            if carries {
                return true;
            }
        }
        view = unsafe { v.superview() };
    }
    false
}
