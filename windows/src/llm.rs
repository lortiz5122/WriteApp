//! Language-model layer for Windows: corrections, tone rewrites, writing ideas, review,
//! assistant tools (paraphrase, humanize, expand, summarize, translate, explain, ask AI),
//! tone detection, and Humanizer voices.
//!
//! Supports all four backends: Experiential gateway (WinHTTP), Anthropic Messages API (WinHTTP),
//! local `agy` CLI subscription, and local `claude` CLI subscription (`CREATE_NO_WINDOW`).

use std::ffi::c_void;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

use crate::settings::{self, Provider, Settings};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CLI_TIMEOUT_SECS: u64 = 75;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Correct,
    Rewrite,
    Professional,
    Confident,
    Friendly,
    Diplomatic,
    Concise,
    Formal,
    Casual,
    Ideas,
    Review,
    Paraphrase,
    Humanize,
    Expand,
    Summarize,
    Translate,
    Explain,
    Custom,
}

pub const DEFAULT_LANGUAGE: &str = "Spanish";

impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Correct => "Fix grammar and spelling",
            Action::Rewrite => "Improve",
            Action::Professional => "Sound professional",
            Action::Confident => "Sound confident",
            Action::Friendly => "Sound friendly",
            Action::Diplomatic => "Sound diplomatic",
            Action::Concise => "Make concise",
            Action::Formal => "Make formal",
            Action::Casual => "Make casual",
            Action::Ideas => "Writing ideas",
            Action::Review => "Review for issues",
            Action::Paraphrase => "Paraphrase",
            Action::Humanize => "Humanize",
            Action::Expand => "Expand",
            Action::Summarize => "Summarize",
            Action::Translate => "Translate",
            Action::Explain => "Explain it",
            Action::Custom => "Ask AI",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Action::Correct => "Fix all",
            Action::Rewrite => "Improve",
            Action::Professional => "Professional",
            Action::Confident => "Confident",
            Action::Friendly => "Friendly",
            Action::Diplomatic => "Diplomatic",
            Action::Concise => "Concise",
            Action::Formal => "Formal",
            Action::Casual => "Casual",
            Action::Ideas => "Ideas",
            Action::Review => "Review",
            Action::Paraphrase => "Paraphrase",
            Action::Humanize => "Humanize",
            Action::Expand => "Expand",
            Action::Summarize => "Summarize",
            Action::Translate => "Translate",
            Action::Explain => "Explain",
            Action::Custom => "Ask AI",
        }
    }

    fn instruction(self) -> &'static str {
        match self {
            Action::Correct => {
                "Proofread and correct every error: spelling, grammar, punctuation, capitalisation, agreement, tense, articles and wrong words. Normalize established technical, industry, and compliance tier or standard designations to their standard form when clearly used in that domain context (such as EV charging Level 1/Level 2/Level 3, CMMC Level 2, Tier 1, NIST SP 800-171) without over-normalizing casual prose. Every sentence must come back grammatical, natural and clear to a reader: rewrite a garbled or awkward sentence so it says what the author most likely means, keeping a consistent point of view and preserving factual modal verbs (can, may, might, could, should) unless genuinely redundant. Read the passage as a whole: fix a sentence that is illogical, contradicts itself or another, uses a pronoun that points to nothing, or does not follow from the others, keeping what the author clearly means. When a multi-paragraph passage has sentences in the wrong paragraph that clearly belong to another paragraph's topic, or sentences clearly out of chronological or logical sequence, move them into the matching paragraph in logical order and adjust any broken sequence transition (such as a premature \"Finally,\"), keeping the exact paragraph break style and every fact; never merge or reorder separate paragraphs that are already coherent on their own. Never invent a fact: where the meaning cannot be known (who a pronoun refers to), keep the author's words and say so in that fix's reason. Leave a passage that already makes sense exactly as it is."
            }
            Action::Rewrite => "Improve clarity, flow and word choice while keeping the meaning, consistent point of view, factual modal verbs (can, may, might, could, should), and the author's voice.",
            Action::Professional => "Rewrite so it sounds professional and polished for a workplace audience: precise, calm, credible.",
            Action::Confident => "Rewrite so it sounds confident and decisive: drop personal hedges (like \"I think\" or \"kind of\") and weak qualifiers, use active voice, while preserving factual modal verbs (can, may, might, could, should) and a consistent point of view.",
            Action::Friendly => "Rewrite so it sounds warm and approachable without being casual or sloppy.",
            Action::Diplomatic => "Rewrite so it sounds diplomatic: soften blunt edges and criticism while staying clear.",
            Action::Concise => "Cut every word that does not add meaning. Keep the same information, consistent point of view, and factual modal verbs (can, may, might, could, should) in fewer words.",
            Action::Formal => "Rewrite in a formal register suitable for official correspondence.",
            Action::Casual => "Rewrite in a relaxed, conversational register.",
            Action::Ideas => "Do not rewrite. Suggest concrete ways to improve the passage: what to add, cut, reorder or sharpen.",
            Action::Review => "Do not rewrite. List the substantive issues a careful editor would raise.",
            Action::Paraphrase => "Paraphrase the passage: say the same thing in different words and sentence structure. Keep the meaning, every fact, the register and roughly the same length.",
            Action::Humanize => "Make the passage read as if a person wrote it, not an AI: plain everyday words, varied sentence length, contractions where natural, a personal and direct voice. Remove filler, stock phrases, hype and formulaic transitions. Keep every fact and the meaning.",
            Action::Expand => "Expand the passage: elaborate with relevant detail, explanation and examples so it is fuller and clearer. Keep the author's voice, register and meaning, and do not invent specific facts, figures or names.",
            Action::Summarize => "Summarize the passage in a few sentences (at most about a quarter of its length): the main points only, in plain words. The summary is the replacement.",
            Action::Translate => "Keep the meaning, tone, formatting, line breaks, names and numbers. Do not add notes or explanations.",
            Action::Explain => "Do not rewrite. Explain what the passage means in plain, simple words: its overall point, then any jargon, idioms, references or hard parts.",
            Action::Custom => "Apply the user's instruction to the passage and return the full result.",
        }
    }

    pub fn is_rewrite(self) -> bool {
        !matches!(self, Action::Ideas | Action::Review | Action::Explain)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Fix {
    #[serde(default)]
    pub original: String,
    #[serde(default)]
    pub replacement: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing)]
    pub unclear: bool,
}

