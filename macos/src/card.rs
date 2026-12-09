//! The suggestion card, laid out like Grammarly Desktop's:
//!
//! - clicking an underline opens a compact card for that one suggestion: a category dot and
//!   title, the original struck through with the fix as a clickable chip, the explanation,
//!   Dismiss and (for spelling) Add to dictionary, then quick rewrites for the sentence;
//! - the floating button and Control+G open the assistant, a 450x700 panel docked at the
//!   right edge of the screen like Grammarly's: "Review suggestions" with a count, category
//!   tabs, one expanded suggestion with Accept / Dismiss and the rest as rows, a rail of
//!   whole-text actions, and Fix all, which previews every change before it applies;
//! - Control+Shift+. opens the card on the selection with all the rewrite and tone actions.
//!
//! Layout is by manual frames on a flipped view, so there is no Auto Layout to fight.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{ClassType, DefinedClass, define_class, msg_send, sel, AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSStringDrawingDeprecated, NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSFont, NSPanel, NSPasteboard,
    NSEvent, NSImage, NSPasteboardTypeString, NSScreen, NSScrollView, NSTextField, NSView, NSWindowCollectionBehavior,
    NSWindowDelegate,
    NSWindowStyleMask, NSAppearanceCustomization,
};
use objc2_foundation::{
    NSAttributedString, NSMutableAttributedString, NSNotification, NSNumber, NSObject, NSObjectProtocol, NSPoint,
    NSRect, NSSize, NSString,
};

use crate::ax;
use crate::fixall;
use crate::llm::{self, Action};
use crate::{rules, settings, State};

const WIDTH: f64 = 400.0;
const PAD: f64 = 16.0;
const BAND: f64 = 28.0;

/// The card's action buttons, in order; a button's tag is its index here.
const ACTIONS: [Action; 18] = [
    Action::Correct,
    Action::Rewrite,
    Action::Professional,
    Action::Confident,
    Action::Friendly,
    Action::Diplomatic,
    Action::Concise,
    Action::Formal,
    Action::Casual,
    Action::Ideas,
    Action::Review,
    Action::Paraphrase,
    Action::Humanize,
    Action::Expand,
    Action::Summarize,
    Action::Translate,
    Action::Explain,
    Action::Custom,
];
/// "Ask AI" takes typed instructions, so it lives in the assistant, not on the card chips.
const TAG_CUSTOM: isize = 17;
const TAG_TONE: isize = 103;
const TAG_ASK: isize = 104;
/// Quick rewrites on the one-suggestion card: Improve, Concise, Formal, Friendly.
const QUICK: [usize; 4] = [1, 6, 7, 4];
const TAG_COPY: isize = 99;
const TAG_MORE: isize = 100;
/// The assistant rail's first button: back to the suggestion list.
const TAG_SUGGEST: isize = 102;
/// The rail's Humanizer: Grammarly's voices.
const TAG_HUMANIZER: isize = 105;
/// The Humanizer's "Describe a voice" box.
const TAG_VOICE_DESCRIBED: isize = 99;

/// The docked assistant, measured from Grammarly's: 450 x 700 with a 56 pt action rail.
const ASSIST_W: f64 = 450.0;
const ASSIST_H: f64 = 700.0;
const RAIL: f64 = 56.0;
/// Rail buttons: (SF Symbol, tooltip, tag). Tags are ACTIONS indexes, or TAG_SUGGEST.
const RAIL_ITEMS: [(&str, &str, isize); 16] = [
    ("checkmark.circle", "Review suggestions: every correctness, clarity, engagement and delivery suggestion for your text", TAG_SUGGEST),
    ("sparkles", "Ask AI: tell write in your own words what to do with your text", TAG_ASK),
    ("theatermasks", "Tone detector: how your text is likely to sound to a reader", TAG_TONE),
    ("arrow.triangle.2.circlepath", "Paraphraser: say the same thing in different words", 11),
    ("person.wave.2", "Humanizer: rewrite your text in a voice (The Humanizer, The Precisionist, The Everyday Voice, The Executive, The Scholar)", TAG_HUMANIZER),
    ("character.bubble", "Translate: put your text into another language", 15),
    ("questionmark.bubble", "Explain it: what your text means, in plain words", 16),
    ("list.bullet.rectangle", "Summarize: the main points in a few sentences", 14),
    ("text.append", "Expand: add detail and examples to your text", 13),
    ("wand.and.stars", "Improve: clearer flow and better word choice for the whole text", 1),
    ("briefcase", "Sound professional: polished and credible for work", 2),
    ("bolt", "Sound confident: decisive, without hedges", 3),
    ("face.smiling", "Sound friendly: warm and approachable", 4),
    ("arrow.down.right.and.arrow.up.left", "Make it concise: the same points in fewer words", 6),
    ("lightbulb", "Writing ideas: concrete ways to strengthen your text", 9),
    ("text.magnifyingglass", "Review for issues: what a careful editor would point out", 10),
];

/// Colours measured from the real app (GRAMMARLY-STUDY.md section 8).
const INK: (f64, f64, f64) = (0.118, 0.125, 0.145); // #1E2025
const GREY: (f64, f64, f64) = (0.494, 0.494, 0.494); // #7E7E7E
const LINK: (f64, f64, f64) = (0.16, 0.38, 0.80);
/// Grammarly's green (Accept button, selected tab, switches): #367C6F.
const ACCENT: (f64, f64, f64) = (0.212, 0.486, 0.435);
const DIVIDER: [f64; 4] = [0.851, 0.851, 0.851, 1.0]; // #D9D9D9

/// Drawn by the card background: the header band and any filled shapes (chips, dots, rules).
#[derive(Default)]
pub struct Deco {
    pub band: Cell<bool>,
    /// The docked assistant: a plain white page inside a titled window, no card edge.
    pub plain: Cell<bool>,
    pub fills: RefCell<Vec<(NSRect, [f64; 4], f64)>>,
}

/// One edit a card button can make: replace `expected` at UTF-16 `start` with `text`.
#[derive(Clone, Debug)]
pub struct Edit {
    pub start: usize,
    pub expected: String,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Alert,
    Selection,
    Assistant,
    Results,
    /// Fix all: every change shown before anything is applied.
    Preview,
}

pub struct Card {
    panel: Retained<NSPanel>,
    background: Retained<CardBackground>,
    title: Retained<NSTextField>,
    subviews: RefCell<Vec<Retained<NSView>>>,
    target: Option<ax::TextTarget>,
    /// The text the card works on and its UTF-16 start in the field.
    selected: String,
    sel_start: usize,
    context: String,
    /// Where to anchor the card: a UTF-16 range in the field.
    anchor: (usize, usize),
    mode: Mode,
    /// Assistant category filter: 0 = all, then Correctness, Clarity, Delivery, Engagement.
    filter: usize,
    is_open: bool,
    busy: bool,
    edits: RefCell<Vec<Edit>>,
    dismissals: RefCell<Vec<(String, String)>>,
    /// Edits "Accept all" makes, by index into `edits`.
    accept_all: RefCell<Vec<usize>>,
    /// The docked assistant window, its scrolling page and its action rail.
    assist: Retained<NSPanel>,
    scroll: Retained<NSScrollView>,
    /// Whether the content lives in the docked assistant (true) or the floating card.
    docked: bool,
    mounted_docked: Cell<bool>,
    /// Layout width of the current page.
    width: Cell<f64>,
    /// The expanded suggestion in the assistant list.
    expanded: usize,
    /// The assistant is showing the writer's selection only.
    scoped: bool,
    /// What the assistant last showed, so a new analysis redraws it.
    shown_key: String,
    /// The Fix all plan on screen and the field text it was made from.
    plan: RefCell<Option<(fixall::Plan, String)>>,
    /// Bumped each time a Fix all starts, so a late answer for an old one is dropped.
    plan_seq: Cell<u64>,
    /// The bundles on screen: their edits and the suggestions they dismiss.
    bundles: RefCell<Vec<(Vec<Edit>, Vec<(String, String)>)>>,
    /// Open the item holding the suggestion at this location on the next render.
    focus_loc: Option<usize>,
    /// The Ask AI box while its page is shown.
    ask_field: RefCell<Option<Retained<NSTextField>>>,
    /// Edits that undo the last accepted change in the assistant ("Undo", as Grammarly has).
    undo: RefCell<Vec<Edit>>,
    /// The Humanizer: the voice in use and its suggestions (label, the paragraph's edit).
    voice_name: String,
    voice_items: RefCell<Vec<(String, Edit)>>,
    voice_field: RefCell<Option<Retained<NSTextField>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "WriteCardBackground"]
    #[ivars = Deco]
    pub struct CardBackground;

    impl CardBackground {
        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            if self.ivars().plain.get() {
                NSColor::whiteColor().set();
                NSBezierPath::fillRect(bounds);
                for (rect, c, radius) in self.ivars().fills.borrow().iter() {
                    NSColor::colorWithSRGBRed_green_blue_alpha(c[0], c[1], c[2], c[3]).set();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(*rect, *radius, *radius).fill();
                }
                return;
            }
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, 14.0, 14.0);
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0).set();
            path.fill();
            objc2_app_kit::NSGraphicsContext::saveGraphicsState_class();
            path.addClip();
            if self.ivars().band.get() {
                let band = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(bounds.size.width, BAND));
                NSColor::colorWithSRGBRed_green_blue_alpha(0.890, 0.894, 0.914, 1.0).set();
                NSBezierPath::fillRect(band);
            }
            for (rect, c, radius) in self.ivars().fills.borrow().iter() {
                NSColor::colorWithSRGBRed_green_blue_alpha(c[0], c[1], c[2], c[3]).set();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(*rect, *radius, *radius).fill();
            }
            objc2_app_kit::NSGraphicsContext::restoreGraphicsState_class();
            NSColor::colorWithSRGBRed_green_blue_alpha(0.816, 0.816, 0.816, 1.0).set(); // #D0D0D0
            path.setLineWidth(1.0);
            path.stroke();
        }

        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        /// Swallow keys the card handles so the system does not beep at an unhandled one.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                53 => crate::card::close_if_open(),
                36 | 76 => crate::card::accept_current(),
                _ => {}
            }
        }
    }
);

impl CardBackground {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(Deco::default());
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WriteCardTarget"]
    pub struct CardTarget;

    unsafe impl NSObjectProtocol for CardTarget {}

    impl CardTarget {
        #[unsafe(method(act:))]
        fn act(&self, sender: &NSButton) {
            dispatch_action(sender.tag());
        }

        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSButton) {
            apply_index(sender.tag());
        }

        #[unsafe(method(accept:))]
        fn accept(&self, _sender: &NSButton) {
            apply_index(0);
        }

        #[unsafe(method(acceptAll:))]
        fn accept_all_action(&self, _sender: &NSButton) {
            accept_all();
        }

        #[unsafe(method(dismiss:))]
        fn dismiss(&self, sender: &NSButton) {
            dismiss(sender.tag(), false);
        }

        #[unsafe(method(learn:))]
        fn learn(&self, sender: &NSButton) {
            dismiss(sender.tag(), true);
        }

        #[unsafe(method(tab:))]
        fn tab(&self, sender: &NSButton) {
            // A second click on the selected tab goes back to every category.
            let filter = sender.tag() as usize;
            with_card(|c| {
                c.filter = if c.filter == filter { 0 } else { filter };
                c.expanded = 0;
            });
            open_assistant();
        }

        #[unsafe(method(expand:))]
        fn expand(&self, sender: &NSButton) {
            let index = sender.tag() as usize;
            with_card(|c| c.expanded = index);
            open_assistant();
        }

        #[unsafe(method(acceptBundle:))]
        fn accept_bundle_action(&self, sender: &NSButton) {
            accept_bundle(sender.tag());
        }

        #[unsafe(method(dismissBundle:))]
        fn dismiss_bundle_action(&self, sender: &NSButton) {
            dismiss_bundle(sender.tag());
        }

        #[unsafe(method(undoLast:))]
        fn undo_action(&self, _sender: &NSButton) {
            undo_last();
        }

        #[unsafe(method(askAI:))]
        fn ask_ai_action(&self, _sender: &AnyObject) {
            let typed = with_card(|c| c.ask_field.borrow().as_ref().map(|f| f.stringValue().to_string())).flatten();
            if let Some(text) = typed.filter(|t| !t.trim().is_empty()) {
                run_model_with(Action::Custom, text);
            }
        }

        #[unsafe(method(pickVoice:))]
        fn pick_voice_action(&self, sender: &AnyObject) {
            let tag: isize = unsafe { msg_send![sender, tag] };
            run_voice(tag);
        }

        #[unsafe(method(acceptVoice:))]
        fn accept_voice_action(&self, sender: &NSButton) {
            accept_voice(Some(sender.tag() as usize));
        }

        #[unsafe(method(acceptAllVoices:))]
        fn accept_all_voices_action(&self, _sender: &NSButton) {
            accept_voice(None);
        }

        #[unsafe(method(dismissVoice:))]
        fn dismiss_voice_action(&self, sender: &NSButton) {
            with_card(|c| {
                let i = sender.tag() as usize;
                if i < c.voice_items.borrow().len() {
                    c.voice_items.borrow_mut().remove(i);
                }
                c.show_voice_results(None);
            });
        }

        #[unsafe(method(backToVoices:))]
        fn back_to_voices_action(&self, _sender: &NSButton) {
            with_card(|c| c.show_voices());
        }

        #[unsafe(method(fixAll:))]
        fn fix_all_action(&self, _sender: &NSButton) {
            start_fix_all();
        }

        #[unsafe(method(applyPlan:))]
        fn apply_plan_action(&self, _sender: &NSButton) {
            apply_plan();
        }

        #[unsafe(method(cancelPlan:))]
        fn cancel_plan(&self, _sender: &NSButton) {
            leave_preview();
        }
    }

    unsafe impl NSWindowDelegate for CardTarget {
        /// The assistant's close button.
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _n: &NSNotification) {
            CARD.with(|c| {
                if let Ok(b) = c.try_borrow() {
                    if let Some(card) = b.as_ref() {
                        if let Ok(mut card) = card.try_borrow_mut() {
                            if card.docked {
                                card.is_open = false;
                                card.docked = false;
                            }
                        }
                    }
                }
            });
        }
    }
);

thread_local! {
    /// Whether the assistant has been docked once; after that it opens where it was left.
    static ASSIST_PLACED: Cell<bool> = const { Cell::new(false) };
    static CARD: RefCell<Option<Rc<RefCell<Card>>>> = const { RefCell::new(None) };
    static TARGET: RefCell<Option<Retained<CardTarget>>> = const { RefCell::new(None) };
}

fn with_card<R>(f: impl FnOnce(&mut Card) -> R) -> Option<R> {
    CARD.with(|c| {
        let borrowed = c.borrow();
        let rc = borrowed.as_ref()?;
        Some(f(&mut rc.borrow_mut()))
    })
}

/// The suggestion the open one-suggestion card is about, so its underline can be highlighted.
pub fn active_range() -> Option<(usize, usize)> {
    CARD.with(|c| {
        let borrowed = c.try_borrow().ok()?;
        let card = borrowed.as_ref()?.try_borrow().ok()?;
        (card.is_open && card.mode == Mode::Alert).then_some(card.anchor)
    })
}

fn font(size: f64, bold: bool) -> Retained<NSFont> {
    if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    }
}

/// Attributed text in one font and colour, optionally struck through.
fn astr(text: &str, size: f64, bold: bool, rgb: (f64, f64, f64), strike: bool) -> Retained<NSAttributedString> {
    let f = font(size, bold);
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(rgb.0, rgb.1, rgb.2, 1.0);
    let one = NSNumber::numberWithInteger(1);
    let ns = NSString::from_str(text);
    unsafe {
        let mut keys = vec![objc2_app_kit::NSFontAttributeName, objc2_app_kit::NSForegroundColorAttributeName];
        let mut vals: Vec<&AnyObject> = vec![&*f as &AnyObject, &*color as &AnyObject];
        if strike {
            keys.push(objc2_app_kit::NSStrikethroughStyleAttributeName);
            vals.push(&*one as &AnyObject);
        }
        let dict = objc2_foundation::NSDictionary::from_slices(&keys, &vals);
        NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &ns, Some(&dict))
    }
}

fn height_of(text: &str, width: f64, size: f64, bold: bool) -> f64 {
    let f = font(size, bold);
    let attrs = objc2_foundation::NSDictionary::from_slices(
        &[unsafe { objc2_app_kit::NSFontAttributeName }],
        &[&*f as &AnyObject],
    );
    let ns = NSString::from_str(text);
    let rect = unsafe {
        ns.boundingRectWithSize_options_attributes(
            NSSize::new(width, f64::MAX),
            objc2_app_kit::NSStringDrawingOptions::UsesLineFragmentOrigin,
            Some(&attrs),
        )
    };
    rect.size.height.ceil().max(size + 3.0)
}

fn tint(c: (f64, f64, f64, f64), alpha: f64) -> [f64; 4] {
    [c.0, c.1, c.2, alpha]
}

/// What each suggestion category is, for the hover tip on its icon.
fn category_tip(category: rules::Category) -> &'static str {
    match category {
        rules::Category::Correctness => "Correctness: spelling, grammar and punctuation",
        rules::Category::Clarity => "Clarity: wordy or hard-to-read sentences",
        rules::Category::Delivery => "Delivery: tone, formality and how you come across",
        rules::Category::Engagement | rules::Category::Style => "Engagement: livelier, more varied word choice",
    }
}

fn category_color(category: rules::Category) -> (f64, f64, f64, f64) {
    crate::overlay::COLORS[category.severity().min(3)]
}

/// Grammarly-style card title for a suggestion.
fn human_title(alert: &rules::Alert) -> String {
    match alert.title.as_str() {
        "Spelling" => "Correct your spelling".into(),
        "Grammar and spelling" => "Correct your grammar".into(),
        "Commonly confused word" => "Correct the word choice".into(),
        "Article" => "Use the right article".into(),
        "Repeated word" => "Remove the repeated word".into(),
        t => t.to_string(),
    }
}

