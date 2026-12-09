//! Preferences file (`%APPDATA%\io.write.app\settings.json`), Windows Credential Manager
//! storage for the Experiential API key, local `agy` / `claude` CLI binary discovery, and
//! Windows login startup registry helpers.

use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Security::Credentials::{
    CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

pub const BUNDLE_ID: &str = "io.write.app";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "write";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub correctness: bool,
    #[serde(default = "default_true")]
    pub clarity: bool,
    #[serde(default = "default_true")]
    pub delivery: bool,
    #[serde(default = "default_true")]
    pub engagement: bool,
    #[serde(default = "default_true")]
    pub ai: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default = "default_gemini_model")]
    pub gemini_model: String,
    #[serde(default = "default_gemini_thinking")]
    pub gemini_thinking: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub experiential_api_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub experiential_base_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agy_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub claude_cli_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agy_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub claude_cli_path: String,
    #[serde(skip)]
    pub key_from_keychain: bool,
    /// Executable names (lowercase, e.g. "notepad.exe") or app IDs where checking is turned off.
    #[serde(default)]
    pub blocked: Vec<String>,
    #[serde(default = "default_true")]
    pub show_pill: bool,
    #[serde(default)]
    pub profile: String,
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
    pub fn active_provider(&self) -> Provider {
        Provider::from_name(&self.provider)
    }

    pub fn is_experiential(&self) -> bool {
        self.active_provider() == Provider::Experiential
    }

    pub fn is_cli_provider(&self) -> bool {
        self.active_provider().is_cli()
    }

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

    pub fn set_active_model(&mut self, model: &str) {
        let model = model.trim().to_string();
        match self.active_provider() {
            Provider::Experiential => self.gemini_model = model,
            Provider::Anthropic => self.model = model,
            Provider::Agy => self.agy_model = model,
            Provider::ClaudeCli => self.claude_cli_model = model,
        }
    }

    pub fn llm_configured(&self) -> bool {
        match self.active_provider() {
            Provider::Experiential | Provider::Anthropic => !self.api_key.trim().is_empty(),
            Provider::Agy => resolve_cli_binary("agy", &self.agy_path).is_some(),
            Provider::ClaudeCli => resolve_cli_binary("claude", &self.claude_cli_path).is_some(),
        }
    }

    pub fn ai_ready(&self) -> bool {
        self.ai && self.llm_configured()
    }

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

    pub fn reasoning_effort(&self) -> &'static str {
        match self.gemini_thinking.trim().to_ascii_lowercase().as_str() {
            "minimal" => "minimal",
            "low" => "low",
            "medium" => "medium",
            "high" => "high",
            _ => "low",
        }
    }

    pub fn is_permanently_blocked(&self, app_id: &str) -> bool {
        self.blocked.iter().any(|b| b.eq_ignore_ascii_case(app_id))
    }

    pub fn is_paused(&self, app_id: &str) -> bool {
        let now = now_secs();
        self.paused_until
            .iter()
            .any(|(k, &until)| k.eq_ignore_ascii_case(app_id) && until > now)
    }

    pub fn is_blocked(&self, app_id: &str) -> bool {
        self.is_permanently_blocked(app_id) || self.is_paused(app_id)
    }

    pub fn prune_expired_pauses(&mut self) -> bool {
        let now = now_secs();
        let before = self.paused_until.len();
        self.paused_until.retain(|_, &mut until| until > now);
        self.paused_until.len() != before
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn appdata_dir() -> PathBuf {
    std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()))
                .join("AppData")
                .join("Roaming")
        })
        .join(BUNDLE_ID)
}

pub fn local_appdata_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()))
                .join("AppData")
                .join("Local")
        })
        .join(BUNDLE_ID)
}

pub fn file_path() -> PathBuf {
    if let Ok(p) = std::env::var("WRITE_SETTINGS_PATH") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    appdata_dir().join("settings.json")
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
    let mut s = s.clone();
    if s.key_from_keychain {
        s.api_key.clear();
        s.key_from_keychain = false;
    }
    let text = serde_json::to_string_pretty(&s)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, text)
}

pub fn load_raw() -> Settings {
    load_from(&file_path())
}

pub const WRITE_EXPERIENTIAL_ENV: &str = "WRITE_EXPLABS_API_KEY";
pub const EXPERIENTIAL_ENV: &str = "EXPLABS_API_KEY";
const CRED_TARGET_DEDICATED: &str = "io.write.app.experiential";
const CRED_TARGET_SHARED: &str = "EXPLABS_API_KEY";

pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 200
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[derive(Clone)]
struct CachedCredKeys {
    at: Instant,
    dedicated: String,
    shared: String,
}

