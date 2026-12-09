//! The floating status pill: shows the issue count for the focused field and opens the card.
//!
//! Geometry is taken from the real app on this Mac: a 94x38 point window at layer 27, pinned
//! at x = screen width - 1615 and y = 30.5% of the screen height, with a fully rounded light
//! pill inside and a soft shadow.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSEvent, NSFont, NSPanel, NSScreen, NSShadow,
    NSStringDrawing, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

pub const WIDTH: f64 = 94.0;
pub const HEIGHT: f64 = 38.0;

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Idle,
    Issues(usize),
    Clean,
}

pub struct Pill {
    panel: Retained<NSPanel>,
    view: Retained<Button>,
    look: RefCell<Look>,
    shown: RefCell<bool>,
    owner: RefCell<Option<crate::ax::TextTarget>>,
    drag: RefCell<crate::drag::DragState>,
}

define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "WritePillButton"]
    pub struct Button;

    impl Button {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let pill = super::pill::look_of(self);
            let full = self.bounds();
            // The visible pill is centred in the window with room for the shadow.
            let body = NSRect::new(
                NSPoint::new(9.0, (full.size.height - 46.0) / 2.0 + 6.0),
                NSSize::new(full.size.width - 18.0, 34.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(body, 17.0, 17.0);
            let shadow = NSShadow::new();
            shadow.setShadowBlurRadius(6.0);
            shadow.setShadowOffset(NSSize::new(0.0, -1.0));
            shadow.setShadowColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.28)));
            shadow.set();
            NSColor::colorWithSRGBRed_green_blue_alpha(0.945, 0.945, 0.945, 1.0).set();
            path.fill();

            // A round badge on the left — red with the count, green with a tick when clean —
            // and the app name beside it, like Grammarly's floating button.
            let badge = NSRect::new(
                NSPoint::new(body.origin.x + 6.0, body.origin.y + 6.0),
                NSSize::new(22.0, 22.0),
            );
            let no_shadow = NSShadow::new();
            no_shadow.set();
            let fill = match pill {
                Look::Issues(_) => NSColor::colorWithSRGBRed_green_blue_alpha(0.90, 0.33, 0.29, 1.0),
                Look::Clean => NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.53, 0.42, 1.0),
                Look::Idle => NSColor::colorWithSRGBRed_green_blue_alpha(0.55, 0.55, 0.55, 1.0),
            };
            fill.set();
            NSBezierPath::bezierPathWithOvalInRect(badge).fill();
            let glyph = match pill {
                Look::Issues(n) if n > 99 => "99+".to_string(),
                Look::Issues(n) => n.to_string(),
                Look::Clean => "✓".to_string(),
                Look::Idle => "✎".to_string(),
            };
            let draw = |text: &str, size: f64, color: &NSColor, centre_in: Option<NSRect>, at_x: f64| {
                let font = unsafe { NSFont::boldSystemFontOfSize(size) };
                let attrs = objc2_foundation::NSDictionary::from_slices(
                    &[unsafe { objc2_app_kit::NSFontAttributeName }, unsafe {
                        objc2_app_kit::NSForegroundColorAttributeName
                    }],
                    &[&*font as &objc2::runtime::AnyObject, color as &objc2::runtime::AnyObject],
                );
                let ns = NSString::from_str(text);
                let size = unsafe { ns.sizeWithAttributes(Some(&attrs)) };
                let at = match centre_in {
                    Some(r) => NSPoint::new(
                        r.origin.x + (r.size.width - size.width) / 2.0,
                        r.origin.y + (r.size.height - size.height) / 2.0,
                    ),
                    None => NSPoint::new(at_x, body.origin.y + (body.size.height - size.height) / 2.0),
                };
                unsafe { ns.drawAtPoint_withAttributes(at, Some(&attrs)) };
            };
            draw(&glyph, if glyph.len() > 2 { 9.0 } else { 12.0 }, &NSColor::whiteColor(), Some(badge), 0.0);
            draw("write", 12.0, &NSColor::blackColor(), None, badge.origin.x + badge.size.width + 6.0);
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            crate::hovertip::hide();
            let mouse = NSEvent::mouseLocation();
            super::pill::on_mouse_down((mouse.x, mouse.y));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, _event: &NSEvent) {
            let mouse = NSEvent::mouseLocation();
            super::pill::on_mouse_dragged((mouse.x, mouse.y));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let mouse = NSEvent::mouseLocation();
            if super::pill::on_mouse_up((mouse.x, mouse.y)) {
                crate::log("pill clicked");
                crate::card::open_current();
            }
        }

        #[unsafe(method(clicked:))]
        fn clicked(&self, _sender: &objc2::runtime::AnyObject) {
            crate::log("pill clicked");
            crate::card::open_current();
        }
    }
);

