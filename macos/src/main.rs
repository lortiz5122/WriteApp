//! writ — a system-wide writing assistant for macOS.
//!
//! Reads the focused text field through the Accessibility API, analyses it for spelling,
//! grammar, clarity, delivery and engagement, underlines the problems in an overlay, and
//! offers one-click fixes, tone rewrites and writing ideas.

mod ax;
mod axweb;
mod card;
mod drag;
mod fixall;
mod hovertip;
mod llm;
mod mail;
mod overlay;
mod pill;
mod prefs;
mod rules;
mod ruleset;
mod selbtn;
mod settings;
mod statusbar;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{ClassType, define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSEvent, NSEventMask,
    NSEventModifierFlags,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSString, NSTimer};

use crate::card::Card;
use crate::overlay::{Mark, Overlay};
use crate::statusbar::StatusBar;

/// Wait this long after the last keystroke before analysing.
const SETTLE: Duration = Duration::from_millis(500);
const POLL: f64 = 0.3;
const HOTKEY: u16 = 47; // period
const ESCAPE: u16 = 53;
const OPEN_KEY: u16 = 5; // G

/// Apps that are not writing surfaces: their text areas are program output, not prose.
pub const SKIP_APPS: [&str; 2] = ["com.apple.Terminal", "com.googlecode.iterm2"];

/// Is write off in this app: a terminal, or turned off from the menu or Settings?
pub fn is_off_in(bundle: &str, cfg: &settings::Settings) -> bool {
    SKIP_APPS.contains(&bundle) || cfg.is_blocked(bundle)
}

/// One analysis result: the text it is for, its alerts, and whether the model pass is in.
type Work = (String, Vec<rules::Alert>);

pub struct State {
    pub enabled: bool,
    pub target: Option<ax::TextTarget>,
    pub last_text: String,
    last_change: Instant,
    pub alerts: Vec<rules::Alert>,
    pub analysed_for: String,
    pending_for: String,
    pub overlay: Overlay,
    pub card: Rc<RefCell<Card>>,
    pub pill: Option<Rc<pill::Pill>>,
    pub status: StatusBar,
    pub marks: Vec<Mark>,
    pub last_bundle: Option<String>,
    pub last_app_name: String,
    /// Suggestions dismissed in this session, keyed by (covered text, title).
    pub ignored: HashSet<(String, String)>,
    /// The text the writer has selected in the field (UTF-16 start, length). While there is
    /// one, the underlines, the count, the assistant and Fix all keep to it.
    pub scope: Option<(usize, usize)>,
    /// The last field write checked, its text and its suggestions, kept when the focus moves
    /// to something that is not a text field (another app such as a screenshot tool, or a
    /// button in the same app). The docked assistant keeps showing them while that field's
    /// text is unchanged, instead of saying it cannot see the text (router task 428).
    pub remembered: Option<(ax::TextTarget, String, Vec<rules::Alert>)>,
    work_tx: Sender<Work>,
    work_rx: Receiver<Work>,
}

impl State {
    /// Drop the current suggestions and check the field again on the next tick, after a
    /// setting changed.
    pub fn invalidate(&mut self) {
        self.alerts.clear();
        self.analysed_for.clear();
        self.pending_for.clear();
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WriteDelegate"]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish(&self, _n: &NSNotification) {
            start(MainThreadMarker::new().unwrap());
        }
    }

    impl Delegate {
        #[unsafe(method(tick:))]
        fn tick(&self, _t: &NSTimer) {
            guarded_tick();
        }

        #[unsafe(method(systemEvent:))]
        fn system_event(&self, n: &NSNotification) {
            on_system_event(&n.name().to_string());
        }
    }
);

thread_local! {
    static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    /// Set by a wake or unlock: the next tick logs what it found, as proof checking resumed.
    static REPORT_NEXT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// End of the last tick, in ms since the epoch (0 before the first one). The watchdog reads it.
static LAST_TICK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static REARM_QUEUED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Local wall-clock time for the log lines about timers, sleep and wake.
fn stamp() -> String {
    let f = objc2_foundation::NSDateFormatter::new();
    f.setDateFormat(Some(&NSString::from_str("yyyy-MM-dd HH:mm:ss zzz")));
    f.stringFromDate(&objc2_foundation::NSDate::now()).to_string()
}

/// (Re)start the repeating poll timer, replacing any earlier one.
fn arm_timer() {
    DELEGATE.with(|d| {
        let Some(delegate) = d.borrow().clone() else { return };
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                POLL,
                &delegate,
                sel!(tick:),
                None,
                true,
            )
        };
        if let Some(old) = TIMER.with(|t| t.borrow_mut().replace(timer)) {
            old.invalidate();
        }
    });
}

/// One tick that cannot stop the timer. An Objective-C exception that unwinds out of a timer
/// callback leaves CFRunLoop's repeating timer un-rescheduled, so write never checked again
/// until it was relaunched (task 435: NSInvalidArgumentException from a non-string AXValue,
/// 2026-11-30 14:38 and 17:57). Exceptions and panics are caught here and logged instead.
fn guarded_tick() {
    let start = now_ms();
    let before = LAST_TICK_MS.load(std::sync::atomic::Ordering::Relaxed);
    if before != 0 && start.saturating_sub(before) >= 5000 {
        log(&format!("{} tick gap {:.1}s", stamp(), (start - before) as f64 / 1000.0));
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        objc2::exception::catch(std::panic::AssertUnwindSafe(tick))
    }));
    match outcome {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log(&format!(
            "{} tick: Objective-C exception caught, checking continues: {}",
            stamp(),
            e.map(|e| format!("{e:?}")).unwrap_or_else(|| "nil".into())
        )),
        Err(_) => log(&format!("{} tick: panic caught, checking continues", stamp())),
    }
    LAST_TICK_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
}

/// Re-arms the poll timer if ticks stop for any other reason. Runs off the main thread; the
/// re-arm itself is done on the main thread, and never while a menu is being tracked.
fn watchdog() {
    use std::sync::atomic::Ordering::Relaxed;
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(5));
        let last = LAST_TICK_MS.load(Relaxed);
        if last == 0 || now_ms().saturating_sub(last) < 10_000 || REARM_QUEUED.swap(true, Relaxed) {
            continue;
        }
        main_thread(|| {
            REARM_QUEUED.store(false, Relaxed);
            let idle = now_ms().saturating_sub(LAST_TICK_MS.load(Relaxed));
            let mode = objc2_foundation::NSRunLoop::currentRunLoop().currentMode();
            let default_mode = mode.is_none_or(|m| m.to_string() == "kCFRunLoopDefaultMode");
            if idle < 10_000 || !default_mode {
                return;
            }
            log(&format!("{} watchdog: no check for {}s, poll timer re-armed", stamp(), idle / 1000));
            arm_timer();
        });
    });
}

/// Sleep, wake, display sleep, screen lock and unlock, fast user switching.
fn observe_system_events() {
    DELEGATE.with(|d| {
        let Some(delegate) = d.borrow().clone() else { return };
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace().notificationCenter();
        unsafe {
            for name in [
                objc2_app_kit::NSWorkspaceWillSleepNotification,
                objc2_app_kit::NSWorkspaceDidWakeNotification,
                objc2_app_kit::NSWorkspaceScreensDidSleepNotification,
                objc2_app_kit::NSWorkspaceScreensDidWakeNotification,
                objc2_app_kit::NSWorkspaceSessionDidResignActiveNotification,
                objc2_app_kit::NSWorkspaceSessionDidBecomeActiveNotification,
            ] {
                ws.addObserver_selector_name_object(&delegate, sel!(systemEvent:), Some(name), None);
            }
            let dist = objc2_foundation::NSDistributedNotificationCenter::defaultCenter();
            for name in ["com.apple.screenIsLocked", "com.apple.screenIsUnlocked"] {
                dist.addObserver_selector_name_object(
                    &delegate,
                    sel!(systemEvent:),
                    Some(&NSString::from_str(name)),
                    None,
                );
            }
        }
    });
}

/// After a wake or an unlock, start a fresh poll timer and log what the next tick finds.
fn on_system_event(name: &str) {
    log(&format!("{} system: {name}", stamp()));
    let resumes = name.contains("DidWake") || name.contains("Unlocked") || name.contains("DidBecomeActive");
    if resumes {
        REPORT_NEXT.with(|r| *r.borrow_mut() = Some(name.to_string()));
        arm_timer();
    }
}

fn report_after_event(found: &str) {
    if let Some(event) = REPORT_NEXT.with(|r| r.borrow_mut().take()) {
        log(&format!("{} checking after {event}: {found}", stamp()));
    }
}

thread_local! {
    static STATE: RefCell<Option<Rc<RefCell<State>>>> = const { RefCell::new(None) };
}

pub fn with_state(f: impl FnOnce(&mut State)) {
    STATE.with(|s| {
        if let Some(rc) = s.borrow().as_ref() {
            f(&mut rc.borrow_mut());
        }
    });
}

pub fn current_state() -> Option<Rc<RefCell<State>>> {
    STATE.with(|s| s.borrow().clone())
}

/// launchd starts the app with a bare environment, so the API settings Claude Code uses are
/// copied into the preferences file once, when it does not exist yet.
fn provision_settings() {
    if settings::file_path().exists() {
        return;
    }
    settings::save(&settings::load());
}

fn start(mtm: MainThreadMarker) {
    provision_settings();
    let (work_tx, work_rx) = channel();
    let state = Rc::new(RefCell::new(State {
        enabled: settings::load().enabled,
        target: None,
        last_text: String::new(),
        last_change: Instant::now(),
        alerts: Vec::new(),
        analysed_for: String::new(),
        pending_for: String::new(),
        overlay: Overlay::new(mtm),
        card: card::install(mtm),
        pill: pill::Pill::new(mtm),
        status: StatusBar::new(mtm),
        marks: Vec::new(),
        last_bundle: None,
        last_app_name: String::new(),
        ignored: HashSet::new(),
        scope: None,
        remembered: None,
        work_tx,
        work_rx,
    }));
    STATE.with(|s| *s.borrow_mut() = Some(state.clone()));

    log(&format!("start trusted={}", ax::trusted()));
    if !ax::trusted() {
        ax::request_trust();
    }

    statusbar::wire(state.clone());
    key_monitor();
    click_monitor();

    let delegate: Retained<Delegate> =
        unsafe { msg_send![Delegate::class(), new] };
    DELEGATE.with(|d| *d.borrow_mut() = Some(delegate));
    arm_timer();
    observe_system_events();
    watchdog();
}

/// Ctrl+Shift+. opens the card for the current selection; Escape closes an open card.
fn key_monitor() {
    let handler = block2::RcBlock::new(|event: std::ptr::NonNull<NSEvent>| {
        let event = unsafe { event.as_ref() };
        let flags = event
            .modifierFlags()
            .intersection(NSEventModifierFlags::DeviceIndependentFlagsMask);
        let code = event.keyCode();
        if code == HOTKEY && flags == NSEventModifierFlags::Control | NSEventModifierFlags::Shift {
            log("hotkey");
            if let Some(state) = current_state() {
                card::open(&state);
            }
        } else if code == OPEN_KEY && flags == NSEventModifierFlags::Control {
            // Control+G opens the assistant, as in Grammarly.
            card::open_current();
        } else if code == ESCAPE {
            card::close_if_open();
        }
    });
    unsafe {
        let monitor =
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown,
                &handler,
            );
        std::mem::forget(monitor);
        std::mem::forget(handler);
    }
}

/// While /tmp/writ-snap exists, save a PNG of one of write's views to /tmp/writ-<name>.png so
/// a test can look at the rendered UI without screen-recording rights.
pub fn snapshot(view: &objc2_app_kit::NSView, name: &str) {
    if !std::path::Path::new("/tmp/writ-snap").exists() {
        return;
    }
    let bounds = view.bounds();
    let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else { return };
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let props = objc2_foundation::NSDictionary::new();
    if let Some(data) = unsafe { rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &props) } {
        data.writeToFile_atomically(&objc2_foundation::NSString::from_str(&format!("/tmp/writ-{name}.png")), true);
    }
}

