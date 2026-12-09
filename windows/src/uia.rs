//! Windows Accessibility bridge: UI Automation (`IUIAutomation` TextPattern / ValuePattern)
//! plus direct Win32 Edit / RichEdit support for fast, zero-focus-stealing reads and edits.
//!
//! Skips terminal/console apps and never reads password fields.

use std::time::Duration;

use windows::core::{BSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationValuePattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
    TextUnit_Character, TreeScope_Subtree, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Controls::{EM_GETSEL, EM_POSFROMCHAR, EM_REPLACESEL, EM_SETSEL};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindow, IsWindowVisible, SendMessageW, SetForegroundWindow, ES_PASSWORD, ES_READONLY,
    GUITHREADINFO, GWL_STYLE, WM_GETTEXT, WM_GETTEXTLENGTH,
};

use crate::apply::{self, BatchOutcome, Edit};

/// Terminal / console apps that are not prose surfaces.
pub const SKIP_APPS: [&str; 8] = [
    "windowsterminal.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "conhost.exe",
    "mintty.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
];

#[derive(Clone)]
pub enum Backend {
    /// Direct Win32 Edit / RichEdit control (works even on background/hidden windows).
    Win32Edit { hwnd: isize },
    /// UI Automation element (Notepad Win11, Word, Outlook, Edge, Chrome, Slack, Teams, etc.).
    Uia {
        hwnd: isize,
        runtime_id: Vec<i32>,
        element: IUIAutomationElement,
    },
}

#[derive(Clone)]
pub struct TextTarget {
    pub pid: u32,
    pub app_name: String,
    /// Lowercase executable filename, e.g. `"notepad.exe"`, `"winword.exe"`, `"chrome.exe"`.
    pub app_id: String,
    pub role: String,
    pub hwnd: isize,
    pub backend: Backend,
}

pub enum FocusResult {
    OwnApp,
    Target(TextTarget),
    None,
}

fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn create_uia() -> Option<IUIAutomation> {
    ensure_com();
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() }
}

pub fn process_info(pid: u32) -> (String, String) {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (String::new(), String::new());
        };
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if !ok || len == 0 {
            return (String::new(), String::new());
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = std::path::Path::new(&full)
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let stem = std::path::Path::new(&full)
            .file_stem()
            .map(|s| friendly_app_name(&s.to_string_lossy()))
            .unwrap_or_else(|| exe.clone());
        (stem, exe)
    }
}

pub fn friendly_app_name(stem: &str) -> String {
    match stem.to_ascii_lowercase().as_str() {
        "winword" => "Microsoft Word".into(),
        "outlook" | "olk" => "Microsoft Outlook".into(),
        "msedge" => "Microsoft Edge".into(),
        "chrome" => "Google Chrome".into(),
        "firefox" => "Firefox".into(),
        "notepad" => "Notepad".into(),
        "ms-teams" | "teams" => "Microsoft Teams".into(),
        "slack" => "Slack".into(),
        "code" => "Visual Studio Code".into(),
        "powerpnt" => "PowerPoint".into(),
        "excel" => "Excel".into(),
        "onenote" => "OneNote".into(),
        other => {
            let mut c = other.chars();
            match c.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), c.as_str()),
                None => String::new(),
            }
        }
    }
}

pub fn frontmost_app() -> Option<(u32, String, String, HWND)> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let (name, exe) = process_info(pid);
        Some((pid, name, exe, hwnd))
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

fn window_title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

fn is_classic_edit_class(cls: &str) -> bool {
    // Only standard Win32 "Edit" safely accepts an integer WPARAM for EM_POSFROMCHAR across
    // processes. RichEdit controls (RichEditD2DPT in Win11 Notepad, RICHEDIT50W, etc.) interpret
    // WPARAM as a POINT* pointer (causing a USER32.dll access violation if given an integer) and
    // natively support UI Automation TextPattern via the UIA path.
    cls.eq_ignore_ascii_case("edit")
}

fn is_win32_password_or_readonly(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    (style & ES_PASSWORD as u32) != 0 || (style & ES_READONLY as u32) != 0
}

fn win32_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return None;
        }
        let len = SendMessageW(hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0)).0;
        if len < 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 2];
        let copied = SendMessageW(hwnd, WM_GETTEXT, WPARAM(buf.len()), LPARAM(buf.as_mut_ptr() as isize)).0;
        if copied < 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..copied as usize]))
    }
}

