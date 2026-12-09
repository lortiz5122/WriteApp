//! The Settings window, laid out like Grammarly Desktop's: a "Settings" heading, three text
//! tabs (Customization, Account, Block List) and a scrolling list of rows with switches and
//! links. Every change is saved at once and takes effect on the next tick, with no restart.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSApplication, NSAttributedStringNSStringDrawing,
    NSBackingStoreType, NSBezierPath, NSBorderType, NSButton, NSColor, NSEvent,
    NSEventModifierFlags, NSFont, NSLineBreakMode, NSPopUpButton, NSScrollView, NSStringDrawingDeprecated, NSStringDrawingOptions,
    NSTextAlignment, NSTextField, NSView, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString, NSURL,
};

use crate::settings::{self, Provider};

/// Window size, as measured on Grammarly Desktop 1.213.
const W: f64 = 432.0;
const H: f64 = 550.0;
const MARGIN: f64 = 32.0;
/// Top of the tab text, and the top of the scrolling list under the tab divider.
const TAB_Y: f64 = 122.0;
const LIST_TOP: f64 = 149.0;
const TOGGLE_W: f64 = 34.0;
const TOGGLE_H: f64 = 20.0;

type Rgb = (f64, f64, f64);

const fn hex(v: u32) -> Rgb {
    (
        ((v >> 16) & 0xff) as f64 / 255.0,
        ((v >> 8) & 0xff) as f64 / 255.0,
        (v & 0xff) as f64 / 255.0,
    )
}

const GREEN: Rgb = hex(0x367C6F);
const INK: Rgb = hex(0x1C1C1C);
const TAB_GREY: Rgb = hex(0x555555);
const DESC_GREY: Rgb = hex(0x6B6B6B);
const RULE: Rgb = hex(0xD9D9D9);
const OFF_TRACK: Rgb = hex(0xC4C4C4);
const WHITE: Rgb = hex(0xFFFFFF);

/// Control tags.
const ENABLED: isize = 1;
const CORRECTNESS: isize = 2;
const CLARITY: isize = 3;
const DELIVERY: isize = 4;
const ENGAGEMENT: isize = 5;
const AI: isize = 6;
const SHOW_PILL: isize = 7;
/// The read-only "Launch at startup" switch.
const LOGIN: isize = 8;
const OPEN_FILE: isize = 21;
const PROVIDER: isize = 23;
const EXPERIENTIAL_KEY: isize = 24;
const MODEL: isize = 25;
const EFFORT: isize = 26;
const CLI_PATH: isize = 27;
const TURN_ON_ALL: isize = 22;
const POPUP_W: f64 = 196.0;
/// Tabs are 100, 101, 102; "Turn on" links are 1000 + the entry's index.
const TAB_BASE: isize = 100;
const TURN_ON_BASE: isize = 1000;

const TABS: [&str; 3] = ["Customization", "Account", "Block List"];

fn rgba(c: Rgb, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, alpha)
}

fn font(size: f64, bold: bool) -> Retained<NSFont> {
    if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    }
}

/// Attributed text in one font and colour.
fn astr(text: &str, size: f64, bold: bool, c: Rgb) -> Retained<NSAttributedString> {
    let f = font(size, bold);
    let color = rgba(c, 1.0);
    let ns = NSString::from_str(text);
    unsafe {
        let keys = [objc2_app_kit::NSFontAttributeName, objc2_app_kit::NSForegroundColorAttributeName];
        let vals: [&AnyObject; 2] = [&*f, &*color];
        let dict = NSDictionary::from_slices(&keys, &vals);
        NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &ns, Some(&dict))
    }
}

/// Height of `text` wrapped to `width`.
fn height_of(text: &str, width: f64, size: f64, bold: bool) -> f64 {
    let f = font(size, bold);
    let attrs = NSDictionary::from_slices(
        &[unsafe { objc2_app_kit::NSFontAttributeName }],
        &[&*f as &AnyObject],
    );
    let ns = NSString::from_str(text);
    let rect = unsafe {
        ns.boundingRectWithSize_options_attributes(
            NSSize::new(width, f64::MAX),
            NSStringDrawingOptions::UsesLineFragmentOrigin,
            Some(&attrs),
        )
    };
    rect.size.height.ceil().max(size + 4.0)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

/// A label; `wrap` lets it run onto more lines inside its frame.
fn text(mtm: MainThreadMarker, s: &str, size: f64, bold: bool, c: Rgb, frame: NSRect, wrap: bool) -> Retained<NSTextField> {
    let ns = NSString::from_str(s);
    let l = if wrap {
        NSTextField::wrappingLabelWithString(&ns, mtm)
    } else {
        let l = NSTextField::labelWithString(&ns, mtm);
        l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        l
    };
    l.setFont(Some(&font(size, bold)));
    l.setTextColor(Some(&rgba(c, 1.0)));
    l.setSelectable(false);
    l.setFrame(frame);
    l
}

#[derive(Default)]
pub struct Paint {
    /// Rectangles to fill: frame, colour, corner radius.
    fills: RefCell<Vec<(NSRect, Rgb, f64)>>,
    /// Paint the whole view white first.
    background: Cell<bool>,
}

define_class!(
    /// A flipped view that paints a white ground, dividers and the green button shape.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WritePrefsCanvas"]
    #[ivars = Paint]
    pub struct Canvas;

    impl Canvas {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            if self.ivars().background.get() {
                rgba(WHITE, 1.0).set();
                NSBezierPath::fillRect(self.bounds());
            }
            for (r, c, radius) in self.ivars().fills.borrow().iter() {
                rgba(*c, 1.0).set();
                if *radius > 0.0 {
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(*r, *radius, *radius).fill();
                } else {
                    NSBezierPath::fillRect(*r);
                }
            }
        }

        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }
    }
);