impl Card {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, 240.0));
        let panel = unsafe {
            NSPanel::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                frame,
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        // Never become key on button clicks so synthetic typing (type_over) keeps landing in
        // the target app's compose box (Slack, Teams, Chrome, Mail). Escape and Return are
        // already watched globally by `card_key_monitor`.
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setLevel(objc2_app_kit::NSFloatingWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let light = unsafe { objc2_app_kit::NSAppearanceNameAqua };
        if let Some(appearance) = objc2_app_kit::NSAppearance::appearanceNamed(light) {
            panel.setAppearance(Some(&appearance));
        }

        let background = CardBackground::new(mtm, frame);
        panel.setContentView(Some(&background));

        let title = NSTextField::labelWithString(&NSString::from_str("write"), mtm);
        title.setFont(Some(&font(12.0, true)));
        title.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(INK.0, INK.1, INK.2, 1.0)));
        title.setFrame(NSRect::new(NSPoint::new(PAD, 6.0), NSSize::new(WIDTH - PAD * 2.0, 17.0)));
        background.addSubview(&title);

        let target: Retained<CardTarget> = unsafe { msg_send![CardTarget::class(), new] };
        TARGET.with(|t| *t.borrow_mut() = Some(target.clone()));

        // The assistant: a titled, closable, non-activating panel (typing stays in the
        // document), docked at the right edge of the screen the first time it opens, and
        // movable by its title bar like Grammarly's.
        let assist = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ASSIST_W, ASSIST_H - 28.0)),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        assist.setTitle(&NSString::from_str("write"));
        assist.setBecomesKeyOnlyIfNeeded(true);
        assist.setLevel(objc2_app_kit::NSFloatingWindowLevel);
        assist.setHidesOnDeactivate(false);
        unsafe { assist.setReleasedWhenClosed(false) };
        assist.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if let Some(appearance) = objc2_app_kit::NSAppearance::appearanceNamed(light) {
            assist.setAppearance(Some(&appearance));
        }
        assist.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        let content_h = assist.contentRectForFrameRect(assist.frame()).size.height;
        let container = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ASSIST_W, content_h)));
        let scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ASSIST_W - RAIL, content_h)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&NSColor::whiteColor());
        container.addSubview(&scroll);
        let rail = rail_view(mtm, &target, content_h);
        container.addSubview(&rail);
        assist.setContentView(Some(&container));
        std::mem::forget(target);

        Self {
            panel,
            background,
            title,
            subviews: RefCell::new(Vec::new()),
            target: None,
            selected: String::new(),
            sel_start: 0,
            context: String::new(),
            anchor: (0, 0),
            mode: Mode::Alert,
            filter: 0,
            is_open: false,
            busy: false,
            edits: RefCell::new(Vec::new()),
            dismissals: RefCell::new(Vec::new()),
            accept_all: RefCell::new(Vec::new()),
            assist,
            scroll,
            docked: false,
            mounted_docked: Cell::new(false),
            width: Cell::new(WIDTH),
            expanded: 0,
            scoped: false,
            shown_key: String::new(),
            plan: RefCell::new(None),
            plan_seq: Cell::new(0),
            bundles: RefCell::new(Vec::new()),
            focus_loc: None,
            ask_field: RefCell::new(None),
            undo: RefCell::new(Vec::new()),
            voice_name: String::new(),
            voice_items: RefCell::new(Vec::new()),
            voice_field: RefCell::new(None),
        }
    }

    fn w(&self) -> f64 {
        self.width.get()
    }

    /// Put the page in the docked assistant or in the floating card.
    fn mount(&self, docked: bool) {
        if self.mounted_docked.get() == docked {
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        if docked {
            self.panel.orderOut(None);
            let spare = NSView::initWithFrame(mtm.alloc(), self.panel.frame());
            self.panel.setContentView(Some(&spare));
            self.scroll.setDocumentView(Some(&self.background));
        } else {
            let spare = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0)));
            self.scroll.setDocumentView(Some(&spare));
            self.panel.setContentView(Some(&self.background));
        }
        self.mounted_docked.set(docked);
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    pub fn is_docked(&self) -> bool {
        self.is_open && self.docked
    }

    pub fn target_pid(&self) -> Option<i32> {
        self.target.as_ref().map(|t| t.pid)
    }

    fn reset(&mut self) {
        // The page is rebuilt: the view under the pointer goes, and with it any hover tip.
        crate::hovertip::hide();
        for v in self.subviews.borrow_mut().drain(..) {
            v.removeFromSuperview();
        }
        self.background.ivars().band.set(true);
        self.background.ivars().fills.borrow_mut().clear();
        self.background.setNeedsDisplay(true);
        self.edits.borrow_mut().clear();
        self.dismissals.borrow_mut().clear();
        self.accept_all.borrow_mut().clear();
    }

    fn keep(&self, view: Retained<NSView>) {
        self.background.addSubview(&view);
        self.subviews.borrow_mut().push(view);
    }

    fn fill(&self, rect: NSRect, color: [f64; 4], radius: f64) {
        self.background.ivars().fills.borrow_mut().push((rect, color, radius));
    }

    fn rule(&self, y: f64) -> f64 {
        self.fill(
            NSRect::new(NSPoint::new(0.0, y), NSSize::new(self.w(), 1.0)),
            [0.690, 0.690, 0.690, 0.55], // #B0B0B0
            0.0,
        );
        y + 9.0
    }

    /// Wrapped text across the card; returns the y below it.
    fn text(&self, mtm: MainThreadMarker, text: &str, size: f64, bold: bool, rgb: (f64, f64, f64), y: f64) -> f64 {
        if text.is_empty() {
            return y;
        }
        let width = self.w() - PAD * 2.0;
        let h = height_of(text, width, size, bold);
        let field = NSTextField::labelWithAttributedString(&astr(text, size, bold, rgb, false), mtm);
        field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        field.setMaximumNumberOfLines(0);
        field.setFrame(NSRect::new(NSPoint::new(PAD, y), NSSize::new(width, h)));
        self.keep(field.into_super().into_super());
        y + h + 5.0
    }

    /// One line of attributed text at (x, y); returns its width.
    fn line(&self, mtm: MainThreadMarker, text: &NSAttributedString, x: f64, y: f64) -> f64 {
        let field = NSTextField::labelWithAttributedString(text, mtm);
        field.sizeToFit();
        let size = field.frame().size;
        let w = size.width.min(self.w() - PAD - x);
        field.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(w, size.height)));
        self.keep(field.into_super().into_super());
        w
    }

    /// A borderless button with attributed title, optionally on a filled rounded chip.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        mtm: MainThreadMarker,
        title: &NSAttributedString,
        plain: &str,
        tag: isize,
        action: Sel,
        x: f64,
        y: f64,
        chip: Option<[f64; 4]>,
    ) -> f64 {
        let target = TARGET.with(|t| t.borrow().clone());
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(plain),
                target.as_deref().map(|t| t as &AnyObject),
                Some(action),
                mtm,
            )
        };
        b.setBordered(false);
        b.setAttributedTitle(title);
        b.setTag(tag);
        b.sizeToFit();
        let pad = if chip.is_some() { 10.0 } else { 0.0 };
        let w = b.frame().size.width + pad * 2.0;
        let h = 24.0;
        b.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)));
        if let Some(color) = chip {
            self.fill(NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)), color, 6.0);
        }
        self.keep(b.into_super().into_super());
        w
    }

    fn link(&self, mtm: MainThreadMarker, title: &str, tag: isize, action: Sel, x: f64, y: f64) -> f64 {
        self.button(mtm, &astr(title, 11.5, false, LINK, false), title, tag, action, x, y, None)
    }

    /// A row of grey action chips that wraps; returns the y below it.
    fn chips(&self, mtm: MainThreadMarker, items: &[(String, isize)], y: f64) -> f64 {
        let mut x = PAD;
        let mut y = y;
        for (label, tag) in items {
            let title = astr(label, 12.0, false, INK, false);
            // Measure first so a chip that does not fit starts the next line.
            let probe = NSTextField::labelWithAttributedString(&title, mtm);
            probe.sizeToFit();
            let w = probe.frame().size.width + 26.0;
            if x > PAD && x + w > self.w() - PAD {
                x = PAD;
                y += 30.0;
            }
            let used = self.button(mtm, &title, label, *tag, sel!(act:), x, y, Some([0.941, 0.941, 0.941, 1.0]));
            x += used + 6.0;
        }
        y + 32.0
    }

    fn push_edit(&self, edit: Edit) -> isize {
        self.edits.borrow_mut().push(edit);
        self.edits.borrow().len() as isize - 1
    }

    /// One suggestion: dot and title, struck original with fix chips, explanation, links.
    fn alert_block(&self, mtm: MainThreadMarker, alert: &rules::Alert, y: f64, explain: bool) -> f64 {
        let c = category_color(alert.category);
        self.fill(NSRect::new(NSPoint::new(PAD, y + 5.0), NSSize::new(8.0, 8.0)), tint(c, 1.0), 4.0);
        let head = format!("{}  ·  {}", alert.category.label(), human_title(alert));
        self.line(mtm, &astr(&head, 11.5, false, GREY, false), PAD + 14.0, y);
        let mut y = y + 22.0;

        if alert.covered.contains('\n') && !alert.replacements.is_empty() {
            let fix = &alert.replacements[0];
            let marked = marked_hunks(&alert.covered, &fixall::diff(&alert.covered, fix), 900);
            y = self.rich(mtm, &marked, PAD, y) + 8.0;
            let idx = self.push_edit(Edit {
                start: alert.location,
                expected: alert.covered.clone(),
                text: fix.clone(),
            });
            if alert.category == rules::Category::Correctness {
                self.accept_all.borrow_mut().push(idx as usize);
            }
            let title = astr("Accept", 13.0, true, (1.0, 1.0, 1.0), false);
            self.button(mtm, &title, "Accept", idx, sel!(pick:), PAD, y, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0]));
            y += 32.0;
        } else {
            let mut x = PAD;
            if !alert.covered.is_empty() && !alert.replacements.is_empty() {
                x += self.line(mtm, &astr(&alert.covered, 14.0, false, GREY, true), x, y + 3.0) + 8.0;
            }
            for fix in alert.replacements.iter().take(3) {
                let shown = if fix.is_empty() { "(remove)".to_string() } else { fix.clone() };
                let idx = self.push_edit(Edit {
                    start: alert.location,
                    expected: alert.covered.clone(),
                    text: fix.clone(),
                });
                if alert.category == rules::Category::Correctness && fix == &alert.replacements[0] {
                    self.accept_all.borrow_mut().push(idx as usize);
                }
                let title = astr(&shown, 14.0, true, INK, false);
                let probe = NSTextField::labelWithAttributedString(&title, mtm);
                probe.sizeToFit();
                if x > PAD && x + probe.frame().size.width + 20.0 > self.w() - PAD {
                    x = PAD;
                    y += 30.0;
                }
                x += self.button(mtm, &title, &shown, idx, sel!(pick:), x, y, Some(tint(c, 0.25))) + 6.0;
            }
            if !alert.replacements.is_empty() {
                y += 32.0;
            }
        }
        if explain {
            y = self.text(mtm, &alert.explanation, 12.0, false, INK, y);
        }

        self.dismissals
            .borrow_mut()
            .push((alert.covered.clone(), alert.title.clone()));
        let d = self.dismissals.borrow().len() as isize - 1;
        let mut x = PAD;
        x += self.link(mtm, "Dismiss", d, sel!(dismiss:), x, y) + 14.0;
        if alert.title == "Spelling" {
            self.link(mtm, "Add to dictionary", d, sel!(learn:), x, y);
        }
        y + 28.0
    }

    fn begin(&mut self, target: Option<ax::TextTarget>, mode: Mode, title: &str) {
        self.reset();
        if let Some(t) = target {
            self.target = Some(t);
        }
        // The assistant, and the results and previews opened from it, live in the docked
        // window; a card opened from an underline or a selection floats by the text.
        match mode {
            Mode::Assistant => self.docked = true,
            Mode::Alert | Mode::Selection => {
                if self.docked && self.assist.isVisible() {
                    self.assist.orderOut(None);
                }
                self.docked = false;
            }
            Mode::Results | Mode::Preview => {}
        }
        self.mount(self.docked);
        self.width.set(if self.docked { ASSIST_W - RAIL } else { WIDTH });
        self.background.ivars().plain.set(self.docked);
        self.background.ivars().band.set(!self.docked);
        self.title.setHidden(self.docked);
        if self.docked {
            self.assist.setTitle(&NSString::from_str(title));
        }
        self.mode = mode;
        self.is_open = true;
        self.busy = false;
        self.title.setStringValue(&NSString::from_str(title));
    }

    /// The one-suggestion card, opened by clicking an underline.
    pub fn show_alert(
        &mut self,
        target: ax::TextTarget,
        alert: rules::Alert,
        sentence: String,
        sent_start: usize,
        context: String,
    ) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(Some(target), Mode::Alert, "write");
        self.selected = sentence;
        self.sel_start = sent_start;
        self.context = context;
        self.anchor = (alert.location, alert.length);
        let mut y = self.alert_block(mtm, &alert, BAND + 12.0, true);
        y = self.rule(y);
        let mut items: Vec<(String, isize)> = QUICK
            .iter()
            .map(|&i| (format!("{} sentence", ACTIONS[i].short()), i as isize))
            .collect();
        items[0].0 = "Improve sentence".into();
        items.push(("More…".into(), TAG_MORE));
        y = self.chips(mtm, &items, y);
        self.place_and_show(y + 6.0);
    }

    /// The card on a selection (Control+Shift+.): its suggestions and every rewrite action.
    pub fn show(
        &mut self,
        target: ax::TextTarget,
        selected: String,
        sel_start: usize,
        context: String,
        alerts: Vec<rules::Alert>,
        anchor: (usize, usize),
    ) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(Some(target), Mode::Selection, "write");
        self.selected = selected;
        self.sel_start = sel_start;
        self.context = context;
        self.anchor = anchor;

        let mut clipped: String = self.selected.chars().take(240).collect();
        if clipped.len() < self.selected.len() {
            clipped.push('…');
        }
        let mut y = self.text(mtm, &clipped, 12.0, false, GREY, BAND + 10.0);
        y = self.rule(y + 2.0);
        let end = sel_start + self.selected.encode_utf16().count();
        let relevant: Vec<&rules::Alert> = alerts
            .iter()
            .filter(|a| a.length > 0 && a.location >= sel_start && a.location + a.length <= end)
            .collect();
        if relevant.is_empty() {
            y = self.text(mtm, "No issues found in this selection.", 12.0, false, GREY, y);
        } else {
            let mut shown = 0;
            for alert in &relevant {
                if y > 460.0 {
                    break;
                }
                y = self.alert_block(mtm, alert, y, true);
                shown += 1;
            }
            if shown < relevant.len() {
                y = self.text(mtm, &format!("{} more — click an underline to see it.", relevant.len() - shown), 11.0, false, GREY, y);
            }
        }
        y = self.rule(y);
        y = self.text(mtm, "Rewrite", 11.0, true, GREY, y);
        let items: Vec<(String, isize)> = ACTIONS
            .iter()
            .enumerate()
            .filter(|(i, _)| *i as isize != TAG_CUSTOM)
            .map(|(i, a)| (a.short().to_string(), i as isize))
            .collect();
        y = self.chips(mtm, &items, y);
        self.place_and_show(y + 6.0);
    }

    /// The assistant: "Review suggestions" with a count, category tabs, the expanded
    /// suggestion with Accept / Dismiss, the others as rows, and Fix all.
    pub fn show_assistant(
        &mut self,
        target: ax::TextTarget,
        field: String,
        alerts: Vec<rules::Alert>,
        scope: Option<(usize, usize)>,
    ) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(Some(target), Mode::Assistant, "write");
        // The assistant works on the selection, or on the text above an email's signature;
        // its rewrites, Fix all and tone use this range.
        let (lo, hi) = crate::work_range(&field, scope);
        self.shown_key = assistant_key(&field, &alerts, (lo, hi));
        self.scoped = scope.is_some();
        let units: Vec<u16> = field.encode_utf16().collect();
        self.selected = String::from_utf16_lossy(&units[lo.min(units.len())..hi.min(units.len())]);
        self.sel_start = lo;
        self.context = field.clone();
        self.anchor = (0, 0);
        let w = self.w();

        let cats = [
            None,
            Some(rules::Category::Correctness),
            Some(rules::Category::Clarity),
            Some(rules::Category::Engagement),
            Some(rules::Category::Delivery),
        ];
        let in_cat = |a: &rules::Alert, c: Option<rules::Category>| match c {
            None => true,
            Some(rules::Category::Engagement) => {
                matches!(a.category, rules::Category::Engagement | rules::Category::Style)
            }
            Some(c) => a.category == c,
        };

        // Heading with the count badge, and Fix all on the right.
        let mut y = 16.0;
        let head = astr(if self.scoped { "Selected text" } else { "Review suggestions" }, 16.0, true, INK, false);
        let hw = self.line(mtm, &head, PAD, y);
        let total = alerts.len();
        let badge = total.to_string();
        let bw = 20.0_f64.max(9.0 * badge.len() as f64 + 10.0);
        let bx = PAD + hw + 8.0;
        self.fill(NSRect::new(NSPoint::new(bx, y + 1.0), NSSize::new(bw, 20.0)), [0.373, 0.388, 0.408, 1.0], 10.0);
        let bt = astr(&badge, 11.5, true, (1.0, 1.0, 1.0), false);
        let probe = NSTextField::labelWithAttributedString(&bt, mtm);
        probe.sizeToFit();
        self.line(mtm, &bt, bx + (bw - probe.frame().size.width) / 2.0, y + 2.5);
        let fixable = alerts.iter().filter(|a| fixall::fixable(a)).count();
        if fixable > 0 {
            let label = "Fix all";
            let t = astr(label, 12.5, true, ACCENT, false);
            let p = NSTextField::labelWithAttributedString(&t, mtm);
            p.sizeToFit();
            let fw = p.frame().size.width + 20.0;
            let fx = w - PAD - fw;
            self.fill(NSRect::new(NSPoint::new(fx - 1.0, y - 3.0), NSSize::new(fw + 2.0, 28.0)), [ACCENT.0, ACCENT.1, ACCENT.2, 1.0], 6.0);
            self.button(mtm, &t, label, 0, sel!(fixAll:), fx, y - 2.0, Some([1.0, 1.0, 1.0, 1.0]));
            self.keep_tooltip(&format!("Preview and apply all {fixable} fixes"));
        }
        y += 40.0;
        if self.scoped {
            y = self.text(mtm, "Only the selected text is checked and changed.", 12.0, false, GREY, y - 10.0) + 6.0;
        }
        if !self.undo.borrow().is_empty() {
            let x = PAD + self.line(mtm, &astr("✓  Change made.", 12.5, false, GREY, false), PAD, y - 6.0) + 8.0;
            self.button(mtm, &astr("Undo", 12.5, true, ACCENT, false), "Undo", 0, sel!(undoLast:), x, y - 9.0, None);
            y += 22.0;
        }

        // Category tabs: a coloured bar over each name, dividers between, a rule below.
        let tab_w = w / 4.0;
        for (i, c) in cats.iter().enumerate().skip(1) {
            let x = (i - 1) as f64 * tab_w;
            let cat = c.unwrap();
            let n = alerts.iter().filter(|a| in_cat(a, *c)).count();
            let on = self.filter == i;
            let col = category_color(cat);
            let bar_alpha = if n == 0 && !on { 0.30 } else { 1.0 };
            self.fill(NSRect::new(NSPoint::new(x + tab_w / 2.0 - 20.0, y + 10.0), NSSize::new(40.0, 3.0)), tint(col, bar_alpha), 1.5);
            let name = if cat == rules::Category::Engagement { "Engagement" } else { cat.label() };
            let label = astr(name, 12.0, on, if on { INK } else { GREY }, false);
            let probe = NSTextField::labelWithAttributedString(&label, mtm);
            probe.sizeToFit();
            let lw = probe.frame().size.width;
            self.button(mtm, &label, name, i as isize, sel!(tab:), x + (tab_w - lw) / 2.0, y + 18.0, None);
            if on {
                self.fill(NSRect::new(NSPoint::new(x + 6.0, y + 45.0), NSSize::new(tab_w - 12.0, 2.0)), [ACCENT.0, ACCENT.1, ACCENT.2, 1.0], 1.0);
            }
            if i < 4 {
                self.fill(NSRect::new(NSPoint::new(x + tab_w, y + 4.0), NSSize::new(1.0, 40.0)), [0.902, 0.902, 0.902, 1.0], 0.0);
            }
        }
        self.fill(NSRect::new(NSPoint::new(0.0, y + 47.0), NSSize::new(w, 1.0)), DIVIDER, 0.0);
        y += 60.0;

        let shown: Vec<rules::Alert> =
            alerts.iter().filter(|a| in_cat(a, cats[self.filter.min(4)])).cloned().collect();
        if shown.is_empty() {
            let msg = if total == 0 { "✓  Looks good. No suggestions right now." } else { "Nothing in this category." };
            y = self.text(mtm, msg, 13.0, false, GREY, y + 40.0);
        }
        // Suggestion bundles: the correctness fixes in one sentence are one item.
        let groups = fixall::bundles(&field, &shown);
        if let Some(loc) = self.focus_loc.take() {
            if let Some(k) = groups.iter().position(|g| g.iter().any(|&i| shown[i].location == loc)) {
                self.expanded = k;
            }
        }
        if self.expanded >= groups.len() {
            self.expanded = groups.len().saturating_sub(1);
        }
        self.bundles.borrow_mut().clear();
        for (k, group) in groups.iter().enumerate() {
            let members: Vec<&rules::Alert> = group.iter().map(|&i| &shown[i]).collect();
            y = match (members.len(), k == self.expanded) {
                (1, true) => self.expanded_block(mtm, members[0], y),
                (1, false) => self.collapsed_row(mtm, members[0], k, y),
                (_, true) => self.bundle_block(mtm, &members, y),
                (_, false) => self.bundle_row(mtm, &members, k, y),
            };
            self.fill(NSRect::new(NSPoint::new(PAD, y), NSSize::new(w - PAD * 2.0, 1.0)), [0.890, 0.890, 0.890, 1.0], 0.0);
            y += 8.0;
        }
        self.place_and_show(y + 16.0);
    }

    /// Tooltip for the view added last.
    fn keep_tooltip(&self, tip: &str) {
        if let Some(v) = self.subviews.borrow().last() {
            crate::hovertip::attach(v, tip);
        }
    }

    /// The round category icon at the left of a suggestion.
    fn icon(&self, category: rules::Category, x: f64, y: f64) {
        let c = category_color(category);
        self.fill(NSRect::new(NSPoint::new(x, y), NSSize::new(20.0, 20.0)), tint(c, 0.18), 10.0);
        self.fill(NSRect::new(NSPoint::new(x + 6.0, y + 6.0), NSSize::new(8.0, 8.0)), tint(c, 1.0), 4.0);
        // A transparent view over the dot carries its hover tip.
        let mtm = MainThreadMarker::new().unwrap();
        let spot = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(x, y), NSSize::new(20.0, 20.0)));
        self.keep(spot);
        self.keep_tooltip(category_tip(category));
    }

    /// Wrapped attributed text at the left margin (indent `x`); returns the y below it.
    fn rich(&self, mtm: MainThreadMarker, text: &NSAttributedString, x: f64, y: f64) -> f64 {
        let width = self.w() - x - PAD;
        let field = NSTextField::labelWithAttributedString(text, mtm);
        field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        field.setMaximumNumberOfLines(0);
        field.setPreferredMaxLayoutWidth(width);
        let h = field.fittingSize().height.ceil();
        field.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(width, h)));
        self.keep(field.into_super().into_super());
        y + h
    }

    /// The open suggestion: category and title, the sentence with the change marked in it,
    /// then Accept, Dismiss and more.
    fn expanded_block(&self, mtm: MainThreadMarker, alert: &rules::Alert, y: f64) -> f64 {
        let w = self.w();
        self.icon(alert.category, PAD, y + 12.0);
        let head = format!("{}  ·  {}", alert.category.label(), human_title(alert));
        self.line(mtm, &astr(&head, 12.0, false, GREY, false), PAD + 28.0, y + 14.0);
        let mut y = y + 44.0;

        let marked = marked_sentence(&self.context, alert);
        y = self.rich(mtm, &marked, PAD, y) + 6.0;
        if !alert.explanation.is_empty() {
            y = self.text(mtm, &alert.explanation, 12.0, false, GREY, y);
        }
        y += 4.0;

        self.dismissals
            .borrow_mut()
            .push((alert.covered.clone(), alert.title.clone()));
        let d = self.dismissals.borrow().len() as isize - 1;
        let mut x = PAD;
        if let Some(fix) = alert.replacements.first().filter(|_| fixall::fixable(alert)) {
            let idx = self.push_edit(Edit { start: alert.location, expected: alert.covered.clone(), text: fix.clone() });
            let t = astr("Accept", 13.0, true, (1.0, 1.0, 1.0), false);
            x += self.button(mtm, &t, "Accept", idx, sel!(pick:), x, y + 2.0, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0])) + 14.0;
            // Other replacements, when there are any, as smaller choices.
            for (n, other) in alert.replacements.iter().enumerate().skip(1).take(2) {
                let idx = self.push_edit(Edit { start: alert.location, expected: alert.covered.clone(), text: other.clone() });
                let shown = if other.is_empty() { "(remove)".to_string() } else { other.clone() };
                let t = astr(&shown, 12.5, true, INK, false);
                if x + 80.0 < w - PAD {
                    x += self.button(mtm, &t, &shown, idx, sel!(pick:), x, y + 2.0, Some([0.941, 0.941, 0.941, 1.0])) + 8.0;
                }
                let _ = n;
            }
        }
        x += self.button(mtm, &astr("Dismiss", 13.0, false, GREY, false), "Dismiss", d, sel!(dismiss:), x, y + 2.0, None) + 14.0;
        if alert.title == "Spelling" {
            self.button(mtm, &astr("Add to dictionary", 13.0, false, GREY, false), "Add to dictionary", d, sel!(learn:), x, y + 2.0, None);
        }
        y + 40.0
    }

    /// An open bundle: "Correctness · Correct the sentence", the sentence with every change in
    /// it marked, and one Accept for all of them.
    fn bundle_block(&self, mtm: MainThreadMarker, members: &[&rules::Alert], y: f64) -> f64 {
        self.icon(rules::Category::Correctness, PAD, y + 12.0);
        self.line(mtm, &astr("Correctness  ·  Correct the sentence", 12.0, false, GREY, false), PAD + 28.0, y + 14.0);
        let mut y = y + 44.0;
        let (lo, hi) = fixall::sentence_range(&self.context, members[0].location);
        let units: Vec<u16> = self.context.encode_utf16().collect();
        let sentence = String::from_utf16_lossy(&units[lo.min(units.len())..hi.min(units.len())]);
        let hunks: Vec<fixall::Hunk> = members
            .iter()
            .map(|a| fixall::Hunk { start: a.location - lo, old: a.covered.clone(), new: a.replacements[0].clone() })
            .collect();
        y = self.rich(mtm, &marked_hunks(&sentence, &hunks, 2000), PAD, y) + 10.0;
        let edits: Vec<Edit> = members
            .iter()
            .map(|a| Edit { start: a.location, expected: a.covered.clone(), text: a.replacements[0].clone() })
            .collect();
        let keys: Vec<(String, String)> = members.iter().map(|a| (a.covered.clone(), a.title.clone())).collect();
        let id = {
            let mut b = self.bundles.borrow_mut();
            b.push((edits, keys));
            b.len() as isize - 1
        };
        let mut x = PAD;
        let t = astr("Accept", 13.0, true, (1.0, 1.0, 1.0), false);
        x += self.button(mtm, &t, "Accept", id, sel!(acceptBundle:), x, y + 2.0, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0])) + 14.0;
        self.button(mtm, &astr("Dismiss", 13.0, false, GREY, false), "Dismiss", id, sel!(dismissBundle:), x, y + 2.0, None);
        y + 40.0
    }

    /// A closed bundle row: "Correct the sentence" and the sentence.
    fn bundle_row(&self, mtm: MainThreadMarker, members: &[&rules::Alert], k: usize, y: f64) -> f64 {
        let (lo, hi) = fixall::sentence_range(&self.context, members[0].location);
        let units: Vec<u16> = self.context.encode_utf16().collect();
        let sentence = String::from_utf16_lossy(&units[lo.min(units.len())..hi.min(units.len())]);
        let mut fake = members[0].clone();
        fake.title = "Correct the sentence".into();
        fake.covered = sentence;
        self.collapsed_row(mtm, &fake, k, y)
    }

    /// A closed suggestion: icon, title and the words it is about; click to open it.
    fn collapsed_row(&self, mtm: MainThreadMarker, alert: &rules::Alert, k: usize, y: f64) -> f64 {
        let w = self.w();
        self.icon(alert.category, PAD, y + 18.0);
        self.line(mtm, &astr(&human_title(alert), 12.0, false, GREY, false), PAD + 28.0, y + 8.0);
        let mut preview: String = alert.covered.chars().take(60).collect();
        if preview.chars().count() < alert.covered.chars().count() {
            preview.push('…');
        }
        if preview.trim().is_empty() {
            preview = "(spacing)".into();
        }
        self.line(mtm, &astr(&preview, 14.0, false, INK, false), PAD + 28.0, y + 26.0);
        // The whole row is the button.
        let target = TARGET.with(|t| t.borrow().clone());
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(""),
                target.as_deref().map(|t| t as &AnyObject),
                Some(sel!(expand:)),
                mtm,
            )
        };
        b.setBordered(false);
        b.setTransparent(true);
        b.setTag(k as isize);
        b.setFrame(NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, 56.0)));
        self.keep(b.into_super().into_super());
        self.keep_tooltip("Open this suggestion");
        y + 56.0
    }

    /// The assistant when the focused app shows write no text.
    pub fn show_unavailable(&mut self) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Assistant, "write");
        self.shown_key = "unavailable".into();
        let y = self.text(mtm, "Review suggestions", 16.0, true, INK, 16.0);
        let y = self.text(mtm, "write can’t see the text in this app. Click into a text field to see its suggestions.", 13.0, false, GREY, y + 120.0);
        self.place_and_show(y + 16.0);
    }

    /// Ask AI: the writer types what to do with the text (Grammarly's AI Chat / custom prompt),
    /// with the AI tools one click away.
    pub fn show_ask(&mut self) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Results, "write — Ask AI");
        let w = self.w();
        let mut y = self.text(mtm, "Ask AI", 16.0, true, INK, 16.0);
        y = self.text(
            mtm,
            "About the whole text. Say what you want, for example “make it shorter and friendlier”.",
            12.5,
            false,
            GREY,
            y + 2.0,
        );
        let target = TARGET.with(|t| t.borrow().clone());
        let field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(PAD, y + 6.0), NSSize::new(w - PAD * 2.0, 64.0)),
        );
        field.setPlaceholderString(Some(&NSString::from_str("Tell write what to do with this text")));
        field.setEditable(true);
        field.setBezeled(true);
        field.setFont(Some(&font(13.0, false)));
        field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        unsafe {
            field.setTarget(target.as_deref().map(|t| t as &AnyObject));
            field.setAction(Some(sel!(askAI:)));
        }
        self.keep(field.clone().into_super().into_super());
        *self.ask_field.borrow_mut() = Some(field.clone());
        y += 80.0;
        let t = astr("Send", 13.0, true, (1.0, 1.0, 1.0), false);
        self.button(mtm, &t, "Send", 0, sel!(askAI:), PAD, y, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0]));
        y = self.rule(y + 40.0);
        y = self.text(mtm, "Or pick one", 11.5, true, GREY, y);
        let tools: Vec<(String, isize)> = [1usize, 11, 12, 6, 13, 14, 15, 16, 2, 4]
            .iter()
            .map(|&i| (ACTIONS[i].short().to_string(), i as isize))
            .collect();
        y = self.chips(mtm, &tools, y);
        self.place_and_show(y + 16.0);
        if self.docked {
            self.assist.makeKeyWindow();
            self.assist.makeFirstResponder(Some(&field));
        }
    }

    /// The Humanizer, as Grammarly's: "Adopt a voice" with its five voices, and "Describe a
    /// voice" for one of the writer's own. A voice rewrites the assistant's text (the
    /// selection, or the text above an email's signature) a paragraph at a time.
    pub fn show_voices(&mut self) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Results, "write — Humanizer");
        let w = self.w();
        let mut y = self.text(mtm, "Humanizer", 16.0, true, INK, 16.0);
        let scope = if self.scoped { "the selected text" } else { "your text" };
        y = self.text(mtm, &format!("Rewrite {scope} in a voice. Each changed paragraph comes as a suggestion to accept or dismiss."), 12.5, false, GREY, y + 2.0) + 6.0;
        y = self.text(mtm, "Adopt a voice", 11.5, true, GREY, y);
        for (i, (name, blurb, _)) in llm::VOICES.iter().enumerate() {
            let top = y;
            self.fill(NSRect::new(NSPoint::new(PAD, top), NSSize::new(w - PAD * 2.0, 54.0)), [0.965, 0.965, 0.965, 1.0], 8.0);
            if i == 0 {
                self.line(mtm, &astr("Reduce AI score", 10.5, true, ACCENT, false), w - PAD - 100.0, top + 6.0);
            }
            self.button(mtm, &astr(name, 13.5, true, INK, false), name, i as isize, sel!(pickVoice:), PAD + 12.0, top + 6.0, None);
            self.keep_tooltip(&format!("{name}: {blurb}"));
            self.line(mtm, &astr(blurb, 12.0, false, GREY, false), PAD + 12.0, top + 30.0);
            y = top + 62.0;
        }
        y = self.text(mtm, "Describe a voice", 11.5, true, GREY, y + 6.0);
        let target = TARGET.with(|t| t.borrow().clone());
        let field = NSTextField::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(PAD, y + 4.0), NSSize::new(w - PAD * 2.0 - 70.0, 26.0)));
        field.setPlaceholderString(Some(&NSString::from_str("For example: warm, short sentences, no jargon")));
        field.setEditable(true);
        field.setBezeled(true);
        field.setFont(Some(&font(13.0, false)));
        field.setTag(TAG_VOICE_DESCRIBED);
        unsafe {
            field.setTarget(target.as_deref().map(|t| t as &AnyObject));
            field.setAction(Some(sel!(pickVoice:)));
        }
        self.keep(field.clone().into_super().into_super());
        *self.voice_field.borrow_mut() = Some(field);
        let t = astr("Use", 13.0, true, (1.0, 1.0, 1.0), false);
        self.button(mtm, &t, "Use", TAG_VOICE_DESCRIBED, sel!(pickVoice:), w - PAD - 60.0, y + 5.0, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0]));
        self.place_and_show(y + 56.0);
    }

    /// The voice's suggestions: one per changed paragraph, with what changed, the paragraph
    /// with the change marked, Accept and Dismiss, and Accept all. `result` is a new answer
    /// from the model; None redraws the ones still open.
    pub fn show_voice_results(&mut self, result: Option<Result<Vec<(String, Edit)>, String>>) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Results, "write — Humanizer");
        let w = self.w();
        let name = self.voice_name.clone();
        let mut y = self.text(mtm, &name, 16.0, true, INK, 16.0);
        let mut error = None;
        match result {
            Some(Ok(items)) => *self.voice_items.borrow_mut() = items,
            Some(Err(e)) => error = Some(e),
            None => {}
        }
        let items = self.voice_items.borrow().clone();
        if let Some(e) = error {
            y = self.text(mtm, &e, 13.0, false, GREY, y + 4.0);
        } else if items.is_empty() {
            y = self.text(mtm, "✓  Nothing to change: your text already fits this voice.", 13.0, false, GREY, y + 4.0);
        } else {
            let n = items.len();
            y = self.text(mtm, &format!("{n} suggestion{}", if n == 1 { "" } else { "s" }), 12.5, false, GREY, y + 2.0);
            let t = astr("Accept all", 12.5, true, (1.0, 1.0, 1.0), false);
            self.button(mtm, &t, "Accept all", 0, sel!(acceptAllVoices:), w - PAD - 96.0, 14.0, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0]));
            y += 6.0;
            for (i, (label, edit)) in items.iter().enumerate() {
                let (head, note) = label.split_once('\n').unwrap_or((label.as_str(), ""));
                y = self.text(mtm, head, 13.0, true, INK, y);
                if !note.is_empty() {
                    y = self.text(mtm, &format!("Only you know: {note}"), 12.0, false, GREY, y + 2.0);
                }
                let hunks = fixall::diff(&edit.expected, &edit.text);
                y = self.rich(mtm, &marked_hunks(&edit.expected, &hunks, 4000), PAD, y + 2.0) + 8.0;
                let a = astr(if same_text(&edit.text, &edit.expected) { "Got it" } else { "Accept" }, 12.5, true, (1.0, 1.0, 1.0), false);
                let used = self.button(mtm, &a, "Accept", i as isize, sel!(acceptVoice:), PAD, y, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0]));
                self.button(mtm, &astr("Dismiss", 12.5, false, GREY, false), "Dismiss", i as isize, sel!(dismissVoice:), PAD + used + 12.0, y, None);
                y += 34.0;
                self.fill(NSRect::new(NSPoint::new(PAD, y), NSSize::new(w - PAD * 2.0, 1.0)), [0.890, 0.890, 0.890, 1.0], 0.0);
                y += 10.0;
            }
        }
        self.button(mtm, &astr("‹ All voices", 12.0, false, LINK, false), "All voices", 0, sel!(backToVoices:), PAD, y + 4.0, None);
        self.place_and_show(y + 44.0);
    }

    /// The Tone detector page: how the text sounds, Grammarly style.
    pub fn show_tone(&mut self, tones: Option<Result<Vec<llm::Tone>, String>>) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Results, "write — Tone");
        let w = self.w();
        let mut y = self.text(mtm, "Tone", 16.0, true, INK, 16.0);
        y = self.text(mtm, "How your text is likely to sound to a reader.", 12.5, false, GREY, y + 2.0) + 8.0;
        match tones {
            None => y = self.text(mtm, "Detecting tone…", 13.0, false, GREY, y),
            Some(Err(e)) => y = self.text(mtm, &e, 13.0, false, GREY, y),
            Some(Ok(t)) if t.is_empty() => {
                y = self.text(mtm, "To detect a tone, write needs 3 words or more.", 13.0, false, GREY, y)
            }
            Some(Ok(t)) => {
                for tone in t {
                    self.line(mtm, &astr(&tone.emoji, 22.0, false, INK, false), PAD, y);
                    self.line(mtm, &astr(&tone.label, 14.0, true, INK, false), PAD + 40.0, y + 5.0);
                    let bar = w - PAD * 2.0 - 40.0;
                    self.fill(NSRect::new(NSPoint::new(PAD + 40.0, y + 28.0), NSSize::new(bar, 4.0)), [0.902, 0.902, 0.902, 1.0], 2.0);
                    self.fill(
                        NSRect::new(NSPoint::new(PAD + 40.0, y + 28.0), NSSize::new(bar * tone.score.clamp(0.0, 1.0) as f64, 4.0)),
                        [ACCENT.0, ACCENT.1, ACCENT.2, 1.0],
                        2.0,
                    );
                    y += 46.0;
                }
            }
        }
        y = self.rule(y + 6.0);
        y = self.text(mtm, "Change the tone", 11.5, true, GREY, y);
        let tools: Vec<(String, isize)> = [2usize, 3, 4, 5, 7, 8].iter().map(|&i| (ACTIONS[i].short().to_string(), i as isize)).collect();
        y = self.chips(mtm, &tools, y);
        self.place_and_show(y + 16.0);
    }

    /// Fix all, step one: the page that says the preview is being prepared.
    pub fn show_preparing(&mut self, what: &str) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Preview, "write — Fix all");
        let mut y = if self.docked { 16.0 } else { BAND + 12.0 };
        y = self.text(mtm, "Fix all", 16.0, true, INK, y);
        y = self.text(mtm, &format!("Checking {what} and preparing a preview of every change…"), 12.5, false, GREY, y + 4.0);
        self.place_and_show(y + 16.0);
    }

    /// Fix all, step two: every change marked in the text, what is left for the writer, and
    /// Apply / Cancel. Nothing changes until Apply.
    pub fn show_preview(&mut self, plan: fixall::Plan, original: String) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Preview, "write — Fix all");
        let w = self.w();
        let mut y = if self.docked { 16.0 } else { BAND + 12.0 };
        let n = plan.hunks.len();
        let head = astr("Fix all", 16.0, true, INK, false);
        let hw = self.line(mtm, &head, PAD, y);
        let sub = match n {
            0 => "nothing to change".to_string(),
            1 => "1 change".to_string(),
            n => format!("{n} changes"),
        };
        self.line(mtm, &astr(&sub, 12.5, false, GREY, false), PAD + hw + 10.0, y + 3.0);
        y += 34.0;

        if n > 0 {
            let marked = marked_text(&original, &plan, if self.docked { 6000 } else { 900 });
            let top = y;
            y = self.rich(mtm, &marked, PAD, y + 10.0) + 10.0;
            self.fill(
                NSRect::new(NSPoint::new(PAD - 8.0, top), NSSize::new(w - PAD * 2.0 + 16.0, y - top)),
                [0.965, 0.969, 0.973, 1.0],
                8.0,
            );
            y += 14.0;
        } else {
            y = self.text(mtm, "✓  Nothing Fix all can change on its own.", 13.0, false, GREY, y);
        }

        if !plan.remaining.is_empty() {
            y = self.text(mtm, &format!("Still needs you ({})", plan.remaining.len()), 12.5, true, INK, y + 4.0);
            for a in plan.remaining.iter().take(8) {
                let mut words: String = a.covered.chars().take(50).collect();
                if words.trim().is_empty() {
                    words = "(spacing)".into();
                }
                let line = format!("{}: “{}”", human_title(a), words);
                self.icon(a.category, PAD, y + 1.0);
                y = self.rich(mtm, &astr(&line, 12.5, false, INK, false), PAD + 28.0, y + 2.0) + 6.0;
            }
            if plan.remaining.len() > 8 {
                y = self.text(mtm, &format!("and {} more", plan.remaining.len() - 8), 11.5, false, GREY, y);
            }
            y += 6.0;
        }

        y = self.rule(y + 4.0) + 4.0;
        let mut x = PAD;
        if n > 0 {
            let label = if n == 1 { "Apply 1 change".to_string() } else { format!("Apply all {n} changes") };
            x += self.button(mtm, &astr(&label, 13.0, true, (1.0, 1.0, 1.0), false), &label, 0, sel!(applyPlan:), x, y, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0])) + 14.0;
        }
        self.button(mtm, &astr(if n > 0 { "Cancel" } else { "Back" }, 13.0, false, GREY, false), "Cancel", 0, sel!(cancelPlan:), x, y, None);
        y += 40.0;
        *self.plan.borrow_mut() = Some((plan, original));
        self.place_and_show(y);
    }

    fn place_and_show(&self, total: f64) {
        if self.docked {
            self.show_docked(total);
            return;
        }
        let total = total.min(760.0);
        self.panel.setFrame_display(
            NSRect::new(self.panel.frame().origin, NSSize::new(self.w(), total)),
            true,
        );
        if let Some(target) = self.target.clone() {
            self.place_near(&target, total);
        }
        self.background.setNeedsDisplay(true);
        // Stay non-activating, as Grammarly does, so typing continues in the document and no
        // key bounces off the panel into a system beep. Escape and Return are watched globally.
        self.panel.orderFrontRegardless();
        let name = match self.mode {
            Mode::Alert => "card-alert",
            Mode::Selection => "card-selection",
            Mode::Assistant => "card-assistant",
            Mode::Results => "card-results",
            Mode::Preview => "card-preview",
        };
        crate::snapshot(&self.background, name);
    }

    /// The docked assistant: the page scrolls inside it; the window opens at the right edge
    /// of the screen with the text, vertically centred, and stays where the writer moves it.
    fn show_docked(&self, total: f64) {
        let mtm = MainThreadMarker::new().unwrap();
        let view_h = self.scroll.contentSize().height;
        self.background.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(self.w(), total.max(view_h))));
        self.background.scrollPoint(NSPoint::new(0.0, 0.0));
        self.background.setNeedsDisplay(true);
        if !self.assist.isVisible() {
            let placed = ASSIST_PLACED.with(|p| p.get());
            if !placed {
                let screens = NSScreen::screens(mtm);
                if screens.count() > 0 {
                    let mut screen = screens.objectAtIndex(0);
                    if let Some((x, y, _, _)) = self.target.as_ref().and_then(|t| t.visible_bounds()) {
                        let primary = screen.frame().size.height;
                        let (cx, cy) = (x, primary - y);
                        for i in 0..screens.count() {
                            let f = screens.objectAtIndex(i).frame();
                            if cx >= f.origin.x && cx <= f.origin.x + f.size.width && cy >= f.origin.y && cy <= f.origin.y + f.size.height {
                                screen = screens.objectAtIndex(i);
                            }
                        }
                    }
                    let f = screen.frame();
                    let v = screen.visibleFrame();
                    let x = f.origin.x + f.size.width - ASSIST_W;
                    let y = (f.origin.y + (f.size.height - ASSIST_H) / 2.0).max(v.origin.y);
                    self.assist.setFrameOrigin(NSPoint::new(x, y));
                    ASSIST_PLACED.with(|p| p.set(true));
                }
            }
        }
        self.assist.orderFrontRegardless();
        let name = match self.mode {
            Mode::Preview => "assistant-preview",
            Mode::Results => "assistant-results",
            _ => "assistant",
        };
        crate::snapshot(&self.background, name);
    }

    fn place_near(&self, target: &ax::TextTarget, total: f64) {
        let mtm = MainThreadMarker::new().unwrap();
        let screens = NSScreen::screens(mtm);
        if screens.count() == 0 {
            return;
        }
        let primary = screens.objectAtIndex(0).frame().size.height;
        let anchor = if self.mode == Mode::Assistant {
            None
        } else {
            target
                .bounds_for(self.anchor.0, self.anchor.1.max(1))
                .filter(|r| r.2 > 0.0 || r.3 > 0.0)
                .map(|(x, y, _, h)| (x, primary - y, primary - (y + h)))
        };
        let pill = crate::pill::frame();

        // The screen that holds the text, so the card does not jump to the main display.
        let probe = anchor
            .map(|(x, top, _)| (x, top))
            .or_else(|| pill.map(|p| (p.origin.x, p.origin.y)));
        let mut screen = screens.objectAtIndex(0);
        if let Some((x, top)) = probe {
            for i in 0..screens.count() {
                let f = screens.objectAtIndex(i).frame();
                if x >= f.origin.x && x <= f.origin.x + f.size.width && top >= f.origin.y && top <= f.origin.y + f.size.height {
                    screen = screens.objectAtIndex(i);
                    break;
                }
            }
        }
        let visible = screen.visibleFrame();

        let (mut px, mut py) = match (anchor, pill) {
            // Below the line when there is room, above it otherwise, as Grammarly does.
            (Some((x, _top, bottom)), _) if bottom - total - 6.0 >= visible.origin.y => (x - 16.0, bottom - total - 6.0),
            (Some((x, top, _)), _) => (x - 16.0, top + 6.0),
            // The assistant opens above the floating button, right edges aligned.
            (None, Some(p)) => (p.origin.x + p.size.width - self.w(), p.origin.y + p.size.height + 8.0),
            (None, None) => (
                visible.origin.x + visible.size.width - self.w() - 24.0,
                visible.origin.y + 60.0,
            ),
        };
        px = px
            .min(visible.origin.x + visible.size.width - self.w() - 8.0)
            .max(visible.origin.x + 8.0);
        py = py
            .min(visible.origin.y + visible.size.height - total - 8.0)
            .max(visible.origin.y + 8.0);
        self.panel
            .setFrame_display(NSRect::new(NSPoint::new(px, py), NSSize::new(self.w(), total)), true);
        crate::log(&format!("card at {px:.0},{py:.0} h={total:.0}"));
    }

    pub fn busy(&mut self, on: bool) {
        self.busy = on;
        let t = NSString::from_str(if on { "write — thinking…" } else { "write" });
        self.title.setStringValue(&t);
        if self.docked {
            self.assist.setTitle(&t);
        }
    }

    pub fn show_results(&mut self, outcome: llm::Outcome, action: Action, snapshot: String) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Results, action.label());
        let mut y = BAND + 12.0;
        if let Some(replacement) = &outcome.replacement {
            // "Fix all" replaces the whole field as it was when the request went out; every
            // other action replaces the card's selection.
            let edit = if action == Action::Correct {
                Edit { start: 0, expected: snapshot, text: replacement.clone() }
            } else {
                Edit { start: self.sel_start, expected: self.selected.clone(), text: replacement.clone() }
            };
            let unchanged = edit.expected == edit.text;
            self.push_edit(edit);
            let mut shown: String = replacement.chars().take(700).collect();
            if shown.len() < replacement.len() {
                shown.push('…');
            }
            if unchanged {
                y = self.text(mtm, "✓ Nothing to change.", 12.5, false, GREY, y);
            } else {
                let top = y;
                y = self.text(mtm, &shown, 13.0, false, INK, y + 8.0);
                self.fill(
                    NSRect::new(NSPoint::new(PAD - 8.0, top), NSSize::new(self.w() - PAD * 2.0 + 16.0, y - top + 4.0)),
                    [0.957, 0.965, 0.973, 1.0],
                    8.0,
                );
                y += 10.0;
                let label = "Replace selection";
                let w = self.button(mtm, &astr(label, 12.5, true, (1.0, 1.0, 1.0), false), label, 0, sel!(accept:), PAD, y, Some([ACCENT.0, ACCENT.1, ACCENT.2, 1.0]));
                self.link(mtm, "Copy", TAG_COPY, sel!(act:), PAD + w + 14.0, y);
                y += 36.0;
            }
        }
        if action != Action::Correct {
            for fix in outcome.fixes.iter().take(6) {
                if y > 520.0 {
                    break;
                }
                let original = fix.original.trim();
                let Some(off) = self.selected.find(original) else { continue };
                let mut x = PAD;
                x += self.line(mtm, &astr(original, 12.5, false, GREY, true), x, y + 3.0) + 8.0;
                let idx = self.push_edit(Edit {
                    start: self.sel_start + rules::utf16_offset(&self.selected, off),
                    expected: original.to_string(),
                    text: fix.replacement.trim().to_string(),
                });
                let shown = fix.replacement.trim();
                self.button(mtm, &astr(shown, 12.5, true, INK, false), shown, idx, sel!(pick:), x, y, Some([0.85, 0.93, 0.89, 1.0]));
                y += 28.0;
                y = self.text(mtm, &fix.reason, 11.0, false, GREY, y);
            }
        }
        for (title, reason, example) in outcome.items_display() {
            y = self.text(mtm, &title, 12.5, true, INK, y);
            y = self.text(mtm, &reason, 12.0, false, INK, y);
            if !example.is_empty() {
                y = self.text(mtm, &format!("e.g.  {example}"), 11.5, false, GREY, y);
            }
            y += 4.0;
        }
        y = self.rule(y);
        let items: Vec<(String, isize)> = ACTIONS
            .iter()
            .enumerate()
            .filter(|(i, _)| *i as isize != TAG_CUSTOM)
            .map(|(i, a)| (a.short().to_string(), i as isize))
            .collect();
        y = self.chips(mtm, &items, y);
        self.place_and_show(y + 6.0);
    }

    pub fn show_error(&mut self, message: &str) {
        let mtm = MainThreadMarker::new().unwrap();
        self.begin(None, Mode::Results, "write");
        let y = self.text(mtm, message, 12.5, false, INK, BAND + 12.0);
        self.place_and_show(y + 12.0);
    }

    /// The edit Return applies: only the one-suggestion card has a single obvious one.
    fn current_edit(&self) -> Option<isize> {
        (self.is_open && !self.docked && self.mode == Mode::Alert && !self.edits.borrow().is_empty()).then_some(0)
    }

    pub fn close(&mut self) {
        if self.is_open {
            crate::hovertip::hide();
            self.is_open = false;
            self.panel.orderOut(None);
            if self.docked {
                self.assist.orderOut(None);
                self.docked = false;
            }
        }
    }
}

