//! Small JSON preferences file in Application Support.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const BUNDLE_ID: &str = "io.write.app";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Categories that produce underlines.
    #[serde(default = "default_true")]
    pub correctness: bool,
    #[serde(default = "default_true")]
    pub clarity: bool,
    #[serde(default = "default_true")]
    pub delivery: bool,
    #[serde(default = "default_true")]
    pub engagement: bool,
    /// Use the language model for tone, rewrites and ideas.
    #[serde(default = "default_true")]
    pub ai: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    /// Which model service answers: "experiential" (default; also accepts legacy "gemini"),
    /// "anthropic", "agy" (local agy CLI subscription), or "claude" (local Claude Code CLI subscription).
    #[serde(default = "default_provider")]
    pub provider: String,
    /// The model id used when `provider` is "experiential" / "gemini".
    #[serde(default = "default_gemini_model")]
    pub gemini_model: String,
    /// Reasoning effort level for Experiential / Gemini: minimal, low, medium, or high.
    #[serde(default = "default_gemini_thinking")]
    pub gemini_thinking: String,
    /// Optional Experiential API key fallback in settings.json when EXPLABS_API_KEY is not in env or Keychain.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub experiential_api_key: String,
    /// Optional Experiential gateway base URL override (defaults to `EXPERIENTIAL_BASE`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub experiential_base_url: String,
    /// The model id used when `provider` is "agy".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agy_model: String,
    /// The model id or alias used when `provider` is "claude" (e.g. "sonnet", "opus", "haiku").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub claude_cli_model: String,
    /// Optional explicit binary path override for the `agy` CLI.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agy_path: String,
    /// Optional explicit binary path override for the `claude` CLI.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub claude_cli_path: String,
    /// Set on the effective settings when `api_key` came from env/Keychain or experiential settings; never saved into `api_key`.
    #[serde(skip)]
    pub key_from_keychain: bool,
    /// Bundle identifiers where checking is turned off.
    #[serde(default)]
    pub blocked: Vec<String>,
    /// "Show while writing": the floating button next to the field.
    #[serde(default = "default_true")]
    pub show_pill: bool,
    /// Rule-set profiles that tune severities, comma-separated: formal, informal, academic,
    /// business, email, creative, technical, legal, audience_general, audience_expert.
    #[serde(default)]
    pub profile: String,
    /// Bundle identifiers temporarily paused until a Unix timestamp (seconds).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_until: BTreeMap<String, u64>,
}

fn default_true() -> bool {
    true
}

fn default_provider() -> String {
    "experiential".into()
}

pub const GEMINI_MODEL: &str = "gemini-4-neon";
pub const EXPERIENTIAL_BASE: &str = "https://api.experientiallabs.ai/v1";
pub const AGY_DEFAULT_MODEL: &str = "gemini-4-neon-low";
pub const CLAUDE_CLI_DEFAULT_MODEL: &str = "sonnet";
pub const ANTHROPIC_DEFAULT_MODEL: &str = "claude-sonnet-5-5";

/// Supported AI backends: API-key providers plus local CLI subscriptions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    Experiential,
    Anthropic,
    Agy,
    ClaudeCli,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::Experiential,
        Provider::Anthropic,
        Provider::Agy,
        Provider::ClaudeCli,
    ];

    pub fn from_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "experiential" | "gemini" => Provider::Experiential,
            "agy" | "agy-cli" | "agy_cli" => Provider::Agy,
            "claude" | "claude-cli" | "claude_cli" => Provider::ClaudeCli,
            _ => Provider::Anthropic,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Provider::Experiential => "experiential",
            Provider::Anthropic => "anthropic",
            Provider::Agy => "agy",
            Provider::ClaudeCli => "claude",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Provider::Experiential => "Experiential (API key)",
            Provider::Anthropic => "Anthropic (API key)",
            Provider::Agy => "agy CLI (subscription)",
            Provider::ClaudeCli => "Claude CLI (subscription)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Provider::Experiential => "Experiential gateway (Gemini / multi-model)",
            Provider::Anthropic => "Anthropic Messages API or local shim",
            Provider::Agy => "Local Gemini / Antigravity CLI subscription",
            Provider::ClaudeCli => "Local Claude Code CLI subscription",
        }
    }

    pub fn is_cli(self) -> bool {
        matches!(self, Provider::Agy | Provider::ClaudeCli)
    }
}

fn default_gemini_model() -> String {
    GEMINI_MODEL.into()
}

fn default_gemini_thinking() -> String {
    "low".into()
}

