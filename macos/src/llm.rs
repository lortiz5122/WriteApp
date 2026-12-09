//! Language-model layer: corrections, tone rewrites, writing ideas, a deeper review, the
//! assistant tools (paraphrase, humanize, expand, summarize, translate, explain, ask AI) and
//! tone detection.
//!
//! Uses the Experiential gateway (OpenAI Chat Completions API) for `gemini-4-neon` on low effort
//! by default, the Anthropic Messages API when the provider is "anthropic", or a local CLI
//! subscription (`agy` or `claude`) when the provider is "agy" or "claude", with a JSON-only
//! contract so the UI can render real fixes instead of prose.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::settings::{self, Provider, Settings};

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
    // New variants go after `Review`: card.rs indexes the first eleven by position.
    Paraphrase,
    Humanize,
    Expand,
    Summarize,
    Translate,
    Explain,
    Custom,
}

/// Target language for `Translate` when none is given.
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

    /// Short button caption.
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
            Action::Rewrite => {
                "Improve clarity, flow and word choice while keeping the meaning, consistent point of view, factual modal verbs (can, may, might, could, should), and the author's voice."
            }
            Action::Professional => {
                "Rewrite so it sounds professional and polished for a workplace audience: precise, calm, credible."
            }
            Action::Confident => {
                "Rewrite so it sounds confident and decisive: drop personal hedges (like \"I think\" or \"kind of\") and weak qualifiers, use active voice, while preserving factual modal verbs (can, may, might, could, should) and a consistent point of view."
            }
            Action::Friendly => {
                "Rewrite so it sounds warm and approachable without being casual or sloppy."
            }
            Action::Diplomatic => {
                "Rewrite so it sounds diplomatic: soften blunt edges and criticism while staying clear."
            }
            Action::Concise => {
                "Cut every word that does not add meaning. Keep the same information, consistent point of view, and factual modal verbs (can, may, might, could, should) in fewer words."
            }
            Action::Formal => "Rewrite in a formal register suitable for official correspondence.",
            Action::Casual => "Rewrite in a relaxed, conversational register.",
            Action::Ideas => {
                "Do not rewrite. Suggest concrete ways to improve the passage: what to add, cut, reorder or sharpen."
            }
            Action::Review => {
                "Do not rewrite. List the substantive issues a careful editor would raise."
            }
            Action::Paraphrase => {
                "Paraphrase the passage: say the same thing in different words and sentence structure. Keep the meaning, every fact, the register and roughly the same length."
            }
            Action::Humanize => {
                "Make the passage read as if a person wrote it, not an AI: plain everyday words, varied sentence length, contractions where natural, a personal and direct voice. Remove filler, stock phrases, hype and formulaic transitions. Keep every fact and the meaning."
            }
            Action::Expand => {
                "Expand the passage: elaborate with relevant detail, explanation and examples so it is fuller and clearer. Keep the author's voice, register and meaning, and do not invent specific facts, figures or names."
            }
            Action::Summarize => {
                "Summarize the passage in a few sentences (at most about a quarter of its length): the main points only, in plain words. The summary is the replacement."
            }
            Action::Translate => {
                "Keep the meaning, tone, formatting, line breaks, names and numbers. Do not add notes or explanations."
            }
            Action::Explain => {
                "Do not rewrite. Explain what the passage means in plain, simple words: its overall point, then any jargon, idioms, references or hard parts."
            }
            Action::Custom => {
                "Apply the user's instruction to the passage and return the full result."
            }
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
    /// "sense" for a rewrite that makes the paragraph make sense (logic, contradiction, a
    /// pronoun, how sentences connect); anything else is a word-level error.
    #[serde(default, rename = "type")]
    pub kind: String,
    /// Something only the author can settle (who "He" is): shown as advice with no fix.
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

/// The editor prompt, kept in a file so it can be tuned without touching code.
const EDITOR_PROMPT: &str = include_str!("prompts/editor.txt");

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

fn validate_endpoint_transport(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if host.starts_with('[') {
            host.split(']').next().map(|s| format!("{s}]")).unwrap_or_default()
        } else {
            host.split(':').next().unwrap_or("").to_string()
        };
        if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]" {
            return Ok(());
        }
        return Err("Refusing to send API credentials over plaintext HTTP to a non-localhost endpoint (use https://).".into());
    }
    Err(format!("Unsupported endpoint URL scheme: {trimmed}"))
}

fn endpoint(base: &str) -> String {
    format!("{}/v1/messages", base.trim_end_matches('/'))
}

fn http_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(35)))
        .build();
    ureq::Agent::new_with_config(config)
}

/// The task text for one action. `extra` is the target language for `Translate`
/// (default `DEFAULT_LANGUAGE`) and the user's instruction for `Custom`; other actions ignore it.
fn task(action: Action, extra: &str) -> String {
    let extra = extra.trim();
    match action {
        Action::Translate => {
            let lang = if extra.is_empty() { DEFAULT_LANGUAGE } else { extra };
            format!(
                "Translate the passage into {lang}. {} Return an empty fixes array.",
                action.instruction()
            )
        }
        Action::Summarize => format!("{} Return an empty fixes array.", action.instruction()),
        Action::Custom => {
            let instruction = if extra.is_empty() {
                "Improve the passage."
            } else {
                extra
            };
            format!("{}\nInstruction:\n<<<\n{instruction}\n>>>", action.instruction())
        }
        _ => action.instruction().to_string(),
    }
}

/// The user message for one action. Pure, so it can be tested without HTTP.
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

/// One request. Returns the parsed JSON text.
fn call(
    cfg: &Settings,
    action: Action,
    text: &str,
    context: &str,
    extra: &str,
) -> Result<String, String> {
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

/// Send one request; returns the reply text with any JSON pulled out of fences.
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
    let url = endpoint(&cfg.base_url);
    validate_endpoint_transport(&url)?;

    let response = http_agent()
        .post(&url)
        .header("x-api-key", &cfg.api_key)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .send(payload.as_str())
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => format!("API error {code}"),
            other => other.to_string(),
        })?;

    let text = response
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let parsed: Response =
        serde_json::from_str(&text).map_err(|_| "Unexpected API response".to_string())?;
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