/// A click elsewhere or Escape: closes the floating card. The docked assistant is a window
/// of its own and stays until its close button, as Grammarly's does.
pub fn close_if_open() {
    crate::log(&format!("close_if_open open={:?}", with_open(|c| c.is_open)));
    with_card(|c| {
        if !c.docked {
            c.close();
        }
    });
}

fn dispatch_action(tag: isize) {
    if tag == TAG_COPY {
        let text = with_card(|c| c.edits.borrow().first().map(|e| e.text.clone())).flatten();
        if let Some(text) = text {
            unsafe {
                let board = NSPasteboard::generalPasteboard();
                board.clearContents();
                board.setString_forType(&NSString::from_str(&text), NSPasteboardTypeString);
            }
        }
        return;
    }
    if tag == TAG_MORE {
        // From the one-suggestion card to the full rewrite card for the same sentence.
        let alerts = crate::current_state().map(|s| s.borrow().alerts.clone()).unwrap_or_default();
        with_card(|c| {
            let Some(target) = c.target.clone() else { return };
            let len = c.selected.encode_utf16().count();
            let (sel, start, ctx) = (c.selected.clone(), c.sel_start, c.context.clone());
            c.show(target, sel, start, ctx, alerts, (start, len));
        });
        return;
    }
    if tag == TAG_SUGGEST {
        with_card(|c| c.expanded = 0);
        open_assistant();
        return;
    }
    if tag == TAG_ASK {
        // Typing needs the docked assistant: the floating card cannot take the keyboard.
        if !with_card(|c| c.is_open && c.docked).unwrap_or(false) {
            open_assistant();
        }
        with_card(|c| {
            if c.docked {
                c.show_ask()
            }
        });
        return;
    }
    if tag == TAG_TONE {
        start_tone();
        return;
    }
    if tag == TAG_HUMANIZER {
        if !with_card(|c| c.is_open && c.docked).unwrap_or(false) {
            open_assistant();
        }
        with_card(|c| {
            if c.docked {
                c.show_voices()
            }
        });
        return;
    }
    if let Some(action) = ACTIONS.get(tag as usize) {
        if *action == Action::Correct {
            // Fix all previews every change first.
            start_fix_all();
        } else {
            run_model(*action);
        }
    }
}

/// After an edit from the assistant: select the writer's selection again (moved by the edit,
/// which leaves only a caret), let the field settle, re-read it, and redraw the list.
fn rerender_assistant_soon() {
    if let Some(state) = crate::current_state() {
        // No tick has run since the edits, so the state still holds the text and selection
        // from before them.
        let (target, before, scope) = {
            let s = state.borrow();
            (s.target.clone(), s.last_text.clone(), s.scope)
        };
        if let (Some(t), Some((lo, len))) = (target, scope) {
            let after = t.text().unwrap_or_default();
            let delta = after.encode_utf16().count() as i64 - before.encode_utf16().count() as i64;
            let len = (len as i64 + delta).max(1) as usize;
            let ok = t.set_selection(lo, len);
            crate::log(&format!("selection kept: {lo}+{len} ({ok})"));
        }
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(150));
        crate::main_thread(|| {
            crate::tick_now();
            if with_card(|c| c.is_open && c.docked).unwrap_or(false) {
                open_assistant();
            }
        });
    });
}

/// Normalize UTF-16 code units that editors rewrite on their own around an edit:
/// non-breaking space (U+00A0) -> regular space, curly quotes -> straight quotes.
#[inline]
pub fn norm_u16(u: u16) -> u16 {
    match u {
        0x00a0 => 0x0020,
        0x2018 | 0x2019 => 0x0027,
        0x201c | 0x201d => 0x0022,
        u => u,
    }
}

#[inline]
fn norm_char(c: char) -> char {
    match c {
        '\u{a0}' => ' ',
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        c => c,
    }
}

/// One planned edit with surrounding UTF-16 context captured from the snapshot so it can be
/// re-located accurately in the live field even after earlier edits shift offsets or the
/// editor moves an NBSP.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannedEdit {
    pub start: usize,
    pub expected: String,
    pub text: String,
    pub left_ctx: Vec<u16>,
    pub right_ctx: Vec<u16>,
}

impl PlannedEdit {
    pub fn expected_len16(&self) -> usize {
        self.expected.encode_utf16().count()
    }
}

/// Capture up to `CTX` UTF-16 units before and after each edit in `original`.
pub fn plan_edits(original: &str, edits: &[Edit]) -> Vec<PlannedEdit> {
    const CTX: usize = 24;
    let units: Vec<u16> = original.encode_utf16().collect();
    let mut sorted: Vec<Edit> = edits.to_vec();
    sorted.sort_by_key(|e| e.start);
    sorted
        .into_iter()
        .map(|e| {
            let start = e.start.min(units.len());
            let end = (start + e.expected.encode_utf16().count()).min(units.len());
            let left_lo = start.saturating_sub(CTX);
            let right_hi = (end + CTX).min(units.len());
            PlannedEdit {
                start,
                expected: e.expected,
                text: e.text,
                left_ctx: units[left_lo..start].to_vec(),
                right_ctx: units[end..right_hi].to_vec(),
            }
        })
        .collect()
}

fn match_left_ctx(units: &[u16], s: usize, ctx: &[u16]) -> usize {
    let mut n = 0;
    while n < ctx.len() && n < s {
        if norm_u16(units[s - 1 - n]) == norm_u16(ctx[ctx.len() - 1 - n]) {
            n += 1;
        } else {
            break;
        }
    }
    n
}

fn match_right_ctx(units: &[u16], end: usize, ctx: &[u16]) -> usize {
    let mut n = 0;
    while n < ctx.len() && end + n < units.len() {
        if norm_u16(units[end + n]) == norm_u16(ctx[n]) {
            n += 1;
        } else {
            break;
        }
    }
    n
}