fn default_model() -> String {
    std::env::var("ANTHROPIC_MODEL").unwrap_or_else(|_| "claude-sonnet-5-5".into())
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            correctness: true,
            clarity: true,
            delivery: true,
            engagement: true,
            ai: true,
            api_key: String::new(),
            model: default_model(),
            base_url: std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default(),
            provider: default_provider(),
            gemini_model: default_gemini_model(),
            gemini_thinking: default_gemini_thinking(),
            experiential_api_key: String::new(),
            experiential_base_url: String::new(),
            agy_model: String::new(),
            claude_cli_model: String::new(),
            agy_path: String::new(),
            claude_cli_path: String::new(),
            key_from_keychain: false,
            blocked: Vec::new(),
            show_pill: true,
            profile: String::new(),
            paused_until: BTreeMap::new(),
        }
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Settings {
    /// Active provider parsed from `self.provider`.
    pub fn active_provider(&self) -> Provider {
        Provider::from_name(&self.provider)
    }

    /// True when the active provider routes through the Experiential gateway
    /// (both `"experiential"` and legacy `"gemini"` route through Experiential).
    pub fn is_experiential(&self) -> bool {
        self.active_provider() == Provider::Experiential
    }

    /// True when the active provider is a local CLI subscription (`agy` or `claude`).
    pub fn is_cli_provider(&self) -> bool {
        self.active_provider().is_cli()
    }

    /// Effective model id for the active provider, falling back to that provider's default.
    pub fn active_model(&self) -> String {
        match self.active_provider() {
            Provider::Experiential => {
                let m = self.gemini_model.trim();
                if m.is_empty() { GEMINI_MODEL.into() } else { m.to_string() }
            }
            Provider::Anthropic => {
                let m = self.model.trim();
                if m.is_empty() { ANTHROPIC_DEFAULT_MODEL.into() } else { m.to_string() }
            }
            Provider::Agy => {
                let m = self.agy_model.trim();
                if m.is_empty() { AGY_DEFAULT_MODEL.into() } else { m.to_string() }
            }
            Provider::ClaudeCli => {
                let m = self.claude_cli_model.trim();
                if m.is_empty() { CLAUDE_CLI_DEFAULT_MODEL.into() } else { m.to_string() }
            }
        }
    }

    /// Update the model field belonging to the active provider without touching other providers.
    pub fn set_active_model(&mut self, model: &str) {
        let model = model.trim().to_string();
        match self.active_provider() {
            Provider::Experiential => self.gemini_model = model,
            Provider::Anthropic => self.model = model,
            Provider::Agy => self.agy_model = model,
            Provider::ClaudeCli => self.claude_cli_model = model,
        }
    }

    /// True when the active provider has credentials or a resolved CLI binary available.
    pub fn llm_configured(&self) -> bool {
        match self.active_provider() {
            Provider::Experiential | Provider::Anthropic => !self.api_key.trim().is_empty(),
            Provider::Agy => resolve_cli_binary("agy", &self.agy_path).is_some(),
            Provider::ClaudeCli => resolve_cli_binary("claude", &self.claude_cli_path).is_some(),
        }
    }

    /// True when AI is enabled and the active backend is ready to serve requests.
    pub fn ai_ready(&self) -> bool {
        self.ai && self.llm_configured()
    }

    /// Human-readable message explaining why AI cannot run right now.
    pub fn not_ready_reason(&self, feature: &str) -> String {
        if !self.ai {
            return format!("Turn on the AI model in Settings to use {feature}.");
        }
        match self.active_provider() {
            Provider::Agy => {
                if self.agy_path.trim().is_empty() {
                    "agy CLI was not found. Install agy or set its path in Settings → Account.".into()
                } else {
                    format!("agy CLI was not found at {:?}. Check Settings → Account.", self.agy_path.trim())
                }
            }
            Provider::ClaudeCli => {
                if self.claude_cli_path.trim().is_empty() {
                    "Claude CLI was not found. Install Claude Code or set its path in Settings → Account.".into()
                } else {
                    format!("Claude CLI was not found at {:?}. Check Settings → Account.", self.claude_cli_path.trim())
                }
            }
            Provider::Experiential | Provider::Anthropic => {
                format!("No API key configured. Open Settings → Account to enter a key or switch to a local CLI subscription for {feature}.")
            }
        }
    }

    /// Normalized reasoning effort sent to Experiential's Chat Completions API.
    pub fn reasoning_effort(&self) -> &'static str {
        match self.gemini_thinking.trim().to_ascii_lowercase().as_str() {
            "minimal" => "minimal",
            "low" => "low",
            "medium" => "medium",
            "high" => "high",
            _ => "low",
        }
    }

    pub fn is_permanently_blocked(&self, bundle: &str) -> bool {
        self.blocked.iter().any(|b| b == bundle)
    }

    pub fn is_paused(&self, bundle: &str) -> bool {
        let now = now_secs();
        self.paused_until
            .get(bundle)
            .is_some_and(|&until| until > now)
    }

    pub fn is_blocked(&self, bundle: &str) -> bool {
        self.is_permanently_blocked(bundle) || self.is_paused(bundle)
    }

    pub fn prune_expired_pauses(&mut self) -> bool {
        let now = now_secs();
        let before = self.paused_until.len();
        self.paused_until.retain(|_, &mut until| until > now);
        self.paused_until.len() != before
    }
}

