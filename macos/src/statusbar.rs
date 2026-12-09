//! Menu-bar item: template glyph and a menu laid out like Grammarly Desktop's.

use std::cell::RefCell;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{
    define_class, msg_send, sel, AllocAnyThread, ClassType, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags,
    NSImage, NSLineCapStyle, NSLineJoinStyle, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSWorkspace,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::settings::{self, Settings};
use crate::{card, with_state, State};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WriteMenuTarget"]
    pub struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(chosen:))]
        fn chosen(&self, sender: &NSMenuItem) {
            handle(MainThreadMarker::new().unwrap(), sender.tag());
        }
    }
);

thread_local! {
    static TARGET: RefCell<Option<Retained<MenuTarget>>> = const { RefCell::new(None) };
    static ITEM: RefCell<Option<Retained<NSStatusItem>>> = const { RefCell::new(None) };
    static ROOT: RefCell<Option<Rc<RefCell<State>>>> = const { RefCell::new(None) };
}

/// Grammarly's status item is 34 pt wide.
const ITEM_LENGTH: f64 = 34.0;
/// Where "Give Feedback" and "Report issue" go (from `git remote get-url origin`).
const ISSUES_URL: &str = "https://github.com/lortiz5122/WriteApp/issues/new";

pub struct StatusBar {
    _item: Retained<NSStatusItem>,
}

pub fn wire(state: Rc<RefCell<State>>) {
    ROOT.with(|r| *r.borrow_mut() = Some(state));
    let mtm = MainThreadMarker::new().unwrap();
    let target: Retained<MenuTarget> =
        unsafe { msg_send![MenuTarget::class(), new] };
    TARGET.with(|t| *t.borrow_mut() = Some(target.clone()));
    std::mem::forget(target);
    rebuild();
}

impl StatusBar {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let _ = mtm;
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(ITEM_LENGTH);
        set_glyph(&item, settings::load().enabled);
        ITEM.with(|slot| slot.borrow_mut().replace(item.clone()));
        Self { _item: item }
    }
}

/// Bundle and name of the app being written in; survives the focus loss opening the menu causes.
fn here_app() -> Option<(String, String)> {
    crate::current_state().and_then(|s| {
        let s = s.borrow();
        let bundle = s.last_bundle.clone()?;
        let name = if s.last_app_name.is_empty() { bundle.clone() } else { s.last_app_name.clone() };
        Some((bundle, name))
    })
}

/// The status glyph: a circle outline with a "w" inside, drawn in black as a template image so
/// macOS tints it for the menu bar. Turned off everywhere, the same glyph at 40% alpha.
fn glyph(enabled: bool) -> Retained<NSImage> {
    let alpha = if enabled { 1.0 } else { 0.4 };
    let draw = RcBlock::new(move |_rect: NSRect| -> Bool {
        NSColor::colorWithWhite_alpha(0.0, alpha).set();
        let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
            NSPoint::new(1.3, 1.3),
            NSSize::new(15.4, 15.4),
        ));
        ring.setLineWidth(1.6);
        ring.stroke();
        let w = NSBezierPath::bezierPath();
        w.moveToPoint(NSPoint::new(5.0, 11.6));
        w.lineToPoint(NSPoint::new(6.9, 5.8));
        w.lineToPoint(NSPoint::new(9.0, 10.0));
        w.lineToPoint(NSPoint::new(11.1, 5.8));
        w.lineToPoint(NSPoint::new(13.0, 11.6));
        w.setLineWidth(1.5);
        w.setLineCapStyle(NSLineCapStyle::Round);
        w.setLineJoinStyle(NSLineJoinStyle::Round);
        w.stroke();
        Bool::YES
    });
    let image =
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(18.0, 18.0), false, &draw);
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(&NSString::from_str("write")));
    image
}

fn set_glyph(item: &NSStatusItem, enabled: bool) {
    if let Some(button) = item.button(MainThreadMarker::new().unwrap()) {
        button.setTitle(&NSString::from_str(""));
        button.setImage(Some(&glyph(enabled)));
    }
}