/// Re-locate `planned` inside `units` within `bounds = (lo, hi)` (UTF-16), treating NBSP and
/// space (and curly/straight quotes) as equal and ranking candidates by surrounding context
/// match, then proximity to `hint`.
pub fn locate_edit(
    units: &[u16],
    planned: &PlannedEdit,
    hint: usize,
    bounds: (usize, usize),
) -> Option<usize> {
    let lo = bounds.0.min(units.len());
    let hi = bounds.1.min(units.len());
    let expected: Vec<u16> = planned.expected.encode_utf16().collect();
    if lo > hi || expected.len() > hi - lo {
        return None;
    }
    let matches_at = |s: usize| {
        s >= lo
            && s + expected.len() <= hi
            && units[s..s + expected.len()]
                .iter()
                .zip(&expected)
                .all(|(&a, &b)| norm_u16(a) == norm_u16(b))
    };
    let score_at = |s: usize| -> (usize, usize, usize) {
        let l = match_left_ctx(units, s, &planned.left_ctx);
        let r = match_right_ctx(units, s + expected.len(), &planned.right_ctx);
        (l * 2 + r, l, r)
    };
    let min_ctx = if expected.is_empty() {
        planned.left_ctx.len().min(3) + planned.right_ctx.len().min(3)
    } else if expected.len() <= 2 && planned.left_ctx.len() + planned.right_ctx.len() >= 4 {
        2
    } else {
        0
    };

    // Fast path: O(1) when the hint still sits at the exact spot with full left context.
    if matches_at(hint) {
        let (_, l, r) = score_at(hint);
        let full_left = l == planned.left_ctx.len().min(hint);
        if full_left && l + r >= min_ctx {
            return Some(hint);
        }
    }

    let max_start = hi - expected.len();
    let search_range = |r_lo: usize, r_hi: usize| -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize)> = None; // (pos, weighted_score)
        for s in r_lo..=r_hi {
            if !matches_at(s) {
                continue;
            }
            let (weighted, l, r) = score_at(s);
            if l + r < min_ctx {
                continue;
            }
            let better = match best {
                None => true,
                Some((bp, bs)) => {
                    weighted > bs || (weighted == bs && s.abs_diff(hint) < bp.abs_diff(hint))
                }
            };
            if better {
                best = Some((s, weighted));
            }
        }
        best
    };

    // On very large documents, check a local window around `hint` first so repeated edits stay fast.
    if max_start - lo > 8192 {
        let w_lo = hint.saturating_sub(4096).max(lo);
        let w_hi = hint.saturating_add(4096).min(max_start);
        if w_lo <= w_hi {
            if let Some((pos, _)) = search_range(w_lo, w_hi) {
                return Some(pos);
            }
        }
    }
    search_range(lo, max_start).map(|(pos, _)| pos)
}

/// Like `locate_edit`, returning `(live_start, live_len)` in UTF-16 units.
///
/// Falls back to matching an apostrophe-inserted auto-correction (e.g. macOS Mail's built-in
/// spellcheck turning `"dont"` into `"don’t"` while earlier edits on the same line are typed)
/// only when exact `locate_edit` fails, `expected` is a short ASCII word without apostrophes,
/// and both left and right surrounding contexts match at the candidate span.
pub fn locate_edit_span(
    units: &[u16],
    planned: &PlannedEdit,
    hint: usize,
    bounds: (usize, usize),
) -> Option<(usize, usize)> {
    if let Some(pos) = locate_edit(units, planned, hint, bounds) {
        return Some((pos, planned.expected_len16()));
    }
    let exp_u: Vec<u16> = planned.expected.encode_utf16().collect();
    if exp_u.len() < 2
        || exp_u.len() > 16
        || !planned.expected.bytes().all(|b| b.is_ascii_alphabetic())
        || planned.left_ctx.is_empty()
        || planned.right_ctx.is_empty()
    {
        return None;
    }
    let lo = bounds.0.min(units.len());
    let hi = bounds.1.min(units.len());
    let want_l = planned.left_ctx.len().min(3);
    let want_r = planned.right_ctx.len().min(3);
    let is_word = |u: u16| char::from_u32(u as u32).is_some_and(char::is_alphanumeric);
    let mut best: Option<(usize, usize, usize)> = None; // (pos, live_len, weighted_score)
    for extra in 1..=2 {
        let live_len = exp_u.len() + extra;
        if lo + live_len > hi {
            continue;
        }
        for s in lo..=(hi - live_len) {
            if (s > 0 && is_word(units[s - 1]))
                || (s + live_len < units.len() && is_word(units[s + live_len]))
            {
                continue;
            }
            let slice = &units[s..s + live_len];
            let mut apos = 0usize;
            let mut ei = 0usize;
            let mut ok = true;
            for &u in slice {
                if u == 0x0027 || u == 0x2019 {
                    apos += 1;
                } else if ei < exp_u.len() && norm_u16(u) == norm_u16(exp_u[ei]) {
                    ei += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok || apos != extra || ei != exp_u.len() {
                continue;
            }
            let l = match_left_ctx(units, s, &planned.left_ctx);
            let r = match_right_ctx(units, s + live_len, &planned.right_ctx);
            if l < want_l && r < want_r {
                continue;
            }
            let score = l * 2 + r;
            let better = match best {
                None => true,
                Some((bp, _, bs)) => {
                    score > bs || (score == bs && s.abs_diff(hint) < bp.abs_diff(hint))
                }
            };
            if better {
                best = Some((s, live_len, score));
            }
        }
    }
    best.map(|(pos, live_len, _)| (pos, live_len))
}

fn match_left_ctx_apos(units: &[u16], s: usize, ctx: &[u16]) -> usize {
    let mut ui = 0;
    let mut ci = 0;
    let mut skipped = 0;
    while ci < ctx.len() && ui < s {
        let u = units[s - 1 - ui];
        let c = ctx[ctx.len() - 1 - ci];
        if norm_u16(u) == norm_u16(c) {
            ui += 1;
            ci += 1;
        } else if skipped < 1 && (u == 0x0027 || u == 0x2019) && c != 0x0027 && c != 0x2019 {
            ui += 1;
            skipped += 1;
        } else {
            break;
        }
    }
    ci
}

/// If `planned.text` is already in place near `hint` with matching surrounding context (allowing
/// one editor-inserted apostrophe in `left_ctx`, e.g. macOS Mail auto-correcting `"dont"` to
/// `"don’t"` right next to a collapsed space), returns its UTF-16 start offset in `units`.
fn already_applied_at(
    units: &[u16],
    planned: &PlannedEdit,
    hint: usize,
    bounds: (usize, usize),
) -> Option<usize> {
    if planned.text.is_empty() && planned.left_ctx.is_empty() && planned.right_ctx.is_empty() {
        return None;
    }
    let want_l = planned.left_ctx.len().min(3);
    let want_r = planned.right_ctx.len().min(3);
    let text_u: Vec<u16> = planned.text.encode_utf16().collect();
    let check = PlannedEdit {
        start: planned.start,
        expected: planned.text.clone(),
        text: planned.text.clone(),
        left_ctx: planned.left_ctx.clone(),
        right_ctx: planned.right_ctx.clone(),
    };
    if let Some(pos) = locate_edit(units, &check, hint, bounds) {
        let l = match_left_ctx(units, pos, &planned.left_ctx);
        let r = match_right_ctx(units, pos + text_u.len(), &planned.right_ctx);
        if l >= want_l && r >= want_r {
            return Some(pos);
        }
    }
    let lo = bounds.0.min(units.len());
    let hi = bounds.1.min(units.len());
    if lo + text_u.len() > hi {
        return None;
    }
    let w_lo = hint.saturating_sub(16).max(lo);
    let w_hi = hint.saturating_add(16).min(hi - text_u.len());
    let mut best: Option<(usize, usize)> = None;
    for s in w_lo..=w_hi {
        if !units[s..s + text_u.len()]
            .iter()
            .zip(&text_u)
            .all(|(&a, &b)| norm_u16(a) == norm_u16(b))
        {
            continue;
        }
        let l = match_left_ctx_apos(units, s, &planned.left_ctx);
        let r = match_right_ctx(units, s + text_u.len(), &planned.right_ctx);
        if l < want_l || r < want_r {
            continue;
        }
        let score = l * 2 + r;
        let better = match best {
            None => true,
            Some((bp, bs)) => score > bs || (score == bs && s.abs_diff(hint) < bp.abs_diff(hint)),
        };
        if better {
            best = Some((s, score));
        }
    }
    best.map(|(pos, _)| pos)
}

/// True when `planned.text` is already in place near `hint` with matching surrounding context.
fn already_applied(
    units: &[u16],
    planned: &PlannedEdit,
    hint: usize,
    bounds: (usize, usize),
) -> bool {
    already_applied_at(units, planned, hint, bounds).is_some()
}

/// Outcome of applying a batch of planned edits.
#[derive(Clone, Debug)]
pub struct BatchOutcome {
    pub total: usize,
    pub applied: Vec<Edit>,
    pub failed: Vec<PlannedEdit>,
}

/// Human-readable error message naming the true count and the changes that were not made.
pub fn format_failure_message(total: usize, failed: &[PlannedEdit]) -> String {
    let shown: Vec<String> = failed
        .iter()
        .take(5)
        .map(|f| {
            let old = if f.expected.is_empty() {
                "insert".to_string()
            } else {
                format!("{:?}", f.expected)
            };
            format!("{old} → {:?}", f.text)
        })
        .collect();
    let more = if failed.len() > 5 {
        format!(" (+{} more)", failed.len() - 5)
    } else {
        String::new()
    };
    format!(
        "{} of {total} changes could not be made: {}{more}.",
        failed.len(),
        shown.join(", ")
    )
}

#[inline]
fn is_nl_u16(u: u16) -> bool {
    u == 0x0a || u == 0x0d || u == 0x2028 || u == 0x2029
}

#[inline]
fn is_ws_u16(u: u16) -> bool {
    char::from_u32(u as u32).is_some_and(char::is_whitespace)
}

/// Copy `units[a..b]`, converting isolated NBSP (`\u{a0}` not adjacent to another space)
/// to a normal ASCII space only at positions inside `clean_range` (every position outside
/// `clean_range` is copied verbatim so text outside a selection stays byte-for-byte identical).
fn copy_run_slice(units: &[u16], a: usize, b: usize, clean_range: Option<(usize, usize)>) -> Vec<u16> {
    let mut out = Vec::with_capacity(b.saturating_sub(a));
    for i in a..b {
        let u = units[i];
        let may_clean = clean_range.is_none_or(|(lo, hi)| i >= lo && i < hi);
        if u == 0x00a0 && may_clean {
            let prev_sp = i > 0 && matches!(units[i - 1], 0x0020 | 0x00a0);
            let next_sp = i + 1 < units.len() && matches!(units[i + 1], 0x0020 | 0x00a0);
            out.push(if !prev_sp && !next_sp { 0x0020 } else { u });
        } else {
            out.push(u);
        }
    }
    out
}

fn clean_isolated_nbsp(units: &[u16], a: usize, b: usize) -> Vec<u16> {
    copy_run_slice(units, a, b, None)
}

/// Apply a batch of planned edits back-to-front, re-reading the live field and re-locating
/// every remaining edit after each change. Never aborts remaining edits when one fails.
///
/// When `style_run` returns a uniform run (Outlook / WebKit text-op editors), adjacent edits
/// on the same line within that run are coalesced into a single edit (falling back to
/// individual edits if the coalesced edit fails), which keeps WebKit from splitting text nodes
/// and leaving NBSPs between words.
pub fn apply_batch<R, S, A>(
    original: &str,
    edits: &[Edit],
    scope: Option<(usize, usize)>,
    protected_from: Option<usize>,
    mut read_field: R,
    mut style_run: S,
    mut apply_one: A,
) -> BatchOutcome
where
    R: FnMut() -> String,
    S: FnMut(usize) -> Option<(usize, usize)>,
    A: FnMut(&str, usize, usize, &str, Option<(usize, usize)>) -> Result<(), String>,
{
    let planned = plan_edits(original, edits);
    let total = planned.len();
    let mut applied: Vec<Edit> = Vec::new();
    let mut failed: Vec<PlannedEdit> = Vec::new();
    if total == 0 {
        return BatchOutcome { total: 0, applied, failed };
    }

    let lo_bound = scope.map_or(0, |(lo, _)| lo);
    let mut hi_bound = scope.map_or(protected_from.unwrap_or(usize::MAX), |(_, hi)| hi);
    let mut idx = total;

    while idx > 0 {
        idx -= 1;
        let field = read_field();
        let units: Vec<u16> = field.encode_utf16().collect();
        let cur_hi = hi_bound.min(units.len());

        // Try coalescing multiple hunks that share one same-styled run on the same line.
        if let Some(last_pos) = locate_edit(&units, &planned[idx], planned[idx].start, (lo_bound, cur_hi)) {
            let last_end = last_pos + planned[idx].expected_len16();
            if let Some((rs, rl)) = style_run(last_end.saturating_sub(1).max(last_pos)) {
                let run_end = (rs + rl).min(units.len());
                if rs <= last_pos && last_end <= run_end {
                    let mut group: Vec<(usize, usize)> = vec![(idx, last_pos)]; // (planned_idx, live_pos)
                    let mut cur_lo_pos = last_pos;
                    let mut j = idx;
                    while j > 0 {
                        let prev = j - 1;
                        let Some(prev_pos) = locate_edit(
                            &units,
                            &planned[prev],
                            planned[prev].start,
                            (lo_bound.max(rs), cur_lo_pos),
                        ) else {
                            break;
                        };
                        let prev_end = prev_pos + planned[prev].expected_len16();
                        if prev_pos < rs || prev_end > cur_lo_pos {
                            break;
                        }
                        if units[prev_pos..last_end].iter().any(|&u| is_nl_u16(u)) {
                            break;
                        }
                        group.push((prev, prev_pos));
                        cur_lo_pos = prev_pos;
                        j = prev;
                    }
                    if group.len() >= 2 {
                        group.reverse(); // ascending order in the run
                        let span_start = group[0].1;
                        let span_end = last_end;
                        let mut merged: Vec<u16> = Vec::new();
                        let mut cursor = span_start;
                        for &(pi, pos) in &group {
                            merged.extend(clean_isolated_nbsp(&units, cursor, pos));
                            merged.extend(planned[pi].text.encode_utf16());
                            cursor = pos + planned[pi].expected_len16();
                        }
                        let merged_text = String::from_utf16_lossy(&merged);
                        if apply_one(&field, span_start, span_end - span_start, &merged_text, scope).is_ok() {
                            for &(pi, _) in group.iter().rev() {
                                applied.push(Edit {
                                    start: planned[pi].start,
                                    expected: planned[pi].expected.clone(),
                                    text: planned[pi].text.clone(),
                                });
                            }
                            hi_bound = span_start;
                            idx = group[0].0;
                            continue;
                        }
                        // If the coalesced attempt actually mutated the field (instead of
                        // leaving it unchanged), do not blindly re-apply hunks onto mutated
                        // text (which could double-apply e.g. "week" inside "weeks").
                        let after_fail = read_field();
                        if !same_text(&after_fail, &field) {
                            let units_now: Vec<u16> = after_fail.encode_utf16().collect();
                            for &(pi, _) in group.iter().rev() {
                                let p = &planned[pi];
                                if already_applied(&units_now, p, p.start, (lo_bound, units_now.len())) {
                                    applied.push(Edit {
                                        start: p.start,
                                        expected: p.expected.clone(),
                                        text: p.text.clone(),
                                    });
                                } else {
                                    failed.push(p.clone());
                                }
                            }
                            hi_bound = span_start;
                            idx = group[0].0;
                            continue;
                        }
                        // Field was unchanged: fall through and try each hunk individually
                        // by re-reading and re-locating one by one.
                    }
                }
            }
        }

        // Individual hunk: re-read field (in case a coalesced attempt touched it) and locate.
        let field = read_field();
        let units: Vec<u16> = field.encode_utf16().collect();
        let cur_hi = hi_bound.min(units.len());
        let p = &planned[idx];
        match locate_edit_span(&units, p, p.start, (lo_bound, cur_hi)) {
            Some((pos, len)) => {
                if apply_one(&field, pos, len, &p.text, scope).is_ok() {
                    applied.push(Edit {
                        start: p.start,
                        expected: p.expected.clone(),
                        text: p.text.clone(),
                    });
                    hi_bound = pos;
                } else {
                    let after_fail = read_field();
                    if !same_text(&after_fail, &field) {
                        let units_now: Vec<u16> = after_fail.encode_utf16().collect();
                        if let Some(applied_pos) =
                            already_applied_at(&units_now, p, pos, (lo_bound, units_now.len()))
                        {
                            applied.push(Edit {
                                start: p.start,
                                expected: p.expected.clone(),
                                text: p.text.clone(),
                            });
                            hi_bound = applied_pos;
                            continue;
                        }
                    }
                    failed.push(p.clone());
                }
            }
            None => {
                if !already_applied(&units, p, p.start, (lo_bound, cur_hi)) {
                    failed.push(p.clone());
                }
            }
        }
    }

    // Report failed edits in reading order so messages read naturally.
    failed.reverse();
    BatchOutcome { total, applied, failed }
}

/// True when `now` equals `want` except that the editor's smart-delete (Apple Mail's WebKit1
/// `AXTextOperation`) ate the single space immediately before `w_start`.
pub fn ate_space_before(
    units_before: &[u16],
    w_start: usize,
    want: &str,
    now: &str,
) -> bool {
    if w_start == 0 || w_start > units_before.len() {
        return false;
    }
    let prev = units_before[w_start - 1];
    if !is_ws_u16(prev) || is_nl_u16(prev) {
        return false;
    }
    let want_u: Vec<u16> = want.encode_utf16().collect();
    if w_start > want_u.len() {
        return false;
    }
    let mut without_space = Vec::with_capacity(want_u.len() - 1);
    without_space.extend_from_slice(&want_u[..w_start - 1]);
    without_space.extend_from_slice(&want_u[w_start..]);
    same_text(now, &String::from_utf16_lossy(&without_space))
}

/// True when the edit `(start, len) -> text` landed cleanly in `after` even though the editor
/// simultaneously auto-corrected another word elsewhere in the document (e.g. macOS Mail
/// turning `"dont"` into `"don’t"` on the same line while typing `" "` over `"\u{a0} "`).
pub fn local_edit_landed(
    before: &str,
    after: &str,
    start: usize,
    len: usize,
    text: &str,
) -> bool {
    if after == before {
        return false;
    }
    let before_u: Vec<u16> = before.encode_utf16().collect();
    let after_u: Vec<u16> = after.encode_utf16().collect();
    let end = start + len;
    if end > before_u.len() {
        return false;
    }
    let old_mid = &before_u[start..end];
    let text_u: Vec<u16> = text.encode_utf16().collect();
    if old_mid == text_u.as_slice() {
        return false;
    }
    // Overall document length drift beyond our own edit must be small (an auto-correction, not
    // an unrelated paste/truncation).
    let expected_delta = text_u.len() as isize - len as isize;
    let actual_delta = after_u.len() as isize - before_u.len() as isize;
    if (actual_delta - expected_delta).abs() > 8 {
        return false;
    }
    let l_lo = start.saturating_sub(12);
    let r_hi = (end + 12).min(before_u.len());
    let left_ctx = &before_u[l_lo..start];
    let right_ctx = &before_u[end..r_hi];
    if left_ctx.len() + right_ctx.len() < 4 {
        return false;
    }
    let pat_matches = |hay: &[u16], at: usize, mid: &[u16]| -> bool {
        let total = left_ctx.len() + mid.len() + right_ctx.len();
        if at + total > hay.len() {
            return false;
        }
        let l_ok = hay[at..at + left_ctx.len()]
            .iter()
            .zip(left_ctx)
            .all(|(&a, &b)| norm_u16(a) == norm_u16(b));
        if !l_ok {
            return false;
        }
        let m_at = at + left_ctx.len();
        if &hay[m_at..m_at + mid.len()] != mid {
            return false;
        }
        let r_at = m_at + mid.len();
        hay[r_at..r_at + right_ctx.len()]
            .iter()
            .zip(right_ctx)
            .all(|(&a, &b)| norm_u16(a) == norm_u16(b))
    };
    let w_lo = l_lo.saturating_sub(16);
    let w_hi = (l_lo + 16).min(after_u.len());
    let has_new = (w_lo..=w_hi).any(|p| pat_matches(&after_u, p, &text_u));
    let has_old = (w_lo..=w_hi).any(|p| pat_matches(&after_u, p, old_mid));
    has_new && !has_old
}

/// Line range `(line_start, line_len)` containing UTF-16 offset `idx` in `text`.
fn line_run(text: &str, idx: usize) -> Option<(usize, usize)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return None;
    }
    let i = idx.min(units.len().saturating_sub(1));
    let s = units[..i]
        .iter()
        .rposition(|&u| is_nl_u16(u))
        .map(|p| p + 1)
        .unwrap_or(0);
    let e = units[i..]
        .iter()
        .position(|&u| is_nl_u16(u))
        .map(|p| i + p)
        .unwrap_or(units.len());
    (e > s).then_some((s, e - s))
}

/// True when `now` equals `want` except that the editor (e.g. Slack's Quill when replacing an
/// entire `<p>` up to its final character) merged the block break `\n` immediately after the
/// typed replacement (`start + text_len`).
pub fn ate_newline_after(
    want: &str,
    now: &str,
    after_pos: usize,
) -> bool {
    let want_u: Vec<u16> = want.encode_utf16().collect();
    if after_pos >= want_u.len() || !is_nl_u16(want_u[after_pos]) {
        return false;
    }
    let mut without_nl = Vec::with_capacity(want_u.len() - 1);
    without_nl.extend_from_slice(&want_u[..after_pos]);
    without_nl.extend_from_slice(&want_u[after_pos + 1..]);
    same_text(now, &String::from_utf16_lossy(&without_nl))
}

/// Compute the span to type over with `type_over`:
/// - For collapsing redundant horizontal whitespace (such as `" \u{a0}"`, `"\u{a0} "`, or `"  "`
///   -> `" "`):
///   - When `replace_all_ws` is true (Apple Mail's WebKit1), select all units of the double
///     space and type one plain ASCII space `" "`: deleting only the leading `\u{a0}` caused
///     WebKit1's DeleteSelectionCommand to turn the surviving space back into `\u{a0}`.
///   - Otherwise (Chromium), delete ONLY the redundant char(s) while leaving an existing plain
///     ASCII `' '` untouched (or replace `"\u{a0}\u{a0}"` with `" "` in place), never touching
///     the end of a `<div>`/`<li>`.
/// - For zero-length insertions (e.g. inserting a comma), widens to the adjacent word so Chrome
///   and Mail accept the selection reliably.
/// - For a non-empty replacement that reaches a paragraph break (`\n` right after `end`), trims
///   any shared trailing UTF-16 suffix (such as a shared final `.`) so contenteditable editors
///   like Slack's Quill never empty the `<p>` element and merge it with the next paragraph.
pub fn type_span(
    units: &[u16],
    start: usize,
    expected_len: usize,
    new_text: &str,
    replace_all_ws: bool,
) -> (usize, usize, String) {
    let end = (start + expected_len).min(units.len());
    let all_ws = expected_len > 0
        && end == start + expected_len
        && units[start..end].iter().all(|&u| is_ws_u16(u));
    if all_ws && replace_all_ws && new_text.is_empty() {
        let mut lo = start;
        while lo > 0 && is_ws_u16(units[lo - 1]) && !is_nl_u16(units[lo - 1]) {
            lo -= 1;
        }
        let mut hi = end;
        while hi < units.len() && is_ws_u16(units[hi]) && !is_nl_u16(units[hi]) {
            hi += 1;
        }
        if hi - lo > expected_len {
            return (lo, hi - lo, " ".to_string());
        }
    }
    if all_ws && new_text == " " && expected_len >= 2 {
        if replace_all_ws {
            return (start, expected_len, " ".to_string());
        }
        if units[start] == 0x0020 {
            return (start + 1, expected_len - 1, String::new());
        }
        if units[end - 1] == 0x0020 {
            return (start, expected_len - 1, String::new());
        }
        return (start, expected_len, " ".to_string());
    }
    if expected_len == 0 {
        return word_aligned(units, start, expected_len, new_text);
    }
    if end < units.len() && is_nl_u16(units[end]) && !new_text.is_empty() {
        let new_u: Vec<u16> = new_text.encode_utf16().collect();
        let old_u = &units[start..end];
        let mut suf = 0usize;
        while suf + 1 < old_u.len()
            && suf + 1 < new_u.len()
            && old_u[old_u.len() - 1 - suf] == new_u[new_u.len() - 1 - suf]
        {
            suf += 1;
        }
        if suf > 0 {
            return (
                start,
                expected_len - suf,
                String::from_utf16_lossy(&new_u[..new_u.len() - suf]),
            );
        }
        // Final character changed (suf == 0): trim any shared leading prefix so contenteditable
        // editors (Quill/Slack, Chrome/Gmail) still keep at least one character in the `<p>`
        // and never empty it and collapse a following `<p><br></p>` blank line.
        let mut pre = 0usize;
        while pre + 1 < old_u.len() && pre + 1 < new_u.len() && old_u[pre] == new_u[pre] {
            pre += 1;
        }
        if pre > 0 {
            return (
                start + pre,
                expected_len - pre,
                String::from_utf16_lossy(&new_u[pre..]),
            );
        }
    }
    (start, expected_len, new_text.to_string())
}