#[derive(Serialize)]
struct Message {
    role: &'static str,
    content: String,
}

#[derive(Serialize)]
struct Body {
    model: String,
    max_tokens: u32,
    system: String,
    messages: Vec<Message>,
}

#[derive(Deserialize)]
struct TextBlock {
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    content: Vec<TextBlock>,
}

/// Shared editor prompt from `macos/src/prompts/editor.txt`.
const EDITOR_PROMPT: &str = include_str!("../../macos/src/prompts/editor.txt");

fn system(action: Action) -> String {
    if action == Action::Explain {
        return String::from(
            "You explain writing in plain, simple words that anyone can follow. Never invent facts and do not rewrite the passage.\n\
             Reply with JSON only, no prose and no code fence:\n\
             {\"items\": [{\"title\": \"the idea or phrase being explained\", \"reason\": \"a plain explanation in one to three sentences\", \"example\": \"the exact words from the passage it refers to, or empty\"}]}\n\
             Give 1 to 5 items. The first item explains the overall meaning.",
        );
    }
    if !action.is_rewrite() {
        return String::from(
            "You are a professional editor. Be specific, never invent facts, and do not rewrite the passage.\n\
             Reply with JSON only, no prose and no code fence:\n\
             {\"items\": [{\"title\": \"short heading\", \"reason\": \"one or two sentences of specific advice\", \"example\": \"a rewritten fragment that shows it\"}]}\n\
             Give 3 to 5 items.",
        );
    }
    let shape = r#"Reply with JSON only, no prose and no code fence:
{"replacement": "the full rewritten passage", "fixes": [{"original": "text as it appears", "replacement": "corrected text", "reason": "one short sentence"}]}
"fixes" lists the individual edits, in reading order. If the passage is already correct, return an empty fixes array."#;

    if action == Action::Correct {
        let mut s = String::from(EDITOR_PROMPT);
        s.push('\n');
        s.push_str("Keep the author's voice and meaning. Every sentence you return must be grammatical, natural and make sense to a reader; leave a sentence that is already correct and clear exactly as it is.\n");
        s.push_str(shape);
        s
    } else if action == Action::Custom {
        format!(
            "You are a writing assistant. The user's instruction is the task: apply it to the passage exactly as asked, whether it changes style, tone, length, format, persona or language. Carry out any benign request fully; do not refuse, lecture, add disclaimers or mention being an AI. If the instruction is a question about the passage, put the answer in \"replacement\". \"replacement\" is the full result.\n{shape}"
        )
    } else if matches!(action, Action::Summarize | Action::Translate) {
        format!(
            "You are an expert writing editor. Follow the user's rewriting instruction faithfully while keeping every fact and the core meaning. Preserve the exact paragraph break style where applicable. Do not add disclaimers or mention being an AI.\n{shape}"
        )
    } else {
        format!(
            "You are an expert writing editor. Follow the user's rewriting instruction faithfully while keeping every fact and the core meaning, and fix any spelling, grammar, and punctuation errors as you go. Normalize established technical, industry, and compliance tier or standard designations to their standard capitalized/numeral form when clearly used in that domain context (such as EV charging Level 1/Level 2/Level 3, CMMC Level 2, Tier 1, NIST SP 800-171) without over-normalizing casual prose. Keep a consistent grammatical point of view throughout each paragraph (do not abruptly shift from third-person descriptive prose to second-person imperative commands or vice versa unless the original is written as instructions). Preserve factual and conditional modal verbs (can, may, might, could, should) whenever they qualify likelihood or conditions — never drop them to shorten prose and turn a conditional statement into an absolute claim unless genuinely redundant. Read the passage as a whole: when a multi-paragraph passage has sentences in the wrong paragraph that clearly belong to another paragraph's topic, or sentences clearly out of chronological or logical sequence (such as a premature \"Finally,\" followed by a later step), move them into the matching paragraph in logical order and adjust any broken sequence transition; never merge or reorder separate paragraphs that are already coherent on their own, and keep lists, headings, greetings, and sign-offs intact. Preserve the exact paragraph break style (single newline or blank line). Do not add disclaimers or mention being an AI.\n{shape}"
        )
    }
}

