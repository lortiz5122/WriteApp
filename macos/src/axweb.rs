//! Contenteditable web editors (Apple Mail's compose body, Gmail and other rich editors in
//! Safari / WebKit views) through WebKit's text-marker API.
//!
//! The editable root of a contenteditable has no usable `AXValue` / `AXSelectedTextRange`, so
//! every operation goes through opaque `AXTextMarker`s:
//! - the root's text is `AXStringForTextMarkerRange(AXTextMarkerRangeForUIElement(root))`;
//! - UTF-16 offset `i` of that text is `AXTextMarkerForIndex(base + i)` on the AXWebArea, where
//!   `base` is the UTF-16 length of the document text before the root (`AXTextMarkerForIndex`
//!   counts from the start of the document, verified in Safari where text precedes the editor),
//!   checked and corrected against the measured offset (see `marker_at`);
//! - the offset of a marker is the UTF-16 length of the string from the root's start to it, so
//!   offsets always agree with `text()`;
//! - a replacement is `AXTextOperation` with `TextOperationReplacePreserveCase` on the selected
//!   marker range.
//!   Setting `AXSelectedText` returns success in WebKit but did not change the text in Mail or
//!   Safari when tested, so it is only a fallback.

use objc2_application_services::{AXTextMarker, AXTextMarkerRange, AXUIElement, AXValue, AXValueGetValue, AXValueType};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use std::ptr::NonNull;

use crate::ax::{as_el, as_string, children, get, param, retained, role, set};

/// The AXWebArea that owns the editable root, needed for document-wide marker calls.
#[derive(Clone)]
pub struct Web {
    doc: CFRetained<CFType>,
}

