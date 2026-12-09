//! Windows System Tray icon and Grammarly-style context menu.

use std::cell::RefCell;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostQuitMessage, SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
};

use crate::settings;

pub const WM_TRAY: u32 = 0x8000 + 10;
const TRAY_UID: u32 = 1;
const ISSUES_URL: &str = "https://github.com/lortiz5122/WriteApp/issues/new";

const ID_TOGGLE_APP: usize = 22;
const ID_PAUSE_APP: usize = 23;
const ID_OPEN_WRITE: usize = 24;
const ID_SHOW_PILL: usize = 25;
const ID_SETTINGS: usize = 21;
const ID_FEEDBACK: usize = 40;
const ID_REPORT: usize = 41;
const ID_QUIT: usize = 30;

thread_local! {
    static TRAY_HWND: RefCell<HWND> = const { RefCell::new(HWND(std::ptr::null_mut())) };
    static TRAY_ICON: RefCell<Option<HICON>> = const { RefCell::new(None) };
    static TRAY_ADDED: RefCell<bool> = const { RefCell::new(false) };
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

/// Circle badge with a crisp white "w" glyph inside; dimmed when disabled.
pub fn make_app_icon(enabled: bool) -> Option<HICON> {
    make_icon(enabled)
}

fn make_icon(enabled: bool) -> Option<HICON> {
    const SIZE: i32 = 32;
    let mut pixels = vec![[0u8; 4]; (SIZE * SIZE) as usize];
    let bg = if enabled { [0x83, 0xA6, 0x11, 0xFF] } else { [0x88, 0x88, 0x88, 0xA8] }; // BGRA #11A683
    let mid = SIZE as f32 * 0.5;
    let r = SIZE as f32 * 0.45;
    for y in 0..SIZE as usize {
        for x in 0..SIZE as usize {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let d = ((fx - mid).powi(2) + (fy - mid).powi(2)).sqrt();
            let cov = (r + 0.6 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                pixels[y * SIZE as usize + x] = [bg[0], bg[1], bg[2], (cov * bg[3] as f32) as u8];
            }
        }
    }
    // Draw white "w" strokes
    let segs = [
        (7.5f32, 11.0f32, 11.2f32, 22.0f32),
        (11.2, 22.0, 16.0, 14.0),
        (16.0, 14.0, 20.8, 22.0),
        (20.8, 22.0, 24.5, 11.0),
    ];
    for y in 0..SIZE as usize {
        for x in 0..SIZE as usize {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let mut min_d = f32::MAX;
            for &(x1, y1, x2, y2) in &segs {
                min_d = min_d.min(dist_seg(fx, fy, x1, y1, x2, y2));
            }
            let cov = (2.1 - min_d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let p = &mut pixels[y * SIZE as usize + x];
                for c in 0..3 {
                    p[c] = (255.0 * cov + p[c] as f32 * (1.0 - cov)).round().clamp(0.0, 255.0) as u8;
                }
                p[3] = (255.0 * cov + p[3] as f32 * (1.0 - cov)).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    unsafe {
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = SIZE;
        bi.bmiHeader.biHeight = -SIZE;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbm_color: HBITMAP = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (SIZE * SIZE * 4) as usize);
        for (i, px) in pixels.iter().enumerate() {
            dst[i * 4..i * 4 + 4].copy_from_slice(px);
        }
        let mask = vec![0u8; ((SIZE * SIZE) / 8) as usize];
        let hbm_mask = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}

fn fill_nid(hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    let tip_u16: Vec<u16> = tip.encode_utf16().take(127).collect();
    for (i, &ch) in tip_u16.iter().enumerate() {
        nid.szTip[i] = ch;
    }
    nid
}

pub fn install(hwnd: HWND) {
    TRAY_HWND.with(|h| *h.borrow_mut() = hwnd);
    TRAY_ADDED.with(|a| *a.borrow_mut() = false);
    rebuild();
}

pub fn remove() {
    let hwnd = TRAY_HWND.with(|h| *h.borrow());
    if !hwnd.0.is_null() {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &nid); }
    }
    TRAY_ICON.with(|ic| {
        if let Some(old) = ic.borrow_mut().take() {
            unsafe { let _ = DestroyIcon(old); }
        }
    });
    TRAY_ADDED.with(|a| *a.borrow_mut() = false);
}

pub fn rebuild() {
    let hwnd = TRAY_HWND.with(|h| *h.borrow());
    if hwnd.0.is_null() {
        return;
    }
    let cfg = settings::load();
    let Some(icon) = make_icon(cfg.enabled) else { return };
    let tip = if cfg.enabled {
        "write — Writing assistant (Ctrl+Alt+G)"
    } else {
        "write — Paused"
    };
    let nid = fill_nid(hwnd, icon, tip);
    let already = TRAY_ADDED.with(|a| *a.borrow());
    unsafe {
        if already {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        } else if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            TRAY_ADDED.with(|a| *a.borrow_mut() = true);
        }
    }
    TRAY_ICON.with(|ic| {
        if let Some(old) = ic.borrow_mut().replace(icon) {
            unsafe { let _ = DestroyIcon(old); }
        }
    });
}

fn here_app() -> Option<(String, String)> {
    crate::current_state().and_then(|s| {
        let s = s.borrow();
        let app_id = s.last_app_id.clone()?;
        let name = if s.last_app_name.is_empty() { app_id.clone() } else { s.last_app_name.clone() };
        Some((app_id, name))
    })
}

pub fn show_menu(hwnd: HWND) {
    let cfg = settings::load();
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else { return };
        let add_item = |id: usize, title: &str, checked: bool| {
            let w = wide(title);
            let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(hmenu, flags, id, PCWSTR(w.as_ptr()));
        };
        let sep = || {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        };

        if let Some((app_id, name)) = here_app() {
            if cfg.is_blocked(&app_id) {
                add_item(ID_TOGGLE_APP, &format!("Turn on write in {name}"), false);
            } else {
                add_item(ID_TOGGLE_APP, &format!("Turn off write in {name}"), false);
                add_item(ID_PAUSE_APP, &format!("Turn off write in {name} for 1 hour"), false);
            }
            sep();
        }
        add_item(ID_OPEN_WRITE, "Open write\tCtrl+Alt+G", false);
        add_item(ID_SHOW_PILL, "Show while writing", cfg.show_pill);
        sep();
        add_item(ID_SETTINGS, "Settings...", false);
        add_item(ID_FEEDBACK, "Give Feedback", false);
        add_item(ID_REPORT, "Report issue", false);
        sep();
        add_item(ID_QUIT, "Quit", false);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(hmenu, TPM_BOTTOMALIGN | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
        let _ = DestroyMenu(hmenu);
    }
}

fn open_url(url: &str) {
    let op = wide("open");
    let target = wide(url);
    unsafe {
        ShellExecuteW(HWND::default(), PCWSTR(op.as_ptr()), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn handle_command(id: usize) {
    match id {
        ID_TOGGLE_APP => {
            if let Some((app_id, _)) = here_app() {
                settings::update(|c| {
                    if c.is_blocked(&app_id) {
                        c.blocked.retain(|b| !b.eq_ignore_ascii_case(&app_id));
                        c.paused_until.retain(|k, _| !k.eq_ignore_ascii_case(&app_id));
                    } else {
                        c.blocked.push(app_id);
                    }
                });
                crate::with_state(|s| s.invalidate());
            }
        }
        ID_PAUSE_APP => {
            if let Some((app_id, _)) = here_app() {
                settings::update(|c| {
                    c.paused_until.insert(app_id, settings::now_secs() + 3600);
                });
                crate::with_state(|s| s.invalidate());
            }
        }
        ID_OPEN_WRITE => {
            crate::log("menu: open write");
            crate::card::open_current();
        }
        ID_SHOW_PILL => {
            settings::update(|c| c.show_pill = !c.show_pill);
        }
        ID_SETTINGS => {
            crate::prefs::open();
        }
        ID_FEEDBACK | ID_REPORT => {
            open_url(ISSUES_URL);
        }
        ID_QUIT => {
            remove();
            unsafe { PostQuitMessage(0); }
        }
        _ => {}
    }
    rebuild();
    crate::prefs::refresh();
}
