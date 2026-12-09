//! "Fix all": apply every fixable suggestion, re-check the result, and repeat until nothing
//! fixable is left, so the preview shows exactly the text that Apply will produce and no new
//! suggestion appears after it. Pure text logic; the card renders it and makes the edits.

use crate::rules::{self, Alert};

/// One changed stretch of the original text: `old` at UTF-16 `start` becomes `new`.
#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub start: usize,
    pub old: String,
    pub new: String,
}

/// The finished plan.
#[derive(Clone)]
pub struct Plan {
    /// The whole field after every fix.
    pub text: String,
    /// The changes from the original field to `text`, in order.
    pub hunks: Vec<Hunk>,
    /// Suggestions still standing in the fixed range: no replacement, or ones that kept coming
    /// back. Offsets are into `text`.
    pub remaining: Vec<Alert>,
    /// The fixed range in `text` (UTF-16).
    pub range: (usize, usize),
}

/// A suggestion Fix all can make on its own: it has a replacement that changes something.
/// Style suggestions (removing a hedge or a filler word, the rule set's style rules) need the
/// writer's judgment, so Fix all leaves them to be accepted one by one.
pub fn fixable(a: &Alert) -> bool {
    a.category != rules::Category::Style && a.replacements.first().is_some_and(|r| *r != a.covered)
}

/// Apply the fixable, non-overlapping alerts that sit inside `lo..hi` (UTF-16). Returns the
/// new text, the new end of the range and how many fixes were made.
pub fn apply_alerts(text: &str, alerts: &[Alert], lo: usize, hi: usize) -> (String, usize, usize) {
    let mut chosen: Vec<&Alert> = Vec::new();
    let mut sorted: Vec<&Alert> = alerts
        .iter()
        .filter(|a| fixable(a) && a.location >= lo && a.location + a.length <= hi)
        .collect();
    sorted.sort_by_key(|a| a.location);
    for a in sorted {
        let clash = chosen
            .last()
            .is_some_and(|k| a.location < k.location + k.length.max(1));
        if !clash {
            chosen.push(a);
        }
    }
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut end = hi as i64;
    let mut made = 0;
    for a in chosen.iter().rev() {
        let stop = a.location + a.length;
        if stop > units.len()
            || !crate::card::same_text(&String::from_utf16_lossy(&units[a.location..stop]), &a.covered)
        {
            continue;
        }
        let new: Vec<u16> = a.replacements[0].encode_utf16().collect();
        end += new.len() as i64 - a.length as i64;
        units.splice(a.location..stop, new);
        made += 1;
    }
    (String::from_utf16_lossy(&units), end.max(lo as i64) as usize, made)
}

/// Fix `lo..hi` of `text` starting from `alerts` (already found for `text`), re-checking with
/// `check` after each round, for at most `rounds` rounds.
pub fn plan(
    text: &str,
    range: (usize, usize),
    alerts: Vec<Alert>,
    rounds: usize,
    check: &mut dyn FnMut(&str) -> Vec<Alert>,
) -> Plan {
    let (lo, mut hi) = range;
    let mut cur = text.to_string();
    let mut found = alerts;
    for _ in 0..rounds {
        let (next, end, made) = apply_alerts(&cur, &found, lo, hi);
        if made == 0 {
            break;
        }
        cur = next;
        hi = end;
        let before = std::mem::replace(&mut found, check(&cur));
        carry_unclear(&before, &mut found, &cur);
    }
    let remaining = found
        .into_iter()
        .filter(|a| a.location >= lo && a.location + a.length <= hi)
        .collect();
    Plan { hunks: diff(text, &cur), text: cur, remaining, range: (lo, hi) }
}