fn win32_sel(hwnd: HWND) -> Option<(usize, usize)> {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return None;
        }
        let mut start = 0u32;
        let mut end = 0u32;
        SendMessageW(
            hwnd,
            EM_GETSEL,
            WPARAM(&mut start as *mut u32 as usize),
            LPARAM(&mut end as *mut u32 as isize),
        );
        let lo = start.min(end) as usize;
        let hi = start.max(end) as usize;
        Some((lo, hi - lo))
    }
}

fn win32_set_sel(hwnd: HWND, loc: usize, len: usize) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        SendMessageW(hwnd, EM_SETSEL, WPARAM(loc), LPARAM((loc + len) as isize));
        true
    }
}

fn win32_replace_sel(hwnd: HWND, text: &str) -> bool {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return false;
        }
        let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        SendMessageW(hwnd, EM_REPLACESEL, WPARAM(1), LPARAM(w.as_ptr() as isize));
        true
    }
}

fn win32_bounds_for(hwnd: HWND, loc: usize, len: usize) -> Option<(f64, f64, f64, f64)> {
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let p1_raw = SendMessageW(hwnd, EM_POSFROMCHAR, WPARAM(loc), LPARAM(0)).0;
        if p1_raw == -1 {
            return None;
        }
        let mut pt1 = POINT {
            x: (p1_raw & 0xFFFF) as i16 as i32,
            y: ((p1_raw >> 16) & 0xFFFF) as i16 as i32,
        };
        let _ = ClientToScreen(hwnd, &mut pt1);
        let p2_raw = SendMessageW(hwnd, EM_POSFROMCHAR, WPARAM(loc + len.max(1)), LPARAM(0)).0;
        let w = if p2_raw != -1 {
            let mut pt2 = POINT {
                x: (p2_raw & 0xFFFF) as i16 as i32,
                y: ((p2_raw >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ClientToScreen(hwnd, &mut pt2);
            if (pt2.y - pt1.y).abs() <= 6 && pt2.x > pt1.x {
                (pt2.x - pt1.x) as f64
            } else {
                (len.max(1) as f64 * 7.5).max(8.0)
            }
        } else {
            (len.max(1) as f64 * 7.5).max(8.0)
        };
        Some((pt1.x as f64, pt1.y as f64, w, 18.0))
    }
}

fn hwnd_rect(hwnd: HWND) -> Option<(f64, f64, f64, f64)> {
    let mut r = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut r).is_ok() && r.right > r.left && r.bottom > r.top {
            Some((r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64))
        } else {
            None
        }
    }
}

fn uia_runtime_id(el: &IUIAutomationElement) -> Vec<i32> {
    unsafe {
        let Ok(sa) = el.GetRuntimeId() else {
            return vec![];
        };
        if sa.is_null() {
            return vec![];
        }
        let lo = SafeArrayGetLBound(sa, 1).unwrap_or(0);
        let hi = SafeArrayGetUBound(sa, 1).unwrap_or(-1);
        let mut out = Vec::new();
        for i in lo..=hi {
            let mut v = 0i32;
            if SafeArrayGetElement(sa, &i, &mut v as *mut i32 as *mut _).is_ok() {
                out.push(v);
            }
        }
        let _ = SafeArrayDestroy(sa);
        out
    }
}

fn uia_text_pattern(el: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    unsafe {
        let unk = el.GetCurrentPattern(UIA_TextPatternId).ok()?;
        windows::core::Interface::cast(&unk).ok()
    }
}

fn uia_value_pattern(el: &IUIAutomationElement) -> Option<IUIAutomationValuePattern> {
    unsafe {
        let unk = el.GetCurrentPattern(UIA_ValuePatternId).ok()?;
        windows::core::Interface::cast(&unk).ok()
    }
}

fn uia_is_editable(el: &IUIAutomationElement) -> bool {
    unsafe {
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
            return false;
        }
        if !el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true) {
            return false;
        }
        let ct = el.CurrentControlType().unwrap_or_default();
        if let Some(vp) = uia_value_pattern(el) {
            if vp.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                return false;
            }
            if ct == UIA_EditControlTypeId || ct == UIA_DocumentControlTypeId {
                return true;
            }
        }
        if ct == UIA_EditControlTypeId || ct == UIA_DocumentControlTypeId {
            return uia_text_pattern(el).is_some() || uia_value_pattern(el).is_some();
        }
        false
    }
}

impl TextTarget {
    pub fn app_label(&self) -> String {
        if !self.app_id.is_empty() {
            self.app_id.clone()
        } else if !self.app_name.is_empty() {
            self.app_name.clone()
        } else {
            "unknown".into()
        }
    }

