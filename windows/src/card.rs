//! Sleek modern Windows Assistant & Suggestion Card powered by Edge WebView2 (`wry`),
//! matching macOS `write`'s exact Grammarly-style design:
//! - "Review suggestions" header with count badge & green-outlined "Fix all" button
//! - 4-column colored category tabs (Correctness, Clarity, Engagement, Delivery)
//! - Expanded suggestion/bundle cards with pastel category dot, inline strikethrough + bold diff,
//!   green Accept pill, Dismiss, and Add to dictionary
//! - Collapsed rows for remaining suggestions, Undo banner, Fix all diff preview,
//!   Humanizer voice cards, Tone detector bars, Ask AI, Translate, and a 56px SVG icon rail.

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, HBRUSH, WHITE_BRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, IsWindowVisible, RegisterClassW, SetForegroundWindow,
    SetWindowPos, ShowWindow, SystemParametersInfoW, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    MA_NOACTIVATE, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CLOSE, WM_MOUSEACTIVATE, WM_SIZE,
    WNDCLASSW, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU,
};
use wry::WebView;

use crate::apply::{self, Edit};
use crate::fixall;
use crate::llm::{self, Action};
use crate::rules::{self, Alert, Category};
use crate::settings;
use crate::uia::TextTarget;
use crate::webui;

const ASSIST_W: i32 = 466;
const ASSIST_H: i32 = 720;
const HTML: &str = include_str!("ui/assistant.html");

#[derive(Clone, Serialize)]
struct DiffSeg {
    /// "eq" | "del" | "ins"
    k: &'static str,
    t: String,
}

#[derive(Clone, Serialize)]
struct GroupDto {
    severity: usize,
    category: String,
    title: String,
    preview: String,
    explanation: String,
    segments: Vec<DiffSeg>,
    fixable: bool,
    alts: Vec<String>,
    can_learn: bool,
}

#[derive(Clone, Serialize)]
struct RemainingDto {
    severity: usize,
    title: String,
    preview: String,
}

#[derive(Clone, Serialize)]
struct AdviceItemDto {
    title: String,
    reason: String,
    example: String,
}

#[derive(Clone, Serialize)]
struct ToneDto {
    emoji: String,
    label: String,
    score: f32,
}

#[derive(Clone, Serialize)]
struct VoiceCardDto {
    name: &'static str,
    desc: &'static str,
}

#[derive(Clone, Serialize)]
struct VoiceResultDto {
    label: String,
    note: String,
    segments: Vec<DiffSeg>,
}

#[derive(Clone)]
struct GroupAction {
    edits: Vec<Edit>,
    alts: Vec<Edit>,
    dismiss_keys: Vec<(String, String)>,
    learn_word: Option<String>,
    anchor: (usize, usize),
}

#[derive(Clone)]
enum View {
    Suggestions,
    Busy { message: String, rail: String },
    Error { message: String, rail: String },
    Preview { plan: fixall::Plan, original_field: String },
    Rewrite { title: String, text: String, sel_start: usize, expected: String, rail: String },
    Advice { title: String, items: Vec<AdviceItemDto>, rail: String },
    Tone { tones: Vec<ToneDto> },
    AskAi,
    Translate,
    Humanizer,
    VoiceResults { voice_name: String, items: Vec<(String, String, Edit)> },
}

struct Assistant {
    hwnd: HWND,
    webview: Option<WebView>,
    target: Option<TextTarget>,
    text: String,
    alerts: Vec<Alert>,
    scope: Option<(usize, usize)>,
    /// 0 = All, 1 = Correctness, 2 = Clarity, 3 = Engagement/Style, 4 = Delivery
    filter: usize,
    expanded: usize,
    view: View,
    group_actions: Vec<GroupAction>,
    undo_edits: Vec<Edit>,
    copy_text: String,
    is_floating: bool,
    active_range: Option<(usize, usize)>,
}