/// What only the author can settle ("Unclear meaning": who "He" is, how a sentence connects)
/// stays listed after a round of fixes while its words are still in the text. The re-check
/// that follows each round is a new model reading and, across runs, did not always name it
/// again, so Fix all's "Still needs you" came and went (router task 431).
fn carry_unclear(before: &[Alert], found: &mut Vec<Alert>, text: &str) {
    for a in before.iter().filter(|a| a.title == "Unclear meaning" && a.replacements.is_empty()) {
        let at = text
            .match_indices(a.covered.as_str())
            .map(|(b, _)| rules::utf16_offset(text, b))
            .min_by_key(|&at| at.abs_diff(a.location));
        let Some(location) = at else { continue };
        let moved = Alert { location, ..a.clone() };
        let said = found.iter().any(|f| {
            (f.title == "Unclear meaning" || fixable(f))
                && f.location < moved.location + moved.length.max(1)
                && moved.location < f.location + f.length.max(1)
        });
        if !said {
            found.push(moved);
        }
    }
    found.sort_by_key(|a| a.location);
}

/// The UTF-16 range of the sentence around UTF-16 offset `at`.
pub fn sentence_range(text: &str, at: usize) -> (usize, usize) {
    let byte = rules::byte_index(text, at).min(text.len());
    let start = text[..byte].rfind(['.', '!', '?', '\n']).map(|i| i + 1).unwrap_or(0);
    let end = text[byte..].find(['.', '!', '?', '\n']).map(|i| byte + i + 1).unwrap_or(text.len());
    let lead = text[start..end].len() - text[start..end].trim_start().len();
    (rules::utf16_offset(text, start + lead), rules::utf16_offset(text, end))
}

/// Suggestion bundles, as Grammarly makes them: the fixable correctness suggestions that share
/// a sentence become one "Correct the sentence" item; everything else stays on its own.
/// Returns groups of indexes into `alerts`, in reading order.
pub fn bundles(text: &str, alerts: &[Alert]) -> Vec<Vec<usize>> {
    let mut groups: Vec<(Option<(usize, usize)>, Vec<usize>)> = Vec::new();
    for (i, a) in alerts.iter().enumerate() {
        let key = (a.category == rules::Category::Correctness
            && fixable(a)
            && !a.covered.contains('\n'))
        .then(|| sentence_range(text, a.location))
        .filter(|&(lo, hi)| a.location >= lo && a.location + a.length <= hi);
        match (key, groups.iter_mut().find(|(k, _)| k.is_some() && *k == key)) {
            (Some(_), Some((_, members))) => members.push(i),
            _ => groups.push((key, vec![i])),
        }
    }
    groups.into_iter().map(|(_, m)| m).collect()
}

/// True when a line holds only whitespace or invisible formatting/placeholder characters
/// (`\u{200b}` ZWSP, `\u{feff}` BOM, `\u{fffc}` inline-object placeholder) that rich editors
/// place on blank separator lines.
pub fn is_blank_line(line: &str) -> bool {
    line.chars()
        .all(|c| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}' | '\u{fffc}'))
}