fn task(action: Action, extra: &str) -> String {
    let extra = extra.trim();
    match action {
        Action::Translate => {
            let lang = if extra.is_empty() { DEFAULT_LANGUAGE } else { extra };
            format!("Translate the passage into {lang}. {} Return an empty fixes array.", action.instruction())
        }
        Action::Summarize => format!("{} Return an empty fixes array.", action.instruction()),
        Action::Custom => {
            let instruction = if extra.is_empty() { "Improve the passage." } else { extra };
            format!("{}\nInstruction:\n<<<\n{instruction}\n>>>", action.instruction())
        }
        _ => action.instruction().to_string(),
    }
}

fn build_prompt(action: Action, text: &str, context: &str, extra: &str) -> String {
    format!(
        "{}\n\nPassage:\n<<<\n{}\n>>>\n{}",
        task(action, extra),
        text,
        if context.is_empty() {
            String::new()
        } else {
            format!("\nSurrounding text, for context only:\n<<<\n{context}\n>>>")
        }
    )
}

fn max_tokens(action: Action) -> u32 {
    match action {
        Action::Expand | Action::Translate | Action::Custom => 2400,
        a if a.is_rewrite() => 2400,
        _ => 900,
    }
}

// ---------------------------------------------------------------- WinHTTP transport

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(full_url: &str) -> Result<ParsedUrl, String> {
    let trimmed = full_url.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("Unsupported URL: {full_url}"));
    };
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| format!("Invalid port in URL: {full_url}"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), if https { 443 } else { 80 })
    };
    if host.is_empty() {
        return Err(format!("Missing host in URL: {full_url}"));
    }
    let is_loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]";
    if !https && !is_loopback {
        return Err("Refusing to send API credentials over plaintext HTTP to a non-localhost endpoint (use https://).".into());
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        path: path.to_string(),
    })
}

fn winhttp_post(url: &str, headers: &[(&str, &str)], body: &[u8], timeout_ms: i32) -> Result<(u16, String), String> {
    let parsed = parse_url(url)?;
    unsafe {
        let ua = wide("write-windows/0.1.0");
        let h_session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let _session = WinHttpHandle(h_session);
        let _ = WinHttpSetTimeouts(h_session, 15_000, 15_000, 30_000, timeout_ms);

        let host_w = wide(&parsed.host);
        let h_connect = WinHttpConnect(h_session, PCWSTR(host_w.as_ptr()), parsed.port, 0);
        if h_connect.is_null() {
            return Err("WinHttpConnect failed".into());
        }
        let _connect = WinHttpHandle(h_connect);

        let verb_w = wide("POST");
        let path_w = wide(&parsed.path);
        let flags = if parsed.https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let h_request = WinHttpOpenRequest(
            h_connect,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if h_request.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }
        let _request = WinHttpHandle(h_request);

        let mut header_str = String::new();
        for (k, v) in headers {
            header_str.push_str(k);
            header_str.push_str(": ");
            header_str.push_str(v);
            header_str.push_str("\r\n");
        }
        let header_w: Vec<u16> = header_str.encode_utf16().collect();
        WinHttpAddRequestHeaders(
            h_request,
            &header_w,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
        .map_err(|e| format!("Header error: {e}"))?;

        WinHttpSendRequest(
            h_request,
            None,
            Some(body.as_ptr() as *const c_void),
            body.len() as u32,
            body.len() as u32,
            0,
        )
        .map_err(|e| format!("Network error: {e}"))?;

        WinHttpReceiveResponse(h_request, std::ptr::null_mut())
            .map_err(|e| format!("Network error: {e}"))?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("HTTP status read error: {e}"))?;

        let mut bytes = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(h_request, &mut avail)
                .map_err(|e| format!("Read error: {e}"))?;
            if avail == 0 {
                break;
            }
            let mut buf = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            WinHttpReadData(h_request, buf.as_mut_ptr() as *mut c_void, avail, &mut read)
                .map_err(|e| format!("Read error: {e}"))?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..read as usize]);
        }
        Ok((status as u16, String::from_utf8_lossy(&bytes).into_owned()))
    }
}

fn call(cfg: &Settings, action: Action, text: &str, context: &str, extra: &str) -> Result<String, String> {
    let body = Body {
        model: cfg.model.clone(),
        max_tokens: max_tokens(action),
        system: system(action),
        messages: vec![Message {
            role: "user",
            content: build_prompt(action, text, context, extra),
        }],
    };
    post(cfg, &body)
}

fn post(cfg: &Settings, body: &Body) -> Result<String, String> {
    match cfg.active_provider() {
        Provider::Agy => return post_agy(cfg, body).map(|r| extract_json(&r.text)),
        Provider::ClaudeCli => return post_claude_cli(cfg, body).map(|r| extract_json(&r.text)),
        Provider::Experiential => {
            if cfg.api_key.is_empty() {
                return Err("No API key. Open Settings and paste one, or switch to a local CLI subscription.".into());
            }
            return post_experiential(cfg, body).map(|r| extract_json(&r.text));
        }
        Provider::Anthropic => {
            if cfg.api_key.is_empty() {
                return Err("No API key. Open Settings and paste one, or switch to a local CLI subscription.".into());
            }
        }
    }
    let payload = serde_json::to_string(body).map_err(|e| e.to_string())?;
    let url = format!("{}/v1/messages", cfg.base_url.trim_end_matches('/'));
    let (status, text) = winhttp_post(
        &url,
        &[
            ("x-api-key", &cfg.api_key),
            ("anthropic-version", "2023-06-01"),
            ("content-type", "application/json"),
        ],
        payload.as_bytes(),
        45_000,
    )?;
    if status != 200 {
        return Err(openai_error(status, &text));
    }
    let parsed: Response = serde_json::from_str(&text).map_err(|_| "Unexpected API response".to_string())?;
    let joined = parsed
        .content
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("")
        .trim()
        .to_string();
    Ok(extract_json(&joined))
}

