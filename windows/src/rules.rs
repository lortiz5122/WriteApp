//! Local offline analysis engine: spelling via Windows' built-in ISpellChecker COM API
//! (en-US, backed by the Windows user dictionary), plus all deterministic grammar, clarity,
//! delivery and engagement rules from macOS `macos/src/rules.rs`.

use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Globalization::{
    ISpellChecker, ISpellCheckerFactory, ISpellingError, SpellCheckerFactory,
    CORRECTIVE_ACTION_NONE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Correctness,
    Clarity,
    Delivery,
    Engagement,
    Style,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::Correctness => "Correctness",
            Category::Clarity => "Clarity",
            Category::Delivery => "Delivery",
            Category::Engagement => "Engagement",
            Category::Style => "Style",
        }
    }

    /// 0 = red (Correctness), 1 = blue (Clarity), 2 = amber (Delivery), 3 = green (Engagement/Style).
    pub fn severity(self) -> usize {
        match self {
            Category::Correctness => 0,
            Category::Clarity => 1,
            Category::Delivery => 2,
            Category::Engagement | Category::Style => 3,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Alert {
    /// UTF-16 location and length, matching Win32/UIA ranges.
    pub location: usize,
    pub length: usize,
    pub category: Category,
    pub title: String,
    pub explanation: String,
    pub replacements: Vec<String>,
    pub covered: String,
}

impl Alert {
    pub fn best(&self) -> Option<&String> {
        self.replacements.first()
    }
}

pub fn utf16_offset(s: &str, byte: usize) -> usize {
    s[..byte].encode_utf16().count()
}

pub fn byte_index(text: &str, utf16: usize) -> usize {
    let mut count = 0;
    for (byte, ch) in text.char_indices() {
        if count >= utf16 {
            return byte;
        }
        count += ch.len_utf16();
    }
    text.len()
}

fn push(
    out: &mut Vec<Alert>,
    text: &str,
    start: usize,
    end: usize,
    category: Category,
    title: &str,
    explanation: &str,
    replacements: Vec<String>,
) {
    let loc = utf16_offset(text, start);
    let len = utf16_offset(text, end) - loc;
    out.push(Alert {
        location: loc,
        length: len,
        category,
        title: title.to_string(),
        explanation: explanation.to_string(),
        replacements,
        covered: text[start..end].to_string(),
    });
}

pub fn in_opaque_region(text: &str, idx: usize) -> bool {
    let idx = idx.min(text.len());
    let start = text[..idx]
        .rfind(char::is_whitespace)
        .map(|i| i + text[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let end = text[idx..]
        .find(char::is_whitespace)
        .map(|i| idx + i)
        .unwrap_or(text.len());
    let word = &text[start..end];
    word.contains("://")
        || word.contains('@')
        || word.starts_with("www.")
        || word.starts_with('/')
        || word.starts_with("--")
        || word.starts_with('#')
        || word.contains("()")
        || word.contains('{')
        || word.contains('_')
}

// ---------------------------------------------------------------- Windows ISpellChecker

static SPELL_LOCK: Mutex<()> = Mutex::new(());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn with_spell_checker<R>(f: impl FnOnce(&ISpellChecker) -> R) -> Option<R> {
    let _guard = SPELL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: ISpellCheckerFactory =
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let lang = wide("en-US");
        let checker = factory.CreateSpellChecker(PCWSTR(lang.as_ptr())).ok()?;
        Some(f(&checker))
    }
}

/// "Add to dictionary": adds the word to Windows' user spelling dictionary so every Windows app accepts it.
pub fn learn_word(word: &str) {
    let w = word.trim();
    if w.is_empty() {
        return;
    }
    let w16 = wide(w);
    let _ = with_spell_checker(|checker| unsafe {
        let _ = checker.Add(PCWSTR(w16.as_ptr()));
    });
}

fn spelled_right(word: &str) -> bool {
    let w16 = wide(word);
    with_spell_checker(|checker| unsafe {
        let Ok(errors) = checker.Check(PCWSTR(w16.as_ptr())) else {
            return true;
        };
        let mut err_opt: Option<ISpellingError> = None;
        if errors.Next(&mut err_opt) != S_OK {
            return true;
        }
        let Some(err) = err_opt else {
            return true;
        };
        err.CorrectiveAction().map_or(true, |a| a == CORRECTIVE_ACTION_NONE)
    })
    .unwrap_or(true)
}

pub fn clean_for_spelling(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let mut chars = line.char_indices().peekable();
        let bytes = line.as_bytes();
        let d_end = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let skip_prefix = if d_end > 0
            && bytes.get(d_end) == Some(&b'.')
            && bytes
                .get(d_end + 1)
                .is_some_and(|b| !b.is_ascii_whitespace() && !b.is_ascii_digit())
        {
            d_end + 1
        } else {
            0
        };
        for _ in 0..skip_prefix {
            out.push(' ');
            let _ = chars.next();
        }
        for (_, c) in chars {
            if ('\u{e000}'..='\u{f8ff}').contains(&c) {
                out.push(' ');
            } else {
                out.push(c);
            }
        }
    }
    out
}

pub fn spelling(text: &str, out: &mut Vec<Alert>) {
    let cleaned = clean_for_spelling(text);
    let w16 = wide(&cleaned);
    let _ = with_spell_checker(|checker| unsafe {
        let Ok(errors) = checker.Check(PCWSTR(w16.as_ptr())) else {
            return;
        };
        let mut guard = 0;
        while guard < 10_000 {
            guard += 1;
            let mut err_opt: Option<ISpellingError> = None;
            if errors.Next(&mut err_opt) != S_OK {
                break;
            }
            let Some(err) = err_opt else {
                break;
            };
            let Ok(action) = err.CorrectiveAction() else {
                continue;
            };
            if action == CORRECTIVE_ACTION_NONE {
                continue;
            }
            let Ok(start_u32) = err.StartIndex() else {
                continue;
            };
            let Ok(len_u32) = err.Length() else {
                continue;
            };
            let start = start_u32 as usize;
            let end = start + len_u32 as usize;
            if len_u32 == 0 || end >= w16.len() {
                continue;
            }
            let word = String::from_utf16_lossy(&w16[start..end]);
            if matches!(
                word.to_lowercase().as_str(),
                "alot" | "definately" | "seperate" | "recieve" | "occured" | "untill" | "wich" | "thier" | "teh"
            ) {
                continue;
            }
            let sb = byte_index(text, start);
            let eb = byte_index(text, end);
            if eb <= sb || in_opaque_region(text, sb) {
                continue;
            }
            let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
            if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
                continue;
            }
            let mut replacements = Vec::new();
            let word_w = wide(&word);
            if let Ok(enum_sugg) = checker.Suggest(PCWSTR(word_w.as_ptr())) {
                let mut fetched = 0u32;
                let mut ptrs = [windows::core::PWSTR::null(); 3];
                if enum_sugg.Next(&mut ptrs, Some(&mut fetched)).is_ok() {
                    for p in ptrs.iter().take(fetched as usize) {
                        if !p.is_null() {
                            if let Ok(s) = p.to_string() {
                                if !s.is_empty() && !replacements.contains(&s) {
                                    replacements.push(s);
                                }
                            }
                            CoTaskMemFree(Some(p.0 as *const _));
                        }
                    }
                }
            }
            push(
                out,
                text,
                sb,
                eb,
                Category::Correctness,
                "Spelling",
                &format!("“{word}” is not in the dictionary."),
                replacements,
            );
        }
    });
}

// ---------------------------------------------------------------- grammar / style rules

struct Rule {
    category: Category,
    title: &'static str,
    explanation: &'static str,
    patterns: &'static [&'static str],
    fixes: &'static [(&'static str, Option<&'static str>)],
}