/// Preserve the original span's exact paragraph break delimiters (`\n`, `\n\n`, `\n \n`,
/// `\n\t\n`, `\n\u{a0}\n`, `\n\u{200b}\n`, `\r\n\r\n`, or mixed per-boundary breaks) in a
/// multi-paragraph replacement. Keeping the exact raw separator slices ensures `diff()` never
/// emits hunks that touch or collapse blank lines in plain or rich-text editors.
pub fn match_paragraph_breaks(original: &str, replacement: &str) -> String {
    if !original.contains('\n') || !replacement.contains('\n') {
        return replacement.to_string();
    }
    let mut orig_spans: Vec<(usize, usize)> = Vec::new();
    let mut at = 0usize;
    for raw in original.split('\n') {
        let content_end = at + raw.trim_end_matches('\r').len();
        if !is_blank_line(&original[at..content_end]) {
            orig_spans.push((at, content_end));
        }
        at += raw.len() + 1;
    }
    if orig_spans.len() < 2 {
        return replacement.to_string();
    }
    let prefix = &original[..orig_spans[0].0];
    let suffix = &original[orig_spans.last().unwrap().1..];
    let seps: Vec<&str> = orig_spans
        .windows(2)
        .map(|w| &original[w[0].1..w[1].0])
        .collect();

    let repl_paras: Vec<&str> = replacement
        .split('\n')
        .map(|l| l.trim_end_matches(['\r', ' ', '\t']))
        .filter(|l| !is_blank_line(l))
        .collect();
    if repl_paras.len() < 2 || seps.is_empty() {
        return replacement.to_string();
    }
    if repl_paras.len() == seps.len() + 1 {
        let mut out = String::with_capacity(replacement.len() + prefix.len() + suffix.len() + 16);
        out.push_str(prefix);
        for (i, p) in repl_paras.iter().enumerate() {
            if i > 0 {
                out.push_str(seps[i - 1]);
            }
            out.push_str(p);
        }
        out.push_str(suffix);
        return out;
    }
    let nl_counts: Vec<usize> = seps.iter().map(|s| s.matches('\n').count()).collect();
    if nl_counts.iter().all(|&n| n == 1) || nl_counts.iter().all(|&n| n >= 2) {
        let mut out = String::with_capacity(replacement.len() + prefix.len() + suffix.len() + 16);
        out.push_str(prefix);
        out.push_str(&repl_paras.join(seps[0]));
        out.push_str(suffix);
        out
    } else {
        replacement.to_string()
    }
}

/// Count non-blank paragraphs in `text` (treating whitespace and invisible placeholders as blank).
pub fn paragraph_count(text: &str) -> usize {
    text.split('\n')
        .filter(|l| !is_blank_line(l.trim_end_matches('\r')))
        .count()
}

