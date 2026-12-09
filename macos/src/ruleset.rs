//! The operator's rule set (`ruleset.json`, version 1.0): spelling, grammar, punctuation,
//! clarity, engagement, delivery, consistency and inclusive-language rules with severities,
//! word lists and profiles.
//!
//! Rules whose detector is a list, a substitution or a pattern run here, offline. Rules that
//! need a parse or a language model (dependency, coref, ml, lm) are given to the model
//! proofreader as instructions (`model_instructions`), so every rule in the file is applied.
//!
//! Severity: "error" and "warning" are flagged; "style" only when a profile in Settings
//! (`profile`, e.g. "formal" or "email,technical") raises it. A profile can also turn a rule
//! "off". Suggestions that need the writer's judgment (removing a hedge or a filler word,
//! style rules) come as `Category::Style`, which Fix all leaves for the writer to accept.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use crate::rules::{in_opaque_region, utf16_offset, Alert, Category};

const JSON: &str = include_str!("ruleset.json");

/// What the Rust side detects; everything else goes to the model.
const LOCAL: [&str; 47] = [
    "SP-005", "SP-006", "SP-007", "SP-008", "SP-010", "GR-002", "GR-006", "GR-018", "GR-019", "GR-020",
    "GR-021", "PU-007", "PU-011", "PU-012", "PU-013", "PU-014", "PU-015", "PU-016", "CL-001", "CL-002",
    "CL-004", "CL-005", "CL-006", "CL-007", "CL-009", "CL-011", "CL-012", "CL-014", "EN-001", "EN-002",
    "EN-004", "EN-005", "EN-006", "DE-001", "DE-004", "DE-005", "DE-006", "DE-007", "DE-008", "CO-001",
    "CO-007", "CO-009", "IN-001", "IN-003", "IN-004", "IN-005", "SP-009",
];

pub struct RuleSet {
    json: Value,
    rules: HashMap<String, Value>,
}

fn set() -> &'static RuleSet {
    static SET: OnceLock<RuleSet> = OnceLock::new();
    SET.get_or_init(|| {
        let json: Value = serde_json::from_str(JSON).expect("ruleset.json is valid JSON");
        let rules = json["rules"]
            .as_array()
            .map(|a| a.iter().filter_map(|r| Some((r["id"].as_str()?.to_string(), r.clone()))).collect())
            .unwrap_or_default();
        RuleSet { json, rules }
    })
}

/// Severity of a rule after the profiles: "error", "warning", "style" or "off".
fn severity(id: &str, profiles: &[String]) -> String {
    let s = set();
    let mut sev = s.rules.get(id).and_then(|r| r["severity"].as_str()).unwrap_or("off").to_string();
    for p in profiles {
        if let Some(v) = s.json["profiles"][p.as_str()][id].as_str() {
            sev = v.to_string();
        }
    }
    sev
}

fn profiles() -> Vec<String> {
    crate::settings::load()
        .profile
        .split([',', ' '])
        .filter(|p| !p.is_empty())
        .map(|p| p.trim().to_lowercase())
        .collect()
}

fn category(id: &str, sev: &str, judgment: bool) -> Category {
    if sev == "style" || judgment {
        return Category::Style;
    }
    match set().rules.get(id).and_then(|r| r["category"].as_str()).unwrap_or("") {
        "spelling" | "grammar" | "punctuation" => Category::Correctness,
        "clarity" | "consistency" => Category::Clarity,
        "engagement" => Category::Engagement,
        _ => Category::Delivery,
    }
}

/// Collects the alerts for one text.
struct Out<'a> {
    text: &'a str,
    lower: String,
    profiles: Vec<String>,
    alerts: Vec<Alert>,
}