/// The OpenAI Chat Completions URL under `base` (e.g. `https://api.experientiallabs.ai/v1`).
fn chat_completions_endpoint(base: &str) -> String {
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

/// The OpenAI Chat Completions request body for Experiential. Pure, so it can be tested.
/// `max_tokens` includes reasoning headroom so thinking tokens never truncate the JSON reply.
fn openai_body(body: &Body, reasoning_effort: &str) -> serde_json::Value {
    let mut messages = Vec::with_capacity(body.messages.len() + 1);
    if !body.system.is_empty() {
        messages.push(serde_json::json!({
            "role": "system",
            "content": body.system,
        }));
    }
    for m in &body.messages {
        messages.push(serde_json::json!({
            "role": m.role,
            "content": m.content,
        }));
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
    cost: Option<f64>,
    is_byok: Option<bool>,
}

#[derive(Debug, PartialEq)]
struct ChatReply {
    text: String,
    model: String,
    usage: ChatUsage,
}

/// Parse an OpenAI Chat Completions reply, returning the assistant text, served model and usage.
fn openai_reply(reply: &str) -> Result<ChatReply, String> {
    let v: serde_json::Value =
        serde_json::from_str(reply).map_err(|_| "Unexpected API response".to_string())?;
    let model = v["model"].as_str().unwrap_or("").to_string();
    let choice = &v["choices"][0];
    let content = &choice["message"]["content"];
    let text = if let Some(s) = content.as_str() {
        s.to_string()
    } else if let Some(parts) = content.as_array() {
        parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<String>()
    } else {
        String::new()
    };
    if text.trim().is_empty() {
        let reason = choice["finish_reason"].as_str().unwrap_or("no text");
        return Err(format!("Empty reply from Experiential ({reason})"));
    }
    let u = &v["usage"];
    let usage = ChatUsage {
        prompt_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
        completion_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
        reasoning_tokens: u["completion_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or(0),
        total_tokens: u["total_tokens"].as_u64().unwrap_or(0),
        cost: u["cost"].as_f64(),
        is_byok: u["is_byok"].as_bool(),
    };
    Ok(ChatReply {
        text: text.trim().to_string(),
        model,
        usage,
    })
}

/// A short, readable error from an OpenAI-compatible error reply.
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

/// One Experiential OpenAI Chat Completions call. Logs model, endpoint, effort, usage and time; never the key.
fn post_experiential(cfg: &Settings, body: &Body) -> Result<ChatReply, String> {
    let effort = cfg.reasoning_effort();
    let payload = openai_body(body, effort).to_string();
    let url = chat_completions_endpoint(&cfg.base_url);
    validate_endpoint_transport(&url)?;
    let started = std::time::Instant::now();
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build(),
    );
    let result = agent
        .post(&url)
        .header("authorization", &format!("Bearer {}", cfg.api_key))
        .header("content-type", "application/json")
        .send(payload.as_str());
    let ms = started.elapsed().as_millis();
    let fail = |msg: String| {
        crate::log(&format!(
            "llm: experiential model={} endpoint={url} effort={effort} failed after {ms} ms: {msg}",
            body.model
        ));
        Err(msg)
    };
    let response = match result {
        Ok(r) => r,
        Err(e) => return fail(e.to_string()),
    };
    let status = response.status().as_u16();
    let text = response.into_body().read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return fail(openai_error(status, &text));
    }
    let reply = openai_reply(&text)?;
    crate::log(&format!(
        "llm: experiential model={} served={} endpoint={url} effort={effort} tokens=in:{}/out:{}(reason:{})/total:{} ok in {ms} ms",
        body.model,
        reply.model,
        reply.usage.prompt_tokens,
        reply.usage.completion_tokens,
        reply.usage.reasoning_tokens,
        reply.usage.total_tokens,
    ));
    Ok(reply)
}

const CLI_TIMEOUT_SECS: u64 = 75;

#[derive(Debug, PartialEq)]
struct CliReply {
    text: String,
    input_tokens: u64,
    output_tokens: u64,
}

fn first_nonempty_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Join user messages for a CLI backend prompt.
fn cli_user_prompt(body: &Body) -> String {
    body.messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Combined prompt for `agy` (which takes a single prompt string via `--print=<prompt>`).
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

/// Exact non-interactive arguments for `agy` CLI (`--print=<prompt>` attached with `=` so
/// prompts starting with `-` are never misinterpreted as flags).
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

/// Parse `agy --output-format json` stdout/stderr into reply text and token counts.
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
        return Err(if msg.is_empty() {
            "agy CLI failed".into()
        } else {
            format!("agy CLI error: {msg}")
        });
    }
    let fallback = stdout.trim();
    if fallback.is_empty() {
        Err("Empty reply from agy CLI".into())
    } else {
        Ok(CliReply {
            text: fallback.to_string(),
            input_tokens: 0,
            output_tokens: 0,
        })
    }
}

/// Exact non-interactive arguments for `claude` CLI (prompt is supplied on stdin).
/// Uses `--setting-sources ""`, `--tools ""`, `--strict-mcp-config`, `--no-session-persistence`,
/// `--disable-slash-commands`, and `--no-chrome` for clean, tool-free text-only subscription calls.
fn claude_cli_args(model: &str, system: &str) -> Vec<String> {
    let mut args = vec![
        "-p".into(),
        "--setting-sources".into(),
        String::new(),
        "--tools".into(),
        String::new(),
        "--strict-mcp-config".into(),
        "--no-session-persistence".into(),
        "--disable-slash-commands".into(),
        "--no-chrome".into(),
        "--output-format".into(),
        "json".into(),
    ];
    let model = model.trim();
    if !model.is_empty() {
        args.push("--model".into());
        args.push(model.to_string());
    }
    let system = system.trim();
    if !system.is_empty() {
        args.push("--system-prompt".into());
        args.push(system.to_string());
    }
    args
}

/// Parse `claude -p --output-format json` stdout/stderr into reply text and token counts.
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
        return Err(if msg.is_empty() {
            "Claude CLI failed".into()
        } else {
            format!("Claude CLI error: {msg}")
        });
    }
    let fallback = stdout.trim();
    if fallback.is_empty() {
        Err("Empty reply from Claude CLI".into())
    } else {
        Ok(CliReply {
            text: fallback.to_string(),
            input_tokens: 0,
            output_tokens: 0,
        })
    }
}

/// Run a local CLI binary in `/tmp` with augmented PATH, piped I/O, and a hard timeout.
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

    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    Ok((status.success(), stdout, stderr))
}