/// The local Claude Code shim in front of Bedrock authenticates with the token stored in
/// `~/.codex/.env`; the placeholder in the environment is not enough.
fn shim_token() -> Option<String> {
    let path = format!("{}/.codex/.env", std::env::var("HOME").ok()?);
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim().trim_start_matches("export ");
        if let Some(rest) = line.strip_prefix("BEDROCK_PROXY_TOKEN=") {
            let token = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    None
}

const SHIM_PORT: u16 = 4013;

/// The placeholder bearer some shim installs carry; it is not a real Anthropic key.
const SHIM_PLACEHOLDER: &str = "local-shim";

struct ShimCache {
    checked_at: Instant,
    running: bool,
    token: Option<String>,
}

static SHIM_CACHE: Mutex<Option<ShimCache>> = Mutex::new(None);

fn shim_info() -> (bool, Option<String>) {
    let mut guard = SHIM_CACHE.lock().unwrap();
    if let Some(c) = guard.as_ref() {
        if c.checked_at.elapsed() < Duration::from_secs(30) {
            return (c.running, c.token.clone());
        }
    }
    let running = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], SHIM_PORT)),
        Duration::from_millis(120),
    )
    .is_ok();
    let token = if running { shim_token() } else { None };
    *guard = Some(ShimCache {
        checked_at: Instant::now(),
        running,
        token: token.clone(),
    });
    (running, token)
}

fn dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join("Library/Application Support")
        .join(BUNDLE_ID)
}

pub fn file_path() -> PathBuf {
    dir().join("settings.json")
}

pub fn file_mtime() -> Option<SystemTime> {
    std::fs::metadata(file_path()).ok()?.modified().ok()
}

struct SettingsCache {
    mtime: Option<SystemTime>,
    loaded_at: Instant,
    settings: Settings,
}

static CACHE: Mutex<Option<SettingsCache>> = Mutex::new(None);

pub fn load_from(path: &Path) -> Settings {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
        .unwrap_or_default()
}

pub fn save_to(path: &Path, s: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A key read from the Keychain stays there: it is never written to the settings file.
    let mut s = s.clone();
    if s.key_from_keychain {
        s.api_key.clear();
        s.key_from_keychain = false;
    }
    let text = serde_json::to_string_pretty(&s)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Read the raw on-disk settings without applying runtime shim overrides.
pub fn load_raw() -> Settings {
    load_from(&file_path())
}

/// Environment variables and Keychain items that hold the Experiential API key.
/// Dedicated `write` sources take priority over shared `EXPLABS_API_KEY` so usage can be tracked per app.
pub const WRITE_EXPERIENTIAL_ENV: &str = "WRITE_EXPLABS_API_KEY";
pub const EXPERIENTIAL_ENV: &str = "EXPLABS_API_KEY";
const EXPERIENTIAL_SERVICE: &str = "io.write.app.experiential";
const EXPERIENTIAL_ACCOUNT: &str = "write";
const EXPLABS_KEYCHAIN_SERVICE: &str = "EXPLABS_API_KEY";

/// Only characters API keys use, so the key can be passed to `security` safely.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 200 && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[derive(Clone)]
struct CachedKeychainKeys {
    at: Instant,
    dedicated: String,
    shared: String,
}

static EXPERIENTIAL_KEY_CACHE: Mutex<Option<CachedKeychainKeys>> = Mutex::new(None);

fn keychain_find(args: &[&str]) -> Option<String> {
    std::process::Command::new("/usr/bin/security")
        .arg("find-generic-password")
        .args(args)
        .arg("-w")
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|k| !k.is_empty())
}