/// Expand an Apple Mail (`is_web()`, legacy WebKit1) `AXTextOperation` edit left to the line's
/// start while leaving at least the final character of the line/div untouched.
///
/// Leaving the final character keeps WebKit1 from emptying the `<div>` (which inserted an
/// extra `\n`), while starting at `line_start` leaves no preceding space for WebKit1 to eat
/// or turn into `\u{a0}`. Characters outside `scope` are copied verbatim.
pub fn mail_line_span(
    units: &[u16],
    start: usize,
    len: usize,
    text: String,
    scope: Option<(usize, usize)>,
) -> (usize, usize, String) {
    let end = (start + len).min(units.len());
    if units.is_empty() || end > units.len() {
        return (start, len, text);
    }
    let line_start = units[..start]
        .iter()
        .rposition(|&u| is_nl_u16(u))
        .map(|p| p + 1)
        .unwrap_or(0);
    let line_end = units[end..]
        .iter()
        .position(|&u| is_nl_u16(u))
        .map(|p| end + p)
        .unwrap_or(units.len());
    if line_end <= line_start + 1 {
        return (start, len, text);
    }
    // Keep at least the last character of the line inside the div so WebKit1 does not split it.
    // When scoped to a mid-line selection, do not expand left before `start` so WebKit1 cannot
    // rewrite an existing NBSP (e.g. `there\u{a0}reports`) outside the selection.
    let span_start = match scope {
        Some((lo, _)) if lo > line_start => start,
        _ => line_start,
    };
    let mut new_u: Vec<u16> = copy_run_slice(units, span_start, start, scope);
    new_u.extend(text.encode_utf16());
    let mut span_end = end;
    if span_end < line_end {
        // Carry up to line_end - 1 if there is trailing text on the line.
        let keep_to = line_end - 1;
        if keep_to > span_end {
            new_u.extend(copy_run_slice(units, span_end, keep_to, scope));
            span_end = keep_to;
        }
    } else if span_end == line_end && !new_u.is_empty() && new_u.last() == Some(&units[line_end - 1]) {
        // Shared trailing character (e.g. '.'): leave it untouched in the div.
        new_u.pop();
        span_end -= 1;
    } else {
        // Edit changes the very last character of the line: cannot leave it untouched, so
        // keep the original word-aligned span (avoiding whole-div replacement).
        return (start, len, text);
    }
    if span_end <= span_start {
        return (start, len, text);
    }
    (span_start, span_end - span_start, String::from_utf16_lossy(&new_u))
}

/// Make one edit at an already-located `(start, expected_len)` in `field`.
fn apply_edit_at(
    target: &ax::TextTarget,
    field: &str,
    asked_start: usize,
    start: usize,
    expected_len: usize,
    new_text: &str,
    scope: Option<(usize, usize)>,
) -> Result<(), String> {
    let units: Vec<u16> = field.encode_utf16().collect();
    if start + expected_len > units.len() {
        return Err("The text changed. Close the card and try again.".to_string());
    }
    let mut after_units = units[..start].to_vec();
    after_units.extend(new_text.encode_utf16());
    after_units.extend_from_slice(&units[start + expected_len..]);
    let want = String::from_utf16_lossy(&after_units);

    // Mail's editor (a web root without a value) and Chromium browsers (which ignore
    // AXSelectedText and have no AXTextOperation) type fixes directly when the app is frontmost,
    // avoiding Mail's WebKit1 smart-delete quirks and Chrome's 700 ms dead AXSelectedText wait.
    // For a scoped double-space collapse in WebKit AXTextOperation editors (Outlook), typing
    // one plain space over the two whitespace units avoids WebKit converting the space just
    // outside the selection into U+00A0.
    let is_chromium_web = target.is_chromium() && target.in_web_content();
    // A Chromium editor (Slack, Teams) takes fixes only as typed keys, so when the assistant
    // shows a field whose app is no longer in front, bring that app forward first.
    if is_chromium_web && ax::frontmost_app().map(|a| a.0) != Some(target.pid) {
        ax::activate(target.pid);
        for _ in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if ax::frontmost_app().map(|a| a.0) == Some(target.pid) {
                break;
            }
        }
        crate::log(&format!("apply: brought {} forward to type the fix", target.app_label()));
    }
    let end_u = (start + expected_len).min(units.len());
    let scoped_ws_collapse = scope.is_some()
        && target.has_web_text_op()
        && expected_len >= 2
        && new_text == " "
        && end_u == start + expected_len
        && units[start..end_u].iter().all(|&u| is_ws_u16(u));
    let prefer_type = target.is_web() || is_chromium_web || scoped_ws_collapse;
    if prefer_type {
        let replace_all_ws = target.is_web() || scoped_ws_collapse;
        let (t_start, t_len, t_text) = type_span(&units, start, expected_len, new_text, replace_all_ws);
        // In Chromium contenteditables (Slack Quill, Chrome/Gmail), wiping an entire `<p>` right
        // before `\n` (when neither prefix nor suffix matched) can silently collapse a following
        // `<p><br></p>` blank line whose `AXValue` is already indistinguishable from `<p>P1</p><p>P2</p>`.
        // Keep the block non-empty by leaving its last unit alive during the replacement, then
        // deleting that single leftover unit once `t_text` is in place.
        let wipes_whole_block_before_nl = is_chromium_web
            && t_len >= 2
            && !t_text.is_empty()
            && !t_text.contains('\n')
            && (t_start == 0 || is_nl_u16(units[t_start - 1]))
            && t_start + t_len < units.len()
            && is_nl_u16(units[t_start + t_len]);
        if wipes_whole_block_before_nl {
            let head_len = t_len - 1;
            let head_expected = String::from_utf16_lossy(&units[t_start..t_start + head_len]);
            let mut mid_units = units[..t_start].to_vec();
            mid_units.extend(t_text.encode_utf16());
            mid_units.extend_from_slice(&units[t_start + head_len..]);
            let mid_want = String::from_utf16_lossy(&mid_units);
            if type_over(target, field, t_start, head_len, &head_expected, &t_text, &mid_want) {
                let tail_pos = t_start + t_text.encode_utf16().count();
                let tail_char = String::from_utf16_lossy(&units[t_start + head_len..t_start + t_len]);
                let mid_field = target.text().unwrap_or_else(|| mid_want.clone());
                if type_over(target, &mid_field, tail_pos, 1, &tail_char, "", &want) {
                    crate::log(&format!(
                        "apply: app={} editor={} typed (non-emptying block) at {t_start} (asked {asked_start})",
                        target.app_label(),
                        target.editor_kind()
                    ));
                    return Ok(());
                }
            }
            let now_web = target.text().unwrap_or_default();
            if same_text(&now_web, &want) {
                return Ok(());
            }
            if !same_text(&now_web, field) {
                return Err("The fix did not come out as expected. Check the text.".to_string());
            }
        }
        let t_expected = String::from_utf16_lossy(&units[t_start..(t_start + t_len).min(units.len())]);
        if type_over(target, field, t_start, t_len, &t_expected, &t_text, &want) {
            crate::log(&format!(
                "apply: app={} editor={} typed at {t_start} (asked {asked_start})",
                target.app_label(),
                target.editor_kind()
            ));
            return Ok(());
        }
        let now_web = target.text().unwrap_or_default();
        if !same_text(&now_web, field) {
            if same_text(&now_web, &want)
                || local_edit_landed(field, &now_web, t_start, t_len, &t_text)
            {
                return Ok(());
            }
            return Err("The fix did not come out as expected. Check the text.".to_string());
        }
        if is_chromium_web && ax::frontmost_app().map(|a| a.0) == Some(target.pid) {
            return Err("Could not edit that field. Use Copy instead.".to_string());
        }
    }
    // In web content the write may go through WebKit's smart replace, which adds a space
    // where the new text meets a letter: replace whole words there, and in WebKit text-op
    // editors (Outlook via AXStyleRangeForIndex) expand to safe run boundaries (preserving
    // text outside any active selection verbatim so WebKit cannot inject NBSPs outside it).
    // In Apple Mail's AXTextOperation fallback, expand left to line start while leaving the
    // line's final character inside the div so WebKit1 neither eats spaces nor splits the div.
    let (w_start, w_len, w_text) = if target.in_web_content() {
        let (s, l, t) = word_aligned(&units, start, expected_len, new_text);
        if target.has_web_text_op() {
            let run = target.style_run(s + l.saturating_sub(1));
            to_run_bounds(&units, run, s, l, t, scope)
        } else if target.is_web() {
            mail_line_span(&units, s, l, t, scope)
        } else {
            (s, l, t)
        }
    } else {
        (start, expected_len, new_text.to_string())
    };
    let wrote = target.set_selection(w_start, w_len) && target.replace_selection(&w_text);
    // Chrome applies an AX write a moment later; wait for it before trying anything else, or
    // the fallbacks would make the change a second time.
    let mut now = target.text().unwrap_or_default();
    if wrote && same_text(&now, field) {
        now = wait_for_change(target, field, 700);
    }
    // Apple Mail's legacy WebKit1 AXTextOperation smart-deletes the space immediately before
    // a mid-line selection ("We was" -> "Wewere"). When that is the only difference, re-insert
    // the eaten space by replacing the newly inserted word (now adjacent to a non-space) with
    // " " + w_text.
    if target.is_web() && wrote && !same_text(&now, &want) && ate_space_before(&units, w_start, &want, &now) {
        let w_text_len16 = w_text.encode_utf16().count();
        let fix_str = format!(" {w_text}");
        if target.set_selection(w_start - 1, w_text_len16) && target.replace_selection(&fix_str) {
            now = wait_for_text(target, &want, 400);
        }
    }
    crate::log(&format!(
        "apply: app={} editor={} start={start} (asked {asked_start}) len={expected_len} span=({w_start},{w_len}) wrote={wrote} matches={} field {}->{}",
        target.app_label(),
        target.editor_kind(),
        same_text(&now, &want),
        units.len(),
        now.encode_utf16().count()
    ));
    if same_text(&now, &want) {
        return Ok(());
    }
    if !same_text(&now, field) {
        // Changed, but not (yet) into what was asked. Give a late write a moment, then stop:
        // writing over it again could put the fix in the wrong place.
        let later = wait_for_text(target, &want, 600);
        if same_text(&later, &want) {
            return Ok(());
        }
        crate::log(&format!(
            "apply: field changed into something else: {:?}",
            first_difference(&later, &want)
        ));
        return Err("The fix did not come out as expected. Check the text.".to_string());
    }
    // Some fields ignore AXSelectedText; write the whole value instead. Not in Word: its
    // AXValue is one page of a formatted document, and writing it would drop the formatting.
    // Not in web content either (Chrome, Outlook on the web, Gmail): there AXValue is the plain
    // text of formatted content, and writing it back dropped the blank lines between paragraphs.
    let word = target.bundle_id.as_deref() == Some("com.microsoft.Word") || target.in_web_content();
    if !word && target.set_value(&want) && same_text(&wait_for_change(target, field, 500), &want) {
        target.set_selection(start + new_text.encode_utf16().count(), 0);
        return Ok(());
    }
    // Browsers (Chrome) report success for both and change nothing: select the words and type
    // the fix as keystrokes, the way Grammarly's InputEventUtils does.
    let (t_start, t_len, t_text) = type_span(&units, start, expected_len, new_text, target.is_web());
    let t_expected = String::from_utf16_lossy(&units[t_start..(t_start + t_len).min(units.len())]);
    if type_over(target, field, t_start, t_len, &t_expected, &t_text, &want) {
        return Ok(());
    }
    Err("Could not edit that field. Use Copy instead.".to_string())
}

/// Make one edit in the live field, optionally clamped to `scope`. The expected text is
/// checked first, so a field that changed since the card opened is never overwritten in the
/// wrong place.
pub fn apply_edit_in_scope(
    target: &ax::TextTarget,
    edit: &Edit,
    scope: Option<(usize, usize)>,
) -> Result<(), String> {
    let field = target.text().unwrap_or_default();
    let units: Vec<u16> = field.encode_utf16().collect();
    let planned = PlannedEdit {
        start: edit.start,
        expected: edit.expected.clone(),
        text: edit.text.clone(),
        left_ctx: Vec::new(),
        right_ctx: Vec::new(),
    };
    let bounds = scope.unwrap_or((0, units.len()));
    let start = locate_edit(&units, &planned, edit.start, bounds)
        .ok_or_else(|| "The text changed. Close the card and try again.".to_string())?;
    apply_edit_at(
        target,
        &field,
        edit.start,
        start,
        planned.expected_len16(),
        &edit.text,
        scope,
    )
}

/// Make one edit in the live field.
pub fn apply_edit(target: &ax::TextTarget, edit: &Edit) -> Result<(), String> {
    apply_edit_in_scope(target, edit, None)
}

/// True when `units[..pos]` ends right after a non-editable rich-editor list marker:
/// a Private Use Area bullet glyph (Slack's `\u{e506}`) or a line-start ordered marker (`1.`, `12.`).
pub fn is_list_marker_end(units: &[u16], pos: usize) -> bool {
    if pos == 0 || pos > units.len() {
        return false;
    }
    let prev = units[pos - 1];
    if (0xE000..=0xF8FF).contains(&prev) {
        return true;
    }
    // "3.5" is a number, not a list marker.
    if prev == '.' as u16 && pos >= 2 && !units.get(pos).is_some_and(|&u| (b'0' as u16..=b'9' as u16).contains(&u)) {
        let line_start = units[..pos]
            .iter()
            .rposition(|&u| is_nl_u16(u))
            .map(|p| p + 1)
            .unwrap_or(0);
        let digits = &units[line_start..pos - 1];
        if !digits.is_empty() && digits.iter().all(|&u| (b'0' as u16..=b'9' as u16).contains(&u)) {
            return true;
        }
    }
    false
}