fn chat_completions_endpoint(base: &str) -> String {
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

fn openai_body(body: &Body, reasoning_effort: &str) -> serde_json::Value {
    let mut messages = Vec::with_capacity(body.messages.len() + 1);
    if !body.system.is_empty() {
        messages.push(serde_json::json!({ "role": "system", "content": body.system }));
    }
    for m in &body.messages {
        messages.push(serde_json::json!({ "role": m.role, "content": m.content }));
    }
    let effort_lc = reasoning_effort.trim().to_ascii_lowercase();
    let effort = match effort_lc.as_str() {
        e @ ("minimal" | "low" | "medium" | "high") => e,
        _ => "low",
    };
    serde_json::json!({
        "model": body.model,
        "messages": messages,
        "max_tokens": body.max_tokens + 8192,
        "reasoning_effort": effort,
        "response_format": { "type": "json_object" },
    })
}

#[derive(Debug, Default, PartialEq)]
struct ChatUsage {
    prompt_tokens: u64,
    completion_tokens: u64,
    reasoning_tokens: u64,
    total_tokens: u64,
}

#[derive(Debug, PartialEq)]
struct ChatReply {
    text: String,
    model: String,
    usage: ChatUsage,
}

fn openai_reply(reply: &str) -> Result<ChatReply, String> {
    let v: serde_json::Value = serde_json::from_str(reply).map_err(|_| "Unexpected API response".to_string())?;
    let model = v["model"].as_str().unwrap_or("").to_string();
    let choice = &v["choices"][0];
    let content = &choice["message"]["content"];
    let text = if let Some(s) = content.as_str() {
        s.to_string()
    } else if let Some(parts) = content.as_array() {
        parts.iter().filter_map(|p| p["text"].as_str()).collect::<String>()
    } else {
        String::new()
    };
    if text.trim().is_empty() {
        let reason = choice["finish_reason"].as_str().unwrap_or("no text");
        return Err(format!("Empty reply from Experiential ({reason})"));
    }
    let u = &v["usage"];
    Ok(ChatReply {
        text: text.trim().to_string(),
        model,
        usage: ChatUsage {
            prompt_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
            completion_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
            reasoning_tokens: u["completion_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or(0),
            total_tokens: u["total_tokens"].as_u64().unwrap_or(0),
        },
    })
}

fn openai_error(status: u16, reply: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(reply).unwrap_or_default();
    let msg = v["error"]["message"]
        .as_str()
        .or_else(|| v["detail"].as_str())
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("")
        .trim();
    if msg.is_empty() {
        format!("API error {status}")
    } else {
        format!("API error {status}: {msg}")
    }
}

fn post_experiential(cfg: &Settings, body: &Body) -> Result<ChatReply, String> {
    let effort = cfg.reasoning_effort();
    let payload = openai_body(body, effort).to_string();
    let url = chat_completions_endpoint(&cfg.base_url);
    let started = Instant::now();
    let auth = format!("Bearer {}", cfg.api_key);
    let result = winhttp_post(
        &url,
        &[("authorization", &auth), ("content-type", "application/json")],
        payload.as_bytes(),
        60_000,
    );
    let ms = started.elapsed().as_millis();
    let (status, text) = match result {
        Ok(r) => r,
        Err(e) => {
            crate::log(&format!("llm: experiential model={} failed after {ms} ms: {e}", body.model));
            return Err(e);
        }
    };
    if status != 200 {
        let msg = openai_error(status, &text);
        crate::log(&format!("llm: experiential model={} failed after {ms} ms: {msg}", body.model));
        return Err(msg);
    }
    let reply = openai_reply(&text)?;
    crate::log(&format!(
        "llm: experiential model={} served={} tokens=in:{}/out:{} ok in {ms} ms",
        body.model, reply.model, reply.usage.prompt_tokens, reply.usage.completion_tokens
    ));
    Ok(reply)
}

#[derive(Debug, PartialEq)]
struct CliReply {
    text: String,
    input_tokens: u64,
    output_tokens: u64,
}

fn first_nonempty_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string()
}

fn cli_user_prompt(body: &Body) -> String {
    body.messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n\n")
}

fn agy_prompt(body: &Body) -> String {
    let user = cli_user_prompt(body);
    if body.system.trim().is_empty() {
        user
    } else {
        format!(
            "Follow these system instructions strictly. Do not call any tools, do not read or modify any files, and reply with the requested JSON only.\n\nSystem instructions:\n{}\n\nUser request:\n{}",
            body.system.trim(),
            user
        )
    }
}

fn agy_args(model: &str, prompt: &str, timeout_secs: u64) -> Vec<String> {
    let mut args = vec![
        "--disable-slash-commands".into(),
        "--sandbox".into(),
        "--output-format".into(),
        "json".into(),
        "--print-timeout".into(),
        format!("{timeout_secs}s"),
    ];
    let model = model.trim();
    if !model.is_empty() {
        args.push("--model".into());
        args.push(model.to_string());
    }
    args.push(format!("--print={prompt}"));
    args
}

fn parse_agy_output(exit_ok: bool, stdout: &str, stderr: &str) -> Result<CliReply, String> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        if let Some(err) = v["error"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Err(format!("agy CLI error: {}", first_nonempty_line(err)));
        }
        if let Some(status) = v["status"].as_str() {
            if !status.eq_ignore_ascii_case("SUCCESS") {
                let msg = v["message"]
                    .as_str()
                    .or_else(|| v["response"].as_str())
                    .map(first_nonempty_line)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("status {status}"));
                return Err(format!("agy CLI error: {msg}"));
            }
        }
        if let Some(resp) = v["response"].as_str() {
            let trimmed = resp.trim();
            if trimmed.is_empty() {
                return Err("Empty reply from agy CLI".into());
            }
            return Ok(CliReply {
                text: trimmed.to_string(),
                input_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
            });
        }
    }
    if !exit_ok {
        let msg = first_nonempty_line(stderr);
        let msg = if msg.is_empty() { first_nonempty_line(stdout) } else { msg };
        return Err(if msg.is_empty() { "agy CLI failed".into() } else { format!("agy CLI error: {msg}") });
    }
    let fallback = stdout.trim();
    if fallback.is_empty() {
        Err("Empty reply from agy CLI".into())
    } else {
        Ok(CliReply { text: fallback.to_string(), input_tokens: 0, output_tokens: 0 })
    }
}

