//! The part of an email that write leaves alone: the signature block and the quoted message
//! under a reply. Nothing there is underlined, listed, previewed or changed.
//!
//! The boundary is found in the text itself, so it works in every mail app and web editor:
//! - the quoted thread starts at a reply header ("From: ... Sent: ...", "On ... wrote:",
//!   "-----Original Message-----", Outlook's line of underscores);
//! - the signature starts at the "-- " separator, else at the last sign-off line ("Best
//!   regards,", "Thanks,", "v/r", ...) near the end, else at a block of short contact lines
//!   (phone, email, web address) at the end;
//! - an editor that marks its signature (Gmail's `gmail_signature`, Outlook on the web's
//!   `Signature` element) gives its first line as an anchor (see `ax::TextTarget::signature_anchor`).

use std::sync::Mutex;

/// First line of the signature element the focused editor marks, if any.
static ANCHOR: Mutex<Option<String>> = Mutex::new(None);

pub fn set_anchor(anchor: Option<String>) {
    if let Ok(mut a) = ANCHOR.lock() {
        *a = anchor;
    }
}

fn anchor() -> Option<String> {
    ANCHOR.lock().ok().and_then(|a| a.clone())
}

const SIGN_OFFS: &[&str] = &[
    "regards", "best regards", "kind regards", "warm regards", "warmest regards", "warmly",
    "best", "all the best", "best wishes", "many thanks", "thanks", "thank you", "thanks again",
    "thank you again", "thanks so much", "thank you so much", "with thanks", "with gratitude",
    "with appreciation", "sincerely", "yours sincerely", "sincerely yours", "yours truly",
    "truly", "respectfully", "very respectfully", "v/r", "vr", "r/", "rgds", "cheers",
    "cordially", "take care", "talk soon", "speak soon", "yours", "love", "hugs",
    "sent from my iphone", "sent from my ipad", "sent from outlook", "get outlook for ios",
    "get outlook for android", "sent from mail for windows",
];

/// Lines of `text` with their byte offsets.
fn lines(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut at = 0;
    for line in text.split('\n') {
        out.push((at, line));
        at += line.len() + 1;
    }
    out
}

fn clean(line: &str) -> String {
    line.replace('\u{a0}', " ").trim().to_string()
}

fn is_sign_off(line: &str) -> bool {
    let l = clean(line).to_lowercase();
    if l.is_empty() || l.len() > 40 {
        return false;
    }
    let bare = l.trim_end_matches([',', '!', '.', ' ', '-']);
    if SIGN_OFFS.contains(&bare) {
        return true;
    }
    // "Thanks, Alex" / "Best regards - Alex"
    SIGN_OFFS.iter().any(|s| {
        l.strip_prefix(s).is_some_and(|rest| rest.starts_with(',') || rest.starts_with(" -") || rest.starts_with(" –"))
    })
}

fn is_reply_header(lines: &[(usize, &str)], i: usize) -> bool {
    let l = clean(lines[i].1);
    let low = l.to_lowercase();
    if low.contains("-----original message-----") || (l.len() >= 10 && l.chars().all(|c| c == '_')) {
        return true;
    }
    if low.starts_with("on ") && low.ends_with("wrote:") {
        return true;
    }
    if low.starts_with("from:") {
        return lines[i + 1..]
            .iter()
            .take(4)
            .any(|(_, n)| {
                let n = clean(n).to_lowercase();
                n.starts_with("sent:") || n.starts_with("date:") || n.starts_with("to:") || n.starts_with("subject:")
            });
    }
    false
}

fn is_contact(line: &str) -> bool {
    let l = clean(line).to_lowercase();
    let digits = l.chars().filter(char::is_ascii_digit).count();
    l.contains('@')
        || l.contains("www.")
        || l.contains("http")
        || digits >= 7
        || ["office:", "mobile:", "cell:", "phone:", "tel:", "fax:", "direct:", "main:"]
            .iter()
            .any(|k| l.starts_with(k) || l.contains(&format!(" {k}")))
}

/// Prose, not a signature line: a sentence of several words ending in a full stop.
fn is_prose(line: &str) -> bool {
    let l = clean(line);
    l.split_whitespace().count() >= 6 && l.ends_with(['.', '!', '?'])
}