/// Split replacement text for `type_over` on line breaks (`\r\n`, `\n`, `\r`) so no raw newline
/// or plain Return/Enter key is ever posted into a chat compose box (Slack, Teams, etc.).
/// Each boundary between segments is typed as Shift+Return with explicit modifier release.
pub fn split_type_segments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push(&text[start..i]);
            i += if i + 1 < bytes.len() && bytes[i + 1] == b'\n' { 2 } else { 1 };
            start = i;
        } else if bytes[i] == b'\n' {
            out.push(&text[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&text[start..]);
    out
}

/// Grow the edit `len` units at `start` -> `text` until both ends sit between a space (or the
/// field's edge) and a word, taking the same words into `text`: "T" in "A Test" becomes
/// "Test" -> "test", a comma inserted after "apples" becomes "apples" -> "apples,", and an
/// edit that starts or ends with a space takes the word on that side too. Never crosses a
/// line break or a non-editable rich-editor list marker (`1.`, `\u{e506}`).
pub fn word_aligned(units: &[u16], start: usize, len: usize, text: &str) -> (usize, usize, String) {
    let (mut lo, mut hi) = (start.min(units.len()), (start + len).min(units.len()));
    while lo > 0
        && !is_nl_u16(units[lo - 1])
        && !is_list_marker_end(units, lo)
        && (!is_ws_u16(units[lo - 1]) || (lo < hi && is_ws_u16(units[lo])))
    {
        lo -= 1;
    }
    while hi < units.len() && !is_nl_u16(units[hi]) && (!is_ws_u16(units[hi]) || (hi > lo && is_ws_u16(units[hi - 1]))) {
        hi += 1;
    }
    let mut new = units[lo..start].to_vec();
    new.extend(text.encode_utf16());
    new.extend_from_slice(&units[(start + len).min(units.len())..hi]);
    (lo, hi - lo, String::from_utf16_lossy(&new))
}

/// Carry a WebKit `AXTextOperation` edit out to the safe bounds of its same-styled text run
/// (`AXStyleRangeForIndex`), so WebKit leaves no stray NBSPs while never triggering smart
/// replace's double-space insertion:
/// - never crosses a line break;
/// - never starts or ends on whitespace adjacent to a word (the cause of `"the \u{a0}deadline"`
///   when a previous edit split the style run right after `"the\u{a0}"`);
/// - never ends mid-word;
/// - when `scope` is `Some((lo, hi))`, every character outside `lo..hi` is copied verbatim so
///   text outside the selection stays byte-for-byte identical while WebKit cannot turn a space
///   right outside the selection into an NBSP;
/// - cleans isolated NBSPs inside the editable range back to normal spaces.
pub fn to_run_bounds(
    units: &[u16],
    run: Option<(usize, usize)>,
    start: usize,
    len: usize,
    text: String,
    scope: Option<(usize, usize)>,
) -> (usize, usize, String) {
    let end = (start + len).min(units.len());
    let Some((rs, rl)) = run else {
        return (start, len, text);
    };
    let run_end_raw = (rs + rl).min(units.len());
    if rs > start || run_end_raw < end {
        return (start, len, text);
    }

    // Left bound: stay on the same line, never start mid-word or on mid-line whitespace.
    // When scoped to a selection, do not expand left before `start` so WebKit never starts its
    // replacement right beside an outside space (which WebKit would turn into U+00A0).
    let mut cand_lo = if scope.is_some() {
        start
    } else {
        match units[rs..start].iter().rposition(|&u| is_nl_u16(u)) {
            Some(p) => rs + p + 1,
            None => rs,
        }
    };
    if cand_lo > 0 && !is_nl_u16(units[cand_lo - 1]) {
        while cand_lo < start && is_ws_u16(units[cand_lo]) {
            cand_lo += 1;
        }
        if cand_lo > 0 && !is_nl_u16(units[cand_lo - 1]) && !is_ws_u16(units[cand_lo - 1]) {
            cand_lo = start;
        }
    }

    // Right bound: stay on the same line, trim trailing whitespace so replacement never ends
    // on a space/NBSP next to a word, and never stop mid-word.
    let mut cand_hi = match units[end..run_end_raw].iter().position(|&u| is_nl_u16(u)) {
        Some(p) => end + p,
        None => run_end_raw,
    };
    while cand_hi > end && is_ws_u16(units[cand_hi - 1]) {
        cand_hi -= 1;
    }
    if cand_hi < units.len() && !is_nl_u16(units[cand_hi]) && !is_ws_u16(units[cand_hi]) {
        cand_hi = end;
    }

    if cand_lo == start && cand_hi == end {
        return (start, len, text);
    }
    let mut new = copy_run_slice(units, cand_lo, start, scope);
    new.extend(text.encode_utf16());
    new.extend(copy_run_slice(units, end, cand_hi, scope));
    (cand_lo, cand_hi - cand_lo, String::from_utf16_lossy(&new))
}

/// Text equality that ignores what editors change on their own around an edit: a space that
/// became a non-breaking space (Outlook, Mail) and straight versus curly quotes.
pub fn same_text(a: &str, b: &str) -> bool {
    a.chars().map(norm_char).eq(b.chars().map(norm_char))
}

/// Where two texts first genuinely differ (after NBSP/quote normalization), for the log.
fn first_difference(a: &str, b: &str) -> (usize, String, String) {
    let at = a
        .chars()
        .zip(b.chars())
        .take_while(|&(x, y)| norm_char(x) == norm_char(y))
        .count();
    let near = |s: &str| s.chars().skip(at.saturating_sub(10)).take(30).collect::<String>();
    (at, near(a), near(b))
}

/// Read the field until it reads `want` (loosely), for at most `ms` milliseconds.
fn wait_for_text(target: &ax::TextTarget, want: &str, ms: u64) -> String {
    let mut now = target.text().unwrap_or_default();
    let mut waited = 0;
    while !same_text(&now, want) && waited < ms {
        std::thread::sleep(std::time::Duration::from_millis(40));
        waited += 40;
        now = target.text().unwrap_or_default();
    }
    now
}

/// Read the field until it differs from `before` (ignoring NBSP/quote normalization), for at
/// most `ms` milliseconds.
fn wait_for_change(target: &ax::TextTarget, before: &str, ms: u64) -> String {
    let mut now = target.text().unwrap_or_default();
    let mut waited = 0;
    while same_text(&now, before) && waited < ms {
        std::thread::sleep(std::time::Duration::from_millis(40));
        waited += 40;
        now = target.text().unwrap_or_default();
    }
    now
}

/// True when the editor's live `AXSelectedText` confirms the exact `expected` span is selected
/// at the intended position, even if `ChromiumOffsetMap` drifted from `AXSelectedTextRange`
/// (e.g. Gmail/Chrome when `AXStringForRange` inserts a space absent from `AXValue`, causing
/// `mapped_ax_range(0, 259) = (0, 260)` while Chrome selects `(0, 259)` with exact `expected`).
pub fn selection_text_confirmed(
    before: &str,
    start: usize,
    len: usize,
    want_raw: Option<(usize, usize)>,
    got_raw: Option<(usize, usize)>,
    expected: &str,
    sel_text: Option<&str>,
) -> bool {
    if len == 0 || expected.is_empty() || expected.contains('\n') {
        return false;
    }
    let Some(st) = sel_text else {
        return false;
    };
    if st.is_empty() || !same_text(st, expected) {
        return false;
    }
    let Some((got_loc, got_len)) = got_raw else {
        return false;
    };
    let loc_ok = got_loc.abs_diff(start) <= 8
        || want_raw.is_some_and(|(wl, _)| got_loc.abs_diff(wl) <= 8);
    let len_ok = got_len.abs_diff(len) <= 8
        || want_raw.is_some_and(|(_, wlen)| got_len.abs_diff(wlen) <= 8);
    if !loc_ok || !len_ok {
        return false;
    }
    // Disambiguation safety: if `expected` appears again nearby in `before`, require `got_loc`
    // to match `start` or `want_raw.0` exactly so a shifted selection cannot hit a neighbor copy.
    let exact_loc = got_loc == start || want_raw.is_some_and(|(wl, _)| got_loc == wl);
    if !exact_loc {
        let before_u: Vec<u16> = before.encode_utf16().collect();
        let exp_u: Vec<u16> = expected.encode_utf16().collect();
        if !exp_u.is_empty() && exp_u.len() <= before_u.len() {
            let lo = start.saturating_sub(16);
            let hi = (start + 16).min(before_u.len() - exp_u.len());
            let mut hits = 0usize;
            for pos in lo..=hi {
                if before_u[pos..pos + exp_u.len()]
                    .iter()
                    .zip(&exp_u)
                    .all(|(&a, &b)| norm_u16(a) == norm_u16(b))
                {
                    hits += 1;
                    if hits > 1 {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// Select `len` units at `start` and type `text` over them with synthetic key events, then
/// wait for the field to read `want`. Only when the field's app is in front, so the keys
/// cannot land anywhere else. Verifies `selected_text` matches `expected` before posting any
/// keystrokes so an editor range mismatch can never overwrite the wrong words.
fn type_over(
    target: &ax::TextTarget,
    before: &str,
    start: usize,
    len: usize,
    expected: &str,
    text: &str,
    want: &str,
) -> bool {
    use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation};
    if ax::frontmost_app().map(|a| a.0) != Some(target.pid) {
        return false;
    }
    // If write's own panel took key focus (e.g. after typing in Ask AI or clicking a button),
    // return keyboard focus to the target app and element before posting synthetic keys.
    let own_key = MainThreadMarker::new()
        .and_then(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).keyWindow())
        .is_some();
    if own_key {
        ax::activate(target.pid);
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    if !target.is_focused() {
        let _ = target.focus();
        for _ in 0..4 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if target.is_focused() {
                break;
            }
        }
        crate::log(&format!("type_over: re-focused target element (focused={})", target.is_focused()));
    }
    let orig_raw_sel = target.raw_selected_range();
    let restore_sel = || {
        if let Some((ol, olen)) = orig_raw_sel {
            let _ = target.set_raw_selection(ol, olen);
        }
    };
    if !target.set_selection(start, len) {
        return false;
    }
    // Chrome and Mail update AXSelectedTextRange asynchronously, and Chrome can drop a
    // set_selection issued right as the previous keystroke commits. Re-issue up to 3 times
    // (150 ms each) before deciding the selection did not take.
    let mut took = false;
    let mut map_text_mismatch = false;
    let is_chrom_web = target.is_chromium() && target.in_web_content();
    let want_raw = is_chrom_web.then(|| target.mapped_ax_range(start, len));
    for attempt in 0..3 {
        if attempt > 0 {
            let _ = target.set_selection(start, len);
        }
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_millis(30));
            let got_raw = target.raw_selected_range();
            let range_ok = target.selected_range() == Some((start, len))
                || want_raw.is_some_and(|wr| got_raw == Some(wr));
            if range_ok {
                if len > 0 && !expected.contains('\n') {
                    if let Some(sel_txt) = target.selected_text() {
                        if !sel_txt.is_empty() && !same_text(&sel_txt, expected) {
                            map_text_mismatch = true;
                            break;
                        }
                    }
                }
                took = true;
                break;
            }
            if selection_text_confirmed(
                before,
                start,
                len,
                want_raw,
                got_raw,
                expected,
                target.selected_text().as_deref(),
            ) {
                crate::log(&format!(
                    "type_over: confirmed selection by AXSelectedText despite range map drift (asked ({start}, {len}), want_raw={want_raw:?}, got_raw={got_raw:?})"
                ));
                target.clear_chromium_map_cache();
                took = true;
                break;
            }
        }
        if took || map_text_mismatch {
            break;
        }
    }
    // Fallback for Chromium when AXStringForRange diverged from AXValue/AXSelectedText:
    // retry with unmapped `(start, len)` directly and confirm via `AXSelectedText`.
    if !took && is_chrom_web && want_raw != Some((start, len)) {
        target.clear_chromium_map_cache();
        for _attempt in 0..2 {
            if !target.set_raw_selection(start, len) {
                break;
            }
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_millis(30));
                let got_raw = target.raw_selected_range();
                if got_raw == Some((start, len)) {
                    let text_ok = len == 0
                        || expected.contains('\n')
                        || target
                            .selected_text()
                            .as_deref()
                            .is_none_or(|st| st.is_empty() || same_text(st, expected));
                    if text_ok {
                        crate::log(&format!(
                            "type_over: fell back to raw AXSelectedTextRange ({start}, {len})"
                        ));
                        took = true;
                        break;
                    }
                } else if selection_text_confirmed(
                    before,
                    start,
                    len,
                    Some((start, len)),
                    got_raw,
                    expected,
                    target.selected_text().as_deref(),
                ) {
                    crate::log(&format!(
                        "type_over: raw fallback confirmed by AXSelectedText (asked ({start}, {len}), got_raw={got_raw:?})"
                    ));
                    took = true;
                    break;
                }
            }
            if took {
                break;
            }
        }
    }
    if !took {
        crate::log(&format!(
            "type_over: selection did not take (asked ({start}, {len}), got {:?}, raw={:?})",
            target.selected_range(),
            target.raw_selected_range()
        ));
        restore_sel();
        return false;
    }
    if len > 0 && !expected.contains('\n') {
        if let Some(sel_txt) = target.selected_text() {
            if !sel_txt.is_empty() && !same_text(&sel_txt, expected) {
                crate::log(&format!(
                    "type_over: selected text mismatch at ({start}, {len}): expected {expected:?}, got {sel_txt:?}"
                ));
                restore_sel();
                return false;
            }
        }
    }
    // Re-verify the target app is still frontmost right before posting any synthetic keys:
    // another app may have taken focus during the selection-settle wait above.
    if ax::frontmost_app().map(|a| a.0) != Some(target.pid) {
        crate::log("type_over: focus left target app before typing; aborting keystrokes");
        restore_sel();
        return false;
    }
    let post = |units: &[u16], key: u16, flags: CGEventFlags| -> bool {
        if ax::frontmost_app().map(|a| a.0) != Some(target.pid) {
            crate::log("type_over: focus left target app mid-typing; stopping keystrokes");
            return false;
        }
        for down in [true, false] {
            let Some(e) = CGEvent::new_keyboard_event(None, key, down) else { return false };
            CGEvent::set_flags(Some(&e), flags);
            if !units.is_empty() {
                unsafe { CGEvent::keyboard_set_unicode_string(Some(&e), units.len() as _, units.as_ptr()) };
            }
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
        }
        true
    };
    let post_shift_return = || -> bool {
        // NEVER post plain Return/Enter or raw '\n' into any field (in Slack, Teams and other
        // chat apps Return SENDS the message). Always use Shift+Return and explicitly post
        // Shift key-up afterwards so modifiers are never left stuck.
        let ok = post(&[], 36, CGEventFlags::MaskShift);
        if let Some(up) = CGEvent::new_keyboard_event(None, 56, false) {
            CGEvent::set_flags(Some(&up), CGEventFlags(0));
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&up));
        }
        ok
    };
    let total_units: usize = text.encode_utf16().count();
    if total_units == 0 {
        if !post(&[], 51, CGEventFlags(0)) {
            return false;
        }
    } else {
        let segments = split_type_segments(text);
        for (idx, seg) in segments.iter().enumerate() {
            if idx > 0 {
                if !post_shift_return() {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            let seg_units: Vec<u16> = seg.encode_utf16().collect();
            for chunk in seg_units.chunks(16) {
                if !post(chunk, 0, CGEventFlags(0)) {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
    }
    // Keys are delivered after this returns and Chrome updates its AX text later still; the
    // next edit must not start until this one shows, or its keys land in the wrong place.
    let mut restored_nl = false;
    for _ in 0..75 {
        std::thread::sleep(std::time::Duration::from_millis(40));
        let now = target.text().unwrap_or_default();
        if same_text(&now, want) {
            crate::log(&format!("type_over: typed {} units at {start}", total_units));
            std::thread::sleep(std::time::Duration::from_millis(25));
            return true;
        }
        if !restored_nl && ate_newline_after(want, &now, start + total_units) {
            // Quill (Slack) merged the paragraph break after replacing an entire <p> whose
            // final character changed; restore the line break with Shift+Return (never Return).
            restored_nl = true;
            if !post_shift_return() {
                return false;
            }
            crate::log(&format!("type_over: restored merged newline via Shift+Return at {}", start + total_units));
            continue;
        }
        if now != before && local_edit_landed(before, &now, start, len, text) {
            // Editor accepted our typed edit and also applied a local auto-correction elsewhere
            // (e.g. macOS Mail turning "dont" into "don’t" on the same line). Pause briefly for
            // it to settle, then re-verify.
            std::thread::sleep(std::time::Duration::from_millis(120));
            let settled = target.text().unwrap_or_default();
            if same_text(&settled, want) || local_edit_landed(before, &settled, start, len, text) {
                crate::log(&format!(
                    "type_over: typed {} units at {start} (local match; editor also changed nearby text)",
                    total_units
                ));
                return true;
            }
        }
    }
    crate::log("type_over: field did not take the keys within 3 s");
    false
}

/// Apply a batch of edits to a live AX target using `apply_batch`.
pub fn apply_edits_to_target(
    target: &ax::TextTarget,
    original: &str,
    edits: &[Edit],
    scope: Option<(usize, usize)>,
    protected_from: Option<usize>,
) -> BatchOutcome {
    let use_style_run = target.has_web_text_op();
    let use_mail_line_run = target.is_web() && ax::frontmost_app().map(|a| a.0) != Some(target.pid);
    apply_batch(
        original,
        edits,
        scope,
        protected_from,
        || target.text().unwrap_or_default(),
        |i| {
            if use_style_run {
                target.style_run(i)
            } else if use_mail_line_run {
                let f = target.text().unwrap_or_default();
                line_run(&f, i)
            } else {
                None
            }
        },
        |field, pos, len, new_text, sc| apply_edit_at(target, field, pos, pos, len, new_text, sc),
    )
}

/// Expand any multi-paragraph edit into line-scoped hunks so edits never cross `\n` or collapse
/// paragraph breaks (`\n\n`) in rich editors (Slack, Chrome, Mail, Outlook).
pub fn expand_multiline_edits(edits: &[Edit]) -> Vec<Edit> {
    let mut out = Vec::with_capacity(edits.len());
    for edit in edits {
        if edit.expected.contains('\n') && edit.text.contains('\n') {
            for h in fixall::diff(&edit.expected, &edit.text) {
                out.push(Edit {
                    start: edit.start + h.start,
                    expected: h.old,
                    text: h.new,
                });
            }
        } else {
            out.push(edit.clone());
        }
    }
    out
}

fn apply_index(index: isize) {
    let result = with_card(|card| {
        let target = card.target.clone()?;
        let edit = card.edits.borrow().get(index as usize).cloned()?;
        let mode = if card.docked { Mode::Assistant } else { card.mode };
        let scope = card
            .scoped
            .then(|| (card.sel_start, card.sel_start + card.selected.encode_utf16().count()));
        let (res, applied_edits) = if edit.expected.contains('\n') && edit.text.contains('\n') {
            let original = target.text().unwrap_or_default();
            let protected = scope
                .is_none()
                .then(|| crate::mail::protected_from(&original).map(|b| rules::utf16_offset(&original, b)))
                .flatten();
            let edits = expand_multiline_edits(std::slice::from_ref(&edit));
            let outcome = apply_edits_to_target(&target, &original, &edits, scope, protected);
            if outcome.failed.is_empty() {
                (Ok(()), outcome.applied)
            } else {
                (Err(format_failure_message(outcome.total, &outcome.failed)), outcome.applied)
            }
        } else {
            let r = apply_edit_in_scope(&target, &edit, scope);
            let applied = if r.is_ok() { vec![edit.clone()] } else { Vec::new() };
            (r, applied)
        };
        if res.is_ok() && scope.is_none() {
            if let Some((loc, len)) = target.selected_range() {
                if len > 0 {
                    let _ = target.set_selection(loc + len, 0);
                }
            }
        }
        Some((res, mode, applied_edits))
    })
    .flatten();
    match result {
        // In the assistant the next suggestion opens in the accepted one's place.
        Some((Ok(()), Mode::Assistant, applied)) => {
            if !applied.is_empty() {
                record_undo(&applied);
            }
            rerender_assistant_soon()
        }
        Some((Ok(()), _, _)) => {
            with_card(|c| c.close());
        }
        Some((Err(e), _, _)) => {
            with_card(|c| c.show_error(&e));
        }
        None => {}
    }
}

/// Accept every correctness fix in the assistant, re-reading and re-locating each change.
fn accept_all() {
    let Some((target, edits, scope)) = with_card(|c| {
        let raw: Vec<Edit> = c
            .accept_all
            .borrow()
            .iter()
            .filter_map(|&i| c.edits.borrow().get(i).cloned())
            .collect();
        let edits = expand_multiline_edits(&raw);
        let scope = c
            .scoped
            .then(|| (c.sel_start, c.sel_start + c.selected.encode_utf16().count()));
        c.target.clone().map(|t| (t, edits, scope))
    })
    .flatten() else {
        return;
    };
    let original = target.text().unwrap_or_default();
    let protected = (!scope.is_some())
        .then(|| crate::mail::protected_from(&original).map(|b| rules::utf16_offset(&original, b)))
        .flatten();
    let outcome = apply_edits_to_target(&target, &original, &edits, scope, protected);
    crate::log(&format!(
        "accept all: app={} role={} editor={} {} edits, {} made, {} failed",
        target.app_label(),
        target.role,
        target.editor_kind(),
        outcome.total,
        outcome.applied.len(),
        outcome.failed.len()
    ));
    if !outcome.applied.is_empty() {
        record_undo(&outcome.applied);
        // Collapse any selection WebKit's AXTextOperation leaves behind when the user had no
        // selection, so an immediate Fix all operates on the whole text rather than the last fix.
        if scope.is_none() {
            if let Some((loc, len)) = target.selected_range() {
                if len > 0 {
                    let _ = target.set_selection(loc + len, 0);
                }
            }
        }
    }
    if !outcome.failed.is_empty() {
        let msg = format_failure_message(outcome.total, &outcome.failed);
        with_card(|c| c.show_error(&msg));
        return;
    }
    rerender_assistant_soon();
}

/// Hide a suggestion for the rest of the session, as Grammarly's Dismiss does. With `learn`,
/// the word also goes into the macOS user dictionary ("Add to dictionary").
fn dismiss(index: isize, learn: bool) {
    let Some(key) = with_card(|c| c.dismissals.borrow().get(index as usize).cloned()).flatten()
    else {
        return;
    };
    if learn {
        rules::learn_word(&key.0);
    }
    crate::with_state(|s| {
        if learn {
            s.alerts.retain(|a| !(a.covered == key.0 && a.title == "Spelling"));
        }
        s.alerts.retain(|a| !(a.covered == key.0 && a.title == key.1));
        s.ignored.insert(key);
    });
    if let Some(state) = crate::current_state() {
        crate::refresh(&state);
    }
    if with_card(|c| c.mode == Mode::Assistant).unwrap_or(false) {
        open_assistant();
    } else {
        with_card(|c| c.close());
    }
}

fn run_model(action: Action) {
    run_model_with(action, String::new());
}

/// Run an AI tool on the card's text; `extra` is the language for Translate or the writer's
/// instruction for Ask AI.
fn run_model_with(action: Action, extra: String) {
    let Some((text, snapshot, context)) = with_card(|c| {
        let field = c.target.as_ref().and_then(|t| t.text()).unwrap_or_default();
        (c.selected.clone(), field, c.context.clone())
    }) else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    let cfg = settings::load();
    if !cfg.ai_ready() {
        let msg = cfg.not_ready_reason("rewrites and ideas");
        with_card(|c| c.show_error(&msg));
        return;
    }
    with_card(|c| c.busy(true));
    std::thread::spawn(move || {
        let result = llm::run_with(&cfg, action, &text, &context, &extra);
        crate::main_thread(move || {
            // The card may have been closed while the model worked; then drop the result.
            if !with_card(|c| c.is_open()).unwrap_or(false) {
                return;
            }
            match result {
                Ok(outcome) => with_card(|c| c.show_results(outcome, action, snapshot)),
                Err(e) => with_card(|c| c.show_error(&e)),
            };
        });
    });
}

/// The paragraph around a byte range, for the model's context.
fn context_around(field: &str, start: usize, end: usize) -> String {
    let from = field[..start]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or_else(|| floor_char(field, start.saturating_sub(200)));
    let to = field[end..]
        .find('\n')
        .map(|i| end + i)
        .unwrap_or_else(|| floor_char(field, (end + 200).min(field.len())));
    field[from..to.max(from)].to_string()
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Open the card on the suggestion whose underline was clicked.
pub fn open_alert(state: &Rc<RefCell<State>>, index: usize) {
    // With the assistant open, an underline click opens that suggestion in it, as Grammarly's
    // panel does, instead of a second card.
    if with_card(|c| c.is_open && c.docked && c.mode == Mode::Assistant).unwrap_or(false) {
        let loc = state.borrow().alerts.get(index).map(|a| a.location);
        with_card(|c| {
            c.filter = 0;
            c.focus_loc = loc;
        });
        open_assistant();
        return;
    }
    let (known, alert) = {
        let s = state.borrow();
        match (s.target.clone(), s.alerts.get(index).cloned()) {
            (Some(t), Some(a)) => (t, a),
            _ => return,
        }
    };
    // Read the field now instead of trusting the analysed snapshot: the focused field must be
    // the one that was analysed and the suggestion's words must still be at its offset, or the
    // click landed somewhere else and nothing is opened.
    let target = match ax::focused_target() {
        ax::FocusResult::Target(t) if t.same_element(&known) => t,
        _ => return,
    };
    let field = target.text().unwrap_or_default();
    let units: Vec<u16> = field.encode_utf16().collect();
    let end16 = alert.location + alert.length;
    if end16 > units.len()
        || !same_text(&String::from_utf16_lossy(&units[alert.location..end16]), &alert.covered)
    {
        return;
    }
    let start = rules::byte_index(&field, alert.location);
    let end = rules::byte_index(&field, end16);
    // Rewrites from this card work on the sentence around the suggestion.
    let (sentence, sent_at) = sentence_at(&field, start)
        .filter(|(s, at)| *at <= start && at + s.len() >= end)
        .unwrap_or((field[start..end].to_string(), start));
    let sent_start = rules::utf16_offset(&field, sent_at);
    let context = context_around(&field, start, end);
    let s = state.borrow();
    s.card
        .borrow_mut()
        .show_alert(target, alert, sentence, sent_start, context);
}

/// Open the assistant for the focused field (the floating button and Control+G).
pub fn open_current() {
    with_card(|c| {
        c.filter = 0;
        c.undo.borrow_mut().clear();
    });
    open_assistant();
}

fn open_assistant() {
    let Some(state) = crate::current_state() else { return };
    let (target, alerts, field, scope) = {
        let s = state.borrow();
        let Some(t) = s.target.clone() else {
            // Focus left the field for something that is not a text field: keep showing the
            // last field while its text is unchanged.
            if let Some((t, field, alerts)) = s.remembered.clone() {
                let now = t.text();
                if now.as_deref() == Some(field.as_str()) {
                    crate::log(&format!("assistant: no field, showing the last {} field ({} alerts)", t.app_name, alerts.len()));
                    let card = s.card.clone();
                    drop(s);
                    card.borrow_mut().show_assistant(t, field, alerts, None);
                    return;
                }
                crate::log(&format!(
                    "assistant: the last {} field changed ({} bytes, now {:?} bytes)",
                    t.app_name,
                    field.len(),
                    now.map(|n| n.len())
                ));
            }
            crate::log("assistant: no field");
            drop(s);
            // As Grammarly's panel does: open and say it cannot see this app's text.
            with_card(|c| c.show_unavailable());
            return;
        };
        let alerts = crate::in_scope(&s.alerts, s.scope);
        crate::log(&format!("assistant: {} alerts, scope {:?}", alerts.len(), s.scope));
        (t, alerts, s.last_text.clone(), s.scope)
    };
    let s = state.borrow();
    s.card.borrow_mut().show_assistant(target, field, alerts, scope);
}

/// Open the card for the current selection, or the sentence around the caret.
pub fn open(state: &Rc<RefCell<State>>) {
    let target = match ax::focused_target() {
        ax::FocusResult::Target(t) => t,
        _ => {
            crate::log("open: no target");
            return;
        }
    };
    let cfg = settings::load();
    if !cfg.enabled || target.bundle_id.as_deref().is_some_and(|b| crate::is_off_in(b, &cfg)) {
        return;
    }
    let field = target.text().unwrap_or_default();
    let range = target.selected_range().unwrap_or((0, 0));
    crate::log(&format!("open: {} {:?} range={range:?} len={}", target.app_name, target.role, field.len()));
    let sel_byte = rules::byte_index(&field, range.0);
    let sel_end = rules::byte_index(&field, range.0 + range.1);

    let (selection, offset) = if range.1 == 0 || field[sel_byte..sel_end].trim().is_empty() {
        // The sentence at the caret, or the one just before it when the caret is past its end.
        match sentence_at(&field, sel_byte).or_else(|| {
            let before = field[..sel_byte].trim_end().len();
            (before > 0).then(|| sentence_at(&field, before - 1)).flatten()
        }) {
            Some(found) => found,
            None => return,
        }
    } else {
        (field[sel_byte..sel_end].to_string(), sel_byte)
    };
    if selection.trim().is_empty() {
        return;
    }
    let end = offset + selection.len();
    let context = context_around(&field, offset, end);
    let start16 = rules::utf16_offset(&field, offset);

    // The field's own suggestions when they are current; otherwise check the selection now.
    let current = {
        let s = state.borrow();
        (s.analysed_for == field).then(|| s.alerts.clone())
    };
    let alerts = current.unwrap_or_else(|| {
        let cfg = settings::load();
        rules::analyze(&selection)
            .into_iter()
            .filter(|a| match a.category {
                rules::Category::Correctness => cfg.correctness,
                rules::Category::Clarity => cfg.clarity,
                rules::Category::Delivery => cfg.delivery,
                rules::Category::Engagement | rules::Category::Style => cfg.engagement,
            })
            .map(|mut a| {
                a.location += start16;
                a
            })
            .collect()
    });
    let len16 = selection.encode_utf16().count();
    crate::log(&format!("open: {} chars at {start16}, {} alerts", len16, alerts.len()));
    let s = state.borrow();
    s.card
        .borrow_mut()
        .show(target, selection, start16, context, alerts, (start16, len16));
}

/// The sentence around a byte offset, trimmed, with its byte start.
fn sentence_at(text: &str, offset: usize) -> Option<(String, usize)> {
    let offset = floor_char(text, offset.min(text.len()));
    let start = text[..offset]
        .rfind(['.', '!', '?', '\n'])
        .map(|i| i + 1)
        .unwrap_or(0);
    let end = text[offset..]
        .find(['.', '!', '?', '\n'])
        .map(|i| offset + i + 1)
        .unwrap_or(text.len());
    let segment = &text[start..end];
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lead = segment.len() - segment.trim_start().len();
    Some((trimmed.to_string(), start + lead))
}

pub fn open_settings() {
    crate::prefs::show();
}

/// Register the card in the thread-local slot so buttons can reach it.
pub fn install(mtm: MainThreadMarker) -> Rc<RefCell<Card>> {
    let card = Rc::new(RefCell::new(Card::new(mtm)));
    CARD.with(|c| *c.borrow_mut() = Some(card.clone()));
    card
}

/// Run `f` against the open card, if there is one.
pub fn with_open<T>(f: impl FnOnce(&Card) -> T) -> Option<T> {
    CARD.with(|c| {
        let borrowed = c.try_borrow().ok()?;
        let card = borrowed.as_ref()?.try_borrow().ok()?;
        card.is_open.then(|| f(&card))
    })
}

/// Apply the highlighted suggestion (global Return).
pub fn accept_current() {
    // Look the edit up first and apply it after the card is released: applying borrows the
    // card again.
    if let Some(index) = with_card(|c| c.current_edit()).flatten() {
        crate::log("return pressed on an open card");
        apply_index(index);
    }
}

/// The assistant's right-hand rail: suggestions first, then the whole-text actions, as
/// round icon buttons like Grammarly's agent rail.
fn rail_view(mtm: MainThreadMarker, target: &CardTarget, height: f64) -> Retained<NSView> {
    let rail = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(ASSIST_W - RAIL, 0.0), NSSize::new(RAIL, height)),
    );
    rail.setWantsLayer(true);
    if let Some(layer) = rail.layer() {
        let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.965, 0.965, 0.965, 1.0);
        layer.setBackgroundColor(Some(&bg.CGColor()));
    }
    let edge = NSView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, height)));
    edge.setWantsLayer(true);
    if let Some(layer) = edge.layer() {
        let c = NSColor::colorWithSRGBRed_green_blue_alpha(0.902, 0.902, 0.902, 1.0);
        layer.setBackgroundColor(Some(&c.CGColor()));
    }
    rail.addSubview(&edge);
    let tint = NSColor::colorWithSRGBRed_green_blue_alpha(ACCENT.0, ACCENT.1, ACCENT.2, 1.0);
    for (i, (symbol, tip, tag)) in RAIL_ITEMS.iter().enumerate() {
        let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            Some(&NSString::from_str(tip)),
        ) else {
            continue;
        };
        let b = unsafe {
            NSButton::buttonWithImage_target_action(&image, Some(target as &AnyObject), Some(sel!(act:)), mtm)
        };
        b.setBordered(false);
        b.setContentTintColor(Some(&tint));
        b.setTag(*tag);
        crate::hovertip::attach(&b, tip);
        let y = height - 20.0 - 38.0 * (i as f64 + 1.0) - if i > 0 { 10.0 } else { 0.0 };
        b.setFrame(NSRect::new(NSPoint::new(12.0, y), NSSize::new(32.0, 32.0)));
        rail.addSubview(&b);
    }
    rail
}

/// What the assistant shows, to redraw it only when that changes.
fn assistant_key(field: &str, alerts: &[rules::Alert], range: (usize, usize)) -> String {
    let mut key = format!("{}:{}:{range:?}", field.len(), field.chars().take(64).collect::<String>());
    for a in alerts {
        key.push_str(&format!("|{}:{}:{}", a.location, a.length, a.title));
    }
    key
}

/// Attributes for marked text: struck grey for words that go, bold for words that come.
fn piece(text: &str, kind: u8) -> Retained<NSAttributedString> {
    match kind {
        1 => astr(text, 14.0, false, GREY, true),
        2 => astr(text, 14.0, true, INK, false),
        _ => astr(text, 14.0, false, INK, false),
    }
}

/// The sentence around a suggestion with the change marked in it, like Grammarly's card:
/// "~~Their~~ **They're** going ...".
fn marked_sentence(field: &str, alert: &rules::Alert) -> Retained<NSAttributedString> {
    if alert.covered.contains('\n') {
        if let Some(fix) = alert.replacements.first().filter(|_| fixall::fixable(alert)) {
            return marked_hunks(&alert.covered, &fixall::diff(&alert.covered, fix), 2000);
        }
    }
    let out = NSMutableAttributedString::new();
    let start = rules::byte_index(field, alert.location);
    let end = rules::byte_index(field, alert.location + alert.length);
    if end > field.len() || start > end {
        return piece(&alert.covered, 0);
    }
    let (sent, at) = sentence_at(field, start).unwrap_or((field[start..end].to_string(), start));
    let (from, to) = if at <= start && at + sent.len() >= end { (at, at + sent.len()) } else { (start, end) };
    // Keep it to a readable window around the words.
    let from = floor_char(field, from.max(start.saturating_sub(160)));
    let to = floor_char(field, to.min(end + 160));
    out.appendAttributedString(&piece(&field[from..start], 0));
    let fix = alert.replacements.first().filter(|_| fixall::fixable(alert));
    match fix {
        Some(fix) => {
            if !alert.covered.trim().is_empty() {
                out.appendAttributedString(&piece(&field[start..end], 1));
            }
            if !fix.is_empty() {
                if !alert.covered.trim().is_empty() {
                    out.appendAttributedString(&piece(" ", 0));
                }
                out.appendAttributedString(&piece(fix, 2));
            }
        }
        None => out.appendAttributedString(&piece(&field[start..end], 2)),
    }
    out.appendAttributedString(&piece(&field[end..to.max(end)], 0));
    Retained::into_super(out)
}

/// The Fix all preview: the fixed range of the original with every change marked. A long
/// text shows only the paragraphs that change, with "…" between them.
fn marked_text(original: &str, plan: &fixall::Plan, budget: usize) -> Retained<NSAttributedString> {
    marked_hunks(original, &plan.hunks, budget)
}

fn marked_hunks(original: &str, hunks: &[fixall::Hunk], budget: usize) -> Retained<NSAttributedString> {
    let plan = fixall::Plan { text: String::new(), hunks: hunks.to_vec(), remaining: Vec::new(), range: (0, 0) };
    let out = NSMutableAttributedString::new();
    let units: Vec<u16> = original.encode_utf16().collect();
    let lo = plan.hunks.first().map(|h| h.start).unwrap_or(0);
    let last = plan.hunks.last().map(|h| h.start + h.old.encode_utf16().count()).unwrap_or(0);
    let text16 = |a: usize, b: usize| String::from_utf16_lossy(&units[a.min(units.len())..b.min(units.len())]);
    // Paragraph bounds around a UTF-16 offset.
    let para_start = |i: usize| units[..i.min(units.len())].iter().rposition(|&u| u == 10).map(|p| p + 1).unwrap_or(0);
    let para_end = |i: usize| units[i.min(units.len())..].iter().position(|&u| u == 10).map(|p| i + p).unwrap_or(units.len());
    let whole = last - lo < budget;
    let mut cursor = if whole { para_start(lo) } else { usize::MAX };
    let mut shown = 0usize;
    for h in &plan.hunks {
        let h_end = h.start + h.old.encode_utf16().count();
        if cursor == usize::MAX || (!whole && para_start(h.start) > cursor) {
            if cursor != usize::MAX {
                out.appendAttributedString(&piece(&text16(cursor, para_end(cursor)), 0));
                out.appendAttributedString(&astr("\n…\n", 14.0, false, GREY, false));
            }
            cursor = para_start(h.start);
        }
        if shown > budget * 2 {
            out.appendAttributedString(&astr("\n…", 14.0, false, GREY, false));
            return Retained::into_super(out);
        }
        out.appendAttributedString(&piece(&text16(cursor, h.start), 0));
        let struck = !h.old.trim().is_empty() || h.new.trim().is_empty();
        if struck {
            out.appendAttributedString(&piece(&h.old, 1));
        }
        if !h.new.is_empty() {
            // A space between the struck words and the new ones, as Grammarly's card shows.
            if struck && !h.old.trim().is_empty() && !h.new.trim().is_empty() {
                out.appendAttributedString(&piece(" ", 0));
            }
            out.appendAttributedString(&piece(&h.new, 2));
        }
        shown += h_end.saturating_sub(cursor);
        cursor = h_end;
    }
    out.appendAttributedString(&piece(&text16(cursor, para_end(cursor.min(units.len()))), 0));
    Retained::into_super(out)
}

