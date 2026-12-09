//! write for Windows 11 — system-wide writing assistant.
//!
//! Reads the focused text field via Windows UI Automation (or Win32 Edit/RichEdit), analyses it
//! offline (Windows ISpellChecker + built-in rules + 93-rule house ruleset) plus optional AI model
//! proofreader (Experiential, Anthropic, local `agy` CLI, local `claude` CLI), draws Grammarly-style
//! underlines in a transparent click-through overlay, shows the draggable floating pill & selection
//! button, and provides the docked Assistant and Settings window from the system tray.

#![windows_subsystem = "windows"]

mod apply;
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
mod uia;
mod webui;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, SetDllDirectoryW};
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, VK_OEM_PERIOD,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer,
    PostMessageW, RegisterClassW, RegisterWindowMessageW, SetTimer, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_POWERBROADCAST,
    WM_RBUTTONUP, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW,
};

use crate::overlay::{Mark, Overlay};

const SETTLE: Duration = Duration::from_millis(500);
const POLL_MS: u32 = 300;
const TIMER_ID: usize = 1;
const HOTKEY_OPEN: i32 = 1; // Ctrl+Alt+G
const HOTKEY_SEL: i32 = 2; // Ctrl+Shift+.
const WM_APP_RUN: u32 = WM_APP + 1;
const WM_APP_CLICK_UNDERLINE: u32 = WM_APP + 2;

type Work = (String, Vec<rules::Alert>);

pub struct State {
    pub enabled: bool,
    pub target: Option<uia::TextTarget>,
    pub last_text: String,
    last_change: Instant,
    pub alerts: Vec<rules::Alert>,
    pub analysed_for: String,
    pending_for: String,
    pub overlay: Overlay,
    pub marks: Vec<Mark>,
    pub last_app_id: Option<String>,
    pub last_app_name: String,
    pub ignored: HashSet<(String, String)>,
    pub scope: Option<(usize, usize)>,
    pub remembered: Option<(uia::TextTarget, String, Vec<rules::Alert>)>,
    work_tx: Sender<Work>,
    work_rx: Receiver<Work>,
}

impl State {
    pub fn invalidate(&mut self) {
        self.alerts.clear();
        self.analysed_for.clear();
        self.pending_for.clear();
    }
}

thread_local! {
    static STATE: RefCell<Option<Rc<RefCell<State>>>> = const { RefCell::new(None) };
    static SETTINGS_SEEN: std::cell::Cell<Option<std::time::SystemTime>> = const { std::cell::Cell::new(None) };
    static TASKBAR_CREATED_MSG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static MAIN_QUEUE: Mutex<VecDeque<Box<dyn FnOnce() + Send>>> = Mutex::new(VecDeque::new());
static LAST_TICK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static HOOK_MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn log(line: &str) {
    use std::io::Write;
    let dir = settings::local_appdata_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("write.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{secs} {line}");
    }
    if std::env::var("WRIT_LOG").is_ok() {
        eprintln!("{line}");
    }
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

pub fn main_thread(f: impl FnOnce() + Send + 'static) {
    if let Ok(mut q) = MAIN_QUEUE.lock() {
        q.push_back(Box::new(f));
    }
    let raw = MAIN_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_APP_RUN, WPARAM(0), LPARAM(0));
        }
    }
}

fn drain_main_queue() {
    loop {
        let next = MAIN_QUEUE.lock().ok().and_then(|mut q| q.pop_front());
        let Some(f) = next else { break };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    }
}

pub fn is_off_in(app_id: &str, cfg: &settings::Settings) -> bool {
    uia::SKIP_APPS.iter().any(|s| s.eq_ignore_ascii_case(app_id)) || cfg.is_blocked(app_id)
}

pub fn in_scope(alerts: &[rules::Alert], scope: Option<(usize, usize)>) -> Vec<rules::Alert> {
    match scope {
        Some((lo, len)) => alerts
            .iter()
            .filter(|a| a.location >= lo && a.location + a.length <= lo + len)
            .cloned()
            .collect(),
        None => alerts.to_vec(),
    }
}