fn post_agy(cfg: &Settings, body: &Body) -> Result<CliReply, String> {
    let Some(bin) = settings::resolve_cli_binary("agy", &cfg.agy_path) else {
        return Err(cfg.not_ready_reason("AI"));
    };
    let model = if body.model.trim().is_empty() {
        cfg.active_model()
    } else {
        body.model.trim().to_string()
    };
    let prompt = agy_prompt(body);
    let args = agy_args(&model, &prompt, CLI_TIMEOUT_SECS);
    let started = Instant::now();
    let (ok, stdout, stderr) = run_cli_process(
        &bin,
        &args,
        None,
        &[],
        Duration::from_secs(CLI_TIMEOUT_SECS + 5),
    )?;
    let ms = started.elapsed().as_millis();
    match parse_agy_output(ok, &stdout, &stderr) {
        Ok(reply) => {
            crate::log(&format!(
                "llm: agy model={model} bin={} tokens=in:{}/out:{} ok in {ms} ms",
                bin.display(),
                reply.input_tokens,
                reply.output_tokens,
            ));
            Ok(reply)
        }
        Err(e) => {
            crate::log(&format!(
                "llm: agy model={model} bin={} failed after {ms} ms: {e}",
                bin.display()
            ));
            Err(e)
        }
    }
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
    let model = if body.model.trim().is_empty() {
        cfg.active_model()
    } else {
        body.model.trim().to_string()
    };
    let args = claude_cli_args(&model, &body.system);
    let prompt = cli_user_prompt(body);
    let started = Instant::now();
    let (ok, stdout, stderr) = run_cli_process(
        &bin,
        &args,
        Some(&prompt),
        CLAUDE_ENV_STRIP,
        Duration::from_secs(CLI_TIMEOUT_SECS),
    )?;
    let ms = started.elapsed().as_millis();
    match parse_claude_cli_output(ok, &stdout, &stderr) {
        Ok(reply) => {
            crate::log(&format!(
                "llm: claude-cli model={model} bin={} tokens=in:{}/out:{} ok in {ms} ms",
                bin.display(),
                reply.input_tokens,
                reply.output_tokens,
            ));
            Ok(reply)
        }
        Err(e) => {
            crate::log(&format!(
                "llm: claude-cli model={model} bin={} failed after {ms} ms: {e}",
                bin.display()
            ));
            Err(e)
        }
    }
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
    title: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    example: String,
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

impl Outcome {
    pub fn items_display(&self) -> Vec<(String, String, String)> {
        self.items
            .iter()
            .map(|i| (i.title.clone(), i.reason.clone(), i.example.clone()))
            .collect()
    }
}

pub fn run(cfg: &Settings, action: Action, text: &str, context: &str) -> Result<Outcome, String> {
    run_with(cfg, action, text, context, "")
}

/// Normalize paragraph break delimiters for rewrite outcomes. Always preserves breaks for
/// standard rewrite actions; for `Action::Custom` ("Ask AI"), preserves breaks when paragraph
/// counts match and the user did not explicitly ask to change line/paragraph breaks.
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

/// Like `run`, with a parameter: the target language for `Translate` (empty means Spanish)
/// or the user's own instruction for `Custom`. Other actions ignore `extra`.
pub fn run_with(
    cfg: &Settings,
    action: Action,
    text: &str,
    context: &str,
    extra: &str,
) -> Result<Outcome, String> {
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
            fixes: reply
                .fixes
                .into_iter()
                .filter(|f| !f.original.trim().is_empty())
                .collect(),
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

/// Grammarly's Humanizer voices, as its panel lists them (name, line under it), with how each
/// one rewrites.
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

/// One paragraph a voice changed: what changed, in a few words, and the new paragraph.
#[derive(Clone, Debug, Deserialize)]
pub struct VoiceEdit {
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub rewrite: String,
    /// What only the author can settle (who "He" is), or empty.
    #[serde(default)]
    pub note: String,
}

#[derive(Deserialize)]
struct VoiceReply {
    #[serde(default)]
    items: Vec<VoiceEdit>,
}

/// Rewrite each paragraph in a voice, as Grammarly's Humanizer does: one suggestion per
/// paragraph that changes, with a short label of what changed. `style` is a voice's
/// instruction from `VOICES`, or a voice the writer described.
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
             - Point-of-view consistency: keep one consistent grammatical point of view and voice within each paragraph (for example, do not abruptly shift from third-person descriptive prose like \"Drivers must change...\" into a second-person imperative command like \"Replace...\" unless the original text itself is written as instructions).\n\
             - Factual modality: preserve epistemic and conditional modal verbs (can, may, might, could, should) whenever they qualify likelihood, possibility, or conditions — never drop them to tighten prose and turn a conditional statement into an absolute claim (for example, keep \"can temporarily reduce\" rather than \"temporarily reduce\") unless genuinely redundant (such as \"can possibly\").\n\
             Read ALL paragraphs together as a whole. Every paragraph you return must have unity around its topic and be coherent: its sentences logical, not contradicting themselves or each other, following a clear logical/chronological order, and every pronoun pointing to someone or something named earlier.\n\
             Before you rewrite, fill \"checks\": for each paragraph, one short line per sentence answering four questions: (1) is it correct, natural and logical on its own (not impossible, not contradicting itself)? (2) does it contradict an earlier sentence? (3) does it belong to this paragraph's topic and follow logically from the sentence before it, or does it clearly belong in another paragraph [index] or another position in this text, or start a new topic the author marks as new (also, by the way, a new line)? (4) does every he, she, they, it, this or these in it point to someone or something named earlier? Every problem those answers find must be dealt with, in the rewrite or in the note:\n\
             - Paragraph unity and logical sequence: when sentences sit in the wrong paragraph because they clearly belong to another paragraph's topic (for example, interleaved or scrambled subjects across paragraphs, or a stray sentence separated from its topic's paragraph) or when sentences are clearly out of chronological or logical sequence (for example, a step marked \"Finally,\" followed by a later step), move each misplaced sentence into its matching paragraph [index] in logical/chronological order and adjust any broken sequence transition (such as moving or removing a premature \"Finally,\"). Return an item for EVERY affected paragraph [index] with that paragraph's complete rewritten text (each [index] stays one single paragraph with no internal line breaks), keeping every fact and sentence; do not drop or invent facts. Only move or reorder sentences when they are genuinely misplaced or out of sequence: never merge or reorder separate paragraphs that are each coherent on their own.\n\
             - Where the words show what the author most likely meant (a misplaced word such as almost, only, just or even; a qualifier that contradicts the claim it qualifies), the rewrite says that plainly and naturally: move the misplaced word rather than swap in another one, and state the qualified claim the author meant, dropping the words that contradicted it.\n\
             - Never invent a fact. What only the author can supply (who a pronoun refers to when no one was named, why one thing caused another when nothing links them, how a sentence connects when it follows from nothing before it and does not belong to another paragraph in the text) is not made up: keep the author's words for it, add no name, cause or link, and \"note\" says in one short sentence everything the author must add or decide. Otherwise \"note\" is empty.\n\
             A paragraph with any such problem always gets an item, even if it already fits the voice.\n\
             Reply with JSON only, no prose and no code fence:\n\
             {\"checks\": [{\"index\": 0, \"lines\": [\"1: ...\", \"2: ...\"]}], \"items\": [{\"index\": 0, \"label\": \"what changed, at most 8 words, e.g. Reorganize topic sentences and fix grammar\", \"rewrite\": \"the whole paragraph rewritten as a single paragraph\", \"note\": \"\"}]}\n\
             One item per paragraph you change, by its [index]. Leave out paragraphs that already fit the voice and have no problem, and greetings, sign-offs, names and contact details.",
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
            // Each voice item targets a single paragraph span; collapse any accidental internal
            // line breaks if the original paragraph had none so paragraph delimiters stay intact.
            e.rewrite = if !orig.contains('\n') && raw.contains('\n') {
                raw.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                raw.to_string()
            };
            e.note = e.note.trim().to_string();
            if e.rewrite.is_empty() {
                e.rewrite = orig.to_string();
            }
            e
        })
        // A paragraph kept in the author's words with only a note (who "She" is, why rain made
        // the database faster) still comes back: dropping it as "unchanged" lost the note 21 of
        // 50 times with The Humanizer and The Everyday Voice (router task 431).
        .filter(|e| e.rewrite != paragraphs[e.index].trim() || !e.note.is_empty())
        .collect())
}