/// Fix all: from the assistant it covers the whole field; from a selection card, the
/// selection. The plan runs off the main thread (the model may be asked), then the preview
/// shows every change; nothing is edited until Apply.
pub fn start_fix_all() {
    let Some(state) = crate::current_state() else { return };
    // The card's range: the selection, or in the assistant the text above any signature.
    let Some((target, range, whole)) = with_card(|c| {
        let target = c.target.clone()?;
        let range = (c.sel_start, c.sel_start + c.selected.encode_utf16().count());
        Some((target, range, c.docked && !c.scoped))
    })
    .flatten() else {
        return;
    };
    let field = target.text().unwrap_or_default();
    if field.trim().is_empty() {
        return;
    }
    let ignored = state.borrow().ignored.clone();
    let seq = with_card(|c| {
        c.plan_seq.set(c.plan_seq.get() + 1);
        c.show_preparing(if whole { "the whole text" } else { "the selection" });
        c.plan_seq.get()
    })
    .unwrap_or(0);
    let app_label = target.app_label();
    let role_label = target.role.clone();
    let editor_kind = target.editor_kind();
    let orig_len16 = field.encode_utf16().count();
    crate::log(&format!(
        "fix all: app={app_label} role={role_label} editor={editor_kind} range {range:?} of {} bytes ({orig_len16} utf16)",
        field.len()
    ));
    std::thread::spawn(move || {
        // Always run full_alerts_in_range (hits REVIEWS cache when already analysed, and
        // ensures the LLM proofreader runs even if Fix all was clicked before the background
        // analysis finished).
        let alerts = crate::full_alerts_in_range(&field, range, &ignored);
        let plan = fixall::plan(&field, range, alerts, 4, &mut |t| {
            let delta = t.encode_utf16().count() as i64 - orig_len16 as i64;
            let cur_hi = ((range.1 as i64 + delta).max(range.0 as i64) as usize).min(t.encode_utf16().count());
            crate::full_alerts_in_range(t, (range.0, cur_hi), &ignored)
        });
        crate::log(&format!(
            "fix all: app={app_label} editor={editor_kind} {} changes, {} left",
            plan.hunks.len(),
            plan.remaining.len()
        ));
        crate::main_thread(move || {
            with_card(|c| {
                if c.is_open && c.mode == Mode::Preview && c.plan_seq.get() == seq {
                    c.show_preview(plan, field);
                }
            });
        });
    });
}

/// Apply the previewed plan: re-read the live field and re-locate each remaining change after
/// every edit, coalescing edits within a uniform WebKit style run when unscoped so formatting
/// stays intact and no stray NBSPs or double spaces are introduced.
fn apply_plan() {
    let Some((target, plan, original, docked, scope)) = with_card(|c| {
        let (plan, original) = c.plan.borrow_mut().take()?;
        let scope = c
            .scoped
            .then(|| (c.sel_start, c.sel_start + c.selected.encode_utf16().count()));
        Some((c.target.clone()?, plan, original, c.docked, scope))
    })
    .flatten() else {
        return;
    };
    let live = target.text().unwrap_or_default();
    if !same_text(&live, &original) {
        crate::log(&format!(
            "fix all aborted: app={} editor={} field changed since preview: {:?}",
            target.app_label(),
            target.editor_kind(),
            first_difference(&live, &original)
        ));
        with_card(|c| c.show_error("The text changed since the preview. Run Fix all again."));
        return;
    }
    let edits: Vec<Edit> = plan
        .hunks
        .iter()
        .map(|h| Edit { start: h.start, expected: h.old.clone(), text: h.new.clone() })
        .collect();
    let protected = scope
        .is_none()
        .then(|| crate::mail::protected_from(&original).map(|b| rules::utf16_offset(&original, b)))
        .flatten();
    let outcome = apply_edits_to_target(&target, &original, &edits, scope, protected);
    crate::log(&format!(
        "fix all applied: app={} role={} editor={} {} changes, {} made, {} failed",
        target.app_label(),
        target.role,
        target.editor_kind(),
        outcome.total,
        outcome.applied.len(),
        outcome.failed.len()
    ));
    if !outcome.failed.is_empty() {
        if !outcome.applied.is_empty() {
            record_undo(&outcome.applied);
        }
        let msg = format_failure_message(outcome.total, &outcome.failed);
        crate::log(&format!("fix all failed details: {msg}"));
        with_card(|c| c.show_error(&msg));
        return;
    }
    if docked {
        record_undo(&outcome.applied);
        rerender_assistant_soon();
    } else {
        with_card(|c| c.close());
        crate::tick_now();
    }
}

/// Cancel on the preview: back to the assistant, or close the card.
fn leave_preview() {
    let docked = with_card(|c| {
        c.plan.borrow_mut().take();
        c.plan_seq.set(c.plan_seq.get() + 1);
        c.docked
    })
    .unwrap_or(false);
    if docked {
        open_assistant();
    } else {
        with_card(|c| c.close());
    }
}

/// After each analysis: redraw the open assistant when its suggestions changed.
pub fn assistant_sync(field: &str, alerts: &[rules::Alert], scope: Option<(usize, usize)>) {
    let stale = CARD.with(|c| {
        let b = c.try_borrow().ok()?;
        let card = b.as_ref()?.try_borrow().ok()?;
        (card.is_open && card.docked && card.mode == Mode::Assistant && !card.busy)
            .then(|| {
                let key = if field.is_empty() {
                    "unavailable".to_string()
                } else {
                    assistant_key(field, alerts, crate::work_range(field, scope))
                };
                card.shown_key != key
            })
    });
    if stale == Some(true) {
        open_assistant();
    }
}

/// Accept a bundle: every change in the sentence, re-reading and re-locating each change.
fn accept_bundle(id: isize) {
    let Some((target, edits, scope)) = with_card(|c| {
        let edits = c.bundles.borrow().get(id as usize).map(|b| b.0.clone())?;
        let scope = c
            .scoped
            .then(|| (c.sel_start, c.sel_start + c.selected.encode_utf16().count()));
        Some((c.target.clone()?, edits, scope))
    })
    .flatten() else {
        return;
    };
    let original = target.text().unwrap_or_default();
    let protected = scope
        .is_none()
        .then(|| crate::mail::protected_from(&original).map(|b| rules::utf16_offset(&original, b)))
        .flatten();
    let outcome = apply_edits_to_target(&target, &original, &edits, scope, protected);
    crate::log(&format!(
        "bundle: app={} role={} editor={} {} edits, {} made, {} failed",
        target.app_label(),
        target.role,
        target.editor_kind(),
        outcome.total,
        outcome.applied.len(),
        outcome.failed.len()
    ));
    if !outcome.applied.is_empty() {
        record_undo(&outcome.applied);
        // Collapse any selection WebKit's AXTextOperation leaves behind when the user had no
        // selection, so an immediate Fix all operates on the whole text rather than the last fix.
        if scope.is_none() {
            if let Some((loc, len)) = target.selected_range() {
                if len > 0 {
                    let _ = target.set_selection(loc + len, 0);
                }
            }
        }
    }
    if !outcome.failed.is_empty() {
        let msg = format_failure_message(outcome.total, &outcome.failed);
        with_card(|c| c.show_error(&msg));
        return;
    }
    rerender_assistant_soon();
}

/// Dismiss every suggestion in a bundle.
fn dismiss_bundle(id: isize) {
    let Some(keys) = with_card(|c| c.bundles.borrow().get(id as usize).map(|b| b.1.clone())).flatten() else {
        return;
    };
    crate::with_state(|s| {
        for key in keys {
            s.alerts.retain(|a| !(a.covered == key.0 && a.title == key.1));
            s.ignored.insert(key);
        }
    });
    if let Some(state) = crate::current_state() {
        crate::refresh(&state);
    }
    open_assistant();
}


/// Invisible formatting or inline-object placeholder characters (Gmail/Outlook inline images,
/// BOM) that should be trimmed from paragraph edges and never sent to Humanizer as a paragraph.
fn is_ignorable_para_edge(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}' | '\u{fffc}')
}

/// Split `text` (starting at UTF-16 offset `base_utf16`) into rewriteable paragraphs for
/// Humanizer, skipping empty/invisible-only lines (e.g. `\u{200b}` around inline images) and
/// non-editable list markers (Slack's PUA bullet `\u{e506}` or CSS `1.` attached to text).
pub fn split_voice_paragraphs(text: &str, base_utf16: usize) -> Vec<(usize, String)> {
    let mut paras: Vec<(usize, String)> = Vec::new();
    let mut at = 0usize;
    for line in text.split('\n') {
        let mut lead = line.len() - line.trim_start_matches(is_ignorable_para_edge).len();
        let rest = &line[lead..];
        if let Some(c) = rest.chars().next() {
            if ('\u{e000}'..='\u{f8ff}').contains(&c) {
                lead += c.len_utf8();
            } else if c.is_ascii_digit() {
                let d_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                if rest.as_bytes().get(d_end) == Some(&b'.')
                    && rest.as_bytes().get(d_end + 1).is_some_and(|b| !b.is_ascii_whitespace() && !b.is_ascii_digit())
                {
                    lead += d_end + 1;
                }
            }
        }
        let after_lead = &line[lead..];
        let trimmed_start = after_lead.trim_start_matches(is_ignorable_para_edge);
        let extra = after_lead.len() - trimmed_start.len();
        let trimmed = trimmed_start.trim_end_matches(is_ignorable_para_edge);
        if !trimmed.is_empty() {
            paras.push((base_utf16 + rules::utf16_offset(text, at + lead + extra), trimmed.to_string()));
        }
        at += line.len() + 1;
    }
    paras
}

/// Rewrite the assistant's text in voice `tag` (an index into `llm::VOICES`, or
/// TAG_VOICE_DESCRIBED for the voice typed in "Describe a voice"), a paragraph at a time.
fn run_voice(tag: isize) {
    let Some((text, start, name, style)) = with_card(|c| {
        let (name, style) = if tag == TAG_VOICE_DESCRIBED {
            let typed = c.voice_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
            if typed.trim().is_empty() {
                return None;
            }
            ("Your voice".to_string(), format!("Write in this voice: {}", typed.trim()))
        } else {
            let (n, _, p) = llm::VOICES.get(tag as usize)?;
            (n.to_string(), p.to_string())
        };
        c.voice_name = name.clone();
        Some((c.selected.clone(), c.sel_start, name, style))
    })
    .flatten() else {
        return;
    };
    let cfg = settings::load();
    if !cfg.ai_ready() {
        let msg = cfg.not_ready_reason("the Humanizer");
        with_card(|c| c.show_voice_results(Some(Err(msg))));
        return;
    }
    let paras = split_voice_paragraphs(&text, start);
    if paras.is_empty() {
        return;
    }
    with_card(|c| {
        c.begin(None, Mode::Results, "write — Humanizer");
        let mtm = MainThreadMarker::new().unwrap();
        let y = c.text(mtm, &name, 16.0, true, INK, 16.0);
        let y = c.text(mtm, &format!("{name} is rewriting your text…"), 12.5, false, GREY, y + 4.0);
        c.place_and_show(y + 16.0);
    });
    crate::log(&format!("humanizer: {name}, {} paragraphs", paras.len()));
    std::thread::spawn(move || {
        let texts: Vec<String> = paras.iter().map(|(_, p)| p.clone()).collect();
        let result = llm::voice_rewrite(&cfg, &style, &texts).map(|edits| {
            edits
                .into_iter()
                .map(|e| {
                    let (start, original) = paras[e.index].clone();
                    let mut label = if e.label.trim().is_empty() { "Rewrite in this voice".to_string() } else { e.label.trim().to_string() };
                    // What only the author can settle goes under the label (router task 429).
                    if !e.note.trim().is_empty() {
                        label = format!("{label}\n{}", e.note.trim());
                    }
                    (label, Edit { start, expected: original, text: e.rewrite })
                })
                .collect::<Vec<_>>()
        });
        crate::main_thread(move || {
            if let Ok(items) = &result {
                crate::log(&format!("humanizer: {} suggestions", items.len()));
            }
            with_card(|c| {
                if c.is_open && c.voice_name == name {
                    c.show_voice_results(Some(result));
                }
            });
        });
    });
}