pub fn work_range(text: &str, scope: Option<(usize, usize)>) -> (usize, usize) {
    if let Some((lo, len)) = scope {
        return (lo, lo + len);
    }
    let end = mail::protected_from(text).unwrap_or(text.len());
    (0, rules::utf16_offset(text, text[..end].trim_end().len()))
}

// ---------------------------------------------------------------- Analysis pipeline (parity with macOS)

static REVIEWS: Mutex<Option<HashMap<String, Vec<llm::Fix>>>> = Mutex::new(None);

pub fn clear_review_cache() {
    if let Ok(mut m) = REVIEWS.lock() {
        if let Some(map) = m.as_mut() {
            map.clear();
        }
    }
}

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

fn find_multiline_span(chunk: &str, original: &str, norm_char: impl Fn(char) -> char) -> Option<(usize, usize)> {
    let strip_edge = |c: char| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}' | '\u{fffc}');
    let norm_line = |s: &str| -> String { s.trim_matches(strip_edge).chars().map(&norm_char).collect() };
    let want: Vec<String> = original.split('\n').map(norm_line).filter(|l| !l.is_empty()).collect();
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
        if chunk_lines[i..i + want.len()].iter().zip(&want).all(|((_, _, c), w)| c == w) {
            return Some((chunk_lines[i].0, chunk_lines[i + want.len() - 1].1));
        }
    }
    None
}

fn overlaps(a: &rules::Alert, b: &rules::Alert) -> bool {
    a.location < b.location + b.length.max(1) && b.location < a.location + a.length.max(1)
}

fn supersedes(rewrite: &rules::Alert, a: &rules::Alert) -> bool {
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
    } else {
        new.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’').any(|w| w == old)
    };
    !kept
}

fn llm_alert(text: &str, base: usize, chunk: &str, fix: &llm::Fix, existing: &[rules::Alert]) -> Option<rules::Alert> {
    let (original, raw_replacement) = strip_list_marker_fix(fix.original.trim(), fix.replacement.trim());
    if original.is_empty()
        || original.len() > 4000
        || (!fix.unclear && apply::same_text(raw_replacement, original))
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
        if let Some((sb, eb)) = find_multiline_span(chunk, original, norm_char) {
            let rel16 = rules::utf16_offset(chunk, sb);
            let span16 = rules::utf16_offset(chunk, eb) - rel16;
            matches.push((base16 + rel16, span16));
        }
    }
    for (location, span16) in matches {
        let pos = rules::byte_index(text, location);
        let end_pos = rules::byte_index(text, location + span16);
        if end_pos > text.len() || pos > end_pos {
            continue;
        }
        if !original.contains('\n') && rules::in_opaque_region(text, pos) {
            continue;
        }
        let covered = &text[pos..end_pos];
        let replacement = fixall::match_paragraph_breaks(covered, raw_replacement);
        if !fix.unclear && apply::same_text(&replacement, covered) {
            continue;
        }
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
            explanation: if fix.reason.is_empty() { "The model proofreader flagged this.".into() } else { fix.reason.clone() },
            replacements,
            covered: covered.to_string(),
        };
        if existing.iter().any(|a| overlaps(a, &alert) && fixall::fixable(a) && !supersedes(&alert, a)) {
            continue;
        }
        return Some(alert);
    }
    None
}

fn push_llm(all: &mut Vec<rules::Alert>, text: &str, base: usize, chunk: &str, fix: &llm::Fix) -> bool {
    let Some(alert) = llm_alert(text, base, chunk, fix, all) else { return false };
    if fixall::fixable(&alert) {
        all.retain(|a| !(fixall::fixable(a) && supersedes(&alert, a)));
    }
    all.push(alert);
    true
}

fn merge(mut all: Vec<rules::Alert>) -> Vec<rules::Alert> {
    all.sort_by_key(|a| (!fixall::fixable(a), a.location, std::cmp::Reverse(a.replacements.len())));
    let mut kept: Vec<rules::Alert> = Vec::new();
    for alert in all {
        match kept.iter_mut().find(|k| overlaps(k, &alert)) {
            None => kept.push(alert),
            Some(k) if alert.title == "Unclear meaning" && fixall::fixable(k) && !k.explanation.contains(&alert.explanation) => {
                k.explanation = format!("{} Only you know: {}", k.explanation.trim_end(), alert.explanation);
            }
            Some(k) if alert.title == "Unclear meaning" && k.title == "Unclear meaning" && !k.explanation.contains(&alert.explanation) => {
                k.explanation = format!("{} {}", k.explanation.trim_end(), alert.explanation);
            }
            Some(_) => {}
        }
    }
    kept.sort_by_key(|a| a.location);
    kept
}

