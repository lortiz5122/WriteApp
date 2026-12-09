//! Accessibility bridge: find the focused text element in any app, read and write text.
//!
//! This is the same mechanism Grammarly Desktop uses (GRAccessibilityKit): walk the AX tree of
//! the frontmost application to the focused editable element, read its text and selection, ask
//! for the screen rect of a range, and write replacements back through `AXSelectedText`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::ptr::NonNull;

use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use objc2_application_services::{
    kAXTrustedCheckOptionPrompt, AXError, AXIsProcessTrusted, AXIsProcessTrustedWithOptions,
    AXUIElement, AXValue, AXValueGetValue, AXValueType,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFNumber, CFRange, CFRetained, CFString, CFType};

const EDITABLE_ROLES: [&str; 4] = ["AXTextArea", "AXTextField", "AXComboBox", "AXSearchField"];

#[derive(Clone)]
pub struct TextTarget {
    pub pid: i32,
    pub app_name: String,
    pub bundle_id: Option<String>,
    pub role: String,
    el: CFRetained<CFType>,
    /// Set when `el` is the root of a contenteditable web editor (Mail body, Gmail): text,
    /// selection, bounds and replacement then go through WebKit text markers.
    web: Option<crate::axweb::Web>,
}

pub enum FocusResult {
    OwnApp,
    Target(TextTarget),
    None,
}

impl TextTarget {
    fn element(&self) -> &AXUIElement {
        unsafe { &*(&*self.el as *const CFType as *const AXUIElement) }
    }

    /// A contenteditable web editor read through text markers (Mail's compose body).
    pub fn is_web(&self) -> bool {
        self.web.is_some()
    }

    /// A Chromium-based engine (Chrome, Brave, Edge, Arc, Electron apps like Slack, WebView2
    /// hosts like Microsoft Teams, CEF apps): its contenteditable `AXValue` inserts `\n` between
    /// block elements while `AXSelectedTextRange`, `AXStringForRange` and `AXBoundsForRange` omit
    /// those block newlines, it ignores `AXSelectedText` writes, and it edits via typing rather
    /// than WebKit's `AXTextOperation`.
    pub fn is_chromium(&self) -> bool {
        has_chrome_ax_node(self.element())
            || is_chromium_pid(self.pid, self.bundle_id.as_deref())
    }

    /// A WebKit AXTextArea (such as Outlook for Mac's compose body) that exposes AXValue
    /// and edits through WebKit's `AXTextOperation` on its enclosing `AXWebArea`.
    pub fn has_web_text_op(&self) -> bool {
        self.web.is_none()
            && !self.is_chromium()
            && crate::axweb::web_for(self.element()).is_some()
    }