impl Out<'_> {
    fn on(&self, id: &str) -> Option<String> {
        let sev = severity(id, &self.profiles);
        (sev == "error" || sev == "warning" || (sev == "style" && self.raised(id))).then_some(sev)
    }

    /// A style rule counts only when a chosen profile names it.
    fn raised(&self, id: &str) -> bool {
        self.profiles.iter().any(|p| set().json["profiles"][p.as_str()][id].as_str() == Some("style"))
    }

    fn push(&mut self, id: &str, start: usize, end: usize, fix: Option<String>, judgment: bool) {
        let Some(sev) = self.on(id) else { return };
        if end <= start || end > self.text.len() || in_opaque_region(self.text, start) {
            return;
        }
        let rule = &set().rules[id];
        let name = rule["name"].as_str().unwrap_or(id).to_string();
        let explain = format!("{} ({id})", rule["rule"].as_str().unwrap_or(""));
        let loc = utf16_offset(self.text, start);
        let len = utf16_offset(self.text, end) - loc;
        if self.alerts.iter().any(|a| a.location < loc + len && loc < a.location + a.length) {
            return;
        }
        self.alerts.push(Alert {
            location: loc,
            length: len,
            category: category(id, &sev, judgment),
            title: name,
            explanation: explain,
            replacements: fix.into_iter().collect(),
            covered: self.text[start..end].to_string(),
        });
    }

    /// Every whole-word, case-insensitive match of `phrase`.
    fn find(&self, phrase: &str) -> Vec<(usize, usize)> {
        let p = phrase.to_lowercase();
        let mut out = Vec::new();
        if p.is_empty() || self.lower.len() != self.text.len() {
            return out;
        }
        let mut from = 0;
        while let Some(pos) = self.lower[from..].find(&p) {
            let (s, e) = (from + pos, from + pos + p.len());
            from = s + 1;
            while !self.lower.is_char_boundary(from) {
                from += 1;
            }
            let before = self.lower[..s].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
            let after = self.lower[e..].chars().next().is_none_or(|c| !c.is_alphanumeric());
            if before && after {
                out.push((s, e));
            }
        }
        out
    }

    /// The span to delete for a removed phrase: with the space after it (or before it at the
    /// end of a sentence), and a comma right after it ("To be honest, ").
    fn removal(&self, s: usize, e: usize) -> (usize, usize) {
        let rest = &self.text[e..];
        if rest.starts_with(", ") {
            return (s, e + 2);
        }
        if rest.starts_with(' ') {
            return (s, e + 1);
        }
        if self.text[..s].ends_with(' ') {
            return (s - 1, e);
        }
        (s, e)
    }

    /// Replace each key of a map with its value (an empty value deletes the phrase).
    fn substitute(&mut self, id: &str, map: &serde_json::Map<String, Value>) {
        if self.on(id).is_none() {
            return;
        }
        for (from, to) in map {
            let to = to.as_str().unwrap_or("");
            for (s, e) in self.find(from) {
                if to.is_empty() {
                    let (s, e) = self.removal(s, e);
                    self.push(id, s, e, Some(String::new()), false);
                } else {
                    self.push(id, s, e, Some(to.to_string()), false);
                }
            }
        }
    }

    /// Flag each phrase of a list; with `remove`, offer to delete it.
    fn flag(&mut self, id: &str, list: &[Value], remove: bool) {
        if self.on(id).is_none() {
            return;
        }
        for w in list.iter().filter_map(|v| v.as_str()) {
            for (s, e) in self.find(w) {
                if remove {
                    let (s, e) = self.removal(s, e);
                    self.push(id, s, e, Some(String::new()), true);
                } else {
                    self.push(id, s, e, None, true);
                }
            }
        }
    }
}

fn list(name: &str) -> &'static Value {
    &set().json["lists"][name]
}

fn rule_field(id: &str, field: &str) -> &'static Value {
    &set().rules[id][field]
}

const DAYS_MONTHS: [&str; 33] = [
    "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february",
    "april", "june", "july", "august", "september", "october", "november", "december", "english",
    "spanish", "french", "german", "italian", "portuguese", "chinese", "japanese", "korean", "russian",
    "arabic", "american", "british", "canadian", "mexican", "european",
];