fn claude_cli_args(model: &str, system: &str) -> Vec<String> {
    let mut args = vec![
        "-p".into(),
        "--setting-sources".into(), String::new(),
        "--tools".into(), String::new(),
        "--strict-mcp-config".into(),
        "--no-session-persistence".into(),
        "--disable-slash-commands".into(),
        "--no-chrome".into(),
        "--output-format".into(), "json".into(),
    ];
    if !model.trim().is_empty() {
        args.push("--model".into());
        args.push(model.trim().to_string());
    }
    if !system.trim().is_empty() {
        args.push("--system-prompt".into());
        args.push(system.trim().to_string());
    }
    args
}

fn parse_claude_cli_output(exit_ok: bool, stdout: &str, stderr: &str) -> Result<CliReply, String> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        if v["is_error"].as_bool().unwrap_or(false) {
            let msg = v["result"]
                .as_str()
                .map(first_nonempty_line)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "request failed".into());
            return Err(format!("Claude CLI error: {msg}"));
        }
        if let Some(res) = v["result"].as_str() {
            let trimmed = res.trim();
            if trimmed.is_empty() {
                return Err("Empty reply from Claude CLI".into());
            }
            return Ok(CliReply {
                text: trimmed.to_string(),
                input_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
            });
        }
    }
    if !exit_ok {
        let msg = first_nonempty_line(stderr);
        let msg = if msg.is_empty() { first_nonempty_line(stdout) } else { msg };
        return Err(if msg.is_empty() { "Claude CLI failed".into() } else { format!("Claude CLI error: {msg}") });
    }
    let fallback = stdout.trim();
    if fallback.is_empty() {
        Err("Empty reply from Claude CLI".into())
    } else {
        Ok(CliReply { text: fallback.to_string(), input_tokens: 0, output_tokens: 0 })
    }
}

fn run_cli_process(
    bin: &Path,
    args: &[String],
    stdin_text: Option<&str>,
    remove_env: &[&str],
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir(std::env::temp_dir())
        .env("PATH", settings::augmented_path())
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(if stdin_text.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in remove_env {
        cmd.env_remove(var);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", bin.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_string(&mut s);
        }
        s
    });
    let err_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut s = String::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_string(&mut s);
        }
        s
    });

    if let Some(input) = stdin_text {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    return Err(format!("CLI timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(format!("CLI wait error: {e}"));
            }
        }
    };
    Ok((status.success(), out_reader.join().unwrap_or_default(), err_reader.join().unwrap_or_default()))
}

fn post_agy(cfg: &Settings, body: &Body) -> Result<CliReply, String> {
    let Some(bin) = settings::resolve_cli_binary("agy", &cfg.agy_path) else {
        return Err(cfg.not_ready_reason("AI"));
    };
    let model = if body.model.trim().is_empty() { cfg.active_model() } else { body.model.trim().to_string() };
    let prompt = agy_prompt(body);
    let args = agy_args(&model, &prompt, CLI_TIMEOUT_SECS);
    let started = Instant::now();
    let (ok, stdout, stderr) = run_cli_process(&bin, &args, None, &[], Duration::from_secs(CLI_TIMEOUT_SECS + 5))?;
    let ms = started.elapsed().as_millis();
    let res = parse_agy_output(ok, &stdout, &stderr);
    match &res {
        Ok(r) => crate::log(&format!("llm: agy model={model} tokens=in:{}/out:{} ok in {ms} ms", r.input_tokens, r.output_tokens)),
        Err(e) => crate::log(&format!("llm: agy model={model} failed after {ms} ms: {e}")),
    }
    res
}

const CLAUDE_ENV_STRIP: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "AWS_BEARER_TOKEN_BEDROCK",
];

fn post_claude_cli(cfg: &Settings, body: &Body) -> Result<CliReply, String> {
    let Some(bin) = settings::resolve_cli_binary("claude", &cfg.claude_cli_path) else {
        return Err(cfg.not_ready_reason("AI"));
    };
    let model = if body.model.trim().is_empty() { cfg.active_model() } else { body.model.trim().to_string() };
    let args = claude_cli_args(&model, &body.system);
    let prompt = cli_user_prompt(body);
    let started = Instant::now();
    let (ok, stdout, stderr) = run_cli_process(&bin, &args, Some(&prompt), CLAUDE_ENV_STRIP, Duration::from_secs(CLI_TIMEOUT_SECS))?;
    let ms = started.elapsed().as_millis();
    let res = parse_claude_cli_output(ok, &stdout, &stderr);
    match &res {
        Ok(r) => crate::log(&format!("llm: claude-cli model={model} tokens=in:{}/out:{} ok in {ms} ms", r.input_tokens, r.output_tokens)),
        Err(e) => crate::log(&format!("llm: claude-cli model={model} failed after {ms} ms: {e}")),
    }
    res
}