/// Split into words, runs of horizontal spaces, individual line breaks, and single punctuation
/// marks, so a diff marks whole words and never lumps line breaks into adjacent space runs.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut kind = 0u8;
    for (i, c) in s.char_indices() {
        let k = if c.is_alphanumeric() || c == '\'' || c == '’' {
            1
        } else if c == '\n' || c == '\r' {
            4
        } else if c.is_whitespace() {
            2
        } else {
            3
        };
        if i > start && (k != kind || k == 3 || k == 4) {
            out.push(&s[start..i]);
            start = i;
        }
        kind = k;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Word-level differences between two texts, as hunks on the first.
///
/// When both texts have the same number of lines (the normal case for grammar/spelling fixes),
/// each changed line is diffed on its own so arbitrarily long documents stay fast and no hunk
/// ever crosses a line break.
pub fn diff(old: &str, new: &str) -> Vec<Hunk> {
    if old == new {
        return Vec::new();
    }
    let old_lines: Vec<&str> = old.split('\n').collect();
    let new_lines: Vec<&str> = new.split('\n').collect();
    if old_lines.len() == new_lines.len() && old_lines.len() > 1 {
        let mut out = Vec::new();
        let mut line_utf16 = 0usize;
        for (ol, nl) in old_lines.iter().zip(&new_lines) {
            if ol != nl {
                for mut h in diff_block(ol, nl) {
                    h.start += line_utf16;
                    out.push(h);
                }
            }
            line_utf16 += ol.encode_utf16().count() + 1; // +1 for '\n'
        }
        return out;
    }
    diff_block(old, new)
}

fn diff_block(old: &str, new: &str) -> Vec<Hunk> {
    if old == new {
        return Vec::new();
    }
    // Trim the common start and end so long texts with a few changes stay cheap.
    let a_all = tokens(old);
    let b_all = tokens(new);
    let pre = a_all.iter().zip(&b_all).take_while(|(x, y)| x == y).count();
    let max_suf = a_all.len().min(b_all.len()) - pre;
    let suf = a_all
        .iter()
        .rev()
        .zip(b_all.iter().rev())
        .take(max_suf)
        .take_while(|(x, y)| x == y)
        .count();
    let a = &a_all[pre..a_all.len() - suf];
    let b = &b_all[pre..b_all.len() - suf];
    let base_byte: usize = a_all[..pre].iter().map(|t| t.len()).sum();

    // Pairs of matching token indexes, by longest common subsequence; one big hunk when the
    // middle is too large to compare cheaply.
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    if a.len().saturating_mul(b.len()) <= 4_000_000 {
        let (n, m) = (a.len(), b.len());
        let mut len = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                len[i * (m + 1) + j] = if a[i] == b[j] {
                    len[(i + 1) * (m + 1) + j + 1] + 1
                } else {
                    len[(i + 1) * (m + 1) + j].max(len[i * (m + 1) + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if a[i] == b[j] {
                pairs.push((i, j));
                i += 1;
                j += 1;
            } else if len[(i + 1) * (m + 1) + j] >= len[i * (m + 1) + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    pairs.push((a.len(), b.len()));

    let mut hunks = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut byte = base_byte;
    for (pi, pj) in pairs {
        if pi > i || pj > j {
            let old_part: String = a[i..pi].concat();
            let new_part: String = b[j..pj].concat();
            hunks.push(Hunk {
                start: rules::utf16_offset(old, byte),
                old: old_part.clone(),
                new: new_part,
            });
            byte += old_part.len();
        }
        if pi < a.len() {
            byte += a[pi].len();
        }
        i = pi + 1;
        j = pj + 1;
    }
    merge_reorganized_hunks(old, hunks)
}

/// Coalesce adjacent hunks that have no real unchanged words between them (spaces matched
/// incidentally by token LCS between consecutive replaced words), then merge adjacent large
/// hunks (swapped sentences) separated only by 1–2 incidental matching words (like "the" or
/// "a"). Small word-level typos separated by unchanged words still keep crisp per-word hunks.
fn merge_reorganized_hunks(old: &str, hunks: Vec<Hunk>) -> Vec<Hunk> {
    if hunks.len() < 2 {
        return hunks;
    }
    let words = |s: &str| s.split_whitespace().count();
    let units: Vec<u16> = old.encode_utf16().collect();
    // Pass 1: merge runs of 4+ consecutive replaced words separated only by whitespace (a swapped
    // clause or sentence where token LCS matched only spaces), while leaving 2–3 adjacent typos
    // (such as "tomorow becuase it's" or "a eror") as separate word-level hunks.
    let mut pass1: Vec<Hunk> = Vec::with_capacity(hunks.len());
    let mut i = 0;
    while i < hunks.len() {
        let mut end = i + 1;
        while end < hunks.len() {
            let prev = &hunks[end - 1];
            let cur = &hunks[end];
            let prev_end = prev.start + prev.old.encode_utf16().count();
            if cur.start < prev_end || cur.start > units.len() {
                break;
            }
            let bridge = String::from_utf16_lossy(&units[prev_end..cur.start]);
            if bridge.contains('\n') || !bridge.trim().is_empty() {
                break;
            }
            end += 1;
        }
        let run = &hunks[i..end];
        let run_words_old: usize = run.iter().map(|h| words(&h.old)).sum();
        let run_words_new: usize = run.iter().map(|h| words(&h.new)).sum();
        if run.len() >= 2 && (run.len() >= 4 || run_words_old >= 4 || run_words_new >= 4) {
            let mut merged = run[0].clone();
            for h in &run[1..] {
                let prev_end = merged.start + merged.old.encode_utf16().count();
                let bridge = String::from_utf16_lossy(&units[prev_end..h.start]);
                merged.old.push_str(&bridge);
                merged.old.push_str(&h.old);
                merged.new.push_str(&bridge);
                merged.new.push_str(&h.new);
            }
            pass1.push(merged);
        } else {
            pass1.extend_from_slice(run);
        }
        i = end;
    }
    // Pass 2: merge adjacent large hunks bridged by at most 2 incidental matching words.
    let mut out: Vec<Hunk> = Vec::with_capacity(pass1.len());
    for h in pass1 {
        if let Some(prev) = out.last_mut() {
            let prev_end = prev.start + prev.old.encode_utf16().count();
            if h.start >= prev_end && h.start <= units.len() {
                let bridge = String::from_utf16_lossy(&units[prev_end..h.start]);
                let prev_big = words(&prev.old) >= 3 || words(&prev.new) >= 3;
                let cur_big = words(&h.old) >= 3 || words(&h.new) >= 3;
                if prev_big && cur_big && words(&bridge) <= 2 && !bridge.contains('\n') {
                    prev.old.push_str(&bridge);
                    prev.old.push_str(&h.old);
                    prev.new.push_str(&bridge);
                    prev.new.push_str(&h.new);
                    continue;
                }
            }
        }
        out.push(h);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Category;

    fn alert(text: &str, word: &str, fix: &str) -> Alert {
        let byte = text.find(word).unwrap();
        Alert {
            location: rules::utf16_offset(text, byte),
            length: word.encode_utf16().count(),
            category: Category::Correctness,
            title: "Spelling".into(),
            explanation: String::new(),
            replacements: vec![fix.into()],
            covered: word.into(),
        }
    }

    fn apply(text: &str, hunks: &[Hunk]) -> String {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        for h in hunks.iter().rev() {
            let n = h.old.encode_utf16().count();
            units.splice(h.start..h.start + n, h.new.encode_utf16());
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn diff_round_trips() {
        let cases = [
            ("Their going too the store.", "They're going to the store."),
            ("It is really very long.", "It is long."),
            ("same", "same"),
            ("a b c", "x b y z"),
            ("Café is nice ok", "Café was nice, ok"),
        ];
        for (old, new) in cases {
            let h = diff(old, new);
            assert_eq!(apply(old, &h), new, "{old} -> {new}: {h:?}");
        }
    }

    #[test]
    fn diff_marks_words() {
        let h = diff("Their going too the store.", "They're going to the store.");
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].old.as_str(), h[0].new.as_str()), ("Their", "They're"));
        assert_eq!((h[1].old.as_str(), h[1].new.as_str()), ("too", "to"));
    }

    #[test]
    fn plan_keeps_what_only_the_author_knows() {
        let text = "We met anyone. He agreed.";
        let mut unclear = alert(text, "He", "");
        unclear.title = "Unclear meaning".into();
        unclear.replacements.clear();
        let first = vec![alert(text, "anyone", "everyone"), unclear];
        // The re-check names nothing: "He" is still unsettled, so it stays listed, moved.
        let plan = plan(text, (0, text.encode_utf16().count()), first, 4, &mut |_| vec![]);
        assert_eq!(plan.text, "We met everyone. He agreed.");
        assert_eq!(plan.remaining.len(), 1);
        assert_eq!((plan.remaining[0].covered.as_str(), plan.remaining[0].location), ("He", 17));
    }

    #[test]
    fn plan_repeats_until_clean() {
        let text = "I has a eror here.";
        let first = vec![alert(text, "has", "have"), alert(text, "eror", "error")];
        // The second round finds "a" before "error".
        let mut check = |t: &str| {
            if t.contains("a error") { vec![alert(t, "a ", "an ")] } else { vec![] }
        };
        let p = plan(text, (0, text.encode_utf16().count()), first, 4, &mut check);
        assert_eq!(p.text, "I have an error here.");
        assert!(p.remaining.is_empty());
        assert_eq!(apply(text, &p.hunks), p.text);
    }

    #[test]
    fn plan_keeps_outside_the_range() {
        let text = "One eror. Two eror.";
        let alerts = vec![alert(text, "eror", "error"), {
            let mut a = alert(text, "Two eror", "Two error");
            a.location = 10;
            a
        }];
        let p = plan(text, (0, 9), alerts, 3, &mut |_| vec![]);
        assert_eq!(p.text, "One error. Two eror.");
        assert_eq!(p.range, (0, 10));
    }

    #[test]
    fn bundles_group_one_sentence() {
        let text = "Their going too the store. I has a idea.";
        let mut alerts = vec![
            alert(text, "Their", "They're"),
            alert(text, "too", "to"),
            alert(text, "has", "have"),
        ];
        alerts.push({
            let mut a = alert(text, "idea", "idea");
            a.category = Category::Clarity;
            a
        });
        let b = bundles(text, &alerts);
        assert_eq!(b, vec![vec![0, 1], vec![2], vec![3]]);
        assert_eq!(sentence_range(text, 30), (27, 40));
    }

    #[test]
    fn unfixable_alerts_are_reported() {
        let text = "This sentence is long.";
        let mut a = alert(text, "long", "long");
        a.replacements.clear();
        let p = plan(text, (0, 22), vec![a], 3, &mut |_| vec![]);
        assert_eq!(p.text, text);
        assert_eq!(p.remaining.len(), 1);
        assert!(p.hunks.is_empty());
    }

    #[test]
    fn diff_long_document_line_by_line_never_crosses_newlines() {
        let old: String = (1..=60)
            .map(|i| format!("Line {i}: Their going to fix the \u{a0}big eror in item {i}."))
            .collect::<Vec<_>>()
            .join("\n");
        let new: String = (1..=60)
            .map(|i| format!("Line {i}: They're going to fix the big error in item {i}."))
            .collect::<Vec<_>>()
            .join("\n");
        let hunks = diff(&old, &new);
        assert_eq!(hunks.len(), 180); // 3 hunks per line x 60 lines
        assert!(hunks.iter().all(|h| !h.old.contains('\n') && !h.new.contains('\n')));
        assert_eq!(apply(&old, &hunks), new);
    }

    #[test]
    fn bundles_keep_multiline_reorganization_standalone() {
        let text = "Topic A one. Topic B one.\nTopic B two. Topic A two.";
        let reorg = Alert {
            location: 0,
            length: text.encode_utf16().count(),
            category: Category::Correctness,
            title: "Reorganize paragraphs".into(),
            explanation: String::new(),
            replacements: vec!["Topic A one. Topic A two.\nTopic B two. Topic B one.".into()],
            covered: text.into(),
        };
        assert_eq!(bundles(text, &[reorg]), vec![vec![0]]);
    }

    #[test]
    fn diff_reorganized_paragraphs_stays_line_scoped_and_round_trips() {
        let old = "Making sourdough bread at home require patience. Worn out brake pads makes a loud squealing noise whenever you presses the pedal. The dough must be folded several times.\nA vehicles braking system relies on friction. If the kitchen tempereture is too cold, the wild yeast will not ferment the flour quick enough. Ignoring a spongy brake pedal is dangerous.";
        let new = "Making sourdough bread at home requires patience. If the kitchen temperature is too cold, the wild yeast will not ferment the flour quickly enough. The dough must be folded several times.\nA vehicle's braking system relies on friction. Worn-out brake pads make a loud squealing noise whenever you press the pedal. Ignoring a spongy brake pedal is dangerous.";
        let hunks = diff(old, new);
        assert!(hunks.iter().all(|h| !h.old.contains('\n') && !h.new.contains('\n')));
        assert!(hunks.len() <= 6, "expected clean sentence-level hunks, got {}: {hunks:?}", hunks.len());
        assert_eq!(apply(old, &hunks), new);
    }

    #[test]
    fn match_paragraph_breaks_preserves_single_double_mixed_and_crlf() {
        assert_eq!(match_paragraph_breaks("A.\nB.", "A1.\n\nB1."), "A1.\nB1.");
        assert_eq!(match_paragraph_breaks("A.\n\nB.", "A1.\nB1."), "A1.\n\nB1.");
        assert_eq!(match_paragraph_breaks("A.\n\n\nB.", "A1.\nB1."), "A1.\n\n\nB1.");
        assert_eq!(match_paragraph_breaks("Title\nA.\n\nB.", "Title\nA1.\nB1."), "Title\nA1.\n\nB1.");
        assert_eq!(match_paragraph_breaks("A.\r\n\r\nB.", "A1.\nB1."), "A1.\r\n\r\nB1.");
        assert_eq!(match_paragraph_breaks("Single line.", "Single fixed."), "Single fixed.");
    }

    #[test]
    fn match_paragraph_breaks_preserves_whitespace_and_zwsp_blank_lines_without_diff_touching_them() {
        for sep in ["\n \n", "\n\t\n", "\n\u{a0}\n", "\n\u{200b}\n", "\n\u{feff}\n", "\r\n \r\n"] {
            let orig = format!("First para.{sep}Second para.");
            let fixed = match_paragraph_breaks(&orig, "First fixed.\nSecond fixed.");
            let want = format!("First fixed.{sep}Second fixed.");
            assert_eq!(fixed, want, "sep={sep:?}");
            let hunks = diff(&orig, &fixed);
            assert!(!hunks.is_empty());
            assert!(
                hunks.iter().all(|h| !h.old.contains('\n') && !h.new.contains('\n') && !is_blank_line(&h.old)),
                "sep={sep:?} emitted hunk touching blank line: {hunks:?}"
            );
            assert_eq!(apply(&orig, &hunks), want, "sep={sep:?}");
        }
        // Leading/trailing blank lines stay intact.
        assert_eq!(
            match_paragraph_breaks("\nA.\n\nB.\n", "A1.\nB1."),
            "\nA1.\n\nB1.\n"
        );
    }

    #[test]
    fn diff_garden_aquarium_reorganization_preserves_single_and_double_newlines() {
        let p1_old = "Starting a backyard vegetable garden begin with choosing a sunny spot that recieve at least six hours of direct light. Untreated tap water contain chlorine that can quick harm a fishs delicate gills. You should space each tomato seedling far enough apart so air can circulat freely around it's leaves. Checking the water tempereture daily is neccessary to keep tropical species healthy and stress free. Finally, spreading a thick layer of mulch keep weeds from taking over you're garden beds.";
        let p2_old = "Setting up a freshwater aquarium require patience and a understanding of the nitrogen cycle. Mixing organic compost into the soil help the roots absorb esential nutrients more effective. A reliable filter remove solid waste while hosting benificial bacteria that breaks down toxic ammonia. Watering the plants early in the morning reduce evaporation and prevent fungal diseases from spreding. Introducing too many fish at once will definately overload the tank and causes dangerous chemical spikes.";
        let p1_new = "Starting a backyard vegetable garden begins with choosing a sunny spot that receives at least six hours of direct light. Mixing organic compost into the soil helps the roots absorb essential nutrients more effectively. You should space each tomato seedling far enough apart so air can circulate freely around its leaves. Watering the plants early in the morning reduces evaporation and prevents fungal diseases from spreading. Finally, spreading a thick layer of mulch keeps weeds from taking over your garden beds.";
        let p2_new = "Setting up a freshwater aquarium requires patience and an understanding of the nitrogen cycle. Untreated tap water contains chlorine that can quickly harm a fish's delicate gills. A reliable filter removes solid waste while hosting beneficial bacteria that break down toxic ammonia. Checking the water temperature daily is necessary to keep tropical species healthy and stress-free. Introducing too many fish at once will definitely overload the tank and cause dangerous chemical spikes.";

        for sep in ["\n", "\n\n"] {
            let old = format!("{p1_old}{sep}{p2_old}");
            let new = format!("{p1_new}{sep}{p2_new}");
            let hunks = diff(&old, &new);
            assert!(!hunks.is_empty());
            assert!(hunks.iter().all(|h| !h.old.contains('\n') && !h.new.contains('\n')), "sep={sep:?} crossed newline: {hunks:?}");
            let applied = apply(&old, &hunks);
            assert_eq!(applied, new, "sep={sep:?}");
            assert!(applied.contains(sep));
        }
    }
}