fn match_case(alert: &mut rules::Alert) {
    if !alert.covered.chars().next().is_some_and(char::is_uppercase) {
        return;
    }
    for r in alert.replacements.iter_mut() {
        if r.to_lowercase() == alert.covered.to_lowercase() {
            continue;
        }
        let mut chars = r.chars();
        if let Some(first) = chars.next().filter(|c| c.is_lowercase()) {
            *r = first.to_uppercase().chain(chars).collect();
        }
    }
}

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

fn shift_alerts(alerts: &mut Vec<rules::Alert>, old: &str, new: &str) {
    let a: Vec<u16> = old.encode_utf16().collect();
    let b: Vec<u16> = new.encode_utf16().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| apply::norm_u16(**x) == apply::norm_u16(**y)).count();
    let max_suffix = a.len().min(b.len()) - prefix;
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suffix)
        .take_while(|(x, y)| apply::norm_u16(**x) == apply::norm_u16(**y))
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

fn review_cached(cfg: &settings::Settings, chunk: &str) -> Vec<llm::Fix> {
    if let Some(hit) = REVIEWS.lock().ok().and_then(|m| m.as_ref().and_then(|m| m.get(chunk).cloned())) {
        return hit;
    }
    let fixes = match llm::review(cfg, chunk) {
        Ok(f) => f,
        Err(e) => {
            log(&format!("llm review error: {e}"));
            return Vec::new();
        }
    };
    if let Ok(mut m) = REVIEWS.lock() {
        let map = m.get_or_insert_with(HashMap::new);
        if map.len() > 400 {
            map.clear();
        }
        map.insert(chunk.to_string(), fixes.clone());
    }
    fixes
}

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

pub fn full_alerts(text: &str, ignored: &HashSet<(String, String)>) -> Vec<rules::Alert> {
    full_alerts_in_range(text, (0, text.encode_utf16().count()), ignored)
}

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
        let is_sub = range_lo_byte > 0 || range_hi_byte < body_trimmed_end;
        let (slice_base, chunk_text) = if is_sub {
            (range_lo_byte, &text[range_lo_byte..range_hi_byte.min(text.len())])
        } else if range_hi_byte <= body_end {
            (0, &text[..body_end])
        } else {
            (0, text)
        };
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
            for fix in review_cached(&cfg, &norm_trimmed) {
                push_llm(&mut all, text, base + lead, trimmed, &fix);
            }
        }
    }
    let mut kept = keep(&cfg, merge(all));
    kept.retain(|a| !ignored.contains(&(a.covered.clone(), a.title.clone())));
    mail::drop_protected(text, &mut kept);
    kept
}

// ---------------------------------------------------------------- Poll loop & overlay refresh

fn selection_scope(target: &uia::TextTarget, text: &str) -> Option<(usize, usize)> {
    let (loc, len) = target.selected_range()?;
    let total = text.encode_utf16().count();
    if len == 0 || loc + len > total || (loc == 0 && len >= total) {
        return None;
    }
    let (a, b) = (rules::byte_index(text, loc), rules::byte_index(text, loc + len));
    (!text[a..b].trim().is_empty()).then_some((loc, len))
}