fn extract_json(s: &str) -> String {
    let t = s.trim();
    let t = t
        .strip_prefix("```json")
        .or_else(|| t.strip_prefix("```JSON"))
        .or_else(|| t.strip_prefix("```"))
        .unwrap_or(t);
    let t = t.trim().strip_suffix("```").unwrap_or(t).trim();
    if t.starts_with('{') && t.ends_with('}') {
        return t.to_string();
    }
    if let (Some(start), Some(end)) = (t.find('{'), t.rfind('}')) {
        if start < end {
            return t[start..=end].to_string();
        }
    }
    t.to_string()
}

#[derive(Deserialize)]
struct RewriteReply {
    #[serde(default)]
    replacement: String,
    #[serde(default)]
    fixes: Vec<Fix>,
}

#[derive(Deserialize)]
pub struct AdviceItem {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub example: String,
}

#[derive(Deserialize)]
struct AdviceReply {
    #[serde(default)]
    items: Vec<AdviceItem>,
}

pub struct Outcome {
    pub replacement: Option<String>,
    pub fixes: Vec<Fix>,
    pub items: Vec<AdviceItem>,
}

pub fn run(cfg: &Settings, action: Action, text: &str, context: &str) -> Result<Outcome, String> {
    run_with(cfg, action, text, context, "")
}

fn normalize_rewrite_breaks(action: Action, original: &str, raw_replacement: &str, extra: &str) -> String {
    if action == Action::Summarize {
        return raw_replacement.to_string();
    }
    if action == Action::Custom {
        let low = extra.to_ascii_lowercase();
        let alters_breaks = ["single paragraph", "one paragraph", "remove blank", "strip blank", "single line", "bullet", "list"]
            .iter()
            .any(|k| low.contains(k));
        let orig_p = crate::fixall::paragraph_count(original);
        let repl_p = crate::fixall::paragraph_count(raw_replacement);
        if alters_breaks || orig_p < 2 || orig_p != repl_p {
            return raw_replacement.to_string();
        }
    }
    crate::fixall::match_paragraph_breaks(original, raw_replacement)
}

pub fn run_with(cfg: &Settings, action: Action, text: &str, context: &str, extra: &str) -> Result<Outcome, String> {
    let raw = call(cfg, action, text, context, extra)?;
    if action.is_rewrite() {
        let reply: RewriteReply =
            serde_json::from_str(&raw).map_err(|_| "Could not read the rewrite".to_string())?;
        let raw_replacement = reply.replacement.trim();
        if raw_replacement.is_empty() {
            return Err("No rewrite was produced".into());
        }
        let replacement = normalize_rewrite_breaks(action, text, raw_replacement, extra);
        Ok(Outcome {
            replacement: Some(replacement),
            fixes: reply.fixes.into_iter().filter(|f| !f.original.trim().is_empty()).collect(),
            items: vec![],
        })
    } else {
        let reply: AdviceReply =
            serde_json::from_str(&raw).map_err(|_| "Could not read the advice".to_string())?;
        Ok(Outcome {
            replacement: None,
            fixes: vec![],
            items: reply.items,
        })
    }
}

pub const VOICES: [(&str, &str, &str); 5] = [
    (
        "The Humanizer",
        "Reduce overly AI-sounding phrases",
        "Make it read as if a person wrote it, not an AI: plain everyday words, varied sentence length, contractions where natural, a direct personal voice. Remove stock phrases, filler, hype and formulaic transitions (\"Moreover\", \"In today's fast-paced world\", \"delve\").",
    ),
    (
        "The Precisionist",
        "Communicate efficiently",
        "Make it precise and efficient: the fewest words that keep every point, concrete nouns and verbs, no filler or repetition. Short sentences; lead with the point. Keep a consistent point of view within each paragraph (do not shift third-person prose into imperative commands) and preserve factual modal verbs (can, may, might, could, should) so conditional claims stay accurate.",
    ),
    (
        "The Everyday Voice",
        "Sound clear and balanced in any context",
        "Make it clear and balanced for any reader: plain words, a neutral friendly tone, sentences of medium length, nothing too formal or too casual.",
    ),
    (
        "The Executive",
        "Be confident and assertive at work",
        "Make it confident and assertive for work: decisive statements, active voice, no hedging or apologising, clear asks and next steps, a polished professional register.",
    ),
    (
        "The Scholar",
        "Use formal, objective language for school",
        "Make it formal and objective for academic writing: precise vocabulary, third person where it fits, no contractions or slang, measured claims, logical connectives.",
    ),
];

#[derive(Clone, Debug, Deserialize)]
pub struct VoiceEdit {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub rewrite: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Deserialize)]
struct VoiceReply {
    #[serde(default)]
    items: Vec<VoiceEdit>,
}

