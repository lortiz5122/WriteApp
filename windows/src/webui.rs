//! Shared WebView2 host and modern Windows 11 DWM window chrome helpers.
//!
//! Embeds Windows 11's built-in Edge WebView2 runtime directly inside native Win32 windows
//! via `wry`, using a dedicated user-data folder under `%LOCALAPPDATA%\io.write.app\webview2`.

use std::cell::RefCell;
use std::num::NonZeroIsize;

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, SendMessageW, ICON_BIG, ICON_SMALL, WM_SETICON,
};
use wry::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

use crate::settings;

thread_local! {
    static WEB_CONTEXT: RefCell<Option<WebContext>> = const { RefCell::new(None) };
}

pub struct HwndWrapper(pub HWND);

impl HasWindowHandle for HwndWrapper {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let nz = NonZeroIsize::new(self.0 .0 as isize).ok_or(HandleError::Unavailable)?;
        let handle = Win32WindowHandle::new(nz);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

/// Apply sleek Windows 11 light DWM chrome: rounded corners, pure white title bar,
/// crisp subtle border, and the green `write` window icon.
pub fn apply_modern_chrome(hwnd: HWND) {
    unsafe {
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            std::mem::size_of_val(&round) as u32,
        );
        let dark: i32 = 0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of_val(&dark) as u32,
        );
        // Pure white caption bar matching the white page seamlessly (#FFFFFF -> 0x00FFFFFF).
        let caption = COLORREF(0x00FFFFFF);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &caption as *const _ as *const _,
            std::mem::size_of_val(&caption) as u32,
        );
        // Dark ink title text (#1E2025 -> BGR 0x0025201E).
        let text_col = COLORREF(0x0025201E);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            &text_col as *const _ as *const _,
            std::mem::size_of_val(&text_col) as u32,
        );
        // Subtle light-gray border (#DCDCE0 -> BGR 0x00E0DCDC).
        let border = COLORREF(0x00E0DCDC);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const _ as *const _,
            std::mem::size_of_val(&border) as u32,
        );
        if let Some(icon) = crate::statusbar::make_app_icon(true) {
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(icon.0 as isize));
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
        }
    }
}

fn client_rect(hwnd: HWND) -> Rect {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    let w = (r.right - r.left).max(1) as u32;
    let h = (r.bottom - r.top).max(1) as u32;
    Rect {
        position: PhysicalPosition::new(0i32, 0i32).into(),
        size: PhysicalSize::new(w, h).into(),
    }
}

/// Create a WebView2 instance filling `hwnd`, keeping user data in `%LOCALAPPDATA%\io.write.app\webview2`.
pub fn create_webview<F>(hwnd: HWND, html: &str, focused: bool, on_ipc: F) -> Result<WebView, String>
where
    F: Fn(String) + 'static,
{
    unsafe {
        let _ = OleInitialize(None);
    }
    let data_dir = settings::local_appdata_dir().join("webview2");
    let _ = std::fs::create_dir_all(&data_dir);

    let wrapper = HwndWrapper(hwnd);
    let bounds = client_rect(hwnd);

    let initial_load = std::cell::Cell::new(true);
    WEB_CONTEXT.with(|ctx_slot| {
        let mut ctx_ref = ctx_slot.borrow_mut();
        let ctx = ctx_ref.get_or_insert_with(|| WebContext::new(Some(data_dir)));
        WebViewBuilder::with_web_context(ctx)
            .with_html(html)
            .with_background_color((255, 255, 255, 255))
            .with_focused(focused)
            .with_devtools(false)
            .with_navigation_handler(move |url| {
                if url == "about:blank" {
                    return true;
                }
                // Allow only the single initial NavigateToString document load,
                // then block all subsequent navigations (including data:/file:/http:).
                if initial_load.get() && url.starts_with("data:text/html") {
                    initial_load.set(false);
                    return true;
                }
                false
            })
            .with_new_window_req_handler(|_| false)
            .with_bounds(bounds)
            .with_ipc_handler(move |req| {
                on_ipc(req.body().clone());
            })
            .build_as_child(&wrapper)
            .map_err(|e| format!("WebView2 init failed: {e}"))
    })
}

pub fn resize_webview(wv: &WebView, hwnd: HWND) {
    let _ = wv.set_bounds(client_rect(hwnd));
}

/// Push a JSON-serializable state snapshot into the web page via `window.__render(state)`.
pub fn push_state<T: serde::Serialize>(wv: &WebView, payload: &T) {
    if let Ok(json) = serde_json::to_string(payload) {
        let safe_json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        let script = format!("window.__render && window.__render({safe_json});");
        let _ = wv.evaluate_script(&script);
    }
}

#[allow(dead_code)]
pub fn logical_rect(w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(w, h).into(),
    }
}