    /// Short description of how write talks to this editor, for logs.
    pub fn editor_kind(&self) -> &'static str {
        if self.web.is_some() {
            "web-markers"
        } else if self.has_web_text_op() {
            "web-text-op"
        } else if self.in_web_content() {
            "web-content"
        } else {
            "native"
        }
    }

    /// Bundle ID if known, otherwise the application name, for logs.
    pub fn app_label(&self) -> String {
        self.bundle_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(if self.app_name.is_empty() { "unknown" } else { &self.app_name })
            .to_string()
    }

    /// Inside a web page (a browser, Outlook's or Mail's editor): its AXValue is the plain
    /// text of formatted content, so writing it back would drop blank lines and formatting.
    pub fn in_web_content(&self) -> bool {
        if self.web.is_some() {
            return true;
        }
        let Some(mut cur) = retained(self.element()) else { return false };
        // Gmail's body sits more than 14 levels under its AXWebArea; stopping short counted
        // it as a plain field and a whole-value write flattened its blank lines.
        for _ in 0..80 {
            let Some(parent) = (unsafe { get(as_el(&cur), "AXParent") }) else { return false };
            match role(as_el(&parent)).as_str() {
                "AXWebArea" => return true,
                "AXWindow" | "AXApplication" => return false,
                _ => {}
            }
            cur = parent;
        }
        false
    }

    pub fn same_element(&self, other: &TextTarget) -> bool {
        self.pid == other.pid && self.el == other.el
    }

    pub fn is_focused(&self) -> bool {
        if bool_attr(self.element(), "AXFocused") != Some(true) {
            return false;
        }
        // In Electron/Chromium (Slack), a remembered AXTextArea can still report AXFocused = true
        // after keyboard focus moves to another pane (`AXFocusedUIElement` points elsewhere).
        unsafe {
            let axapp = AXUIElement::new_application(self.pid);
            let Some(focused) = get(&axapp, "AXFocusedUIElement") else {
                return true;
            };
            if focused == self.el {
                return true;
            }
            if let Some(root) = crate::axweb::editable_root(as_el(&focused)) {
                if root == self.el {
                    return true;
                }
            }
            let mut cur = focused;
            for _ in 0..16 {
                let Some(parent) = get(as_el(&cur), "AXParent") else {
                    break;
                };
                if parent == self.el {
                    return true;
                }
                if role(as_el(&parent)) == "AXWindow" {
                    break;
                }
                cur = parent;
            }
            false
        }
    }

    /// Ensure the editable element itself holds keyboard focus (`AXFocused = true`) before typing.
    pub fn focus(&self) -> bool {
        if self.is_focused() {
            return true;
        }
        unsafe { set(self.element(), "AXFocused", CFBoolean::new(true).as_ref()) }
    }

    pub fn text(&self) -> Option<String> {
        if let Some(w) = &self.web {
            return w.text(self.element());
        }
        if is_empty_placeholder(self.element()) {
            return Some(String::new());
        }
        unsafe { get(self.element(), "AXValue").map(|v| as_string(&v)) }
    }

    pub fn selected_text(&self) -> Option<String> {
        if let Some(w) = &self.web {
            return w.selected_text();
        }
        unsafe { get(self.element(), "AXSelectedText").map(|v| as_string(&v)) }
    }

    /// Raw `AXSelectedTextRange` in the element's native AX range space (before `ChromiumOffsetMap`).
    pub fn raw_selected_range(&self) -> Option<(usize, usize)> {
        unsafe {
            let raw = get(self.element(), "AXSelectedTextRange")?;
            let val = raw.downcast_ref::<AXValue>()?;
            let mut range = CFRange::new(0, 0);
            let ok = AXValueGetValue(val, AXValueType::CFRange, NonNull::from(&mut range).cast());
            ok.then_some((range.location.max(0) as usize, range.length.max(0) as usize))
        }
    }

    /// Map an `AXValue` UTF-16 range `(location, length)` into the element's native AX range space.
    pub fn mapped_ax_range(&self, location: usize, length: usize) -> (usize, usize) {
        if self.is_chromium() && self.in_web_content() {
            if let Some(map) = self.chromium_offset_map() {
                return map.map_val_to_ax(location, length);
            }
        }
        (location, length)
    }

    pub fn selected_range(&self) -> Option<(usize, usize)> {
        if let Some(w) = &self.web {
            return w.selected_range(self.element());
        }
        let (loc, len) = self.raw_selected_range()?;
        if self.is_chromium() && self.in_web_content() {
            if let Some(map) = self.chromium_offset_map() {
                return Some(map.map_ax_to_val(loc, len));
            }
        }
        Some((loc, len))
    }

    /// Read `AXStringForRange` for `(location, length)` in the element's native AX range space.
    pub fn string_for_range(&self, location: usize, length: usize) -> Option<String> {
        unsafe {
            let range = CFRange::new(location as isize, length as isize);
            let val = AXValue::new(AXValueType::CFRange, NonNull::from(&range).cast())?;
            let raw = param(self.element(), "AXStringForRange", val.as_ref())?;
            Some(as_string(&raw))
        }
    }

    /// Cached mapping between `AXValue` UTF-16 indices and Chromium's `AXSelectedTextRange` /
    /// `AXStringForRange` / `AXBoundsForRange` indices (which omit block-element `\n`s).
    fn chromium_offset_map(&self) -> Option<ChromiumOffsetMap> {
        let val = self.text()?;
        if let Some(hit) = CHROMIUM_MAP_CACHE.with(|c| {
            let b = c.borrow();
            (b.pid == self.pid && b.val == val).then(|| b.map.clone())
        }) {
            return hit;
        }
        let val_u16: Vec<u16> = val.encode_utf16().collect();
        let n = val_u16.len();
        let computed = if n == 0 {
            None
        } else {
            let max_sfr = if self.string_for_range(0, n).is_some() {
                // Usually exact; check if AXStringForRange is longer (e.g. extra U+FFFC).
                let mut hi = n;
                if self.string_for_range(0, n + 1).is_some() {
                    let mut step = 16usize;
                    while self.string_for_range(0, hi + step).is_some() && step < 4096 {
                        hi += step;
                        step *= 2;
                    }
                    let mut lo = hi;
                    let mut upper = hi + step;
                    while lo < upper {
                        let mid = lo + (upper - lo + 1) / 2;
                        if self.string_for_range(0, mid).is_some() {
                            lo = mid;
                        } else {
                            upper = mid - 1;
                        }
                    }
                    lo
                } else {
                    n
                }
            } else {
                let nl = val_u16.iter().filter(|&&u| u == 10).count();
                let mut lo = n.saturating_sub(nl + 16);
                if lo > 0 && self.string_for_range(0, lo).is_none() {
                    lo = 0;
                }
                let mut hi = n;
                while lo < hi {
                    let mid = lo + (hi - lo + 1) / 2;
                    if self.string_for_range(0, mid).is_some() {
                        lo = mid;
                    } else {
                        hi = mid - 1;
                    }
                }
                lo
            };
            self.string_for_range(0, max_sfr).and_then(|sfr| {
                let sfr_u16: Vec<u16> = sfr.encode_utf16().collect();
                if val_u16.len() == sfr_u16.len()
                    && val_u16.iter().zip(&sfr_u16).all(|(&a, &b)| norm_u16(a) == norm_u16(b))
                {
                    None
                } else {
                    build_chromium_offset_map(&val_u16, &sfr_u16)
                }
            })
        };
        CHROMIUM_MAP_CACHE.with(|c| {
            let mut b = c.borrow_mut();
            b.pid = self.pid;
            b.val = val;
            b.map = computed.clone();
        });
        computed
    }

    /// The run of same-styled text around UTF-16 `index` (`AXStyleRangeForIndex`): in Outlook's
    /// editor, one text node of the page, ending before a link, a change of style or a line
    /// break. None for a web root read through text markers.
    pub fn style_run(&self, index: usize) -> Option<(usize, usize)> {
        if self.web.is_some() {
            return None;
        }
        unsafe {
            let n = CFNumber::new_i64(index as i64);
            let raw = param(self.element(), "AXStyleRangeForIndex", n.as_ref())?;
            let val = raw.downcast_ref::<AXValue>()?;
            let mut range = CFRange::new(0, 0);
            let ok = AXValueGetValue(val, AXValueType::CFRange, NonNull::from(&mut range).cast());
            (ok && range.location >= 0 && range.length > 0).then_some((range.location as usize, range.length as usize))
        }
    }

    pub fn set_selection(&self, location: usize, length: usize) -> bool {
        if let Some(w) = &self.web {
            return w.set_selection(self.element(), location, length);
        }
        let (loc, len) = self.mapped_ax_range(location, length);
        self.set_raw_selection(loc, len)
    }

    /// Set `AXSelectedTextRange` directly in the element's native AX range space (without
    /// `ChromiumOffsetMap`), used as a fallback when `AXStringForRange` diverges from
    /// `AXValue`/`AXSelectedText` in Chromium.
    pub fn set_raw_selection(&self, location: usize, length: usize) -> bool {
        if let Some(w) = &self.web {
            return w.set_selection(self.element(), location, length);
        }
        unsafe {
            let range = CFRange::new(location as isize, length as isize);
            let Some(val) = AXValue::new(AXValueType::CFRange, NonNull::from(&range).cast()) else {
                return false;
            };
            set(self.element(), "AXSelectedTextRange", val.as_ref())
        }
    }

    /// Drop any cached `ChromiumOffsetMap` so the next query recomputes it from live AX state.
    pub fn clear_chromium_map_cache(&self) {
        CHROMIUM_MAP_CACHE.with(|c| {
            let mut b = c.borrow_mut();
            b.pid = 0;
            b.val.clear();
            b.map = None;
        });
    }

    /// Screen rect (AX global coordinates, top-left origin) of a UTF-16 character range.
    pub fn bounds_for(&self, location: usize, length: usize) -> Option<(f64, f64, f64, f64)> {
        if let Some(w) = &self.web {
            return w.bounds_for(self.element(), location, length);
        }
        let (loc, len) = self.mapped_ax_range(location, length);
        if let Some(r) = ax_bounds_for_range(self.element(), loc, len.max(1)) {
            if r.2 > 0.0 && r.3 > 0.0 {
                return Some(r);
            }
        }
        // Electron 45 (Slack) and WebView2 / Edge 156 (Microsoft Teams) return an empty 0x0 rect
        // for AXBoundsForRange on a contenteditable AXTextArea, while their descendant
        // AXStaticText nodes return exact word rects via AXBoundsForRange.
        self.static_text_bounds(location, length.max(1))
    }

    /// Resolve screen bounds for `AXValue` UTF-16 range `(location, length)` from descendant
    /// `AXStaticText` nodes when the container `AXTextArea` reports empty `AXBoundsForRange`.
    fn static_text_bounds(&self, location: usize, length: usize) -> Option<(f64, f64, f64, f64)> {
        let val = self.text()?;
        if val.is_empty() {
            return None;
        }
        for attempt in 0..2 {
            let entries = self.cached_static_texts(&val, attempt > 0);
            if entries.is_empty() {
                return None;
            }
            let end = location + length;
            let mut union: Option<(f64, f64, f64, f64)> = None;
            let mut stale = false;
            for (st_start, st_len, el) in &entries {
                let st_end = st_start + st_len;
                if st_end <= location {
                    continue;
                }
                if *st_start >= end {
                    break;
                }
                let lo = location.max(*st_start) - *st_start;
                let hi = end.min(st_end) - *st_start;
                if hi <= lo {
                    continue;
                }
                match ax_bounds_for_range(as_el(el), lo, hi - lo) {
                    Some(r) if r.2 > 0.0 && r.3 > 0.0 => {
                        union = Some(match union {
                            None => r,
                            Some(u) => union_rect(u, r),
                        });
                    }
                    None => {
                        stale = true;
                        break;
                    }
                    _ => {}
                }
            }
            if union.is_some() {
                return union;
            }
            if !stale {
                return None;
            }
        }
        None
    }

    fn cached_static_texts(&self, val: &str, force_refresh: bool) -> Vec<(usize, usize, CFRetained<CFType>)> {
        if !force_refresh {
            if let Some(hit) = STATIC_TEXT_CACHE.with(|c| {
                let b = c.borrow();
                (b.pid == self.pid && b.val == val).then(|| b.entries.clone())
            }) {
                return hit;
            }
        }
        let mut nodes: Vec<(Vec<u16>, CFRetained<CFType>)> = Vec::new();
        let mut budget = 4000u32;
        collect_static_texts(self.element(), 0, &mut budget, &mut nodes);
        let val_u16: Vec<u16> = val.encode_utf16().collect();
        let runs: Vec<Vec<u16>> = nodes.iter().map(|(u, _)| u.clone()).collect();
        let aligned = align_static_texts(&val_u16, &runs);
        let entries: Vec<(usize, usize, CFRetained<CFType>)> = aligned
            .into_iter()
            .map(|(idx, start, len)| (start, len, nodes[idx].1.clone()))
            .collect();
        STATIC_TEXT_CACHE.with(|c| {
            let mut b = c.borrow_mut();
            b.pid = self.pid;
            b.val = val.to_string();
            b.entries = entries.clone();
        });
        entries
    }

    /// Bounding box of the editable element itself.
    pub fn element_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        frame_of(self.element())
    }

    /// Visible viewport bounding box in AX coordinates: intersects the element frame with its
    /// enclosing `AXScrollArea` and `AXWindow` frames so scrolled-off text is clipped cleanly.
    pub fn visible_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut rect = frame_of(self.element())?;
        let mut cur = retained(self.element())?;
        for _ in 0..40 {
            let Some(parent) = (unsafe { get(as_el(&cur), "AXParent") }) else {
                break;
            };
            let r = role(as_el(&parent));
            if matches!(r.as_str(), "AXScrollArea" | "AXWebArea" | "AXWindow" | "AXSplitGroup") {
                if let Some(pf) = frame_of(as_el(&parent)) {
                    if pf.2 > 0.0 && pf.3 > 0.0 {
                        rect = intersect_rect(rect, pf)?;
                    }
                }
            }
            if r == "AXWindow" {
                break;
            }
            cur = parent;
        }
        Some(rect)
    }

    /// First line of a signature element the editor marks inside the field: an element whose
    /// DOM id or class names a signature (Gmail's `gmail_signature`, Outlook on the web's
    /// `Signature`). None when there is no such element.
    pub fn signature_anchor(&self) -> Option<String> {
        fn marked(el: &AXUIElement) -> bool {
            let id = unsafe { get(el, "AXDOMIdentifier") }.map(|v| as_string(&v)).unwrap_or_default();
            if id.to_lowercase().contains("signature") {
                return true;
            }
            let Some(raw) = (unsafe { get(el, "AXDOMClassList") }) else { return false };
            let Some(arr) = raw.downcast_ref::<CFArray>() else { return false };
            let arr: &CFArray<CFType> = unsafe { &*(arr as *const CFArray as *const CFArray<CFType>) };
            arr.iter().any(|c| c.downcast_ref::<CFString>().is_some_and(|s| s.to_string().to_lowercase().contains("signature")))
        }
        fn first_text(el: &AXUIElement, depth: u32, budget: &mut u32) -> Option<String> {
            if depth > 8 || *budget == 0 {
                return None;
            }
            if role(el) == "AXStaticText" {
                let v = unsafe { get(el, "AXValue") }.map(|v| as_string(&v)).unwrap_or_default();
                let line = v.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string);
                if line.is_some() {
                    return line;
                }
            }
            for c in children(el) {
                *budget = budget.saturating_sub(1);
                if let Some(t) = first_text(as_el(&c), depth + 1, budget) {
                    return Some(t);
                }
            }
            None
        }
        fn find(el: &AXUIElement, depth: u32, budget: &mut u32) -> Option<String> {
            if depth > 10 || *budget == 0 {
                return None;
            }
            for c in children(el) {
                *budget = budget.saturating_sub(1);
                if marked(as_el(&c)) {
                    let mut b = 60;
                    if let Some(t) = first_text(as_el(&c), 0, &mut b) {
                        return Some(t);
                    }
                }
                if let Some(t) = find(as_el(&c), depth + 1, budget) {
                    return Some(t);
                }
                if *budget == 0 {
                    return None;
                }
            }
            None
        }
        let mut budget = 400;
        find(self.element(), 0, &mut budget)
    }

    /// Replace the current selection with `text`.
    pub fn replace_selection(&self, text: &str) -> bool {
        if let Some(w) = &self.web {
            return w.replace_selection(self.element(), text);
        }
        let before = self.text();
        let s = CFString::from_str(text);
        let ok = unsafe { set(self.element(), "AXSelectedText", s.as_ref()) };
        if ok && self.text() != before {
            return true;
        }
        // WebKit fields (native textareas, contenteditables exposed as AXTextArea) can report
        // success for AXSelectedText without editing; AXTextOperation on the selection does edit.
        if let Some(w) = crate::axweb::web_for(self.element()) {
            if w.replace_selected_markers(text) && self.text() != before {
                return true;
            }
        }
        ok
    }

    /// Replace the entire value of the field (fallback when `AXSelectedText` is unsupported).
    /// Refused for contenteditable web editors: setting `AXValue` there would flatten the
    /// formatted content (bold, links, quoted text) to plain text.
    pub fn set_value(&self, text: &str) -> bool {
        if self.web.is_some() {
            return false;
        }
        unsafe {
            let s = CFString::from_str(text);
            set(self.element(), "AXValue", s.as_ref())
        }
    }
}