fn marker_range(v: &CFRetained<CFType>) -> Option<&AXTextMarkerRange> {
    v.downcast_ref::<AXTextMarkerRange>()
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// True when `child` reports `root` as its highest editable ancestor.
fn child_says_root(child: &AXUIElement, root: &AXUIElement) -> bool {
    match unsafe { get(child, "AXHighestEditableAncestor") } {
        Some(h) => retained(root).is_some_and(|r| r == h),
        None => false,
    }
}

/// Is `el` itself the root of a contenteditable (its descendants name it as their highest
/// editable ancestor)? WebKit does not expose `AXEditable` here, and the root reports no
/// `AXHighestEditableAncestor` of its own, so its children are asked.
pub fn is_editable_root(el: &AXUIElement) -> bool {
    let mut budget = 12u32;
    for c in children(el) {
        if budget == 0 {
            break;
        }
        budget -= 1;
        if child_says_root(as_el(&c), el) {
            return true;
        }
        for gc in children(as_el(&c)).into_iter().take(4) {
            budget = budget.saturating_sub(1);
            if child_says_root(as_el(&gc), el) {
                return true;
            }
        }
    }
    false
}

/// The contenteditable root containing (or being) `el`, if any.
pub fn editable_root(el: &AXUIElement) -> Option<CFRetained<CFType>> {
    if let Some(h) = unsafe { get(el, "AXHighestEditableAncestor") } {
        if is_marker_capable(as_el(&h)) {
            return Some(h);
        }
    }
    if is_editable_root(el) && is_marker_capable(el) {
        return retained(el);
    }
    None
}

fn is_marker_capable(el: &AXUIElement) -> bool {
    unsafe { param(el, "AXTextMarkerRangeForUIElement", el.as_ref()) }
        .is_some_and(|v| marker_range(&v).is_some())
}

/// Web context for an editable root: the enclosing AXWebArea (or the root itself).
pub fn web_for(root: &AXUIElement) -> Option<Web> {
    if !is_marker_capable(root) {
        return None;
    }
    let mut cur = retained(root)?;
    for _ in 0..60 {
        if role(as_el(&cur)) == "AXWebArea" {
            return Some(Web { doc: cur });
        }
        let parent = unsafe { get(as_el(&cur), "AXParent") }?;
        cur = parent;
    }
    None
}

impl Web {
    fn doc(&self) -> &AXUIElement {
        as_el(&self.doc)
    }

    fn root_range(&self, root: &AXUIElement) -> Option<CFRetained<CFType>> {
        let v = unsafe { param(root, "AXTextMarkerRangeForUIElement", root.as_ref()) }?;
        marker_range(&v)?;
        Some(v)
    }

    fn string(&self, range: &CFType) -> Option<String> {
        unsafe { param(self.doc(), "AXStringForTextMarkerRange", range) }.map(|v| as_string(&v))
    }

    fn range(&self, a: &AXTextMarker, b: &AXTextMarker) -> Option<CFRetained<CFType>> {
        let arr = CFArray::<CFType>::from_objects(&[a.as_ref(), b.as_ref()]);
        let v = unsafe { param(self.doc(), "AXTextMarkerRangeForUnorderedTextMarkers", arr.as_ref()) }?;
        marker_range(&v)?;
        Some(v)
    }

    /// Start marker of the root and the document offset (UTF-16) where the root begins.
    fn base(&self, root: &AXUIElement) -> Option<(CFRetained<AXTextMarker>, usize)> {
        let rr = self.root_range(root)?;
        let start = unsafe { marker_range(&rr)?.start_marker() };
        if role(root) == "AXWebArea" {
            return Some((start, 0));
        }
        let doc_start = unsafe { get(self.doc(), "AXStartTextMarker") }?;
        let doc_start = doc_start.downcast_ref::<AXTextMarker>()?;
        let pre = self.range(doc_start, &start)?;
        Some((start, utf16_len(&self.string(&pre).unwrap_or_default())))
    }

    fn marker_for(&self, doc_index: usize) -> Option<CFRetained<CFType>> {
        let n = CFNumber::new_i64(doc_index as i64);
        let v = unsafe { param(self.doc(), "AXTextMarkerForIndex", n.as_ref()) }?;
        v.downcast_ref::<AXTextMarker>()?;
        Some(v)
    }

    /// Prefix check that treats NBSP as a regular space so WebKit whitespace normalization
    /// never makes `marker_at` think a marker sits before the root.
    fn starts_with_norm(text: &str, prefix: &str) -> bool {
        let norm = |c: char| if c == '\u{a0}' { ' ' } else { c };
        let mut t = text.chars().map(norm);
        for pc in prefix.chars().map(norm) {
            if t.next() != Some(pc) {
                return false;
            }
        }
        true
    }

    /// Marker at UTF-16 offset `i` of the root's text. `AXTextMarkerForIndex` counts over the
    /// whole document, and its count can differ by a character or two from the length of the
    /// document string before the root (Safari, with a native textarea earlier on the page;
    /// Mail, with lists or long paragraphs), so the guess is checked by measuring the text
    /// from the root's start to the marker and corrected until it lands on `i`.
    fn marker_at(&self, start: &AXTextMarker, base: usize, text: &str, i: usize) -> Option<CFRetained<CFType>> {
        let mut guess = (base + i) as i64;
        let mut best: Option<CFRetained<CFType>> = None;
        let mut best_dist = i64::MAX;
        for _ in 0..12 {
            let Some(m) = self.marker_for(guess.max(0) as usize) else {
                // Overshot the document end: step back toward a valid index.
                if guess <= 0 {
                    break;
                }
                guess = (guess - 1).min(guess / 2 + (base as i64) / 2);
                continue;
            };
            let between = self
                .range(start, m.downcast_ref::<AXTextMarker>()?)
                .and_then(|r| self.string(&r))
                .unwrap_or_default();
            let n = utf16_len(&between) as i64;
            // The range is unordered: text that is not a prefix of the root's text lies before it.
            let at = if Self::starts_with_norm(text, &between) { n } else { -n };
            if at == i as i64 {
                return Some(m);
            }
            let dist = (i as i64 - at).abs();
            if dist < best_dist {
                best_dist = dist;
                best = Some(m);
            }
            let next = guess + (i as i64 - at);
            if next == guess {
                break;
            }
            guess = next;
        }
        best
    }

    fn range_for(&self, root: &AXUIElement, loc: usize, len: usize) -> Option<CFRetained<CFType>> {
        let (start, base) = self.base(root)?;
        let text = self.text(root)?;
        let a = self.marker_at(&start, base, &text, loc)?;
        let b = self.marker_at(&start, base, &text, loc + len)?;
        self.range(a.downcast_ref::<AXTextMarker>()?, b.downcast_ref::<AXTextMarker>()?)
    }

    pub fn text(&self, root: &AXUIElement) -> Option<String> {
        let rr = self.root_range(root)?;
        self.string(&rr)
    }

    pub fn selected_text(&self) -> Option<String> {
        let sel = unsafe { get(self.doc(), "AXSelectedTextMarkerRange") }?;
        marker_range(&sel)?;
        self.string(&sel)
    }

    pub fn selected_range(&self, root: &AXUIElement) -> Option<(usize, usize)> {
        let sel = unsafe { get(self.doc(), "AXSelectedTextMarkerRange") }?;
        let sr = marker_range(&sel)?;
        let (start, _) = self.base(root)?;
        let total = utf16_len(&self.text(root)?);
        let (s, e) = unsafe { (sr.start_marker(), sr.end_marker()) };
        let off = |m: &AXTextMarker| -> Option<usize> {
            let r = self.range(&start, m)?;
            Some(utf16_len(&self.string(&r)?).min(total))
        };
        let a = off(&s)?;
        let b = off(&e)?.max(a);
        Some((a, b - a))
    }

    pub fn set_selection(&self, root: &AXUIElement, loc: usize, len: usize) -> bool {
        match self.range_for(root, loc, len) {
            Some(r) => unsafe { set(self.doc(), "AXSelectedTextMarkerRange", &r) },
            None => false,
        }
    }

    pub fn bounds_for(&self, root: &AXUIElement, loc: usize, len: usize) -> Option<(f64, f64, f64, f64)> {
        let r = self.range_for(root, loc, len.max(1))?;
        let raw = unsafe { param(self.doc(), "AXBoundsForTextMarkerRange", &r) }?;
        let av = raw.downcast_ref::<AXValue>()?;
        let mut rect = objc2_core_foundation::CGRect::ZERO;
        let ok = unsafe { AXValueGetValue(av, AXValueType::CGRect, NonNull::from(&mut rect).cast()) };
        (ok && (rect.size.width > 0.0 || rect.size.height > 0.0))
            .then(|| (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height))
    }

    /// Replace the current selection with `text` through `AXTextOperation`, falling back to
    /// setting `AXSelectedText`. Returns true when WebKit reports the operation ran; the caller
    /// verifies the resulting text.
    pub fn replace_selection(&self, root: &AXUIElement, text: &str) -> bool {
        let before = self.text(root);
        if self.replace_selected_markers(text) {
            return true;
        }
        let s = CFString::from_str(text);
        let ok = unsafe { set(root, "AXSelectedText", s.as_ref()) };
        ok && self.text(root) != before
    }

    /// Replace the document's selected marker range with exactly `text` through
    /// `AXTextOperation`.
    ///
    /// `TextOperationReplacePreserveCase` keeps the case of `text`. Plain `TextOperationReplace`
    /// is WebKit's find-and-replace operation: when the replaced words start with a capital it
    /// capitalizes every word of the new text ("These is a test" -> "This Is A Test" in
    /// Outlook), otherwise it lower-cases all of it, and WebKit's lower-case operation then did
    /// nothing in Outlook, so the text could not be put right afterwards. Both run with smart
    /// replace, which adds a space where the new text meets a letter ("Test" -> "t" gave
    /// "t est"), so callers replace whole words (see `card::word_aligned`).
    pub fn replace_selected_markers(&self, text: &str) -> bool {
        let Some(sel) = (unsafe { get(self.doc(), "AXSelectedTextMarkerRange") }) else {
            return false;
        };
        marker_range(&sel).is_some() && self.text_operation(&sel, "TextOperationReplacePreserveCase", text)
    }

    fn text_operation(&self, range: &CFType, kind: &str, text: &str) -> bool {
        let ranges = CFArray::<CFType>::from_objects(&[range]);
        let k_type = CFString::from_str("AXTextOperationType");
        let k_ranges = CFString::from_str("AXTextOperationMarkerRanges");
        let k_text = CFString::from_str("AXTextOperationReplacementString");
        let v_type = CFString::from_str(kind);
        let v_text = CFString::from_str(text);
        let dict = CFDictionary::<CFString, CFType>::from_slices(
            &[&*k_type, &*k_ranges, &*k_text],
            &[v_type.as_ref(), ranges.as_ref(), v_text.as_ref()],
        );
        unsafe { param(self.doc(), "AXTextOperation", dict.as_ref()) }.is_some()
    }
}

