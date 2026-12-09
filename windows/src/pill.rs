//! Draggable floating status pill button: shows the issue count (red badge) or clean tick
//! (green badge) next to the focused text field. Never steals focus; click opens the docked
//! assistant, drag moves it out of the way while staying clamped on screen.

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_SWISS,
    FW_BOLD, FW_SEMIBOLD, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowRect, LoadCursorW, RegisterClassW,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::drag::{self, DragEnd, DragState};
use crate::uia::TextTarget;

pub const WIDTH: i32 = 96;
pub const HEIGHT: i32 = 38;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Idle,
    Issues(usize),
    Clean,
}

struct PillInner {
    hwnd: HWND,
    look: Look,
    shown: bool,
    owner: Option<TextTarget>,
    drag: DragState,
}

thread_local! {
    static PILL: RefCell<Option<PillInner>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn sdf_rounded_rect(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hx = (x1 - x0) * 0.5 - r;
    let hy = (y1 - y0) * 0.5 - r;
    let dx = (px - cx).abs() - hx;
    let dy = (py - cy).abs() - hy;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

fn render_pill(hwnd: HWND, look: Look) {
    let w = WIDTH;
    let h = HEIGHT;
    unsafe {
        let mem_dc = CreateCompatibleDC(None);
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            return;
        };
        let old_bm = SelectObject(mem_dc, hbm);
        let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
        buf.fill(0);

        let badge_rgb: [u8; 3] = match look {
            Look::Issues(_) => [230, 84, 74],
            Look::Clean => [21, 136, 108],
            Look::Idle => [140, 140, 140],
        };

        // Draw light rounded pill body + soft drop shadow + circular badge
        let bx = 4.0f32;
        let by = 2.0f32;
        let bx2 = (w - 4) as f32;
        let by2 = (h - 4) as f32;
        let radius = (by2 - by) * 0.5;
        let bcx = bx + 16.0;
        let bcy = (by + by2) * 0.5;
        let br = 11.0f32;

        for py in 0..h {
            for px in 0..w {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let idx = ((py * w + px) * 4) as usize;
                // Subtle shadow slightly below
                let sd = sdf_rounded_rect(fx, fy - 1.5, bx, by, bx2, by2, radius);
                let mut r_out = 0.0f32;
                let mut g_out = 0.0f32;
                let mut b_out = 0.0f32;
                let mut a_out = 0.0f32;
                if sd < 3.5 {
                    let sa = ((3.5 - sd.max(0.0)) / 3.5).powi(2) * 0.22;
                    a_out = sa;
                }
                let d = sdf_rounded_rect(fx, fy, bx, by, bx2, by2, radius);
                if d < 1.0 {
                    let cov = (0.7 - d).clamp(0.0, 1.0);
                    let border = if d > -1.0 { 0.86 } else { 0.96 };
                    let pr = 255.0 * border;
                    let pg = 255.0 * border;
                    let pb = 255.0 * border;
                    r_out = pr * cov + r_out * (1.0 - cov);
                    g_out = pg * cov + g_out * (1.0 - cov);
                    b_out = pb * cov + b_out * (1.0 - cov);
                    a_out = cov + a_out * (1.0 - cov);
                }
                let bd = ((fx - bcx).powi(2) + (fy - bcy).powi(2)).sqrt() - br;
                if bd < 1.0 {
                    let cov = (0.7 - bd).clamp(0.0, 1.0);
                    r_out = badge_rgb[0] as f32 * cov + r_out * (1.0 - cov);
                    g_out = badge_rgb[1] as f32 * cov + g_out * (1.0 - cov);
                    b_out = badge_rgb[2] as f32 * cov + b_out * (1.0 - cov);
                    a_out = cov + a_out * (1.0 - cov);
                }
                if a_out > 0.0 {
                    buf[idx] = (b_out * a_out).round().clamp(0.0, 255.0) as u8;
                    buf[idx + 1] = (g_out * a_out).round().clamp(0.0, 255.0) as u8;
                    buf[idx + 2] = (r_out * a_out).round().clamp(0.0, 255.0) as u8;
                    buf[idx + 3] = (a_out * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }

        // Draw crisp GDI text (badge number/tick + "write") and fix alpha channel where GDI drew text
        let face = wide("Segoe UI");
        let badge_txt = match look {
            Look::Issues(n) if n > 99 => "99+".to_string(),
            Look::Issues(n) => n.to_string(),
            Look::Clean => "✓".to_string(),
            Look::Idle => "w".to_string(),
        };
        let font_badge = CreateFontW(
            if badge_txt.len() > 2 { -11 } else { -13 },
            0, 0, 0, FW_BOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32,
            ANTIALIASED_QUALITY.0 as u32, (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        );
        let old_f = SelectObject(mem_dc, font_badge);
        SetBkMode(mem_dc, TRANSPARENT);
        SetTextColor(mem_dc, COLORREF(0x00FFFFFF));
        let mut r_badge = RECT { left: 9, top: 6, right: 31, bottom: 29 };
        let mut b_w = wide(&badge_txt);
        b_w.pop();
        DrawTextW(mem_dc, &mut b_w, &mut r_badge, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        let font_lbl = CreateFontW(
            -14, 0, 0, 0, FW_SEMIBOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32,
            ANTIALIASED_QUALITY.0 as u32, (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        );
        SelectObject(mem_dc, font_lbl);
        SetTextColor(mem_dc, COLORREF(0x0024201E));
        let mut r_lbl = RECT { left: 37, top: 5, right: w - 8, bottom: 30 };
        let mut lbl_w = wide("write");
        lbl_w.pop();
        DrawTextW(mem_dc, &mut lbl_w, &mut r_lbl, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        // GDI DrawText clears alpha on touched pixels inside the opaque pill interior; restore alpha=255 there.
        for py in (by as i32 + 2)..(by2 as i32 - 2) {
            for px in (bx as i32 + 6)..(bx2 as i32 - 6) {
                let d = sdf_rounded_rect(px as f32 + 0.5, py as f32 + 0.5, bx, by, bx2, by2, radius);
                if d < -1.5 {
                    let idx = ((py * w + px) * 4) as usize;
                    buf[idx + 3] = 255;
                }
            }
        }

        SelectObject(mem_dc, old_f);
        let _ = DeleteObject(font_badge);
        let _ = DeleteObject(font_lbl);

        let size = SIZE { cx: w, cy: h };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            None,
            Some(&size),
            mem_dc,
            Some(&src_pt),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(mem_dc, old_bm);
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
            PILL.with(|p| {
                if let Some(pill) = p.borrow_mut().as_mut() {
                    pill.drag.begin((pt.x as f64, pt.y as f64), (r.left as f64, r.top as f64));
                }
            });
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mut pt = POINT::default();
            unsafe { let _ = GetCursorPos(&mut pt); }
            let moved = PILL.with(|p| {
                let mut b = p.borrow_mut();
                let pill = b.as_mut()?;
                if !pill.drag.is_dragging() {
                    return None;
                }
                let screens = drag::screen_visible_frames();
                pill.drag.drag((pt.x as f64, pt.y as f64), (WIDTH as f64, HEIGHT as f64), &screens)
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
            let end = PILL.with(|p| {
                let mut b = p.borrow_mut();
                let Some(pill) = b.as_mut() else { return DragEnd::None };
                let screens = drag::screen_visible_frames();
                pill.drag.end((pt.x as f64, pt.y as f64), (WIDTH as f64, HEIGHT as f64), &screens)
            });
            match end {
                DragEnd::Clicked => {
                    crate::log("pill clicked");
                    crate::card::open_current();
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

pub fn init() {
    let cls = wide("WritePillClass");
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
        CreateWindowExW(
            ex,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            100,
            100,
            WIDTH,
            HEIGHT,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .unwrap_or_default()
    };
    if !hwnd.0.is_null() {
        render_pill(hwnd, Look::Idle);
        PILL.with(|p| {
            *p.borrow_mut() = Some(PillInner {
                hwnd,
                look: Look::Idle,
                shown: false,
                owner: None,
                drag: DragState::new(),
            });
        });
    }
}

pub fn set(issues: Option<usize>, has_text: bool) {
    let look = match issues {
        Some(0) if has_text => Look::Clean,
        Some(n) if n > 0 => Look::Issues(n),
        _ if has_text => Look::Clean,
        _ => Look::Idle,
    };
    PILL.with(|p| {
        if let Some(pill) = p.borrow_mut().as_mut() {
            if pill.look != look {
                pill.look = look;
                render_pill(pill.hwnd, look);
            }
        }
    });
}

pub fn sync_target(target: &TextTarget) {
    PILL.with(|p| {
        if let Some(pill) = p.borrow_mut().as_mut() {
            if pill.drag.is_dragging() && drag::left_mouse_down() {
                return;
            }
            if !pill.owner.as_ref().is_some_and(|o| o.same_element(target)) {
                pill.drag.reset_offset();
                pill.owner = Some(target.clone());
            }
        }
    });
}

pub fn place_at_field(field: (f64, f64, f64, f64)) {
    let Some(base) = drag::pill_default_origin(field, (WIDTH as f64, HEIGHT as f64)) else {
        return;
    };
    PILL.with(|p| {
        if let Some(pill) = p.borrow_mut().as_mut() {
            if pill.drag.is_dragging() {
                if drag::left_mouse_down() {
                    return;
                }
                pill.drag.cancel_stale_drag();
            }
            let screens = drag::screen_visible_frames();
            let (x, y) = pill.drag.place(base, (WIDTH as f64, HEIGHT as f64), &screens);
            unsafe {
                let _ = SetWindowPos(
                    pill.hwnd,
                    HWND_TOPMOST,
                    x.round() as i32,
                    y.round() as i32,
                    WIDTH,
                    HEIGHT,
                    SWP_NOACTIVATE,
                );
            }
        }
    });
}

pub fn show() {
    PILL.with(|p| {
        if let Some(pill) = p.borrow_mut().as_mut() {
            if !pill.shown {
                pill.shown = true;
                unsafe {
                    let _ = SetWindowPos(pill.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE);
                }
            }
        }
    });
}

pub fn hide() {
    PILL.with(|p| {
        if let Some(pill) = p.borrow_mut().as_mut() {
            if pill.shown {
                pill.shown = false;
                unsafe { let _ = ShowWindow(pill.hwnd, SW_HIDE); }
            }
        }
    });
}