fn keychain_keys() -> (String, String) {
    if let Some(c) = EXPERIENTIAL_KEY_CACHE.lock().unwrap().as_ref() {
        if c.at.elapsed() < Duration::from_secs(300) {
            return (c.dedicated.clone(), c.shared.clone());
        }
    }
    let dedicated = keychain_find(&["-s", EXPERIENTIAL_SERVICE, "-a", EXPERIENTIAL_ACCOUNT]).unwrap_or_default();
    let shared = keychain_find(&["-s", EXPLABS_KEYCHAIN_SERVICE]).unwrap_or_default();
    *EXPERIENTIAL_KEY_CACHE.lock().unwrap() = Some(CachedKeychainKeys {
        at: Instant::now(),
        dedicated: dedicated.clone(),
        shared: shared.clone(),
    });
    (dedicated, shared)
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Resolve the Experiential API key and its human-readable source label (never reveals the key).
/// Order: `WRITE_EXPLABS_API_KEY` env -> dedicated Keychain (`io.write.app.experiential`) ->
/// `settings.experiential_api_key` -> shared `EXPLABS_API_KEY` env -> shared `EXPLABS_API_KEY` Keychain.
pub fn resolve_experiential_key(cfg: &Settings) -> (String, &'static str) {
    if let Some(k) = env_nonempty(WRITE_EXPERIENTIAL_ENV) {
        return (k, "Set (WRITE_EXPLABS_API_KEY)");
    }
    let (dedicated, shared) = keychain_keys();
    if !dedicated.is_empty() {
        return (dedicated, "Set (dedicated write Keychain key)");
    }
    let from_file = cfg.experiential_api_key.trim();
    if !from_file.is_empty() {
        return (from_file.to_string(), "Set (in settings file)");
    }
    if let Some(k) = env_nonempty(EXPERIENTIAL_ENV) {
        return (k, "Set (shared EXPLABS_API_KEY env)");
    }
    if !shared.is_empty() {
        return (shared, "Set (shared EXPLABS_API_KEY Keychain)");
    }
    (String::new(), "Not set")
}

/// The active Experiential API key from dedicated or shared env/Keychain sources, or "".
pub fn experiential_key() -> String {
    resolve_experiential_key(&Settings::default()).0
}

/// Human-readable status of where the Experiential API key is loaded from (never reveals the key).
pub fn experiential_key_source(cfg: &Settings) -> &'static str {
    resolve_experiential_key(cfg).1
}

/// Store the dedicated Experiential API key for `write` in the login Keychain
/// (`io.write.app.experiential`, leaving shared `EXPLABS_API_KEY` untouched).
/// The key goes to `security` on its standard input, never on a command line, and is never logged.
pub fn set_experiential_key(key: &str) -> Result<(), String> {
    use std::io::Write;
    let key = key.trim();
    if !valid_key(key) {
        return Err("That does not look like an API key.".into());
    }
    let mut child = std::process::Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    {
        let stdin = child.stdin.as_mut().ok_or("no stdin")?;
        writeln!(
            stdin,
            "add-generic-password -U -s {EXPERIENTIAL_SERVICE} -a {EXPERIENTIAL_ACCOUNT} -l write-experiential-api-key -w {key}"
        )
        .map_err(|e| e.to_string())?;
    }
    drop(child.stdin.take());
    let status = child.wait().map_err(|e| e.to_string())?;
    *EXPERIENTIAL_KEY_CACHE.lock().unwrap() = None;
    *CACHE.lock().unwrap() = None;
    if status.success()
        && keychain_find(&["-s", EXPERIENTIAL_SERVICE, "-a", EXPERIENTIAL_ACCOUNT]).as_deref() == Some(key)
    {
        Ok(())
    } else {
        Err("Could not save the key in the Keychain.".into())
    }
}