const WORDY: Rule = Rule {
    category: Category::Clarity,
    title: "Wordy phrase",
    explanation: "A shorter phrase carries the same meaning.",
    patterns: &[
        "in order to", "due to the fact that", "at this point in time", "in the event that",
        "a large number of", "in spite of the fact that", "for the purpose of", "with regard to",
        "in the near future", "on a daily basis", "it is important to note that",
        "has the ability to", "in a timely manner", "make a decision", "prior to",
    ],
    fixes: &[
        ("in order to", Some("to")), ("due to the fact that", Some("because")),
        ("at this point in time", Some("now")), ("in the event that", Some("if")),
        ("a large number of", Some("many")), ("in spite of the fact that", Some("although")),
        ("for the purpose of", Some("to")), ("with regard to", Some("about")),
        ("in the near future", Some("soon")), ("on a daily basis", Some("daily")),
        ("it is important to note that", Some("")), ("has the ability to", Some("can")),
        ("in a timely manner", Some("promptly")), ("make a decision", Some("decide")),
        ("prior to", Some("before")),
    ],
};

const HEDGE: Rule = Rule {
    category: Category::Delivery,
    title: "Hedging language",
    explanation: "A hedge weakens the point. Drop it or replace it with a definite verb.",
    patterns: &[
        "i think", "i believe", "it seems that", "perhaps", "maybe", "sort of", "kind of",
        "somewhat", "possibly", "arguably", "just", "really", "very", "actually", "basically",
    ],
    fixes: &[
        ("i think", Some("")), ("i believe", Some("")), ("it seems that", Some("")),
        ("perhaps", Some("")), ("maybe", Some("")), ("sort of", Some("")), ("kind of", Some("")),
        ("somewhat", Some("")), ("possibly", Some("")), ("arguably", Some("")), ("just", Some("")),
        ("really", Some("")), ("very", Some("")), ("actually", Some("")), ("basically", Some("")),
    ],
};

const NOMINAL: Rule = Rule {
    category: Category::Clarity,
    title: "Buried verb",
    explanation: "Turn the noun back into the verb it came from.",
    patterns: &[
        "the implementation of", "the utilization of", "the consideration of",
        "the development of", "the determination of", "provide assistance",
        "conduct an analysis", "perform an assessment", "give consideration to",
    ],
    fixes: &[
        ("the implementation of", Some("implementing")), ("the utilization of", Some("using")),
        ("the consideration of", Some("considering")), ("the development of", Some("developing")),
        ("the determination of", Some("determining")), ("provide assistance", Some("assist")),
        ("conduct an analysis", Some("analyze")), ("perform an assessment", Some("assess")),
        ("give consideration to", Some("consider")),
    ],
};

const JARGON: Rule = Rule {
    category: Category::Engagement,
    title: "Business jargon",
    explanation: "Plain words read faster and sound more human.",
    patterns: &[
        "leverage", "synergy", "circle back", "touch base", "bandwidth", "low-hanging fruit",
        "move the needle", "deep dive", "actionable", "learnings", "at the end of the day",
        "best practices", "going forward", "paradigm", "holistic",
    ],
    fixes: &[
        ("leverage", Some("use")), ("synergy", Some("teamwork")), ("circle back", Some("follow up")),
        ("touch base", Some("check in")), ("bandwidth", Some("capacity")),
        ("low-hanging fruit", Some("easy wins")), ("move the needle", Some("make a difference")),
        ("deep dive", Some("close look")), ("actionable", Some("practical")),
        ("learnings", Some("lessons")), ("at the end of the day", Some("ultimately")),
        ("best practices", Some("proven methods")), ("going forward", Some("from now on")),
        ("paradigm", Some("model")), ("holistic", Some("complete")),
    ],
};

