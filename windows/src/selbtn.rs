//! Draggable floating selection button: small round blue button sitting left of a multi-word
//! selection. Click opens the rewrite/fix card on the selection; drag moves it out of the way.

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowRect, LoadCursorW, RegisterClassW,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    ULW_ALPHA, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::drag::{self, DragEnd, DragState};
use crate::uia::TextTarget;

const SIZE_PX: i32 = 24;

struct SelBtnInner {
    hwnd: HWND,
    shown: bool,
    range: (usize, usize),
    used: Option<(usize, usize)>,
    owner: Option<TextTarget>,
    drag: DragState,
}

thread_local! {
    static BTN: RefCell<Option<SelBtnInner>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn dist_seg(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 { 0.0 } else { (((px - x1) * dx + (py - y1) * dy) / l2).clamp(0.0, 1.0) };
    ((px - (x1 + t * dx)).powi(2) + (py - (y1 + t * dy)).powi(2)).sqrt()
}

fn render_btn(hwnd: HWND) {
    let s = SIZE_PX;
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = s;
        bi.bmiHeader.biHeight = -s;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            return;
        };
        let old = SelectObject(mem_dc, hbm);
        let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (s * s * 4) as usize);
        buf.fill(0);

        let mid = s as f32 * 0.5;
        for py in 0..s {
            for px in 0..s {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let dist = ((fx - mid).powi(2) + (fy - mid).powi(2)).sqrt();
                let idx = ((py * s + px) * 4) as usize;
                let mut r = 0.0f32;
                let mut g = 0.0f32;
                let mut b = 0.0f32;
                let mut a = 0.0f32;
                if dist < mid {
                    let cov = (mid - dist).clamp(0.0, 1.0);
                    r = 25.0;
                    g = 30.0;
                    b = 51.0;
                    a = 0.24 * cov;
                }
                let inner_r = mid - 2.0;
                if dist < inner_r + 0.8 {
                    let cov = (inner_r + 0.6 - dist).clamp(0.0, 1.0);
                    r = 63.0 * cov + r * (1.0 - cov);
                    g = 107.0 * cov + g * (1.0 - cov);
                    b = 230.0 * cov + b * (1.0 - cov);
                    a = cov + a * (1.0 - cov);
                }
                let d1 = dist_seg(fx, fy, mid - 3.5, mid - 1.5, mid, mid + 2.0);
                let d2 = dist_seg(fx, fy, mid, mid + 2.0, mid + 3.5, mid - 1.5);
                let dc = d1.min(d2);
                if dc < 1.5 {
                    let cov = (1.3 - dc).clamp(0.0, 1.0);
                    r = 255.0 * cov + r * (1.0 - cov);
                    g = 255.0 * cov + g * (1.0 - cov);
                    b = 255.0 * cov + b * (1.0 - cov);
                    a = cov + a * (1.0 - cov);
                }
                if a > 0.0 {
                    buf[idx] = (b * a).round().clamp(0.0, 255.0) as u8;
                    buf[idx + 1] = (g * a).round().clamp(0.0, 255.0) as u8;
                    buf[idx + 2] = (r * a).round().clamp(0.0, 255.0) as u8;
                    buf[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        let size = SIZE { cx: s, cy: s };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(hwnd, None, None, Some(&size), mem_dc, Some(&src_pt), COLORREF(0), Some(&blend), ULW_ALPHA);
        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(mem_dc);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            crate::hovertip::hide();
            let mut pt = POINT::default();
            let mut r = RECT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
                let _ = GetWindowRect(hwnd, &mut r);
                SetCapture(hwnd);
            }
            BTN.with(|b| {
                if let Some(btn) = b.borrow_mut().as_mut() {
                    btn.drag.begin((pt.x as f64, pt.y as f64), (r.left as f64, r.top as f64));
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mut pt = POINT::default();
            unsafe { let _ = GetCursorPos(&mut pt); }
            let moved = BTN.with(|b| {
                let mut g = b.borrow_mut();
                let btn = g.as_mut()?;
                if !btn.drag.is_dragging() {
                    return None;
                }
                let screens = drag::screen_visible_frames();
                btn.drag.drag((pt.x as f64, pt.y as f64), (SIZE_PX as f64, SIZE_PX as f64), &screens)
            });
            if let Some((x, y)) = moved {
                unsafe {
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x.round() as i32, y.round() as i32, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            unsafe { let _ = ReleaseCapture(); }
            let mut pt = POINT::default();
            unsafe { let _ = GetCursorPos(&mut pt); }
            let end = BTN.with(|b| {
                let mut g = b.borrow_mut();
                let Some(btn) = g.as_mut() else { return DragEnd::None };
                let screens = drag::screen_visible_frames();
                btn.drag.end((pt.x as f64, pt.y as f64), (SIZE_PX as f64, SIZE_PX as f64), &screens)
            });
            match end {
                DragEnd::Clicked => {
                    crate::log("selection button clicked");
                    hide();
                    crate::card::open_selection();
                }
                DragEnd::Dragged { origin: (x, y), .. } => unsafe {
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x.round() as i32, y.round() as i32, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                },
                DragEnd::None => {}
            }
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn ensure_btn() {
    BTN.with(|b| {
        if b.borrow().is_some() {
            return;
        }
        let cls = wide("WriteSelBtnClass");
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_HAND).unwrap_or_default() },
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc); }
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = unsafe {
            CreateWindowExW(ex, PCWSTR(cls.as_ptr()), PCWSTR::null(), WS_POPUP, 0, 0, SIZE_PX, SIZE_PX, HWND::default(), None, hinst, None).unwrap_or_default()
        };
        if !hwnd.0.is_null() {
            render_btn(hwnd);
            *b.borrow_mut() = Some(SelBtnInner {
                hwnd,
                shown: false,
                range: (0, 0),
                used: None,
                owner: None,
                drag: DragState::new(),
            });
        }
    });
}

pub fn update(target: &TextTarget, text: &str) {
    ensure_btn();
    let range = target.selected_range().unwrap_or((0, 0));
    let wanted = range.1 > 0 && {
        let start = crate::rules::byte_index(text, range.0);
        let end = crate::rules::byte_index(text, range.0 + range.1);
        end > start && text.get(start..end).is_some_and(|s| s.split_whitespace().count() >= 2)
    };
    let rect = if wanted { target.bounds_for(range.0, 1).filter(|r| r.3 > 0.0) } else { None };
    let card_open = crate::card::is_floating_open();
    BTN.with(|b| {
        let mut g = b.borrow_mut();
        let Some(btn) = g.as_mut() else { return };
        if btn.drag.is_dragging() {
            if drag::left_mouse_down() {
                return;
            }
            btn.drag.cancel_stale_drag();
        }
        let same_owner = btn.owner.as_ref().is_some_and(|o| o.same_element(target));
        if !same_owner || btn.range != range {
            btn.drag.reset_offset();
            btn.owner = Some(target.clone());
        }
        if btn.used != Some(range) {
            btn.used = None;
        }
        match rect {
            Some(bounds) if !card_open && btn.used.is_none() => {
                let base = drag::selbtn_default_origin(bounds, SIZE_PX as f64);
                let screens = drag::screen_visible_frames();
                let (ox, oy) = btn.drag.place(base, (SIZE_PX as f64, SIZE_PX as f64), &screens);
                btn.range = range;
                unsafe {
                    let _ = SetWindowPos(btn.hwnd, HWND_TOPMOST, ox.round() as i32, oy.round() as i32, SIZE_PX, SIZE_PX, SWP_NOACTIVATE | if !btn.shown { SWP_SHOWWINDOW } else { windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0) });
                }
                btn.shown = true;
            }
            _ => {
                if btn.shown {
                    btn.shown = false;
                    unsafe { let _ = ShowWindow(btn.hwnd, SW_HIDE); }
                }
                btn.drag.reset_offset();
            }
        }
    });
}

pub fn off() {
    BTN.with(|b| {
        if let Some(btn) = b.borrow_mut().as_mut() {
            if btn.shown {
                btn.shown = false;
                unsafe { let _ = ShowWindow(btn.hwnd, SW_HIDE); }
            }
        }
    });
}

pub fn hide() {
    BTN.with(|b| {
        if let Some(btn) = b.borrow_mut().as_mut() {
            if btn.shown {
                btn.shown = false;
                unsafe { let _ = ShowWindow(btn.hwnd, SW_HIDE); }
            }
            btn.used = Some(btn.range);
            btn.drag.reset_offset();
        }
    });
}
