//! Transparent, click-through underline windows drawn over the focused text field.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSPanel, NSScreen, NSView, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

pub const COLORS: [(f64, f64, f64, f64); 4] = [
    // Sampled from the real Grammarly underlines on this Mac (GRAMMARLY-STUDY.md section 8).
    (0.929, 0.541, 0.506, 1.0), // correctness — #ED8A81
    (0.239, 0.596, 0.898, 1.0), // clarity — blue
    (0.957, 0.757, 0.306, 1.0), // delivery — #F4C14E
    (0.549, 0.820, 0.373, 1.0), // engagement — #8CD15F
];

/// Solid 3 device px = 1.5 pt at 2x Retina, per GRAMMARLY-STUDY.md section 8.
const UNDERLINE_THICKNESS_PT: f64 = 1.5;

#[derive(Clone, Debug)]
pub struct Mark {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub severity: usize,
    pub active: bool,
    pub alert_index: usize,
}

impl Mark {
    pub fn approx_eq(&self, other: &Mark) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.w - other.w).abs() < 0.5
            && (self.h - other.h).abs() < 0.5
            && self.severity == other.severity
            && self.alert_index == other.alert_index
            && self.active == other.active
    }
}

pub struct Paint {
    marks: RefCell<Vec<Mark>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[name = "WritUnderlineView"]
    #[ivars = Paint]
    pub struct UnderlineView;

    impl UnderlineView {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let marks = self.ivars().marks.borrow();
            if marks.is_empty() {
                return;
            }
            for m in marks.iter() {
                let color = COLORS[m.severity.min(3)];
                let c = NSColor::colorWithSRGBRed_green_blue_alpha(
                    color.0, color.1, color.2, color.3,
                );
                if m.active {
                    // The suggestion whose card is open is tinted, as Grammarly does.
                    NSColor::colorWithSRGBRed_green_blue_alpha(color.0, color.1, color.2, 0.22).set();
                    NSBezierPath::fillRect(NSRect::new(NSPoint::new(m.x, m.y), NSSize::new(m.w.max(1.0), m.h)));
                }
                c.set();
                let thickness = UNDERLINE_THICKNESS_PT;
                let rect = NSRect::new(
                    NSPoint::new(m.x, m.y - thickness),
                    NSSize::new(m.w.max(1.0), thickness),
                );
                NSBezierPath::fillRect(rect);
            }
        }
    }
);

impl UnderlineView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>();
        let this = this.set_ivars(Paint {
            marks: RefCell::new(Vec::new()),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// One overlay panel per screen, all raised above normal windows.
pub struct Overlay {
    panels: Vec<Retained<NSPanel>>,
    views: Vec<Retained<UnderlineView>>,
    screen_frames: Vec<NSRect>,
}

pub fn primary_height() -> f64 {
    let mtm = MainThreadMarker::new().unwrap();
    let screens = NSScreen::screens(mtm);
    if screens.count() == 0 {
        return 0.0;
    }
    screens.objectAtIndex(0).frame().size.height
}

fn build_panels(
    mtm: MainThreadMarker,
) -> (Vec<Retained<NSPanel>>, Vec<Retained<UnderlineView>>, Vec<NSRect>) {
    let screens = NSScreen::screens(mtm);
    let mut panels = Vec::new();
    let mut views = Vec::new();
    let mut frames = Vec::new();
    for i in 0..screens.count() {
        let frame = screens.objectAtIndex(i).frame();
        let panel = unsafe {
            NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        panel.setLevel(objc2_app_kit::NSFloatingWindowLevel + 1);
        panel.setCollectionBehavior(
            objc2_app_kit::NSWindowCollectionBehavior::CanJoinAllSpaces
                | objc2_app_kit::NSWindowCollectionBehavior::Stationary
                | objc2_app_kit::NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let view = UnderlineView::new(mtm, NSRect::new(NSPoint::new(0.0, 0.0), frame.size));
        panel.setContentView(Some(&view));
        panel.orderFrontRegardless();
        crate::log(&format!(
            "overlay panel {i} frame={:?} visible={} screens={}",
            frame,
            panel.isVisible(),
            screens.count()
        ));
        panels.push(panel);
        views.push(view);
        frames.push(frame);
    }
    (panels, views, frames)
}

impl Overlay {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let (panels, views, screen_frames) = build_panels(mtm);
        Self {
            panels,
            views,
            screen_frames,
        }
    }

    fn sync_screens(&mut self) {
        let mtm = MainThreadMarker::new().unwrap();
        let screens = NSScreen::screens(mtm);
        let mut changed = screens.count() != self.screen_frames.len();
        if !changed {
            for i in 0..screens.count() {
                let f = screens.objectAtIndex(i).frame();
                let old = self.screen_frames[i];
                if (f.origin.x - old.origin.x).abs() > 0.5
                    || (f.origin.y - old.origin.y).abs() > 0.5
                    || (f.size.width - old.size.width).abs() > 0.5
                    || (f.size.height - old.size.height).abs() > 0.5
                {
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            for p in &self.panels {
                p.orderOut(None);
            }
            let (panels, views, screen_frames) = build_panels(mtm);
            self.panels = panels;
            self.views = views;
            self.screen_frames = screen_frames;
        }
    }

    /// `marks` carry AX (top-left) global coordinates; convert to Cocoa once per screen.
    pub fn set(&mut self, marks: Vec<Mark>) {
        self.sync_screens();
        let primary = primary_height();
        for (i, view) in self.views.iter().enumerate() {
            let Some(frame) = self.screen_frames.get(i) else {
                continue;
            };
            let origin = frame.origin;
            let size = frame.size;
            let local: Vec<Mark> = marks
                .iter()
                .filter_map(|m| {
                    let cx = m.x;
                    let cy = primary - (m.y + m.h);
                    let in_x = cx + m.w >= origin.x - 4.0 && cx <= origin.x + size.width + 4.0;
                    let in_y = cy >= origin.y - 10.0 && cy <= origin.y + size.height + 10.0;
                    if in_x && in_y {
                        Some(Mark {
                            x: cx - origin.x,
                            y: cy - origin.y,
                            ..m.clone()
                        })
                    } else {
                        None
                    }
                })
                .collect();
            *view.ivars().marks.borrow_mut() = local;
            view.setNeedsDisplay(true);
            if let Some(p) = self.panels.get(i) {
                p.orderFrontRegardless();
            }
        }
    }

    pub fn clear(&self) {
        for view in &self.views {
            if !view.ivars().marks.borrow().is_empty() {
                view.ivars().marks.borrow_mut().clear();
                view.setNeedsDisplay(true);
            }
        }
    }

    #[allow(dead_code)]
    pub fn hide(&self) {
        for p in &self.panels {
            p.orderOut(None);
        }
    }

    #[allow(dead_code)]
    pub fn show(&self) {
        for p in &self.panels {
            p.orderFrontRegardless();
        }
    }
}

#[allow(dead_code)]
fn _s(_: Retained<NSString>) {}