const CONFUSION: Rule = Rule {
    category: Category::Correctness,
    title: "Commonly confused word",
    explanation: "This word does not fit here. Pick the one that matches the meaning.",
    patterns: &[
        "could of", "would of", "should of", "must of", "alot", "definately", "seperate",
        "recieve", "occured", "untill", "wich", "thier", "teh", "irregardless", "supposably",
        "loose track", "for all intensive purposes", "on accident", "try and", "different than",
        "based off of", "their going", "there going", "their is", "their are", "too the",
        "to many", "to much", "weather or not", "should of been", "too do", "too be", "too go",
        "too have", "your welcome", "your right", "your going", "its a", "who's own",
        "better then", "more then", "rather then", "other then",
    ],
    fixes: &[
        ("could of", Some("could have")), ("would of", Some("would have")),
        ("should of", Some("should have")), ("must of", Some("must have")),
        ("alot", Some("a lot")), ("definately", Some("definitely")),
        ("seperate", Some("separate")), ("recieve", Some("receive")),
        ("occured", Some("occurred")), ("untill", Some("until")), ("wich", Some("which")),
        ("thier", Some("their")), ("teh", Some("the")), ("irregardless", Some("regardless")),
        ("supposably", Some("supposedly")), ("loose track", Some("lose track")),
        ("for all intensive purposes", Some("for all intents and purposes")),
        ("on accident", Some("by accident")), ("try and", Some("try to")),
        ("different than", Some("different from")), ("based off of", Some("based on")),
        ("their going", Some("they're going")), ("there going", Some("they're going")),
        ("their is", Some("there is")), ("their are", Some("there are")),
        ("too the", Some("to the")), ("to many", Some("too many")), ("to much", Some("too much")),
        ("alot of", Some("a lot of")), ("weather or not", Some("whether or not")),
        ("should of been", Some("should have been")), ("too do", Some("to do")),
        ("too be", Some("to be")), ("too go", Some("to go")), ("too have", Some("to have")),
        ("your welcome", Some("you're welcome")), ("your right", Some("you're right")),
        ("your going", Some("you're going")), ("its a", Some("it's a")),
        ("who's own", Some("whose own")), ("better then", Some("better than")),
        ("more then", Some("more than")), ("rather then", Some("rather than")),
        ("other then", Some("other than")),
    ],
};

const AGREEMENT: Rule = Rule {
    category: Category::Correctness,
    title: "Subject-verb agreement",
    explanation: "The verb has to agree with its subject.",
    patterns: &[
        "we was", "you was", "they was", "we is", "they is", "you is", "he don't", "she don't",
        "it don't", "there were a", "there was many", "there is many",
    ],
    fixes: &[
        ("we was", Some("we were")), ("you was", Some("you were")), ("they was", Some("they were")),
        ("we is", Some("we are")), ("they is", Some("they are")), ("you is", Some("you are")),
        ("he don't", Some("he doesn't")), ("she don't", Some("she doesn't")),
        ("it don't", Some("it doesn't")), ("there were a", Some("there was a")),
        ("there was many", Some("there were many")), ("there is many", Some("there are many")),
    ],
};

const TENSE: Rule = Rule {
    category: Category::Correctness,
    title: "Wrong participle",
    explanation: "The perfect tense needs the past participle, not the simple past.",
    patterns: &["has went", "have went", "had went", "have saw", "has saw", "had saw"],
    fixes: &[
        ("has went", Some("has gone")), ("have went", Some("have gone")),
        ("had went", Some("had gone")), ("have saw", Some("have seen")),
        ("has saw", Some("has seen")), ("had saw", Some("had seen")),
    ],
};

const MEASURE: Rule = Rule {
    category: Category::Correctness,
    title: "Countable quantity",
    explanation: "Countable things take “number” and “fewer”, not “amount” and “less”.",
    patterns: &[
        "amount of people", "amount of items", "amount of things", "amount of files",
        "less people", "less items", "less cars", "less mistakes",
    ],
    fixes: &[
        ("amount of people", Some("number of people")), ("amount of items", Some("number of items")),
        ("amount of things", Some("number of things")), ("amount of files", Some("number of files")),
        ("less people", Some("fewer people")), ("less items", Some("fewer items")),
        ("less cars", Some("fewer cars")), ("less mistakes", Some("fewer mistakes")),
    ],
};

const RULES: [&Rule; 8] = [
    &WORDY, &HEDGE, &NOMINAL, &JARGON, &CONFUSION, &AGREEMENT, &TENSE, &MEASURE,
];

fn word_bounds(text: &str, start: usize, end: usize) -> bool {
    let before_ok = text[..start]
        .chars()
        .next_back()
        .map(|c| !c.is_alphanumeric())
        .unwrap_or(true);
    let after_ok = text[end..]
        .chars()
        .next()
        .map(|c| !c.is_alphanumeric())
        .unwrap_or(true);
    before_ok && after_ok
}

pub fn rules(text: &str, out: &mut Vec<Alert>) {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return;
    }
    for rule in RULES {
        for pattern in rule.patterns {
            let mut from = 0;
            while let Some(pos) = lower[from..].find(pattern) {
                let start = from + pos;
                let end = start + pattern.len();
                from = end;
                if !word_bounds(&lower, start, end) || in_opaque_region(text, start) {
                    continue;
                }
                let loc16 = utf16_offset(text, start);
                let len16 = utf16_offset(text, end) - loc16;
                if out.iter().any(|a| a.location == loc16 && a.length == len16) {
                    continue;
                }
                let fix = rule
                    .fixes
                    .iter()
                    .find(|(p, _)| *p == *pattern)
                    .and_then(|(_, r)| r.map(|s| s.to_string()));
                let replacements = fix.into_iter().collect();
                push(out, text, start, end, rule.category, rule.title, rule.explanation, replacements);
            }
        }
    }
}