thread_local! {
    static ASSIST: RefCell<Option<Assistant>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn human_title(alert: &Alert) -> String {
    match alert.title.as_str() {
        "Spelling" => "Correct your spelling".into(),
        "Grammar and spelling" => "Correct your grammar".into(),
        "Commonly confused word" => "Correct the word choice".into(),
        "Article" => "Use the right article".into(),
        "Repeated word" => "Remove the repeated word".into(),
        t => t.to_string(),
    }
}

fn in_filter(a: &Alert, filter: usize) -> bool {
    match filter {
        0 => true,
        1 => a.category == Category::Correctness,
        2 => a.category == Category::Clarity,
        3 => matches!(a.category, Category::Engagement | Category::Style),
        4 => a.category == Category::Delivery,
        _ => true,
    }
}

fn clip_str(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if out.chars().count() < s.chars().count() {
        out.push('…');
    }
    out
}

fn build_hunk_segments(base: &str, hunks: &[fixall::Hunk], max_chars: usize) -> Vec<DiffSeg> {
    let units: Vec<u16> = base.encode_utf16().collect();
    let mut sorted: Vec<&fixall::Hunk> = hunks.iter().collect();
    sorted.sort_by_key(|h| h.start);
    let mut segs: Vec<DiffSeg> = Vec::new();
    let mut cursor = 0usize;
    let mut budget = max_chars;

    let push_seg = |segs: &mut Vec<DiffSeg>, budget: &mut usize, k: &'static str, s: String| {
        if s.is_empty() || *budget == 0 {
            return;
        }
        let clipped = clip_str(&s, *budget);
        *budget = budget.saturating_sub(clipped.chars().count());
        segs.push(DiffSeg { k, t: clipped });
    };

    for h in sorted {
        let start = h.start.min(units.len());
        let end = (start + h.old.encode_utf16().count()).min(units.len());
        if start > cursor {
            push_seg(&mut segs, &mut budget, "eq", String::from_utf16_lossy(&units[cursor..start]));
        }
        if !h.old.is_empty() {
            push_seg(&mut segs, &mut budget, "del", h.old.clone());
        }
        if !h.old.is_empty() && !h.new.is_empty() && !h.old.ends_with(' ') && !h.new.starts_with(' ') {
            push_seg(&mut segs, &mut budget, "eq", " ".into());
        }
        if !h.new.is_empty() {
            push_seg(&mut segs, &mut budget, "ins", h.new.clone());
        }
        cursor = end.max(cursor);
    }
    if cursor < units.len() {
        push_seg(&mut segs, &mut budget, "eq", String::from_utf16_lossy(&units[cursor..]));
    }
    segs
}

fn build_sentence_segments(context: &str, alert: &Alert) -> Vec<DiffSeg> {
    if alert.covered.contains('\n') && !alert.replacements.is_empty() {
        let fix = &alert.replacements[0];
        return build_hunk_segments(&alert.covered, &fixall::diff(&alert.covered, fix), 1200);
    }
    let (lo, hi) = fixall::sentence_range(context, alert.location);
    let units: Vec<u16> = context.encode_utf16().collect();
    if lo <= alert.location && alert.location + alert.length <= hi && hi <= units.len() && hi - lo <= 420 {
        let sentence = String::from_utf16_lossy(&units[lo..hi]);
        let replacement = alert
            .replacements
            .first()
            .filter(|_| fixall::fixable(alert))
            .cloned()
            .unwrap_or_default();
        if !replacement.is_empty() || fixall::fixable(alert) {
            let hunk = fixall::Hunk {
                start: alert.location - lo,
                old: alert.covered.clone(),
                new: replacement,
            };
            return build_hunk_segments(&sentence, &[hunk], 600);
        }
        // Non-auto-fixable (e.g. Style / Unclear): show covered phrase highlighted
        let rel = alert.location - lo;
        let end = (rel + alert.length).min(units[lo..hi].len());
        let mut segs = Vec::new();
        if rel > 0 {
            segs.push(DiffSeg { k: "eq", t: String::from_utf16_lossy(&units[lo..lo + rel]) });
        }
        segs.push(DiffSeg { k: "ins", t: alert.covered.clone() });
        if lo + end < hi {
            segs.push(DiffSeg { k: "eq", t: String::from_utf16_lossy(&units[lo + end..hi]) });
        }
        return segs;
    }
    let mut segs = vec![DiffSeg { k: "del", t: alert.covered.clone() }];
    if let Some(fix) = alert.replacements.first().filter(|_| fixall::fixable(alert)) {
        if !fix.is_empty() {
            segs.push(DiffSeg { k: "eq", t: " ".into() });
            segs.push(DiffSeg { k: "ins", t: fix.clone() });
        }
    }
    segs
}