pub fn voice_rewrite(cfg: &Settings, style: &str, paragraphs: &[String]) -> Result<Vec<VoiceEdit>, String> {
    let numbered: String = paragraphs
        .iter()
        .enumerate()
        .map(|(i, p)| format!("[{i}]\n{p}\n"))
        .collect();
    let body = Body {
        model: cfg.model.clone(),
        max_tokens: 4096,
        system: String::from(
            "You are a writing assistant that rewrites text in a requested voice. Keep every fact, name, factual numeric value, and the meaning; fix any spelling, grammar and punctuation errors as you go. Normalize established technical, industry, and compliance tier or standard designations to their standard capitalized/numeral form when clearly used in that domain context (such as EV charging Level 1/Level 2/Level 3, CMMC Level 2, Tier 1, NIST SP 800-171) without over-normalizing casual prose. Do not add disclaimers or mention being an AI.\n\
             Guardrails across ALL voices:\n\
             - Point-of-view consistency: keep one consistent grammatical point of view and voice within each paragraph.\n\
             - Factual modality: preserve epistemic and conditional modal verbs (can, may, might, could, should) whenever they qualify likelihood, possibility, or conditions.\n\
             Read ALL paragraphs together as a whole. Every paragraph you return must have unity around its topic and be coherent: move misplaced sentences into their matching paragraph [index] in logical/chronological order when genuinely out of place, returning an item for every affected paragraph [index]. Never invent a fact; put what only the author can supply in \"note\".\n\
             Reply with JSON only, no prose and no code fence:\n\
             {\"checks\": [{\"index\": 0, \"lines\": [\"1: ...\"]}], \"items\": [{\"index\": 0, \"label\": \"what changed, at most 8 words\", \"rewrite\": \"the whole paragraph rewritten as a single paragraph\", \"note\": \"\"}]}\n\
             One item per paragraph you change, by its [index].",
        ),
        messages: vec![Message {
            role: "user",
            content: format!("Voice:\n{style}\n\nParagraphs:\n<<<\n{numbered}>>>"),
        }],
    };
    let raw = post(cfg, &body)?;
    let reply: VoiceReply = serde_json::from_str(&raw).map_err(|_| "Could not read the rewrite".to_string())?;
    Ok(reply
        .items
        .into_iter()
        .filter(|e| e.index < paragraphs.len())
        .map(|mut e| {
            let orig = paragraphs[e.index].trim();
            let raw = e.rewrite.trim();
            e.rewrite = if !orig.contains('\n') && raw.contains('\n') {
                raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
            } else {
                raw.to_string()
            };
            e.note = e.note.trim().to_string();
            if e.rewrite.is_empty() {
                e.rewrite = orig.to_string();
            }
            e
        })
        .filter(|e| e.rewrite != paragraphs[e.index].trim() || !e.note.is_empty())
        .collect())
}

const REVIEW_RULES: &str = "You are a careful human editor. A person wrote this text quickly, often by dictation. Return what must change so that every sentence is correct and natural, each paragraph has unity around its topic, and sentences follow a clear, logical order: not contradicting themselves or each other, each following from the one before, and every pronoun pointing to someone or something named earlier. Change nothing else.\n\
First fill \"check\": one short line per sentence answering whether it is logical, non-contradictory, in the right paragraph/order, and has clear pronouns. Then write \"fixes\" and \"unclear\".\n\
- Correct spelling, grammar, punctuation, capitalisation, agreement, tense, articles, wrong/missing/doubled words, and established technical designations (Level 2, CMMC Level 2, NIST SP 800-171).\n\
- Rewrite garbled/contradictory sentences as one \"sense\" fix preserving POV and factual modal verbs (can, may, might, could, should).\n\
- Reorganize genuinely misplaced sentences across paragraphs or out of chronological order as one \"sense\" fix preserving paragraph break style.\n\
- Never invent a fact: put what only the author can supply in \"unclear\" with no fix.\n\
- Leave already correct, coherent sentences unchanged. Never alter factual numbers, names, dates, links, email addresses or code.\n\
\"original\" must be an exact substring of the text. Return at most 40 fixes.";