const PRONOUN_PAIRS: [(&str, &str); 8] = [
    ("me and him", "he and I"), ("me and her", "she and I"), ("him and me", "he and I"),
    ("her and me", "she and I"), ("him and I", "he and I"), ("her and I", "she and I"),
    ("him and me", "he and I"), ("them and I", "they and I"),
];

const SUBJECT_VERBS: [&str; 24] = [
    "was", "were", "are", "is", "am", "went", "will", "have", "has", "had", "did", "do",
    "don't", "can", "could", "would", "should", "must", "might", "may", "got", "go", "need", "want",
];

const OBJECT_PREPS: [&str; 7] = ["to", "for", "with", "between", "at", "from", "of"];

fn word_at(lower: &str, start: usize) -> &str {
    let mut end = start;
    for (b, c) in lower[start..].char_indices() {
        if c.is_alphabetic() || c == '\'' {
            end = start + b + c.len_utf8();
        } else {
            break;
        }
    }
    &lower[start..end]
}

fn word_after(text: &str, start: usize) -> String {
    let mut ws = start;
    while ws < text.len() && text.as_bytes()[ws].is_ascii_whitespace() {
        ws += 1;
    }
    word_at(text, ws).to_string()
}

pub fn pronoun_case(text: &str, out: &mut Vec<Alert>) {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return;
    }
    let mut pairs: Vec<(usize, usize, &str)> = Vec::new();
    for (phrase, fix) in PRONOUN_PAIRS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(phrase) {
            let start = from + pos;
            let end = start + phrase.len();
            from = end;
            if !word_bounds(&lower, start, end) || in_opaque_region(text, start) {
                continue;
            }
            pairs.push((start, end, fix));
        }
    }
    pairs.sort_by_key(|p| p.0);
    let mut cursor = 0;
    for (start, end, fix) in pairs {
        if start < cursor {
            continue;
        }
        let mut ps = start;
        while ps > 0 && lower.as_bytes()[ps - 1].is_ascii_whitespace() {
            ps -= 1;
        }
        let before = if ps == 0 {
            ""
        } else {
            let mut bs = ps;
            while bs > 0 && (lower.as_bytes()[bs - 1].is_ascii_alphabetic() || lower.as_bytes()[bs - 1] == b'\'') {
                bs -= 1;
            }
            &lower[bs..ps]
        };
        if OBJECT_PREPS.contains(&before) {
            continue;
        }
        let verb = word_after(&lower, end);
        if !SUBJECT_VERBS.contains(&verb.as_str()) {
            continue;
        }
        let clause_start = match &lower[start - before.len()..start] {
            "" | "." | "!" | "?" | ";" | "," => true,
            w => w.chars().next().map(|c| c.is_uppercase()).unwrap_or(false),
        };
        if !clause_start || (verb == "was" && !fix.contains('I')) || matches!(before, "or" | "then" | "but") {
            continue;
        }
        let replacement = if text[start..].chars().next().is_some_and(char::is_uppercase) {
            let mut chars = fix.chars();
            match chars.next() {
                Some(f) => format!("{}{}", f.to_uppercase(), chars.as_str()),
                None => fix.to_string(),
            }
        } else {
            fix.to_string()
        };
        push(
            out,
            text,
            start,
            end,
            Category::Correctness,
            "Pronoun case",
            "The subject of a verb takes “he” and “I”, not “him” and “me”.",
            vec![replacement],
        );
        cursor = end;
    }
}

pub fn double_negatives(text: &str, out: &mut Vec<Alert>) {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return;
    }
    for (phrase, fix) in [("can't hardly", "can hardly")] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(phrase) {
            let start = from + pos;
            let end = start + phrase.len();
            from = end;
            if !word_bounds(&lower, start, end) || in_opaque_region(text, start) {
                continue;
            }
            let loc16 = utf16_offset(text, start);
            let len16 = utf16_offset(text, end) - loc16;
            if out.iter().any(|a| a.location == loc16 && a.length == len16) {
                continue;
            }
            push(out, text, start, end, Category::Correctness, "Double negative", "The two negatives cancel each other out; keep one.", vec![fix.to_string()]);
        }
    }
    for verb in ["don't", "doesn't", "didn't", "isn't", "wasn't", "aren't", "never"] {
        let targets: &[&str] = if verb == "never" {
            &["nothing", "nobody", "no one"]
        } else {
            &["nothing", "nobody", "no one", "none", "no"]
        };
        let mut from = 0;
        while let Some(pos) = lower[from..].find(verb) {
            let start = from + pos;
            let end = start + verb.len();
            from = end;
            if !word_bounds(&lower, start, end) || in_opaque_region(text, start) {
                continue;
            }
            let mut ns = end;
            while ns < lower.len() && lower.as_bytes()[ns].is_ascii_whitespace() {
                ns += 1;
            }
            let limit = (ns + 80).min(lower.len());
            let mut found: Option<(usize, usize)> = None;
            for (rel, c) in lower[ns..].char_indices() {
                let at = ns + rel;
                if at > limit || matches!(c, ',' | '.' | '!' | '?' | ';' | ':' | '\n') {
                    break;
                }
                if !c.is_alphabetic() {
                    continue;
                }
                if lower[at..].starts_with("no one") {
                    found = Some((at, at + 6));
                    break;
                }
                let w = word_at(&lower, at);
                if w == "but" {
                    break;
                }
                if targets.contains(&w) {
                    found = Some((at, at + w.len()));
                    break;
                }
            }
            let Some((ts, te)) = found else { continue };
            let ts16 = utf16_offset(text, ts);
            if out.iter().any(|a| a.location == ts16) {
                continue;
            }
            let (from_s, positive) = match &lower[ts..te] {
                "nothing" | "nobody" | "none" | "no" => (ts + 2, "any"),
                _ => (te, "anyone"),
            };
            let positive = if text[ts..].chars().next().is_some_and(char::is_uppercase) {
                let mut p = positive.chars();
                match p.next() {
                    Some(f) => format!("{}{}", f.to_uppercase(), p.as_str()),
                    None => positive.to_string(),
                }
            } else {
                positive.to_string()
            };
            push(
                out,
                text,
                start,
                te,
                Category::Correctness,
                "Double negative",
                "Two negatives in one clause; make the second one positive.",
                vec![format!("{}{}{}", &text[start..ts], positive, &text[from_s..te])],
            );
        }
    }
}

