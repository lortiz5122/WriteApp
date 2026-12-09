//! Transparent, click-through underline overlay window drawn over the focused text field
//! using per-pixel alpha `UpdateLayeredWindow`.

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetSystemMetrics, RegisterClassW, SetWindowPos, ShowWindow,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, ULW_ALPHA, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// Grammarly-exact RGBA colors (0..=255): red Correctness, blue Clarity, amber Delivery, green Engagement.
pub const COLORS: [[u8; 3]; 4] = [
    [0xED, 0x8A, 0x81], // Correctness (#ED8A81)
    [0x3D, 0x98, 0xE5], // Clarity (#3D98E5)
    [0xF4, 0xC1, 0x4E], // Delivery (#F4C14E)
    [0x8C, 0xD1, 0x5F], // Engagement (#8CD15F)
];

#[derive(Clone, Debug)]
pub struct Mark {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub severity: usize,
    pub active: bool,
    pub alert_index: usize,
}

impl Mark {
    pub fn approx_eq(&self, other: &Mark) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.w - other.w).abs() < 0.5
            && (self.h - other.h).abs() < 0.5
            && self.severity == other.severity
            && self.alert_index == other.alert_index
            && self.active == other.active
    }
}

pub struct Overlay {
    hwnd: HWND,
    marks: RefCell<Vec<Mark>>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

impl Overlay {
    pub fn new() -> Self {
        let cls = wide("WriteOverlayClass");
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                HWND::default(),
                None,
                hinst,
                None,
            )
            .unwrap_or_default()
        };
        Self {
            hwnd,
            marks: RefCell::new(Vec::new()),
        }
    }

    pub fn set(&self, marks: Vec<Mark>) {
        *self.marks.borrow_mut() = marks.clone();
        if self.hwnd.0.is_null() {
            return;
        }
        if marks.is_empty() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }
        // Compute tight bounding box covering all marks (keeps layered surface tiny and fast!).
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);

        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;
        for m in &marks {
            min_x = min_x.min(m.x - 2.0);
            min_y = min_y.min(m.y - 2.0);
            max_x = max_x.max(m.x + m.w + 2.0);
            max_y = max_y.max(m.y + m.h + 6.0);
        }
        let x0 = (min_x.floor() as i32).clamp(vx, vx + vw - 1);
        let y0 = (min_y.floor() as i32).clamp(vy, vy + vh - 1);
        let x1 = (max_x.ceil() as i32).clamp(x0 + 1, vx + vw);
        let y1 = (max_y.ceil() as i32).clamp(y0 + 1, vy + vh);
        let w = (x1 - x0).max(1);
        let h = (y1 - y0).max(1);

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
            let old = SelectObject(mem_dc, hbm);
            let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
            buf.fill(0);

            for m in &marks {
                let rgb = COLORS[m.severity.min(3)];
                let lx0 = ((m.x - x0 as f64).round() as i32).clamp(0, w);
                let lx1 = ((m.x + m.w.max(2.0) - x0 as f64).round() as i32).clamp(0, w);
                if m.active {
                    let ly0 = ((m.y - y0 as f64).round() as i32).clamp(0, h);
                    let ly1 = ((m.y + m.h - y0 as f64).round() as i32).clamp(0, h);
                    let alpha = 56u32; // ~22% tint
                    let r = ((rgb[0] as u32 * alpha) / 255) as u8;
                    let g = ((rgb[1] as u32 * alpha) / 255) as u8;
                    let b = ((rgb[2] as u32 * alpha) / 255) as u8;
                    for py in ly0..ly1 {
                        for px in lx0..lx1 {
                            let idx = ((py * w + px) * 4) as usize;
                            buf[idx] = b;
                            buf[idx + 1] = g;
                            buf[idx + 2] = r;
                            buf[idx + 3] = alpha as u8;
                        }
                    }
                }
                // Crisp 2px solid underline right below baseline
                let uy0 = ((m.y + m.h - y0 as f64).round() as i32).clamp(0, h.saturating_sub(1));
                let uy1 = (uy0 + 2).min(h);
                for py in uy0..uy1 {
                    for px in lx0..lx1 {
                        let idx = ((py * w + px) * 4) as usize;
                        buf[idx] = rgb[2];
                        buf[idx + 1] = rgb[1];
                        buf[idx + 2] = rgb[0];
                        buf[idx + 3] = 255;
                    }
                }
            }

            let dst_pt = POINT { x: x0, y: y0 };
            let size = SIZE { cx: w, cy: h };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst_pt),
                Some(&size),
                mem_dc,
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x0, y0, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            SelectObject(mem_dc, old);
            let _ = DeleteObject(hbm);
            let _ = DeleteDC(mem_dc);
        }
    }

    pub fn clear(&self) {
        if !self.marks.borrow().is_empty() {
            self.marks.borrow_mut().clear();
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
        }
    }
}