pub fn log(line: &str) {
    if std::env::var("WRIT_LOG").is_err() {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/writ.log")
    {
        let _ = writeln!(f, "{line}");
    }
}

/// A click on an underline opens the card at that suggestion, the way Grammarly behaves; a
/// click anywhere else closes an open card. Clicks on write's own windows are local events
/// and never reach this monitor.
fn click_monitor() {
    let handler = block2::RcBlock::new(|event: std::ptr::NonNull<NSEvent>| {
        let event = unsafe { event.as_ref() };
        let point = event.locationInWindow();
        let primary = overlay::primary_height();
        let x = point.x;
        let y = primary - point.y;
        let Some(state) = current_state() else { return };
        let hit = state.borrow().marks.iter().find_map(|m| {
            (x >= m.x - 2.0 && x <= m.x + m.w + 2.0 && y >= m.y - 1.0 && y <= m.y + m.h + 4.0)
                .then_some(m.alert_index)
        });
        match hit {
            Some(index) if event.clickCount() == 1 => {
                log(&format!("click on underline {index}"));
                card::open_alert(&state, index);
            }
            _ => card::close_if_open(),
        }
    });
    unsafe {
        let monitor =
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &handler);
        std::mem::forget(monitor);
        std::mem::forget(handler);
    }
    card_key_monitor();
}

/// Escape closes the card and Return accepts its suggestion. The card never becomes key, so
/// these are global, exactly as Grammarly's panel works.
fn card_key_monitor() {
    let handler = block2::RcBlock::new(|event: std::ptr::NonNull<NSEvent>| {
        if card::with_open(|_| ()).is_none() {
            return;
        }
        match unsafe { event.as_ref() }.keyCode() {
            53 => card::close_if_open(),
            36 | 76 => card::accept_current(),
            _ => {}
        }
    });
    unsafe {
        let monitor =
            NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler);
        std::mem::forget(monitor);
        std::mem::forget(handler);
    }
}

/// Run one tick now, outside the timer (after the card edits the field).
pub fn tick_now() {
    guarded_tick();
}

thread_local! {
    static SETTINGS_SEEN: std::cell::Cell<Option<std::time::SystemTime>> = const { std::cell::Cell::new(None) };
}

fn tick() {
    hovertip::check();
    let Some(state) = current_state() else {
        return;
    };
    drain_results(&state);
    // Test hook: /tmp/writ-raise-once makes this tick format a CFNumber as a CFString, the
    // same mistake that raised NSInvalidArgumentException in task 435.
    // Test hook: /tmp/writ-stop-timer stops the poll timer, as a long idle or a dead timer
    // would; the watchdog must start it again.
    if std::fs::remove_file("/tmp/writ-stop-timer").is_ok() {
        log(&format!("{} test: poll timer stopped", stamp()));
        if let Some(t) = TIMER.with(|t| t.borrow_mut().take()) {
            t.invalidate();
        }
        return;
    }
    if std::fs::remove_file("/tmp/writ-raise-once").is_ok() {
        log(&format!("{} test: raising the task 435 exception in this tick", stamp()));
        let n = objc2_core_foundation::CFNumber::new_i32(435);
        let s: &objc2_core_foundation::CFString =
            unsafe { &*(&*n as *const objc2_core_foundation::CFNumber as *const objc2_core_foundation::CFString) };
        let _ = s.to_string();
    }

    let mut cfg = settings::load();
    // A change to settings.json (Settings window, menu, or by hand) re-filters at once.
    let mtime = settings::file_mtime();
    let changed_file = SETTINGS_SEEN.with(|m| {
        let before = m.replace(mtime);
        before.is_some() && before != mtime
    });
    if changed_file {
        state.borrow_mut().invalidate();
    }
    // Expired "for 1 hour" pauses come back on by themselves.
    let now = settings::now_secs();
    if cfg.paused_until.values().any(|&until| until <= now) {
        cfg = settings::update(|c| {
            c.prune_expired_pauses();
        });
        statusbar::rebuild();
    }
    let enabled_changed = {
        let mut s = state.borrow_mut();
        let changed = s.enabled != cfg.enabled;
        s.enabled = cfg.enabled;
        changed
    };
    if enabled_changed {
        statusbar::rebuild();
    }
    if !cfg.enabled {
        clear(&state);
        return;
    }

    let target = match ax::focused_target() {
        // write's own windows (the settings window): leave everything as it is.
        ax::FocusResult::OwnApp => {
            report_after_event("write's own window is in front");
            return;
        }
        ax::FocusResult::None => {
            report_after_event(&format!(
                "no text field in {}",
                ax::frontmost_app().map(|a| a.1).unwrap_or_default()
            ));
            if state.borrow().target.is_some() {
                let front = ax::frontmost_app().map(|a| a.1).unwrap_or_default();
                log(&format!("no field in {front}"));
            }
            remember(&state);
            clear(&state);
            return;
        }
        ax::FocusResult::Target(t) => {
            report_after_event(&format!(
                "field found in {} ({} characters)",
                t.app_name,
                t.text().map(|v| v.encode_utf16().count()).unwrap_or(0)
            ));
            t
        }
    };

    // The card belongs to the field it was opened on.
    {
        let s = state.borrow();
        let mut card = s.card.borrow_mut();
        // The docked assistant is a window of its own; it follows the focused field instead.
        if card.is_open() && !card.is_docked() && card.target_pid() != Some(target.pid) {
            card.close();
        }
    }

    // Keep the menu in step with the frontmost app, also when write is off there.
    let bundle_changed = {
        let mut s = state.borrow_mut();
        let changed = s.last_bundle != target.bundle_id;
        if changed {
            s.last_bundle = target.bundle_id.clone();
            s.last_app_name = target.app_name.clone();
        }
        changed
    };
    if bundle_changed {
        statusbar::rebuild();
    }
    if let Some(bundle) = &target.bundle_id {
        if is_off_in(bundle, &cfg) {
            if state.borrow().target.is_some() {
                log(&format!("off in {bundle}"));
            }
            remember(&state);
            clear(&state);
            return;
        }
    }
    if state.borrow_mut().remembered.take().is_some() {
        log(&format!("field in {}: the last field is no longer kept", target.app_name));
    }

    let text = target.text().unwrap_or_default();
    if text.trim().is_empty() {
        clear(&state);
        return;
    }

    let (settled, needs_work) = {
        let mut s = state.borrow_mut();
        let same_field = s.target.as_ref().is_some_and(|t| t.same_element(&target));
        if !same_field {
            s.alerts.clear();
            s.analysed_for.clear();
            s.pending_for.clear();
            s.last_text.clear();
        }
        if s.last_text != text {
            // Keep the underlines the edit did not touch, moved to their new place, so they
            // do not sit on the wrong words until the next analysis.
            if same_field && !s.alerts.is_empty() {
                let old = std::mem::take(&mut s.last_text);
                shift_alerts(&mut s.alerts, &old, &text);
            }
            s.last_text = text.clone();
            s.last_change = Instant::now();
        }
        s.target = Some(target.clone());
        (
            s.last_change.elapsed() >= SETTLE,
            s.analysed_for != text && s.pending_for != text,
        )
    };

    // A selection narrows everything to the selected words.
    let scope = selection_scope(&target, &text);
    let scope_changed = {
        let mut s = state.borrow_mut();
        let changed = s.scope != scope;
        s.scope = scope;
        changed
    };
    if scope_changed {
        log(&format!("scope {scope:?}"));
        let (analysed, alerts) = {
            let s = state.borrow();
            (s.analysed_for == text, s.alerts.clone())
        };
        if analysed {
            card::assistant_sync(&text, &in_scope(&alerts, scope), scope);
        }
    }

    // Geometry is re-read every tick so underlines follow scrolling, window moves and resizes.
    refresh(&state);
    selbtn::update(&target, &text);

    if !settled || !needs_work {
        return;
    }
    // A signature element the editor marks (Gmail, Outlook on the web) anchors the part of an
    // email that is left alone.
    mail::set_anchor(target.signature_anchor());
    let tx = {
        let mut s = state.borrow_mut();
        s.pending_for = text.clone();
        s.work_tx.clone()
    };
    std::thread::spawn(move || analyse(text, tx));
}

/// The writer's selection in the field as a UTF-16 (start, length), when it holds some words
/// and is not the whole text.
fn selection_scope(target: &ax::TextTarget, text: &str) -> Option<(usize, usize)> {
    let (loc, len) = target.selected_range()?;
    let total = text.encode_utf16().count();
    if len == 0 || loc + len > total || (loc == 0 && len >= total) {
        return None;
    }
    let (a, b) = (rules::byte_index(text, loc), rules::byte_index(text, loc + len));
    (!text[a..b].trim().is_empty()).then_some((loc, len))
}

/// The suggestions inside the selection (all of them when nothing is selected).
pub fn in_scope(alerts: &[rules::Alert], scope: Option<(usize, usize)>) -> Vec<rules::Alert> {
    match scope {
        Some((lo, len)) => alerts.iter().filter(|a| a.location >= lo && a.location + a.length <= lo + len).cloned().collect(),
        None => alerts.to_vec(),
    }
}

/// The UTF-16 range write works on: the selection, else the text above the signature.
pub fn work_range(text: &str, scope: Option<(usize, usize)>) -> (usize, usize) {
    if let Some((lo, len)) = scope {
        return (lo, lo + len);
    }
    let end = mail::protected_from(text).unwrap_or(text.len());
    (0, rules::utf16_offset(text, text[..end].trim_end().len()))
}

/// Rules first, so underlines appear at once; then the model proofreader, merged in.
fn analyse(text: String, tx: Sender<Work>) {
    let cfg = settings::load();
    let rule_alerts = rules::analyze(&text);
    let mut first = keep(&cfg, merge(rule_alerts.clone()));
    mail::drop_protected(&text, &mut first);
    let _ = tx.send((text.clone(), first));
    if !cfg.ai_ready() {
        return;
    }
    let mut all = rule_alerts;
    let mut added = 0;
    // Never send email signatures or quoted replies to the proofreader model: they are
    // protected anyway, and signature quotes can trip upstream safety filters.
    let body_end = mail::protected_from(&text).unwrap_or(text.len());
    for (base, chunk) in chunks_with_offsets(&text[..body_end], 3600) {
        let trimmed = chunk.trim();
        if trimmed.len() < 20 {
            continue;
        }
        let lead = chunk.len() - chunk.trim_start().len();
        let norm_trimmed = prepare_llm_chunk(trimmed);
        for fix in review_cached(&cfg, &norm_trimmed) {
            if push_llm(&mut all, &text, base + lead, trimmed, &fix) {
                added += 1;
            }
        }
    }
    if added > 0 {
        let mut kept = keep(&cfg, merge(all));
        mail::drop_protected(&text, &mut kept);
        let _ = tx.send((text, kept));
    }
}

/// Every suggestion for `text`, rules and model together, filtered the way the underlines are
/// (category switches and dismissed suggestions). Used by Fix all to re-check its own result;
/// it chunks the text the same way `analyse` does, so the model answers come from the same
/// cache and the field shows no new suggestion after Fix all is applied.
pub fn full_alerts(text: &str, ignored: &HashSet<(String, String)>) -> Vec<rules::Alert> {
    full_alerts_in_range(text, (0, text.encode_utf16().count()), ignored)
}

/// Like `full_alerts`, but only asks the model about chunks that overlap the UTF-16 `range`,
/// so fixing a selection inside a long document stays fast without truncating long texts.
/// Uncached chunks are reviewed in parallel (up to 4 workers) so 300-line texts stay fast.
pub fn full_alerts_in_range(
    text: &str,
    range: (usize, usize),
    ignored: &HashSet<(String, String)>,
) -> Vec<rules::Alert> {
    let cfg = settings::load();
    let mut all = rules::analyze(text);
    if cfg.ai_ready() {
        let range_lo_byte = rules::byte_index(text, range.0);
        let range_hi_byte = rules::byte_index(text, range.1);
        let body_end = mail::protected_from(text).unwrap_or(text.len());
        let body_trimmed_end = text[..body_end].trim_end().len();
        let is_subselection = range_lo_byte > 0 || range_hi_byte < body_trimmed_end;
        let (slice_base, chunk_text) = if is_subselection {
            (range_lo_byte, &text[range_lo_byte..range_hi_byte.min(text.len())])
        } else if range_hi_byte <= body_end {
            (0, &text[..body_end])
        } else {
            (0, text)
        };
        let mut work: Vec<(usize, &str, String)> = Vec::new();
        for (rel_base, chunk) in chunks_with_offsets(chunk_text, 3600) {
            let base = slice_base + rel_base;
            let chunk_end = base + chunk.len();
            if chunk_end <= range_lo_byte || base >= range_hi_byte {
                continue;
            }
            let trimmed = chunk.trim();
            if trimmed.len() < 20 {
                continue;
            }
            let lead = chunk.len() - chunk.trim_start().len();
            let norm_trimmed = prepare_llm_chunk(trimmed);
            work.push((base + lead, trimmed, norm_trimmed));
        }
        // Populate cache for uncached chunks in parallel (at most 4 concurrent requests).
        let uncached: Vec<String> = {
            let guard = REVIEWS.lock().ok();
            let mut seen = HashSet::new();
            work.iter()
                .filter(|(_, _, k)| {
                    guard
                        .as_ref()
                        .and_then(|m| m.as_ref())
                        .is_none_or(|m| !m.contains_key(k))
                })
                .filter(|(_, _, k)| seen.insert(k.clone()))
                .map(|(_, _, k)| k.clone())
                .collect()
        };
        if uncached.len() >= 2 {
            let queue = std::sync::Mutex::new(uncached.into_iter());
            let workers = 4usize;
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| loop {
                        let next = queue.lock().ok().and_then(|mut q| q.next());
                        let Some(k) = next else { break };
                        let _ = review_cached(&cfg, &k);
                    });
                }
            });
        }
        for (at, trimmed, norm_trimmed) in work {
            for fix in review_cached(&cfg, &norm_trimmed) {
                push_llm(&mut all, text, at, trimmed, &fix);
            }
        }
    }
    let mut kept = keep(&cfg, merge(all));
    kept.retain(|a| !ignored.contains(&(a.covered.clone(), a.title.clone())));
    mail::drop_protected(text, &mut kept);
    kept
}