fn intersect_rect(
    a: (f64, f64, f64, f64),
    b: (f64, f64, f64, f64),
) -> Option<(f64, f64, f64, f64)> {
    let x1 = a.0.max(b.0);
    let y1 = a.1.max(b.1);
    let x2 = (a.0 + a.2).min(b.0 + b.2);
    let y2 = (a.1 + a.3).min(b.1 + b.3);
    if x2 <= x1 || y2 <= y1 {
        None
    } else {
        Some((x1, y1, x2 - x1, y2 - y1))
    }
}

fn frame_of(el: &AXUIElement) -> Option<(f64, f64, f64, f64)> {
    unsafe {
        let raw = get(el, "AXFrame")?;
        let mut rect = objc2_core_foundation::CGRect::ZERO;
        let av = raw.downcast_ref::<AXValue>()?;
        if AXValueGetValue(av, AXValueType::CGRect, NonNull::from(&mut rect).cast()) {
            return Some((rect.origin.x, rect.origin.y, rect.size.width, rect.size.height));
        }
        None
    }
}

pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask macOS to show the "grant Accessibility access" prompt.
pub fn request_trust() {
    unsafe {
        let key = kAXTrustedCheckOptionPrompt;
        let val: &CFBoolean = CFBoolean::new(true);
        let dict = CFDictionary::from_slices(&[&*key], &[val]);
        let _ = AXIsProcessTrustedWithOptions(Some(dict.as_ref()));
    }
}

#[allow(dead_code)]
pub fn error_of(el: &AXUIElement, name: &str) -> String {
    unsafe {
        let key = CFString::from_str(name);
        let mut out: *const CFType = std::ptr::null();
        let err = el.copy_attribute_value(&key, NonNull::new(&mut out as *mut *const CFType).unwrap());
        format!("{err:?}")
    }
}

pub(crate) unsafe fn get(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    unsafe {
        let key = CFString::from_str(name);
        let mut out: *const CFType = std::ptr::null();
        let err = el.copy_attribute_value(&key, NonNull::new(&mut out as *mut *const CFType)?);
        if err == AXError::Success {
            NonNull::new(out as *mut CFType).map(|p| CFRetained::from_raw(p))
        } else {
            None
        }
    }
}

pub(crate) unsafe fn set(el: &AXUIElement, name: &str, value: &CFType) -> bool {
    unsafe {
        let key = CFString::from_str(name);
        el.set_attribute_value(&key, value) == AXError::Success
    }
}

