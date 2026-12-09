//! Sleek modern Windows Settings window powered by Edge WebView2 (`wry`),
//! matching macOS `macos/src/prefs.rs` (448 x 590, white surface, bold "Settings" heading,
//! three tabs — Customization, Account, Block List — Grammarly green toggle switches,
//! instant-save settings, Windows Credential Manager API key storage, startup registry toggle).

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, HBRUSH, WHITE_BRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetSystemMetrics, IsWindowVisible, RegisterClassW,
    SetForegroundWindow, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOP, SM_CXSCREEN,
    SM_CYSCREEN, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    WM_CLOSE, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_OVERLAPPED, WS_SYSMENU,
};
use wry::WebView;

use crate::settings::{self, Provider};
use crate::webui;

const W: i32 = 456;
const H: i32 = 600;
const HTML: &str = include_str!("ui/settings.html");

#[derive(Clone)]
enum BlockEntry {
    Blocked(String),
    Paused(String),
}

struct PrefsState {
    hwnd: HWND,
    webview: Option<WebView>,
    tab: usize,
    block_entries: Vec<BlockEntry>,
    toast: String,
    toast_err: bool,
}

thread_local! {
    static PREFS: RefCell<Option<PrefsState>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    match host.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h.to_string(),
        _ => host.to_string(),
    }
}

#[derive(Serialize)]
struct OptionDto {
    id: String,
    label: String,
}

#[derive(Serialize)]
struct BlockedDto {
    name: String,
    detail: String,
}

fn render() {
    PREFS.with(|slot| {
        let mut g = slot.borrow_mut();
        let Some(p) = g.as_mut() else { return };
        let cfg = settings::load();
        let provider = cfg.active_provider();

        let providers: Vec<OptionDto> = Provider::ALL
            .iter()
            .map(|pr| OptionDto { id: pr.id().into(), label: pr.label().into() })
            .collect();
        let models: Vec<OptionDto> = settings::models_for_provider(provider, &cfg)
            .into_iter()
            .map(|(id, label)| OptionDto { id, label })
            .collect();

        let key_status = settings::experiential_key_source(&cfg);
        let key_set = key_status != "Not set";

        let (cli_status, cli_override) = match provider {
            Provider::Agy => {
                let st = match settings::resolve_cli_binary("agy", &cfg.agy_path) {
                    Some(bin) => format!("Found ({})", settings::shorten_home(&bin)),
                    None => "Not found (install agy or set path)".into(),
                };
                (st, cfg.agy_path.clone())
            }
            Provider::ClaudeCli => {
                let st = match settings::resolve_cli_binary("claude", &cfg.claude_cli_path) {
                    Some(bin) => format!("Found ({})", settings::shorten_home(&bin)),
                    None => "Not found (install Claude Code or set path)".into(),
                };
                (st, cfg.claude_cli_path.clone())
            }
            _ => (String::new(), String::new()),
        };

        p.block_entries.clear();
        let mut blocked_dtos = Vec::new();
        for app in &cfg.blocked {
            p.block_entries.push(BlockEntry::Blocked(app.clone()));
            blocked_dtos.push(BlockedDto {
                name: crate::uia::friendly_app_name(app.trim_end_matches(".exe")),
                detail: app.clone(),
            });
        }
        let now = settings::now_secs();
        for (app, &until) in &cfg.paused_until {
            if until > now && !cfg.is_permanently_blocked(app) {
                let mins = ((until - now) + 59) / 60;
                p.block_entries.push(BlockEntry::Paused(app.clone()));
                blocked_dtos.push(BlockedDto {
                    name: crate::uia::friendly_app_name(app.trim_end_matches(".exe")),
                    detail: format!("Paused for ~{mins} min ({app})"),
                });
            }
        }

        let payload = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "tab": p.tab,
            "enabled": cfg.enabled,
            "correctness": cfg.correctness,
            "clarity": cfg.clarity,
            "delivery": cfg.delivery,
            "engagement": cfg.engagement,
            "show_pill": cfg.show_pill,
            "startup": settings::login_installed(),
            "ai": cfg.ai,
            "provider": provider.id(),
            "provider_desc": provider.description(),
            "providers": providers,
            "model": cfg.active_model(),
            "models": models,
            "effort": cfg.reasoning_effort(),
            "key_status": key_status,
            "key_set": key_set,
            "anthropic_key_set": !cfg.api_key.trim().is_empty(),
            "endpoint": host_of(&cfg.base_url),
            "cli_status": cli_status,
            "cli_override": cli_override,
            "settings_path": settings::shorten_home(&settings::file_path()),
            "blocked": blocked_dtos,
            "toast": p.toast,
            "toast_err": p.toast_err,
        });

        if let Some(wv) = p.webview.as_ref() {
            webui::push_state(wv, &payload);
        }
    });
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PrefsIpc {
    Ready,
    Tab { tab: usize },
    Toggle { key: String },
    Provider { value: String },
    Model { value: String },
    Effort { value: String },
    SaveKey { key: String },
    SaveCli { path: String },
    OpenJson,
    Unblock { index: usize },
    UnblockAll,
}