fn build_state_json(a: &mut Assistant) -> serde_json::Value {
    match a.view.clone() {
        View::Suggestions => {
            let counts = [
                a.alerts.iter().filter(|al| in_filter(al, 1)).count(),
                a.alerts.iter().filter(|al| in_filter(al, 2)).count(),
                a.alerts.iter().filter(|al| in_filter(al, 3)).count(),
                a.alerts.iter().filter(|al| in_filter(al, 4)).count(),
            ];
            let shown: Vec<Alert> = a
                .alerts
                .iter()
                .filter(|al| in_filter(al, a.filter))
                .cloned()
                .collect();
            let bundle_idxs = fixall::bundles(&a.text, &shown);
            if a.expanded >= bundle_idxs.len() {
                a.expanded = bundle_idxs.len().saturating_sub(1);
            }

            let mut groups_dto = Vec::with_capacity(bundle_idxs.len());
            let mut actions = Vec::with_capacity(bundle_idxs.len());
            let units: Vec<u16> = a.text.encode_utf16().collect();

            for g in &bundle_idxs {
                let members: Vec<&Alert> = g.iter().map(|&i| &shown[i]).collect();
                if members.len() == 1 {
                    let al = members[0];
                    let fixable = fixall::fixable(al);
                    let edits = if fixable {
                        vec![Edit {
                            start: al.location,
                            expected: al.covered.clone(),
                            text: al.replacements[0].clone(),
                        }]
                    } else {
                        vec![]
                    };
                    let alts_edits: Vec<Edit> = if fixable {
                        al.replacements
                            .iter()
                            .skip(1)
                            .take(2)
                            .map(|r| Edit {
                                start: al.location,
                                expected: al.covered.clone(),
                                text: r.clone(),
                            })
                            .collect()
                    } else {
                        vec![]
                    };
                    let alts_labels: Vec<String> = alts_edits.iter().map(|e| e.text.clone()).collect();
                    let mut preview = clip_str(&al.covered, 60);
                    if preview.trim().is_empty() {
                        preview = "(spacing)".into();
                    }
                    groups_dto.push(GroupDto {
                        severity: al.category.severity(),
                        category: al.category.label().to_string(),
                        title: human_title(al),
                        preview,
                        explanation: al.explanation.clone(),
                        segments: build_sentence_segments(&a.text, al),
                        fixable,
                        alts: alts_labels,
                        can_learn: al.title == "Spelling",
                    });
                    actions.push(GroupAction {
                        edits,
                        alts: alts_edits,
                        dismiss_keys: vec![(al.covered.clone(), al.title.clone())],
                        learn_word: (al.title == "Spelling").then(|| al.covered.clone()),
                        anchor: (al.location, al.length),
                    });
                } else {
                    let (lo, hi) = fixall::sentence_range(&a.text, members[0].location);
                    let sentence = String::from_utf16_lossy(&units[lo.min(units.len())..hi.min(units.len())]);
                    let hunks: Vec<fixall::Hunk> = members
                        .iter()
                        .map(|m| fixall::Hunk {
                            start: m.location.saturating_sub(lo),
                            old: m.covered.clone(),
                            new: m.replacements[0].clone(),
                        })
                        .collect();
                    let edits: Vec<Edit> = members
                        .iter()
                        .map(|m| Edit {
                            start: m.location,
                            expected: m.covered.clone(),
                            text: m.replacements[0].clone(),
                        })
                        .collect();
                    let keys: Vec<(String, String)> = members
                        .iter()
                        .map(|m| (m.covered.clone(), m.title.clone()))
                        .collect();
                    groups_dto.push(GroupDto {
                        severity: Category::Correctness.severity(),
                        category: "Correctness".into(),
                        title: "Correct the sentence".into(),
                        preview: clip_str(&sentence, 64),
                        explanation: format!("Apply all {} corrections in this sentence.", members.len()),
                        segments: build_hunk_segments(&sentence, &hunks, 1000),
                        fixable: true,
                        alts: vec![],
                        can_learn: false,
                    });
                    actions.push(GroupAction {
                        edits,
                        alts: vec![],
                        dismiss_keys: keys,
                        learn_word: None,
                        anchor: (members[0].location, members[0].length),
                    });
                }
            }

            a.active_range = actions.get(a.expanded).map(|ga| ga.anchor);
            a.group_actions = actions;

            let fixable_count = a.alerts.iter().filter(|al| fixall::fixable(al)).count();
            let word_count = a.text.split_whitespace().count();
            let quality_score: Option<u32> = if word_count == 0 {
                None
            } else {
                let penalty = (a.alerts.len() as u32).saturating_mul(10).min(78);
                Some(100u32.saturating_sub(penalty))
            };
            serde_json::json!({
                "kind": "suggestions",
                "active_rail": "suggestions",
                "has_target": a.target.is_some() || !a.text.is_empty(),
                "scoped": a.scope.is_some(),
                "total": a.alerts.len(),
                "fixable": fixable_count,
                "word_count": word_count,
                "quality_score": quality_score,
                "can_undo": !a.undo_edits.is_empty(),
                "filter": a.filter,
                "counts": counts,
                "expanded": a.expanded,
                "groups": groups_dto,
            })
        }
        View::Busy { message, rail } => serde_json::json!({
            "kind": "busy",
            "active_rail": rail,
            "message": message,
        }),
        View::Error { message, rail } => serde_json::json!({
            "kind": "error",
            "active_rail": rail,
            "message": message,
        }),
        View::Preview { plan, original_field } => {
            let (lo16, hi16) = crate::work_range(&original_field, a.scope);
            let lo_b = rules::byte_index(&original_field, lo16);
            let hi_b = rules::byte_index(&original_field, hi16);
            let slice = &original_field[lo_b..hi_b];
            let rel_hunks: Vec<fixall::Hunk> = plan
                .hunks
                .iter()
                .filter(|h| h.start >= lo16)
                .map(|h| fixall::Hunk {
                    start: h.start - lo16,
                    old: h.old.clone(),
                    new: h.new.clone(),
                })
                .collect();
            let segments = build_hunk_segments(slice, &rel_hunks, 6000);
            let remaining: Vec<RemainingDto> = plan
                .remaining
                .iter()
                .take(8)
                .map(|al| {
                    let mut w = clip_str(&al.covered, 50);
                    if w.trim().is_empty() {
                        w = "(spacing)".into();
                    }
                    RemainingDto {
                        severity: al.category.severity(),
                        title: human_title(al),
                        preview: w,
                    }
                })
                .collect();
            serde_json::json!({
                "kind": "preview",
                "active_rail": "suggestions",
                "change_count": plan.hunks.len(),
                "segments": segments,
                "remaining": remaining,
            })
        }
        View::Rewrite { title, text, rail, .. } => {
            a.copy_text = text.clone();
            serde_json::json!({
                "kind": "rewrite",
                "active_rail": rail,
                "title": title,
                "text": text,
            })
        }
        View::Advice { title, items, rail } => {
            a.copy_text = items
                .iter()
                .map(|i| format!("{}: {}", i.title, i.reason))
                .collect::<Vec<_>>()
                .join("\n\n");
            serde_json::json!({
                "kind": "advice",
                "active_rail": rail,
                "title": title,
                "items": items,
            })
        }
        View::Tone { tones } => serde_json::json!({
            "kind": "tone",
            "active_rail": "tone",
            "tones": tones,
        }),
        View::AskAi => serde_json::json!({
            "kind": "ask",
            "active_rail": "ask",
            "scoped": a.scope.is_some(),
        }),
        View::Translate => serde_json::json!({
            "kind": "translate",
            "active_rail": "translate",
            "scoped": a.scope.is_some(),
        }),
        View::Humanizer => {
            let voices: Vec<VoiceCardDto> = llm::VOICES
                .iter()
                .map(|(name, desc, _)| VoiceCardDto { name, desc })
                .collect();
            serde_json::json!({
                "kind": "humanizer",
                "active_rail": "humanizer",
                "scoped": a.scope.is_some(),
                "voices": voices,
            })
        }
        View::VoiceResults { voice_name, items } => {
            let dtos: Vec<VoiceResultDto> = items
                .iter()
                .map(|(label, note, ed)| {
                    let hunks = fixall::diff(&ed.expected, &ed.text);
                    VoiceResultDto {
                        label: label.clone(),
                        note: note.clone(),
                        segments: build_hunk_segments(&ed.expected, &hunks, 4000),
                    }
                })
                .collect();
            serde_json::json!({
                "kind": "voice_results",
                "active_rail": "humanizer",
                "voice_name": voice_name,
                "items": dtos,
            })
        }
    }
}