pub(crate) unsafe fn param(el: &AXUIElement, name: &str, v: &CFType) -> Option<CFRetained<CFType>> {
    unsafe {
        let key = CFString::from_str(name);
        let mut out: *const CFType = std::ptr::null();
        let err = el.copy_parameterized_attribute_value(
            &key,
            v,
            NonNull::new(&mut out as *mut *const CFType)?,
        );
        if err == AXError::Success {
            NonNull::new(out as *mut CFType).map(|p| CFRetained::from_raw(p))
        } else {
            None
        }
    }
}

pub(crate) fn as_el(v: &CFRetained<CFType>) -> &AXUIElement {
    unsafe { &*(&**v as *const CFType as *const AXUIElement) }
}

/// The value as text, or "" when it is not a string. An attribute such as AXValue can hold a
/// number, a boolean or an element; formatting one of those as a CFString raises an
/// Objective-C exception that kills the poll timer (task 435), so the type is checked first.
pub(crate) fn as_string(v: &CFRetained<CFType>) -> String {
    v.downcast_ref::<CFString>().map(|s| s.to_string()).unwrap_or_default()
}

/// The value as an array of CF objects, or None when it is not an array.
fn as_array(v: &CFType) -> Option<&CFArray<CFType>> {
    let arr = v.downcast_ref::<CFArray>()?;
    Some(unsafe { &*(arr as *const CFArray as *const CFArray<CFType>) })
}

pub(crate) fn children(el: &AXUIElement) -> Vec<CFRetained<CFType>> {
    unsafe {
        let Some(raw) = get(el, "AXChildren") else {
            return vec![];
        };
        let Some(arr) = as_array(&raw) else {
            return vec![];
        };
        arr.iter()
            .map(|i| CFRetained::retain(NonNull::from(i.as_ref())))
            .collect()
    }
}

pub(crate) fn role(el: &AXUIElement) -> String {
    unsafe { get(el, "AXRole").map(|v| as_string(&v)).unwrap_or_default() }
}

fn subrole(el: &AXUIElement) -> String {
    unsafe { get(el, "AXSubrole").map(|v| as_string(&v)).unwrap_or_default() }
}

fn first_window(app: &AXUIElement) -> Option<CFRetained<CFType>> {
    unsafe {
        let raw = get(app, "AXWindows")?;
        let arr = as_array(&raw)?;
        let first = arr.iter().next()?;
        Some(CFRetained::retain(NonNull::from(first.as_ref())))
    }
}

fn is_secure(el: &AXUIElement) -> bool {
    subrole(el) == "AXSecureTextField"
}

fn is_editable(el: &AXUIElement) -> bool {
    if is_secure(el) {
        return false;
    }
    let r = role(el);
    if EDITABLE_ROLES.contains(&r.as_str()) {
        // Ignore disabled/read-only fields if AXEnabled is explicitly false. Word reports
        // AXEnabled = false on its editable page text areas, so a field whose selection or value
        // can still be set counts as editable.
        unsafe {
            if let Some(v) = get(el, "AXEnabled") {
                if v.downcast_ref::<CFBoolean>().is_some_and(|b| !b.value()) {
                    return settable(el, "AXSelectedTextRange") || settable(el, "AXValue");
                }
            }
        }
        return true;
    }
    unsafe {
        if let Some(v) = get(el, "AXEditable") {
            return v.downcast_ref::<CFBoolean>().is_some_and(|b| b.value());
        }
    }
    false
}

fn settable(el: &AXUIElement, name: &str) -> bool {
    let key = CFString::from_str(name);
    let mut out: u8 = 0;
    let err = unsafe { el.is_attribute_settable(&key, NonNull::from(&mut out)) };
    err == AXError::Success && out != 0
}

pub(crate) fn retained(el: &AXUIElement) -> Option<CFRetained<CFType>> {
    let p = NonNull::new(el as *const AXUIElement as *mut CFType)?;
    Some(unsafe { CFRetained::retain(p) })
}

/// Walk up AXParent to find an editable ancestor (e.g., AXStaticText inside contenteditable AXWebArea/AXGroup).
fn editable_ancestor(el: &AXUIElement) -> Option<CFRetained<CFType>> {
    let mut cur = retained(el)?;
    for _ in 0..8 {
        let Some(parent) = (unsafe { get(as_el(&cur), "AXParent") }) else {
            break;
        };
        if is_editable(as_el(&parent)) {
            return Some(parent);
        }
        if role(as_el(&parent)) == "AXWindow" {
            break;
        }
        cur = parent;
    }
    None
}

/// Depth-first walk for an editable element (optionally restricting to AXTextArea for the window
/// fallback). Word has one AXTextArea per page, so up to a dozen candidates are collected and the
/// one holding the insertion point wins: `AXFocused` first, then a valid `AXSelectedTextRange`
/// (Word reports location NSNotFound on the pages without the caret), then the first found.
/// Contenteditable web roots (an AXWebArea whose content is editable, as in Mail) count as editable.
fn find_editable(
    el: &AXUIElement,
    depth: u32,
    budget: &mut u32,
    text_area_only: bool,
) -> Option<CFRetained<CFType>> {
    let mut found = Vec::new();
    collect_editable(el, depth, budget, text_area_only, &mut found);
    if let Some(f) = found.iter().find(|e| bool_attr(as_el(e), "AXFocused") == Some(true)) {
        return Some(f.clone());
    }
    if let Some(f) = found.iter().find(|e| has_caret(as_el(e))) {
        return Some(f.clone());
    }
    found.into_iter().next()
}

fn collect_editable(
    el: &AXUIElement,
    depth: u32,
    budget: &mut u32,
    text_area_only: bool,
    out: &mut Vec<CFRetained<CFType>>,
) {
    if depth > 32 || *budget == 0 || out.len() >= 12 {
        return;
    }
    let r = role(el);
    let hit = if r == "AXWebArea" {
        // A contenteditable web root (Mail's compose body) also counts as a document area.
        crate::axweb::is_editable_root(el)
    } else {
        is_editable(el) && (!text_area_only || r == "AXTextArea")
    };
    if hit {
        if let Some(e) = retained(el) {
            out.push(e);
        }
        return;
    }
    for child in children(el) {
        *budget = budget.saturating_sub(1);
        collect_editable(as_el(&child), depth + 1, budget, text_area_only, out);
        if *budget == 0 || out.len() >= 12 {
            return;
        }
    }
}

fn bool_attr(el: &AXUIElement, name: &str) -> Option<bool> {
    let v = unsafe { get(el, name) }?;
    v.downcast_ref::<CFBoolean>().map(|b| b.value())
}

/// True when the element reports a real selection range (Word: only the caret's page does).
fn has_caret(el: &AXUIElement) -> bool {
    unsafe {
        let Some(raw) = get(el, "AXSelectedTextRange") else {
            return false;
        };
        let Some(val) = raw.downcast_ref::<AXValue>() else {
            return false;
        };
        let mut range = CFRange::new(0, 0);
        AXValueGetValue(val, AXValueType::CFRange, NonNull::from(&mut range).cast())
            && range.location >= 0
            && range.location < isize::MAX / 2
    }
}

/// Frontmost application's bundle ID and localized name (fast, no AX walk).
pub fn frontmost_app() -> Option<(i32, String, Option<String>)> {
    let ws = NSWorkspace::sharedWorkspace();
    let app = ws.frontmostApplication()?;
    let pid = app.processIdentifier();
    let app_name = app.localizedName().map(|s| s.to_string()).unwrap_or_default();
    let bundle_id = app.bundleIdentifier().map(|s| s.to_string());
    Some((pid, app_name, bundle_id))
}