/// What the proofreader must do. Until 30 November it fixed only word-level errors and was told
/// not to report "style", so a sentence with every word spelled right but no sense to it
/// ("So you shall work on correcting now.") came back as clean (router task 428). It then judged
/// each sentence on its own, so a paragraph of grammatical sentences that do not make sense
/// together came back as clean (router task 429). Asked only to "check the sentences against each
/// other", the model did so unevenly: across runs it caught a sentence that does not connect 3 of 5
/// times and settled a contradiction with a minimal swap that still read oddly. It now writes a
/// "check" line per sentence (four fixed questions) before its fixes, so every sentence is
/// judged against the others on every run (router task 431).
const REVIEW_RULES: &str = "You are a careful human editor. A person wrote this text quickly, often by dictation. Return what must change so that every sentence is correct and natural, each paragraph has unity around its topic, and sentences follow a clear, logical order: not contradicting themselves or each other, each following from the one before, and every pronoun pointing to someone or something named earlier. Change nothing else.\n\
\n\
First fill \"check\": one short line per sentence, in order, answering four questions about that sentence: (1) is it correct, natural and logical on its own (not impossible, not contradicting itself)? (2) does it contradict an earlier sentence? (3) does it belong to the current paragraph's topic and follow logically from the sentence before it, or does it belong in a different paragraph or position in this text, or start a new topic the author marks as new (also, by the way, a new line)? (4) does every he, she, they, it, this or these in it point to someone or something named earlier? Then write \"fixes\" and \"unclear\" from those answers: every problem they find becomes a fix or an unclear item.\n\
\n\
Fixes:\n\
- Correct every error: spelling, grammar, punctuation, capitalisation, agreement, tense, articles, wrong, missing or doubled words. Normalize established technical, industry, and compliance tier or standard designations to their standard capitalized/numeral form when clearly used in that domain context (such as EV charging Level 1/Level 2/Level 3, CMMC Level 2, Tier 1, NIST SP 800-171) without over-normalizing casual prose. The text is often dictated: a word that makes no sense may be a similar-sounding word heard wrong; use the word that clearly fits. Keep such a fix small: the wrong words and only enough around them to be unique.\n\
- A sentence that is garbled, awkward, illogical, impossible or self-contradictory, or that contradicts another sentence, is rewritten as one fix whose \"original\" is the whole sentence, saying plainly what the author most likely meant (\"type\": \"sense\", and a reason naming the problem and the reading you chose). The rewritten sentence must read naturally to a careful reader, not merely be possible: move a misplaced word (almost, only, just, even, not) to where it belongs rather than swapping in another word, and when a qualifier contradicts its claim, state the claim in the qualified form the author meant and drop the words that contradicted it, so nothing is repeated or left hanging. Keep the author's facts, consistent point of view, factual modal verbs (can, may, might, could, should), tone and as many of their words as still read well; add no new ideas.\n\
- Structural coherence (paragraph unity and logical sequence): when sentences sit in the wrong paragraph because they clearly belong to the topic of another paragraph in the text (for example, interleaved or scrambled subjects across paragraphs, or a stray sentence separated from its topic's paragraph) or when sentences are clearly out of chronological or logical sequence (for example, a step marked \"Finally,\" followed by a later step), reorganize the affected span as ONE fix (\"type\": \"sense\") whose \"original\" is the exact full substring from the start of the first affected paragraph or sentence to the end of the last affected paragraph or sentence, and whose \"replacement\" groups every sentence into its matching paragraph in logical/chronological order, adjusts any broken sequence transition (such as moving or removing a premature \"Finally,\"), and applies every spelling, grammar, punctuation, nomenclature, and clarity correction inside that span. Keep the exact same paragraph break style (single newline or blank line), consistent point of view, factual modal verbs (can, may, might, could, should), and every fact and sentence; do not drop or invent facts, and do not emit overlapping smaller fixes or \"unclear\" items for sentences you moved into place. Only reorganize when sentences are genuinely misplaced or out of sequence: never merge or reorder separate paragraphs that are each coherent on their own, and never alter lists, headings, greetings, or sign-offs.\n\
- Never invent a fact. What only the author can supply goes in \"unclear\", with no fix: who a pronoun refers to when no one was named; why one thing caused another when nothing links them; which of two claims is true when nothing points either way; how a sentence connects when it follows from nothing before it, does not belong to another paragraph in the text, and the author did not mark a new topic. Name those exact words (for a sentence that does not connect, its first few words) and say in one sentence what the author must add or decide. A sentence can have a fix for its other problems and an unclear item.\n\
- A sentence or paragraph that is already correct, natural, and coherent stays exactly as it is. A text that already fits together gets no fixes and nothing in \"unclear\". Do not polish, restyle, or needlessly reorder what already works.\n\
- Never alter factual numeric values, names, dates, links, email addresses or code (only normalize established technical/industry designations like \"level two home charger\" -> \"Level 2 home charger\" when clearly used in that domain context).\n\
\"original\" must be an exact substring of the text, long enough to be unique. \"replacement\" is the corrected substring, empty to delete. Fixes must not overlap: when you rewrite a sentence or reorganize paragraphs, that one fix carries all of its corrections. Return at most 40 fixes.";