/// Byte offset where the protected part of `text` starts (signature or quoted thread), if
/// there is one.
pub fn protected_from(text: &str) -> Option<usize> {
    let ls = lines(text);
    // The quoted thread under a reply.
    let quote = (0..ls.len()).find(|&i| is_reply_header(&ls, i));
    let body_end = quote.unwrap_or(ls.len());
    let body = &ls[..body_end];
    let mut found: Option<usize> = quote.map(|i| ls[i].0);
    let mut take = |at: usize| found = Some(found.map_or(at, |f| f.min(at)));

    // An editor's own signature element.
    if let Some(a) = anchor() {
        let a = clean(&a);
        if a.len() >= 2 {
            if let Some(i) = body.iter().rposition(|(_, l)| clean(l) == a) {
                take(body[i].0);
            }
        }
    }

    // The standard "-- " separator, near the end.
    let non_empty_after = |i: usize| body[i + 1..].iter().filter(|(_, l)| !clean(l).is_empty()).count();
    if let Some(i) = body.iter().rposition(|(_, l)| matches!(clean(l).as_str(), "--" | "—" | "–")) {
        if non_empty_after(i) <= 15 {
            take(body[i].0);
        }
    }

    // The last sign-off line, followed only by a few short lines.
    if let Some(i) = body.iter().rposition(|(_, l)| is_sign_off(l)) {
        let tail_ok = body[i + 1..].iter().all(|(_, l)| clean(l).chars().count() <= 120 && !is_prose(l));
        if tail_ok && non_empty_after(i) <= 12 {
            take(body[i].0);
        }
    }

    // A block of short lines at the end with at least two contact lines in it.
    let mut start = None;
    let mut contacts = 0;
    let mut seen = 0;
    for (at, l) in body.iter().rev() {
        let c = clean(l);
        if c.is_empty() {
            continue;
        }
        if c.chars().count() > 90 || is_prose(l) || seen >= 10 {
            break;
        }
        seen += 1;
        if is_contact(l) {
            contacts += 1;
        }
        start = Some(*at);
    }
    if contacts >= 2 {
        if let Some(s) = start {
            take(s);
        }
    }

    found.filter(|&f| f < text.len())
}

/// Drop the suggestions that reach into the protected part of `text`. Offsets are UTF-16.
pub fn drop_protected(text: &str, alerts: &mut Vec<crate::rules::Alert>) {
    if let Some(from) = protected_from(text) {
        let from16 = crate::rules::utf16_offset(text, from);
        alerts.retain(|a| a.location + a.length <= from16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(text: &str) -> Option<&str> {
        protected_from(text).map(|i| &text[i..])
    }

    #[test]
    fn outlook_signature_with_sign_off() {
        let t = "Hello everyone! This is just a test of the emergency broadcast system.\n\nWarm Regards,\n\nAlex Morgan\nOperations Manager\n\nOffice: 555-019-2834 Ext. 104\n100 Example Parkway, Suite 400, Springfield, Example 01234\nalex.morgan@example.com | www.example.com";
        assert!(tail(t).unwrap().starts_with("Warm Regards,"));
    }

    #[test]
    fn v_r_sign_off_and_nbsp() {
        let t = "Their is a eror in this sentense.\n\nv/r\n\u{a0}\nAlex Morgan\nOperations Manager\n\u{a0}\u{a0}\u{a0}\nOffice: 555-019-2834 ext. 104\nalex.morgan@example.com\u{a0}| www.example.com\n\u{a0}";
        assert!(tail(t).unwrap().starts_with("v/r"));
    }

    #[test]
    fn dash_separator() {
        let t = "See you at noon. Their is a typo here.\n-- \nJon Smith\nAcme";
        assert!(tail(t).unwrap().starts_with("-- "));
    }

    #[test]
    fn contact_block_without_sign_off() {
        let t = "Please review the plan before Friday.\n\nJon Smith\nDirector\nPhone: 555-123-4567\njon@acme.com";
        assert!(tail(t).unwrap().starts_with("Jon Smith"));
    }

    #[test]
    fn quoted_reply_is_left_alone() {
        let t = "Sounds good, I will be their.\n\nThanks,\nJon\n\nFrom: Ann <ann@x.com>\nSent: Monday\nTo: Jon\nSubject: Lunch\n\nAre you comming?";
        assert!(tail(t).unwrap().starts_with("Thanks,"));
        let t2 = "Sounds good.\n\nOn Mon, Nov 3, 2026 at 9:00 AM Ann wrote:\n> Are you comming?";
        assert!(tail(t2).unwrap().starts_with("On Mon"));
    }

    #[test]
    fn plain_text_has_none() {
        assert_eq!(protected_from("Their is a eror in this sentense. We was late becuase of the meeting."), None);
        assert_eq!(protected_from("Thanks for the help with the report. It was very useful to the team.\nI will send the rest tomorrow."), None);
    }
}