/// Focused element first, then editable ancestor / container child, then window AXTextArea fallback.
pub fn focused_target() -> FocusResult {
    let Some((pid, app_name, bundle_id)) = frontmost_app() else {
        return FocusResult::None;
    };
    if bundle_id.as_deref() == Some(crate::settings::BUNDLE_ID) {
        return FocusResult::OwnApp;
    }
    match target_in_app(pid, bundle_id.as_deref(), false) {
        Some((el, web)) => FocusResult::Target(TextTarget {
            pid,
            app_name,
            bundle_id,
            role: role(as_el(&el)),
            el,
            web,
        }),
        None => FocusResult::None,
    }
}

/// Resolve the editable element of app `pid`. With `background` set (the probe), an app that is
/// not frontmost reports no `AXFocusedUIElement`, so the window's own focused descendant is used.
fn target_in_app(
    pid: i32,
    bundle_id: Option<&str>,
    background: bool,
) -> Option<(CFRetained<CFType>, Option<crate::axweb::Web>)> {
    unsafe {
        let axapp = AXUIElement::new_application(pid);
        // Electron (Slack), WebView2 (Microsoft Teams), CEF and Chromium hosts build their
        // AXWebArea tree lazily only after an AX client enables AXEnhancedUserInterface
        // (and/or AXManualAccessibility) on the application element.
        ensure_chromium_ax(pid, bundle_id, &axapp);

        let window = get(&axapp, "AXFocusedWindow")
            .or_else(|| get(&axapp, "AXMainWindow"))
            .or_else(|| first_window(&axapp))?;

        let mut focused = get(&axapp, "AXFocusedUIElement")
            .or_else(|| get(as_el(&window), "AXFocusedUIElement"));
        if focused.is_none() && !background && maybe_unactivated_chromium_window(as_el(&window)) {
            enable_ax_on_app(pid, &axapp);
            focused = get(&axapp, "AXFocusedUIElement")
                .or_else(|| get(as_el(&window), "AXFocusedUIElement"));
        }
        if focused.is_none() && background {
            let mut budget = 6000;
            focused = focused_descendant(as_el(&window), 0, &mut budget);
        }

        let found = match focused {
            Some(f) => {
                if let Some(root) = crate::axweb::editable_root(as_el(&f)) {
                    // Inside a contenteditable (Mail body, Gmail): its editable root, not one AXStaticText.
                    root
                } else if is_editable(as_el(&f)) {
                    f
                } else if let Some(anc) = editable_ancestor(as_el(&f)) {
                    anc
                } else {
                    let r = role(as_el(&f));
                    // Word reports its page layout area, or a split group, as focused; the page text
                    // area holding the caret is inside. Mail can report the scroll area around its body.
                    if matches!(r.as_str(), "AXScrollArea" | "AXGroup" | "AXWebArea" | "AXSplitGroup" | "AXLayoutArea") {
                        let mut budget = 400;
                        find_editable(as_el(&f), 0, &mut budget, false)?
                    } else {
                        return None;
                    }
                }
            }
            None => {
                // Only fall back to a document text area when the app reports no focused element at all.
                let mut budget = if background { 6000 } else { 400 };
                find_editable(as_el(&window), 0, &mut budget, true)?
            }
        };

        // Text-marker mode only for WebKit web roots without a usable AXValue (Mail's AXWebArea
        // body, contenteditable AXGroups). Chromium/Electron/WebView2 elements always use AXValue
        // (they do not implement WebKit's AXTextMarkerForIndex / AXTextOperation).
        let is_chrom = has_chrome_ax_node(as_el(&found)) || is_chromium_pid(pid, bundle_id);
        let has_value = get(as_el(&found), "AXValue").is_some_and(|v| !as_string(&v).is_empty());
        let web = if !is_chrom && !has_value && crate::axweb::is_editable_root(as_el(&found)) {
            crate::axweb::web_for(as_el(&found))
        } else {
            None
        };
        Some((found, web))
    }
}

/// Deepest descendant reporting `AXFocused` = true (used only when the app is in the background).
fn focused_descendant(el: &AXUIElement, depth: u32, budget: &mut u32) -> Option<CFRetained<CFType>> {
    if depth > 35 || *budget == 0 {
        return None;
    }
    for child in children(el) {
        *budget = budget.saturating_sub(1);
        if let Some(d) = focused_descendant(as_el(&child), depth + 1, budget) {
            return Some(d);
        }
    }
    if bool_attr(el, "AXFocused") == Some(true) && role(el) != "AXWindow" {
        return retained(el);
    }
    None
}

/// Resolve the editable element of app `pid`, optionally targeting a specific window whose
/// title starts with `window_prefix` (for background testing without bringing any app forward).
pub fn target_for_window(pid: i32, window_prefix: Option<&str>, needle: Option<&str>) -> Option<TextTarget> {
    let app_info = NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
    let app_name = app_info
        .as_ref()
        .and_then(|a| a.localizedName())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let bundle_id = app_info
        .as_ref()
        .and_then(|a| a.bundleIdentifier())
        .map(|s| s.to_string());
    let (el, web) = if window_prefix.is_some() || needle.is_some() {
        find_in_windows(pid, bundle_id.as_deref(), window_prefix, needle)?
    } else {
        target_in_app(pid, bundle_id.as_deref(), true)?
    };
    Some(TextTarget {
        pid,
        app_name,
        bundle_id,
        role: role(as_el(&el)),
        el,
        web,
    })
}

fn find_in_windows(
    pid: i32,
    bundle_id: Option<&str>,
    window_prefix: Option<&str>,
    needle: Option<&str>,
) -> Option<(CFRetained<CFType>, Option<crate::axweb::Web>)> {
    unsafe {
        let axapp = AXUIElement::new_application(pid);
        ensure_chromium_ax(pid, bundle_id, &axapp);
        let raw = get(&axapp, "AXWindows")?;
        let arr = as_array(&raw)?;
        for win in arr.iter() {
            let win_ret = CFRetained::retain(NonNull::from(win.as_ref()));
            let win_el = as_el(&win_ret);
            if let Some(pref) = window_prefix {
                let title = get(win_el, "AXTitle").map(|v| as_string(&v)).unwrap_or_default();
                if !title.starts_with(pref) && !title.contains(pref) {
                    continue;
                }
            }
            let mut found = Vec::new();
            let mut budget = 6000;
            collect_editable(win_el, 0, &mut budget, false, &mut found);
            // Prefer AXTextArea / contenteditable AXWebArea that holds `needle` (or the largest one).
            let mut best: Option<(CFRetained<CFType>, Option<crate::axweb::Web>, usize)> = None;
            for cand in found {
                let is_chrom = has_chrome_ax_node(as_el(&cand)) || is_chromium_pid(pid, bundle_id);
                let has_value = get(as_el(&cand), "AXValue").is_some_and(|v| !as_string(&v).is_empty());
                let web = if !is_chrom && !has_value && crate::axweb::is_editable_root(as_el(&cand)) {
                    crate::axweb::web_for(as_el(&cand))
                } else {
                    None
                };
                let text = if let Some(w) = &web {
                    w.text(as_el(&cand)).unwrap_or_default()
                } else {
                    get(as_el(&cand), "AXValue").map(|v| as_string(&v)).unwrap_or_default()
                };
                if let Some(n) = needle {
                    let norm_t = text.replace('\u{a0}', " ");
                    let norm_n = n.replace('\u{a0}', " ");
                    if !norm_t.contains(&norm_n) {
                        continue;
                    }
                }
                let r = role(as_el(&cand));
                let dom_id = get(as_el(&cand), "AXDOMIdentifier").map(|v| as_string(&v)).unwrap_or_default();
                let score = text.len()
                    + if dom_id == "ms-outlook-mac-text-editor" { 100_000 } else { 0 }
                    + if r == "AXTextArea" || web.is_some() { 10_000 } else { 0 };
                if best.as_ref().is_none_or(|b| score > b.2) {
                    best = Some((cand, web, score));
                }
            }
            if let Some((el, web, _)) = best {
                return Some((el, web));
            }
        }
        None
    }
}