/// Deep review of a whole field: returns alerts with replacement text.
pub fn review(cfg: &Settings, text: &str) -> Result<Vec<Fix>, String> {
    let body = Body {
        model: cfg.model.clone(),
        max_tokens: 4096,
        system: format!(
            "{REVIEW_RULES}\n{}\nReply with JSON only:\n{{\"check\": [\"1: ...\", \"2: ...\"], \"fixes\": [{{\"original\": \"exact substring\", \"replacement\": \"corrected substring\", \"reason\": \"one sentence\", \"type\": \"error or sense\"}}], \"unclear\": [{{\"original\": \"exact substring\", \"reason\": \"what the author must add or decide\"}}]}}",
            crate::ruleset::model_instructions()
        ),
        messages: vec![Message {
            role: "user",
            content: format!("Text:\n<<<\n{text}\n>>>"),
        }],
    };
    crate::log(&format!("review sent: {} bytes", text.len()));
    let joined = post(cfg, &body)?;
    crate::log(&format!("review returned: {} bytes", joined.len()));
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

/// One detected tone, Grammarly style: a label from its tone set, an emoji and a 0..1 score.
#[derive(Clone, Debug, PartialEq)]
pub struct Tone {
    pub label: String,
    pub emoji: String,
    pub score: f32,
}

/// Grammarly's tone labels, each with the emoji shown beside it.
const TONES: &[(&str, &str)] = &[
    ("Confident", "🤝"),
    ("Friendly", "😀"),
    ("Formal", "🎩"),
    ("Informal", "😎"),
    ("Optimistic", "🌈"),
    ("Worried", "😟"),
    ("Joyful", "😄"),
    ("Curious", "🤔"),
    ("Assertive", "✊"),
    ("Appreciative", "🙏"),
    ("Neutral", "😐"),
    ("Direct", "🎯"),
    ("Excited", "🤩"),
    ("Respectful", "🙌"),
    ("Sad", "😢"),
    ("Encouraging", "💪"),
    ("Concerned", "😧"),
    ("Forceful", "💥"),
    ("Disapproving", "😒"),
    ("Accusatory", "👉"),
    ("Egocentric", "🤳"),
    ("Unassuming", "🙂"),
    ("Cautionary", "⚠️"),
    ("Admiring", "😍"),
    ("Thoughtful", "💭"),
    ("Serious", "🧐"),
    ("Surprised", "😮"),
    ("Defensive", "🛡️"),
    ("Regretful", "😔"),
    ("Loving", "❤️"),
    ("Confused", "😕"),
    ("Apologetic", "🙇"),
    ("Dissatisfied", "😤"),
    ("Angry", "😠"),
    ("Sincere", "🤗"),
    ("Informative", "📘"),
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

/// Parse a tone reply: keep known labels only (case-insensitive), clamp scores to 0..1,
/// drop duplicates, sort by score and keep the top 3.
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
    let reply: Reply = serde_json::from_str(&extract_json(raw))
        .map_err(|_| "Could not read the tone".to_string())?;
    let mut out: Vec<Tone> = Vec::new();
    for item in reply.tones {
        let Some((label, emoji)) = TONES
            .iter()
            .find(|(l, _)| l.eq_ignore_ascii_case(item.label.trim()))
        else {
            continue;
        };
        if out.iter().any(|t| t.label == *label) {
            continue;
        }
        let score = if item.score.is_finite() {
            item.score.clamp(0.0, 1.0)
        } else {
            0.0
        };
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

/// Detect the top 1-3 tones of `text`, strongest first. Under 3 words returns an empty list
/// without a request (Grammarly: "To give you suggestions, we need 3 words or more").
// Public API for the card's tone detector; allowed until the UI calls it.
#[allow(dead_code)]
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

/// Correct a whole field, in multi-paragraph chunks, so long documents are covered completely.
pub fn correct_all(cfg: &Settings, text: &str) -> Result<String, String> {
    let chunks = paragraphs(text, 3600);
    let mut out = String::new();
    for chunk in chunks {
        let trimmed = chunk.trim();
        if trimmed.is_empty() {
            out.push_str(&chunk);
            continue;
        }
        let reply: RewriteReply = match call(cfg, Action::Correct, trimmed, "", "") {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or(RewriteReply {
                replacement: String::new(),
                fixes: vec![],
            }),
            Err(e) => return Err(e),
        };
        let fixed = reply.replacement.trim();
        let keep = if fixed.is_empty() {
            trimmed.to_string()
        } else {
            crate::fixall::match_paragraph_breaks(trimmed, fixed)
        };
        out.push_str(&preserve_whitespace(&chunk, &keep));
    }
    Ok(out)
}

/// Keep the chunk's leading and trailing whitespace so paragraphs and spacing still line up.
fn preserve_whitespace(chunk: &str, fixed: &str) -> String {
    let lead_len = chunk.len() - chunk.trim_start().len();
    let trail_len = chunk.len() - chunk.trim_end().len();
    let lead = &chunk[..lead_len];
    let trail = if trail_len > 0 && lead_len + trail_len <= chunk.len() {
        &chunk[chunk.len() - trail_len..]
    } else {
        ""
    };
    format!("{lead}{fixed}{trail}")
}

/// Split on blank lines, then on sentence bounds, to keep every request under `limit` bytes.
fn paragraphs(text: &str, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for block in text.split_inclusive("\n\n") {
        if current.len() + block.len() <= limit {
            current.push_str(block);
            continue;
        }
        if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if block.len() <= limit {
            current.push_str(block);
            continue;
        }
        for piece in block.split_inclusive(['.', '!', '?', '\n']) {
            if current.len() + piece.len() > limit && !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.push_str(piece);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_handles_fences_and_preamble() {
        assert_eq!(extract_json("```json\n{\"a\": 1}\n```"), "{\"a\": 1}");
        assert_eq!(
            extract_json("Here is the JSON:\n{\"replacement\": \"ok\"}\nThanks!"),
            "{\"replacement\": \"ok\"}"
        );
    }

    #[test]
    fn preserve_whitespace_keeps_newlines_and_spaces() {
        assert_eq!(preserve_whitespace("\n  hello world.\n\n", "Hello world."), "\n  Hello world.\n\n");
        assert_eq!(preserve_whitespace("hello ", "Hello"), "Hello ");
    }

    const NEW: [Action; 7] = [
        Action::Paraphrase,
        Action::Humanize,
        Action::Expand,
        Action::Summarize,
        Action::Translate,
        Action::Explain,
        Action::Custom,
    ];

    #[test]
    fn new_actions_have_captions_and_instructions() {
        for a in NEW {
            assert!(!a.label().is_empty(), "{a:?} label");
            assert!(!a.short().is_empty(), "{a:?} short");
            assert!(!a.instruction().is_empty(), "{a:?} instruction");
            assert!(!system(a).is_empty(), "{a:?} system");
        }
        assert_eq!(Action::Custom.short(), "Ask AI");
    }

    #[test]
    fn explain_is_not_a_rewrite() {
        assert!(!Action::Explain.is_rewrite());
        assert!(system(Action::Explain).contains("\"items\""));
        for a in NEW.into_iter().filter(|a| *a != Action::Explain) {
            assert!(a.is_rewrite(), "{a:?}");
        }
    }

    #[test]
    fn translate_defaults_to_spanish() {
        let p = build_prompt(Action::Translate, "Hello", "", "");
        assert!(p.contains("into Spanish."), "{p}");
        let p = build_prompt(Action::Translate, "Hello", "", "  French ");
        assert!(p.contains("into French."), "{p}");
        assert!(!p.contains("Spanish"));
    }

    #[test]
    fn custom_includes_instruction_verbatim() {
        let instruction = "make it sound like a pirate, with \"arr\" & all";
        let p = build_prompt(Action::Custom, "Their is a eror.", "ctx", instruction);
        assert!(p.contains(instruction), "{p}");
        assert!(p.contains("Their is a eror."));
        assert!(p.contains("ctx"));
    }

    #[test]
    fn existing_prompts_unchanged() {
        assert_eq!(
            build_prompt(Action::Concise, "abc", "", "ignored"),
            format!("{}\n\nPassage:\n<<<\nabc\n>>>\n", Action::Concise.instruction())
        );
    }

    #[test]
    fn parse_tones_handles_fences_preamble_and_filtering() {
        let raw = "Here you go:\n```json\n{\"tones\": [{\"label\": \"friendly\", \"score\": 0.4}, {\"label\": \"Joyful\", \"score\": 0.93}, {\"label\": \"Bogus\", \"score\": 0.99}, {\"label\": \"Appreciative\", \"score\": 1.7}, {\"label\": \"Neutral\", \"score\": 0.1}]}\n```";
        let tones = parse_tones(raw).unwrap();
        let labels: Vec<&str> = tones.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Appreciative", "Joyful", "Friendly"]);
        assert_eq!(tones[0].score, 1.0);
        assert!(tones.iter().all(|t| !t.emoji.is_empty()));
        assert!(parse_tones("no json here").is_err());
        assert_eq!(parse_tones("{\"tones\": []}").unwrap(), vec![]);
    }

    #[test]
    fn detect_tone_skips_short_text_without_a_request() {
        let cfg = Settings {
            api_key: String::new(),
            ..Settings::default()
        };
        assert_eq!(detect_tone(&cfg, "Thanks so").unwrap(), vec![]);
        // Three words do try a request, which fails here because there is no key.
        assert!(detect_tone(&cfg, "Thanks so much").is_err());
    }

    /// Real API check. Run: cargo test --release live_smoke -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_smoke() {
        let cfg = crate::settings::load();
        if cfg.api_key.is_empty() {
            println!("live_smoke: no API key configured, skipped");
            return;
        }
        println!("model: {}", cfg.model);
        let tones = detect_tone(&cfg, "I am so happy with how this turned out, thank you all!")
            .expect("detect_tone");
        for t in &tones {
            println!("tone: {} {} {:.2}", t.emoji, t.label, t.score);
        }
        assert!(!tones.is_empty());
        let out = run_with(&cfg, Action::Translate, "Hello, how are you?", "", "French")
            .expect("translate");
        println!("translate (French): {:?}", out.replacement);
        let out = run_with(&cfg, Action::Custom, "Their is a eror.", "", "fix it and make it shouty")
            .expect("custom");
        println!("custom: {:?}", out.replacement);
        for f in &out.fixes {
            println!("  fix: {:?} -> {:?} ({})", f.original, f.replacement, f.reason);
        }
    }

    #[test]
    fn experiential_request_and_reply_shapes() {
        let body = Body {
            model: "gemini-4-neon".into(),
            max_tokens: 900,
            system: "sys".into(),
            messages: vec![Message { role: "user", content: "hello".into() }],
        };
        let v = openai_body(&body, "low");
        assert_eq!(v["model"], "gemini-4-neon");
        assert_eq!(v["messages"][0]["role"], "system");
        assert_eq!(v["messages"][0]["content"], "sys");
        assert_eq!(v["messages"][1]["role"], "user");
        assert_eq!(v["messages"][1]["content"], "hello");
        assert_eq!(v["reasoning_effort"], "low");
        assert_eq!(v["response_format"]["type"], "json_object");
        assert_eq!(v["max_tokens"], 900 + 8192);
        assert_eq!(openai_body(&body, "bogus")["reasoning_effort"], "low");
        assert_eq!(
            chat_completions_endpoint("https://api.experientiallabs.ai/v1/"),
            "https://api.experientiallabs.ai/v1/chat/completions"
        );
        let reply = r#"{"model":"gemini-4-neon","choices":[{"message":{"role":"assistant","content":"{\"a\":1}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":120,"completion_tokens":45,"total_tokens":165,"completion_tokens_details":{"reasoning_tokens":30},"cost":0.0012,"is_byok":false}}"#;
        let parsed = openai_reply(reply).unwrap();
        assert_eq!(parsed.text, "{\"a\":1}");
        assert_eq!(parsed.model, "gemini-4-neon");
        assert_eq!(parsed.usage.prompt_tokens, 120);
        assert_eq!(parsed.usage.completion_tokens, 45);
        assert_eq!(parsed.usage.reasoning_tokens, 30);
        assert_eq!(parsed.usage.total_tokens, 165);
        assert_eq!(parsed.usage.cost, Some(0.0012));
        assert_eq!(parsed.usage.is_byok, Some(false));
        let empty = r#"{"choices":[{"message":{"role":"assistant","content":""},"finish_reason":"length"}]}"#;
        assert!(openai_reply(empty).unwrap_err().contains("length"));
        let quota = r#"{"error":{"message":"Insufficient credits.\nmore detail"}}"#;
        assert_eq!(openai_error(402, quota), "API error 402: Insufficient credits.");
        assert_eq!(openai_error(500, "oops"), "API error 500");
    }

    /// Real Experiential gateway check. Run: WRIT_LOG=1 cargo test --release live_experiential -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_experiential() {
        let raw = crate::settings::load_raw();
        let (key, source) = crate::settings::resolve_experiential_key(&raw);
        let mut cfg = crate::settings::Settings::default();
        cfg.provider = "experiential".into();
        cfg.api_key = key;
        cfg.base_url = crate::settings::EXPERIENTIAL_BASE.into();
        cfg.model = crate::settings::GEMINI_MODEL.into();
        cfg.gemini_thinking = "low".into();
        if cfg.api_key.is_empty() {
            println!("live_experiential: no Experiential key in env, Keychain, or settings, skipped");
            return;
        }
        println!("key_source: {source}");
        let before = "Their is a eror in this sentense. We was late becuase of the meeting.";
        let body = Body {
            model: cfg.model.clone(),
            max_tokens: max_tokens(Action::Correct),
            system: system(Action::Correct),
            messages: vec![Message {
                role: "user",
                content: build_prompt(Action::Correct, before, "", ""),
            }],
        };
        let reply = post_experiential(&cfg, &body).expect("post_experiential");
        println!("endpoint: {}", chat_completions_endpoint(&cfg.base_url));
        println!("model: {} (served: {})", cfg.model, reply.model);
        println!("reasoning_effort: {}", cfg.reasoning_effort());
        println!(
            "usage: prompt_tokens={} completion_tokens={} reasoning_tokens={} total_tokens={} cost={:?} is_byok={:?}",
            reply.usage.prompt_tokens,
            reply.usage.completion_tokens,
            reply.usage.reasoning_tokens,
            reply.usage.total_tokens,
            reply.usage.cost,
            reply.usage.is_byok,
        );
        println!("reply: {}", reply.text);
        let parsed: RewriteReply =
            serde_json::from_str(&extract_json(&reply.text)).expect("parse RewriteReply");
        assert!(!parsed.replacement.is_empty());
        assert!(!parsed.fixes.is_empty());
        assert_eq!(reply.usage.is_byok, Some(false));
    }

    #[test]
    fn paragraphs_splits_long_single_block() {
        let long = "Sentence one here. ".repeat(120);
        let parts = paragraphs(&long, 400);
        assert!(parts.len() > 2);
        assert_eq!(parts.concat(), long);
    }

    #[test]
    fn rewrite_and_review_prompts_enforce_paragraph_unity_and_delimiters() {
        assert!(REVIEW_RULES.contains("Structural coherence"));
        assert!(REVIEW_RULES.contains("paragraph break style"));
        assert!(REVIEW_RULES.contains("Level 2"));
        assert!(REVIEW_RULES.contains("consistent point of view"));
        assert!(REVIEW_RULES.contains("factual modal verbs"));
        assert!(EDITOR_PROMPT.contains("Level 2"));
        assert!(EDITOR_PROMPT.contains("consistent point of view"));
        assert!(EDITOR_PROMPT.contains("conditional modal verbs"));
        for a in [Action::Rewrite, Action::Professional, Action::Confident, Action::Friendly, Action::Concise, Action::Paraphrase, Action::Humanize] {
            let sys = system(a);
            assert!(sys.contains("wrong paragraph"), "{a:?} system prompt missing cross-paragraph rule");
            assert!(sys.contains("paragraph break style"), "{a:?} system prompt missing delimiter rule");
            assert!(sys.contains("Level 2"), "{a:?} system prompt missing technical nomenclature rule");
            assert!(sys.contains("consistent grammatical point of view"), "{a:?} system prompt missing POV rule");
            assert!(sys.contains("modal verbs"), "{a:?} system prompt missing modality guardrail");
        }
        // The Precisionist must explicitly guard POV and factual modality.
        let (_, _, prec) = VOICES[1];
        assert!(prec.contains("consistent point of view"));
        assert!(prec.contains("factual modal verbs"));
    }

    #[test]
    fn normalize_rewrite_breaks_preserves_custom_paragraphs_unless_restructuring_requested() {
        let orig = "Para one.\n\nPara two.";
        let repl = "Para one tightened.\nPara two tightened.";
        assert_eq!(
            normalize_rewrite_breaks(Action::Rewrite, orig, repl, ""),
            "Para one tightened.\n\nPara two tightened."
        );
        assert_eq!(
            normalize_rewrite_breaks(Action::Custom, orig, repl, "make it clearer"),
            "Para one tightened.\n\nPara two tightened."
        );
        assert_eq!(
            normalize_rewrite_breaks(Action::Custom, orig, repl, "remove blank lines"),
            repl
        );
        assert_eq!(
            normalize_rewrite_breaks(Action::Summarize, orig, "Short summary.", ""),
            "Short summary."
        );
    }

    #[test]
    fn agy_and_claude_cli_arg_builders_and_parsers() {
        let body = Body {
            model: "gemini-4-neon-low".into(),
            max_tokens: 900,
            system: "Return JSON only.".into(),
            messages: vec![Message { role: "user", content: "-- Fix this.".into() }],
        };
        let prompt = agy_prompt(&body);
        assert!(prompt.contains("Do not call any tools"));
        assert!(prompt.contains("Return JSON only."));
        assert!(prompt.contains("-- Fix this."));

        let a_args = agy_args("gemini-4-neon-low", &prompt, 75);
        assert!(a_args.contains(&"--disable-slash-commands".to_string()));
        assert!(a_args.contains(&"--sandbox".to_string()));
        assert!(a_args.windows(2).any(|w| w == ["--output-format", "json"]));
        assert!(a_args.windows(2).any(|w| w == ["--print-timeout", "75s"]));
        assert!(a_args.windows(2).any(|w| w == ["--model", "gemini-4-neon-low"]));
        assert!(a_args.last().unwrap().starts_with("--print="));

        let c_args = claude_cli_args("sonnet", "Return JSON only.");
        assert_eq!(c_args[0], "-p");
        assert!(c_args.windows(2).any(|w| w == ["--setting-sources", ""]));
        assert!(c_args.windows(2).any(|w| w == ["--tools", ""]));
        assert!(c_args.contains(&"--strict-mcp-config".to_string()));
        assert!(c_args.contains(&"--no-session-persistence".to_string()));
        assert!(c_args.contains(&"--disable-slash-commands".to_string()));
        assert!(c_args.contains(&"--no-chrome".to_string()));
        assert!(c_args.windows(2).any(|w| w == ["--output-format", "json"]));
        assert!(c_args.windows(2).any(|w| w == ["--model", "sonnet"]));
        assert!(c_args.windows(2).any(|w| w == ["--system-prompt", "Return JSON only."]));

        // agy output parsing
        let agy_ok = r#"{"status":"SUCCESS","response":"```json\n{\"replacement\":\"Fixed.\"}\n```","usage":{"input_tokens":500,"output_tokens":20}}"#;
        let parsed = parse_agy_output(true, agy_ok, "").unwrap();
        assert_eq!(extract_json(&parsed.text), "{\"replacement\":\"Fixed.\"}");
        assert_eq!(parsed.input_tokens, 500);
        assert_eq!(parsed.output_tokens, 20);
        let agy_err = r#"{"status":"ERROR","error":"quota exceeded"}"#;
        assert!(parse_agy_output(false, agy_err, "").unwrap_err().contains("quota exceeded"));
        assert!(parse_agy_output(false, "", "not logged in\nmore").unwrap_err().contains("not logged in"));

        // claude output parsing (including is_error: true with exit status 0)
        let claude_ok = r#"{"type":"result","is_error":false,"result":"{\"replacement\":\"Fixed.\"}","usage":{"input_tokens":120,"output_tokens":15}}"#;
        let parsed = parse_claude_cli_output(true, claude_ok, "").unwrap();
        assert_eq!(parsed.text, "{\"replacement\":\"Fixed.\"}");
        assert_eq!(parsed.input_tokens, 120);
        assert_eq!(parsed.output_tokens, 15);
        let claude_err = r#"{"type":"result","is_error":true,"result":"Credit balance is too low"}"#;
        assert!(parse_claude_cli_output(true, claude_err, "").unwrap_err().contains("Credit balance is too low"));
        assert!(parse_claude_cli_output(false, "", "auth required").unwrap_err().contains("auth required"));

        // Provider routing: CLI providers do not fail with "No API key" even when api_key is empty.
        let mut agy_missing = Settings::default();
        agy_missing.provider = "agy".into();
        agy_missing.api_key.clear();
        agy_missing.agy_path = "/nonexistent/agy".into();
        let err = post(&agy_missing, &body).unwrap_err();
        assert!(err.contains("agy CLI"), "unexpected error: {err}");

        let mut claude_missing = Settings::default();
        claude_missing.provider = "claude".into();
        claude_missing.api_key.clear();
        claude_missing.claude_cli_path = "/nonexistent/claude".into();
        let err = post(&claude_missing, &body).unwrap_err();
        assert!(err.contains("Claude CLI"), "unexpected error: {err}");
    }

    #[test]
    fn cli_backends_execute_end_to_end_via_custom_binary_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("write-cli-e2e-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        // Fake `agy` binary: verifies --model and --print=..., returns valid agy JSON envelope.
        let fake_agy = dir.join("fake-agy");
        std::fs::write(
            &fake_agy,
            "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    --print=*) got_print=1 ;;\n    gemini-4-carbon-low) got_model=1 ;;\n  esac\ndone\nif [ -z \"$got_print\" ] || [ -z \"$got_model\" ]; then exit 2; fi\nprintf '%s' '{\"status\":\"SUCCESS\",\"response\":\"{\\\"replacement\\\":\\\"Fixed via agy.\\\",\\\"fixes\\\":[{\\\"original\\\":\\\"bad\\\",\\\"replacement\\\":\\\"good\\\",\\\"reason\\\":\\\"fixed\\\"}]}\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cfg_agy = Settings::default();
        cfg_agy.provider = "agy".into();
        cfg_agy.agy_model = "gemini-4-carbon-low".into();
        cfg_agy.model = cfg_agy.active_model();
        cfg_agy.agy_path = fake_agy.to_string_lossy().into_owned();
        cfg_agy.api_key.clear();
        assert!(cfg_agy.ai_ready());
        let out = run(&cfg_agy, Action::Correct, "bad text", "").expect("fake agy run");
        assert_eq!(out.replacement.as_deref(), Some("Fixed via agy."));
        assert_eq!(out.fixes.len(), 1);

        // Fake `claude` binary: verifies stdin prompt, --model opus, --tools "", and stripped ANTHROPIC_API_KEY.
        let fake_claude = dir.join("fake-claude");
        std::fs::write(
            &fake_claude,
            "#!/bin/sh\ninp=$(cat)\nif [ -n \"$ANTHROPIC_API_KEY\" ]; then echo 'key leaked' >&2; exit 3; fi\ncase \"$inp\" in\n  *\"bad text\"*) ;;\n  *) echo 'missing stdin' >&2; exit 4 ;;\nesac\nfor a in \"$@\"; do\n  if [ \"$a\" = \"opus\" ]; then got_model=1; fi\ndone\nif [ -z \"$got_model\" ]; then echo 'missing model' >&2; exit 5; fi\nprintf '%s' '{\"type\":\"result\",\"is_error\":false,\"result\":\"{\\\"replacement\\\":\\\"Fixed via claude.\\\",\\\"fixes\\\":[{\\\"original\\\":\\\"bad\\\",\\\"replacement\\\":\\\"good\\\",\\\"reason\\\":\\\"fixed\\\"}]}\",\"usage\":{\"input_tokens\":12,\"output_tokens\":6}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cfg_claude = Settings::default();
        cfg_claude.provider = "claude".into();
        cfg_claude.claude_cli_model = "opus".into();
        cfg_claude.model = cfg_claude.active_model();
        cfg_claude.claude_cli_path = fake_claude.to_string_lossy().into_owned();
        cfg_claude.api_key.clear();
        assert!(cfg_claude.ai_ready());
        let out = run(&cfg_claude, Action::Correct, "bad text", "").expect("fake claude run");
        assert_eq!(out.replacement.as_deref(), Some("Fixed via claude."));
        assert_eq!(out.fixes.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real `agy` CLI subscription check (does not modify settings.json).
    /// Run: WRIT_LOG=1 cargo test live_agy -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_agy() {
        let mut cfg = Settings::default();
        cfg.provider = "agy".into();
        cfg.agy_model = crate::settings::AGY_DEFAULT_MODEL.into();
        cfg.model = cfg.active_model();
        cfg.api_key.clear();
        assert!(cfg.ai_ready(), "agy CLI not found on this machine");
        let before = "Their is a eror in this sentense. We was late becuase of the meeting.";
        let out = run(&cfg, Action::Correct, before, "").expect("agy Action::Correct");
        println!("agy model={} replacement={:?} fixes={}", cfg.model, out.replacement, out.fixes.len());
        let rep = out.replacement.unwrap();
        assert!(rep.contains("There is an error") || rep.contains("sentence"), "unexpected: {rep:?}");
        assert!(!out.fixes.is_empty());
    }

    /// Real `claude` CLI subscription check (does not modify settings.json).
    /// Run: WRIT_LOG=1 cargo test live_claude_cli -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_claude_cli() {
        let mut cfg = Settings::default();
        cfg.provider = "claude".into();
        cfg.claude_cli_model = crate::settings::CLAUDE_CLI_DEFAULT_MODEL.into();
        cfg.model = cfg.active_model();
        cfg.api_key.clear();
        assert!(cfg.ai_ready(), "claude CLI not found on this machine");
        let before = "Their is a eror in this sentense. We was late becuase of the meeting.";
        let out = run(&cfg, Action::Correct, before, "").expect("claude Action::Correct");
        println!("claude model={} replacement={:?} fixes={}", cfg.model, out.replacement, out.fixes.len());
        let rep = out.replacement.unwrap();
        assert!(rep.contains("There is an error") || rep.contains("sentence"), "unexpected: {rep:?}");
    }
}