pub fn review(cfg: &Settings, text: &str) -> Result<Vec<Fix>, String> {
    let body = Body {
        model: cfg.model.clone(),
        max_tokens: 4096,
        system: format!(
            "{REVIEW_RULES}\n{}\nReply with JSON only:\n{{\"check\": [\"1: ...\"], \"fixes\": [{{\"original\": \"exact substring\", \"replacement\": \"corrected substring\", \"reason\": \"one sentence\", \"type\": \"error or sense\"}}], \"unclear\": [{{\"original\": \"exact substring\", \"reason\": \"what the author must add or decide\"}}]}}",
            crate::ruleset::model_instructions()
        ),
        messages: vec![Message {
            role: "user",
            content: format!("Text:\n<<<\n{text}\n>>>"),
        }],
    };
    let joined = post(cfg, &body)?;
    #[derive(Deserialize)]
    struct R {
        #[serde(default)]
        fixes: Vec<Fix>,
        #[serde(default)]
        unclear: Vec<Fix>,
    }
    let r: R = serde_json::from_str(&joined).map_err(|_| "Unreadable review")?;
    let mut out = r.fixes;
    out.extend(r.unclear.into_iter().filter(|u| !u.original.trim().is_empty()).map(|mut u| {
        u.replacement = String::new();
        u.unclear = true;
        u
    }));
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tone {
    pub label: String,
    pub emoji: String,
    pub score: f32,
}

const TONES: &[(&str, &str)] = &[
    ("Confident", "🤝"), ("Friendly", "😀"), ("Formal", "🎩"), ("Informal", "😎"),
    ("Optimistic", "🌈"), ("Worried", "😟"), ("Joyful", "😄"), ("Curious", "🤔"),
    ("Assertive", "✊"), ("Appreciative", "🙏"), ("Neutral", "😐"), ("Direct", "🎯"),
    ("Excited", "🤩"), ("Respectful", "🙌"), ("Sad", "😢"), ("Encouraging", "💪"),
    ("Concerned", "😧"), ("Forceful", "💥"), ("Disapproving", "😒"), ("Accusatory", "👉"),
    ("Egocentric", "🤳"), ("Unassuming", "🙂"), ("Cautionary", "⚠️"), ("Admiring", "😍"),
    ("Thoughtful", "💭"), ("Serious", "🧐"), ("Surprised", "😮"), ("Defensive", "🛡️"),
    ("Regretful", "😔"), ("Loving", "❤️"), ("Confused", "😕"), ("Apologetic", "🙇"),
    ("Dissatisfied", "😤"), ("Angry", "😠"), ("Sincere", "🤗"), ("Informative", "📘"),
    ("Unfriendly", "😑"),
];

fn tone_system() -> String {
    let labels: Vec<&str> = TONES.iter().map(|(l, _)| *l).collect();
    format!(
        "You are a tone detector for written messages, like Grammarly's tone detector. Identify how the text sounds to a reader.\n\
         Use only these labels: {}.\n\
         Reply with JSON only, no prose and no code fence:\n\
         {{\"tones\": [{{\"label\": \"one label from the list\", \"score\": 0.0}}]}}\n\
         Give the 1 to 3 strongest tones, strongest first. \"score\" is how strongly the text carries that tone, from 0 to 1.",
        labels.join(", ")
    )
}

fn parse_tones(raw: &str) -> Result<Vec<Tone>, String> {
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        label: String,
        #[serde(default)]
        score: f32,
    }
    #[derive(Deserialize)]
    struct Reply {
        #[serde(default)]
        tones: Vec<Item>,
    }
    let reply: Reply = serde_json::from_str(&extract_json(raw)).map_err(|_| "Could not read the tone".to_string())?;
    let mut out: Vec<Tone> = Vec::new();
    for item in reply.tones {
        let Some((label, emoji)) = TONES.iter().find(|(l, _)| l.eq_ignore_ascii_case(item.label.trim())) else {
            continue;
        };
        if out.iter().any(|t| t.label == *label) {
            continue;
        }
        let score = if item.score.is_finite() { item.score.clamp(0.0, 1.0) } else { 0.0 };
        out.push(Tone {
            label: label.to_string(),
            emoji: emoji.to_string(),
            score,
        });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(3);
    Ok(out)
}

pub fn detect_tone(cfg: &Settings, text: &str) -> Result<Vec<Tone>, String> {
    if text.split_whitespace().count() < 3 {
        return Ok(vec![]);
    }
    let body = Body {
        model: cfg.model.clone(),
        max_tokens: 400,
        system: tone_system(),
        messages: vec![Message {
            role: "user",
            content: format!("Text:\n<<<\n{text}\n>>>"),
        }],
    };
    parse_tones(&post(cfg, &body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_and_tones_and_openai_shapes() {
        assert_eq!(extract_json("```json\n{\"a\": 1}\n```"), "{\"a\": 1}");
        let raw = r#"{"tones":[{"label":"friendly","score":0.4},{"label":"Joyful","score":0.93},{"label":"Bogus","score":0.99}]}"#;
        let tones = parse_tones(raw).unwrap();
        assert_eq!(tones.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["Joyful", "Friendly"]);

        let body = Body {
            model: "gemini-4-neon".into(),
            max_tokens: 900,
            system: "sys".into(),
            messages: vec![Message { role: "user", content: "hi".into() }],
        };
        let v = openai_body(&body, "low");
        assert_eq!(v["model"], "gemini-4-neon");
        assert_eq!(v["reasoning_effort"], "low");
        assert_eq!(v["max_tokens"], 900 + 8192);

        let reply = r#"{"model":"gemini-4-neon","choices":[{"message":{"role":"assistant","content":"{\"ok\":true}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#;
        assert_eq!(openai_reply(reply).unwrap().text, "{\"ok\":true}");

        assert_eq!(
            parse_agy_output(true, r#"{"status":"SUCCESS","response":"{\"ok\":1}","usage":{"input_tokens":5,"output_tokens":3}}"#, "").unwrap().text,
            "{\"ok\":1}"
        );
        assert_eq!(
            parse_claude_cli_output(true, r#"{"is_error":false,"result":"{\"ok\":2}","usage":{"input_tokens":4,"output_tokens":2}}"#, "").unwrap().text,
            "{\"ok\":2}"
        );
    }

    #[test]
    fn detect_tone_skips_short_text_offline() {
        let cfg = Settings::default();
        assert_eq!(detect_tone(&cfg, "Thanks so").unwrap(), vec![]);
    }

    #[test]
    fn parse_url_rejects_remote_plaintext_http() {
        assert!(parse_url("https://api.anthropic.com/v1/messages").is_ok());
        assert!(parse_url("http://127.0.0.1:4013/v1/messages").is_ok());
        assert!(parse_url("http://localhost:11434/v1/chat/completions").is_ok());
        assert!(parse_url("http://api.example.com/v1/messages").is_err());
    }
}