/// Debug probe (`write --axprobe <pid>`): resolve the editable target of app `pid` the same way
/// `focused_target` does, without needing the app in front, and report what the bridge reads.
pub fn probe(pid: i32) -> String {
    let app_info = NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
    let app_name = app_info
        .as_ref()
        .and_then(|a| a.localizedName())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let bundle_id = app_info
        .as_ref()
        .and_then(|a| a.bundleIdentifier())
        .map(|s| s.to_string());
    let Some((el, web)) = target_in_app(pid, bundle_id.as_deref(), true) else {
        return format!("pid {pid}: no editable target found");
    };
    let t = TextTarget {
        pid,
        app_name,
        bundle_id,
        role: role(as_el(&el)),
        el,
        web,
    };
    let text = t.text().unwrap_or_default();
    let head: String = text.chars().take(80).collect();
    let desc = unsafe { get(t.element(), "AXDescription") }.map(|v| as_string(&v)).unwrap_or_default();
    // WRITE_AXPROBE_FIX="from=>to" also exercises set_selection + replace_selection on the
    // first occurrence of `from` (only for scratch documents: it edits the target).
    let mut fix = String::new();
    if let Some((from, to)) = std::env::var("WRITE_AXPROBE_FIX").ok().as_deref().and_then(|v| v.split_once("=>")) {
        if let Some(byte) = text.find(from) {
            let loc = text[..byte].encode_utf16().count();
            let len = from.encode_utf16().count();
            let sel_ok = t.set_selection(loc, len);
            let sel_back = t.selected_range();
            let sel_text = t.selected_text();
            let rep_ok = t.replace_selection(to);
            let after = t.text().unwrap_or_default();
            fix = format!(
                "\n  fix {from:?}->{to:?} at {loc}: set_selection={sel_ok} readback={sel_back:?} selected_text={sel_text:?} replace_selection={rep_ok} text_now={:?} caret_now={:?}",
                after.chars().take(80).collect::<String>(),
                t.selected_range()
            );
        } else {
            fix = format!("\n  fix: {from:?} not in text");
        }
    }
    format!(
        "pid {pid}: role={} desc={:?} mode={} text_len_utf16={} first80={:?}\n  selected_range={:?} bounds_for(0,1)={:?} visible_bounds={:?}",
        t.role,
        desc,
        if t.web.is_some() { "web-text-markers" } else { "AXValue" },
        text.encode_utf16().count(),
        head,
        t.selected_range(),
        t.bounds_for(0, 1),
        t.visible_bounds(),
    ) + &fix
}

#[allow(dead_code)]
pub fn activate(pid: i32) {
    unsafe {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return;
        };
        #[allow(deprecated)]
        app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
    }
}

fn norm_u16(u: u16) -> u16 {
    match u {
        0x00A0 => 0x0020,
        0x2018 | 0x2019 => '\'' as u16,
        0x201C | 0x201D => '"' as u16,
        _ => u,
    }
}

fn is_chromium_skippable(u: u16) -> bool {
    matches!(u, 0x000A | 0x000D | 0xFFFC | 0x200B | 0xFEFF)
}

fn ax_bounds_for_range(el: &AXUIElement, loc: usize, len: usize) -> Option<(f64, f64, f64, f64)> {
    unsafe {
        let range = CFRange::new(loc as isize, len.max(1) as isize);
        let val = AXValue::new(AXValueType::CFRange, NonNull::from(&range).cast())?;
        let raw = param(el, "AXBoundsForRange", val.as_ref())?;
        let av = raw.downcast_ref::<AXValue>()?;
        let mut rect = objc2_core_foundation::CGRect::ZERO;
        let ok = AXValueGetValue(av, AXValueType::CGRect, NonNull::from(&mut rect).cast());
        ok.then(|| (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height))
    }
}

fn union_rect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let x1 = a.0.min(b.0);
    let y1 = a.1.min(b.1);
    let x2 = (a.0 + a.2).max(b.0 + b.2);
    let y2 = (a.1 + a.3).max(b.1 + b.3);
    (x1, y1, x2 - x1, y2 - y1)
}

fn has_dom_class(el: &AXUIElement, needle: &str) -> bool {
    let Some(raw) = (unsafe { get(el, "AXDOMClassList") }) else {
        return false;
    };
    let Some(arr) = raw.downcast_ref::<CFArray>() else {
        return false;
    };
    let arr: &CFArray<CFType> = unsafe { &*(arr as *const CFArray as *const CFArray<CFType>) };
    arr.iter()
        .any(|c| c.downcast_ref::<CFString>().is_some_and(|s| s.to_string() == needle))
}

/// True when a rich web editor is empty and exposing only its placeholder (Quill's `ql-blank`
/// in Slack, CKEditor's single `ck-placeholder` child in Microsoft Teams).
fn is_empty_placeholder(el: &AXUIElement) -> bool {
    if has_dom_class(el, "ql-blank") {
        return true;
    }
    let kids = children(el);
    kids.len() == 1 && has_dom_class(as_el(&kids[0]), "ck-placeholder")
}

/// Collect descendant `AXStaticText` elements in document order with their UTF-16 `AXValue`.
fn collect_static_texts(
    el: &AXUIElement,
    depth: u32,
    budget: &mut u32,
    out: &mut Vec<(Vec<u16>, CFRetained<CFType>)>,
) {
    if depth > 16 || *budget == 0 {
        return;
    }
    let r = role(el);
    if r == "AXStaticText" {
        let s = unsafe { get(el, "AXValue") }.map(|v| as_string(&v)).unwrap_or_default();
        if !s.is_empty() {
            if let Some(ret) = retained(el) {
                out.push((s.encode_utf16().collect(), ret));
            }
        }
        return;
    }
    if r == "AXListMarker" {
        return;
    }
    for c in children(el) {
        *budget = budget.saturating_sub(1);
        collect_static_texts(as_el(&c), depth + 1, budget, out);
        if *budget == 0 {
            return;
        }
    }
}

/// Align document-order `AXStaticText` UTF-16 runs against the enclosing `AXTextArea`'s
/// `AXValue` UTF-16 units, returning `(run_index, val_start, val_len)` in ascending order.
/// Skips block newlines and non-`AXStaticText` list markers (`1. `, `• `, etc.) between runs.
pub fn align_static_texts(val: &[u16], runs: &[Vec<u16>]) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::with_capacity(runs.len());
    let mut cursor = 0usize;
    for (idx, run) in runs.iter().enumerate() {
        if run.is_empty() || cursor + run.len() > val.len() {
            continue;
        }
        let max_search = (cursor + 32).min(val.len() - run.len());
        let mut found = None;
        for pos in cursor..=max_search {
            if val[pos..pos + run.len()]
                .iter()
                .zip(run)
                .all(|(&a, &b)| norm_u16(a) == norm_u16(b))
            {
                found = Some(pos);
                break;
            }
        }
        if let Some(pos) = found {
            out.push((idx, pos, run.len()));
            cursor = pos + run.len();
        }
    }
    out
}

fn has_chrome_ax_node(el: &AXUIElement) -> bool {
    unsafe { get(el, "ChromeAXNodeId").is_some() }
}

/// Pure check on a framework/helper bundle filename for Chromium-based engines:
/// Electron, WebView2 (Microsoft Edge), CEF, Chrome, Brave, Edge, Chromium.
pub fn is_chromium_framework_name(name: &str) -> bool {
    let low = name.to_lowercase();
    low == "electron framework.framework"
        || low == "chromium embedded framework.framework"
        || low == "mswebview2.framework"
        || (low.ends_with("framework.framework")
            && (low.contains("chrome")
                || low.contains("chromium")
                || low.contains("edge")
                || low.contains("brave")
                || low.contains("electron")))
}