    pub fn editor_kind(&self) -> &'static str {
        match &self.backend {
            Backend::Win32Edit { .. } => "win32-edit",
            Backend::Uia { element, .. } => {
                if uia_text_pattern(element).is_some() {
                    "uia-text"
                } else {
                    "uia-value"
                }
            }
        }
    }

    pub fn same_element(&self, other: &TextTarget) -> bool {
        if self.pid != other.pid {
            return false;
        }
        match (&self.backend, &other.backend) {
            (Backend::Win32Edit { hwnd: a }, Backend::Win32Edit { hwnd: b }) => a == b,
            (Backend::Uia { runtime_id: a, hwnd: ha, .. }, Backend::Uia { runtime_id: b, hwnd: hb, .. }) => {
                if !a.is_empty() && !b.is_empty() {
                    a == b
                } else {
                    ha == hb
                }
            }
            _ => false,
        }
    }

    pub fn text(&self) -> Option<String> {
        match &self.backend {
            Backend::Win32Edit { hwnd } => win32_text(HWND(*hwnd as *mut _)),
            Backend::Uia { element, .. } => {
                if let Some(tp) = uia_text_pattern(element) {
                    if let Ok(doc) = unsafe { tp.DocumentRange() } {
                        if let Ok(bstr) = unsafe { doc.GetText(-1) } {
                            return Some(bstr.to_string());
                        }
                    }
                }
                if let Some(vp) = uia_value_pattern(element) {
                    if let Ok(bstr) = unsafe { vp.CurrentValue() } {
                        return Some(bstr.to_string());
                    }
                }
                None
            }
        }
    }

    pub fn selected_range(&self) -> Option<(usize, usize)> {
        match &self.backend {
            Backend::Win32Edit { hwnd } => win32_sel(HWND(*hwnd as *mut _)),
            Backend::Uia { element, .. } => {
                let tp = uia_text_pattern(element)?;
                unsafe {
                    let sel_arr = tp.GetSelection().ok()?;
                    let count = sel_arr.Length().ok()?;
                    if count <= 0 {
                        return Some((0, 0));
                    }
                    let sel = sel_arr.GetElement(0).ok()?;
                    let doc = tp.DocumentRange().ok()?;
                    let prefix = doc.Clone().ok()?;
                    prefix
                        .MoveEndpointByRange(TextPatternRangeEndpoint_End, &sel, TextPatternRangeEndpoint_Start)
                        .ok()?;
                    let pre_text = prefix.GetText(-1).ok()?.to_string();
                    let sel_text = sel.GetText(-1).ok()?.to_string();
                    Some((pre_text.encode_utf16().count(), sel_text.encode_utf16().count()))
                }
            }
        }
    }

    pub fn set_selection(&self, loc: usize, len: usize) -> bool {
        match &self.backend {
            Backend::Win32Edit { hwnd } => win32_set_sel(HWND(*hwnd as *mut _), loc, len),
            Backend::Uia { element, .. } => {
                let Some(tp) = uia_text_pattern(element) else {
                    return false;
                };
                unsafe {
                    let Ok(doc) = tp.DocumentRange() else { return false };
                    let Ok(r) = doc.Clone() else { return false };
                    let _ = r.MoveEndpointByRange(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start);
                    let _ = r.Move(TextUnit_Character, loc as i32);
                    let _ = r.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, len as i32);
                    r.Select().is_ok()
                }
            }
        }
    }

    pub fn bounds_for(&self, loc: usize, len: usize) -> Option<(f64, f64, f64, f64)> {
        match &self.backend {
            Backend::Win32Edit { hwnd } => win32_bounds_for(HWND(*hwnd as *mut _), loc, len),
            Backend::Uia { element, .. } => {
                let tp = uia_text_pattern(element)?;
                unsafe {
                    let doc = tp.DocumentRange().ok()?;
                    let r = doc.Clone().ok()?;
                    let _ = r.MoveEndpointByRange(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start);
                    let _ = r.Move(TextUnit_Character, loc as i32);
                    let _ = r.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, len.max(1) as i32);
                    let sa = r.GetBoundingRectangles().ok()?;
                    if sa.is_null() {
                        return None;
                    }
                    let lo = SafeArrayGetLBound(sa, 1).unwrap_or(0);
                    let hi = SafeArrayGetUBound(sa, 1).unwrap_or(-1);
                    let mut vals = Vec::new();
                    for i in lo..=hi {
                        let mut v = 0.0f64;
                        if SafeArrayGetElement(sa, &i, &mut v as *mut f64 as *mut _).is_ok() {
                            vals.push(v);
                        }
                    }
                    let _ = SafeArrayDestroy(sa);
                    if vals.len() >= 4 && vals[2] > 0.0 && vals[3] > 0.0 {
                        Some((vals[0], vals[1], vals[2], vals[3]))
                    } else {
                        None
                    }
                }
            }
        }
    }

    pub fn element_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        match &self.backend {
            Backend::Win32Edit { hwnd } => hwnd_rect(HWND(*hwnd as *mut _)),
            Backend::Uia { element, hwnd, .. } => unsafe {
                if let Ok(r) = element.CurrentBoundingRectangle() {
                    if r.right > r.left && r.bottom > r.top {
                        return Some((r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64));
                    }
                }
                hwnd_rect(HWND(*hwnd as *mut _))
            },
        }
    }

    pub fn visible_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        self.element_bounds()
    }

    pub fn signature_anchor(&self) -> Option<String> {
        None
    }

    pub fn apply_one(&self, field: &str, pos: usize, len: usize, new_text: &str) -> Result<(), String> {
        let units: Vec<u16> = field.encode_utf16().collect();
        if pos + len > units.len() {
            return Err("The text changed before the fix could be applied.".into());
        }
        let mut after_units = units[..pos].to_vec();
        after_units.extend(new_text.encode_utf16());
        after_units.extend_from_slice(&units[pos + len..]);
        let want = String::from_utf16_lossy(&after_units);

        match &self.backend {
            Backend::Win32Edit { hwnd } => {
                let h = HWND(*hwnd as *mut _);
                if win32_set_sel(h, pos, len) && win32_replace_sel(h, new_text) {
                    let now = self.text().unwrap_or_default();
                    if apply::same_text(&now, &want) {
                        return Ok(());
                    }
                }
                Err("Could not update the text control.".into())
            }
            Backend::Uia { element, hwnd, .. } => {
                // 1. Try UIA ValuePattern on plain single-line/non-web Edit controls when appropriate.
                let is_browser = matches!(self.app_id.as_str(), "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe");
                let is_rich = matches!(self.app_id.as_str(), "winword.exe" | "outlook.exe" | "olk.exe" | "onenote.exe");
                if !is_browser && !is_rich {
                    if let Some(vp) = uia_value_pattern(element) {
                        if unsafe { vp.SetValue(&BSTR::from(want.as_str())) }.is_ok() {
                            std::thread::sleep(Duration::from_millis(60));
                            if apply::same_text(&self.text().unwrap_or_default(), &want) {
                                return Ok(());
                            }
                        }
                    }
                }
                // 2. Select range via UIA TextPattern and paste preserving clipboard.
                if self.set_selection(pos, len) {
                    unsafe {
                        let _ = SetForegroundWindow(HWND(*hwnd as *mut _));
                    }
                    std::thread::sleep(Duration::from_millis(60));
                    apply::paste_preserving_clipboard(new_text);
                    for _ in 0..8 {
                        if apply::same_text(&self.text().unwrap_or_default(), &want) {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                Err("Could not edit that field directly. Use Copy instead.".into())
            }
        }
    }

    pub fn apply_edits(
        &self,
        original: &str,
        edits: &[Edit],
        scope: Option<(usize, usize)>,
        protected_from: Option<usize>,
    ) -> BatchOutcome {
        apply::apply_batch(
            original,
            edits,
            scope,
            protected_from,
            || self.text().unwrap_or_default(),
            |field, pos, len, text| self.apply_one(field, pos, len, text),
        )
    }
}

pub fn focused_target() -> FocusResult {
    let Some((pid, app_name, app_id, fg_hwnd)) = frontmost_app() else {
        return FocusResult::None;
    };
    if pid == unsafe { GetCurrentProcessId() } {
        return FocusResult::OwnApp;
    }
    if SKIP_APPS.contains(&app_id.as_str()) {
        return FocusResult::None;
    }

    // Fast path: check GUI thread's focused child HWND for classic Edit/RichEdit controls.
    let mut gti = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let tid = unsafe { GetWindowThreadProcessId(fg_hwnd, None) };
    if unsafe { GetGUIThreadInfo(tid, &mut gti) }.is_ok() && !gti.hwndFocus.0.is_null() {
        let cls = class_name(gti.hwndFocus);
        if is_classic_edit_class(&cls) && !is_win32_password_or_readonly(gti.hwndFocus) {
            return FocusResult::Target(TextTarget {
                pid,
                app_name,
                app_id,
                role: cls,
                hwnd: gti.hwndFocus.0 as isize,
                backend: Backend::Win32Edit {
                    hwnd: gti.hwndFocus.0 as isize,
                },
            });
        }
    }

    // General path: UI Automation GetFocusedElement (works for Win11 Notepad, Word, Outlook, Chrome, Edge, Slack, Teams).
    let Some(uia) = create_uia() else {
        return FocusResult::None;
    };
    let Ok(el) = (unsafe { uia.GetFocusedElement() }) else {
        return FocusResult::None;
    };
    let el_pid = unsafe { el.CurrentProcessId().unwrap_or(0) } as u32;
    if el_pid == unsafe { GetCurrentProcessId() } {
        return FocusResult::OwnApp;
    }
    if !uia_is_editable(&el) {
        return FocusResult::None;
    }
    let role = unsafe { el.CurrentClassName().map(|b| b.to_string()).unwrap_or_else(|_| "UIAEdit".into()) };
    let runtime_id = uia_runtime_id(&el);
    FocusResult::Target(TextTarget {
        pid,
        app_name,
        app_id,
        role,
        hwnd: fg_hwnd.0 as isize,
        backend: Backend::Uia {
            hwnd: fg_hwnd.0 as isize,
            runtime_id,
            element: el,
        },
    })
}

/// Resolve the editable target of a background window for `pid` without stealing focus.
pub fn target_for_window(pid: u32, window_prefix: Option<&str>, needle: Option<&str>) -> Option<TextTarget> {
    let (app_name, app_id) = process_info(pid);

    // 1. Enumerate all windows (including hidden/off-screen ones) for classic Edit/RichEdit controls.
    struct Search {
        pid: u32,
        prefix: Option<String>,
        top_windows: Vec<HWND>,
    }
    unsafe extern "system" fn enum_top(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut p = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut p)) };
        if p == s.pid {
            if let Some(ref pref) = s.prefix {
                if !window_title(hwnd).starts_with(pref.as_str()) {
                    return BOOL(1);
                }
            }
            s.top_windows.push(hwnd);
        }
        BOOL(1)
    }
    let mut search = Search {
        pid,
        prefix: window_prefix.map(str::to_string),
        top_windows: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_top), LPARAM(&mut search as *mut Search as isize));
    }

    unsafe extern "system" fn enum_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        out.push(hwnd);
        BOOL(1)
    }

    for &top in &search.top_windows {
        let mut candidates = vec![top];
        unsafe {
            let _ = EnumChildWindows(top, Some(enum_child), LPARAM(&mut candidates as *mut Vec<HWND> as isize));
        }
        for h in candidates {
            let cls = class_name(h);
            if is_classic_edit_class(&cls) && !is_win32_password_or_readonly(h) {
                if let Some(n) = needle {
                    if !win32_text(h).unwrap_or_default().contains(n) {
                        continue;
                    }
                }
                return Some(TextTarget {
                    pid,
                    app_name,
                    app_id,
                    role: cls,
                    hwnd: h.0 as isize,
                    backend: Backend::Win32Edit { hwnd: h.0 as isize },
                });
            }
        }
    }

    // 2. Fallback: UI Automation subtree search on top-level windows of `pid`.
    let uia = create_uia()?;
    for &top in &search.top_windows {
        let Ok(root) = (unsafe { uia.ElementFromHandle(top) }) else { continue };
        let Ok(cond) = (unsafe { uia.CreateTrueCondition() }) else { continue };
        let Ok(found) = (unsafe { root.FindAll(TreeScope_Subtree, &cond) }) else { continue };
        let count = unsafe { found.Length().unwrap_or(0) }.min(400);
        for i in 0..count {
            let Ok(el) = (unsafe { found.GetElement(i) }) else { continue };
            if !uia_is_editable(&el) {
                continue;
            }
            let cand = TextTarget {
                pid,
                app_name: app_name.clone(),
                app_id: app_id.clone(),
                role: unsafe { el.CurrentClassName().map(|b| b.to_string()).unwrap_or_else(|_| "UIAEdit".into()) },
                hwnd: top.0 as isize,
                backend: Backend::Uia {
                    hwnd: top.0 as isize,
                    runtime_id: uia_runtime_id(&el),
                    element: el,
                },
            };
            if let Some(n) = needle {
                if !cand.text().unwrap_or_default().contains(n) {
                    continue;
                }
            }
            return Some(cand);
        }
    }
    None
}

pub fn probe(pid: u32) -> String {
    let (app_name, app_id) = process_info(pid);
    match target_for_window(pid, None, None) {
        Some(t) => {
            let txt = t.text().unwrap_or_default();
            let sel = t.selected_range();
            let bounds = t.element_bounds();
            format!(
                "pid={pid} app={app_name} ({app_id}) role={} kind={} len={} sel={sel:?} bounds={bounds:?}",
                t.role,
                t.editor_kind(),
                txt.encode_utf16().count()
            )
        }
        None => format!("pid={pid} app={app_name} ({app_id}) no editable target found"),
    }
}