impl Canvas {
    fn new(mtm: MainThreadMarker, frame: NSRect, background: bool) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(Paint {
            fills: RefCell::new(Vec::new()),
            background: Cell::new(background),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_fills(&self, fills: Vec<(NSRect, Rgb, f64)>) {
        *self.ivars().fills.borrow_mut() = fills;
        self.setNeedsDisplay(true);
    }
}

pub struct ToggleState {
    on: Cell<bool>,
    enabled: Cell<bool>,
    /// False for a switch that only shows a state (Launch at startup).
    interactive: Cell<bool>,
    tag: Cell<isize>,
    label: RefCell<String>,
}

define_class!(
    /// A green switch like Grammarly's. NSSwitch always draws in the system accent colour and
    /// has no tint setter, so the switch is drawn here.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WritePrefsToggle"]
    #[ivars = ToggleState]
    pub struct Toggle;

    impl Toggle {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let s = self.ivars();
            let b = self.bounds();
            let track = rect(0.0, ((b.size.height - TOGGLE_H) / 2.0).floor(), TOGGLE_W, TOGGLE_H);
            let alpha = if s.enabled.get() { 1.0 } else { 0.4 };
            rgba(if s.on.get() { GREEN } else { OFF_TRACK }, alpha).set();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(track, TOGGLE_H / 2.0, TOGGLE_H / 2.0).fill();
            let d = TOGGLE_H - 4.0;
            let x = if s.on.get() { TOGGLE_W - d - 2.0 } else { 2.0 };
            rgba(WHITE, 1.0).set();
            NSBezierPath::bezierPathWithOvalInRect(rect(x, track.origin.y + 2.0, d, d)).fill();
        }

        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.press();
        }

        #[unsafe(method(isAccessibilityElement))]
        fn ax_element(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityRole))]
        fn ax_role(&self) -> Retained<NSString> {
            NSString::from_str("AXCheckBox")
        }

        #[unsafe(method_id(accessibilitySubrole))]
        fn ax_subrole(&self) -> Retained<NSString> {
            NSString::from_str("AXSwitch")
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn ax_label(&self) -> Retained<NSString> {
            NSString::from_str(&self.ivars().label.borrow())
        }

        #[unsafe(method_id(accessibilityValue))]
        fn ax_value(&self) -> Retained<NSNumber> {
            NSNumber::numberWithBool(self.ivars().on.get())
        }

        #[unsafe(method(isAccessibilityEnabled))]
        fn ax_enabled(&self) -> bool {
            self.ivars().enabled.get() && self.ivars().interactive.get()
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl Toggle {
    fn new(mtm: MainThreadMarker, frame: NSRect, tag: isize, on: bool, enabled: bool, interactive: bool, label: &str) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ToggleState {
            on: Cell::new(on),
            enabled: Cell::new(enabled),
            interactive: Cell::new(interactive),
            tag: Cell::new(tag),
            label: RefCell::new(label.to_string()),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn press(&self) -> bool {
        let s = self.ivars();
        if !s.enabled.get() || !s.interactive.get() {
            return false;
        }
        s.on.set(!s.on.get());
        self.setNeedsDisplay(true);
        changed(s.tag.get(), s.on.get());
        true
    }
}

define_class!(
    /// The Settings window; closes on Command-W (write has no main menu to provide it).
    #[unsafe(super(objc2_app_kit::NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "WritePrefsWindow"]
    pub struct PrefsWindow;

    impl PrefsWindow {
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let flags = event
                .modifierFlags()
                .intersection(NSEventModifierFlags::DeviceIndependentFlagsMask);
            let key = event
                .charactersIgnoringModifiers()
                .map(|s| s.to_string())
                .unwrap_or_default();
            if flags == NSEventModifierFlags::Command && key.eq_ignore_ascii_case("w") {
                self.performClose(None);
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: event] }
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WritePrefsTarget"]
    pub struct PrefsTarget;

    unsafe impl NSObjectProtocol for PrefsTarget {}

    impl PrefsTarget {
        #[unsafe(method(changed:))]
        fn changed(&self, sender: &NSButton) {
            changed(sender.tag(), false);
        }

        #[unsafe(method(tab:))]
        fn tab(&self, sender: &NSButton) {
            select_tab((sender.tag() - TAB_BASE).clamp(0, 2) as usize);
        }

        #[unsafe(method(popupChanged:))]
        fn popup_changed(&self, sender: &NSPopUpButton) {
            let idx = sender.indexOfSelectedItem();
            if idx >= 0 {
                popup_selected(sender.tag(), idx as usize);
            }
        }
    }
);

/// An app write is turned off in, as listed on the Block List tab.
#[derive(Clone)]
enum Entry {
    Blocked(String),
    Paused(String),
}

struct Prefs {
    window: Retained<PrefsWindow>,
    root: Retained<Canvas>,
    tabs: Vec<Retained<NSButton>>,
    page: Retained<Canvas>,
    tab: Cell<usize>,
    /// What each "Turn on" link refers to, by its tag.
    entries: RefCell<Vec<Entry>>,
    /// Option IDs behind each NSPopUpButton on the active tab, keyed by tag.
    popups: RefCell<HashMap<isize, Vec<String>>>,
    /// The current page's views, and the previous page's: a control that rebuilt the page
    /// from its own click must stay alive until that click has returned.
    views: RefCell<Vec<Retained<NSView>>>,
    retired: RefCell<Vec<Retained<NSView>>>,
    target: Retained<PrefsTarget>,
}

thread_local! {
    static PREFS: RefCell<Option<Prefs>> = const { RefCell::new(None) };
}

fn build(mtm: MainThreadMarker) -> Prefs {
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView;
    let window: Retained<PrefsWindow> = unsafe {
        msg_send![
            mtm.alloc::<PrefsWindow>(),
            initWithContentRect: rect(0.0, 0.0, W, H),
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    // The window is kept and reused; AppKit must not free it on close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("write Settings"));
    window.setTitlebarAppearsTransparent(true);
    window.setBackgroundColor(Some(&rgba(WHITE, 1.0)));
    let light = unsafe { objc2_app_kit::NSAppearanceNameAqua };
    if let Some(appearance) = NSAppearance::appearanceNamed(light) {
        window.setAppearance(Some(&appearance));
    }

    let root = Canvas::new(mtm, rect(0.0, 0.0, W, H), true);
    window.setContentView(Some(&root));
    let target: Retained<PrefsTarget> = unsafe { msg_send![PrefsTarget::class(), new] };
    let any: &AnyObject = &target;

    // Name and version, small and grey at the right of the title bar.
    let version = text(
        mtm,
        &format!("write  ({})", env!("CARGO_PKG_VERSION")),
        11.0,
        false,
        DESC_GREY,
        rect(W - 12.0 - 160.0, 7.0, 160.0, 15.0),
        false,
    );
    version.setAlignment(NSTextAlignment::Right);
    root.addSubview(&version);

    root.addSubview(&text(mtm, "Settings", 28.0, true, INK, rect(MARGIN - 2.0, 55.0, W - 2.0 * MARGIN, 36.0), false));

    let mut tabs = Vec::new();
    for (i, name) in TABS.iter().enumerate() {
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(name), Some(any), Some(sel!(tab:)), mtm)
        };
        b.setBordered(false);
        b.setTag(TAB_BASE + i as isize);
        root.addSubview(&b);
        tabs.push(b);
    }

    let list = NSScrollView::initWithFrame(mtm.alloc(), rect(0.0, LIST_TOP, W, H - LIST_TOP));
    list.setDrawsBackground(false);
    list.setBorderType(NSBorderType::NoBorder);
    list.setHasVerticalScroller(true);
    list.setAutohidesScrollers(true);
    let page = Canvas::new(mtm, rect(0.0, 0.0, W, H - LIST_TOP), false);
    list.setDocumentView(Some(&page));
    root.addSubview(&list);

    window.center();
    Prefs {
        window,
        root,
        tabs,
        page,
        tab: Cell::new(0),
        entries: RefCell::new(Vec::new()),
        popups: RefCell::new(HashMap::new()),
        views: RefCell::new(Vec::new()),
        retired: RefCell::new(Vec::new()),
        target,
    }
}

/// What sits at the right end of a row.
enum Control<'a> {
    None,
    Toggle { tag: isize, on: bool, enabled: bool, interactive: bool },
    Link { title: &'a str, tag: isize },
    Popup { tag: isize, items: Vec<(String, String)>, selected: String },
    /// Grey text, such as a shortcut.
    Text(&'a str),
}

/// Lays out one tab's rows top to bottom in the scrolling page.
struct Page<'a> {
    mtm: MainThreadMarker,
    target: &'a AnyObject,
    y: f64,
    fills: Vec<(NSRect, Rgb, f64)>,
    views: Vec<Retained<NSView>>,
    popups: HashMap<isize, Vec<String>>,
    /// A divider goes above the next row (there is none under a section header).
    divider: bool,
}

impl Page<'_> {
    fn add(&mut self, v: &NSView) {
        self.views.push(v.retain());
    }

    fn rule(&mut self) {
        if self.divider {
            self.fills.push((rect(MARGIN, self.y, W - 2.0 * MARGIN, 1.0), RULE, 0.0));
            self.y += 1.0;
            self.divider = false;
        }
    }

    fn link(&self, title: &str, tag: isize, right: f64, mid: f64) -> Retained<NSButton> {
        let a = astr(title, 14.0, true, GREEN);
        let w = a.size().width.ceil() + 6.0;
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(self.target), Some(sel!(changed:)), self.mtm)
        };
        b.setBordered(false);
        b.setAttributedTitle(&a);
        b.setTag(tag);
        b.setFrame(rect(right - w + 3.0, mid - 11.0, w, 22.0));
        b
    }

    fn header(&mut self, title: &str, link: Option<(&str, isize)>) {
        self.rule();
        self.y += 18.0;
        let mtm = self.mtm;
        self.add(&text(mtm, title, 14.0, true, INK, rect(MARGIN - 2.0, self.y, W - 2.0 * MARGIN - 90.0, 19.0), false));
        if let Some((t, tag)) = link {
            let b = self.link(t, tag, W - MARGIN, self.y + 9.5);
            self.add(&b);
        }
        self.y += 19.0 + 4.0;
    }

    fn row(&mut self, title: &str, desc: Option<&str>, dim: bool, control: Control) {
        self.rule();
        let mtm = self.mtm;
        let right_w = match &control {
            Control::None => 0.0,
            Control::Toggle { .. } => TOGGLE_W,
            Control::Link { title, .. } => astr(title, 14.0, true, GREEN).size().width.ceil(),
            Control::Popup { .. } => POPUP_W,
            Control::Text(t) => astr(t, 14.0, false, TAB_GREY).size().width.ceil(),
        };
        let gap = if right_w > 0.0 { 14.0 } else { 0.0 };
        let text_w = W - 2.0 * MARGIN - right_w - gap;
        let top = self.y + 14.0;
        let title_h = height_of(title, text_w, 14.0, false);
        let title_c = if dim { DESC_GREY } else { INK };
        self.add(&text(mtm, title, 14.0, false, title_c, rect(MARGIN - 2.0, top, text_w + 4.0, title_h), true));
        let mut h = title_h;
        if let Some(d) = desc {
            let dh = height_of(d, text_w, 12.0, false);
            self.add(&text(mtm, d, 12.0, false, DESC_GREY, rect(MARGIN - 2.0, top + h + 2.0, text_w + 4.0, dh), true));
            h += 2.0 + dh;
        }
        let mid = top + h / 2.0;
        match control {
            Control::None => {}
            Control::Toggle { tag, on, enabled, interactive } => {
                let t = Toggle::new(mtm, rect(W - MARGIN - TOGGLE_W, mid - 12.0, TOGGLE_W, 24.0), tag, on, enabled, interactive, title);
                self.add(&t);
            }
            Control::Link { title, tag } => {
                let b = self.link(title, tag, W - MARGIN, mid);
                self.add(&b);
            }
            Control::Popup { tag, items, selected } => {
                let popup = NSPopUpButton::initWithFrame_pullsDown(
                    mtm.alloc(),
                    rect(W - MARGIN - POPUP_W, mid - 13.0, POPUP_W, 26.0),
                    false,
                );
                popup.setFont(Some(&font(13.0, false)));
                popup.setTag(tag);
                unsafe {
                    popup.setTarget(Some(self.target));
                    popup.setAction(Some(sel!(popupChanged:)));
                }
                let mut ids = Vec::with_capacity(items.len());
                let mut seen_titles = std::collections::HashSet::new();
                let mut sel_idx: isize = 0;
                for (i, (id, label)) in items.into_iter().enumerate() {
                    if id == selected {
                        sel_idx = i as isize;
                    }
                    let title = if seen_titles.insert(label.clone()) {
                        label
                    } else {
                        format!("{label} ({id})")
                    };
                    ids.push(id);
                    popup.addItemWithTitle(&NSString::from_str(&title));
                }
                if !ids.is_empty() {
                    popup.selectItemAtIndex(sel_idx);
                }
                self.popups.insert(tag, ids);
                self.add(&popup);
            }
            Control::Text(t) => {
                let l = text(mtm, t, 14.0, false, TAB_GREY, rect(W - MARGIN - right_w - 4.0, mid - 9.0, right_w + 6.0, 18.0), false);
                l.setAlignment(NSTextAlignment::Right);
                self.add(&l);
            }
        }
        self.y = top + h + 14.0;
        self.divider = true;
    }

    /// A block of grey text with no divider of its own.
    fn paragraph(&mut self, s: &str) {
        let w = W - 2.0 * MARGIN;
        let h = height_of(s, w, 13.0, false);
        self.y += 18.0;
        self.add(&text(self.mtm, s, 13.0, false, TAB_GREY, rect(MARGIN - 2.0, self.y, w + 4.0, h), true));
        self.y += h + 6.0;
    }

    /// The full-width green button.
    fn button(&mut self, title: &str, tag: isize) {
        self.y += 24.0;
        let frame = rect(MARGIN, self.y, W - 2.0 * MARGIN, 40.0);
        self.fills.push((frame, GREEN, 8.0));
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(self.target), Some(sel!(changed:)), self.mtm)
        };
        b.setBordered(false);
        b.setAttributedTitle(&astr(title, 14.0, true, WHITE));
        b.setTag(tag);
        b.setFrame(frame);
        self.add(&b);
        self.y += 40.0;
    }

    fn note(&mut self, s: &str) {
        let w = W - 2.0 * MARGIN;
        let h = height_of(s, w, 12.0, false);
        self.y += 12.0;
        self.add(&text(self.mtm, s, 12.0, false, DESC_GREY, rect(MARGIN - 2.0, self.y, w + 4.0, h), true));
        self.y += h;
    }
}