/// Inspect a macOS `.app` bundle on disk for a Chromium/Electron/WebView2/CEF engine without
/// hard-coding application bundle IDs.
pub fn is_chromium_bundle(bundle_path: &Path) -> bool {
    for sub in ["Contents/Frameworks", "Contents/Helpers"] {
        let dir = bundle_path.join(sub);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let name = fname.to_string_lossy();
            if is_chromium_framework_name(&name) {
                return true;
            }
            // WebView2 hosts like Microsoft Teams bundle Edge inside Contents/Helpers/*WebView*.app
            if name.ends_with(".app") && name.to_lowercase().contains("webview") {
                let helper_fw = entry.path().join("Contents/Frameworks");
                if let Ok(h_entries) = std::fs::read_dir(&helper_fw) {
                    for he in h_entries.flatten() {
                        if is_chromium_framework_name(&he.file_name().to_string_lossy()) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn is_known_chromium_bundle_id(bundle_id: Option<&str>) -> bool {
    matches!(
        bundle_id,
        Some(
            "com.google.Chrome"
                | "com.google.Chrome.canary"
                | "com.google.Chrome.beta"
                | "com.brave.Browser"
                | "com.microsoft.edgemac"
                | "company.thebrowser.Browser"
                | "org.chromium.Chromium"
        )
    )
}

fn is_chromium_pid(pid: i32, bundle_id: Option<&str>) -> bool {
    if is_known_chromium_bundle_id(bundle_id) {
        return true;
    }
    if let Some(hit) = CHROMIUM_PID_CACHE.with(|c| c.borrow().get(&pid).copied()) {
        return hit;
    }
    let detected = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .and_then(|app| app.bundleURL())
        .and_then(|url| url.path())
        .is_some_and(|p| is_chromium_bundle(Path::new(&p.to_string())));
    CHROMIUM_PID_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() > 256 {
            m.clear();
        }
        m.insert(pid, detected);
    });
    detected
}

/// Shallow probe of a window whose app reported no focused element: returns true when a
/// Chromium/WebView2 root shell is present (`ChromeAXNodeId` or `" - Web content"` title).
fn maybe_unactivated_chromium_window(win: &AXUIElement) -> bool {
    fn walk(el: &AXUIElement, depth: u32, budget: &mut u32) -> bool {
        if depth > 4 || *budget == 0 {
            return false;
        }
        if has_chrome_ax_node(el) {
            return true;
        }
        if let Some(t) = unsafe { get(el, "AXTitle") } {
            if as_string(&t).ends_with(" - Web content") {
                return true;
            }
        }
        for c in children(el) {
            *budget = budget.saturating_sub(1);
            if walk(as_el(&c), depth + 1, budget) {
                return true;
            }
        }
        false
    }
    let mut budget = 24u32;
    walk(win, 0, &mut budget)
}

/// Enable `AXManualAccessibility` and `AXEnhancedUserInterface` on a Chromium/Electron/WebView2
/// application element (once per PID) so it materializes its `AXWebArea` tree.
fn enable_ax_on_app(pid: i32, axapp: &AXUIElement) {
    if bool_attr(axapp, "AXEnhancedUserInterface") == Some(true) {
        ACTIVATED_PIDS.with(|s| {
            s.borrow_mut().insert(pid);
        });
        return;
    }
    unsafe {
        let yes = CFBoolean::new(true);
        // Electron exposes AXManualAccessibility; both Electron 45 (Slack) and WebView2 156
        // (Teams) materialize their AXWebArea when AXEnhancedUserInterface is set to true
        // (even though they return kAXErrorNotImplemented = -25208 while flipping it to true).
        let _ = set(axapp, "AXManualAccessibility", yes.as_ref());
        let _ = set(axapp, "AXEnhancedUserInterface", yes.as_ref());
    }
    let now = bool_attr(axapp, "AXEnhancedUserInterface");
    crate::log(&format!(
        "ax: enabled accessibility for pid={pid} AXEnhancedUserInterface={now:?}"
    ));
    ACTIVATED_PIDS.with(|s| {
        let mut set = s.borrow_mut();
        if set.len() > 256 {
            set.clear();
        }
        set.insert(pid);
    });
}

fn ensure_chromium_ax(pid: i32, bundle_id: Option<&str>, axapp: &AXUIElement) {
    // Chrome, Edge, Brave and Arc already expose their tree to write; leave them as they were.
    if is_known_chromium_bundle_id(bundle_id) || ACTIVATED_PIDS.with(|s| s.borrow().contains(&pid)) {
        return;
    }
    let is_electron_or_chromium =
        is_chromium_pid(pid, bundle_id) || unsafe { get(axapp, "AXManualAccessibility").is_some() };
    if is_electron_or_chromium {
        enable_ax_on_app(pid, axapp);
    }
}

#[derive(Clone, Debug)]
pub struct ChromiumOffsetMap {
    /// For each UTF-16 index `0..=val.len()`, the corresponding index in `AXStringForRange`.
    val_to_ax: Vec<usize>,
    /// For each UTF-16 character index `0..sfr.len()`, the corresponding index in `AXValue`.
    ax_char_to_val: Vec<usize>,
    val_len: usize,
}

impl ChromiumOffsetMap {
    pub fn map_val_to_ax(&self, loc: usize, len: usize) -> (usize, usize) {
        let lo = loc.min(self.val_len);
        let hi = (loc + len).min(self.val_len);
        let ax_lo = self.val_to_ax[lo];
        let ax_hi = self.val_to_ax[hi];
        (ax_lo, ax_hi.saturating_sub(ax_lo))
    }

    pub fn map_ax_to_val(&self, loc: usize, len: usize) -> (usize, usize) {
        let sfr_len = self.ax_char_to_val.len();
        if sfr_len == 0 {
            return (loc.min(self.val_len), 0);
        }
        if len == 0 {
            let v = if loc < sfr_len { self.ax_char_to_val[loc] } else { self.val_len };
            return (v, 0);
        }
        let ax_lo = loc.min(sfr_len.saturating_sub(1));
        let ax_last = (loc + len).saturating_sub(1).min(sfr_len.saturating_sub(1));
        let val_lo = self.ax_char_to_val[ax_lo];
        let val_hi = (self.ax_char_to_val[ax_last] + 1).min(self.val_len);
        (val_lo, val_hi.saturating_sub(val_lo))
    }
}

/// Align `AXValue` UTF-16 units with Chromium's `AXStringForRange` UTF-16 units.
/// Chromium omits block-element `\n`s (between `<div>`, `<p>`, `<li>`) from `AXStringForRange`,
/// `AXSelectedTextRange`, and `AXBoundsForRange` while keeping them in `AXValue`.
pub fn build_chromium_offset_map(val: &[u16], sfr: &[u16]) -> Option<ChromiumOffsetMap> {
    let mut val_to_ax = vec![0usize; val.len() + 1];
    let mut ax_char_to_val = vec![0usize; sfr.len()];
    let (mut i, mut j) = (0usize, 0usize);
    while i < val.len() && j < sfr.len() {
        if norm_u16(val[i]) == norm_u16(sfr[j]) {
            val_to_ax[i] = j;
            ax_char_to_val[j] = i;
            i += 1;
            j += 1;
        } else if is_chromium_skippable(val[i]) {
            val_to_ax[i] = j;
            i += 1;
        } else if is_chromium_skippable(sfr[j]) {
            ax_char_to_val[j] = i;
            j += 1;
        } else {
            // Bounded lookahead to re-sync over any small formatting marker difference.
            let mut synced = false;
            for k in 1..=8 {
                if i + k < val.len()
                    && norm_u16(val[i + k]) == norm_u16(sfr[j])
                    && (i + k + 1 >= val.len()
                        || j + 1 >= sfr.len()
                        || norm_u16(val[i + k + 1]) == norm_u16(sfr[j + 1]))
                {
                    for idx in i..i + k {
                        val_to_ax[idx] = j;
                    }
                    i += k;
                    synced = true;
                    break;
                }
                if j + k < sfr.len()
                    && norm_u16(val[i]) == norm_u16(sfr[j + k])
                    && (i + 1 >= val.len()
                        || j + k + 1 >= sfr.len()
                        || norm_u16(val[i + 1]) == norm_u16(sfr[j + k + 1]))
                {
                    for idx in j..j + k {
                        ax_char_to_val[idx] = i;
                    }
                    j += k;
                    synced = true;
                    break;
                }
            }
            if !synced {
                return None;
            }
        }
    }
    while i < val.len() {
        if !is_chromium_skippable(val[i]) && val.len() - i > 8 {
            return None;
        }
        val_to_ax[i] = j;
        i += 1;
    }
    while j < sfr.len() {
        if !is_chromium_skippable(sfr[j]) && sfr.len() - j > 8 {
            return None;
        }
        ax_char_to_val[j] = val.len().saturating_sub(1);
        j += 1;
    }
    val_to_ax[val.len()] = j;
    Some(ChromiumOffsetMap {
        val_to_ax,
        ax_char_to_val,
        val_len: val.len(),
    })
}

struct ChromiumMapCache {
    pid: i32,
    val: String,
    map: Option<ChromiumOffsetMap>,
}

struct StaticTextCache {
    pid: i32,
    val: String,
    entries: Vec<(usize, usize, CFRetained<CFType>)>,
}

thread_local! {
    static CHROMIUM_MAP_CACHE: std::cell::RefCell<ChromiumMapCache> = const {
        std::cell::RefCell::new(ChromiumMapCache {
            pid: 0,
            val: String::new(),
            map: None,
        })
    };
    static STATIC_TEXT_CACHE: std::cell::RefCell<StaticTextCache> = const {
        std::cell::RefCell::new(StaticTextCache {
            pid: 0,
            val: String::new(),
            entries: Vec::new(),
        })
    };
    static CHROMIUM_PID_CACHE: std::cell::RefCell<HashMap<i32, bool>> = std::cell::RefCell::new(HashMap::new());
    static ACTIVATED_PIDS: std::cell::RefCell<HashSet<i32>> = std::cell::RefCell::new(HashSet::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn chromium_framework_name_detects_electron_webview2_cef_and_browsers() {
        for yes in [
            "Electron Framework.framework",
            "Chromium Embedded Framework.framework",
            "MSWebView2.framework",
            "Microsoft Edge Framework.framework",
            "Google Chrome Framework.framework",
            "Brave Browser Framework.framework",
        ] {
            assert!(is_chromium_framework_name(yes), "expected true for {yes}");
        }
        for no in [
            "AppKit.framework",
            "WebKit.framework",
            "Squirrel.framework",
            "Mantle.framework",
            "OneAuth.framework",
        ] {
            assert!(!is_chromium_framework_name(no), "expected false for {no}");
        }
    }

    #[test]
    fn align_static_texts_maps_slack_and_teams_lists_and_paragraphs() {
        // Teams <ol>: AXListMarker ("1. ", "2. ") is skipped; AXStaticText holds item text.
        let teams_ol = "1. Their going fast.\n2. We was late tomorrow.";
        let teams_runs = vec![u16s("Their going fast."), u16s("We was late tomorrow.")];
        let aligned = align_static_texts(&u16s(teams_ol), &teams_runs);
        assert_eq!(aligned, vec![(0, 3, 17), (1, 24, 21)]);

        // Slack <ol>: AXStaticText has "1", ".", "Their going fast.", "2", ".", "We was late tomorow."
        let slack_ol = "1.Their going fast.\n2.We was late tomorow.\n";
        let slack_runs = vec![
            u16s("1"),
            u16s("."),
            u16s("Their going fast."),
            u16s("2"),
            u16s("."),
            u16s("We was late tomorow."),
        ];
        let aligned2 = align_static_texts(&u16s(slack_ol), &slack_runs);
        assert_eq!(aligned2[2], (2, 2, 17));
        assert_eq!(aligned2[5], (5, 22, 20));

        // Slack <ul> with PUA bullet U+E506
        let slack_ul = "\u{e506}Their going fast.\n\u{e506}We was late.\n";
        let ul_runs = vec![
            u16s("\u{e506}"),
            u16s("Their going fast."),
            u16s("\u{e506}"),
            u16s("We was late."),
        ];
        let aligned3 = align_static_texts(&u16s(slack_ul), &ul_runs);
        assert_eq!(aligned3[1], (1, 1, 17));
        assert_eq!(aligned3[3], (3, 20, 12));
    }

    #[test]
    fn chromium_map_numbered_list_round_trips_every_word() {
        let val = "1. Their going to the store.\n2. Me and him has been working.\n3. The dog wagged it's tail.\n4. Everyone need to submit there report's.";
        let sfr = val.replace('\n', "");
        let vu = u16s(val);
        let su = u16s(&sfr);
        let map = build_chromium_offset_map(&vu, &su).expect("alignment must succeed");
        for word in ["Their", "Me", "has", "it's", "Everyone", "there", "report's"] {
            let v_loc = val.find(word).unwrap();
            let s_loc = sfr.find(word).unwrap();
            let len = word.len();
            assert_eq!(map.map_val_to_ax(v_loc, len), (s_loc, len), "val->ax for {word}");
            assert_eq!(map.map_ax_to_val(s_loc, len), (v_loc, len), "ax->val for {word}");
        }
    }

    #[test]
    fn chromium_map_handles_blank_lines_and_nbsp() {
        let val = "Line 1: Their going.\nLine 2: We was\u{a0}late.\n\nLine 3: Everyone need to help.";
        // Chrome omits <div> newlines (between L1/L2 and before L3) while keeping <br> newline.
        let sfr = "Line 1: Their going.Line 2: We was late.\nLine 3: Everyone need to help.";
        let vu = u16s(val);
        let su = u16s(sfr);
        let map = build_chromium_offset_map(&vu, &su).expect("alignment must succeed");
        for word in ["Line 1", "Line 2", "We was", "Line 3", "need"] {
            let v_loc = val.replace('\u{a0}', " ").find(word).unwrap();
            let s_loc = sfr.find(word).unwrap();
            let len = word.len();
            assert_eq!(map.map_val_to_ax(v_loc, len), (s_loc, len), "val->ax for {word}");
            assert_eq!(map.map_ax_to_val(s_loc, len), (v_loc, len), "ax->val for {word}");
        }
    }

    #[test]
    fn chromium_map_handles_signature_image_replacement_char() {
        let val = "Line 1: hello.\nLine 2: world.\n\nv/r\nAlex\n";
        let sfr = "Line 1: hello.Line 2: world.\nv/rAlex\u{fffc}";
        let vu = u16s(val);
        let su = u16s(sfr);
        let map = build_chromium_offset_map(&vu, &su).expect("alignment must succeed");
        let v_loc = val.find("world").unwrap();
        let s_loc = sfr.find("world").unwrap();
        assert_eq!(map.map_val_to_ax(v_loc, 5), (s_loc, 5));
        assert_eq!(map.map_ax_to_val(s_loc, 5), (v_loc, 5));
    }
}