fn collect_marks(target: &uia::TextTarget, alerts: &[rules::Alert], scope: Option<(usize, usize)>) -> Vec<Mark> {
    let mut marks = Vec::new();
    let visible = target.visible_bounds();
    let active = card::active_range();
    let inside = |a: &rules::Alert| scope.is_none_or(|(lo, len)| a.location >= lo && a.location + a.length <= lo + len);
    for (index, a) in alerts.iter().enumerate().take(200) {
        if a.length == 0 || !inside(a) {
            continue;
        }
        if let Some((x, y, w, h)) = target.bounds_for(a.location, a.length.min(80)) {
            if w <= 0.0 {
                continue;
            }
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
    marks
}

fn refresh(state: &Rc<RefCell<State>>) {
    let (target, alerts, scope) = {
        let s = state.borrow();
        (s.target.clone(), s.alerts.clone(), s.scope)
    };
    let Some(target) = target else { return };
    let marks = collect_marks(&target, &alerts, scope);
    let mut s = state.borrow_mut();
    let same = marks.len() == s.marks.len() && marks.iter().zip(&s.marks).all(|(a, b)| a.approx_eq(b));
    if !same {
        s.overlay.set(marks.clone());
        s.marks = marks.clone();
        if let Ok(mut hm) = HOOK_MARKS.lock() {
            *hm = marks;
        }
    }
    if settings::load().show_pill {
        pill::set(Some(in_scope(&alerts, scope).len()), true);
        pill::sync_target(&target);
        if let Some(field) = target.visible_bounds() {
            pill::place_at_field(field);
            pill::show();
        }
    } else {
        pill::hide();
    }
}

fn drain_results(state: &Rc<RefCell<State>>) {
    let results: Vec<Work> = state.borrow().work_rx.try_iter().collect();
    let current = state.borrow().last_text.clone();
    if current.is_empty() {
        return;
    }
    let Some((text, mut alerts)) = results.into_iter().filter(|(t, _)| *t == current).last() else {
        return;
    };
    alerts = keep(&settings::load(), alerts);
    {
        let mut s = state.borrow_mut();
        alerts.retain(|a| !s.ignored.contains(&(a.covered.clone(), a.title.clone())));
        s.alerts = alerts.clone();
        s.analysed_for = text.clone();
    }
    refresh(state);
    let scope = state.borrow().scope;
    card::assistant_sync(&text, &in_scope(&alerts, scope), scope);
}

fn remember(state: &Rc<RefCell<State>>) {
    let mut s = state.borrow_mut();
    let Some(t) = s.target.clone() else { return };
    if !s.last_text.trim().is_empty() && s.analysed_for == s.last_text {
        s.remembered = Some((t, s.last_text.clone(), s.alerts.clone()));
    }
}

fn clear(state: &Rc<RefCell<State>>) {
    let mut s = state.borrow_mut();
    if s.target.is_none() && s.marks.is_empty() && s.alerts.is_empty() {
        pill::hide();
        selbtn::off();
        return;
    }
    s.target = None;
    s.alerts.clear();
    s.last_text.clear();
    s.analysed_for.clear();
    s.pending_for.clear();
    s.overlay.clear();
    s.marks.clear();
    s.scope = None;
    if let Ok(mut hm) = HOOK_MARKS.lock() {
        hm.clear();
    }
    pill::hide();
    drop(s);
    selbtn::off();
    card::assistant_sync("", &[], None);
}

fn tick() {
    let Some(state) = current_state() else { return };
    drain_results(&state);

    let mut cfg = settings::load();
    let mtime = settings::file_mtime();
    let changed_file = SETTINGS_SEEN.with(|m| {
        let before = m.replace(mtime);
        before.is_some() && before != mtime
    });
    if changed_file {
        state.borrow_mut().invalidate();
    }
    let now = settings::now_secs();
    if cfg.paused_until.values().any(|&u| u <= now) {
        cfg = settings::update(|c| { c.prune_expired_pauses(); });
        statusbar::rebuild();
    }
    let enabled_changed = {
        let mut s = state.borrow_mut();
        let ch = s.enabled != cfg.enabled;
        s.enabled = cfg.enabled;
        ch
    };
    if enabled_changed {
        statusbar::rebuild();
    }
    if !cfg.enabled {
        clear(&state);
        return;
    }

    let target = match uia::focused_target() {
        uia::FocusResult::OwnApp => return,
        uia::FocusResult::None => {
            remember(&state);
            clear(&state);
            return;
        }
        uia::FocusResult::Target(t) => t,
    };

    {
        let mut s = state.borrow_mut();
        if s.last_app_id.as_deref() != Some(target.app_id.as_str()) {
            s.last_app_id = Some(target.app_id.clone());
            s.last_app_name = target.app_name.clone();
        }
    }
    if is_off_in(&target.app_id, &cfg) {
        remember(&state);
        clear(&state);
        return;
    }
    state.borrow_mut().remembered = None;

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
            if same_field && !s.alerts.is_empty() {
                let old = std::mem::take(&mut s.last_text);
                shift_alerts(&mut s.alerts, &old, &text);
            }
            s.last_text = text.clone();
            s.last_change = Instant::now();
        }
        s.target = Some(target.clone());
        (s.last_change.elapsed() >= SETTLE, s.analysed_for != text && s.pending_for != text)
    };

    let scope = selection_scope(&target, &text);
    let scope_changed = {
        let mut s = state.borrow_mut();
        let ch = s.scope != scope;
        s.scope = scope;
        ch
    };
    if scope_changed {
        let (analysed, alerts) = {
            let s = state.borrow();
            (s.analysed_for == text, s.alerts.clone())
        };
        if analysed {
            card::assistant_sync(&text, &in_scope(&alerts, scope), scope);
        }
    }

    refresh(&state);
    selbtn::update(&target, &text);

    if !settled || !needs_work {
        return;
    }
    mail::set_anchor(target.signature_anchor());
    let tx = {
        let mut s = state.borrow_mut();
        s.pending_for = text.clone();
        s.work_tx.clone()
    };
    std::thread::spawn(move || analyse(text, tx));
}