fn open_issues() {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(ISSUES_URL)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

fn reset_state() {
    with_state(|s| s.invalidate());
}

fn handle(mtm: MainThreadMarker, tag: isize) {
    match tag {
        1 => {
            let cfg = settings::update(|c| c.enabled = !c.enabled);
            with_state(|s| s.enabled = cfg.enabled);
            reset_state();
        }
        10..=13 => {
            settings::update(|c| match tag {
                10 => c.correctness = !c.correctness,
                11 => c.clarity = !c.clarity,
                12 => c.delivery = !c.delivery,
                _ => c.engagement = !c.engagement,
            });
            reset_state();
        }
        20 => {
            if let Some(root) = ROOT.with(|r| r.borrow().clone()) {
                card::open(&root);
            }
        }
        21 => card::open_settings(),
        22 => {
            // Turn off (or back on) in this app, until turned on again.
            let Some((bundle, _)) = here_app() else { return };
            settings::update(|c| {
                if c.is_blocked(&bundle) {
                    c.blocked.retain(|b| *b != bundle);
                    c.paused_until.remove(&bundle);
                } else {
                    c.blocked.push(bundle.clone());
                }
            });
            reset_state();
        }
        23 => {
            // Off in this app for an hour; tick() turns it back on when the time is up, even
            // after a restart.
            let Some((bundle, _)) = here_app() else { return };
            settings::update(|c| {
                c.paused_until.insert(bundle.clone(), settings::now_secs() + 3600);
            });
            reset_state();
        }
        24 => {
            crate::log("menu: open write");
            card::open_current();
        }
        25 => {
            settings::update(|c| c.show_pill = !c.show_pill);
        }
        40 | 41 => open_issues(),
        30 => unsafe { objc2_app_kit::NSApplication::sharedApplication(mtm).terminate(None) },
        _ => {}
    }
    rebuild();
    crate::prefs::refresh();
}

fn build_menu(mtm: MainThreadMarker, target: &MenuTarget) -> Retained<NSMenu> {
    let cfg = settings::load();

    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);

    // What each item does, shown when the pointer rests on it.
    let tip = |tag: isize| match tag {
        22 => "Stop or start checking text in this app",
        23 => "Stop checking text in this app for one hour",
        24 => "Open the assistant: suggestions, Fix all, Humanizer and the AI tools",
        25 => "Show the floating write button at the corner of the field you type in",
        21 => "Turn checks on or off, set shortcuts, the AI model and blocked apps",
        40 => "Tell us what you think of write",
        41 => "Report something that does not work",
        30 => "Quit write until the next login",
        _ => "",
    };
    let add = |title: &str, key: &str, tag: isize, checked: bool| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(title),
                Some(sel!(chosen:)),
                &NSString::from_str(key),
            )
        };
        let _: () = unsafe { msg_send![&item, setTarget: &*target as &objc2::runtime::AnyObject] };
        item.setTag(tag);
        if !tip(tag).is_empty() {
            item.setToolTip(Some(&NSString::from_str(tip(tag))));
        }
        item.setState(if checked {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        menu.addItem(&item);
        item
    };

    // Same items and order as Grammarly Desktop's menu; the per-app switches appear only while
    // a supported app is focused. "Turn off everywhere", the category switches (tags 1, 10-13)
    // and "Rewrite selection" (tag 20) are handled but live in the Settings window, not here.
    if let Some((bundle, name)) = here_app() {
        if cfg.is_blocked(&bundle) {
            add(&format!("Turn on write in {name}"), "", 22, false);
        } else {
            add(&format!("Turn off write in {name}"), "", 22, false);
            add(&format!("Turn off write in {name} for 1 hour"), "", 23, false);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    // AppKit draws ⌃G on the right; the global hotkey itself is registered elsewhere.
    add("Open write", "g", 24, false).setKeyEquivalentModifierMask(NSEventModifierFlags::Control);
    add("Show while writing", "", 25, cfg.show_pill);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Settings...", ",", 21, false);
    add("Give Feedback", "", 40, false);
    add("Report issue", "", 41, false);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    add("Quit", "q", 30, false);
    menu
}

pub fn rebuild() {
    let mtm = MainThreadMarker::new().unwrap();
    let Some(target) = TARGET.with(|t| t.borrow().clone()) else {
        return;
    };
    let bar = NSStatusBar::systemStatusBar();
    let item = ITEM.with(|slot| {
        let mut slot = slot.borrow_mut();
        let item = slot
            .take()
            .unwrap_or_else(|| bar.statusItemWithLength(ITEM_LENGTH));
        let menu = build_menu(mtm, &target);
        item.setMenu(Some(&menu));
        set_glyph(&item, settings::load().enabled);
        slot.replace(item.clone());
        item
    });
    let _ = item;
    let _ = Settings::default;
}