/// Model reviews by paragraph text, so an edit re-asks only for the paragraph it changed.
static REVIEWS: Mutex<Option<HashMap<String, Vec<llm::Fix>>>> = Mutex::new(None);

/// Clear cached model reviews (e.g. after switching AI provider or model in Settings).
pub fn clear_review_cache() {
    if let Ok(mut m) = REVIEWS.lock() {
        if let Some(map) = m.as_mut() {
            map.clear();
        }
    }
}

fn review_cached(cfg: &settings::Settings, chunk: &str) -> Vec<llm::Fix> {
    if let Some(hit) = REVIEWS
        .lock()
        .ok()
        .and_then(|m| m.as_ref().and_then(|m| m.get(chunk).cloned()))
    {
        return hit;
    }
    let fixes = match llm::review(cfg, chunk) {
        Ok(f) => f,
        Err(e) => {
            log(&format!("llm review error ({} bytes): {e}; retrying once", chunk.len()));
            std::thread::sleep(std::time::Duration::from_millis(300));
            match llm::review(cfg, chunk) {
                Ok(f) => f,
                Err(e2) => {
                    log(&format!("llm review failed ({} bytes): {e2}", chunk.len()));
                    return Vec::new();
                }
            }
        }
    };
    if let Ok(mut m) = REVIEWS.lock() {
        let map = m.get_or_insert_with(HashMap::new);
        if map.len() > 400 {
            map.clear();
        }
        map.insert(chunk.to_string(), fixes.clone());
        // The text with this review's fixes in is already read: what is left is only what the
        // author must settle. A second model reading of the fixed text (Fix all's re-check, or
        // the check after Accept) disagreed with the first on 4 of 8 runs (it took back
        // "usually" in "the budget usually exceeds last year's") and added 10 to 30 seconds
        // (router task 431).
        if let Some((fixed, unclear)) = reviewed_result(chunk, &fixes) {
            map.entry(fixed).or_insert(unclear);
        }
    }
    fixes
}

/// `chunk` with the model's `fixes` applied, and the unclear items whose words are still in it.
/// None when a fix cannot be placed exactly once without overlap (then the result is re-read).
fn reviewed_result(chunk: &str, fixes: &[llm::Fix]) -> Option<(String, Vec<llm::Fix>)> {
    let norm = |c: char| match c {
        '\u{a0}' => ' ',
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        c => c,
    };
    let mut chars: Vec<char> = chunk.chars().collect();
    let plain: Vec<char> = chars.iter().map(|&c| norm(c)).collect();
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    for f in fixes.iter().filter(|f| !f.unclear) {
        let original_str = f.original.trim();
        let original: Vec<char> = original_str.chars().map(norm).collect();
        if original.is_empty() {
            continue;
        }
        let mut hits = (0..=plain.len().saturating_sub(original.len())).filter(|&i| plain[i..].starts_with(&original));
        let (lo, hi) = if let Some(at) = hits.next() {
            if hits.next().is_some() {
                return None;
            }
            (at, at + original.len())
        } else if original_str.contains('\n') {
            let (sb, eb) = find_multiline_span(chunk, original_str, norm)?;
            (chunk[..sb].chars().count(), chunk[..eb].chars().count())
        } else {
            return None;
        };
        let covered: String = chars[lo..hi].iter().collect();
        let replacement = fixall::match_paragraph_breaks(&covered, f.replacement.trim());
        if card::same_text(&replacement, &covered) {
            continue;
        }
        spans.push((lo, hi, replacement));
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort_by_key(|s| s.0);
    if spans.windows(2).any(|w| w[1].0 < w[0].1) {
        return None;
    }
    for (lo, hi, new) in spans.into_iter().rev() {
        chars.splice(lo..hi, new.chars());
    }
    let fixed: String = chars.into_iter().collect::<String>().trim().to_string();
    let plain_fixed: String = fixed.chars().map(norm).collect();
    let unclear = fixes
        .iter()
        .filter(|f| f.unclear && plain_fixed.contains(&f.original.trim().chars().map(norm).collect::<String>()))
        .cloned()
        .collect();
    Some((fixed, unclear))
}

/// Prefer the alert that carries a replacement when two cover the same words: fixes first, then
/// advice (such as "Long sentence") where no fix covers it.
fn merge(mut all: Vec<rules::Alert>) -> Vec<rules::Alert> {
    all.sort_by_key(|a| (!fixall::fixable(a), a.location, std::cmp::Reverse(a.replacements.len())));
    let mut kept: Vec<rules::Alert> = Vec::new();
    for alert in all {
        match kept.iter_mut().find(|k| overlaps(k, &alert)) {
            None => kept.push(alert),
            // What only the author can settle, inside a rewrite, is said in that suggestion
            // (router task 429); it comes back as its own advice once the rewrite is in.
            Some(k) if alert.title == "Unclear meaning" && fixall::fixable(k) && !k.explanation.contains(&alert.explanation) => {
                k.explanation = format!("{} Only you know: {}", k.explanation.trim_end(), alert.explanation);
            }
            // Two things only the author knows about the same words ("He": who is it, and how
            // does this sentence connect) are both said (router task 431).
            Some(k) if alert.title == "Unclear meaning" && k.title == "Unclear meaning" && !k.explanation.contains(&alert.explanation) => {
                k.explanation = format!("{} {}", k.explanation.trim_end(), alert.explanation);
            }
            Some(_) => {}
        }
    }
    kept.sort_by_key(|a| a.location);
    kept
}

/// Add the model's fix to `all`. A sentence the model rewrites replaces the rule fixes inside
/// it that the rewrite already makes ("worky" inside "so you shall worky correct now."), so
/// the rewrite is not dropped for overlapping them (router task 428).
fn push_llm(all: &mut Vec<rules::Alert>, text: &str, base: usize, chunk: &str, fix: &llm::Fix) -> bool {
    let Some(alert) = llm_alert(text, base, chunk, fix, all) else {
        return false;
    };
    if fixall::fixable(&alert) {
        all.retain(|a| !(fixall::fixable(a) && supersedes(&alert, a, text)));
    }
    all.push(alert);
    true
}

/// The model's `rewrite` covers rule fix `a` entirely and replaces what it flagged.
/// Multi-paragraph reorganizations supersede contained rule alerts (any remaining rule issue is
/// caught on the next Fix all pass); single-line rewrites check that the flagged typo or local
/// phrase no longer remains in `new`.
fn supersedes(rewrite: &rules::Alert, a: &rules::Alert, text: &str) -> bool {
    let new = rewrite.replacements.first().map(String::as_str).unwrap_or("");
    let old = a.covered.trim();
    let inside = rewrite.location <= a.location
        && a.location + a.length <= rewrite.location + rewrite.length
        && rewrite.length > a.length;
    if !inside {
        return false;
    }
    if rewrite.covered.contains('\n') {
        return true;
    }
    let kept = if old.is_empty() || old.contains(char::is_whitespace) {
        new.contains(a.covered.as_str())
    } else if a.title == "Spelling" {
        new.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’').any(|w| w == old)
    } else if let Some(phrase) = local_phrase(text, a.location, a.length) {
        let norm = |s: &str| {
            s.chars()
                .map(|c| match c {
                    '\u{a0}' => ' ',
                    '\u{2018}' | '\u{2019}' => '\'',
                    '\u{201c}' | '\u{201d}' => '"',
                    c => c.to_ascii_lowercase(),
                })
                .collect::<String>()
        };
        norm(new).contains(&norm(&phrase))
    } else {
        new.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’').any(|w| w == old)
    };
    !kept
}

/// Two-word local phrase around `(loc, len)` on the same line (e.g. `"a active"` for `"a"`),
/// so a common word appearing elsewhere in a rewrite does not look like an unfixed error.
fn local_phrase(text: &str, loc: usize, len: usize) -> Option<String> {
    let lo = rules::byte_index(text, loc);
    let hi = rules::byte_index(text, loc + len);
    if hi > text.len() || lo >= hi {
        return None;
    }
    let after = &text[hi..];
    if after.starts_with([' ', '\u{a0}']) {
        let sp = after.chars().next()?.len_utf8();
        let rest = &after[sp..];
        let wlen = rest
            .char_indices()
            .find(|&(_, c)| !(c.is_alphanumeric() || c == '\'' || c == '’'))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        if wlen > 0 {
            return Some(text[lo..hi + sp + wlen].to_string());
        }
    }
    let before = &text[..lo];
    if before.ends_with([' ', '\u{a0}']) {
        let sp = before.chars().next_back()?.len_utf8();
        let prev = &before[..before.len() - sp];
        let wstart = prev
            .char_indices()
            .rev()
            .find(|&(_, c)| !(c.is_alphanumeric() || c == '\'' || c == '’'))
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        if wstart < prev.len() {
            return Some(text[wstart..hi].to_string());
        }
    }
    None
}

fn overlaps(a: &rules::Alert, b: &rules::Alert) -> bool {
    a.location < b.location + b.length.max(1) && b.location < a.location + a.length.max(1)
}

/// A fix for words that start with a capital starts with one too ("We was" -> "We were").
fn match_case(alert: &mut rules::Alert) {
    if !alert.covered.chars().next().is_some_and(char::is_uppercase) {
        return;
    }
    for r in alert.replacements.iter_mut() {
        // A fix of the case itself ("Is" -> "is" in a Title Case sentence) stays as it is.
        if r.to_lowercase() == alert.covered.to_lowercase() {
            continue;
        }
        let mut chars = r.chars();
        if let Some(first) = chars.next().filter(|c| c.is_lowercase()) {
            *r = first.to_uppercase().chain(chars).collect();
        }
    }
}

/// Category switches from the menu and the settings window.
fn keep(cfg: &settings::Settings, alerts: Vec<rules::Alert>) -> Vec<rules::Alert> {
    alerts
        .into_iter()
        .map(|mut a| {
            match_case(&mut a);
            a
        })
        .filter(|a| match a.category {
            rules::Category::Correctness => cfg.correctness,
            rules::Category::Clarity => cfg.clarity,
            rules::Category::Delivery => cfg.delivery,
            rules::Category::Engagement | rules::Category::Style => cfg.engagement,
        })
        .collect()
}

/// Move alerts after an edit: those before it stay, those after it shift by the length
/// change, and those the edit touched are dropped. Offsets are UTF-16, as AX reports them.
fn shift_alerts(alerts: &mut Vec<rules::Alert>, old: &str, new: &str) {
    let a: Vec<u16> = old.encode_utf16().collect();
    let b: Vec<u16> = new.encode_utf16().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| card::norm_u16(**x) == card::norm_u16(**y)).count();
    let max_suffix = a.len().min(b.len()) - prefix;
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suffix)
        .take_while(|(x, y)| card::norm_u16(**x) == card::norm_u16(**y))
        .count();
    let old_edit_end = a.len() - suffix;
    let delta = b.len() as i64 - a.len() as i64;
    alerts.retain_mut(|alert| {
        let end = alert.location + alert.length;
        if end <= prefix {
            true
        } else if alert.location > old_edit_end {
            alert.location = (alert.location as i64 + delta) as usize;
            true
        } else {
            false
        }
    });
}