const BRANDS: [&str; 22] = [
    "JavaScript", "TypeScript", "iPhone", "iPad", "iOS", "macOS", "GitHub", "YouTube", "LinkedIn",
    "PowerPoint", "PayPal", "WordPress", "PostgreSQL", "MySQL", "OneDrive", "SharePoint", "Microsoft",
    "Google", "Gmail", "Outlook", "Excel", "Windows",
];

const IRREGULAR: [(&str, &str); 22] = [
    ("has went", "has gone"), ("have went", "have gone"), ("had went", "had gone"), ("brung", "brought"),
    ("buyed", "bought"), ("catched", "caught"), ("teached", "taught"), ("thinked", "thought"),
    ("bringed", "brought"), ("seeked", "sought"), ("has ate", "has eaten"), ("have ate", "have eaten"),
    ("has saw", "has seen"), ("have saw", "have seen"), ("has did", "has done"), ("have did", "have done"),
    ("has wrote", "has written"), ("have wrote", "have written"), ("has came", "has come"),
    ("have came", "have come"), ("has drank", "has drunk"), ("have drank", "have drunk"),
];

const MODALS: [&str; 9] = ["can", "could", "will", "would", "shall", "should", "may", "might", "must"];

/// Every local rule's suggestions for `text`, in reading order.
pub fn analyze(text: &str) -> Vec<Alert> {
    let mut o = Out { text, lower: text.to_lowercase(), profiles: profiles(), alerts: Vec::new() };

    // Substitution lists and swaps.
    for (id, name) in [
        ("CL-001", "wordy_phrases"),
        ("CL-002", "redundant_phrases"),
        ("CL-009", "plain_words"),
        ("EN-001", "intensifiers"),
        ("DE-005", "jargon"),
        ("DE-006", "cliches"),
    ] {
        if let Some(m) = list(name).as_object() {
            o.substitute(id, m);
        }
    }
    for id in ["CL-012", "EN-005", "DE-001", "IN-001", "IN-003", "IN-004", "IN-005"] {
        // DE-001 is for formal writing only.
        if id == "DE-001" && !o.profiles.iter().any(|p| p == "formal" || p == "academic") {
            continue;
        }
        if let Some(m) = rule_field(id, "swap").as_object() {
            o.substitute(id, m);
        }
    }
    // Word lists: hedges, fillers and condescending words can be removed; the others are flagged.
    if let Some(l) = list("hedges").as_array() {
        o.flag("CL-006", l, true);
    }
    if let Some(l) = list("fillers").as_array() {
        o.flag("CL-011", l, true);
    }
    for (id, remove) in [("DE-008", true), ("DE-004", false), ("DE-007", false), ("EN-002", false)] {
        if let Some(l) = rule_field(id, "list").as_array() {
            o.flag(id, l, remove);
        }
    }

    // SP-006 days, months, languages, nationalities ("may" and "march" are left: also verbs).
    for w in DAYS_MONTHS {
        for (s, e) in o.find(w) {
            if o.text[s..e].chars().next().is_some_and(char::is_lowercase) {
                let mut cap = o.text[s..e].to_string();
                cap.replace_range(0..1, &cap[0..1].to_uppercase());
                o.push("SP-006", s, e, Some(cap), false);
            }
        }
    }
    // SP-005 brand casing.
    for b in BRANDS {
        for (s, e) in o.find(b) {
            if &o.text[s..e] != b {
                o.push("SP-005", s, e, Some(b.to_string()), false);
            }
        }
    }
    // SP-007 verb forms of login / setup / backup after "to", "please" or a modal.
    for (noun, verb) in [("login", "log in"), ("setup", "set up"), ("backup", "back up"), ("logout", "log out"), ("signup", "sign up")] {
        for (s, e) in o.find(noun) {
            let before = o.lower[..s].trim_end();
            let prev = before.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
            if prev == "to" || prev == "please" || MODALS.contains(&prev) {
                o.push("SP-007", s, e, Some(verb.to_string()), false);
            }
        }
    }
    // SP-008 en-GB spellings in en-US text.
    if let Some(m) = list("locale_variants_us_gb").as_object() {
        for (us, gb) in m {
            if let Some(gb) = gb.as_str() {
                for (s, e) in o.find(gb) {
                    o.push("SP-008", s, e, Some(us.clone()), false);
                }
            }
        }
    }
    // SP-010 joined words.
    for (from, to) in [("alot", "a lot"), ("eachother", "each other"), ("infact", "in fact"), ("aswell", "as well"), ("incase", "in case"), ("atleast", "at least")] {
        for (s, e) in o.find(from) {
            o.push("SP-010", s, e, Some(to.to_string()), false);
        }
    }
    // GR-002 "should of" and a third-person verb after a modal ("can goes").
    for m in MODALS {
        for (s, e) in o.find(&format!("{m} of")) {
            o.push("GR-002", s, e, Some(format!("{} have", &o.text[s..s + m.len()])), false);
        }
        for (third, base) in [("goes", "go"), ("does", "do"), ("has", "have"), ("makes", "make"), ("takes", "take"), ("gets", "get"), ("needs", "need"), ("wants", "want"), ("works", "work"), ("runs", "run"), ("says", "say"), ("sees", "see")] {
            for (s, e) in o.find(&format!("{m} {third}")) {
                o.push("GR-002", s, e, Some(format!("{} {base}", &o.text[s..s + m.len()])), false);
            }
        }
    }
    // GR-018 doubled comparatives and compared absolutes.
    for (s, e) in o.find("more").into_iter().chain(o.find("most")) {
        let rest = &o.lower[e..];
        let next: String = rest.trim_start().chars().take_while(|c| c.is_alphabetic()).collect();
        let gap = rest.len() - rest.trim_start().len();
        let end = e + gap + next.len();
        let doubled = (next.ends_with("er") || next.ends_with("est"))
            && ["easier", "harder", "faster", "better", "worse", "bigger", "smaller", "simpler", "larger", "cheaper", "easiest", "hardest", "fastest", "biggest", "simplest", "cheapest"].contains(&next.as_str());
        let absolute = ["unique", "perfect", "complete", "infinite", "final"].contains(&next.as_str());
        if (doubled || absolute) && gap > 0 {
            let fix = o.text[e + gap..end].to_string();
            o.push("GR-018", s, end, Some(fix), false);
        }
    }
    // GR-019 "less" before a plural count noun.
    for (s, e) in o.find("less") {
        let rest = &o.lower[e..];
        let next: String = rest.trim_start().chars().take_while(|c| c.is_alphabetic()).collect();
        if ["people", "errors", "items", "users", "bugs", "mistakes", "words", "cars", "files", "emails", "tickets", "issues", "calls", "hours", "days", "steps", "options", "changes"].contains(&next.as_str()) {
            let fix = if o.text[s..e].starts_with('L') { "Fewer" } else { "fewer" };
            o.push("GR-019", s, e, Some(fix.to_string()), false);
        }
    }
    // GR-020 irregular verbs.
    for (from, to) in IRREGULAR {
        for (s, e) in o.find(from) {
            o.push("GR-020", s, e, Some(to.to_string()), false);
        }
    }
    // GR-021 "lay down" with no object.
    for (s, e) in o.find("lay down") {
        let prev = o.lower[..s].trim_end().rsplit(' ').next().unwrap_or("");
        if ["to", "i", "will", "can", "must", "should", "please", "you", "we", "they"].contains(&prev) {
            o.push("GR-021", s, e, Some("lie down".into()), false);
        }
    }
    let bytes = text.as_bytes();
    // PU-007 apostrophe in decades and acronym plurals: 1990's, API's.
    for (i, w) in text.split_inclusive(char::is_whitespace).scan(0, |at, w| { let s = *at; *at += w.len(); Some((s, w)) }) {
        let word = w.trim_end().trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if let Some(stem) = word.strip_suffix("'s").or_else(|| word.strip_suffix("’s")) {
            let decade = stem.len() == 4 && stem.chars().all(|c| c.is_ascii_digit());
            let acronym = stem.len() >= 2 && stem.chars().all(|c| c.is_ascii_uppercase());
            if decade || acronym {
                o.push("PU-007", i, i + word.len(), Some(format!("{stem}s")), false);
            }
        }
    }
    // PU-011 no hyphen after an -ly adverb: "highly-rated".
    for (i, _) in text.match_indices("ly-") {
        let start = text[..i].rfind(|c: char| !c.is_alphabetic()).map(|p| p + 1).unwrap_or(0);
        let adverb = &text[start..i + 2];
        if adverb.len() > 4 && !["family", "only", "early", "daily", "weekly", "monthly", "yearly", "friendly", "holy", "ugly"].contains(&adverb.to_lowercase().as_str()) {
            o.push("PU-011", start, i + 3, Some(format!("{adverb} ")), false);
        }
    }
    // PU-012 numeric ranges written with a spaced hyphen: "10 - 20".
    for (i, _) in text.match_indices(" - ") {
        let left = text[..i].chars().next_back().is_some_and(|c| c.is_ascii_digit());
        let right = text[i + 3..].chars().next().is_some_and(|c| c.is_ascii_digit());
        if left && right {
            o.push("PU-012", i, i + 3, Some(" to ".into()), false);
        }
    }
    // PU-013 a space before , ; : ? ! (the full stop is left to the existing spacing rule).
    for (i, c) in text.char_indices() {
        if matches!(c, ',' | ';' | ':' | '?' | '!') && i > 0 && bytes[i - 1] == b' ' {
            let start = text[..i].trim_end_matches(' ').len();
            if start > 0 && !text[..start].ends_with('\n') {
                o.push("PU-013", start, i + 1, Some(c.to_string()), false);
            }
        }
    }
    // PU-014 doubled or mixed end marks: "??", "?!", "!?" (three or more "!" are left alone).
    for (i, _) in text.match_indices(['?', '!']) {
        let pair = &text[i..text.len().min(i + 2)];
        if matches!(pair, "??" | "?!" | "!?") && !text[i + 2..].starts_with(['?', '!']) && (i == 0 || !text[..i].ends_with(['?', '!'])) {
            o.push("PU-014", i, i + 2, Some(pair[..1].to_string()), false);
        }
    }
    // PU-015 more than one "!" per 100 words (style).
    let words = text.split_whitespace().count().max(1);
    let bangs: Vec<usize> = text.match_indices('!').map(|(i, _)| i).collect();
    if bangs.len() * 100 > words && bangs.len() > 1 {
        for &i in &bangs[1..] {
            o.push("PU-015", i, i + 1, Some(".".into()), true);
        }
    }
    // PU-016 unmatched brackets.
    let mut stack: Vec<(char, usize)> = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' | '{' => stack.push((c, i)),
            ')' | ']' | '}' => {
                let want = match c { ')' => '(', ']' => '[', _ => '{' };
                if stack.last().is_some_and(|(o, _)| *o == want) {
                    stack.pop();
                } else if !text[..i].trim_end().ends_with(|ch: char| ch.is_ascii_digit() || ch.is_ascii_lowercase()) || i == 0 {
                    // A closing mark after a list number ("1)") is a label, not a bracket.
                    o.push("PU-016", i, i + 1, None, false);
                }
            }
            _ => {}
        }
    }
    for (_, i) in stack {
        o.push("PU-016", i, i + 1, None, false);
    }
    // CL-004 hidden verbs: light verb + a/an/the + nominalization.
    for lv in ["make", "makes", "made", "give", "gives", "gave", "perform", "performs", "performed", "conduct", "conducts", "conducted", "provide", "provides", "provided", "reach", "reached", "take", "takes", "took"] {
        for (s, e) in o.find(lv) {
            let rest = &o.lower[e..];
            let mut it = rest.split_whitespace();
            let (Some(det), Some(noun)) = (it.next(), it.next()) else { continue };
            let noun = noun.trim_end_matches(|c: char| !c.is_alphabetic());
            if !["a", "an", "the"].contains(&det) {
                continue;
            }
            let verb = match noun {
                "decision" => "decide",
                "analysis" => "analyze",
                "investigation" => "investigate",
                "recommendation" => "recommend",
                "assessment" => "assess",
                "suggestion" => "suggest",
                "review" => "review",
                "conclusion" => "conclude",
                "payment" => "pay",
                "improvement" => "improve",
                "agreement" => "agree",
                "contribution" => "contribute",
                _ => continue,
            };
            let end = e + rest.find(noun).map(|p| p + noun.len()).unwrap_or(0);
            o.push("CL-004", s, end, Some(verb.to_string()), false);
        }
    }
    // CL-005 expletive openers, CL-014 shall, EN-006 weak openers (style rules).
    for (i, s) in sentence_starts(text) {
        let rest = o.lower[i..].to_string();
        for p in ["there is ", "there are ", "there was ", "there were "] {
            if rest.starts_with(p) {
                o.push("CL-005", i, i + p.len() - 1, None, true);
            }
        }
        for p in ["so, ", "well, ", "basically, "] {
            if rest.starts_with(p) {
                o.push("EN-006", i, i + p.len(), Some(String::new()), true);
            }
        }
        let _ = s;
    }
    for (s, e) in o.find("shall") {
        let fix = if o.text[s..e].starts_with('S') { "Must" } else { "must" };
        o.push("CL-014", s, e, Some(fix.into()), true);
    }
    // CL-007 long sentences (over 25 words).
    let starts = sentence_starts(text);
    for (k, &(i, _)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map(|s| s.0).unwrap_or(text.len());
        let sentence = text[i..end].trim_end();
        if sentence.split_whitespace().count() > 25 {
            o.push("CL-007", i, i + sentence.len(), None, true);
        }
    }
    // EN-004 three sentences in a row starting with the same word (style).
    for w in starts.windows(3) {
        let first = |i: usize| o.lower[i..].split_whitespace().next().unwrap_or("").to_string();
        if !first(w[0].0).is_empty() && first(w[0].0) == first(w[1].0) && first(w[1].0) == first(w[2].0) {
            let i = w[2].0;
            let len = first(i).len();
            o.push("EN-004", i, i + len, None, true);
        }
    }
    // CO-001 / CO-009 one spelling of a term per document: the less used form is flagged.
    for (a, b) in [("email", "e-mail"), ("online", "on-line"), ("website", "web site"), ("US", "U.S."), ("e.g.", "eg"), ("i.e.", "ie")] {
        let (na, nb) = (o.find(a), o.find(b));
        if !na.is_empty() && !nb.is_empty() {
            let (minor, major, id) = if na.len() >= nb.len() { (nb, a, "CO-001") } else { (na, b, "CO-001") };
            let id = if a == "US" || a == "e.g." || a == "i.e." { "CO-009" } else { id };
            for (s, e) in minor {
                o.push(id, s, e, Some(major.to_string()), false);
            }
        }
    }
    // CO-007 straight and curly apostrophes mixed: the minority is flagged.
    let straight: Vec<usize> = text.match_indices('\'').map(|(i, _)| i).collect();
    let curly: Vec<usize> = text.match_indices('’').map(|(i, _)| i).collect();
    if !straight.is_empty() && !curly.is_empty() {
        if straight.len() < curly.len() {
            for i in straight {
                o.push("CO-007", i, i + 1, Some("’".into()), false);
            }
        } else {
            for i in curly {
                o.push("CO-007", i, i + '’'.len_utf8(), Some("'".into()), false);
            }
        }
    }
    let mut out = o.alerts;
    out.sort_by_key(|a| a.location);
    out
}