const INTRO_ADVERBS: [&str; 7] = [
    "however", "moreover", "furthermore", "nevertheless", "nonetheless", "consequently", "additionally",
];
const INTRO_PHRASES: [&str; 6] = [
    "in addition", "for example", "for instance", "on the other hand", "in fact", "as a result",
];
const SUBJECT_ANCHORS: [&str; 30] = [
    "the", "a", "an", "this", "these", "those", "his", "her", "its", "their", "our", "my",
    "your", "some", "most", "all", "both", "each", "every", "no", "one", "it", "we", "they",
    "he", "she", "you", "there", "i", "that",
];
const POSSESSIVES: [&str; 4] = ["his", "her", "its", "their"];

pub fn compound_comma(text: &str, out: &mut Vec<Alert>) {
    const CONJ: [&str; 5] = ["and", "but", "or", "so", "yet"];
    const SUBJECTS: [&str; 7] = ["i", "you", "he", "she", "it", "we", "they"];
    const VERBS: [&str; 44] = [
        "am", "is", "are", "was", "were", "be", "been", "has", "have", "had", "do", "does", "did", "will",
        "would", "can", "could", "should", "shall", "may", "might", "must", "don't", "doesn't", "didn't",
        "won't", "can't", "couldn't", "wasn't", "weren't", "isn't", "aren't", "go", "went", "like", "want",
        "need", "think", "know", "said", "got", "came", "took", "left",
    ];
    let words: Vec<(usize, &str)> = text
        .split_inclusive(char::is_whitespace)
        .scan(0usize, |at, w| {
            let start = *at;
            *at += w.len();
            Some((start, w))
        })
        .collect();
    let clean = |w: &str| {
        w.trim()
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
            .to_lowercase()
            .replace('’', "'")
    };
    let mut clause_words = 0usize;
    for i in 0..words.len() {
        let (_, raw) = words[i];
        let w = clean(raw);
        let ends_clause = raw.trim_end().ends_with(['.', '!', '?', ',', ';', ':']) || raw.contains('\n');
        if CONJ.contains(&w.as_str()) && clause_words >= 3 && i >= 1 && i + 2 < words.len() {
            let prev_raw = words[i - 1].1;
            let subject = clean(words[i + 1].1);
            let verb = clean(words[i + 2].1);
            let verb_like = VERBS.contains(&verb.as_str())
                || (verb.len() > 3 && (verb.ends_with("ed") || verb.ends_with('s')) && !verb.ends_with("ss"));
            if !prev_raw.trim_end().ends_with([',', ';', ':'])
                && !prev_raw.contains('\n')
                && SUBJECTS.contains(&subject.as_str())
                && verb_like
                && !in_opaque_region(text, words[i - 1].0)
            {
                let prev_word = prev_raw.trim_end();
                let start = words[i - 1].0;
                let end = words[i].0 + raw.trim_end().len();
                let conj = raw.trim();
                push(
                    out,
                    text,
                    start,
                    end,
                    Category::Correctness,
                    "Add a comma",
                    "Use a comma before a conjunction that joins two complete sentences.",
                    vec![format!("{prev_word}, {conj}")],
                );
            }
        }
        clause_words = if ends_clause || CONJ.contains(&w.as_str()) { 0 } else { clause_words + 1 };
    }
}

pub fn intro_comma(text: &str, out: &mut Vec<Alert>) {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return;
    }
    let mut starts: Vec<usize> = vec![0];
    for (i, c) in text.char_indices() {
        if matches!(c, '.' | '!' | '?' | '\n') {
            starts.push(i + c.len_utf8());
        }
    }
    for s in starts {
        let mut ws = s;
        while ws < lower.len() && lower.as_bytes()[ws].is_ascii_whitespace() {
            ws += 1;
        }
        let first = word_at(&lower, ws);
        if first.is_empty() {
            continue;
        }
        let mut anchor_from = ws + first.len();
        let mut is_phrase = false;
        for p in INTRO_PHRASES {
            if lower[ws..].starts_with(p) && word_bounds(&lower, ws, ws + p.len()) {
                anchor_from = ws + p.len();
                is_phrase = true;
                break;
            }
        }
        if !is_phrase && !INTRO_ADVERBS.contains(&first) {
            continue;
        }
        let mut as_ = anchor_from;
        while as_ < lower.len() && lower.as_bytes()[as_].is_ascii_whitespace() {
            as_ += 1;
        }
        let anchor = word_at(&lower, as_);
        if !SUBJECT_ANCHORS.contains(&anchor) && !POSSESSIVES.contains(&anchor) {
            continue;
        }
        if !is_phrase && as_ - anchor_from > 1 {
            continue;
        }
        let mut comma = false;
        let limit = (as_ + 15).min(lower.len());
        for (rel, c) in lower[as_..].char_indices() {
            let at = as_ + rel;
            if at > limit {
                break;
            }
            match c {
                ',' => {
                    for cc in lower[as_..at].chars() {
                        if !matches!(cc, ' ' | '\t' | '-' | '–' | '—' | '\'' | '’') {
                            comma = true;
                            break;
                        }
                    }
                    break;
                }
                '.' | '!' | '?' | ';' | ':' | '\n' => break,
                _ => {}
            }
        }
        if comma {
            continue;
        }
        let mut intro_end = as_;
        while intro_end > ws && lower.as_bytes()[intro_end - 1].is_ascii_whitespace() {
            intro_end -= 1;
        }
        let with_comma = format!("{},", &text[ws..intro_end]);
        push(
            out,
            text,
            ws,
            intro_end,
            Category::Correctness,
            "Missing comma",
            "Put a comma after the introductory phrase to separate it from the main clause.",
            vec![with_comma],
        );
    }
}