/// Split text into chunks on paragraph and sentence bounds, with each chunk's byte offset.
fn chunks_with_offsets(text: &str, limit: usize) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    while start < text.len() {
        let mut end = (start + limit).min(text.len());
        while end < text.len() && !matches!(bytes[end], b'\n' | b'.' | b'!' | b'?') {
            end += 1;
        }
        if end < text.len() {
            end += 1;
        }
        out.push((start, &text[start..end]));
        start = end;
    }
    out
}

/// Normalize a chunk before sending to the model proofreader: convert NBSP and Private Use
/// Area bullet glyphs (Slack's `\u{e506}`) to normal spaces, and separate CSS-attached ordered
/// list markers (`1.Their` -> `1. Their`) so the model never flags non-editable list markers.
fn prepare_llm_chunk(chunk: &str) -> String {
    let mut out = String::with_capacity(chunk.len() + 16);
    for (idx, line) in chunk.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let bytes = line.as_bytes();
        let d_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let insert_space = d_end > 0
            && bytes.get(d_end) == Some(&b'.')
            && bytes.get(d_end + 1).is_some_and(|b| !b.is_ascii_whitespace() && !b.is_ascii_digit());
        for (bi, c) in line.char_indices() {
            if c == '\u{a0}' || ('\u{e000}'..='\u{f8ff}').contains(&c) {
                out.push(' ');
            } else {
                out.push(c);
            }
            if insert_space && bi == d_end {
                out.push(' ');
            }
        }
    }
    out
}

/// Strip a shared leading list marker (`1. `, `1.`, `• `, PUA bullet) from a model fix so the
/// replacement only edits editable prose inside a list item, never its CSS marker.
fn strip_list_marker_fix<'a>(orig: &'a str, repl: &'a str) -> (&'a str, &'a str) {
    let marker_len = |s: &str| -> usize {
        let bytes = s.as_bytes();
        let d_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if d_end > 0 && bytes.get(d_end) == Some(&b'.') {
            let mut n = d_end + 1;
            while bytes.get(n) == Some(&b' ') {
                n += 1;
            }
            return n;
        }
        if let Some(c) = s.chars().next() {
            if c == '•' || ('\u{e000}'..='\u{f8ff}').contains(&c) {
                let mut n = c.len_utf8();
                while s.as_bytes().get(n) == Some(&b' ') {
                    n += 1;
                }
                return n;
            }
        }
        0
    };
    let mo = marker_len(orig);
    let mr = marker_len(repl);
    if mo > 0 && mr > 0 && orig[..mo].trim() == repl[..mr].trim() {
        (&orig[mo..], &repl[mr..])
    } else {
        (orig, repl)
    }
}

/// Fallback locator for a multi-paragraph `original` whose line-edge whitespace or blank-line
/// count drifted slightly from `chunk` (including whitespace-only or ZWSP/BOM blank lines).
/// Returns byte range `(start, end)` inside `chunk`.
fn find_multiline_span(chunk: &str, original: &str, norm_char: impl Fn(char) -> char) -> Option<(usize, usize)> {
    let strip_edge = |c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}' | '\u{fffc}');
    let norm_line = |s: &str| -> String { s.trim_matches(strip_edge).chars().map(&norm_char).collect() };
    let want: Vec<String> = original
        .split('\n')
        .map(norm_line)
        .filter(|l| !l.is_empty())
        .collect();
    if want.len() < 2 {
        return None;
    }
    let mut chunk_lines: Vec<(usize, usize, String)> = Vec::new();
    let mut at = 0usize;
    for raw in chunk.split('\n') {
        let trimmed = raw.trim_matches(strip_edge);
        if !trimmed.is_empty() {
            let lead = raw.len() - raw.trim_start_matches(strip_edge).len();
            let start = at + lead;
            let end = start + trimmed.len();
            chunk_lines.push((start, end, norm_line(trimmed)));
        }
        at += raw.len() + 1;
    }
    if chunk_lines.len() < want.len() {
        return None;
    }
    for i in 0..=chunk_lines.len() - want.len() {
        if chunk_lines[i..i + want.len()]
            .iter()
            .zip(&want)
            .all(|((_, _, c), w)| c == w)
        {
            return Some((chunk_lines[i].0, chunk_lines[i + want.len() - 1].1));
        }
    }
    None
}

/// Turn one model fix into an alert, skipping any span another alert already covers.
/// `base` is the byte offset of `chunk` in `text`.
/// Normalizes NBSP and curly quotes when matching `fix.original` against `chunk`, and skips
/// already-covered occurrences so repeated mistakes in the same chunk all get alerts.
fn llm_alert(
    text: &str,
    base: usize,
    chunk: &str,
    fix: &llm::Fix,
    existing: &[rules::Alert],
) -> Option<rules::Alert> {
    let (original, raw_replacement) = strip_list_marker_fix(fix.original.trim(), fix.replacement.trim());
    if original.is_empty()
        || original.len() > 4000
        || (!fix.unclear && card::same_text(raw_replacement, original))
        || original.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))
    {
        return None;
    }
    let norm_char = |c: char| match c {
        '\u{a0}' => ' ',
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        c => c,
    };
    let norm_chunk: String = chunk.chars().map(norm_char).collect();
    let norm_orig: String = original.chars().map(norm_char).collect();
    let orig_len16 = norm_orig.encode_utf16().count();
    let base16 = rules::utf16_offset(text, base);
    let mut matches: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    while let Some(rel) = norm_chunk[from..].find(&norm_orig) {
        let match_byte = from + rel;
        from = match_byte + norm_orig.len().max(1);
        let rel16 = rules::utf16_offset(&norm_chunk, match_byte);
        matches.push((base16 + rel16, orig_len16));
    }
    if matches.is_empty() && original.contains('\n') {
        if let Some((start_b, end_b)) = find_multiline_span(chunk, original, norm_char) {
            let rel16 = rules::utf16_offset(chunk, start_b);
            let span16 = rules::utf16_offset(chunk, end_b) - rel16;
            matches.push((base16 + rel16, span16));
        }
    }
    for (location, span16) in matches {
        let pos = rules::byte_index(text, location);
        let end_pos = rules::byte_index(text, location + span16);
        if end_pos > text.len() || pos > end_pos {
            continue;
        }
        // A model will happily "correct" the capital in an address; leave those alone.
        if !original.contains('\n') && rules::in_opaque_region(text, pos) {
            continue;
        }
        let covered = &text[pos..end_pos];
        let replacement = fixall::match_paragraph_breaks(covered, raw_replacement);
        if !fix.unclear && card::same_text(&replacement, covered) {
            continue;
        }
        // A paragraph that does not make sense is named as such (router task 429); what only
        // the author can settle ("He" with no one named) is advice with no fix, so Fix all
        // lists it under "Still needs you" instead of inventing a fact.
        let (category, title, replacements) = if fix.unclear {
            (rules::Category::Clarity, "Unclear meaning", vec![])
        } else if fix.kind.eq_ignore_ascii_case("sense") && covered.contains('\n') {
            (rules::Category::Correctness, "Reorganize paragraphs", vec![replacement])
        } else if fix.kind.eq_ignore_ascii_case("sense") {
            (rules::Category::Correctness, "Make it make sense", vec![replacement])
        } else {
            (rules::Category::Correctness, "Grammar and spelling", vec![replacement])
        };
        let alert = rules::Alert {
            location,
            length: span16,
            category,
            title: title.into(),
            explanation: if fix.reason.is_empty() {
                "The model proofreader flagged this.".into()
            } else {
                fix.reason.clone()
            },
            replacements,
            covered: covered.to_string(),
        };
        // Advice without a fix never blocks a fix; a rule fix blocks it unless this rewrite
        // covers it and already makes it.
        if existing
            .iter()
            .any(|a| overlaps(a, &alert) && fixall::fixable(a) && !supersedes(&alert, a, text))
        {
            continue;
        }
        return Some(alert);
    }
    None
}

/// Screen rects to underline for one alert: one per line, so a range that wraps is not drawn
/// as a single bar across its whole bounding box. Multi-paragraph fixes underline only their
/// opening sentence/clause so refresh stays fast and readable.
fn line_rects(target: &ax::TextTarget, a: &rules::Alert) -> Vec<(f64, f64, f64, f64)> {
    let covered: &str = if a.covered.contains('\n') || a.length > 200 {
        let first_line = a.covered.split('\n').next().unwrap_or(&a.covered);
        let first_sent = first_line
            .find(['.', '!', '?'])
            .map(|i| &first_line[..=i])
            .unwrap_or(first_line);
        let cap = first_sent
            .char_indices()
            .nth(80)
            .map(|(i, _)| i)
            .unwrap_or(first_sent.len());
        &first_sent[..cap]
    } else {
        &a.covered
    };
    let len16 = covered.encode_utf16().count();
    let Some(whole) = target.bounds_for(a.location, len16) else {
        return vec![];
    };
    let line_h = target
        .bounds_for(a.location, 1)
        .map(|r| r.3)
        .filter(|h| *h > 0.0)
        .unwrap_or(whole.3);
    if whole.3 <= line_h * 1.5 {
        return vec![whole];
    }
    // Wrapped: measure word by word and join the words that share a line.
    let mut rects: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut offset = a.location;
    for word in covered.split_inclusive(char::is_whitespace) {
        let len = word.trim_end().encode_utf16().count();
        if len > 0 {
            if let Some(r) = target.bounds_for(offset, len) {
                match rects.last_mut() {
                    Some(last) if (last.1 - r.1).abs() < line_h * 0.5 => {
                        let right = (r.0 + r.2).max(last.0 + last.2);
                        last.0 = last.0.min(r.0);
                        last.2 = right - last.0;
                    }
                    _ => rects.push(r),
                }
            }
        }
        offset += word.encode_utf16().count();
    }
    rects
}

fn collect_marks(target: &ax::TextTarget, alerts: &[rules::Alert], scope: Option<(usize, usize)>) -> Vec<Mark> {
    let mut marks = Vec::new();
    let visible = target.visible_bounds();
    let active = card::active_range();
    let inside = |a: &rules::Alert| scope.is_none_or(|(lo, len)| a.location >= lo && a.location + a.length <= lo + len);
    for (index, a) in alerts.iter().enumerate().take(250) {
        if a.length == 0 || !inside(a) {
            continue;
        }
        for (x, y, w, h) in line_rects(target, a) {
            if w <= 0.0 {
                continue;
            }
            // Text scrolled out of the field's viewport is not drawn over the app's other UI.
            if let Some((vx, vy, vw, vh)) = visible {
                if y + h < vy || y > vy + vh + 2.0 || x + w < vx || x > vx + vw {
                    continue;
                }
            }
            marks.push(Mark {
                x,
                y,
                w,
                h,
                severity: a.category.severity(),
                active: active == Some((a.location, a.length)),
                alert_index: index,
            });
        }
    }
    // Chromium fields give text but no per-range geometry: spread the marks over the field's
    // own rect by character offset so they still land near the words.
    if marks.is_empty() && !alerts.is_empty() && target.bounds_for(0, 1).is_none() {
        if let Some((fx, fy, fw, _)) = target.element_bounds() {
            if fw > 20.0 {
                let per_line = (fw / 7.0).max(20.0);
                for (index, a) in alerts.iter().enumerate().take(250).filter(|(_, a)| a.length > 0 && inside(a)) {
                    let col = (a.location as f64) % per_line;
                    let row = (a.location as f64 / per_line).floor();
                    marks.push(Mark {
                        x: fx + col,
                        y: fy + row * 16.0 + 12.0,
                        w: (a.length as f64 * 6.2).min(fw - col).max(6.0),
                        h: 14.0,
                        severity: a.category.severity(),
                        active: false,
                        alert_index: index,
                    });
                }
            }
        }
    }
    marks
}

/// Recompute underline geometry for the current alerts and redraw only when it changed.
pub fn refresh(state: &Rc<RefCell<State>>) {
    let (target, alerts, scope) = {
        let s = state.borrow();
        (s.target.clone(), s.alerts.clone(), s.scope)
    };
    let Some(target) = target else { return };
    let marks = collect_marks(&target, &alerts, scope);
    let mut s = state.borrow_mut();
    let same = marks.len() == s.marks.len()
        && marks.iter().zip(&s.marks).all(|(a, b)| a.approx_eq(b));
    if !same {
        log(&format!(
            "marks {:?}",
            marks.iter().map(|m| (m.alert_index, m.x.round(), m.y.round(), m.w.round(), m.h.round())).collect::<Vec<_>>()
        ));
        s.overlay.set(marks.clone());
        s.marks = marks;
    }
    if let Some(p) = &s.pill {
        if settings::load().show_pill {
            p.set(Some(in_scope(&alerts, scope).len()), true);
            p.sync_target(&target);
            // Grammarly keeps its button at the bottom-right of the field being edited,
            // preserving any offset the user dragged it to for this field.
            if let Some(field) = target.visible_bounds() {
                p.place_at_field(field);
            }
            p.show();
        } else {
            p.hide();
        }
    }
}

