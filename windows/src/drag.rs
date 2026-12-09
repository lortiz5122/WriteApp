//! Drag-and-drop and screen-clamped positioning shared by the floating status pill and
//! selection button on Windows (top-left virtual screen coordinates, matching Win32/UIA).

use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};

/// Minimum pointer movement (in pixels) before a mouse press is treated as a drag instead of a click.
pub const THRESHOLD: f64 = 4.0;

/// `(x, y, width, height)` rectangle in Win32 virtual screen coordinates (top-left origin).
pub type Rect = (f64, f64, f64, f64);

#[derive(Clone, Copy, Debug)]
struct ActiveDrag {
    down_mouse: (f64, f64),
    down_origin: (f64, f64),
    moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragEnd {
    Clicked,
    Dragged { origin: (f64, f64), offset: (f64, f64) },
    None,
}

#[derive(Clone, Debug, Default)]
pub struct DragState {
    offset: (f64, f64),
    last_base: Option<(f64, f64)>,
    active: Option<ActiveDrag>,
}

impl DragState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn offset(&self) -> (f64, f64) {
        self.offset
    }

    pub fn is_dragging(&self) -> bool {
        self.active.is_some()
    }

    pub fn cancel_stale_drag(&mut self) {
        self.active = None;
    }

    pub fn reset_offset(&mut self) {
        self.offset = (0.0, 0.0);
        self.last_base = None;
        self.active = None;
    }

    pub fn place(&mut self, base: (f64, f64), size: (f64, f64), screens: &[Rect]) -> (f64, f64) {
        self.last_base = Some(base);
        let desired = (base.0 + self.offset.0, base.1 + self.offset.1);
        clamp_to_screens(desired, size, screens)
    }

    pub fn begin(&mut self, mouse: (f64, f64), origin: (f64, f64)) {
        self.active = Some(ActiveDrag {
            down_mouse: mouse,
            down_origin: origin,
            moved: false,
        });
    }

    pub fn drag(&mut self, mouse: (f64, f64), size: (f64, f64), screens: &[Rect]) -> Option<(f64, f64)> {
        let active = self.active.as_mut()?;
        let dx = mouse.0 - active.down_mouse.0;
        let dy = mouse.1 - active.down_mouse.1;
        if !active.moved && dx.hypot(dy) < THRESHOLD {
            return None;
        }
        active.moved = true;
        let desired = (active.down_origin.0 + dx, active.down_origin.1 + dy);
        let clamped = clamp_to_screens(desired, size, screens);
        if let Some(base) = self.last_base {
            self.offset = (clamped.0 - base.0, clamped.1 - base.1);
        }
        Some(clamped)
    }

    pub fn end(&mut self, mouse: (f64, f64), size: (f64, f64), screens: &[Rect]) -> DragEnd {
        let Some(active) = self.active.take() else {
            return DragEnd::None;
        };
        let dx = mouse.0 - active.down_mouse.0;
        let dy = mouse.1 - active.down_mouse.1;
        if !active.moved && dx.hypot(dy) < THRESHOLD {
            return DragEnd::Clicked;
        }
        let desired = (active.down_origin.0 + dx, active.down_origin.1 + dy);
        let clamped = clamp_to_screens(desired, size, screens);
        if let Some(base) = self.last_base {
            self.offset = (clamped.0 - base.0, clamped.1 - base.1);
        }
        DragEnd::Dragged {
            origin: clamped,
            offset: self.offset,
        }
    }
}

/// Default Win32 top-left screen origin for the floating status pill inside the bottom-right corner of `field`.
pub fn pill_default_origin(field: Rect, size: (f64, f64)) -> Option<(f64, f64)> {
    let (fx, fy, fw, fh) = field;
    if fw < size.0 + 20.0 || fh < size.1 {
        return None;
    }
    let x = fx + fw - size.0 - 18.0;
    let y = fy + fh - size.1 - 6.0;
    Some((x, y))
}

/// Default Win32 top-left screen origin for the selection button just left of the selection's first line.
pub fn selbtn_default_origin(bounds: Rect, size: f64) -> (f64, f64) {
    let (x, y, _, h) = bounds;
    let cx = x - 21.0;
    let cy = y + h / 2.0;
    (cx - size / 2.0, cy - size / 2.0)
}