fn expand_tilde(path: &str, home: Option<&str>) -> PathBuf {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(h) = home {
            return PathBuf::from(h).join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Candidate locations for a local CLI binary, ordered from most likely user install paths
/// to Homebrew/system paths and finally whatever is on `PATH` (LaunchAgents run with minimal PATH).
pub fn cli_search_paths(name: &str, home: Option<&str>, path_env: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_dir = |d: PathBuf| {
        if !d.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &d) {
            dirs.push(d);
        }
    };
    if let Some(h) = home.filter(|h| !h.is_empty()) {
        let h = PathBuf::from(h);
        push_dir(h.join(".local/bin"));
        if name == "agy" {
            push_dir(h.join(".antigravity/bin"));
        }
        if name == "claude" {
            push_dir(h.join(".claude/local"));
        }
        push_dir(h.join(".cargo/bin"));
        push_dir(h.join(".npm-global/bin"));
        push_dir(h.join(".volta/bin"));
    }
    push_dir(PathBuf::from("/opt/homebrew/bin"));
    push_dir(PathBuf::from("/usr/local/bin"));
    push_dir(PathBuf::from("/usr/bin"));
    if let Some(p) = path_env {
        for dir in std::env::split_paths(p) {
            push_dir(dir);
        }
    }
    dirs.into_iter().map(|d| d.join(name)).collect()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolve an absolute path to a local CLI binary (`agy` or `claude`).
/// If `override_path` is non-empty, only that explicit path is checked (expanding `~/`).
pub fn resolve_cli_binary(name: &str, override_path: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok();
    let override_trimmed = override_path.trim();
    if !override_trimmed.is_empty() {
        let p = expand_tilde(override_trimmed, home.as_deref());
        return is_executable_file(&p).then_some(p);
    }
    let path_env = std::env::var("PATH").ok();
    cli_search_paths(name, home.as_deref(), path_env.as_deref())
        .into_iter()
        .find(|p| is_executable_file(p))
}

/// Augmented `PATH` for CLI subprocesses spawned under a minimal LaunchAgent environment.
pub fn augmented_path() -> String {
    let home = std::env::var("HOME").ok();
    let mut parts: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !parts.iter().any(|p| p == &s) {
            parts.push(s);
        }
    };
    if let Some(ref h) = home {
        push(format!("{h}/.local/bin"));
        push(format!("{h}/.antigravity/bin"));
        push(format!("{h}/.cargo/bin"));
        push(format!("{h}/.npm-global/bin"));
        push(format!("{h}/.volta/bin"));
    }
    push("/opt/homebrew/bin".into());
    push("/usr/local/bin".into());
    push("/usr/bin".into());
    push("/bin".into());
    push("/usr/sbin".into());
    push("/sbin".into());
    if let Ok(existing) = std::env::var("PATH") {
        for p in existing.split(':') {
            push(p.to_string());
        }
    }
    parts.join(":")
}

/// Shorten a path under `$HOME` to `~/...` for display in Settings.
pub fn shorten_home(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            if let Some(rest) = s.strip_prefix(&home) {
                if rest.starts_with('/') {
                    return format!("~{rest}");
                }
            }
        }
    }
    s
}

/// Parse tab-separated `agy models` output (`<model-id>\t<Display Name>`).
pub fn parse_agy_models_output(output: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((id, label)) = line.split_once('\t') else {
            continue;
        };
        let id = id.trim();
        let label = label.trim();
        if id.is_empty() || id.contains(' ') {
            continue;
        }
        let display = if label.is_empty() { id.to_string() } else { label.to_string() };
        if !out.iter().any(|(existing, _)| existing == id) {
            out.push((id.to_string(), display));
        }
    }
    out
}

struct AgyModelsCache {
    fetched_at: Instant,
    bin: PathBuf,
    models: Vec<(String, String)>,
}

static AGY_MODELS_CACHE: Mutex<Option<AgyModelsCache>> = Mutex::new(None);

