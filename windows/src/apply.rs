//! Edit planning, context-based re-location (`apply_batch`), text comparison (`same_text`),
//! and Win32 multi-format clipboard save/restore + keyboard typing helpers.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_V,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub start: usize,
    pub expected: String,
    pub text: String,
}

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

#[derive(Clone, Debug)]
pub struct BatchOutcome {
    pub total: usize,
    pub applied: Vec<Edit>,
    pub failed: Vec<PlannedEdit>,
}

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

pub fn same_text(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.replace("\r\n", "\n")
            .chars()
            .map(norm_char)
            .collect::<Vec<_>>()
    };
    norm(a) == norm(b)
}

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
    if matches_at(hint) {
        let (_, l, r) = score_at(hint);
        if l == planned.left_ctx.len().min(hint) && l + r >= min_ctx {
            return Some(hint);
        }
    }
    let max_start = hi - expected.len();
    let mut best: Option<(usize, usize)> = None;
    for s in lo..=max_start {
        if !matches_at(s) {
            continue;
        }
        let (weighted, l, r) = score_at(s);
        if l + r < min_ctx {
            continue;
        }
        let better = match best {
            None => true,
            Some((bp, bs)) => weighted > bs || (weighted == bs && s.abs_diff(hint) < bp.abs_diff(hint)),
        };
        if better {
            best = Some((s, weighted));
        }
    }
    best.map(|(pos, _)| pos)
}

pub fn apply_batch<R, A>(
    original: &str,
    edits: &[Edit],
    scope: Option<(usize, usize)>,
    protected_from: Option<usize>,
    mut read_field: R,
    mut apply_one: A,
) -> BatchOutcome
where
    R: FnMut() -> String,
    A: FnMut(&str, usize, usize, &str) -> Result<(), String>,
{
    let planned = plan_edits(original, edits);
    let total = planned.len();
    let mut applied = Vec::new();
    let mut failed = Vec::new();
    if total == 0 {
        return BatchOutcome { total: 0, applied, failed };
    }
    let lo_bound = scope.map_or(0, |(lo, _)| lo);
    let mut hi_bound = scope.map_or(protected_from.unwrap_or(usize::MAX), |(_, hi)| hi);
    for p in planned.iter().rev() {
        let field = read_field();
        let units: Vec<u16> = field.encode_utf16().collect();
        let cur_hi = hi_bound.min(units.len());
        match locate_edit(&units, p, p.start, (lo_bound, cur_hi)) {
            Some(pos) => {
                let len = p.expected_len16();
                if apply_one(&field, pos, len, &p.text).is_ok() {
                    applied.push(Edit {
                        start: p.start,
                        expected: p.expected.clone(),
                        text: p.text.clone(),
                    });
                    hi_bound = pos;
                } else {
                    failed.push(p.clone());
                }
            }
            None => failed.push(p.clone()),
        }
    }
    failed.reverse();
    BatchOutcome { total, applied, failed }
}

/// Split text into `(utf16_offset, paragraph_text)` spans for Humanizer voice rewrites.
pub fn split_voice_paragraphs(text: &str, base_utf16: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    for raw in text.split('\n') {
        let trimmed = raw.trim_end_matches('\r');
        if !crate::fixall::is_blank_line(trimmed) {
            let lead = trimmed.len() - trimmed.trim_start().len();
            let body = trimmed.trim();
            if !body.is_empty() {
                let off = base_utf16 + crate::rules::utf16_offset(text, at + lead);
                out.push((off, body.to_string()));
            }
        }
        at += raw.len() + 1;
    }
    out
}

// ---------------------------------------------------------------- Clipboard + Keyboard helpers

pub struct SavedClipboard(Vec<(u32, Vec<u8>)>);

fn is_non_hglobal_format(fmt: u32) -> bool {
    matches!(fmt, 2 | 3 | 9 | 14 | 0x0080..=0x008E | 0x0300..=0x03FF)
}