fn render() {
    ASSIST.with(|slot| {
        let mut g = slot.borrow_mut();
        let Some(a) = g.as_mut() else { return };
        let payload = build_state_json(a);
        if let Some(wv) = a.webview.as_ref() {
            webui::push_state(wv, &payload);
        }
    });
}

fn work_slice(text: &str, scope: Option<(usize, usize)>) -> (usize, String) {
    let (lo16, hi16) = crate::work_range(text, scope);
    let a = rules::byte_index(text, lo16);
    let b = rules::byte_index(text, hi16);
    (lo16, text[a..b].to_string())
}

fn start_fix_all() {
    let snap = ASSIST.with(|s| {
        let mut g = s.borrow_mut();
        let a = g.as_mut()?;
        let text = a.text.clone();
        let range = crate::work_range(&text, a.scope);
        let alerts = a.alerts.clone();
        let what = if a.scope.is_some() { "selected text" } else { "your text" };
        a.view = View::Busy {
            message: format!("Checking {what} and preparing a preview of every change…"),
            rail: "suggestions".into(),
        };
        Some((text, range, alerts))
    });
    render();
    let Some((text, range, alerts)) = snap else { return };
    let ignored = crate::current_state()
        .map(|s| s.borrow().ignored.clone())
        .unwrap_or_default();
    std::thread::spawn(move || {
        let orig_len = text.encode_utf16().count();
        let first = if alerts.is_empty() {
            crate::full_alerts_in_range(&text, range, &ignored)
        } else {
            alerts
        };
        let plan = fixall::plan(&text, range, first, 4, &mut |t| {
            let delta = t.encode_utf16().count() as i64 - orig_len as i64;
            let cur_hi = ((range.1 as i64 + delta).max(range.0 as i64) as usize).min(t.encode_utf16().count());
            crate::full_alerts_in_range(t, (range.0, cur_hi), &ignored)
        });
        crate::main_thread(move || {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.view = View::Preview { plan, original_field: text };
                }
            });
            render();
        });
    });
}