fn login_installed() -> bool {
    let agent = format!(
        "{}/Library/LaunchAgents/io.write.app.plist",
        std::env::var("HOME").unwrap_or_default()
    );
    std::path::Path::new(&agent).exists()
}

/// The host of an endpoint URL, without scheme, credentials, port, path or query.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    host.to_string()
}

/// The app's name for a bundle identifier, or the identifier when it is not installed.
fn app_name(bundle: &str) -> String {
    let url = NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle));
    url.and_then(|u| u.path())
        .and_then(|p| {
            std::path::Path::new(&p.to_string())
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| bundle.to_string())
}

fn customization(p: &mut Page, cfg: &settings::Settings) {
    let toggle = |tag, on| Control::Toggle { tag, on, enabled: true, interactive: true };
    p.row("Check my writing", Some("Underlines and suggestions in every app"), false, toggle(ENABLED, cfg.enabled));
    p.header("Suggestions", None);
    let cats: [(isize, &str, Option<&str>, bool); 4] = [
        (CORRECTNESS, "Correctness", Some("Spelling, grammar and punctuation"), cfg.correctness),
        (CLARITY, "Clarity", None, cfg.clarity),
        (DELIVERY, "Delivery", None, cfg.delivery),
        (ENGAGEMENT, "Engagement", None, cfg.engagement),
    ];
    for (tag, title, desc, on) in cats {
        let control = Control::Toggle { tag, on, enabled: cfg.enabled, interactive: true };
        p.row(title, desc, !cfg.enabled, control);
    }
    p.row(
        "Show while writing",
        Some("The floating button next to the text you are writing"),
        false,
        toggle(SHOW_PILL, cfg.show_pill),
    );
    p.header("Shortcuts", None);
    p.row("Open write", None, false, Control::Text("⌃G"));
    p.row("Rewrite selection", None, false, Control::Text("⌃⇧."));
    let installed = login_installed();
    p.row(
        "Launch at startup",
        Some(if installed {
            "Starts at login and restarts if it stops."
        } else {
            "Not set to start at login. Run macos/scripts/install.sh to set it up."
        }),
        false,
        Control::Toggle { tag: LOGIN, on: installed, enabled: true, interactive: false },
    );
    p.header("Generative AI", None);
    p.row("Use the AI model for rewrites, tones and proofreading", None, false, toggle(AI, cfg.ai));
}