pub fn repeated_words(text: &str, out: &mut Vec<Alert>) {
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c.is_alphabetic() {
            let start = i;
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = it.peek() {
                if d.is_alphabetic() || d == '\'' || d == '-' {
                    end = j + d.len_utf8();
                    it.next();
                } else {
                    break;
                }
            }
            words.push((start, end, text[start..end].to_lowercase()));
        }
    }
    for w in words.windows(2) {
        if w[0].2 == w[1].2 && w[0].2.len() > 1 {
            let start = w[1].0;
            let end = w[1].1;
            let mut del_start = start;
            while del_start > w[0].1 && text.as_bytes()[del_start - 1].is_ascii_whitespace() {
                del_start -= 1;
            }
            push(out, text, del_start, end, Category::Correctness, "Repeated word", "The same word appears twice in a row.", vec![String::new()]);
        }
    }
}

pub fn spacing(text: &str, out: &mut Vec<Alert>) {
    let is_hspace = |c: char| c == ' ' || c == '\u{a0}';
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut k = 0;
    while k < chars.len() {
        let (i, c) = chars[k];
        if is_hspace(c) {
            let mut end_k = k + 1;
            while end_k < chars.len() && is_hspace(chars[end_k].1) {
                end_k += 1;
            }
            let end_byte = chars.get(end_k).map_or(text.len(), |x| x.0);
            let prev_word = k > 0 && !chars[k - 1].1.is_whitespace();
            let next_char = chars.get(end_k).map(|x| x.1);
            if end_k - k > 1 && prev_word && next_char.is_some_and(|n| !n.is_whitespace()) {
                push(out, text, i, end_byte, Category::Correctness, "Extra space", "More than one space between words.", vec![" ".to_string()]);
                k = end_k;
                continue;
            }
            if end_k - k == 1 && prev_word && next_char.is_some_and(|n| matches!(n, ',' | '.' | ';' | ':' | '!' | '?')) {
                push(out, text, i, end_byte, Category::Correctness, "Space before punctuation", "Punctuation attaches to the word before it.", vec![String::new()]);
            }
            k = end_k;
            continue;
        }
        if matches!(c, ',' | '.' | ';' | ':' | '!' | '?') {
            let next = chars.get(k + 1).map(|x| x.1);
            let prev = k.checked_sub(1).map(|p| chars[p].1);
            let prev2 = k.checked_sub(2).map(|p| chars[p].1);
            let next_alnum = next.is_some_and(|n| n.is_ascii_alphanumeric());
            let single_letter_abbr = c == '.'
                && prev.is_some_and(|p| p.is_ascii_alphabetic())
                && !prev2.is_some_and(|p| p.is_ascii_alphabetic());
            let number_punct = matches!(c, '.' | ':' | ',')
                && prev.is_some_and(|p| p.is_ascii_digit())
                && next.is_some_and(|n| n.is_ascii_digit());
            let list_marker = c == '.' && prev.is_some_and(|p| p.is_ascii_digit()) && {
                let line_start = text[..i].rfind('\n').map(|p| p + 1).unwrap_or(0);
                let prefix = &text[line_start..i];
                !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit())
            };
            if next_alnum && !in_opaque_region(text, i) && !single_letter_abbr && !number_punct && !list_marker {
                push(out, text, i, i + c.len_utf8(), Category::Correctness, "Missing space", "Add a space after the punctuation mark.", vec![format!("{c} ")]);
            }
        }
        k += 1;
    }
}

pub fn repeated_punctuation(text: &str, out: &mut Vec<Alert>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if matches!(c, b',' | b';' | b':') {
            let mut end = i;
            while end < bytes.len() && bytes[end] == c {
                end += 1;
            }
            if end - i > 1 {
                push(out, text, i, end, Category::Correctness, "Repeated punctuation", "One mark is enough here.", vec![(c as char).to_string()]);
            }
            i = end;
            continue;
        }
        if matches!(c, b'!' | b'?') && i + 1 < bytes.len() && bytes[i + 1] == c {
            let mut end = i;
            while end < bytes.len() && bytes[end] == c {
                end += 1;
            }
            push(out, text, i, end, Category::Delivery, "Repeated punctuation", "Keep one mark, or three for emphasis.", vec![(c as char).to_string(), format!("{}{}{}", c as char, c as char, c as char)]);
            i = end;
            continue;
        }
        i += 1;
    }
}