impl Button {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

thread_local! {
    static PILL: RefCell<Option<Rc<Pill>>> = const { RefCell::new(None) };
}

fn look_of(_button: &Button) -> Look {
    PILL.with(|p| p.borrow().as_ref().map(|pill| *pill.look.borrow()).unwrap_or(Look::Idle))
}

fn on_mouse_down(mouse: (f64, f64)) {
    PILL.with(|p| {
        let Ok(p) = p.try_borrow() else { return };
        let Some(pill) = p.as_ref() else { return };
        let origin = pill.panel.frame().origin;
        pill.drag.borrow_mut().begin(mouse, (origin.x, origin.y));
    });
}

fn on_mouse_dragged(mouse: (f64, f64)) {
    PILL.with(|p| {
        let Ok(p) = p.try_borrow() else { return };
        let Some(pill) = p.as_ref() else { return };
        let mtm = MainThreadMarker::new().unwrap();
        let screens = crate::drag::screen_visible_frames(mtm);
        let moved = pill.drag.borrow_mut().drag(mouse, (WIDTH, HEIGHT), &screens);
        if let Some((x, y)) = moved {
            pill.panel.setFrameOrigin(NSPoint::new(x, y));
        }
    });
}

fn on_mouse_up(mouse: (f64, f64)) -> bool {
    let outcome = PILL.with(|p| {
        let Ok(p) = p.try_borrow() else { return crate::drag::DragEnd::None };
        let Some(pill) = p.as_ref() else { return crate::drag::DragEnd::None };
        let mtm = MainThreadMarker::new().unwrap();
        let screens = crate::drag::screen_visible_frames(mtm);
        let end = pill.drag.borrow_mut().end(mouse, (WIDTH, HEIGHT), &screens);
        if let crate::drag::DragEnd::Dragged { origin: (x, y), offset: (dx, dy) } = end {
            pill.panel.setFrameOrigin(NSPoint::new(x, y));
            crate::log(&format!("pill dragged to {x:.0},{y:.0} offset {dx:.0},{dy:.0}"));
        }
        end
    });
    matches!(outcome, crate::drag::DragEnd::Clicked)
}

impl Pill {
    pub fn new(mtm: MainThreadMarker) -> Option<Rc<Pill>> {
        let screens = NSScreen::screens(mtm);
        if screens.count() == 0 {
            return None;
        }
        let main = screens.objectAtIndex(0);
        let frame = main.frame();
        let x = frame.size.width - 1615.0;
        let y = frame.size.height * 0.6713; // measured: CG y 488 on a 1600-tall screen

        let panel = unsafe {
            NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                NSRect::new(NSPoint::new(x, y), NSSize::new(WIDTH, HEIGHT)),
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            )
        };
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

        let view = Button::new(mtm, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, HEIGHT)));
        view.setBordered(false);
        view.setTransparent(true);
        let target: &objc2::runtime::AnyObject = unsafe { &*(&*view as *const Button as *const objc2::runtime::AnyObject) };
        unsafe {
            view.setTarget(Some(target));
            view.setAction(Some(sel!(clicked:)));
        }
        panel.setContentView(Some(&view));
        crate::hovertip::attach(&view, "write: the number of suggestions in this text. Click to open the assistant (Control+G), or drag to move.");

        let pill = Rc::new(Pill {
            panel,
            view,
            look: RefCell::new(Look::Idle),
            shown: RefCell::new(false),
            owner: RefCell::new(None),
            drag: RefCell::new(crate::drag::DragState::new()),
        });
        PILL.with(|p| *p.borrow_mut() = Some(pill.clone()));
        Some(pill)
    }

    fn redraw(&self) {
        self.view.setNeedsDisplay();
    }

    pub fn set(&self, issues: Option<usize>, has_text: bool) {
        let look = match issues {
            Some(0) if has_text => Look::Clean,
            Some(n) if n > 0 => Look::Issues(n),
            _ if has_text => Look::Clean,
            _ => Look::Idle,
        };
        if *self.look.borrow() != look {
            *self.look.borrow_mut() = look;
            self.redraw();
            crate::snapshot(&self.view, "pill");
        }
    }

    /// Keep the user's dragged offset while staying in the same field, and reset cleanly when
    /// switching to a different field or window.
    pub fn sync_target(&self, target: &crate::ax::TextTarget) {
        if self.drag.borrow().is_dragging() && crate::drag::left_mouse_down() {
            return;
        }
        let mut owner = self.owner.borrow_mut();
        if !owner.as_ref().is_some_and(|o| o.same_element(target)) {
            self.drag.borrow_mut().reset_offset();
            *owner = Some(target.clone());
        }
    }

    /// Sit inside the bottom-right corner of the field (AX rect, top-left origin) plus any
    /// user-dragged offset, clamped on-screen and following the window as it moves.
    pub fn place_at_field(&self, field: (f64, f64, f64, f64)) {
        let Some(base) = crate::drag::pill_default_origin(field, crate::overlay::primary_height(), (WIDTH, HEIGHT)) else {
            return;
        };
        let mut drag = self.drag.borrow_mut();
        if drag.is_dragging() {
            if crate::drag::left_mouse_down() {
                return;
            }
            drag.cancel_stale_drag();
        }
        let mtm = MainThreadMarker::new().unwrap();
        let screens = crate::drag::screen_visible_frames(mtm);
        let (x, y) = drag.place(base, (WIDTH, HEIGHT), &screens);
        let now = self.panel.frame().origin;
        if (now.x - x).abs() > 0.5 || (now.y - y).abs() > 0.5 {
            self.panel.setFrameOrigin(NSPoint::new(x, y));
        }
    }

    pub fn show(&self) {
        if *self.shown.borrow() {
            return;
        }
        *self.shown.borrow_mut() = true;
        self.panel.orderFrontRegardless();
    }

    pub fn hide(&self) {
        if *self.shown.borrow() {
            *self.shown.borrow_mut() = false;
            self.panel.orderOut(None);
        }
    }
}

/// The button's window frame while it is shown, for anchoring the assistant above it.
pub fn frame() -> Option<NSRect> {
    PILL.with(|p| {
        let p = p.try_borrow().ok()?;
        let pill = p.as_ref()?;
        (*pill.shown.borrow()).then(|| pill.panel.frame())
    })
}

/// The window is never key, so the button needs its own click handling through the panel.
pub fn install_click_handler() {
    // The button's action is wired in `new`; nothing else needed here.
}