fn handle_ipc(raw: String) {
    let Ok(msg) = serde_json::from_str::<PrefsIpc>(&raw) else {
        return;
    };
    match msg {
        PrefsIpc::Ready => render(),
        PrefsIpc::Tab { tab } => {
            PREFS.with(|s| {
                if let Some(p) = s.borrow_mut().as_mut() {
                    p.tab = tab.min(2);
                    p.toast.clear();
                }
            });
            render();
        }
        PrefsIpc::Toggle { key } => {
            match key.as_str() {
                "enabled" => { settings::update(|c| c.enabled = !c.enabled); }
                "correctness" => { settings::update(|c| c.correctness = !c.correctness); }
                "clarity" => { settings::update(|c| c.clarity = !c.clarity); }
                "delivery" => { settings::update(|c| c.delivery = !c.delivery); }
                "engagement" => { settings::update(|c| c.engagement = !c.engagement); }
                "show_pill" => { settings::update(|c| c.show_pill = !c.show_pill); }
                "ai" => {
                    settings::update(|c| c.ai = !c.ai);
                    crate::clear_review_cache();
                }
                "startup" => {
                    let next = !settings::login_installed();
                    let _ = settings::set_login_installed(next);
                }
                _ => {}
            }
            crate::with_state(|s| s.invalidate());
            crate::statusbar::rebuild();
            render();
        }
        PrefsIpc::Provider { value } => {
            settings::update(|c| c.provider = value);
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            PREFS.with(|s| if let Some(p) = s.borrow_mut().as_mut() { p.toast.clear(); });
            render();
        }
        PrefsIpc::Model { value } => {
            settings::update(|c| c.set_active_model(&value));
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            render();
        }
        PrefsIpc::Effort { value } => {
            settings::update(|c| c.gemini_thinking = value);
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            render();
        }
        PrefsIpc::SaveKey { key } => {
            match settings::set_experiential_key(&key) {
                Ok(()) => {
                    crate::clear_review_cache();
                    crate::with_state(|s| s.invalidate());
                    PREFS.with(|s| {
                        if let Some(p) = s.borrow_mut().as_mut() {
                            p.toast = "Saved key securely in Windows Credential Manager.".into();
                            p.toast_err = false;
                        }
                    });
                }
                Err(e) => {
                    PREFS.with(|s| {
                        if let Some(p) = s.borrow_mut().as_mut() {
                            p.toast = e;
                            p.toast_err = true;
                        }
                    });
                }
            }
            render();
        }
        PrefsIpc::SaveCli { path } => {
            let trimmed = path.trim().to_string();
            let prov = settings::load().active_provider();
            settings::update(|c| match prov {
                Provider::Agy => c.agy_path = trimmed,
                Provider::ClaudeCli => c.claude_cli_path = trimmed,
                _ => {}
            });
            crate::clear_review_cache();
            crate::with_state(|s| s.invalidate());
            PREFS.with(|s| {
                if let Some(p) = s.borrow_mut().as_mut() {
                    p.toast = "Saved CLI path.".into();
                    p.toast_err = false;
                }
            });
            render();
        }
        PrefsIpc::OpenJson => {
            let path = settings::file_path();
            if !path.exists() {
                settings::save(&settings::load_raw());
            }
            let op = wide("open");
            let target = wide(&path.to_string_lossy());
            unsafe {
                ShellExecuteW(
                    HWND::default(),
                    PCWSTR(op.as_ptr()),
                    PCWSTR(target.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                );
            }
        }
        PrefsIpc::Unblock { index } => {
            let entry = PREFS.with(|s| s.borrow().as_ref().and_then(|p| p.block_entries.get(index).cloned()));
            if let Some(ent) = entry {
                settings::update(|c| match ent {
                    BlockEntry::Blocked(id) => c.blocked.retain(|b| !b.eq_ignore_ascii_case(&id)),
                    BlockEntry::Paused(id) => c.paused_until.retain(|k, _| !k.eq_ignore_ascii_case(&id)),
                });
                crate::with_state(|s| s.invalidate());
                crate::statusbar::rebuild();
                render();
            }
        }
        PrefsIpc::UnblockAll => {
            settings::update(|c| {
                c.blocked.clear();
                c.paused_until.clear();
            });
            crate::with_state(|s| s.invalidate());
            crate::statusbar::rebuild();
            render();
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            PREFS.with(|s| {
                if let Some(p) = s.borrow().as_ref() {
                    if let Some(wv) = p.webview.as_ref() {
                        webui::resize_webview(wv, hwnd);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_CLOSE => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn ensure_window() -> HWND {
    PREFS.with(|slot| {
        if let Some(p) = slot.borrow().as_ref() {
            return p.hwnd;
        }
        let cls = wide("WriteSettingsWindowClass");
        let title = wide("write Settings");
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hbrBackground: HBRUSH(unsafe { GetStockObject(WHITE_BRUSH) }.0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let x = ((sw - W) / 2).max(40);
        let y = ((sh - H) / 2).max(40);
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                x,
                y,
                W,
                H,
                HWND::default(),
                None,
                hinst,
                None,
            )
            .unwrap_or_default()
        };
        webui::apply_modern_chrome(hwnd);
        let webview = match webui::create_webview(hwnd, HTML, true, |body| {
            crate::main_thread(move || handle_ipc(body));
        }) {
            Ok(wv) => Some(wv),
            Err(e) => {
                crate::log(&format!("settings webview error: {e}"));
                None
            }
        };
        *slot.borrow_mut() = Some(PrefsState {
            hwnd,
            webview,
            tab: 0,
            block_entries: Vec::new(),
            toast: String::new(),
            toast_err: false,
        });
        hwnd
    })
}

pub fn open() {
    let hwnd = ensure_window();
    if hwnd.0.is_null() {
        return;
    }
    render();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn refresh() {
    let visible = PREFS.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|p| unsafe { IsWindowVisible(p.hwnd).as_bool() })
    });
    if visible {
        render();
    }
}

/// Open Settings without stealing focus (used by `--ui-snapshot` visual verification).
pub fn open_for_snapshot() -> HWND {
    let hwnd = ensure_window();
    render();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    hwnd
}