fn after_abbreviation(text: &str, dot: usize) -> bool {
    let word: String = text[..dot]
        .chars()
        .rev()
        .take_while(|c| c.is_alphabetic() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let last = word.rsplit('.').next().unwrap_or("");
    if last.chars().count() == 1 {
        return true;
    }
    ["mr", "mrs", "ms", "dr", "vs", "st", "jr", "sr", "inc", "ltd", "co", "ext", "approx", "dept", "no", "fig"]
        .contains(&last.to_lowercase().as_str())
}

pub fn sentence_case(text: &str, out: &mut Vec<Alert>) {
    let mut start_of_sentence = true;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (idx, (byte, c)) in chars.iter().enumerate() {
        if start_of_sentence && c.is_alphabetic() {
            if c.is_lowercase() && !in_opaque_region(text, *byte) {
                let mut end = *byte + c.len_utf8();
                for (b, d) in &chars[idx + 1..] {
                    if d.is_alphabetic() {
                        end = *b + d.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = &text[*byte..end];
                let mut replacement = word.to_string();
                let first = replacement.remove(0);
                let upper = first.to_uppercase().to_string();
                let fixed = format!("{upper}{replacement}");
                if fixed != word {
                    push(out, text, *byte, end, Category::Correctness, "Capitalization", "Sentences start with a capital letter.", vec![fixed]);
                }
            }
            start_of_sentence = false;
        }
        if c.is_alphabetic() {
            start_of_sentence = false;
        }
        if *c == '\n' {
            start_of_sentence = true;
        } else if matches!(c, '.' | '!' | '?') {
            start_of_sentence = chars
                .get(idx + 1)
                .is_none_or(|(_, n)| n.is_whitespace() || matches!(n, '"' | '\'' | ')' | '’' | '”'))
                && !(*c == '.' && after_abbreviation(text, *byte));
        }
    }
}

pub fn title_case(text: &str, out: &mut Vec<Alert>) {
    const SMALL: [&str; 60] = [
        "a", "an", "the", "of", "to", "in", "on", "at", "by", "for", "from", "with", "and", "or", "but", "is", "are",
        "was", "were", "be", "been", "it", "its", "this", "that", "these", "those", "how", "what", "when", "will",
        "would", "can", "could", "should", "do", "does", "did", "not", "as", "into", "about", "than", "then", "so",
        "if", "my", "your", "our", "their", "his", "her", "we", "you", "they", "he", "she", "me", "us", "them",
    ];
    const KEEP: [&str; 19] = [
        "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february",
        "march", "april", "june", "july", "august", "september", "october", "november", "december", "god",
    ];
    let mut sentences: Vec<(Vec<(usize, usize)>, bool)> = vec![(Vec::new(), false)];
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (b, c) = chars[i];
        if c.is_alphabetic() {
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].1.is_alphabetic()
                    || (matches!(chars[j].1, '\'' | '’')
                        && chars.get(j + 1).is_some_and(|n| n.1.is_alphabetic())))
            {
                j += 1;
            }
            let end = chars.get(j).map_or(text.len(), |n| n.0);
            sentences.last_mut().unwrap().0.push((b, end));
            i = j;
            continue;
        }
        let ends = match c {
            '\n' => Some(false),
            '.' | '!' | '?' => {
                let next = chars.get(i + 1).map(|n| n.1);
                let ok = next.is_none_or(|n| n.is_whitespace() || n.is_uppercase() || matches!(n, '"' | '\'' | ')' | '’' | '”'))
                    && !(c == '.' && after_abbreviation(text, b))
                    && !in_opaque_region(text, b);
                ok.then_some(true)
            }
            _ => None,
        };
        if let Some(term) = ends {
            let cur = sentences.last_mut().unwrap();
            if !cur.0.is_empty() {
                cur.1 = term;
                sentences.push((Vec::new(), false));
            }
        }
        i += 1;
    }
    let capital = |w: &str| w.chars().next().is_some_and(char::is_uppercase);
    let plain = |w: &str| {
        let mut cs = w.chars();
        cs.next().is_some_and(char::is_uppercase)
            && cs.all(|c| !c.is_uppercase())
            && !(w == "I" || w.starts_with("I'") || w.starts_with("I’"))
    };
    let is_title = |words: &[(usize, usize)], term: bool| {
        let later: Vec<&str> = words.iter().skip(1).map(|&(a, b)| &text[a..b]).filter(|w| *w != "I").collect();
        let caps: Vec<&&str> = later.iter().filter(|w| plain(w)).collect();
        let small = caps.iter().filter(|w| SMALL.contains(&w.to_lowercase().as_str())).count();
        term && caps.len() >= 3 && caps.len() * 10 >= later.len() * 7 && small >= 2
    };
    let mut names: Vec<String> = Vec::new();
    for (words, term) in &sentences {
        if !is_title(words, *term) {
            for (k, &(a, b)) in words.iter().enumerate() {
                let named = k > 0 || words.get(1).is_some_and(|&(c, d)| plain(&text[c..d]));
                if named && capital(&text[a..b]) && !SMALL.contains(&text[a..b].to_lowercase().as_str()) {
                    names.push(text[a..b].to_lowercase());
                }
            }
        }
    }
    for (words, term) in &sentences {
        if !is_title(words, *term) {
            continue;
        }
        for &(a, b) in words.iter().skip(1) {
            let w = &text[a..b];
            let lower = w.to_lowercase();
            if !plain(w) || KEEP.contains(&lower.as_str()) || names.contains(&lower) || in_opaque_region(text, a) {
                continue;
            }
            if !SMALL.contains(&lower.as_str()) && !spelled_right(&lower) {
                continue;
            }
            push(out, text, a, b, Category::Correctness, "Capitalization", "Only the first word of a sentence and names start with a capital letter.", vec![lower]);
        }
    }
}

pub fn article(text: &str, out: &mut Vec<Alert>) {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if start < i {
                spans.push((start, i));
            }
            start = i + c.len_utf8();
        }
    }
    if start < text.len() {
        spans.push((start, text.len()));
    }
    for w in 0..spans.len().saturating_sub(1) {
        let (s, e) = spans[w];
        let word = text[s..e].trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
        if word != "a" && word != "an" {
            continue;
        }
        let next = text[spans[w + 1].0..spans[w + 1].1]
            .trim_matches(|c: char| !c.is_alphabetic())
            .to_lowercase();
        if next.is_empty() {
            continue;
        }
        let vowel = matches!(next.chars().next(), Some('a' | 'e' | 'i' | 'o' | 'u'));
        let vowel = match next.as_str() {
            "one" | "once" | "uniform" | "unique" | "user" | "usual" | "european" | "university"
            | "universe" | "union" | "unit" | "usage" | "utility" => false,
            "hour" | "honest" | "honor" | "honour" | "heir" => true,
            _ => vowel,
        };
        let want = if vowel { "an" } else { "a" };
        let end = s + word.len();
        if want != word {
            push(
                out,
                text,
                s,
                end,
                Category::Correctness,
                "Article",
                &format!("“{next}” starts with a {} sound.", if vowel { "vowel" } else { "consonant" }),
                vec![want.to_string()],
            );
        }
    }
}