fn drain_results(state: &Rc<RefCell<State>>) {
    let results: Vec<Work> = state.borrow().work_rx.try_iter().collect();
    let current = state.borrow().last_text.clone();
    // The model's answer can arrive after the focus left the field: the assistant still shows
    // that field, so it gets the answer too.
    if current.is_empty() {
        let remembered = state.borrow().remembered.as_ref().map(|r| r.1.clone());
        if let Some((text, alerts)) = remembered.and_then(|r| results.iter().rev().find(|(t, _)| *t == r).cloned()) {
            let mut alerts = keep(&settings::load(), alerts);
            {
                let mut s = state.borrow_mut();
                alerts.retain(|a| !s.ignored.contains(&(a.covered.clone(), a.title.clone())));
                log(&format!("alerts={} for the last field", alerts.len()));
                if let Some(r) = s.remembered.as_mut() {
                    r.2 = alerts.clone();
                }
            }
            card::assistant_sync(&text, &alerts, None);
        }
        return;
    }
    let Some((text, mut alerts)) = results.into_iter().filter(|(t, _)| *t == current).last()
    else {
        return;
    };
    // Filter again with the settings as they are now: a category may have been switched off
    // while this analysis ran.
    alerts = keep(&settings::load(), alerts);
    {
        let mut s = state.borrow_mut();
        alerts.retain(|a| !s.ignored.contains(&(a.covered.clone(), a.title.clone())));
        log(&format!(
            "alerts={} {:?}",
            alerts.len(),
            alerts.iter().map(|a| (&a.covered, &a.replacements)).collect::<Vec<_>>()
        ));
        s.alerts = alerts.clone();
        s.analysed_for = text.clone();
    }
    refresh(state);
    let scope = state.borrow().scope;
    card::assistant_sync(&text, &in_scope(&alerts, scope), scope);
}

/// Keep the field write was checking, with its suggestions, for the docked assistant, when the
/// focus moves to something write does not check (no text field, or an app write is off in).
fn remember(state: &Rc<RefCell<State>>) {
    let mut s = state.borrow_mut();
    let Some(t) = s.target.clone() else { return };
    if !s.last_text.trim().is_empty() && s.analysed_for == s.last_text {
        log(&format!("remember the {} field for the assistant", t.app_name));
        s.remembered = Some((t, s.last_text.clone(), s.alerts.clone()));
    }
}

fn clear(state: &Rc<RefCell<State>>) {
    let mut s = state.borrow_mut();
    if s.target.is_none() && s.marks.is_empty() && s.alerts.is_empty() {
        if let Some(p) = &s.pill {
            p.hide();
        }
        selbtn::off();
        return;
    }
    if !s.marks.is_empty() {
        log("marks []");
    }
    s.target = None;
    s.alerts.clear();
    s.last_text.clear();
    s.analysed_for.clear();
    s.pending_for.clear();
    s.overlay.clear();
    s.marks.clear();
    s.scope = None;
    if let Some(p) = &s.pill {
        p.hide();
    }
    drop(s);
    selbtn::off();
    card::assistant_sync("", &[], None);
}