fn run_model(action: Action, extra: String, rail_id: String) {
    let cfg = settings::load();
    if !cfg.ai_ready() {
        let reason = cfg.not_ready_reason(action.label());
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.view = View::Error { message: reason, rail: rail_id.clone() };
            }
        });
        render();
        return;
    }
    let snap = ASSIST.with(|s| {
        let mut g = s.borrow_mut();
        let a = g.as_mut()?;
        let (start16, slice) = work_slice(&a.text, a.scope);
        a.view = View::Busy {
            message: format!("Running {}…", action.label()),
            rail: rail_id.clone(),
        };
        Some((start16, slice))
    });
    render();
    let Some((start16, slice)) = snap else { return };
    if slice.trim().is_empty() {
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.view = View::Error { message: "No text found to process.".into(), rail: rail_id };
            }
        });
        render();
        return;
    }
    std::thread::spawn(move || {
        let res = llm::run_with(&cfg, action, &slice, "", &extra);
        crate::main_thread(move || {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.view = match res {
                        Ok(out) => {
                            if let Some(repl) = out.replacement {
                                View::Rewrite {
                                    title: action.label().to_string(),
                                    text: repl,
                                    sel_start: start16,
                                    expected: slice,
                                    rail: rail_id,
                                }
                            } else {
                                let items = out
                                    .items
                                    .into_iter()
                                    .map(|it| AdviceItemDto { title: it.title, reason: it.reason, example: it.example })
                                    .collect();
                                View::Advice {
                                    title: action.label().to_string(),
                                    items,
                                    rail: rail_id,
                                }
                            }
                        }
                        Err(e) => View::Error { message: e, rail: rail_id },
                    };
                }
            });
            render();
        });
    });
}

fn run_tone() {
    let cfg = settings::load();
    if !cfg.ai_ready() {
        let reason = cfg.not_ready_reason("Tone detector");
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.view = View::Error { message: reason, rail: "tone".into() };
            }
        });
        render();
        return;
    }
    let slice = ASSIST.with(|s| {
        let mut g = s.borrow_mut();
        let a = g.as_mut()?;
        let (_, sl) = work_slice(&a.text, a.scope);
        a.view = View::Busy { message: "Detecting tone…".into(), rail: "tone".into() };
        Some(sl)
    });
    render();
    let Some(slice) = slice else { return };
    std::thread::spawn(move || {
        let res = llm::detect_tone(&cfg, &slice);
        crate::main_thread(move || {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.view = match res {
                        Ok(tones) => View::Tone {
                            tones: tones
                                .into_iter()
                                .map(|t| ToneDto { emoji: t.emoji, label: t.label, score: t.score })
                                .collect(),
                        },
                        Err(e) => View::Error { message: e, rail: "tone".into() },
                    };
                }
            });
            render();
        });
    });
}

fn run_voice(idx: Option<usize>, custom_style: Option<String>) {
    let cfg = settings::load();
    if !cfg.ai_ready() {
        let reason = cfg.not_ready_reason("Humanizer");
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.view = View::Error { message: reason, rail: "humanizer".into() };
            }
        });
        render();
        return;
    }
    let (voice_name, style, start16, slice) = ASSIST.with(|s| {
        let mut g = s.borrow_mut();
        let Some(a) = g.as_mut() else {
            return (String::new(), String::new(), 0, String::new());
        };
        let (vname, style) = match idx {
            Some(i) if i < llm::VOICES.len() => (llm::VOICES[i].0.to_string(), llm::VOICES[i].2.to_string()),
            _ => {
                let c = custom_style.unwrap_or_default().trim().to_string();
                ("Custom voice".to_string(), if c.is_empty() { "Clear and natural".into() } else { c })
            }
        };
        let (st, sl) = work_slice(&a.text, a.scope);
        a.view = View::Busy {
            message: format!("Rewriting with {vname}…"),
            rail: "humanizer".into(),
        };
        (vname, style, st, sl)
    });
    render();
    let paras = apply::split_voice_paragraphs(&slice, start16);
    if paras.is_empty() {
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.view = View::Error { message: "No paragraphs found to rewrite.".into(), rail: "humanizer".into() };
            }
        });
        render();
        return;
    }
    std::thread::spawn(move || {
        let texts: Vec<String> = paras.iter().map(|(_, p)| p.clone()).collect();
        let res = llm::voice_rewrite(&cfg, &style, &texts);
        crate::main_thread(move || {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.view = match res {
                        Ok(edits) => {
                            let items = edits
                                .into_iter()
                                .filter_map(|e| {
                                    let (off, orig) = paras.get(e.index)?;
                                    Some((
                                        e.label,
                                        e.note,
                                        Edit { start: *off, expected: orig.clone(), text: e.rewrite },
                                    ))
                                })
                                .collect();
                            View::VoiceResults { voice_name, items }
                        }
                        Err(e) => View::Error { message: e, rail: "humanizer".into() },
                    };
                }
            });
            render();
        });
    });
}

