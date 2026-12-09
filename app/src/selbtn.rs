//! The selection button: when text is selected, a small round blue button sits just left of
//! the selection's first line, as Grammarly's "Show on text selection" button does. Clicking
//! it opens the card on the selection with its fixes and every rewrite and tone.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSEvent, NSPanel, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

const SIZE: f64 = 24.0;

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "WriteSelectionButton"]
    pub struct Button;

    impl Button {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let b = self.bounds();
            // Blue disc with a soft dark ring, and a white chevron, as measured on Grammarly's.
            NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.12, 0.20, 0.22).set();
            NSBezierPath::bezierPathWithOvalInRect(b).fill();
            let inner = NSRect::new(NSPoint::new(2.0, 2.0), NSSize::new(b.size.width - 4.0, b.size.height - 4.0));
            NSColor::colorWithSRGBRed_green_blue_alpha(0.247, 0.420, 0.902, 1.0).set();
            NSBezierPath::bezierPathWithOvalInRect(inner).fill();
            let mid = b.size.width / 2.0;
            let path = NSBezierPath::bezierPath();
            path.moveToPoint(NSPoint::new(mid - 3.5, mid + 1.5));
            path.lineToPoint(NSPoint::new(mid, mid - 2.0));
            path.lineToPoint(NSPoint::new(mid + 3.5, mid + 1.5));
            path.setLineWidth(1.6);
            NSColor::whiteColor().set();
            path.stroke();
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            crate::hovertip::hide();
            let mouse = NSEvent::mouseLocation();
            super::selbtn::on_mouse_down((mouse.x, mouse.y));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            let mouse = NSEvent::mouseLocation();
            super::selbtn::on_mouse_dragged((mouse.x, mouse.y));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let mouse = NSEvent::mouseLocation();
            if super::selbtn::on_mouse_up((mouse.x, mouse.y)) {
                crate::log("selection button clicked");
                hide();
                if let Some(state) = crate::current_state() {
                    crate::card::open(&state);
                }
            }
        }

        #[unsafe(method(clicked:))]
        fn clicked(&self, _sender: &objc2::runtime::AnyObject) {
            crate::log("selection button clicked");
            hide();
            if let Some(state) = crate::current_state() {
                crate::card::open(&state);
            }
        }
    }
);

struct SelButton {
    panel: Retained<NSPanel>,
    shown: bool,
    /// The selection it was shown for, so it is not shown again after a click.
    range: (usize, usize),
    used: Option<(usize, usize)>,
    owner: Option<crate::ax::TextTarget>,
    drag: crate::drag::DragState,
}

thread_local! {
    static BUTTON: RefCell<Option<SelButton>> = const { RefCell::new(None) };
}

fn on_mouse_down(mouse: (f64, f64)) {
    BUTTON.with(|b| {
        let Ok(mut b) = b.try_borrow_mut() else { return };
        let Some(btn) = b.as_mut() else { return };
        let origin = btn.panel.frame().origin;
        btn.drag.begin(mouse, (origin.x, origin.y));
    });
}

fn on_mouse_dragged(mouse: (f64, f64)) {
    BUTTON.with(|b| {
        let Ok(mut b) = b.try_borrow_mut() else { return };
        let Some(btn) = b.as_mut() else { return };
        let mtm = MainThreadMarker::new().unwrap();
        let screens = crate::drag::screen_visible_frames(mtm);
        if let Some((x, y)) = btn.drag.drag(mouse, (SIZE, SIZE), &screens) {
            btn.panel.setFrameOrigin(NSPoint::new(x, y));
        }
    });
}

fn on_mouse_up(mouse: (f64, f64)) -> bool {
    let outcome = BUTTON.with(|b| {
        let Ok(mut b) = b.try_borrow_mut() else { return crate::drag::DragEnd::None };
        let Some(btn) = b.as_mut() else { return crate::drag::DragEnd::None };
        let mtm = MainThreadMarker::new().unwrap();
        let screens = crate::drag::screen_visible_frames(mtm);
        let end = btn.drag.end(mouse, (SIZE, SIZE), &screens);
        if let crate::drag::DragEnd::Dragged { origin: (x, y), offset: (dx, dy) } = end {
            btn.panel.setFrameOrigin(NSPoint::new(x, y));
            crate::log(&format!("selection button dragged to {x:.0},{y:.0} offset {dx:.0},{dy:.0}"));
        }
        end
    });
    matches!(outcome, crate::drag::DragEnd::Clicked)
}