/// Accept one voice suggestion (or all of them, from the last paragraph up so earlier
/// offsets hold) and show what is left.
fn accept_voice(which: Option<usize>) {
    let Some((target, items)) = with_card(|c| Some((c.target.clone()?, c.voice_items.borrow().clone()))).flatten() else {
        return;
    };
    let mut chosen: Vec<usize> = match which {
        Some(i) if i < items.len() => vec![i],
        Some(_) => return,
        None => (0..items.len()).collect(),
    };
    chosen.sort_by_key(|&i| std::cmp::Reverse(items[i].1.start));
    let mut made = Vec::new();
    let mut error = None;
    for i in chosen {
        // A paragraph with only a note (nothing to rewrite) is acknowledged, not written.
        if same_text(&items[i].1.text, &items[i].1.expected) {
            made.push(i);
            continue;
        }
        match apply_edit(&target, &items[i].1) {
            Ok(()) => made.push(i),
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    crate::log(&format!("humanizer: accepted {} of {}", made.len(), items.len()));
    let applied: Vec<Edit> = made
        .iter()
        .map(|&i| items[i].1.clone())
        .filter(|e| !same_text(&e.text, &e.expected))
        .collect();
    if !applied.is_empty() {
        record_undo(&applied);
        let scoped = with_card(|c| c.scoped).unwrap_or(false);
        if !scoped {
            if let Some((loc, len)) = target.selected_range() {
                if len > 0 {
                    let _ = target.set_selection(loc + len, 0);
                }
            }
        }
    }
    with_card(|c| {
        let mut left = c.voice_items.borrow().clone();
        made.sort_unstable_by(|a, b| b.cmp(a));
        for i in made {
            left.remove(i);
        }
        *c.voice_items.borrow_mut() = left;
        match error {
            Some(e) => c.show_error(&e),
            None if c.voice_items.borrow().is_empty() => {
                c.voice_items.borrow_mut().clear();
                c.show_voice_results(None);
            }
            None => c.show_voice_results(None),
        }
    });
}

/// Detect the tone of the assistant's text (the whole field) and show it.
fn start_tone() {
    let text = with_card(|c| {
        c.show_tone(None);
        c.selected.clone()
    })
    .unwrap_or_default();
    let cfg = settings::load();
    if !cfg.ai_ready() {
        let msg = cfg.not_ready_reason("tone detection");
        with_card(|c| c.show_tone(Some(Err(msg))));
        return;
    }
    std::thread::spawn(move || {
        let result = llm::detect_tone(&cfg, &text);
        crate::main_thread(move || {
            with_card(|c| {
                if c.is_open && c.docked {
                    c.show_tone(Some(result));
                }
            });
        });
    });
}

/// Remember how to undo edits just applied (each given at its offset before any of them).
/// Edits were applied from the end, so an edit's new text now starts where it started plus
/// the length changes of the edits before it.
fn record_undo(applied: &[Edit]) {
    let inverse = inverse_edits(applied);
    with_card(|c| *c.undo.borrow_mut() = inverse);
}

fn inverse_edits(applied: &[Edit]) -> Vec<Edit> {
    let mut sorted: Vec<&Edit> = applied.iter().collect();
    sorted.sort_by_key(|e| e.start);
    let mut shift: i64 = 0;
    let mut inverse = Vec::new();
    for e in sorted {
        let now = (e.start as i64 + shift).max(0) as usize;
        inverse.push(Edit { start: now, expected: e.text.clone(), text: e.expected.clone() });
        shift += e.text.encode_utf16().count() as i64 - e.expected.encode_utf16().count() as i64;
    }
    inverse
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, edits: &[Edit]) -> String {
        let mut sorted: Vec<&Edit> = edits.iter().collect();
        sorted.sort_by_key(|e| std::cmp::Reverse(e.start));
        let mut units: Vec<u16> = text.encode_utf16().collect();
        for e in sorted {
            let n = e.expected.encode_utf16().count();
            assert_eq!(String::from_utf16_lossy(&units[e.start..e.start + n]), e.expected);
            units.splice(e.start..e.start + n, e.text.encode_utf16());
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn undo_restores_the_text() {
        let text = "Their going too the store becuase it were late.";
        let edits = vec![
            Edit { start: 0, expected: "Their".into(), text: "They're".into() },
            Edit { start: 12, expected: "too".into(), text: "to".into() },
            Edit { start: 26, expected: "becuase".into(), text: "because".into() },
            Edit { start: 37, expected: "were".into(), text: "was".into() },
        ];
        let fixed = apply(text, &edits);
        assert_eq!(fixed, "They're going to the store because it was late.");
        assert_eq!(apply(&fixed, &inverse_edits(&edits)), text);
    }
}

/// Undo the last accepted change, from the end backwards.
fn undo_last() {
    let Some((target, mut edits)) = with_card(|c| {
        let edits = std::mem::take(&mut *c.undo.borrow_mut());
        c.target.clone().map(|t| (t, edits))
    })
    .flatten() else {
        return;
    };
    edits.sort_by_key(|e| std::cmp::Reverse(e.start));
    let failed = edits.iter().filter(|e| apply_edit(&target, e).is_err()).count();
    crate::log(&format!("undo: {} edits, {failed} failed", edits.len()));
    rerender_assistant_soon();
}

#[cfg(test)]
mod word_tests {
    use super::word_aligned;

    fn aligned(field: &str, old: &str, new: &str) -> (String, String) {
        let at = field.find(old).unwrap();
        let units: Vec<u16> = field.encode_utf16().collect();
        let start = field[..at].encode_utf16().count();
        let (lo, len, text) = word_aligned(&units, start, old.encode_utf16().count(), new);
        (String::from_utf16_lossy(&units[lo..lo + len]), text)
    }

    #[test]
    fn split_type_segments_never_emits_newlines_and_preserves_blank_lines() {
        use super::split_type_segments;
        assert_eq!(split_type_segments("hello world"), vec!["hello world"]);
        assert_eq!(split_type_segments("line1\nline2"), vec!["line1", "line2"]);
        assert_eq!(split_type_segments("line1\n\nline2"), vec!["line1", "", "line2"]);
        assert_eq!(split_type_segments("a\r\nb\rc\n"), vec!["a", "b", "c", ""]);
        for seg in split_type_segments("a\r\nb\n\nc\rd") {
            assert!(!seg.contains('\n') && !seg.contains('\r'));
        }
    }

    #[test]
    fn type_span_trims_shared_suffix_before_newline_to_keep_quill_paragraph_break() {
        use super::{ate_newline_after, type_span};
        let s = "First paragraph.\nIn order to be ready right now.\nThird paragraph.";
        let u: Vec<u16> = s.encode_utf16().collect();
        let start = s.find("In order").unwrap();
        let old = "In order to be ready right now.";
        let new = "To be ready now.";
        let (ts, tl, tt) = type_span(&u, start, old.len(), new, false);
        // Must leave shared suffix " now." untouched so Quill does not empty the <p>.
        assert_eq!(ts, start);
        assert_eq!(tl, old.len() - " now.".len());
        assert_eq!(tt, "To be ready");

        let want = "First paragraph.\nTo be ready now!\nThird paragraph.";
        let merged = "First paragraph.\nTo be ready now!Third paragraph.";
        assert!(ate_newline_after(want, merged, start + "To be ready now!".len()));
        assert!(!ate_newline_after(want, want, start + "To be ready now!".len()));

        // When final character changes (suf == 0) right before '\n', type_span trims shared
        // leading prefix so Quill/Chrome still keeps the `<p>` non-empty and never collapses `<p><br></p>`.
        let s2 = "First paragraph\n\nSecond paragraph.";
        let u2: Vec<u16> = s2.encode_utf16().collect();
        let (ts2, tl2, tt2) = type_span(&u2, 0, "First paragraph".len(), "First paragraph.", false);
        assert!(ts2 > 0, "must leave shared leading prefix untouched inside <p>, got ts2={ts2}");
        assert_eq!(ts2 + tl2, "First paragraph".len());
        let mut rebuilt = u2.clone();
        rebuilt.splice(ts2..ts2 + tl2, tt2.encode_utf16());
        assert_eq!(String::from_utf16_lossy(&rebuilt), "First paragraph.\n\nSecond paragraph.");
    }

    #[test]
    fn word_aligned_does_not_cross_slack_list_markers() {
        assert_eq!(aligned("1.Their going fast.", "Their", "They're"), ("Their".into(), "They're".into()));
        assert_eq!(aligned("\u{e506}Their going fast.", "Their", "They're"), ("Their".into(), "They're".into()));
    }

    #[test]
    fn edits_grow_to_whole_words() {
        let f = "This Is A Test of it.\nNext line";
        assert_eq!(aligned(f, "Is", "is"), ("Is".into(), "is".into()));
        assert_eq!(aligned(f, "T", "t"), ("This".into(), "this".into()));
        assert_eq!(aligned("A Test.", "Test", "test"), ("Test.".into(), "test.".into()));
        assert_eq!(aligned("the the budget", " the", ""), ("the the".into(), "the".into()));
        assert_eq!(aligned("is very good", "very ", ""), ("very good".into(), "good".into()));
        assert_eq!(aligned("Device.It Would", ".", ". "), ("Device.It".into(), "Device. It".into()));
        // Never across a line break.
        assert_eq!(aligned(f, "it.", "this."), ("it.".into(), "this.".into()));
        assert_eq!(aligned(f, "\nNext", " Next"), ("it.\nNext".into(), "it. Next".into()));
    }

    #[test]
    fn insertion_takes_the_word_before() {
        let f = "apples and pears";
        let units: Vec<u16> = f.encode_utf16().collect();
        let (lo, len, text) = word_aligned(&units, 6, 0, ",");
        assert_eq!((lo, len, text.as_str()), (0, 6, "apples,"));
    }

    #[test]
    fn double_space_with_nbsp_grows_to_surrounding_words() {
        let f = "Everyone need to submit there reports before the \u{a0}deadline on Friday.";
        assert_eq!(
            aligned(f, " \u{a0}", " "),
            ("the \u{a0}deadline".into(), "the deadline".into())
        );
    }

    #[test]
    fn same_text_and_first_difference_treat_nbsp_as_space() {
        use super::{first_difference, same_text};
        assert!(same_text(
            "submit there\u{a0}reports before the deadline",
            "submit there reports before the\u{a0}deadline"
        ));
        assert!(!same_text(
            "submit there\u{a0}reports before the \u{a0}deadline",
            "submit there reports before the\u{a0}deadline"
        ));
        // first_difference must skip the NBSP difference at "there\u{a0}reports" and point to
        // the real extra space before "deadline".
        let (at, got, want) = first_difference(
            "submit there\u{a0}reports before the \u{a0}deadline",
            "submit there reports before the\u{a0}deadline",
        );
        assert!(at > 25, "expected diff near 'deadline', got at={at} got={got:?} want={want:?}");
    }

    #[test]
    fn to_run_bounds_trims_trailing_nbsp_and_respects_scope() {
        use super::to_run_bounds;
        // Exact task 419 scenario: style run ends right after "the\u{a0}" before "deadline".
        let f = "Line one.\nEveryone need to submit there\u{a0}report's before the\u{a0}deadline on Friday.";
        let units: Vec<u16> = f.encode_utf16().collect();
        let line_start = f.find("Everyone").unwrap();
        let start = f.find("report's").unwrap();
        let dead = f.find("deadline").unwrap();
        // Run spans "Everyone ... before the\u{a0}" (ending right before "deadline").
        let run = Some((
            f[..line_start].encode_utf16().count(),
            f[line_start..dead].encode_utf16().count(),
        ));
        let start16 = f[..start].encode_utf16().count();
        let (lo, len, text) = to_run_bounds(&units, run, start16, 8, "reports".into(), None);
        // Must trim trailing NBSP so replacement ends at "the", NOT "the\u{a0}" right before "deadline",
        // and must clean isolated NBSP between "there" and "reports" back to normal space.
        assert_eq!(text, "Everyone need to submit there reports before the");
        assert_eq!(String::from_utf16_lossy(&units[lo..lo + len]), "Everyone need to submit there\u{a0}report's before the");

        // When scoped to a selection starting at a word boundary, to_run_bounds clamps its
        // left bound to `scope.0` so WebKit cannot rewrite an existing NBSP before the selection.
        let (slo, slen, stext) = to_run_bounds(&units, run, start16, 8, "reports".into(), Some((start16, start16 + 15)));
        assert_eq!(stext, "reports before the");
        assert_eq!(String::from_utf16_lossy(&units[slo..slo + slen]), "report's before the");
    }

    #[test]
    fn mail_line_span_keeps_final_char_and_preserves_outside_scope() {
        use super::mail_line_span;
        let line = "\n1. Their going to the store tomorow.";
        let units: Vec<u16> = line.encode_utf16().collect();
        let start = line.find("Their").unwrap();
        let end = line.rfind('.').unwrap();
        let (lo, len, text) = mail_line_span(
            &units,
            start,
            end - start,
            "They're going to the store tomorrow".into(),
            None,
        );
        // Starts at line start ('1'), leaves trailing '.' untouched so WebKit1 never splits the div.
        assert_eq!(lo, 1);
        assert_eq!(lo + len, end);
        assert_eq!(text, "1. They're going to the store tomorrow");

        // When edit includes the shared trailing '.', mail_line_span still leaves '.' untouched.
        let (lo2, len2, text2) = mail_line_span(
            &units,
            start,
            line.len() - start,
            "They're going to the store tomorrow.".into(),
            None,
        );
        assert_eq!(lo2, 1);
        assert_eq!(lo2 + len2, end);
        assert_eq!(text2, "1. They're going to the store tomorrow");
    }

    #[test]
    fn locate_edit_survives_nbsp_moves_and_offset_shifts() {
        use super::{locate_edit, plan_edits, Edit};
        let orig = "1. Their going.\n2. Submit there reports before the \u{a0}deadline.\n3. Submit there reports later.";
        let edits = vec![
            Edit {
                start: orig[..orig.find("there reports before").unwrap()].encode_utf16().count(),
                expected: "there".into(),
                text: "their".into(),
            },
            Edit {
                start: orig[..orig.find(" \u{a0}").unwrap()].encode_utf16().count(),
                expected: " \u{a0}".into(),
                text: " ".into(),
            },
            Edit {
                start: orig[..orig.find("there reports later").unwrap()].encode_utf16().count(),
                expected: "there".into(),
                text: "their".into(),
            },
        ];
        let planned = plan_edits(orig, &edits);

        // Simulate Outlook moving NBSPs AND shifting text earlier by +4 characters.
        let live = "1. They're going.\n2. Submit there\u{a0}reports before the\u{a0} deadline.\n3. Submit there\u{a0}reports later.";
        let units: Vec<u16> = live.encode_utf16().collect();
        let p0 = locate_edit(&units, &planned[0], planned[0].start, (0, units.len())).unwrap();
        let p1 = locate_edit(&units, &planned[1], planned[1].start, (0, units.len())).unwrap();
        let p2 = locate_edit(&units, &planned[2], planned[2].start, (0, units.len())).unwrap();
        assert_eq!(p0, live[..live.find("there\u{a0}reports before").unwrap()].encode_utf16().count());
        assert_eq!(p1, live[..live.find("\u{a0} ").unwrap()].encode_utf16().count());
        assert_eq!(p2, live[..live.find("there\u{a0}reports later").unwrap()].encode_utf16().count());

        // Zero-length insertion (comma) after offset shift.
        let ins_orig = "She dont like apples and he has two cats.";
        let ins_at = ins_orig.find(" and").unwrap();
        let ins_plan = plan_edits(
            ins_orig,
            &[Edit { start: ins_at, expected: "".into(), text: ",".into() }],
        );
        let ins_live = "She doesn't like apples and he has two cats.";
        let ins_units: Vec<u16> = ins_live.encode_utf16().collect();
        let got = locate_edit(&ins_units, &ins_plan[0], ins_at, (0, ins_units.len())).unwrap();
        assert_eq!(got, ins_live.find(" and").unwrap());
    }

    #[test]
    fn apply_batch_handles_operator_list_with_editor_nbsp_moves() {
        use super::{apply_batch, same_text, Edit};
        let orig = concat!(
            "Their going to the store tomorow to by some grocerys.\n",
            "Me and him has been working on this project since three week.\n",
            "The dog wagged it's tail when it seen the mailman aproaching.\n",
            "Everyone need to submit there report's before the \u{a0}dead line on Friday.\n",
            "\n",
            "v/r\n",
            "Alex Morgan\n",
            "alex.morgan@example.com"
        );
        let target_body = concat!(
            "They're going to the store tomorrow to buy some groceries.\n",
            "He and I have been working on this project for three weeks.\n",
            "The dog wagged its tail when it saw the mail carrier approaching.\n",
            "Everyone needs to submit their reports before the deadline on Friday.\n",
            "\n",
            "v/r\n",
            "Alex Morgan\n",
            "alex.morgan@example.com"
        );
        let hunks = crate::fixall::diff(orig, target_body);
        let edits: Vec<Edit> = hunks
            .iter()
            .map(|h| Edit { start: h.start, expected: h.old.clone(), text: h.new.clone() })
            .collect();
        let prot = crate::mail::protected_from(orig).map(|b| crate::rules::utf16_offset(orig, b));

        // Test 1: Individual edits (no style_run coalescing) with an editor that flips the space
        // right before EVERY edit into an NBSP (\u{a0}), replicating Outlook's NBSP movement.
        let field = std::cell::RefCell::new(orig.to_string());
        let outcome = apply_batch(
            orig,
            &edits,
            None,
            prot,
            || field.borrow().clone(),
            |_| None,
            |_f, pos, len, new_text, _sc| {
                let mut units: Vec<u16> = field.borrow().encode_utf16().collect();
                units.splice(pos..pos + len, new_text.encode_utf16());
                if pos > 0 && units[pos - 1] == 0x0020 {
                    units[pos - 1] = 0x00a0; // editor moves NBSP before replacement!
                }
                *field.borrow_mut() = String::from_utf16_lossy(&units);
                Ok(())
            },
        );
        assert_eq!(outcome.failed.len(), 0, "failed: {:?}", outcome.failed);
        assert_eq!(outcome.applied.len(), edits.len());
        assert!(same_text(&field.borrow(), target_body));
        assert!(!field.borrow().contains("  ") && !field.borrow().contains(" \u{a0}") && !field.borrow().contains("\u{a0} "));

        // Test 2: With style_run coalescing (each line is one uniform run, like Outlook's <li>).
        let field2 = std::cell::RefCell::new(orig.to_string());
        let outcome2 = apply_batch(
            orig,
            &edits,
            None,
            prot,
            || field2.borrow().clone(),
            |idx| {
                let units: Vec<u16> = field2.borrow().encode_utf16().collect();
                let s = units[..idx.min(units.len())].iter().rposition(|&u| u == 0x0a).map(|p| p + 1).unwrap_or(0);
                let e = units[idx.min(units.len())..].iter().position(|&u| u == 0x0a).map(|p| idx + p).unwrap_or(units.len());
                Some((s, e.saturating_sub(s)))
            },
            |_f, pos, len, new_text, sc| {
                let units: Vec<u16> = field2.borrow().encode_utf16().collect();
                let run = {
                    let s = units[..pos].iter().rposition(|&u| u == 0x0a).map(|p| p + 1).unwrap_or(0);
                    let e = units[pos..].iter().position(|&u| u == 0x0a).map(|p| pos + p).unwrap_or(units.len());
                    Some((s, e.saturating_sub(s)))
                };
                let (lo, l, t) = super::to_run_bounds(&units, run, pos, len, new_text.into(), sc);
                let mut next = units;
                next.splice(lo..lo + l, t.encode_utf16());
                *field2.borrow_mut() = String::from_utf16_lossy(&next);
                Ok(())
            },
        );
        assert_eq!(outcome2.failed.len(), 0);
        assert_eq!(field2.borrow().as_str(), target_body);
        assert!(!field2.borrow().contains('\u{a0}'));
    }

    #[test]
    fn apply_batch_continues_after_failure_and_reports_true_count() {
        use super::{apply_batch, format_failure_message, Edit};
        let orig = "One eror two eror three eror four eror five eror.";
        let edits: Vec<Edit> = orig
            .match_indices("eror")
            .map(|(i, _)| Edit { start: i, expected: "eror".into(), text: "error".into() })
            .collect();
        let field = std::cell::RefCell::new(orig.to_string());
        // Fail ONLY the 3rd occurrence (index ~24); the other 4 MUST still be made.
        let outcome = apply_batch(
            orig,
            &edits,
            None,
            None,
            || field.borrow().clone(),
            |_| None,
            |_f, pos, len, new_text, _sc| {
                if pos == edits[2].start {
                    return Err("simulated failure".into());
                }
                let mut units: Vec<u16> = field.borrow().encode_utf16().collect();
                units.splice(pos..pos + len, new_text.encode_utf16());
                *field.borrow_mut() = String::from_utf16_lossy(&units);
                Ok(())
            },
        );
        assert_eq!(outcome.total, 5);
        assert_eq!(outcome.applied.len(), 4);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(field.borrow().as_str(), "One error two error three eror four error five error.");
        let msg = format_failure_message(outcome.total, &outcome.failed);
        assert!(msg.starts_with("1 of 5 changes could not be made:"), "{msg}");
        assert!(msg.contains("\"eror\" → \"error\""), "{msg}");
    }

    #[test]
    fn apply_batch_selection_leaves_outside_byte_for_byte_identical() {
        use super::{apply_batch, Edit};
        let orig = "Everyone need to submit there\u{a0}reports before the \u{a0}deadline on Friday.\n\nv/r\nAlex Morgan";
        let sel_str = "before the \u{a0}deadline";
        let sel_byte = orig.find(sel_str).unwrap();
        let sel_lo = orig[..sel_byte].encode_utf16().count();
        let sel_hi = sel_lo + sel_str.encode_utf16().count();
        let prefix_before = orig[..sel_byte].to_string();
        let suffix_after = orig[sel_byte + sel_str.len()..].to_string();

        let ds_byte = orig.find(" \u{a0}").unwrap();
        let edits = vec![Edit {
            start: orig[..ds_byte].encode_utf16().count(),
            expected: " \u{a0}".into(),
            text: " ".into(),
        }];
        let field = std::cell::RefCell::new(orig.to_string());
        let line_len = orig.find('\n').unwrap();
        let outcome = apply_batch(
            orig,
            &edits,
            Some((sel_lo, sel_hi)),
            None,
            || field.borrow().clone(),
            |_| Some((0, line_len)),
            |_f, pos, len, new_text, sc| {
                let units: Vec<u16> = field.borrow().encode_utf16().collect();
                let (lo, l, t) = super::to_run_bounds(&units, Some((0, line_len)), pos, len, new_text.into(), sc);
                let mut next = units;
                next.splice(lo..lo + l, t.encode_utf16());
                *field.borrow_mut() = String::from_utf16_lossy(&next);
                Ok(())
            },
        );
        assert_eq!(outcome.failed.len(), 0);
        let now = field.borrow().clone();
        assert!(now.starts_with(&prefix_before), "prefix changed: {now:?}");
        assert!(now.ends_with(&suffix_after), "suffix changed: {now:?}");
        assert_eq!(now, format!("{prefix_before}before the deadline{suffix_after}"));
    }

    #[test]
    fn apply_batch_long_text_50_lines_all_changes_located_and_applied() {
        use super::{apply_batch, same_text, Edit};
        let mut orig_lines = Vec::new();
        let mut want_lines = Vec::new();
        for i in 1..=50 {
            orig_lines.push(format!(
                "Paragraph {i}: Their going to review the \u{a0}report tomorow becuase it's data has a eror in section {i}."
            ));
            want_lines.push(format!(
                "Paragraph {i}: They're going to review the report tomorrow because its data has an error in section {i}."
            ));
        }
        let orig = orig_lines.join("\n");
        let want = want_lines.join("\n");
        assert!(orig.len() > 4500);
        let hunks = crate::fixall::diff(&orig, &want);
        assert!(hunks.len() >= 250, "expected >=250 hunks across 50 lines, got {}", hunks.len());
        assert!(hunks.iter().all(|h| !h.old.contains('\n') && !h.new.contains('\n')));
        let edits: Vec<Edit> = hunks
            .iter()
            .map(|h| Edit { start: h.start, expected: h.old.clone(), text: h.new.clone() })
            .collect();

        let field = std::cell::RefCell::new(orig.clone());
        let outcome = apply_batch(
            &orig,
            &edits,
            None,
            None,
            || field.borrow().clone(),
            |_| None,
            |_f, pos, len, new_text, _sc| {
                let mut units: Vec<u16> = field.borrow().encode_utf16().collect();
                units.splice(pos..pos + len, new_text.encode_utf16());
                if pos > 0 && units[pos - 1] == 0x0020 {
                    units[pos - 1] = 0x00a0;
                }
                *field.borrow_mut() = String::from_utf16_lossy(&units);
                Ok(())
            },
        );
        assert_eq!(outcome.failed.len(), 0, "failed: {:?}", outcome.failed);
        assert_eq!(outcome.applied.len(), edits.len());
        assert!(same_text(&field.borrow(), &want));
    }

    #[test]
    fn ate_space_before_detects_webkit1_eaten_space() {
        use super::ate_space_before;
        let before = "We was hoping to finish.";
        let units: Vec<u16> = before.encode_utf16().collect();
        let want = "We were hoping to finish.";
        let eaten = "Wewere\u{a0}hoping to finish.";
        assert!(ate_space_before(&units, 3, want, eaten));
        assert!(!ate_space_before(&units, 3, want, want));
        assert!(!ate_space_before(&units, 0, want, eaten));
    }

    #[test]
    fn type_span_deletes_only_redundant_space_without_touching_line_end() {
        use super::type_span;
        // Chromium (replace_all_ws=false): delete ONLY the \u{a0}, never touching "meeting."
        let s1 = "went before the \u{a0}meeting.\n2. Next";
        let u1: Vec<u16> = s1.encode_utf16().collect();
        let at1 = s1.find(" \u{a0}").unwrap();
        assert_eq!(type_span(&u1, at1, 2, " ", false), (at1 + 1, 1, String::new()));

        // Chromium "\u{a0} " (NBSP first, plain space second): delete ONLY the leading \u{a0}
        let s2 = "before the\u{a0} schedule tomorrow";
        let u2: Vec<u16> = s2.encode_utf16().collect();
        let at2 = s2.find("\u{a0} ").unwrap();
        assert_eq!(type_span(&u2, at2, 2, " ", false), (at2, 1, String::new()));

        // Apple Mail WebKit1 (replace_all_ws=true): select both units and type one plain space
        // so WebKit1's DeleteSelectionCommand cannot convert the surviving space into \u{a0}
        // (both for 2-unit -> " " and for 1-unit deletion of \u{a0} adjacent to ' ').
        assert_eq!(type_span(&u2, at2, 2, " ", true), (at2, 2, " ".to_string()));
        assert_eq!(type_span(&u1, at1, 2, " ", true), (at1, 2, " ".to_string()));
        assert_eq!(type_span(&u2, at2, 1, "", true), (at2, 2, " ".to_string()));
        assert_eq!(type_span(&u1, at1 + 1, 1, "", true), (at1, 2, " ".to_string()));

        // "\u{a0}\u{a0}" (two NBSPs): replace both in place with a plain space
        let s3 = "before the\u{a0}\u{a0}deadline.";
        let u3: Vec<u16> = s3.encode_utf16().collect();
        let at3 = s3.find("\u{a0}\u{a0}").unwrap();
        assert_eq!(type_span(&u3, at3, 2, " ", false), (at3, 2, " ".to_string()));
    }

    #[test]
    fn to_run_bounds_clamps_left_to_selection_start_preserving_prefix_nbsp() {
        use super::to_run_bounds;
        let line = "Everyone need to submit there\u{a0}reports before the \u{a0}deadline on Friday.";
        let units: Vec<u16> = line.encode_utf16().collect();
        let sel_lo = crate::rules::utf16_offset(line, line.find("before").unwrap());
        let sel_hi = sel_lo + "before the \u{a0}deadline".encode_utf16().count();
        let the_pos = crate::rules::utf16_offset(line, line.find("the \u{a0}deadline").unwrap());
        let the_len = "the \u{a0}deadline".encode_utf16().count();
        let (rs, rl, text) = to_run_bounds(
            &units,
            Some((0, units.len())),
            the_pos,
            the_len,
            "the deadline".to_string(),
            Some((sel_lo, sel_hi)),
        );
        assert_eq!(rs, the_pos, "must not expand left to selection boundary where WebKit flips outside space to NBSP");
        assert!(text.starts_with("the deadline"));
        assert!(rs + rl <= units.len());
    }

    #[test]
    fn local_edit_landed_accepts_edit_when_macos_autocorrect_tweaks_earlier_word() {
        use super::local_edit_landed;
        let before = "1. The team dont know if it's report are ready before the\u{a0} meeting.\n2. Next";
        let after = "1. The team don\u{2019}t know if it's report are ready before the meeting.\n2. Next";
        let start = crate::rules::utf16_offset(before, before.find("\u{a0} ").unwrap());
        assert!(local_edit_landed(before, after, start, 2, " "));
        // Unchanged text must not match.
        assert!(!local_edit_landed(before, before, start, 2, " "));
        // Wrong edit at the target site must not match.
        let wrong = "1. The team don\u{2019}t know if it's report are ready before the\u{a0} meeting.\n2. Next";
        assert!(!local_edit_landed(before, wrong, start, 2, " "));
    }

    #[test]
    fn locate_edit_span_handles_macos_autocorrect_apostrophe() {
        use super::{locate_edit_span, plan_edits, Edit};
        let orig = "1. The team dont know if its report is ready before the meeting.";
        let at = crate::rules::utf16_offset(orig, orig.find("dont").unwrap());
        let planned = plan_edits(
            orig,
            &[Edit { start: at, expected: "dont".into(), text: "doesn't".into() }],
        );
        let live = "1. The team don\u{2019}t know if its report is ready before the meeting.";
        let units: Vec<u16> = live.encode_utf16().collect();
        let found = locate_edit_span(&units, &planned[0], planned[0].start, (0, units.len()));
        assert_eq!(found, Some((at, 5)));
    }

    #[test]
    fn apply_batch_individual_err_counts_applied_when_field_mutated_with_neighbor_autocorrect() {
        use super::{apply_batch, Edit};
        let orig = "The team dont  know the plan.";
        let edits = vec![
            Edit { start: 9, expected: "dont".into(), text: "doesn't".into() },
            Edit { start: 13, expected: "  ".into(), text: " ".into() },
        ];
        let live = std::cell::RefCell::new(orig.to_string());
        let outcome = apply_batch(
            orig,
            &edits,
            None,
            None,
            || live.borrow().clone(),
            |_| None,
            |_f, pos, len, text, _| {
                if text == " " {
                    // Simulate Mail typing " " over "  " while simultaneously auto-correcting
                    // the adjacent "dont" into "don’t" and returning Err from type_over.
                    *live.borrow_mut() = "The team don\u{2019}t know the plan.".to_string();
                    Err("field did not match want".into())
                } else {
                    let mut u: Vec<u16> = live.borrow().encode_utf16().collect();
                    let mut next = u[..pos].to_vec();
                    next.extend(text.encode_utf16());
                    next.extend_from_slice(&u[pos + len..]);
                    *live.borrow_mut() = String::from_utf16_lossy(&next);
                    Ok(())
                }
            },
        );
        assert_eq!(outcome.total, 2);
        assert_eq!(outcome.applied.len(), 2);
        assert!(outcome.failed.is_empty(), "failed={:?}", outcome.failed);
        assert_eq!(live.borrow().as_str(), "The team doesn't know the plan.");
    }

    #[test]
    fn apply_batch_individual_err_counts_failed_when_field_unchanged() {
        use super::{apply_batch, Edit};
        let orig = "The team dont  know the plan.";
        let edits = vec![Edit { start: 13, expected: "  ".into(), text: " ".into() }];
        let live = std::cell::RefCell::new(orig.to_string());
        let outcome = apply_batch(
            orig,
            &edits,
            None,
            None,
            || live.borrow().clone(),
            |_| None,
            |_f, _pos, _len, _text, _| Err("could not edit".into()),
        );
        assert_eq!(outcome.total, 1);
        assert!(outcome.applied.is_empty());
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(live.borrow().as_str(), orig);
    }

    #[test]
    fn selection_text_confirmed_handles_chromium_map_drift() {
        use super::selection_text_confirmed;
        let body = "Every thirty to 60 days Youtube will want you to connect to my home network so i want to try having you connect to my home network via VPN once per month.\u{a0} Download the 'Wiredguard'app from the app store, open it and click create from QR code and scan this qr code.\n\u{200b}\n\n\u{200b}";
        let expected = &body[..crate::rules::byte_index(body, 259)];
        let too_long = &body[..crate::rules::byte_index(body, 260)];
        // Exact production bug: ChromiumOffsetMap asked (0, 260), Chrome selected (0, 259),
        // AXSelectedText matched `expected` verbatim.
        assert!(selection_text_confirmed(
            body,
            0,
            259,
            Some((0, 260)),
            Some((0, 259)),
            expected,
            Some(expected),
        ));
        // Wrong text selected must be rejected even if range is close.
        assert!(!selection_text_confirmed(
            body,
            0,
            259,
            Some((0, 260)),
            Some((0, 260)),
            expected,
            Some(too_long),
        ));
        // Selection far away must be rejected.
        assert!(!selection_text_confirmed(
            body,
            0,
            259,
            Some((0, 260)),
            Some((20, 259)),
            expected,
            Some(expected),
        ));
        // Ambiguous short word nearby rejects shifted offset, accepts exact offset.
        let dup = "the the dog";
        assert!(!selection_text_confirmed(
            dup,
            0,
            3,
            Some((0, 3)),
            Some((4, 3)),
            "the",
            Some("the"),
        ));
        assert!(selection_text_confirmed(
            dup,
            0,
            3,
            Some((0, 3)),
            Some((0, 3)),
            "the",
            Some("the"),
        ));
    }

    #[test]
    fn split_voice_paragraphs_skips_zwsp_and_inline_image_lines() {
        use super::split_voice_paragraphs;
        let gmail = "First paragraph here.\n\u{200b}\n\n\u{200b}\n\u{fffc}\n\u{200b}Second paragraph.\u{200b}";
        let paras = split_voice_paragraphs(gmail, 0);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0], (0, "First paragraph here.".to_string()));
        let second_start = crate::rules::utf16_offset(gmail, gmail.find("Second").unwrap());
        assert_eq!(paras[1], (second_start, "Second paragraph.".to_string()));

        // Slack list markers still skipped cleanly.
        let slack = "\u{e506}Bullet item.\n1.Numbered item.\n\u{200b}";
        let sp = split_voice_paragraphs(slack, 10);
        assert_eq!(sp.len(), 2);
        assert_eq!(sp[0], (11, "Bullet item.".to_string()));
        assert_eq!(sp[1], (10 + crate::rules::utf16_offset(slack, slack.find("Numbered").unwrap()), "Numbered item.".to_string()));
    }

    #[test]
    fn expand_multiline_edits_and_apply_batch_preserve_delimiters_and_undo() {
        use super::{apply_batch, expand_multiline_edits, inverse_edits, split_voice_paragraphs, Edit};
        let p1_old = "Starting a backyard vegetable garden begin with choosing a sunny spot. Untreated tap water contain chlorine.";
        let p2_old = "Setting up a freshwater aquarium require patience. Mixing organic compost into the soil help roots.";
        let p1_new = "Starting a backyard vegetable garden begins with choosing a sunny spot. Mixing organic compost into the soil helps roots.";
        let p2_new = "Setting up a freshwater aquarium requires patience. Untreated tap water contains chlorine.";

        for sep in ["\n", "\n\n", "\n \n", "\n\u{a0}\n", "\n\u{200b}\n"] {
            let orig = format!("{p1_old}{sep}{p2_old}");
            let want = format!("{p1_new}{sep}{p2_new}");

            // GUI Accept / Fix all path: multiline edit expanded to line-scoped hunks.
            let expanded = expand_multiline_edits(&[Edit {
                start: 0,
                expected: orig.clone(),
                text: want.clone(),
            }]);
            assert!(expanded.iter().all(|e| !e.expected.contains('\n') && !e.text.contains('\n')));
            let field = std::cell::RefCell::new(orig.clone());
            let outcome = apply_batch(
                &orig,
                &expanded,
                None,
                None,
                || field.borrow().clone(),
                |_| None,
                |_f, pos, len, new_text, _sc| {
                    let mut u: Vec<u16> = field.borrow().encode_utf16().collect();
                    u.splice(pos..pos + len, new_text.encode_utf16());
                    *field.borrow_mut() = String::from_utf16_lossy(&u);
                    Ok(())
                },
            );
            assert!(outcome.failed.is_empty());
            assert_eq!(field.borrow().as_str(), want);

            // Undo of line-scoped hunks restores original byte-for-byte including delimiter.
            let inv = inverse_edits(&outcome.applied);
            assert!(inv.iter().all(|e| !e.expected.contains('\n') && !e.text.contains('\n')));
            let undo_out = apply_batch(
                &want,
                &inv,
                None,
                None,
                || field.borrow().clone(),
                |_| None,
                |_f, pos, len, new_text, _sc| {
                    let mut u: Vec<u16> = field.borrow().encode_utf16().collect();
                    u.splice(pos..pos + len, new_text.encode_utf16());
                    *field.borrow_mut() = String::from_utf16_lossy(&u);
                    Ok(())
                },
            );
            assert!(undo_out.failed.is_empty());
            assert_eq!(field.borrow().as_str(), orig);

            // Humanizer voice path: split_voice_paragraphs replaces each paragraph while keeping sep intact.
            let paras = split_voice_paragraphs(&orig, 0);
            assert_eq!(paras.len(), 2);
            let voice_edits = vec![
                Edit { start: paras[0].0, expected: paras[0].1.clone(), text: p1_new.into() },
                Edit { start: paras[1].0, expected: paras[1].1.clone(), text: p2_new.into() },
            ];
            let vfield = std::cell::RefCell::new(orig.clone());
            let vout = apply_batch(
                &orig,
                &voice_edits,
                None,
                None,
                || vfield.borrow().clone(),
                |_| None,
                |_f, pos, len, new_text, _sc| {
                    let mut u: Vec<u16> = vfield.borrow().encode_utf16().collect();
                    u.splice(pos..pos + len, new_text.encode_utf16());
                    *vfield.borrow_mut() = String::from_utf16_lossy(&u);
                    Ok(())
                },
            );
            assert!(vout.failed.is_empty());
            assert_eq!(vfield.borrow().as_str(), want);
        }
    }
}