/// Run a closure on the main run loop from a worker thread.
pub fn main_thread(f: impl FnOnce() + Send + 'static) {
    let once = std::sync::Arc::new(std::sync::Mutex::new(Some(f)));
    let block = block2::RcBlock::new(move || {
        let taken = once.lock().ok().and_then(|mut o| o.take());
        if let Some(f) = taken {
            f();
        }
    });
    if let Some(loop_) = objc2_core_foundation::CFRunLoop::main() {
        // `perform_block` needs a mode; the common modes keep it working while tracking.
        let mode = objc2_core_foundation::CFString::from_static_str("kCFRunLoopCommonModes");
        unsafe {
            loop_.perform_block(Some(mode.as_ref()), Some(&block));
            objc2_core_foundation::CFRunLoopWakeUp(&loop_);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Task 435: an AXValue that is not a string. The old unchecked cast raised
    /// NSInvalidArgumentException (which stopped the poll timer); as_string now returns "".
    #[test]
    fn a_number_axvalue_is_not_read_as_text() {
        use objc2_core_foundation::{CFNumber, CFRetained, CFString, CFType};
        let n = CFNumber::new_i32(7);
        let raised = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            let s: &CFString = unsafe { &*(&*n as *const CFNumber as *const CFString) };
            s.to_string()
        }));
        assert!(raised.is_err(), "the unchecked cast should raise");
        let any: CFRetained<CFType> = n.clone().into();
        assert_eq!(ax::as_string(&any), "");
        let text: CFRetained<CFType> = CFString::from_str("hello").into();
        assert_eq!(ax::as_string(&text), "hello");
    }

    #[test]
    fn guarded_tick_survives_the_exception() {
        let caught = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            let n = objc2_core_foundation::CFNumber::new_i32(1);
            let s: &objc2_core_foundation::CFString =
                unsafe { &*(&*n as *const objc2_core_foundation::CFNumber as *const objc2_core_foundation::CFString) };
            let _ = s.to_string();
        }));
        assert!(caught.is_err());
    }

    fn alert(location: usize, length: usize) -> rules::Alert {
        rules::Alert {
            location,
            length,
            category: rules::Category::Correctness,
            title: String::new(),
            explanation: String::new(),
            replacements: vec![],
            covered: String::new(),
        }
    }

    #[test]
    fn edits_shift_later_alerts_and_drop_touched_ones() {
        let old = "Their is a eror here and a eror there.";
        //         0123456789012345678901234567890
        let mut alerts = vec![alert(0, 5), alert(11, 4), alert(27, 4)];
        // Fix the first "eror" -> "error": +1 unit.
        let new = "Their is a error here and a eror there.";
        shift_alerts(&mut alerts, old, new);
        let locs: Vec<usize> = alerts.iter().map(|a| a.location).collect();
        assert_eq!(locs, vec![0, 28]);
    }

    #[test]
    fn model_alerts_use_utf16_offsets() {
        let text = "It’s a test 😀 wich fails.";
        let fix = llm::Fix {
            original: "wich".into(),
            replacement: "which".into(),
            reason: String::new(),
            ..Default::default()
        };
        let a = llm_alert(text, 0, text, &fix, &[]).unwrap();
        let units: Vec<u16> = text.encode_utf16().collect();
        let got = String::from_utf16(&units[a.location..a.location + a.length]).unwrap();
        assert_eq!(got, "wich");
    }

    #[test]
    fn fixes_keep_a_leading_capital() {
        let mut a = alert(0, 6);
        a.covered = "We was".into();
        a.replacements = vec!["we were".into()];
        match_case(&mut a);
        assert_eq!(a.replacements, vec!["We were".to_string()]);
        let mut b = alert(0, 2);
        b.covered = "we".into();
        b.replacements = vec!["We".into()];
        match_case(&mut b);
        assert_eq!(b.replacements, vec!["We".to_string()]);
    }

    #[test]
    fn title_case_sentences_are_fixed_word_by_word() {
        let text = "This Is A Test Of How The App Works On This Device.It Would Be Wrong To Think It Will Work Perfectly.";
        let mut out = Vec::new();
        rules::title_case(text, &mut out);
        let words: Vec<&str> = out.iter().map(|a| a.covered.as_str()).collect();
        assert_eq!(
            words,
            ["Is", "A", "Test", "Of", "How", "The", "App", "Works", "On", "This", "Device", "Would", "Be", "Wrong", "To",
             "Think", "It", "Will", "Work", "Perfectly"]
        );
        // A case fix keeps its small letter.
        let mut a = out[0].clone();
        match_case(&mut a);
        assert_eq!(a.replacements, vec!["is".to_string()]);
        let mut fixed = text.to_string();
        for a in out.iter().rev() {
            fixed.replace_range(a.location..a.location + a.length, &a.replacements[0]);
        }
        assert_eq!(fixed, "This is a test of how the app works on this device.It would be wrong to think it will work perfectly.");
        // Ordinary sentences, names, headings and a sentence that names a company are left alone.
        for ok in [
            "We met John Smith and Mary Jones at the Bank of America office on Monday.",
            "Quarterly Budget Review Meeting Notes",
            "Alex Morgan, John Smith and Mary Jones met on Friday.",
        ] {
            let mut out = Vec::new();
            rules::title_case(ok, &mut out);
            assert!(out.is_empty(), "{ok}: {:?}", out.iter().map(|a| &a.covered).collect::<Vec<_>>());
        }
        let mut out = Vec::new();
        rules::title_case("Please Send The Report To Microsoft Before The End Of The Day.", &mut out);
        assert!(!out.is_empty() && out.iter().all(|a| a.covered != "Microsoft"));
    }

    #[test]
    fn chunks_cover_the_text() {
        let text = "One. Two three.\nFour five six. Seven.";
        let parts = chunks_with_offsets(text, 6);
        let joined: String = parts.iter().map(|(_, c)| *c).collect();
        assert_eq!(joined, text);
        for (base, c) in parts {
            assert_eq!(&text[base..base + c.len()], c);
        }
    }

    #[test]
    fn unclear_is_advice_and_sense_is_a_fix() {
        let text = "The printer ran out of paper. He and the manager agreed.";
        let unclear = llm::Fix {
            original: "He".into(),
            reason: "No one is named before 'He'.".into(),
            unclear: true,
            ..Default::default()
        };
        let a = llm_alert(text, 0, text, &unclear, &[]).unwrap();
        assert_eq!(a.title, "Unclear meaning");
        assert!(a.replacements.is_empty() && !fixall::fixable(&a));
        let sense = llm::Fix {
            original: "He and the manager agreed.".into(),
            replacement: "He and the manager agreed on it.".into(),
            kind: "sense".into(),
            ..Default::default()
        };
        let mut all = vec![a];
        assert!(push_llm(&mut all, text, 0, text, &sense));
        assert!(all.iter().any(|x| x.title == "Make it make sense" && fixall::fixable(x)));
        // Fixes first: the advice inside the rewrite is said in it, and comes back on its own
        // once the rewrite is applied.
        let merged = merge(all);
        assert_eq!(merged.len(), 1);
        assert!(merged[0].explanation.contains("Only you know: No one is named"));
    }

    #[test]
    fn llm_alert_matches_through_nbsp_and_finds_second_occurrence() {
        let text = "Submit there\u{a0}reports today. Submit there\u{a0}reports tomorrow.";
        let fix = llm::Fix {
            original: "submit there reports".into(),
            replacement: "submit their reports".into(),
            reason: String::new(),
            ..Default::default()
        };
        // Exact case-sensitive match with NBSP in field and regular space in model output.
        let fix2 = llm::Fix {
            original: "Submit there reports".into(),
            replacement: "Submit their reports".into(),
            reason: String::new(),
            ..Default::default()
        };
        assert!(llm_alert(text, 0, text, &fix, &[]).is_none());
        let first = llm_alert(text, 0, text, &fix2, &[]).unwrap();
        assert_eq!(first.location, 0);
        assert_eq!(first.covered, "Submit there\u{a0}reports");
        // Second call with `first` in `existing` must find the second occurrence, not drop it.
        let second = llm_alert(text, 0, text, &fix2, &[first]).unwrap();
        let units: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(
            String::from_utf16_lossy(&units[second.location..second.location + second.length]),
            "Submit there\u{a0}reports"
        );
        assert!(second.location > 20);
    }

    #[test]
    fn model_sentence_rewrite_replaces_the_rule_fixes_it_makes() {
        let text = "so you shall worky correct now. Fine.";
        let rule = |loc: usize, covered: &str, rep: &str| rules::Alert {
            location: loc,
            length: covered.len(),
            category: rules::Category::Correctness,
            title: "Spelling".into(),
            explanation: String::new(),
            replacements: vec![rep.into()],
            covered: covered.into(),
        };
        let mut long = rule(0, "so you shall worky correct now.", "");
        long.title = "Long sentence".into();
        long.replacements.clear();
        let mut all = vec![rule(0, "so", "So"), rule(13, "worky", "work"), long];
        let fix = llm::Fix {
            original: "so you shall worky correct now.".into(),
            replacement: "So you will work on the corrections now.".into(),
            reason: String::new(),
            ..Default::default()
        };
        assert!(push_llm(&mut all, text, 0, text, &fix));
        let kept = merge(all);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].replacements[0], "So you will work on the corrections now.");

        // A rule fix the rewrite does not make still wins, and the rewrite is not added.
        let mut all = vec![rule(13, "worky", "work")];
        let keeps_typo = llm::Fix {
            original: "so you shall worky correct now.".into(),
            replacement: "So you shall worky correctly now.".into(),
            reason: String::new(),
            ..Default::default()
        };
        assert!(!push_llm(&mut all, text, 0, text, &keeps_typo));
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn reviewed_result_keeps_only_what_the_author_must_settle() {
        let chunk = "Yesterday\u{2019}s meeting almost started before anyone arrived. He agreed the budget exceeds last year\u{2019}s, though not always.";
        let fix = |o: &str, r: &str, unclear: bool| llm::Fix { original: o.into(), replacement: r.into(), unclear, ..Default::default() };
        let fixes = vec![
            fix("Yesterday's meeting almost started before anyone arrived.", "Yesterday's meeting started before almost anyone arrived.", false),
            fix("He", "", true),
            fix("the budget exceeds last year's, though not always.", "the budget usually exceeds last year's.", false),
        ];
        let (fixed, left) = reviewed_result(chunk, &fixes).unwrap();
        assert_eq!(fixed, "Yesterday's meeting started before almost anyone arrived. He agreed the budget usually exceeds last year's.");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].original, "He");
        // A fix that matches twice, or not at all, leaves the result to be read again.
        assert!(reviewed_result("a b a", &[fix("a", "c", false)]).is_none());
        assert!(reviewed_result("a b", &[fix("x", "c", false)]).is_none());
        assert!(reviewed_result("a b", &[fix("He", "", true)]).is_none());
    }

    #[test]
    fn prepare_llm_chunk_and_llm_alert_protect_slack_list_markers() {
        let ol = "1.Their going fast.\n2.We was late.";
        assert_eq!(prepare_llm_chunk(ol), "1. Their going fast.\n2. We was late.");
        let ul = "\u{e506}Their\u{a0}going fast.";
        assert_eq!(prepare_llm_chunk(ul), " Their going fast.");
        assert_eq!(prepare_llm_chunk("3.5 million people came."), "3.5 million people came.");

        // If the model echoes "1. Their going" -> "1. They're going", strip "1. " so only
        // editable text inside the list item is targeted.
        let fix = llm::Fix {
            original: "1. Their going".into(),
            replacement: "1. They're going".into(),
            reason: String::new(),
            ..Default::default()
        };
        let a = llm_alert(ol, 0, ol, &fix, &[]).unwrap();
        assert_eq!(a.location, 2);
        assert_eq!(a.covered, "Their going");
        assert_eq!(a.replacements, vec!["They're going".to_string()]);

        // A fix trying only to add a space after "1." is dropped.
        let space_fix = llm::Fix {
            original: "1.Their".into(),
            replacement: "1. Their".into(),
            reason: String::new(),
            ..Default::default()
        };
        assert!(llm_alert(ol, 0, ol, &space_fix, &[]).is_none());
    }

    #[test]
    fn multi_paragraph_reorganization_fix_exceeds_400_bytes_and_supersedes_rules() {
        let p1 = "Making sourdough bread at home require patience and a active starter culture. Worn out brake pads makes a loud squealing noise whenever you presses the pedal. The dough must be folded several times so its gluten structure can develope properly.";
        let p2 = "A vehicles braking system relies on friction to slow down the spinning wheels safely. If the kitchen tempereture is too cold, the wild yeast will not ferment the flour quick enough. Ignoring a spongy brake pedal can definately lead to longer stopping distances.";
        let text = format!("{p1}\n{p2}");
        assert!(text.len() > 400);
        let fixed = "Making sourdough bread at home requires patience and an active starter culture. If the kitchen temperature is too cold, the wild yeast will not ferment the flour quickly enough. The dough must be folded several times so its gluten structure can develop properly.\nA vehicle's braking system relies on friction to slow down the spinning wheels safely. Worn-out brake pads make a loud squealing noise whenever you press the pedal. Ignoring a spongy brake pedal can definitely lead to longer stopping distances.";
        // Simulate local rule alerts including "a" (which still appears elsewhere in `fixed`) and typos.
        let mut all = rules::analyze(&text);
        assert!(all.iter().any(|a| a.covered == "a" && fixall::fixable(a)));
        assert!(all.iter().any(|a| a.covered == "develope" && fixall::fixable(a)));
        let reorg = llm::Fix {
            original: text.clone(),
            replacement: fixed.replace('\n', "\n\n"), // deliberate paragraph break drift
            reason: "Group sentences by topic and fix grammar and spelling.".into(),
            kind: "sense".into(),
            unclear: false,
        };
        assert!(push_llm(&mut all, &text, 0, &text, &reorg));
        let kept = merge(all);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].title, "Reorganize paragraphs");
        // Single-newline paragraph break style from `text` must be preserved.
        assert_eq!(kept[0].replacements[0], fixed);
    }

    #[test]
    fn match_paragraph_breaks_and_multiline_fallback_preserve_structure() {
        assert_eq!(fixall::match_paragraph_breaks("One.\nTwo.", "One!\n\nTwo!"), "One!\nTwo!");
        assert_eq!(fixall::match_paragraph_breaks("One.\n\nTwo.", "One!\nTwo!"), "One!\n\nTwo!");
        assert_eq!(fixall::match_paragraph_breaks("Head\nOne.\n\nTwo.", "Head\nOne!\nTwo!"), "Head\nOne!\n\nTwo!");
        assert_eq!(fixall::match_paragraph_breaks("One.\r\n\r\nTwo.", "One!\nTwo!"), "One!\r\n\r\nTwo!");
        // Trailing space on line 1 in chunk should still match trimmed multiline original.
        let chunk = "First line here. \nSecond line here.";
        let fix = llm::Fix {
            original: "First line here.\nSecond line here.".into(),
            replacement: "First line fixed.\nSecond line fixed.".into(),
            kind: "sense".into(),
            ..Default::default()
        };
        let a = llm_alert(chunk, 0, chunk, &fix, &[]).unwrap();
        assert_eq!(a.title, "Reorganize paragraphs");
        assert_eq!(a.covered, chunk);

        // Blank-line drift in model's `original` must still populate reviewed_result with `\n\n`
        // and preserve ZWSP/whitespace blank lines verbatim.
        for sep in ["\n\n", "\n \n", "\n\u{200b}\n", "\n\u{a0}\n"] {
            let chunk_blank = format!("First para.{sep}Second para.");
            let fix_blank = llm::Fix {
                original: "First para.\nSecond para.".into(),
                replacement: "First fixed.\nSecond fixed.".into(),
                kind: "sense".into(),
                ..Default::default()
            };
            let (fixed, unclear) = reviewed_result(&chunk_blank, &[fix_blank.clone()]).unwrap();
            assert_eq!(fixed, format!("First fixed.{sep}Second fixed."), "sep={sep:?}");
            assert!(unclear.is_empty());
            let a = llm_alert(&chunk_blank, 0, &chunk_blank, &fix_blank, &[]).unwrap();
            assert_eq!(a.covered, chunk_blank, "sep={sep:?}");
            assert_eq!(a.replacements[0], format!("First fixed.{sep}Second fixed."), "sep={sep:?}");
        }
    }

    #[test]
    fn single_sentence_rewrite_supersedes_article_when_same_word_elsewhere() {
        let text = "It needs a active starter and a crispy crust.";
        let a_loc = text.find("a active").unwrap();
        let mut all = vec![rules::Alert {
            location: a_loc,
            length: 1,
            category: rules::Category::Correctness,
            title: "Article".into(),
            explanation: String::new(),
            replacements: vec!["an".into()],
            covered: "a".into(),
        }];
        let fix = llm::Fix {
            original: text.into(),
            replacement: "It needs an active starter and a crispy crust.".into(),
            kind: "sense".into(),
            ..Default::default()
        };
        assert!(push_llm(&mut all, text, 0, text, &fix));
        assert_eq!(all.len(), 1);
    }

    /// Live end-to-end verification across Fix all, Humanizer (The Everyday Voice), Improve,
    /// `\n\n` spacing preservation, and the 3 discourse stress tests.
    /// Run: cargo test --release live_reorganization_suite -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_reorganization_suite() {
        let cfg = settings::load();
        assert!(!cfg.api_key.is_empty(), "No API key configured for live test");
        let p1 = "Starting a backyard vegetable garden begin with choosing a sunny spot that recieve at least six hours of direct light. Untreated tap water contain chlorine that can quick harm a fishs delicate gills. You should space each tomato seedling far enough apart so air can circulat freely around it's leaves. Checking the water tempereture daily is neccessary to keep tropical species healthy and stress free. Finally, spreading a thick layer of mulch keep weeds from taking over you're garden beds.";
        let p2 = "Setting up a freshwater aquarium require patience and a understanding of the nitrogen cycle. Mixing organic compost into the soil help the roots absorb esential nutrients more effective. A reliable filter remove solid waste while hosting benificial bacteria that breaks down toxic ammonia. Watering the plants early in the morning reduce evaporation and prevent fungal diseases from spreding. Introducing too many fish at once will definately overload the tank and causes dangerous chemical spikes.";

        let check_garden_aquarium = |label: &str, out: &str, sep: &str| {
            let parts: Vec<&str> = out.split(sep).collect();
            assert_eq!(parts.len(), 2, "{label}: expected 2 paragraphs with sep={sep:?}, got:\n{out}");
            let (g, a) = (parts[0], parts[1]);
            for kw in ["vegetable garden", "organic compost", "tomato seedling", "Watering the plants", "mulch"] {
                assert!(g.contains(kw), "{label}: Para 1 missing garden topic {kw:?}:\n{g}");
                assert!(!a.contains(kw), "{label}: Para 2 still contains garden topic {kw:?}:\n{a}");
            }
            for kw in ["freshwater aquarium", "tap water", "reliable filter", "water temperature", "too many fish"] {
                assert!(a.contains(kw), "{label}: Para 2 missing aquarium topic {kw:?}:\n{a}");
                assert!(!g.contains(kw), "{label}: Para 1 still contains aquarium topic {kw:?}:\n{g}");
            }
            // Logical order check in Para 1: sunny spot -> compost -> spacing -> watering -> mulch
            let idx = |s: &str, k: &str| s.find(k).unwrap_or_else(|| panic!("{label}: missing {k:?} in {s}"));
            assert!(idx(g, "sunny spot") < idx(g, "organic compost"), "{label}: Para 1 order:\n{g}");
            assert!(idx(g, "organic compost") < idx(g, "tomato seedling"), "{label}: Para 1 order:\n{g}");
            assert!(idx(g, "tomato seedling") < idx(g, "Watering the plants"), "{label}: Para 1 order:\n{g}");
            assert!(idx(g, "Watering the plants") < idx(g, "mulch"), "{label}: Para 1 order:\n{g}");
        };

        // 1. Operator exact text (`\n`) via Fix all + GUI apply_batch
        let input_single = format!("{p1}\n{p2}");
        let none = HashSet::new();
        let first = full_alerts(&input_single, &none);
        let plan_single = fixall::plan(&input_single, (0, input_single.encode_utf16().count()), first, 4, &mut |t| full_alerts(t, &none));
        println!("=== 1A. FIXALL (\\n) ===\n{}\n", plan_single.text);
        check_garden_aquarium("fixall_single", &plan_single.text, "\n");
        assert!(plan_single.hunks.iter().all(|h| !h.old.contains('\n') && !h.new.contains('\n')));

        // 2. Operator exact text (`\n\n`) via Fix all
        let input_double = format!("{p1}\n\n{p2}");
        let first2 = full_alerts(&input_double, &none);
        let plan_double = fixall::plan(&input_double, (0, input_double.encode_utf16().count()), first2, 4, &mut |t| full_alerts(t, &none));
        println!("=== 1B. FIXALL (\\n\\n) ===\n{}\n", plan_double.text);
        assert!(plan_double.text.contains("\n\n"), "double newline collapsed:\n{}", plan_double.text);
        check_garden_aquarium("fixall_double", &plan_double.text, "\n\n");

        // 3. Humanizer ("The Everyday Voice", index 2 — exact GUI path operator used) on `\n` and `\n\n`
        let (_, _, everyday_style) = llm::VOICES[2];
        for (name, sep) in [("humanizer_single", "\n"), ("humanizer_double", "\n\n")] {
            let orig = format!("{p1}{sep}{p2}");
            let paras = card::split_voice_paragraphs(&orig, 0);
            let texts: Vec<String> = paras.iter().map(|(_, p)| p.clone()).collect();
            let edits_raw = llm::voice_rewrite(&cfg, everyday_style, &texts).expect("voice_rewrite");
            let edits: Vec<card::Edit> = edits_raw
                .iter()
                .map(|e| card::Edit {
                    start: paras[e.index].0,
                    expected: paras[e.index].1.clone(),
                    text: e.rewrite.clone(),
                })
                .collect();
            let live = std::cell::RefCell::new(orig.clone());
            let out = card::apply_batch(&orig, &edits, None, None, || live.borrow().clone(), |_| None, |_f, pos, len, t, _| {
                let mut u: Vec<u16> = live.borrow().encode_utf16().collect();
                u.splice(pos..pos + len, t.encode_utf16());
                *live.borrow_mut() = String::from_utf16_lossy(&u);
                Ok(())
            });
            assert!(out.failed.is_empty(), "{name} failed: {:?}", out.failed);
            let result = live.borrow().clone();
            println!("=== 2. {name} ===\n{result}\n");
            check_garden_aquarium(name, &result, sep);
        }

        // 4. Assistant/Selection "Improve" (Action::Rewrite) on `\n\n`
        let improve = llm::run(&cfg, llm::Action::Rewrite, &input_double, "").expect("Action::Rewrite");
        let improved = improve.replacement.expect("replacement");
        println!("=== 3. IMPROVE (\\n\\n) ===\n{improved}\n");
        assert!(improved.contains("\n\n"), "Improve collapsed \\n\\n:\n{improved}");
        check_garden_aquarium("improve_double", &improved, "\n\n");

        // 5. Stress test (a): High semantic overlap (freshwater planted tank vs. saltwater coral reef tank)
        let overlap = concat!(
            "Maintaining a freshwater planted aquarium begin with choosing nutrient-rich substrate for stem plants. Mixing marine salt to a specific gravity of 1.025 is esential before adding live rock to a reef display. Gentle liquid fertilizer dosing help aquatic ferns grow lush without triggering algae blooms. Protein skimmers remove dissolved organic compounds from saltwater before they degrade coral health.\n\n",
            "Establishing a saltwater coral reef tank require stable calcium and alkalinity levels for stony polyps. Pressurized CO2 injection boost photosynthesis in densely planted freshwater layouts. High-intensity blue spectrum LED lighting supports symbiotic zooxanthellae living inside reef corals. Regular trimming of fast-growing freshwater stem plants keep lower leaves from being shaded out."
        );
        let ov_first = full_alerts(overlap, &none);
        let ov_plan = fixall::plan(overlap, (0, overlap.encode_utf16().count()), ov_first, 4, &mut |t| full_alerts(t, &none));
        println!("=== STRESS A (HIGH OVERLAP) ===\n{}\n", ov_plan.text);
        let ov_parts: Vec<&str> = ov_plan.text.split("\n\n").collect();
        assert_eq!(ov_parts.len(), 2, "overlap should keep 2 paragraphs with \\n\\n");
        for kw in ["substrate", "fertilizer", "CO2", "trimming"] {
            assert!(ov_parts[0].contains(kw), "Stress A Para 1 missing {kw:?}:\n{}", ov_parts[0]);
            assert!(!ov_parts[1].contains(kw), "Stress A Para 2 still has {kw:?}:\n{}", ov_parts[1]);
        }
        for kw in ["marine salt", "Protein skimmers", "calcium", "zooxanthellae"] {
            assert!(ov_parts[1].contains(kw), "Stress A Para 2 missing {kw:?}:\n{}", ov_parts[1]);
            assert!(!ov_parts[0].contains(kw), "Stress A Para 1 still has {kw:?}:\n{}", ov_parts[0]);
        }

        // 6. Stress test (b): Intra-paragraph chronology (premature "Finally,")
        let chrono = "Finally, serve the sliced sourdough loaf warm with salted butter. First, mix flour, water, salt, and active starter in a large bowl until no dry patches remain. Bake the shaped dough inside a preheated Dutch oven at 450 degrees until the crust turns deep golden brown. Let the dough bulk ferment for four hours, performing stretch-and-folds every thirty minutes. Shape the fermented dough into a tight boule and chill it overnight in the refrigerator.";
        let ch_first = full_alerts(chrono, &none);
        let ch_plan = fixall::plan(chrono, (0, chrono.encode_utf16().count()), ch_first, 4, &mut |t| full_alerts(t, &none));
        println!("=== STRESS B (CHRONOLOGY) ===\n{}\n", ch_plan.text);
        let c = &ch_plan.text;
        let pos = |k: &str| c.find(k).unwrap_or_else(|| panic!("Stress B missing {k:?} in:\n{c}"));
        assert!(pos("mix flour") < pos("bulk ferment"), "Stress B order:\n{c}");
        assert!(pos("bulk ferment") < pos("Shape") || pos("bulk ferment") < pos("shape"), "Stress B order:\n{c}");
        assert!(pos("overnight") < pos("Dutch oven"), "Stress B order:\n{c}");
        assert!(pos("Dutch oven") < pos("serve the sliced"), "Stress B order:\n{c}");

        // 7. Stress test (c): False-positive restraint (well-structured 2-paragraph text with transitional sentence)
        let restraint = "Our quarterly cloud infrastructure bill dropped by 18 percent after we right-sized idle staging clusters and moved cold audit logs to archive storage. Engineering leads reviewed every service owner's usage dashboard and retired nine legacy test environments that had been running continuously since last spring. While those cost reductions stabilized our operating budget, they also highlighted how much manual work still goes into provisioning new environments.\n\nTo eliminate that manual overhead, the platform team is rolling out reusable Terraform modules with automated teardown policies for every feature branch. Developers can now spin up an isolated staging stack from a single pull-request label and have it cleaned up automatically once the branch merges. Early trials across two product squads cut environment setup time from half a day to under twelve minutes.";
        let re_first = full_alerts(restraint, &none);
        let re_plan = fixall::plan(restraint, (0, restraint.encode_utf16().count()), re_first, 4, &mut |t| full_alerts(t, &none));
        println!("=== STRESS C (FALSE-POSITIVE RESTRAINT) ===\nchanges={}\n{}\n", re_plan.hunks.len(), re_plan.text);
        let re_parts: Vec<&str> = re_plan.text.split("\n\n").collect();
        assert_eq!(re_parts.len(), 2, "Stress C must keep 2 paragraphs");
        assert!(re_parts[0].contains("quarterly cloud infrastructure bill") && re_parts[0].contains("manual work still goes into provisioning"));
        assert!(re_parts[1].contains("reusable Terraform modules") && re_parts[1].contains("under twelve minutes"));
    }

    /// Live end-to-end verification on the EV / gasoline-engine 2-paragraph `\n\n` sample:
    /// verifies `\n\n` preservation, `"level two"` -> `"Level 2"` normalization, consistent POV
    /// (no imperative flip in The Precisionist), and preserved factual modality (`can`).
    /// Run: cargo test --release live_ev_gas_suite -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_ev_gas_suite() {
        let cfg = settings::load();
        assert!(!cfg.api_key.is_empty(), "No API key configured for live test");
        let p1 = "A traditional gasoline engine rely on burning fuel inside metal cylinders to generate mechanical power. Regenerative braking capture kinetic energy during deceleration and send it straight back into the battery pack. Drivers must change the motor oil every five thousand miles to prevent friction from damageing internal pistons. Cold winter temperetures can temporary reduce a vehicles driving range because lithium cells lose chemical efficiency. Because combustion produce hot exhaust gases, the car require a complex catalytic converter to filter harmful emissions.";
        let p2 = "An electric vehicle powertrain use magnetic fields inside a compact motor to deliver instant torque to the wheels. Replacing a worn spark plug is neccessary when the engine start misfiring during rapid acceleration. Most owners install a level two home charger so they can convienently replenish the charge overnight. Refueling at a highway station take only a few minutes, which make long road trips easy to plan. With far fewer moving parts than a gas car, an electric drivetrain definately require much less routine maintainance.";
        let input = format!("{p1}\n\n{p2}");
        let none = HashSet::new();

        let assert_ev_gas = |label: &str, out: &str| {
            let parts: Vec<&str> = out.split("\n\n").collect();
            assert_eq!(parts.len(), 2, "{label}: expected 2 paragraphs with \\n\\n, got:\n{out}");
            let (gas, ev) = (parts[0], parts[1]);
            for kw in ["gasoline engine", "motor oil", "catalytic converter", "spark plug", "highway station"] {
                assert!(gas.contains(kw), "{label}: Para 1 missing {kw:?}:\n{gas}");
                assert!(!ev.contains(kw), "{label}: Para 2 still contains {kw:?}:\n{ev}");
            }
            for kw in ["electric vehicle", "Regenerative braking", "home charger", "lithium cells", "electric drivetrain"] {
                assert!(ev.contains(kw), "{label}: Para 2 missing {kw:?}:\n{ev}");
                assert!(!gas.contains(kw), "{label}: Para 1 still contains {kw:?}:\n{gas}");
            }
            assert!(
                ev.contains("Level 2"),
                "{label}: expected 'Level 2' EV nomenclature normalization:\n{ev}"
            );
            assert!(
                !ev.to_lowercase().contains("level two"),
                "{label}: 'level two' was not normalized:\n{ev}"
            );
            // Factual modality: 'can' (or 'may') must be preserved before reducing driving range.
            let ev_low = ev.to_lowercase();
            assert!(
                ev_low.contains("can temporarily reduce")
                    || ev_low.contains("can reduce")
                    || ev_low.contains("may temporarily reduce"),
                "{label}: factual modal 'can' was dropped:\n{ev}"
            );
            // POV consistency: must not abruptly start a sentence with imperative "Replace a worn spark plug".
            assert!(
                !gas.contains(". Replace ") && !gas.starts_with("Replace "),
                "{label}: POV shifted to imperative command:\n{gas}"
            );
        };

        // 1. Fix all
        let first = full_alerts(&input, &none);
        let plan = fixall::plan(&input, (0, input.encode_utf16().count()), first, 4, &mut |t| full_alerts(t, &none));
        println!("=== EV/GAS FIXALL (\\n\\n) ===\n{}\n", plan.text);
        assert_ev_gas("fixall", &plan.text);

        // 2. Humanizer: The Everyday Voice (index 2) and The Precisionist (index 1)
        for (vidx, vname) in [(2usize, "everyday"), (1usize, "precisionist")] {
            let (_, _, style) = llm::VOICES[vidx];
            let paras = card::split_voice_paragraphs(&input, 0);
            let texts: Vec<String> = paras.iter().map(|(_, p)| p.clone()).collect();
            let edits_raw = llm::voice_rewrite(&cfg, style, &texts).expect("voice_rewrite");
            let edits: Vec<card::Edit> = edits_raw
                .iter()
                .map(|e| card::Edit {
                    start: paras[e.index].0,
                    expected: paras[e.index].1.clone(),
                    text: e.rewrite.clone(),
                })
                .collect();
            let live = std::cell::RefCell::new(input.clone());
            let out = card::apply_batch(&input, &edits, None, None, || live.borrow().clone(), |_| None, |_f, pos, len, t, _| {
                let mut u: Vec<u16> = live.borrow().encode_utf16().collect();
                u.splice(pos..pos + len, t.encode_utf16());
                *live.borrow_mut() = String::from_utf16_lossy(&u);
                Ok(())
            });
            assert!(out.failed.is_empty(), "{vname} failed: {:?}", out.failed);
            let result = live.borrow().clone();
            println!("=== EV/GAS HUMANIZER ({vname}, \\n\\n) ===\n{result}\n");
            assert_ev_gas(vname, &result);
        }

        // 3. Improve (Action::Rewrite)
        let improve = llm::run(&cfg, llm::Action::Rewrite, &input, "").expect("Action::Rewrite");
        let improved = improve.replacement.expect("replacement");
        println!("=== EV/GAS IMPROVE (\\n\\n) ===\n{improved}\n");
        assert_ev_gas("improve", &improved);
    }
}