fn apply_edits_and_refresh(edits: Vec<Edit>, scope_override: Option<(usize, usize)>) {
    let data = ASSIST.with(|s| {
        let a = s.borrow();
        let a = a.as_ref()?;
        Some((a.target.clone()?, a.text.clone(), scope_override.or(a.scope)))
    });
    let Some((target, orig, scope)) = data else { return };
    let protected = scope
        .is_none()
        .then(|| crate::mail::protected_from(&orig).map(|b| rules::utf16_offset(&orig, b)))
        .flatten();
    let outcome = target.apply_edits(&orig, &edits, scope.map(|(lo, len)| (lo, lo + len)), protected);
    if !outcome.applied.is_empty() {
        let undo: Vec<Edit> = outcome
            .applied
            .iter()
            .map(|e| Edit {
                start: e.start,
                expected: e.text.clone(),
                text: e.expected.clone(),
            })
            .collect();
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.undo_edits = undo;
                a.view = View::Suggestions;
                if let Some(now) = target.text() {
                    a.text = now;
                }
            }
        });
        crate::with_state(|st| st.invalidate());
        crate::tick_now();
    } else if !outcome.failed.is_empty() {
        ASSIST.with(|s| {
            if let Some(a) = s.borrow_mut().as_mut() {
                a.view = View::Error {
                    message: "Could not apply change directly in this app. Use Copy instead.".into(),
                    rail: "suggestions".into(),
                };
            }
        });
    }
    render();
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum IpcMsg {
    Ready,
    Close,
    FocusWindow,
    Back,
    FixAll,
    Undo,
    Copy,
    Tab { filter: usize },
    Expand { index: usize },
    AcceptGroup { index: usize },
    AcceptAlt { group: usize, alt: usize },
    DismissGroup { index: usize },
    LearnGroup { index: usize },
    ApplyPlan,
    ApplyRewrite,
    Rail { id: String },
    RunAsk { prompt: String },
    RunTranslate { language: String },
    RunVoice { index: usize },
    RunVoiceCustom { style: String },
    AcceptVoice { index: usize },
    DismissVoice { index: usize },
    AcceptAllVoices,
}

