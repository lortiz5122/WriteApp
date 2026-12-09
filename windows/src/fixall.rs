//! "Fix all": apply every fixable suggestion, re-check the result, and repeat until nothing
//! fixable is left, so the preview shows exactly the text that Apply will produce and no new
//! suggestion appears after it. Direct Windows port of `macos/src/fixall.rs`.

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
    pub text: String,
    pub hunks: Vec<Hunk>,
    pub remaining: Vec<Alert>,
    pub range: (usize, usize),
}

pub fn fixable(a: &Alert) -> bool {
    a.category != rules::Category::Style && a.replacements.first().is_some_and(|r| *r != a.covered)
}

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
            || !crate::apply::same_text(&String::from_utf16_lossy(&units[a.location..stop]), &a.covered)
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
    Plan {
        hunks: diff(text, &cur),
        text: cur,
        remaining,
        range: (lo, hi),
    }
}

fn carry_unclear(before: &[Alert], found: &mut Vec<Alert>, text: &str) {
    for a in before
        .iter()
        .filter(|a| a.title == "Unclear meaning" && a.replacements.is_empty())
    {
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

pub fn sentence_range(text: &str, at: usize) -> (usize, usize) {
    let byte = rules::byte_index(text, at).min(text.len());
    let start = text[..byte].rfind(['.', '!', '?', '\n']).map(|i| i + 1).unwrap_or(0);
    let end = text[byte..]
        .find(['.', '!', '?', '\n'])
        .map(|i| byte + i + 1)
        .unwrap_or(text.len());
    let lead = text[start..end].len() - text[start..end].trim_start().len();
    (rules::utf16_offset(text, start + lead), rules::utf16_offset(text, end))
}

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

pub fn is_blank_line(line: &str) -> bool {
    line.chars()
        .all(|c| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}' | '\u{fffc}'))
}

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

pub fn paragraph_count(text: &str) -> usize {
    text.split('\n')
        .filter(|l| !is_blank_line(l.trim_end_matches('\r')))
        .count()
}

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
            line_utf16 += ol.encode_utf16().count() + 1;
        }
        return out;
    }
    diff_block(old, new)
}

fn diff_block(old: &str, new: &str) -> Vec<Hunk> {
    if old == new {
        return Vec::new();
    }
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

fn merge_reorganized_hunks(old: &str, hunks: Vec<Hunk>) -> Vec<Hunk> {
    if hunks.len() < 2 {
        return hunks;
    }
    let words = |s: &str| s.split_whitespace().count();
    let units: Vec<u16> = old.encode_utf16().collect();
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
    fn plan_repeats_until_clean() {
        let text = "I has a eror here.";
        let first = vec![alert(text, "has", "have"), alert(text, "eror", "error")];
        let mut check = |t: &str| {
            if t.contains("a error") {
                vec![alert(t, "a ", "an ")]
            } else {
                vec![]
            }
        };
        let p = plan(text, (0, text.encode_utf16().count()), first, 4, &mut check);
        assert_eq!(p.text, "I have an error here.");
        assert!(p.remaining.is_empty());
        assert_eq!(apply(text, &p.hunks), p.text);
    }

    #[test]
    fn match_paragraph_breaks_preserves_crlf_and_zwsp() {
        assert_eq!(match_paragraph_breaks("A.\r\n\r\nB.", "A1.\nB1."), "A1.\r\n\r\nB1.");
        assert_eq!(match_paragraph_breaks("A.\n\u{200b}\nB.", "A1.\nB1."), "A1.\n\u{200b}\nB1.");
    }
}