fn account(p: &mut Page, cfg: &settings::Settings) {
    let provider = cfg.active_provider();
    let provider_items: Vec<(String, String)> = Provider::ALL
        .iter()
        .map(|pr| (pr.id().to_string(), pr.label().to_string()))
        .collect();
    p.row(
        "AI service",
        Some(provider.description()),
        false,
        Control::Popup {
            tag: PROVIDER,
            items: provider_items,
            selected: provider.id().to_string(),
        },
    );

    let active_model = cfg.active_model();
    let model_items = settings::models_for_provider(provider, cfg);
    p.row(
        "Model",
        Some(active_model.as_str()),
        false,
        Control::Popup {
            tag: MODEL,
            items: model_items,
            selected: active_model.clone(),
        },
    );

    match provider {
        Provider::Experiential => {
            let efforts: Vec<(String, String)> = [
                ("minimal", "Minimal"),
                ("low", "Low"),
                ("medium", "Medium"),
                ("high", "High"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
            p.row(
                "Reasoning effort",
                None,
                false,
                Control::Popup {
                    tag: EFFORT,
                    items: efforts,
                    selected: cfg.reasoning_effort().to_string(),
                },
            );
            // Never show the key or any part of it.
            let key_status = settings::experiential_key_source(cfg);
            let key_set = key_status != "Not set";
            p.row(
                "Experiential API key",
                Some(key_status),
                false,
                Control::Link {
                    title: if key_set { "Change" } else { "Enter key" },
                    tag: EXPERIENTIAL_KEY,
                },
            );
            let host = host_of(&cfg.base_url);
            p.row(
                "Endpoint",
                Some(if host.is_empty() { "Not set" } else { host.as_str() }),
                false,
                Control::None,
            );
        }
        Provider::Anthropic => {
            // Never show the key or any part of it.
            p.row(
                "API key",
                Some(if cfg.api_key.trim().is_empty() { "Not set" } else { "Set" }),
                false,
                Control::None,
            );
            let host = host_of(&cfg.base_url);
            p.row(
                "Endpoint",
                Some(if host.is_empty() { "Not set" } else { host.as_str() }),
                false,
                Control::None,
            );
        }
        Provider::Agy => {
            let status = match settings::resolve_cli_binary("agy", &cfg.agy_path) {
                Some(bin) => format!("Found ({})", settings::shorten_home(&bin)),
                None if !cfg.agy_path.trim().is_empty() => {
                    format!("Not found at {}", cfg.agy_path.trim())
                }
                None => "Not found (checked ~/.local/bin, Homebrew, PATH)".into(),
            };
            p.row(
                "agy CLI",
                Some(&status),
                false,
                Control::Link {
                    title: if cfg.agy_path.trim().is_empty() { "Set path" } else { "Change" },
                    tag: CLI_PATH,
                },
            );
            p.row(
                "Authentication",
                Some("Local agy subscription (no API key needed)"),
                false,
                Control::None,
            );
        }
        Provider::ClaudeCli => {
            let status = match settings::resolve_cli_binary("claude", &cfg.claude_cli_path) {
                Some(bin) => format!("Found ({})", settings::shorten_home(&bin)),
                None if !cfg.claude_cli_path.trim().is_empty() => {
                    format!("Not found at {}", cfg.claude_cli_path.trim())
                }
                None => "Not found (checked ~/.local/bin, Homebrew, PATH)".into(),
            };
            p.row(
                "Claude CLI",
                Some(&status),
                false,
                Control::Link {
                    title: if cfg.claude_cli_path.trim().is_empty() { "Set path" } else { "Change" },
                    tag: CLI_PATH,
                },
            );
            p.row(
                "Authentication",
                Some("Local Claude Code subscription (no API key needed)"),
                false,
                Control::None,
            );
        }
    }

    p.rule();
    p.button("Open settings file", OPEN_FILE);
    let note = match provider {
        Provider::Experiential => "The Experiential key is read from WRITE_EXPLABS_API_KEY, the dedicated write Keychain item, or settings.json (falling back to EXPLABS_API_KEY).",
        Provider::Anthropic => "The Anthropic key and endpoint are configured in settings.json (or routed through the local shim when running).",
        Provider::Agy => "Runs the local agy CLI in non-interactive sandboxed text mode using your configured subscription. Set an optional agy_path override if installed in a custom directory.",
        Provider::ClaudeCli => "Runs the local claude CLI in non-interactive text-only mode with tools and MCP disabled using your Claude Code subscription. Set an optional claude_cli_path override if installed in a custom directory.",
    };
    p.note(note);
}

fn block_list(p: &mut Page, cfg: &settings::Settings) -> Vec<Entry> {
    p.paragraph("write works in every app that exposes its text. You can turn write off for specific apps from the menu bar.");
    let now = settings::now_secs();
    let mut entries: Vec<(Entry, Option<u64>)> = cfg.blocked.iter().map(|b| (Entry::Blocked(b.clone()), None)).collect();
    for (bundle, until) in &cfg.paused_until {
        if *until > now && !cfg.blocked.contains(bundle) {
            entries.push((Entry::Paused(bundle.clone()), Some((until - now).div_ceil(60))));
        }
    }
    let all = (entries.len() > 1).then_some(("Turn on all", TURN_ON_ALL));
    p.header("Turned off by you:", all);
    if entries.is_empty() {
        p.row("You haven’t turned off write for any apps.", None, true, Control::None);
    }
    for (i, (entry, minutes)) in entries.iter().enumerate() {
        let bundle = match entry {
            Entry::Blocked(b) | Entry::Paused(b) => b,
        };
        let name = app_name(bundle);
        let desc = match minutes {
            Some(m) => format!("{bundle} (for {m} min)"),
            None => bundle.clone(),
        };
        let desc = (desc != name).then_some(desc);
        p.row(&name, desc.as_deref(), false, Control::Link { title: "Turn on", tag: TURN_ON_BASE + i as isize });
    }
    entries.into_iter().map(|(e, _)| e).collect()
}

/// Style the tabs and draw the underline under the selected one.
fn style_tabs(p: &Prefs) {
    let mut x = MARGIN;
    let mut fills = vec![(rect(MARGIN, LIST_TOP - 2.0, W - 2.0 * MARGIN, 1.0), RULE, 0.0)];
    for (i, b) in p.tabs.iter().enumerate() {
        let selected = i == p.tab.get();
        let a = astr(TABS[i], 14.0, selected, if selected { GREEN } else { TAB_GREY });
        let w = a.size().width.ceil();
        b.setAttributedTitle(&a);
        // Borderless buttons pad their title by a few points; the frame hugs the text.
        b.setFrame(rect(x - 3.0, TAB_Y, w + 6.0, 20.0));
        if selected {
            fills.push((rect(x, LIST_TOP - 3.0, w, 2.0), GREEN, 0.0));
        }
        x += w + 24.0;
    }
    p.root.set_fills(fills);
}

/// Bring every control in line with the settings file: restyle the tabs and rebuild the page.
fn sync(p: &Prefs) {
    let cfg = settings::load();
    let mtm = MainThreadMarker::new().unwrap();
    style_tabs(p);
    let any: &AnyObject = &p.target;
    let mut page = Page {
        mtm,
        target: any,
        y: 0.0,
        fills: Vec::new(),
        views: Vec::new(),
        popups: HashMap::new(),
        divider: false,
    };
    let mut entries = Vec::new();
    match p.tab.get() {
        0 => customization(&mut page, &cfg),
        1 => account(&mut page, &cfg),
        _ => entries = block_list(&mut page, &cfg),
    }
    *p.entries.borrow_mut() = entries;
    *p.popups.borrow_mut() = page.popups;
    let height = (page.y + 24.0).max(H - LIST_TOP);
    for v in p.views.borrow().iter() {
        v.removeFromSuperview();
    }
    let old = std::mem::replace(&mut *p.views.borrow_mut(), page.views);
    *p.retired.borrow_mut() = old;
    p.page.setFrameSize(NSSize::new(W, height));
    for v in p.views.borrow().iter() {
        p.page.addSubview(v);
    }
    p.page.set_fills(page.fills);
}

fn select_tab(i: usize) {
    PREFS.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            if p.tab.get() != i {
                p.tab.set(i);
                p.page.scrollPoint(NSPoint::new(0.0, 0.0));
            }
            sync(p);
        }
    });
}