pub fn clamp_to_screens(origin: (f64, f64), size: (f64, f64), screens: &[Rect]) -> (f64, f64) {
    if screens.is_empty() {
        return origin;
    }
    let cx = origin.0 + size.0 / 2.0;
    let cy = origin.1 + size.1 / 2.0;

    let screen = screens
        .iter()
        .copied()
        .find(|&(vx, vy, vw, vh)| cx >= vx && cx <= vx + vw && cy >= vy && cy <= vy + vh)
        .unwrap_or_else(|| {
            screens
                .iter()
                .copied()
                .min_by(|a, b| {
                    dist_sq_to_rect(cx, cy, *a)
                        .partial_cmp(&dist_sq_to_rect(cx, cy, *b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap()
        });

    let (vx, vy, vw, vh) = screen;
    let max_x = (vx + vw - size.0).max(vx);
    let max_y = (vy + vh - size.1).max(vy);
    (origin.0.clamp(vx, max_x), origin.1.clamp(vy, max_y))
}

fn dist_sq_to_rect(px: f64, py: f64, (vx, vy, vw, vh): Rect) -> f64 {
    let clamped_x = px.clamp(vx, vx + vw);
    let clamped_y = py.clamp(vy, vy + vh);
    let dx = px - clamped_x;
    let dy = py - clamped_y;
    dx * dx + dy * dy
}

/// Work areas (excluding taskbar) of all connected displays in Win32 screen coordinates.
pub fn screen_visible_frames() -> Vec<Rect> {
    unsafe extern "system" fn cb(hmon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<Rect>) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            let r = mi.rcWork;
            out.push((
                r.left as f64,
                r.top as f64,
                (r.right - r.left) as f64,
                (r.bottom - r.top) as f64,
            ));
        }
        BOOL(1)
    }
    let mut out: Vec<Rect> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut out as *mut Vec<Rect> as isize),
        );
    }
    out
}

pub fn left_mouse_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: [Rect; 1] = [(0.0, 0.0, 1920.0, 1040.0)];
    const PILL_SIZE: (f64, f64) = (94.0, 38.0);

    #[test]
    fn small_press_under_threshold_is_a_click() {
        let mut d = DragState::new();
        let base = (500.0, 300.0);
        let pos = d.place(base, PILL_SIZE, &SCREEN);
        assert_eq!(pos, base);
        d.begin((540.0, 320.0), pos);
        assert!(d.is_dragging());
        assert_eq!(d.drag((542.0, 321.5), PILL_SIZE, &SCREEN), None);
        assert_eq!(d.end((542.0, 321.5), PILL_SIZE, &SCREEN), DragEnd::Clicked);
        assert!(!d.is_dragging());
        assert_eq!(d.offset(), (0.0, 0.0));
    }

    #[test]
    fn drag_past_threshold_preserves_offset_and_clamps() {
        let mut d = DragState::new();
        let field1 = (200.0, 200.0, 600.0, 400.0);
        let base1 = pill_default_origin(field1, PILL_SIZE).unwrap();
        let pos1 = d.place(base1, PILL_SIZE, &SCREEN);
        d.begin((pos1.0 + 30.0, pos1.1 + 15.0), pos1);
        let moved = d.drag((pos1.0 - 50.0, pos1.1 - 85.0), PILL_SIZE, &SCREEN).unwrap();
        assert_eq!(moved, (pos1.0 - 80.0, pos1.1 - 100.0));
        assert!(matches!(d.end((pos1.0 - 50.0, pos1.1 - 85.0), PILL_SIZE, &SCREEN), DragEnd::Dragged { .. }));
        assert_eq!(d.offset(), (-80.0, -100.0));

        let field2 = (300.0, 250.0, 600.0, 400.0);
        let base2 = pill_default_origin(field2, PILL_SIZE).unwrap();
        assert_eq!(d.place(base2, PILL_SIZE, &SCREEN), (pos1.0 - 80.0 + 100.0, pos1.1 - 100.0 + 50.0));
    }
}