fn open_clipboard_retry() -> bool {
    for _ in 0..20 {
        if unsafe { OpenClipboard(HWND::default()) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    false
}

pub fn save_clipboard() -> SavedClipboard {
    let mut items = Vec::new();
    if !open_clipboard_retry() {
        return SavedClipboard(items);
    }
    unsafe {
        let mut fmt = EnumClipboardFormats(0);
        while fmt != 0 {
            if !is_non_hglobal_format(fmt) {
                if let Ok(handle) = GetClipboardData(fmt) {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    if size > 0 && size <= 16 * 1024 * 1024 {
                        let ptr = GlobalLock(hmem);
                        if !ptr.is_null() {
                            let bytes = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
                            let _ = GlobalUnlock(hmem);
                            items.push((fmt, bytes));
                        }
                    }
                }
            }
            fmt = EnumClipboardFormats(fmt);
        }
        let _ = CloseClipboard();
    }
    SavedClipboard(items)
}

pub fn restore_clipboard(saved: &SavedClipboard) {
    if !open_clipboard_retry() {
        return;
    }
    unsafe {
        let _ = EmptyClipboard();
        for (fmt, bytes) in &saved.0 {
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                    let _ = GlobalUnlock(hmem);
                    if SetClipboardData(*fmt, HANDLE(hmem.0)).is_err() {
                        let _ = GlobalFree(hmem);
                    }
                } else {
                    let _ = GlobalFree(hmem);
                }
            }
        }
        let _ = CloseClipboard();
    }
}

pub fn set_clipboard_text(text: &str) -> bool {
    let u16s: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = u16s.len() * 2;
    if !open_clipboard_retry() {
        return false;
    }
    let ok = unsafe {
        let _ = EmptyClipboard();
        match GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            Ok(hmem) => {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(u16s.as_ptr() as *const u8, ptr as *mut u8, byte_len);
                    let _ = GlobalUnlock(hmem);
                    if SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hmem.0)).is_ok() {
                        true
                    } else {
                        let _ = GlobalFree(hmem);
                        false
                    }
                } else {
                    let _ = GlobalFree(hmem);
                    false
                }
            }
            Err(_) => false,
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    ok
}

pub fn wait_for_keys_up() {
    let vks = [VK_CONTROL.0, VK_SHIFT.0, VK_MENU.0, VK_LWIN.0, VK_RWIN.0];
    for _ in 0..40 {
        let any_down = vks
            .iter()
            .any(|&vk| unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 });
        if !any_down {
            return;
        }
        std::thread::sleep(Duration::from_millis(35));
    }
}

pub fn release_modifiers() {
    let vks = [
        VK_LCONTROL, VK_RCONTROL, VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN,
    ];
    let inputs: Vec<INPUT> = vks
        .iter()
        .map(|&vk| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        })
        .collect();
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn send_ctrl_v() {
    wait_for_keys_up();
    let mk = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let seq = [
        mk(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        mk(VK_V, KEYBD_EVENT_FLAGS(0)),
        mk(VK_V, KEYEVENTF_KEYUP),
        mk(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(&seq, std::mem::size_of::<INPUT>() as i32);
    }
    std::thread::sleep(Duration::from_millis(30));
    release_modifiers();
}

pub fn paste_preserving_clipboard(text: &str) {
    let saved = save_clipboard();
    if set_clipboard_text(text) {
        send_ctrl_v();
        std::thread::sleep(Duration::from_millis(300));
    }
    restore_clipboard(&saved);
}

#[allow(dead_code)]
pub fn type_unicode_text(text: &str) {
    wait_for_keys_up();
    let mut inputs = Vec::new();
    for u in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: u,
                    dwFlags: KEYEVENTF_UNICODE,
                    ..Default::default()
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: u,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_relocates_and_applies_edits() {
        let orig = "Their going too the store.";
        let edits = vec![
            Edit { start: 0, expected: "Their".into(), text: "They're".into() },
            Edit { start: 12, expected: "too".into(), text: "to".into() },
        ];
        let live = std::cell::RefCell::new(orig.to_string());
        let out = apply_batch(
            orig,
            &edits,
            None,
            None,
            || live.borrow().clone(),
            |_f, pos, len, t| {
                let mut u: Vec<u16> = live.borrow().encode_utf16().collect();
                u.splice(pos..pos + len, t.encode_utf16());
                *live.borrow_mut() = String::from_utf16_lossy(&u);
                Ok(())
            },
        );
        assert!(out.failed.is_empty());
        assert_eq!(out.applied.len(), 2);
        assert_eq!(&*live.borrow(), "They're going to the store.");
    }
}