fn changed(tag: isize, value: bool) {
    match tag {
        LOGIN => return,
        OPEN_FILE => {
            let path = settings::file_path();
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            NSWorkspace::sharedWorkspace().openURL(&url);
        }
        EXPERIENTIAL_KEY => {
            if let Some(key) = ask_key() {
                match settings::set_experiential_key(&key) {
                    Ok(()) => {
                        settings::update(|c| c.provider = "experiential".into());
                        crate::clear_review_cache();
                        crate::with_state(|s| s.invalidate());
                        crate::log("prefs: Experiential API key saved in the Keychain");
                    }
                    Err(e) => crate::log(&format!("prefs: Experiential key not saved: {e}")),
                }
            }
        }
        CLI_PATH => {
            let cur = settings::load_raw();
            let provider = cur.active_provider();
            let (name, existing) = match provider {
                Provider::Agy => ("agy", cur.agy_path.as_str()),
                Provider::ClaudeCli => ("claude", cur.claude_cli_path.as_str()),
                _ => return,
            };
            if let Some(new_path) = ask_cli_path(name, existing) {
                settings::update(|c| match provider {
                    Provider::Agy => c.agy_path = new_path,
                    Provider::ClaudeCli => c.claude_cli_path = new_path,
                    _ => {}
                });
                crate::clear_review_cache();
                crate::with_state(|s| s.invalidate());
            }
        }
        TURN_ON_ALL => {
            settings::update(|c| {
                c.blocked.clear();
                c.paused_until.clear();
            });
        }
        t if t >= TURN_ON_BASE => {
            let entry = PREFS.with(|p| {
                p.borrow()
                    .as_ref()
                    .and_then(|p| p.entries.borrow().get((t - TURN_ON_BASE) as usize).cloned())
            });
            match entry {
                Some(Entry::Blocked(b)) => {
                    settings::update(|c| {
                        c.blocked.retain(|x| *x != b);
                        c.paused_until.remove(&b);
                    });
                }
                Some(Entry::Paused(b)) => {
                    settings::update(|c| {
                        c.paused_until.remove(&b);
                    });
                }
                None => {}
            }
        }
        _ => {
            settings::update(|c| match tag {
                ENABLED => c.enabled = value,
                CORRECTNESS => c.correctness = value,
                CLARITY => c.clarity = value,
                DELIVERY => c.delivery = value,
                ENGAGEMENT => c.engagement = value,
                SHOW_PILL => c.show_pill = value,
                AI => c.ai = value,
                _ => {}
            });
            if matches!(tag, CORRECTNESS | CLARITY | DELIVERY | ENGAGEMENT) {
                crate::with_state(|s| s.invalidate());
            }
        }
    }
    crate::statusbar::rebuild();
    PREFS.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            sync(p);
        }
    });
}