/// Byte offsets where sentences start (after . ! ? or a line break, past spaces).
fn sentence_starts(text: &str) -> Vec<(usize, ())> {
    let mut starts = vec![0];
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (k, &(i, c)) in chars.iter().enumerate() {
        if c == '\n' || (matches!(c, '.' | '!' | '?') && chars.get(k + 1).is_none_or(|(_, n)| n.is_whitespace())) {
            starts.push(i + c.len_utf8());
        }
    }
    starts
        .into_iter()
        .map(|s| s + text[s..].len() - text[s..].trim_start().len())
        .filter(|&s| s < text.len())
        .map(|s| (s, ()))
        .collect()
}

/// The rules the model proofreader applies: every rule not detected here, with its example,
/// minus style rules no profile raised and rules a profile turned off.
pub fn model_instructions() -> String {
    let profiles = profiles();
    let mut out = String::from("Apply these house rules (id: rule, then an example incorrect -> correct):\n");
    for r in set().json["rules"].as_array().into_iter().flatten() {
        let id = r["id"].as_str().unwrap_or("");
        if LOCAL.contains(&id) {
            continue;
        }
        let sev = severity(id, &profiles);
        if sev == "off" || (sev == "style" && !profiles.iter().any(|p| set().json["profiles"][p.as_str()][id].as_str() == Some("style"))) {
            continue;
        }
        out.push_str(&format!(
            "- {id} {}: {} e.g. \"{}\" -> \"{}\"\n",
            r["name"].as_str().unwrap_or(""),
            r["rule"].as_str().unwrap_or(""),
            r["incorrect"].as_str().unwrap_or(""),
            r["correct"].as_str().unwrap_or("")
        ));
    }
    out.push_str("Skip URLs, email addresses, file paths, code, handles, hashtags, version numbers and proper nouns. In \"reason\", start with the rule id.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apply each alert's first fix, from the end.
    fn fixed(text: &str) -> String {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let mut alerts = analyze(text);
        alerts.sort_by_key(|a| std::cmp::Reverse(a.location));
        for a in alerts {
            if let Some(r) = a.replacements.first() {
                units.splice(a.location..a.location + a.length, r.encode_utf16());
            }
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn the_rule_files_own_examples() {
        let cases = [
            ("javascript on an iphone", "JavaScript on an iPhone"),
            ("on monday in english", "on Monday in English"),
            ("Please login to the setup page.", "Please log in to the setup page."),
            ("organise the colour", "organize the color"),
            ("We talk alot to eachother.", "We talk a lot to each other."),
            ("She can goes. We should of left.", "She can go. We should have left."),
            ("more easier, most unique", "easier, unique"),
            ("less errors", "fewer errors"),
            ("He has went. She brung it.", "He has gone. She brought it."),
            ("I need to lay down.", "I need to lie down."),
            ("the 1990's, three API's", "the 1990s, three APIs"),
            ("a highly-rated app", "a highly rated app"),
            ("Is it ready??", "Is it ready?"),
            ("We met in order to plan.", "We met to plan."),
            ("prepay in advance", "prepay"),
            ("utilize, commence", "use, begin"),
            ("very big", "huge"),
            ("leverage our synergy", "use our cooperation"),
            ("at the end of the day", "ultimately"),
            ("Ask the chairman.", "Ask the chair."),
            ("a crazy idea", "a wild idea"),
            ("elderly users", "older users"),
            ("Add it to the whitelist.", "Add it to the allowlist."),
            ("make a decision", "decide"),
            ("Done ,next", "Done,next"),
        ];
        for (bad, good) in cases {
            assert_eq!(fixed(bad), good, "{bad}");
        }
    }

    #[test]
    fn judgment_rules_are_style() {
        let a = analyze("I think we should probably ship.");
        assert!(!a.is_empty());
        assert!(a.iter().all(|a| a.category == Category::Style));
        assert!(analyze("(see notes").iter().any(|a| a.title == "Unmatched brackets and quotes"));
    }

    #[test]
    fn plain_text_is_quiet() {
        assert!(analyze("Their is a eror in this sentense. We was late becuase of the meeting.").is_empty());
        assert!(analyze("Visit https://example.com/in-order-to or mail me@x.com today.").is_empty());
    }

    #[test]
    fn model_gets_the_other_rules() {
        let m = model_instructions();
        assert!(m.contains("GR-001") && m.contains("GR-011") && m.contains("PU-003"));
        assert!(m.contains("SP-011") && m.contains("Level 2"));
        assert!(!m.contains("CL-001") && !m.contains("GR-013"));
    }
}