/// Fallback `agy` model list used when `agy models` is unavailable or times out.
pub fn default_agy_models() -> Vec<(String, String)> {
    [
        ("gemini-4-neon-low", "Gemini 4 Neon (Low)"),
        ("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
        ("gemini-4-neon-high", "Gemini 4 Neon (High)"),
        ("gemini-4-carbon-low", "Gemini 4 Carbon (Low)"),
        ("gemini-4-carbon-medium", "Gemini 4 Carbon (Medium)"),
        ("gemini-4-carbon-high", "Gemini 4 Carbon (High)"),
        ("gemini-4-hydrogen-low", "Gemini 4 Hydrogen (Low)"),
        ("gemini-4-hydrogen-medium", "Gemini 4 Hydrogen (Medium)"),
        ("gemini-4-hydrogen-high", "Gemini 4 Hydrogen (High)"),
        ("claude-sonnet-5-5-low", "Claude Sonnet 5.5 (Low)"),
        ("claude-sonnet-5-5-medium", "Claude Sonnet 5.5 (Medium)"),
        ("claude-sonnet-5-5-high", "Claude Sonnet 5.5 (High)"),
        ("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
        ("claude-opus-5-5-medium", "Claude Opus 5.5 (Medium)"),
        ("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
    ]
    .into_iter()
    .map(|(id, label)| (id.to_string(), label.to_string()))
    .collect()
}

/// Discover models from `<agy> models` (cached for 5 minutes; 5-second timeout; falls back cleanly).
pub fn discover_agy_models(override_path: &str) -> Vec<(String, String)> {
    let Some(bin) = resolve_cli_binary("agy", override_path) else {
        return default_agy_models();
    };
    {
        let guard = AGY_MODELS_CACHE.lock().unwrap();
        if let Some(c) = guard.as_ref() {
            if c.bin == bin && c.fetched_at.elapsed() < Duration::from_secs(300) && !c.models.is_empty() {
                return c.models.clone();
            }
        }
    }
    let fetched = run_agy_models_cmd(&bin);
    if !fetched.is_empty() {
        *AGY_MODELS_CACHE.lock().unwrap() = Some(AgyModelsCache {
            fetched_at: Instant::now(),
            bin,
            models: fetched.clone(),
        });
        fetched
    } else {
        default_agy_models()
    }
}

fn run_agy_models_cmd(bin: &Path) -> Vec<(String, String)> {
    let Ok(mut child) = std::process::Command::new(bin)
        .arg("models")
        .current_dir(std::env::temp_dir())
        .env("PATH", augmented_path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = String::new();
        if let Some(mut s) = stdout {
            let _ = s.read_to_string(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ok = false;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ok = status.success();
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break,
        }
    }
    let text = reader.join().unwrap_or_default();
    if ok {
        parse_agy_models_output(&text)
    } else {
        Vec::new()
    }
}

/// Curated model list for each provider, always including the currently configured model.
pub fn models_for_provider(provider: Provider, cfg: &Settings) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = match provider {
        Provider::Experiential => [
            ("gemini-4-neon", "Gemini 4 Neon"),
            ("gemini-4-carbon", "Gemini 4 Carbon"),
            ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
            ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("deepseek-v4.1-flash-uncensored", "DeepSeek V4.1 Flash"),
        ]
        .into_iter()
        .map(|(id, label)| (id.to_string(), label.to_string()))
        .collect(),
        Provider::Anthropic => [
            ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-haiku-5-5", "Claude Haiku 5.5"),
            ("claude-sonnet-4-5", "Claude Sonnet 4.5"),
            ("claude-haiku-4-5", "Claude Haiku 4.5"),
        ]
        .into_iter()
        .map(|(id, label)| (id.to_string(), label.to_string()))
        .collect(),
        Provider::Agy => discover_agy_models(&cfg.agy_path),
        Provider::ClaudeCli => [
            ("sonnet", "Sonnet (alias)"),
            ("opus", "Opus (alias)"),
            ("haiku", "Haiku (alias)"),
            ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-haiku-5-5", "Claude Haiku 5.5"),
        ]
        .into_iter()
        .map(|(id, label)| (id.to_string(), label.to_string()))
        .collect(),
    };
    let current = match provider {
        Provider::Experiential => {
            let m = cfg.gemini_model.trim();
            if m.is_empty() { GEMINI_MODEL } else { m }
        }
        Provider::Anthropic => {
            let m = cfg.model.trim();
            if m.is_empty() { ANTHROPIC_DEFAULT_MODEL } else { m }
        }
        Provider::Agy => {
            let m = cfg.agy_model.trim();
            if m.is_empty() { AGY_DEFAULT_MODEL } else { m }
        }
        Provider::ClaudeCli => {
            let m = cfg.claude_cli_model.trim();
            if m.is_empty() { CLAUDE_CLI_DEFAULT_MODEL } else { m }
        }
    };
    if !current.is_empty() && !list.iter().any(|(id, _)| id == current) {
        list.insert(0, (current.to_string(), format!("{current} (custom)")));
    }
    list
}

fn apply_runtime_defaults(mut settings: Settings) -> Settings {
    match settings.active_provider() {
        Provider::Experiential => {
            // Experiential gateway: OpenAI Chat Completions API for gemini-4-neon on low effort.
            let (key, _) = resolve_experiential_key(&settings);
            settings.api_key = key;
            settings.key_from_keychain = true;
            settings.base_url = if !settings.experiential_base_url.trim().is_empty() {
                settings.experiential_base_url.trim().to_string()
            } else {
                EXPERIENTIAL_BASE.into()
            };
            settings.model = settings.active_model();
            return settings;
        }
        Provider::Agy => {
            settings.api_key.clear();
            settings.key_from_keychain = true;
            settings.base_url = "local:agy".into();
            settings.model = settings.active_model();
            return settings;
        }
        Provider::ClaudeCli => {
            settings.api_key.clear();
            settings.key_from_keychain = true;
            settings.base_url = "local:claude".into();
            settings.model = settings.active_model();
            return settings;
        }
        Provider::Anthropic => {}
    }
    // A real Anthropic key and endpoint in the settings win over the local Claude Code shim.
    let own_key = settings.api_key.trim().to_string();
    let own_endpoint = !settings.base_url.is_empty()
        && !settings.base_url.contains("127.0.0.1")
        && !settings.base_url.contains("localhost");
    if own_endpoint && !own_key.is_empty() && own_key != SHIM_PLACEHOLDER {
        if settings.model.is_empty() {
            settings.model = "claude-opus-5-5".into();
        }
        return settings;
    }
    // Otherwise use the local Bedrock shim when it answers.
    let (running, token) = shim_info();
    let shim_url = format!("http://127.0.0.1:{SHIM_PORT}");
    if running && (settings.base_url.is_empty() || settings.base_url == shim_url) {
        settings.base_url = shim_url;
        if settings.api_key.is_empty() {
            if let Some(tok) = token {
                settings.api_key = tok;
            }
        } else if let Some(tok) = token {
            // Keep shim auth working when the local shim is active.
            settings.api_key = tok;
        }
        if std::env::var("ANTHROPIC_MODEL").is_err() && settings.model.is_empty() {
            settings.model = "claude-sonnet-5-5".into();
        }
    } else if settings.base_url.is_empty() {
        settings.base_url = "https://api.anthropic.com".into();
    }
    settings
}

pub fn load() -> Settings {
    let mtime = file_mtime();
    {
        let guard = CACHE.lock().unwrap();
        if let Some(c) = guard.as_ref() {
            if c.mtime == mtime && c.loaded_at.elapsed() < Duration::from_secs(30) {
                return c.settings.clone();
            }
        }
    }
    let settings = apply_runtime_defaults(load_raw());
    *CACHE.lock().unwrap() = Some(SettingsCache {
        mtime,
        loaded_at: Instant::now(),
        settings: settings.clone(),
    });
    settings
}

pub fn save(s: &Settings) {
    let _ = save_to(&file_path(), s);
    *CACHE.lock().unwrap() = None;
}

/// Modify the raw on-disk settings, save, and return the refreshed effective settings.
/// Preserves `api_key`, `base_url`, and `model` untouched unless modified by `f`.
pub fn update(f: impl FnOnce(&mut Settings)) -> Settings {
    let mut raw = load_raw();
    f(&mut raw);
    save(&raw);
    load()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_settings_json() {
        let dir = std::env::temp_dir().join(format!("write-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings::default();
        s.enabled = false;
        s.clarity = false;
        s.api_key = "test-key-placeholder".into();
        s.base_url = "http://127.0.0.1:4013".into();
        s.model = "claude-sonnet-5-5".into();
        s.blocked.push("com.example.app".into());
        s.paused_until.insert("com.example.paused".into(), now_secs() + 3600);

        save_to(&path, &s).expect("save settings");
        let loaded = load_from(&path);
        assert_eq!(s, loaded);
        assert!(loaded.is_blocked("com.example.app"));
        assert!(loaded.is_blocked("com.example.paused"));
        assert!(!loaded.is_blocked("com.example.other"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keychain_key_is_never_saved_and_experiential_is_default() {
        let dir = std::env::temp_dir().join(format!("write-settings-kc-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings::default();
        assert!(s.is_experiential());
        assert_eq!(s.gemini_model, GEMINI_MODEL);
        assert_eq!(s.reasoning_effort(), "low");
        s.provider = "experiential".into();
        s.api_key = "from-keychain".into();
        s.key_from_keychain = true;
        save_to(&path, &s).expect("save settings");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("from-keychain"));
        assert!(load_from(&path).is_experiential());
        // Legacy "gemini" provider also routes through Experiential.
        let legacy: Settings = serde_json::from_str(r#"{"provider":"gemini"}"#).unwrap();
        assert!(legacy.is_experiential());
        assert_eq!(legacy.gemini_model, GEMINI_MODEL);
        assert_eq!(legacy.reasoning_effort(), "low");
        // Explicit "anthropic" stays on Anthropic.
        let anthropic: Settings = serde_json::from_str(r#"{"provider":"anthropic","api_key":"k","model":"claude-opus-5-5"}"#).unwrap();
        assert!(!anthropic.is_experiential());
        assert!(valid_key("xpl_abc-123_456.789"));
        assert!(!valid_key("abc def"));
        assert!(!valid_key("abc\n-w x"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expired_pause_is_pruned() {
        let mut s = Settings::default();
        s.paused_until.insert("com.example.old".into(), 100);
        s.paused_until.insert("com.example.future".into(), now_secs() + 3600);
        assert!(!s.is_blocked("com.example.old"));
        assert!(s.is_blocked("com.example.future"));
        assert!(s.prune_expired_pauses());
        assert!(!s.paused_until.contains_key("com.example.old"));
        assert!(s.paused_until.contains_key("com.example.future"));
    }

    #[test]
    fn cli_subscription_providers_and_models_round_trip() {
        let dir = std::env::temp_dir().join(format!("write-settings-cli-{}", std::process::id()));
        let path = dir.join("settings.json");

        // Legacy settings.json without new CLI fields still deserializes cleanly.
        let legacy: Settings = serde_json::from_str(
            r#"{"provider":"experiential","api_key":"anth-key","model":"claude-opus-5-5","gemini_model":"gemini-4-neon"}"#,
        )
        .unwrap();
        assert_eq!(legacy.active_provider(), Provider::Experiential);
        assert!(!legacy.is_cli_provider());
        assert_eq!(legacy.active_model(), "gemini-4-neon");
        assert_eq!(legacy.api_key, "anth-key");
        assert_eq!(legacy.model, "claude-opus-5-5");

        // Switching providers and setting models preserves each provider's own model.
        let mut s = legacy.clone();
        s.provider = "agy".into();
        assert_eq!(s.active_provider(), Provider::Agy);
        assert!(s.is_cli_provider());
        assert_eq!(s.active_model(), AGY_DEFAULT_MODEL);
        s.set_active_model("gemini-4-carbon-medium");
        assert_eq!(s.agy_model, "gemini-4-carbon-medium");
        assert_eq!(s.gemini_model, "gemini-4-neon");
        assert_eq!(s.model, "claude-opus-5-5");

        s.provider = "claude".into();
        assert_eq!(s.active_provider(), Provider::ClaudeCli);
        assert!(s.is_cli_provider());
        assert_eq!(s.active_model(), CLAUDE_CLI_DEFAULT_MODEL);
        s.set_active_model("opus");
        assert_eq!(s.claude_cli_model, "opus");
        assert_eq!(s.agy_model, "gemini-4-carbon-medium");

        s.agy_path = "/custom/bin/agy".into();
        s.claude_cli_path = "/custom/bin/claude".into();
        save_to(&path, &s).expect("save cli settings");
        let loaded = load_from(&path);
        assert_eq!(loaded, s);

        // Provider aliases parse cleanly.
        assert_eq!(Provider::from_name("gemini"), Provider::Experiential);
        assert_eq!(Provider::from_name("claude-cli"), Provider::ClaudeCli);
        assert_eq!(Provider::from_name("claude_cli"), Provider::ClaudeCli);
        assert_eq!(Provider::from_name("agy"), Provider::Agy);
        assert_eq!(Provider::from_name("anthropic"), Provider::Anthropic);

        // Runtime defaults set effective model without mutating stored provider-specific fields.
        let rt = apply_runtime_defaults(loaded.clone());
        assert_eq!(rt.model, "opus");
        assert_eq!(rt.base_url, "local:claude");
        assert!(rt.api_key.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_search_paths_and_agy_models_parser() {
        let paths = cli_search_paths("agy", Some("/Users/test"), Some("/usr/bin:/custom/bin"));
        assert_eq!(paths[0], PathBuf::from("/Users/test/.local/bin/agy"));
        assert!(paths.contains(&PathBuf::from("/Users/test/.antigravity/bin/agy")));
        assert!(paths.contains(&PathBuf::from("/opt/homebrew/bin/agy")));
        assert!(paths.contains(&PathBuf::from("/usr/local/bin/agy")));
        assert!(paths.contains(&PathBuf::from("/custom/bin/agy")));

        let claude_paths = cli_search_paths("claude", Some("/Users/test"), None);
        assert_eq!(claude_paths[0], PathBuf::from("/Users/test/.local/bin/claude"));
        assert!(claude_paths.contains(&PathBuf::from("/Users/test/.claude/local/claude")));
        assert!(claude_paths.contains(&PathBuf::from("/opt/homebrew/bin/claude")));

        // Explicit missing override returns None.
        assert!(resolve_cli_binary("agy", "/nonexistent/path/to/agy").is_none());

        let sample = "Fetching available models...\ngemini-4-neon-low\tGemini 4 Neon (Low)\nclaude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\ngemini-4-neon-low\tDuplicate\n";
        let parsed = parse_agy_models_output(sample);
        assert_eq!(
            parsed,
            vec![
                ("gemini-4-neon-low".into(), "Gemini 4 Neon (Low)".into()),
                ("claude-sonnet-5-5-medium".into(), "Claude Sonnet 5.5 (Medium)".into()),
            ]
        );

        // Custom model is always preserved in provider's model picker.
        let mut cfg = Settings::default();
        cfg.claude_cli_model = "claude-custom-test".into();
        let list = models_for_provider(Provider::ClaudeCli, &cfg);
        assert_eq!(list[0].0, "claude-custom-test");
        assert!(list.iter().any(|(id, _)| id == "sonnet"));
        assert!(list.iter().any(|(id, _)| id == "opus"));
        assert!(list.iter().any(|(id, _)| id == "haiku"));
    }
}