static EXPERIENTIAL_KEY_CACHE: Mutex<Option<CachedCredKeys>> = Mutex::new(None);

fn cred_read(target: &str) -> Option<String> {
    let target_w = wide(target);
    let mut pcred: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        if CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, 0, &mut pcred).is_err()
            || pcred.is_null()
        {
            return None;
        }
        let cred = &*pcred;
        let out = if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0 {
            let bytes = std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
            // Support both UTF-8 (our format) and UTF-16LE (external tools).
            if bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes[1] == 0 {
                let u16s: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s).trim_matches('\0').trim().to_string()
            } else {
                String::from_utf8_lossy(bytes).trim_matches('\0').trim().to_string()
            }
        } else {
            String::new()
        };
        CredFree(pcred as *const _);
        (!out.is_empty()).then_some(out)
    }
}

fn cred_keys() -> (String, String) {
    if let Some(c) = EXPERIENTIAL_KEY_CACHE.lock().unwrap().as_ref() {
        if c.at.elapsed() < Duration::from_secs(300) {
            return (c.dedicated.clone(), c.shared.clone());
        }
    }
    let dedicated = cred_read(CRED_TARGET_DEDICATED).unwrap_or_default();
    let shared = cred_read(CRED_TARGET_SHARED).unwrap_or_default();
    *EXPERIENTIAL_KEY_CACHE.lock().unwrap() = Some(CachedCredKeys {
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

pub fn resolve_experiential_key(cfg: &Settings) -> (String, &'static str) {
    if let Some(k) = env_nonempty(WRITE_EXPERIENTIAL_ENV) {
        return (k, "Set (WRITE_EXPLABS_API_KEY)");
    }
    let (dedicated, shared) = cred_keys();
    if !dedicated.is_empty() {
        return (dedicated, "Set (Windows Credential Manager)");
    }
    let from_file = cfg.experiential_api_key.trim();
    if !from_file.is_empty() {
        return (from_file.to_string(), "Set (in settings file)");
    }
    if let Some(k) = env_nonempty(EXPERIENTIAL_ENV) {
        return (k, "Set (shared EXPLABS_API_KEY env)");
    }
    if !shared.is_empty() {
        return (shared, "Set (shared Windows Credential)");
    }
    (String::new(), "Not set")
}

pub fn experiential_key_source(cfg: &Settings) -> &'static str {
    resolve_experiential_key(cfg).1
}

/// Store the dedicated Experiential API key in Windows Credential Manager (`io.write.app.experiential`).
pub fn set_experiential_key(key: &str) -> Result<(), String> {
    let key = key.trim();
    if !valid_key(key) {
        return Err("That does not look like an API key.".into());
    }
    let mut target_w = wide(CRED_TARGET_DEDICATED);
    let mut user_w = wide("write");
    let mut blob = key.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_w.as_mut_ptr()),
        UserName: PWSTR(user_w.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe {
        CredWriteW(&cred, 0).map_err(|e| format!("Could not save key in Credential Manager: {e}"))?;
    }
    *EXPERIENTIAL_KEY_CACHE.lock().unwrap() = None;
    *CACHE.lock().unwrap() = None;
    Ok(())
}

/// Check if write is configured to launch at Windows login (`HKCU\...\Run\write`).
pub fn login_installed() -> bool {
    let subkey = wide(RUN_SUBKEY);
    let val = wide(RUN_VALUE);
    let mut hkey = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, PCWSTR(val.as_ptr()), None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

/// Toggle `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\write` to launch at login.
pub fn set_login_installed(enable: bool) -> Result<(), String> {
    let subkey = wide(RUN_SUBKEY);
    let val = wide(RUN_VALUE);
    let mut hkey = HKEY::default();
    unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_WRITE, &mut hkey)
            .ok()
            .map_err(|e| format!("Cannot open Run registry key: {e}"))?;
        let res = if enable {
            let exe = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into_owned();
            let quoted = format!("\"{exe}\"");
            let data = wide(&quoted);
            let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
            RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("Cannot set Run value: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        res
    }
}

fn expand_home(path: &str, home: Option<&str>) -> PathBuf {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(h) = home {
            return PathBuf::from(h).join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Candidate locations for a local CLI binary (`agy` or `claude`) on Windows.
pub fn cli_search_paths(
    name: &str,
    home: Option<&str>,
    local_appdata: Option<&str>,
    appdata: Option<&str>,
    path_env: Option<&str>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_dir = |d: PathBuf| {
        if !d.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &d) {
            dirs.push(d);
        }
    };
    if let Some(la) = local_appdata.filter(|s| !s.is_empty()) {
        let la = PathBuf::from(la);
        if name == "agy" {
            push_dir(la.join("agy").join("bin"));
            push_dir(la.join("Programs").join("Antigravity").join("bin"));
        }
        if name == "claude" {
            push_dir(la.join("claude").join("bin"));
        }
    }
    if let Some(h) = home.filter(|s| !s.is_empty()) {
        let h = PathBuf::from(h);
        push_dir(h.join(".local").join("bin"));
        if name == "agy" {
            push_dir(h.join(".antigravity").join("bin"));
        }
        if name == "claude" {
            push_dir(h.join(".claude").join("local"));
        }
        push_dir(h.join(".cargo").join("bin"));
        push_dir(h.join(".volta").join("bin"));
    }
    if let Some(ad) = appdata.filter(|s| !s.is_empty()) {
        push_dir(PathBuf::from(ad).join("npm"));
    }
    if let Some(p) = path_env {
        for dir in std::env::split_paths(p) {
            push_dir(dir);
        }
    }
    let exts = [".exe", ".cmd", ".bat", ""];
    let mut out = Vec::new();
    for d in dirs {
        for ext in exts {
            out.push(d.join(format!("{name}{ext}")));
        }
    }
    out
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

pub fn resolve_cli_binary(name: &str, override_path: &str) -> Option<PathBuf> {
    let home = std::env::var("USERPROFILE").ok();
    let override_trimmed = override_path.trim();
    if !override_trimmed.is_empty() {
        let p = expand_home(override_trimmed, home.as_deref());
        return is_file(&p).then_some(p);
    }
    let la = std::env::var("LOCALAPPDATA").ok();
    let ad = std::env::var("APPDATA").ok();
    let path_env = std::env::var("PATH").ok();
    cli_search_paths(name, home.as_deref(), la.as_deref(), ad.as_deref(), path_env.as_deref())
        .into_iter()
        .find(|p| is_file(p))
}

pub fn augmented_path() -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !parts.iter().any(|p| p.eq_ignore_ascii_case(&s)) {
            parts.push(s);
        }
    };
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        push(format!(r"{la}\agy\bin"));
    }
    if let Ok(h) = std::env::var("USERPROFILE") {
        push(format!(r"{h}\.local\bin"));
        push(format!(r"{h}\.cargo\bin"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        push(format!(r"{ad}\npm"));
    }
    if let Ok(existing) = std::env::var("PATH") {
        for p in existing.split(';') {
            push(p.to_string());
        }
    }
    parts.join(";")
}

pub fn shorten_home(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.is_empty() {
            if let Some(rest) = s.strip_prefix(&home) {
                if rest.starts_with('\\') || rest.starts_with('/') {
                    return format!("~{rest}");
                }
            }
        }
    }
    s
}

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
        .creation_flags(CREATE_NO_WINDOW)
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
        Provider::Anthropic => {
            if settings.api_key.trim().is_empty() {
                if let Some(k) = env_nonempty("ANTHROPIC_API_KEY") {
                    settings.api_key = k;
                    settings.key_from_keychain = true;
                }
            }
            if settings.base_url.trim().is_empty() {
                settings.base_url = "https://api.anthropic.com".into();
            }
            if settings.model.trim().is_empty() {
                settings.model = ANTHROPIC_DEFAULT_MODEL.into();
            }
        }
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
        let dir = std::env::temp_dir().join(format!("write-win-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = Settings::default();
        s.enabled = false;
        s.clarity = false;
        s.api_key = "test-key-placeholder".into();
        s.blocked.push("notepad.exe".into());
        s.paused_until.insert("winword.exe".into(), now_secs() + 3600);

        save_to(&path, &s).expect("save settings");
        let loaded = load_from(&path);
        assert_eq!(s, loaded);
        assert!(loaded.is_blocked("NOTEPAD.EXE"));
        assert!(loaded.is_blocked("winword.exe"));
        assert!(!loaded.is_blocked("chrome.exe"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_subscription_providers_and_paths() {
        let mut s = Settings::default();
        assert_eq!(s.active_provider(), Provider::Experiential);
        s.provider = "agy".into();
        assert_eq!(s.active_provider(), Provider::Agy);
        assert_eq!(s.active_model(), AGY_DEFAULT_MODEL);
        s.set_active_model("gemini-4-carbon-medium");
        assert_eq!(s.agy_model, "gemini-4-carbon-medium");

        let paths = cli_search_paths("agy", Some(r"C:\Users\u"), Some(r"C:\Users\u\AppData\Local"), None, None);
        assert!(paths.contains(&PathBuf::from(r"C:\Users\u\AppData\Local\agy\bin\agy.exe")));

        let parsed = parse_agy_models_output("gemini-4-neon-low\tGemini 4 Neon (Low)\n");
        assert_eq!(parsed, vec![("gemini-4-neon-low".into(), "Gemini 4 Neon (Low)".into())]);
    }
}