fn popup_selected(tag: isize, index: usize) {
    let chosen = PREFS.with(|p| {
        p.borrow()
            .as_ref()
            .and_then(|p| p.popups.borrow().get(&tag).and_then(|v| v.get(index).cloned()))
    });
    let Some(id) = chosen else {
        return;
    };
    match tag {
        PROVIDER => {
            settings::update(|c| c.provider = id.clone());
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            crate::log(&format!("prefs: provider switched to {id}"));
        }
        MODEL => {
            settings::update(|c| c.set_active_model(&id));
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            crate::log(&format!("prefs: model switched to {id}"));
        }
        EFFORT => {
            settings::update(|c| c.gemini_thinking = id.clone());
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            crate::log(&format!("prefs: reasoning effort switched to {id}"));
        }
        _ => return,
    }
    crate::statusbar::rebuild();
    PREFS.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            sync(p);
        }
    });
}

/// Ask for an optional custom path to a local CLI binary. Returns None on Cancel; empty string clears override.
fn ask_cli_path(name: &str, current: &str) -> Option<String> {
    let mtm = MainThreadMarker::new()?;
    let alert = objc2_app_kit::NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!("{name} CLI path")));
    alert.setInformativeText(&NSString::from_str(&format!(
        "Optional full path to the {name} binary (e.g. ~/.local/bin/{name}). Leave empty to auto-detect in ~/.local/bin, Homebrew, and PATH."
    )));
    alert.addButtonWithTitle(&NSString::from_str("Save"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let field = NSTextField::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 320.0, 24.0));
    field.setStringValue(&NSString::from_str(current));
    alert.setAccessoryView(Some(&field));
    alert.layout();
    alert.window().setInitialFirstResponder(Some(&field));
    NSApplication::sharedApplication(mtm).activate();
    let answer = alert.runModal();
    if answer != objc2_app_kit::NSAlertFirstButtonReturn {
        return None;
    }
    Some(field.stringValue().to_string().trim().to_string())
}