fn rules_file(path: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    for a in rules::analyze(&text) {
        println!("[{}] {:?} -> {:?}", a.title, a.covered, a.replacements);
    }
}

/// Test entry: run Fix all on a file the way the assistant does (rules and, when a key is
/// set, the model), print the plan, then check the result again as the field would be.
fn fixall_file(path: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let none = HashSet::new();
    let started = std::time::Instant::now();
    let first = full_alerts(&text, &none);
    println!("check: {} ms", started.elapsed().as_millis());
    println!("before: {} suggestions", first.len());
    for a in &first {
        println!("  [{}] {:?} -> {:?}: {}", a.title, a.covered, a.replacements, a.explanation);
    }
    let mut round = 0;
    let plan = fixall::plan(&text, (0, text.encode_utf16().count()), first, 4, &mut |t| {
        round += 1;
        let started = std::time::Instant::now();
        let found = full_alerts(t, &none);
        println!("re-check {round}: {} ms", started.elapsed().as_millis());
        found
    });
    for h in &plan.hunks {
        println!("change @{}: {:?} -> {:?}", h.start, h.old, h.new);
    }
    println!("after:\n{}", plan.text);
    for a in &plan.remaining {
        println!("left [{}] {:?} -> {:?}: {}", a.title, a.covered, a.replacements, a.explanation);
    }
    let again = full_alerts(&plan.text, &none);
    let fixable = again.iter().filter(|a| fixall::fixable(a)).count();
    println!("re-check: {} suggestions, {} fixable", again.len(), fixable);
}