fn handle_ipc(raw: String) {
    let Ok(msg) = serde_json::from_str::<IpcMsg>(&raw) else {
        return;
    };
    match msg {
        IpcMsg::Ready => render(),
        IpcMsg::Close => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.is_floating = false;
                    a.active_range = None;
                    unsafe {
                        let _ = ShowWindow(a.hwnd, SW_HIDE);
                    }
                }
            });
        }
        IpcMsg::FocusWindow => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow().as_ref() {
                    unsafe {
                        let _ = SetForegroundWindow(a.hwnd);
                    }
                }
            });
        }
        IpcMsg::Back => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.view = View::Suggestions;
                }
            });
            render();
        }
        IpcMsg::FixAll => start_fix_all(),
        IpcMsg::Undo => {
            let undo = ASSIST.with(|s| {
                s.borrow_mut()
                    .as_mut()
                    .map(|a| std::mem::take(&mut a.undo_edits))
                    .unwrap_or_default()
            });
            if !undo.is_empty() {
                apply_edits_and_refresh(undo, None);
            }
        }
        IpcMsg::Copy => {
            let txt = ASSIST.with(|s| s.borrow().as_ref().map(|a| a.copy_text.clone()).unwrap_or_default());
            if !txt.is_empty() {
                let _ = apply::set_clipboard_text(&txt);
            }
        }
        IpcMsg::Tab { filter } => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.filter = if filter == 0 || a.filter == filter { 0 } else { filter };
                    a.expanded = 0;
                }
            });
            render();
        }
        IpcMsg::Expand { index } => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.expanded = index;
                }
            });
            render();
        }
        IpcMsg::AcceptGroup { index } => {
            let edits = ASSIST.with(|s| {
                let a = s.borrow();
                let a = a.as_ref()?;
                a.group_actions.get(index).map(|ga| ga.edits.clone())
            });
            if let Some(es) = edits {
                if !es.is_empty() {
                    apply_edits_and_refresh(es, None);
                }
            }
        }
        IpcMsg::AcceptAlt { group, alt } => {
            let edit = ASSIST.with(|s| {
                let a = s.borrow();
                let a = a.as_ref()?;
                a.group_actions.get(group)?.alts.get(alt).cloned()
            });
            if let Some(e) = edit {
                apply_edits_and_refresh(vec![e], None);
            }
        }
        IpcMsg::DismissGroup { index } | IpcMsg::LearnGroup { index } => {
            let learn = matches!(msg, IpcMsg::LearnGroup { .. });
            let info = ASSIST.with(|s| {
                let mut g = s.borrow_mut();
                let a = g.as_mut()?;
                let ga = a.group_actions.get(index)?.clone();
                for (cov, tit) in &ga.dismiss_keys {
                    a.alerts.retain(|al| !(al.covered == *cov && al.title == *tit));
                }
                Some(ga)
            });
            if let Some(ga) = info {
                if learn {
                    if let Some(w) = &ga.learn_word {
                        rules::learn_word(w);
                    }
                }
                crate::with_state(|st| {
                    for (cov, tit) in &ga.dismiss_keys {
                        st.ignored.insert((cov.clone(), tit.clone()));
                        st.alerts.retain(|al| !(al.covered == *cov && al.title == *tit));
                    }
                });
                render();
            }
        }
        IpcMsg::ApplyPlan => {
            let edits = ASSIST.with(|s| {
                let a = s.borrow();
                let a = a.as_ref()?;
                if let View::Preview { plan, .. } = &a.view {
                    Some(
                        plan.hunks
                            .iter()
                            .map(|h| Edit { start: h.start, expected: h.old.clone(), text: h.new.clone() })
                            .collect::<Vec<_>>(),
                    )
                } else {
                    None
                }
            });
            if let Some(es) = edits {
                apply_edits_and_refresh(es, None);
            }
        }
        IpcMsg::ApplyRewrite => {
            let edit = ASSIST.with(|s| {
                let a = s.borrow();
                let a = a.as_ref()?;
                if let View::Rewrite { text, sel_start, expected, .. } = &a.view {
                    Some(Edit { start: *sel_start, expected: expected.clone(), text: text.clone() })
                } else {
                    None
                }
            });
            if let Some(e) = edit {
                apply_edits_and_refresh(vec![e], None);
            }
        }
        IpcMsg::Rail { id } => match id.as_str() {
            "suggestions" => {
                ASSIST.with(|s| if let Some(a) = s.borrow_mut().as_mut() { a.view = View::Suggestions; });
                render();
            }
            "ask" => {
                ASSIST.with(|s| if let Some(a) = s.borrow_mut().as_mut() { a.view = View::AskAi; });
                render();
            }
            "translate" => {
                ASSIST.with(|s| if let Some(a) = s.borrow_mut().as_mut() { a.view = View::Translate; });
                render();
            }
            "humanizer" => {
                ASSIST.with(|s| if let Some(a) = s.borrow_mut().as_mut() { a.view = View::Humanizer; });
                render();
            }
            "tone" => run_tone(),
            "paraphrase" => run_model(Action::Paraphrase, String::new(), id),
            "explain" => run_model(Action::Explain, String::new(), id),
            "summarize" => run_model(Action::Summarize, String::new(), id),
            "expand" => run_model(Action::Expand, String::new(), id),
            "improve" => run_model(Action::Rewrite, String::new(), id),
            "professional" => run_model(Action::Professional, String::new(), id),
            "confident" => run_model(Action::Confident, String::new(), id),
            "friendly" => run_model(Action::Friendly, String::new(), id),
            "diplomatic" => run_model(Action::Diplomatic, String::new(), id),
            "formal" => run_model(Action::Formal, String::new(), id),
            "casual" => run_model(Action::Casual, String::new(), id),
            "concise" => run_model(Action::Concise, String::new(), id),
            "ideas" => run_model(Action::Ideas, String::new(), id),
            "review" => run_model(Action::Review, String::new(), id),
            _ => {}
        },
        IpcMsg::RunAsk { prompt } => run_model(Action::Custom, prompt, "ask".into()),
        IpcMsg::RunTranslate { language } => run_model(Action::Translate, language, "translate".into()),
        IpcMsg::RunVoice { index } => run_voice(Some(index), None),
        IpcMsg::RunVoiceCustom { style } => run_voice(None, Some(style)),
        IpcMsg::AcceptVoice { index } => {
            let edit = ASSIST.with(|s| {
                let mut g = s.borrow_mut();
                let a = g.as_mut()?;
                if let View::VoiceResults { items, .. } = &mut a.view {
                    if index < items.len() {
                        return Some(items.remove(index).2);
                    }
                }
                None
            });
            if let Some(e) = edit {
                apply_edits_and_refresh(vec![e], None);
            }
        }
        IpcMsg::DismissVoice { index } => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    if let View::VoiceResults { items, .. } = &mut a.view {
                        if index < items.len() {
                            items.remove(index);
                        }
                    }
                }
            });
            render();
        }
        IpcMsg::AcceptAllVoices => {
            let edits = ASSIST.with(|s| {
                let a = s.borrow();
                let a = a.as_ref()?;
                if let View::VoiceResults { items, .. } = &a.view {
                    Some(items.iter().map(|(_, _, e)| e.clone()).collect::<Vec<_>>())
                } else {
                    None
                }
            });
            if let Some(es) = edits {
                apply_edits_and_refresh(es, None);
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SIZE => {
            ASSIST.with(|s| {
                if let Some(a) = s.borrow().as_ref() {
                    if let Some(wv) = a.webview.as_ref() {
                        webui::resize_webview(wv, hwnd);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_CLOSE => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            ASSIST.with(|s| {
                if let Some(a) = s.borrow_mut().as_mut() {
                    a.is_floating = false;
                    a.active_range = None;
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn ensure_window() -> HWND {
    ASSIST.with(|slot| {
        if let Some(a) = slot.borrow().as_ref() {
            return a.hwnd;
        }
        let cls = wide("WriteAssistantWindowClass");
        let title = wide("write");
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hbrBackground: HBRUSH(unsafe { GetStockObject(WHITE_BRUSH) }.0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let mut wa = RECT { left: 0, top: 0, right: 1280, bottom: 800 };
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut wa as *mut RECT as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        let x = (wa.right - ASSIST_W - 14).max(wa.left);
        let y = (wa.top + ((wa.bottom - wa.top - ASSIST_H) / 2).max(12)).max(wa.top);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                x,
                y,
                ASSIST_W,
                ASSIST_H,
                HWND::default(),
                None,
                hinst,
                None,
            )
            .unwrap_or_default()
        };
        webui::apply_modern_chrome(hwnd);
        let webview = match webui::create_webview(hwnd, HTML, false, |body| {
            crate::main_thread(move || handle_ipc(body));
        }) {
            Ok(wv) => Some(wv),
            Err(e) => {
                crate::log(&format!("assistant webview error: {e}"));
                None
            }
        };
        *slot.borrow_mut() = Some(Assistant {
            hwnd,
            webview,
            target: None,
            text: String::new(),
            alerts: Vec::new(),
            scope: None,
            filter: 0,
            expanded: 0,
            view: View::Suggestions,
            group_actions: Vec::new(),
            undo_edits: Vec::new(),
            copy_text: String::new(),
            is_floating: false,
            active_range: None,
        });
        hwnd
    })
}

fn load_from_state(focus_alert: Option<usize>, floating: bool) {
    let hwnd = ensure_window();
    if hwnd.0.is_null() {
        return;
    }
    let snap = crate::current_state().map(|st| {
        let s = st.borrow();
        if let Some(t) = s.target.clone() {
            let scoped = crate::in_scope(&s.alerts, s.scope);
            (Some(t), s.last_text.clone(), scoped, s.scope)
        } else if let Some((t, txt, al)) = s.remembered.clone() {
            (Some(t), txt, al, None)
        } else {
            (None, String::new(), Vec::new(), None)
        }
    });
    ASSIST.with(|slot| {
        if let Some(a) = slot.borrow_mut().as_mut() {
            if let Some((t, txt, al, sc)) = snap {
                a.target = t;
                a.text = txt;
                a.alerts = al;
                a.scope = sc;
            }
            a.filter = 0;
            a.expanded = focus_alert.unwrap_or(0);
            a.view = View::Suggestions;
            a.is_floating = floating;
        }
    });
    render();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
    }
}

pub fn open_current() {
    load_from_state(None, false);
}

pub fn open_selection() {
    load_from_state(None, true);
}

pub fn open_alert(index: usize) {
    load_from_state(Some(index), true);
}

#[allow(dead_code)]
pub fn close_if_open() {
    ASSIST.with(|s| {
        if let Some(a) = s.borrow_mut().as_mut() {
            if a.is_floating {
                a.is_floating = false;
                a.active_range = None;
                unsafe {
                    let _ = ShowWindow(a.hwnd, SW_HIDE);
                }
            }
        }
    });
}

pub fn is_floating_open() -> bool {
    ASSIST.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|a| a.is_floating && unsafe { IsWindowVisible(a.hwnd).as_bool() })
    })
}

pub fn active_range() -> Option<(usize, usize)> {
    ASSIST.with(|s| {
        s.borrow()
            .as_ref()
            .and_then(|a| unsafe { IsWindowVisible(a.hwnd).as_bool() }.then_some(a.active_range).flatten())
    })
}

pub fn assistant_sync(text: &str, alerts: &[Alert], scope: Option<(usize, usize)>) {
    let visible = ASSIST.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|a| unsafe { IsWindowVisible(a.hwnd).as_bool() })
    });
    if !visible {
        return;
    }
    let should_render = ASSIST.with(|s| {
        let mut g = s.borrow_mut();
        let Some(a) = g.as_mut() else { return false };
        if !matches!(a.view, View::Suggestions) {
            return false;
        }
        a.text = text.to_string();
        a.alerts = alerts.to_vec();
        a.scope = scope;
        if let Some(st) = crate::current_state() {
            if let Some(t) = st.borrow().target.clone() {
                a.target = Some(t);
            }
        }
        true
    });
    if should_render {
        render();
    }
}

/// Populate the Assistant window with sample suggestions and return its HWND (used by `--ui-snapshot`
/// visual verification so the rendered WebView2 UI can be inspected without stealing focus).
pub fn open_demo_for_snapshot() -> HWND {
    let hwnd = ensure_window();
    let sample = "So you shall work on correcting now. Their going too the store becuase we was late.";
    let alerts = rules::analyze(sample);
    ASSIST.with(|slot| {
        if let Some(a) = slot.borrow_mut().as_mut() {
            a.text = sample.to_string();
            a.alerts = alerts;
            a.scope = None;
            a.filter = 0;
            a.expanded = 0;
            a.view = View::Suggestions;
        }
    });
    render();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    hwnd
}