/// Ask for the Experiential API key in a secure (hidden) field. Returns None on Cancel or empty.
fn ask_key() -> Option<String> {
    let mtm = MainThreadMarker::new()?;
    let alert = objc2_app_kit::NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Experiential API key"));
    alert.setInformativeText(&NSString::from_str(
        "Paste your dedicated Experiential Labs API key for write. It is saved in its own macOS Keychain entry (io.write.app.experiential) without changing EXPLABS_API_KEY.",
    ));
    alert.addButtonWithTitle(&NSString::from_str("Save"));
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    let field = objc2_app_kit::NSSecureTextField::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 300.0, 24.0));
    alert.setAccessoryView(Some(&field));
    alert.layout();
    alert.window().setInitialFirstResponder(Some(&field));
    NSApplication::sharedApplication(mtm).activate();
    let answer = alert.runModal();
    if answer != objc2_app_kit::NSAlertFirstButtonReturn {
        return None;
    }
    let key = field.stringValue().to_string().trim().to_string();
    (!key.is_empty()).then_some(key)
}

pub fn show() {
    let mtm = MainThreadMarker::new().unwrap();
    PREFS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let p = slot.get_or_insert_with(|| build(mtm));
        sync(p);
        // The user asked for this window, so write comes forward to take typing.
        NSApplication::sharedApplication(mtm).activate();
        p.window.makeKeyAndOrderFront(None);
    });
}

/// Refresh the window if it is open, after a change made from the menu bar.
pub fn refresh() {
    PREFS.with(|p| {
        if let Some(p) = p.borrow().as_ref() {
            if p.window.isVisible() {
                sync(p);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::host_of;

    #[test]
    fn endpoint_shows_host_only() {
        assert_eq!(host_of("https://api.experientiallabs.ai/v1"), "api.experientiallabs.ai");
        assert_eq!(host_of("https://api.anthropic.com/v1/messages"), "api.anthropic.com");
        assert_eq!(host_of("http://127.0.0.1:4013"), "127.0.0.1");
        assert_eq!(host_of("https://user:secret@example.com/x?y=1"), "example.com");
        assert_eq!(host_of(""), "");
    }
}