fn build(mtm: MainThreadMarker) -> SelButton {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE, SIZE)),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    panel.setLevel(27);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    let this = mtm.alloc::<Button>().set_ivars(());
    let view: Retained<Button> = unsafe {
        msg_send![super(this), initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE, SIZE))]
    };
    view.setBordered(false);
    view.setTransparent(false);
    view.setTitle(&objc2_foundation::NSString::from_str(""));
    crate::hovertip::attach(&view, "Fix or rewrite the selected text: its fixes, Fix all and the AI tools (Control+Shift+.). Drag to move.");
    let target: &objc2::runtime::AnyObject = unsafe { &*(&*view as *const Button as *const objc2::runtime::AnyObject) };
    unsafe {
        view.setTarget(Some(target));
        view.setAction(Some(sel!(clicked:)));
    }
    panel.setContentView(Some(&view));
    SelButton {
        panel,
        shown: false,
        range: (0, 0),
        used: None,
        owner: None,
        drag: crate::drag::DragState::new(),
    }
}

/// Follow the focused field's selection: show the button at its first line, or hide it.
pub fn update(target: &crate::ax::TextTarget, text: &str) {
    let mtm = MainThreadMarker::new().unwrap();
    let range = target.selected_range().unwrap_or((0, 0));
    let wanted = range.1 > 0 && {
        let start = crate::rules::byte_index(text, range.0);
        let end = crate::rules::byte_index(text, range.0 + range.1);
        end > start && text.get(start..end).is_some_and(|s| s.split_whitespace().count() >= 2)
    };
    let rect = if wanted { target.bounds_for(range.0, 1).filter(|r| r.3 > 0.0) } else { None };
    let card_open = crate::card::with_open(|c| !c.is_docked()).unwrap_or(false);
    BUTTON.with(|b| {
        let mut b = b.borrow_mut();
        let btn = b.get_or_insert_with(|| build(mtm));
        if btn.drag.is_dragging() {
            if crate::drag::left_mouse_down() {
                return;
            }
            btn.drag.cancel_stale_drag();
        }
        let same_owner = btn.owner.as_ref().is_some_and(|o| o.same_element(target));
        if !same_owner || btn.range != range {
            btn.drag.reset_offset();
            btn.owner = Some(target.clone());
        }
        if btn.used != Some(range) {
            btn.used = None;
        }
        match rect {
            Some(bounds) if !card_open && btn.used.is_none() => {
                let primary = crate::overlay::primary_height();
                let base = crate::drag::selbtn_default_origin(bounds, primary, SIZE);
                let screens = crate::drag::screen_visible_frames(mtm);
                let (ox, oy) = btn.drag.place(base, (SIZE, SIZE), &screens);
                let origin = NSPoint::new(ox, oy);
                let now = btn.panel.frame().origin;
                if (now.x - origin.x).abs() > 0.5 || (now.y - origin.y).abs() > 0.5 {
                    btn.panel.setFrameOrigin(origin);
                }
                btn.range = range;
                if !btn.shown {
                    btn.shown = true;
                    btn.panel.orderFrontRegardless();
                }
            }
            _ => {
                if btn.shown {
                    btn.shown = false;
                    btn.panel.orderOut(None);
                }
                btn.drag.reset_offset();
            }
        }
    });
}

/// Hide the button while there is no field to follow.
pub fn off() {
    BUTTON.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            if let Some(btn) = b.as_mut() {
                if btn.shown {
                    btn.shown = false;
                    btn.panel.orderOut(None);
                }
            }
        }
    });
}

/// Hide the button after it was used, until the selection changes.
pub fn hide() {
    BUTTON.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            if let Some(btn) = b.as_mut() {
                if btn.shown {
                    btn.shown = false;
                    btn.panel.orderOut(None);
                }
                btn.used = Some(btn.range);
                btn.drag.reset_offset();
            }
        }
    });
}