fn rules_test() {
    for t in [
        "Their going too the store and we was late becuase of the meeting..",
        "It is a hour later and a apple fell.",
        "We could of done it in a timely manner.",
        "the the report was was sent",
        "Their is still alot of work too do, and every one should be ready.",
        "A Definitely we were late because of traffic.",
        "Hi Nico, I hope your well. Can we catch up next weak about the project?",
        "The report were sent to all of the managers last week, and there was many issues.",
        // pronoun case
        "Me and him was late. Me and her went home. Him and I have finished it.",
        "The award went to him and I.",
        // then / than
        "This one is better then that. We need more then five. Rather then wait, go.",
        // your / its / whose
        "Your welcome. Your right about that. Your going to like it. Its a shame. The car who's own door broke.",
        // double negatives
        "We don't have no time. He didn't do nothing. I can't hardly wait. She never says nothing.",
        // introductory comma
        "However the plan changed. For example the second page. On the other hand the cost fell.",
        // tense
        "She has went home. They have saw it. He had went already.",
        // amount / less
        "We saw a large amount of people. Add less items next time.",
        // negatives that must stay clean
        "Me and him were late. Me and him went home.",
        "The company gave the award to him and I.",
        "However much it costs, we pay it.",
        "However, it rained. For example, this one.",
        "Finally, the plan changed. In fact, it improved.",
        "We don't have enough information.",
        "There were less traffic today. We had a lot of people.",
        "However much it costs, we pay it. Meanwhile the team waited.",
        // extra probes
        "Him and I went to the store. Her and I are ready. Me and him were there.",
        "The teacher gave him and me a book. Give it to him and me.",
        "This is better then ever. Your welcome to stay. Its a long way.",
        "He never did nothing about it. There isn't nothing left. I can't hardly believe it.",
        "We bought less cars this year. There is a large amount of people here.",
        "She had saw the film. He has went to Madrid.",
        "In fact his own idea won. For instance his own idea.",
        "In addition to the report, the summary went out.",
        "It's a shame. Whose own idea was it? However, the plan changed.",
        "We have less traffic today. The costs amount to nothing.",
    ] {
        println!("--- {t}");
        for a in rules::analyze(t) {
            println!("  [{}] {:?} -> {:?}", a.title, a.covered, a.replacements);
        }
    }
}

/// Hammer the rule engine from several threads at once, as the app does while typing.
fn stress(rounds: usize) {
    let texts = [
        "This is a sentance with a eror in it.",
        "Their is alot of work too do and we was late.",
        "Me and him was there to, becuase of the traffic.",
        "The report were sent and there was many issues in it.",
        "Hi Nico, I hope your well. Can we catch up next weak?",
    ];
    for i in 0..rounds {
        let mut handles = Vec::new();
        for t in texts {
            handles.push(std::thread::spawn(move || {
                let mut n = 0;
                for _ in 0..8 {
                    n += rules::analyze(t).len();
                }
                n
            }));
        }
        let total: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        if i % 10 == 0 {
            println!("round {i} alerts {total}");
        }
    }
}

fn selftest() {
    let cfg = settings::load();
    for action in [llm::Action::Correct, llm::Action::Professional, llm::Action::Ideas] {
        match llm::run(&cfg, action, "Their going too the store and we was late.", "") {
            Ok(o) => println!("{:?} -> replacement={:?} fixes={} items={}", action, o.replacement, o.fixes.len(), o.items.len()),
            Err(e) => println!("{:?} -> ERR {e}", action),
        }
    }
}

/// Background test runner (`write --apply-bg <pid> ...`): resolves the editable target of a
/// background window without activating the app or stealing focus, and runs the real Fix all,
/// Accept, or selection Fix all pipeline, printing JSON with planned/made/failed counts and
/// read-back text.
fn apply_bg_cli(args: &[String]) {
    let arg_val = |flag: &str| -> Option<String> {
        args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1).cloned())
    };
    let pid: i32 = match arg_val("--apply-bg").and_then(|v| v.parse().ok()) {
        Some(p) => p,
        None => {
            eprintln!("usage: write --apply-bg <pid> [--window <title>] [--needle <text>] [--mode fixall|accept|selection] [--sel-text <substr>]");
            std::process::exit(2);
        }
    };
    let win = arg_val("--window");
    let needle = arg_val("--needle");
    let mode = arg_val("--mode").unwrap_or_else(|| "fixall".to_string());
    let sel_text = arg_val("--sel-text");

    let Some(target) = ax::target_for_window(pid, win.as_deref(), needle.as_deref()) else {
        println!("{}", serde_json::json!({"error": "no target found", "pid": pid}));
        std::process::exit(1);
    };
    mail::set_anchor(target.signature_anchor());
    let before = target.text().unwrap_or_default();
    let ignored = HashSet::new();

    let scope: Option<(usize, usize)> = if mode == "selection" {
        if let Some(sub) = &sel_text {
            let norm_b = before.replace('\u{a0}', " ");
            let norm_s = sub.replace('\u{a0}', " ");
            if let Some(byte) = norm_b.find(&norm_s) {
                let lo = rules::utf16_offset(&norm_b, byte);
                let len = norm_s.encode_utf16().count();
                let _ = target.set_selection(lo, len);
                Some((lo, lo + len))
            } else {
                println!("{}", serde_json::json!({"error": "sel-text not found", "before": before}));
                std::process::exit(1);
            }
        } else {
            target.selected_range().map(|(lo, len)| (lo, lo + len))
        }
    } else {
        None
    };

    let range = match scope {
        Some(r) => r,
        None => work_range(&before, None),
    };
    let orig_len16 = before.encode_utf16().count();
    let protected = scope
        .is_none()
        .then(|| mail::protected_from(&before).map(|b| rules::utf16_offset(&before, b)))
        .flatten();

    log(&format!(
        "fix all: app={} role={} editor={} range {range:?} of {} bytes ({orig_len16} utf16) [bg-test mode={mode}]",
        target.app_label(),
        target.role,
        target.editor_kind(),
        before.len()
    ));

    let (planned_count, made_count, failed_msgs, remaining_count) = if mode == "accept" {
        let alerts = in_scope(
            &full_alerts_in_range(&before, range, &ignored),
            scope.map(|(lo, hi)| (lo, hi - lo)),
        );
        let groups = fixall::bundles(&before, &alerts);
        let first_edits: Vec<card::Edit> = groups
            .into_iter()
            .find_map(|g| {
                let mut es = Vec::new();
                for idx in g {
                    let a = &alerts[idx];
                    if fixall::fixable(a) {
                        es.push(card::Edit {
                            start: a.location,
                            expected: a.covered.clone(),
                            text: a.replacements[0].clone(),
                        });
                    }
                }
                (!es.is_empty()).then_some(es)
            })
            .unwrap_or_default();
        let outcome = card::apply_edits_to_target(&target, &before, &first_edits, scope, protected);
        let msgs: Vec<String> = outcome
            .failed
            .iter()
            .map(|f| format!("{:?} -> {:?}", f.expected, f.text))
            .collect();
        (outcome.total, outcome.applied.len(), msgs, 0usize)
    } else {
        let first = full_alerts_in_range(&before, range, &ignored);
        let plan = fixall::plan(&before, range, first, 4, &mut |t| {
            let delta = t.encode_utf16().count() as i64 - orig_len16 as i64;
            let cur_hi = ((range.1 as i64 + delta).max(range.0 as i64) as usize).min(t.encode_utf16().count());
            full_alerts_in_range(t, (range.0, cur_hi), &ignored)
        });
        let edits: Vec<card::Edit> = plan
            .hunks
            .iter()
            .map(|h| card::Edit {
                start: h.start,
                expected: h.old.clone(),
                text: h.new.clone(),
            })
            .collect();
        let outcome = card::apply_edits_to_target(&target, &before, &edits, scope, protected);
        log(&format!(
            "fix all applied: app={} role={} editor={} {} changes, {} made, {} failed [bg-test mode={mode}]",
            target.app_label(),
            target.role,
            target.editor_kind(),
            outcome.total,
            outcome.applied.len(),
            outcome.failed.len()
        ));
        let msgs: Vec<String> = outcome
            .failed
            .iter()
            .map(|f| format!("{:?} -> {:?}", f.expected, f.text))
            .collect();
        (outcome.total, outcome.applied.len(), msgs, plan.remaining.len())
    };

    let after = target.text().unwrap_or_default();
    let recheck_range = match scope {
        Some((lo, hi)) => {
            let delta = after.encode_utf16().count() as i64 - orig_len16 as i64;
            (lo, ((hi as i64 + delta).max(lo as i64) as usize).min(after.encode_utf16().count()))
        }
        None => work_range(&after, None),
    };
    let after_alerts = in_scope(
        &full_alerts_in_range(&after, recheck_range, &ignored),
        Some((recheck_range.0, recheck_range.1.saturating_sub(recheck_range.0))),
    );
    let after_fixable: Vec<String> = after_alerts
        .iter()
        .filter(|a| fixall::fixable(a))
        .map(|a| format!("{:?}->{:?}", a.covered, a.replacements.first()))
        .collect();

    println!(
        "{}",
        serde_json::json!({
            "app": target.app_label(),
            "role": target.role,
            "editor": target.editor_kind(),
            "mode": mode,
            "planned": planned_count,
            "made": made_count,
            "failed": failed_msgs.len(),
            "failed_details": failed_msgs,
            "plan_remaining": remaining_count,
            "after_fixable": after_fixable,
            "before": before,
            "after": after,
        })
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--apply-bg") {
        apply_bg_cli(&args);
        return;
    }
    if let Some(pos) = std::env::args().position(|a| a == "--fixall") {
        if let Some(path) = std::env::args().nth(pos + 1) {
            fixall_file(&path);
            return;
        }
    }
    // write --voice <0-4> <file>: the Humanizer voice's suggestions for the file's paragraphs.
    if let Some(pos) = std::env::args().position(|a| a == "--voice") {
        let n: usize = std::env::args().nth(pos + 1).and_then(|v| v.parse().ok()).unwrap_or(0);
        let text = std::env::args().nth(pos + 2).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let paras: Vec<String> = card::split_voice_paragraphs(&text, 0)
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        let (name, _, style) = llm::VOICES[n.min(4)];
        let started = std::time::Instant::now();
        let result = llm::voice_rewrite(&settings::load(), style, &paras);
        println!("call: {} ms", started.elapsed().as_millis());
        match result {
            Ok(edits) => {
                println!("{name}: {} suggestions", edits.len());
                for e in edits {
                    println!("[{}] {}\n  before: {}\n  after:  {}", e.index, e.label, paras[e.index], e.rewrite);
                    if !e.note.trim().is_empty() {
                        println!("  only you know: {}", e.note.trim());
                    }
                }
            }
            Err(e) => println!("{name}: error {e}"),
        }
        return;
    }
    if let Some(pos) = std::env::args().position(|a| a == "--axprobe") {
        if let Some(pid) = std::env::args().nth(pos + 1).and_then(|v| v.parse().ok()) {
            println!("{}", ax::probe(pid));
            return;
        }
    }
    if let Some(pos) = std::env::args().position(|a| a == "--file") {
        if let Some(path) = std::env::args().nth(pos + 1) {
            rules_file(&path);
            return;
        }
    }
    if let Some(n) = std::env::args().position(|a| a == "--stress") {
        let rounds = std::env::args().nth(n + 1).and_then(|v| v.parse().ok()).unwrap_or(50);
        stress(rounds);
        return;
    }
    if std::env::args().any(|a| a == "--rules") {
        rules_test();
        return;
    }
    if std::env::args().any(|a| a == "--selftest") {
        selftest();
        return;
    }
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate: Retained<Delegate> =
        unsafe { msg_send![Delegate::class(), new] };
    app.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*delegate)));
    app.run();
}
