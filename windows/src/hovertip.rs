//! Non-activating hover tooltip popup for floating controls and assistant rail icons.

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_VCENTER, DT_WORDBREAK, FF_SWISS, FW_NORMAL,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, SetLayeredWindowAttributes, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

thread_local! {
    static TIP_HWND: RefCell<HWND> = const { RefCell::new(HWND(std::ptr::null_mut())) };
    static TIP_TEXT: RefCell<String> = const { RefCell::new(String::new()) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        let bg = unsafe { CreateSolidBrush(COLORREF(0x00262422)) };
        unsafe { FillRect(hdc, &ps.rcPaint, bg) };
        let _ = unsafe { DeleteObject(bg) };
        let face = wide("Segoe UI");
        let font = unsafe {
            CreateFontW(
                -13, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32, (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                PCWSTR(face.as_ptr()),
            )
        };
        let old = unsafe { SelectObject(hdc, font) };
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F5F5F5));
        }
        let mut rc = RECT { left: 10, top: 6, right: ps.rcPaint.right - 10, bottom: ps.rcPaint.bottom - 6 };
        let mut text_w = TIP_TEXT.with(|t| wide(&t.borrow()));
        text_w.pop();
        unsafe {
            DrawTextW(hdc, &mut text_w, &mut rc, DT_LEFT | DT_VCENTER | DT_WORDBREAK);
            SelectObject(hdc, old);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn ensure_hwnd() -> HWND {
    TIP_HWND.with(|h| {
        if !h.borrow().0.is_null() {
            return *h.borrow();
        }
        let cls = wide("WriteHoverTipClass");
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc); }
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = unsafe {
            CreateWindowExW(ex, PCWSTR(cls.as_ptr()), PCWSTR::null(), WS_POPUP, 0, 0, 260, 44, HWND::default(), None, hinst, None).unwrap_or_default()
        };
        if !hwnd.0.is_null() {
            unsafe {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 238, LWA_ALPHA);
                let pref = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, std::mem::size_of_val(&pref) as u32);
            }
            *h.borrow_mut() = hwnd;
        }
        hwnd
    })
}

#[allow(dead_code)]
pub fn show(text: &str, x: i32, y: i32) {
    let hwnd = ensure_hwnd();
    if hwnd.0.is_null() {
        return;
    }
    TIP_TEXT.with(|t| *t.borrow_mut() = text.to_string());
    let w = (text.len() as i32 * 7 + 24).clamp(160, 320);
    let h = if text.len() > 45 { 54 } else { 32 };
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(hwnd, None, true);
    }
}

pub fn hide() {
    TIP_HWND.with(|h| {
        let hwnd = *h.borrow();
        if !hwnd.0.is_null() {
            unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
        }
    });
}