pub fn tick_now() {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(tick));
    LAST_TICK_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
}

// ---------------------------------------------------------------- Click-on-underline mouse hook

unsafe extern "system" fn mouse_hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_LBUTTONDOWN {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let x = info.pt.x as f64;
        let y = info.pt.y as f64;
        if let Ok(marks) = HOOK_MARKS.try_lock() {
            if let Some(hit) = marks.iter().find(|m| x >= m.x - 2.0 && x <= m.x + m.w + 2.0 && y >= m.y - 1.0 && y <= m.y + m.h + 5.0) {
                let raw = MAIN_HWND.load(std::sync::atomic::Ordering::SeqCst);
                if raw != 0 {
                    unsafe {
                        let _ = PostMessageW(HWND(raw as *mut _), WM_APP_CLICK_UNDERLINE, WPARAM(hit.alert_index), LPARAM(0));
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(HHOOK::default(), code, wp, lp) }
}

// ---------------------------------------------------------------- Hidden controller window

unsafe extern "system" fn controller_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let tb_msg = TASKBAR_CREATED_MSG.with(|m| m.get());
    if tb_msg != 0 && msg == tb_msg {
        statusbar::install(hwnd);
        return LRESULT(0);
    }
    match msg {
        WM_TIMER => {
            tick_now();
            return LRESULT(0);
        }
        WM_APP_RUN => {
            drain_main_queue();
            return LRESULT(0);
        }
        WM_APP_CLICK_UNDERLINE => {
            card::open_alert(wp.0);
            return LRESULT(0);
        }
        WM_HOTKEY => {
            match wp.0 as i32 {
                HOTKEY_OPEN => {
                    log("hotkey Ctrl+Alt+G");
                    card::open_current();
                }
                HOTKEY_SEL => {
                    log("hotkey Ctrl+Shift+.");
                    card::open_selection();
                }
                _ => {}
            }
            return LRESULT(0);
        }
        statusbar::WM_TRAY => {
            let ev = (lp.0 & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                statusbar::show_menu(hwnd);
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            statusbar::handle_command(wp.0 & 0xFFFF);
            return LRESULT(0);
        }
        WM_POWERBROADCAST | WM_WTSSESSION_CHANGE => {
            log("system power/session event: re-arming timer");
            unsafe { let _ = SetTimer(hwnd, TIMER_ID, POLL_MS, None); }
            return LRESULT(0);
        }
        WM_CLOSE | WM_DESTROY => {
            statusbar::remove();
            unsafe {
                let _ = KillTimer(hwnd, TIMER_ID);
                let _ = UnregisterHotKey(hwnd, HOTKEY_OPEN);
                let _ = UnregisterHotKey(hwnd, HOTKEY_SEL);
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

// ---------------------------------------------------------------- CLI modes

fn attach_parent_console_if_needed() {
    // Only needed when invoked interactively; redirected pipes already work in windows subsystem.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn rules_file(path: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    for a in rules::analyze(&text) {
        println!("[{}] {:?} -> {:?}", a.title, a.covered, a.replacements);
    }
}

fn fixall_file(path: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let none = HashSet::new();
    let started = Instant::now();
    let first = full_alerts(&text, &none);
    println!("check: {} ms", started.elapsed().as_millis());
    println!("before: {} suggestions", first.len());
    for a in &first {
        println!("  [{}] {:?} -> {:?}: {}", a.title, a.covered, a.replacements, a.explanation);
    }
    let plan = fixall::plan(&text, (0, text.encode_utf16().count()), first, 4, &mut |t| full_alerts(t, &none));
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

fn apply_bg_cli(args: &[String]) {
    let arg_val = |flag: &str| -> Option<String> {
        args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1).cloned())
    };
    let pid: u32 = match arg_val("--apply-bg").and_then(|v| v.parse().ok()) {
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

    let Some(target) = uia::target_for_window(pid, win.as_deref(), needle.as_deref()) else {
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

    let (planned_count, made_count, failed_msgs, remaining_count) = if mode == "accept" {
        let alerts = in_scope(
            &full_alerts_in_range(&before, range, &ignored),
            scope.map(|(lo, hi)| (lo, hi - lo)),
        );
        let groups = fixall::bundles(&before, &alerts);
        let first_edits: Vec<apply::Edit> = groups
            .into_iter()
            .find_map(|g| {
                let mut es = Vec::new();
                for idx in g {
                    let a = &alerts[idx];
                    if fixall::fixable(a) {
                        es.push(apply::Edit {
                            start: a.location,
                            expected: a.covered.clone(),
                            text: a.replacements[0].clone(),
                        });
                    }
                }
                (!es.is_empty()).then_some(es)
            })
            .unwrap_or_default();
        let outcome = target.apply_edits(&before, &first_edits, scope, protected);
        let msgs: Vec<String> = outcome.failed.iter().map(|f| format!("{:?} -> {:?}", f.expected, f.text)).collect();
        (outcome.total, outcome.applied.len(), msgs, 0usize)
    } else {
        let first = full_alerts_in_range(&before, range, &ignored);
        let plan = fixall::plan(&before, range, first, 4, &mut |t| {
            let delta = t.encode_utf16().count() as i64 - orig_len16 as i64;
            let cur_hi = ((range.1 as i64 + delta).max(range.0 as i64) as usize).min(t.encode_utf16().count());
            full_alerts_in_range(t, (range.0, cur_hi), &ignored)
        });
        let edits: Vec<apply::Edit> = plan
            .hunks
            .iter()
            .map(|h| apply::Edit { start: h.start, expected: h.old.clone(), text: h.new.clone() })
            .collect();
        let outcome = target.apply_edits(&before, &edits, scope, protected);
        let msgs: Vec<String> = outcome.failed.iter().map(|f| format!("{:?} -> {:?}", f.expected, f.text)).collect();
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

fn run_cli(args: &[String]) -> bool {
    if args.len() <= 1 {
        return false;
    }
    attach_parent_console_if_needed();
    if args.iter().any(|a| a == "--version") {
        println!("write {} (windows-x64)", env!("CARGO_PKG_VERSION"));
        return true;
    }
    if args.iter().any(|a| a == "--apply-bg") {
        apply_bg_cli(args);
        return true;
    }
    if let Some(pos) = args.iter().position(|a| a == "--fixall") {
        if let Some(path) = args.get(pos + 1) {
            fixall_file(path);
            return true;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--voice") {
        let n: usize = args.get(pos + 1).and_then(|v| v.parse().ok()).unwrap_or(0);
        let text = args.get(pos + 2).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let paras: Vec<String> = apply::split_voice_paragraphs(&text, 0).into_iter().map(|(_, p)| p).collect();
        let (name, _, style) = llm::VOICES[n.min(4)];
        match llm::voice_rewrite(&settings::load(), style, &paras) {
            Ok(edits) => {
                println!("{name}: {} suggestions", edits.len());
                for e in edits {
                    println!("[{}] {}\n  before: {}\n  after:  {}", e.index, e.label, paras[e.index], e.rewrite);
                }
            }
            Err(e) => println!("{name}: error {e}"),
        }
        return true;
    }
    if let Some(pos) = args.iter().position(|a| a == "--uiaprobe" || a == "--axprobe") {
        if let Some(pid) = args.get(pos + 1).and_then(|v| v.parse().ok()) {
            println!("{}", uia::probe(pid));
            return true;
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--file") {
        if let Some(path) = args.get(pos + 1) {
            rules_file(path);
            return true;
        }
    }
    if args.iter().any(|a| a == "--rules") {
        for t in [
            "Their going too the store and we was late becuase of the meeting..",
            "It is a hour later and a apple fell.",
            "We could of done it in a timely manner.",
            "the the report was was sent",
        ] {
            println!("--- {t}");
            for a in rules::analyze(t) {
                println!("  [{}] {:?} -> {:?}", a.title, a.covered, a.replacements);
            }
        }
        return true;
    }
    if let Some(pos) = args.iter().position(|a| a == "--stress") {
        let rounds = args.get(pos + 1).and_then(|v| v.parse().ok()).unwrap_or(10);
        for i in 0..rounds {
            let n = rules::analyze("Their is alot of work too do and we was late becuase of traffic.").len();
            if i == 0 || i + 1 == rounds {
                println!("round {i} alerts {n}");
            }
        }
        return true;
    }
    if let Some(pos) = args.iter().position(|a| a == "--ui-snapshot") {
        let out_dir = args.get(pos + 1).cloned().unwrap_or_else(|| ".".into());
        run_ui_snapshot(&out_dir);
        return true;
    }
    false
}

/// Render the real WebView2 Assistant and Settings windows off-focus for visual inspection and
/// save BMP captures via `PrintWindow(PW_RENDERFULLCONTENT)`.
fn run_ui_snapshot(out_dir: &str) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, PeekMessageW, PostQuitMessage, PM_REMOVE,
    };

    let _ = std::fs::create_dir_all(out_dir);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let cls = wide("WriteSnapController");
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(controller_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc); }
    let ctrl = unsafe {
        CreateWindowExW(Default::default(), PCWSTR(cls.as_ptr()), PCWSTR::null(), Default::default(), 0, 0, 0, 0, HWND::default(), None, hinst, None).unwrap_or_default()
    };
    MAIN_HWND.store(ctrl.0 as isize, std::sync::atomic::Ordering::SeqCst);

    let assist_hwnd = card::open_demo_for_snapshot();
    let prefs_hwnd = prefs::open_for_snapshot();

    // Pump messages for ~2.5s so Edge WebView2 finishes initial layout & paint.
    let deadline = Instant::now() + Duration::from_millis(2500);
    let mut msg = MSG::default();
    while Instant::now() < deadline {
        unsafe {
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }

    let capture = |hwnd: HWND, path: &std::path::Path| {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
            return;
        }
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return;
            };
            let old = SelectObject(dc, hbm);
            let _ = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(2)); // PW_RENDERFULLCONTENT
            let raw = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
            // Write simple 32-bit uncompressed BMP
            let mut bmp = Vec::with_capacity(54 + raw.len());
            let file_size = (54 + raw.len()) as u32;
            bmp.extend_from_slice(b"BM");
            bmp.extend_from_slice(&file_size.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&54u32.to_le_bytes());
            bmp.extend_from_slice(&40u32.to_le_bytes());
            bmp.extend_from_slice(&w.to_le_bytes());
            bmp.extend_from_slice(&(-h).to_le_bytes());
            bmp.extend_from_slice(&1u16.to_le_bytes());
            bmp.extend_from_slice(&32u16.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            bmp.extend_from_slice(&2835i32.to_le_bytes());
            bmp.extend_from_slice(&2835i32.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(raw);
            let _ = std::fs::write(path, bmp);
            SelectObject(dc, old);
            let _ = DeleteObject(hbm);
            let _ = DeleteDC(dc);
        }
    };

    let dir = std::path::Path::new(out_dir);
    capture(assist_hwnd, &dir.join("assistant.bmp"));
    capture(prefs_hwnd, &dir.join("settings.bmp"));
    println!("saved snapshots to {}", dir.display());
    unsafe { PostQuitMessage(0); }
}

fn main() {
    // Remove current working directory from DLL search order (defense-in-depth against CWD DLL hijacking).
    unsafe {
        let empty = wide("");
        let _ = SetDllDirectoryW(PCWSTR(empty.as_ptr()));
    }

    let args: Vec<String> = std::env::args().collect();
    if run_cli(&args) {
        return;
    }

    // High-DPI awareness
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Single-instance guard
    let mtx_name = wide("Local\\io.write.app.SingleInstance");
    let _mutex = unsafe { CreateMutexW(None, false, PCWSTR(mtx_name.as_ptr())) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        log("another instance of write is already running; exiting");
        return;
    }

    // Seed settings.json on first launch if absent
    if !settings::file_path().exists() {
        settings::save(&settings::load_raw());
    }

    let cls = wide("WriteControllerWindowClass");
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(controller_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc); }
    let tb_msg = unsafe { RegisterWindowMessageW(PCWSTR(wide("TaskbarCreated").as_ptr())) };
    TASKBAR_CREATED_MSG.with(|m| m.set(tb_msg));

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            Default::default(),
            0, 0, 0, 0,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.0.is_null() {
        log("failed to create controller window");
        return;
    }
    MAIN_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);

    let (work_tx, work_rx) = channel();
    let state = Rc::new(RefCell::new(State {
        enabled: settings::load().enabled,
        target: None,
        last_text: String::new(),
        last_change: Instant::now(),
        alerts: Vec::new(),
        analysed_for: String::new(),
        pending_for: String::new(),
        overlay: Overlay::new(),
        marks: Vec::new(),
        last_app_id: None,
        last_app_name: String::new(),
        ignored: HashSet::new(),
        scope: None,
        remembered: None,
        work_tx,
        work_rx,
    }));
    STATE.with(|s| *s.borrow_mut() = Some(state));

    pill::init();
    statusbar::install(hwnd);

    unsafe {
        let hk1 = RegisterHotKey(hwnd, HOTKEY_OPEN, HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_NOREPEAT.0), b'G' as u32);
        let hk2 = RegisterHotKey(hwnd, HOTKEY_SEL, HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_NOREPEAT.0), VK_OEM_PERIOD.0 as u32);
        log(&format!("start win32 version={} hk_open={} hk_sel={}", env!("CARGO_PKG_VERSION"), hk1.is_ok(), hk2.is_ok()));
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        let _ = SetTimer(hwnd, TIMER_ID, POLL_MS, None);
    }

    let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hinst, 0).ok() };

    // Watchdog thread: re-arms poll timer if ticks pause unexpectedly.
    let hwnd_raw = hwnd.0 as isize;
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let last = LAST_TICK_MS.load(std::sync::atomic::Ordering::Relaxed);
        if last != 0 && now_ms().saturating_sub(last) >= 10_000 {
            main_thread(move || unsafe {
                let _ = SetTimer(HWND(hwnd_raw as *mut _), TIMER_ID, POLL_MS, None);
            });
        }
    });

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(h) = hook {
            let _ = UnhookWindowsHookEx(h);
        }
    }
    statusbar::remove();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_alerts_and_match_case_and_chunks() {
        let old = "Their is a eror here and a eror there.";
        let make = |loc, len| rules::Alert {
            location: loc,
            length: len,
            category: rules::Category::Correctness,
            title: String::new(),
            explanation: String::new(),
            replacements: vec![],
            covered: String::new(),
        };
        let mut alerts = vec![make(0, 5), make(11, 4), make(27, 4)];
        let new = "Their is a error here and a eror there.";
        shift_alerts(&mut alerts, old, new);
        assert_eq!(alerts.iter().map(|a| a.location).collect::<Vec<_>>(), vec![0, 28]);

        let mut a = make(0, 6);
        a.covered = "We was".into();
        a.replacements = vec!["we were".into()];
        match_case(&mut a);
        assert_eq!(a.replacements, vec!["We were"]);

        let text = "One. Two three.\nFour five six. Seven.";
        let parts = chunks_with_offsets(text, 6);
        assert_eq!(parts.iter().map(|(_, c)| *c).collect::<String>(), text);
    }
}