pub fn lone_pronoun_i(text: &str, out: &mut Vec<Alert>) {
    for (byte, c) in text.char_indices() {
        if c != 'i' {
            continue;
        }
        let before = text[..byte].chars().next_back();
        let after = text[byte + 1..].chars().next();
        let before_void = before.map(|b| !b.is_alphanumeric() && b != '\'' && b != '-').unwrap_or(true);
        let after_void = after.map(|a| !a.is_alphanumeric() && a != '\'' && a != '-').unwrap_or(true);
        if before_void && after_void {
            push(out, text, byte, byte + 1, Category::Correctness, "Capitalization", "The pronoun “I” is always capitalized.", vec!["I".to_string()]);
        }
    }
}

pub fn long_sentences(text: &str, out: &mut Vec<Alert>) {
    let mut start = 0;
    let mut len = 0;
    for (byte, c) in text.char_indices() {
        if matches!(c, '.' | '!' | '?' | '\n') {
            if len > 160 {
                let mut end = byte;
                while end > start && text.as_bytes()[end - 1] == b' ' {
                    end -= 1;
                }
                push(
                    out,
                    text,
                    start + (text[start..end].len() - text[start..end].trim_start().len()),
                    end,
                    Category::Clarity,
                    "Long sentence",
                    "Break this into two sentences so the reader can follow it.",
                    vec![],
                );
            }
            start = byte + c.len_utf8();
            len = 0;
        } else if !c.is_whitespace() {
            len += 1;
        }
    }
}

pub fn adverb_overuse(text: &str, out: &mut Vec<Alert>) {
    let mut count = 0;
    for w in text.split_whitespace() {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        if w.len() > 5
            && w.ends_with("ly")
            && !matches!(
                w.as_str(),
                "only" | "early" | "family" | "likely" | "daily" | "fully" | "really" | "apply" | "supply" | "rely" | "reply"
            )
        {
            count += 1;
        }
    }
    if count >= 5 {
        out.push(Alert {
            location: 0,
            length: 0,
            category: Category::Delivery,
            title: "Many adverbs".into(),
            explanation: format!("{count} “-ly” adverbs in this text. Stronger verbs usually replace them."),
            replacements: vec![],
            covered: String::new(),
        });
    }
}

/// Full offline pass (Windows native ISpellChecker + built-in rules + 93-rule house ruleset).
pub fn analyze(text: &str) -> Vec<Alert> {
    let mut out = Vec::new();
    if text.trim().is_empty() {
        return out;
    }
    let has_nbsp = text.contains('\u{a0}');
    let norm: std::borrow::Cow<'_, str> = if has_nbsp {
        std::borrow::Cow::Owned(text.replace('\u{a0}', " "))
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    let t = &*norm;
    spelling(t, &mut out);
    repeated_words(t, &mut out);
    spacing(t, &mut out);
    repeated_punctuation(t, &mut out);
    sentence_case(t, &mut out);
    title_case(t, &mut out);
    lone_pronoun_i(t, &mut out);
    rules(t, &mut out);
    article(t, &mut out);
    pronoun_case(t, &mut out);
    double_negatives(t, &mut out);
    intro_comma(t, &mut out);
    compound_comma(t, &mut out);
    long_sentences(t, &mut out);
    adverb_overuse(t, &mut out);

    for a in crate::ruleset::analyze(t) {
        let overlaps = |b: &Alert| a.location < b.location + b.length.max(1) && b.location < a.location + a.length.max(1);
        let contains = |b: &Alert| a.location <= b.location && b.location + b.length <= a.location + a.length && a.length > b.length;
        if out.iter().filter(|b| overlaps(b)).all(|b| contains(b) && b.category != Category::Correctness) {
            out.retain(|b| !overlaps(b));
            out.push(a);
        }
    }
    if has_nbsp {
        for a in &mut out {
            if a.length > 0 {
                let s = byte_index(text, a.location);
                let e = byte_index(text, a.location + a.length);
                if s <= e && e <= text.len() {
                    a.covered = text[s..e].to_string();
                }
            }
        }
    }
    out.sort_by_key(|a| a.location);
    out.dedup_by(|a, b| a.location == b.location && a.length == b.length);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_spellchecker_catches_misspellings() {
        let alerts = analyze("This sentense has a eror becuase of typing.");
        assert!(alerts.iter().any(|a| a.covered == "sentense"));
        assert!(alerts.iter().any(|a| a.covered == "eror"));
        assert!(alerts.iter().any(|a| a.covered == "becuase"));
    }

    #[test]
    fn spacing_and_nbsp_and_articles() {
        let t = "Their\u{a0}going to eat a\u{a0}apple before the  deadline.";
        let alerts = analyze(t);
        assert!(alerts.iter().any(|a| a.covered == "Their\u{a0}going"));
        assert!(alerts.iter().any(|a| a.title == "Article" && a.covered == "a"));
        assert!(alerts.iter().any(|a| a.title == "Extra space"));
    }

    #[test]
    fn title_case_and_slack_markers() {
        let ol = "1.Recieved the report tomorow.\n2.Their going fast.\n";
        let alerts = analyze(ol);
        assert!(alerts.iter().all(|a| a.title != "Missing space"));
        assert!(alerts.iter().any(|a| a.covered == "Recieved"));
    }
}
