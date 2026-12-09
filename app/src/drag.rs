//! Drag-and-drop and screen-clamped positioning shared by the floating status pill and
//! selection button.
//!
//! Both floating buttons live in borderless `NonactivatingPanel` windows so dragging them out of
//! the way never steals focus from the active app. A press that moves less than `THRESHOLD`
//! points acts as a normal click; once the threshold is crossed, the button tracks the pointer
//! and remembers its `(dx, dy)` offset relative to its default anchor until the focused field (or
//! selection) changes.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSScreen};

/// Minimum pointer movement (in points) before a mouse press is treated as a drag instead of a
/// click.
pub const THRESHOLD: f64 = 4.0;

/// `(x, y, width, height)` rectangle in Cocoa screen coordinates (bottom-left origin).
pub type Rect = (f64, f64, f64, f64);

#[derive(Clone, Copy, Debug)]
struct ActiveDrag {
    down_mouse: (f64, f64),
    down_origin: (f64, f64),
    moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragEnd {
    /// Mouse press never crossed `THRESHOLD`: treat as a normal click.
    Clicked,
    /// Mouse press dragged the button to `origin`, leaving `offset` from the anchor.
    Dragged { origin: (f64, f64), offset: (f64, f64) },
    /// `mouseUp:` arrived without an active `mouseDown:`.
    None,
}

/// Pure click-vs-drag and offset-preservation state for a floating button.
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

    /// Clear any remembered drag offset (e.g. when focus moves to a different field or window).
    pub fn reset_offset(&mut self) {
        self.offset = (0.0, 0.0);
        self.last_base = None;
        self.active = None;
    }

    /// Compute the clamped screen origin for a button whose default anchor is `base`, preserving
    /// any user-dragged offset.
    pub fn place(&mut self, base: (f64, f64), size: (f64, f64), screens: &[Rect]) -> (f64, f64) {
        self.last_base = Some(base);
        let desired = (base.0 + self.offset.0, base.1 + self.offset.1);
        clamp_to_screens(desired, size, screens)
    }

    /// Start tracking a mouse press at global Cocoa screen coordinates `mouse` with the panel
    /// currently at `origin`.
    pub fn begin(&mut self, mouse: (f64, f64), origin: (f64, f64)) {
        self.active = Some(ActiveDrag {
            down_mouse: mouse,
            down_origin: origin,
            moved: false,
        });
    }

    /// Update an active drag from `mouseDragged:`. Returns `Some(origin)` once `THRESHOLD` has
    /// been crossed and updates the stored offset relative to `last_base`.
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

    /// Finish a mouse press from `mouseUp:`.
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

/// Default Cocoa screen origin for the floating status pill inside the bottom-right corner of
/// `field` (AX top-left rect), or `None` if the field is too small to anchor inside.
pub fn pill_default_origin(field: Rect, primary_height: f64, size: (f64, f64)) -> Option<(f64, f64)> {
    let (fx, fy, fw, fh) = field;
    if fw < size.0 + 20.0 || fh < size.1 {
        return None;
    }
    let x = fx + fw - size.0 - 18.0;
    let y = primary_height - (fy + fh) + 6.0;
    Some((x, y))
}

/// Default Cocoa screen origin for the selection button just left of the selection's first line
/// (`bounds` in AX top-left coordinates).
pub fn selbtn_default_origin(bounds: Rect, primary_height: f64, size: f64) -> (f64, f64) {
    let (x, y, _, h) = bounds;
    let cx = x - 21.0;
    let cy = primary_height - (y + h / 2.0);
    (cx - size / 2.0, cy - size / 2.0)
}

/// Keep a floating button of `size` inside the visible frame of the screen that contains (or is
/// closest to) its center.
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

/// Visible frames of all connected displays in Cocoa coordinates (excluding menu bar and Dock).
pub fn screen_visible_frames(mtm: MainThreadMarker) -> Vec<Rect> {
    let screens = NSScreen::screens(mtm);
    let mut out = Vec::with_capacity(screens.count());
    for i in 0..screens.count() {
        let v = screens.objectAtIndex(i).visibleFrame();
        out.push((v.origin.x, v.origin.y, v.size.width, v.size.height));
    }
    out
}

/// Whether the primary (left) mouse button is currently pressed.
pub fn left_mouse_down() -> bool {
    (NSEvent::pressedMouseButtons() & 1) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: [Rect; 1] = [(0.0, 0.0, 1920.0, 1055.0)];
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
    fn drag_past_threshold_moves_and_preserves_offset_across_updates_and_window_moves() {
        let mut d = DragState::new();
        let primary_h = 1080.0;
        let field1 = (200.0, 200.0, 600.0, 400.0);
        let base1 = pill_default_origin(field1, primary_h, PILL_SIZE).unwrap();
        let pos1 = d.place(base1, PILL_SIZE, &SCREEN);

        // Drag up 120 pt and left 80 pt to uncover a button at bottom-right.
        d.begin((pos1.0 + 30.0, pos1.1 + 15.0), pos1);
        let moved = d.drag((pos1.0 - 50.0, pos1.1 + 135.0), PILL_SIZE, &SCREEN).unwrap();
        assert_eq!(moved, (pos1.0 - 80.0, pos1.1 + 120.0));
        let end = d.end((pos1.0 - 50.0, pos1.1 + 135.0), PILL_SIZE, &SCREEN);
        assert_eq!(
            end,
            DragEnd::Dragged {
                origin: (pos1.0 - 80.0, pos1.1 + 120.0),
                offset: (-80.0, 120.0),
            }
        );

        // Next tick with same field: stays at dragged spot, does not snap back.
        assert_eq!(d.place(base1, PILL_SIZE, &SCREEN), (pos1.0 - 80.0, pos1.1 + 120.0));

        // Window moves right +100 and down +50 in AX coords (Cocoa y decreases by 50).
        let field2 = (300.0, 250.0, 600.0, 400.0);
        let base2 = pill_default_origin(field2, primary_h, PILL_SIZE).unwrap();
        assert_eq!(
            d.place(base2, PILL_SIZE, &SCREEN),
            (pos1.0 - 80.0 + 100.0, pos1.1 + 120.0 - 50.0)
        );
    }

    #[test]
    fn dragging_out_and_back_to_start_still_counts_as_drag_not_click() {
        let mut d = DragState::new();
        let base = (500.0, 300.0);
        let pos = d.place(base, PILL_SIZE, &SCREEN);

        d.begin((540.0, 320.0), pos);
        assert!(d.drag((560.0, 320.0), PILL_SIZE, &SCREEN).is_some());
        let end = d.end((540.0, 320.0), PILL_SIZE, &SCREEN);
        assert!(matches!(end, DragEnd::Dragged { origin, .. } if origin == base));
    }

    #[test]
    fn reset_offset_returns_to_default_position_for_new_field() {
        let mut d = DragState::new();
        let base1 = (500.0, 300.0);
        d.place(base1, PILL_SIZE, &SCREEN);
        d.begin((540.0, 320.0), base1);
        d.drag((640.0, 420.0), PILL_SIZE, &SCREEN);
        d.end((640.0, 420.0), PILL_SIZE, &SCREEN);
        assert_eq!(d.offset(), (100.0, 100.0));

        d.reset_offset();
        assert_eq!(d.offset(), (0.0, 0.0));
        let base2 = (800.0, 200.0);
        assert_eq!(d.place(base2, PILL_SIZE, &SCREEN), base2);
    }

    #[test]
    fn clamping_keeps_button_on_screen_and_supports_multiple_displays() {
        let screens = [
            (-1920.0, 0.0, 1920.0, 1055.0),
            (0.0, 0.0, 1920.0, 1055.0),
        ];
        // Clamped to right/top edge of primary display.
        assert_eq!(
            clamp_to_screens((2100.0, 1200.0), PILL_SIZE, &screens),
            (1920.0 - 94.0, 1055.0 - 38.0)
        );
        // Dragged onto left display: stays on left display and clamps to its left/bottom edges.
        assert_eq!(
            clamp_to_screens((-2000.0, -50.0), PILL_SIZE, &screens),
            (-1920.0, 0.0)
        );
        // Moving across boundary onto left display is allowed.
        assert_eq!(
            clamp_to_screens((-300.0, 400.0), PILL_SIZE, &screens),
            (-300.0, 400.0)
        );
    }

    #[test]
    fn clamped_window_move_does_not_corrupt_stored_offset() {
        let mut d = DragState::new();
        let base = (1700.0, 900.0);
        let pos = d.place(base, PILL_SIZE, &SCREEN);
        d.begin((pos.0 + 10.0, pos.1 + 10.0), pos);
        d.drag((pos.0 + 10.0, pos.1 + 90.0), PILL_SIZE, &SCREEN);
        d.end((pos.0 + 10.0, pos.1 + 90.0), PILL_SIZE, &SCREEN);
        assert_eq!(d.offset(), (0.0, 80.0));

        // Window moves up so desired y (1000 + 80) exceeds visible top (1055 - 38 = 1017).
        assert_eq!(d.place((1700.0, 1000.0), PILL_SIZE, &SCREEN), (1700.0, 1017.0));
        // Stored offset stays (0.0, 80.0), so moving the window back down restores exact offset.
        assert_eq!(d.offset(), (0.0, 80.0));
        assert_eq!(d.place((1700.0, 700.0), PILL_SIZE, &SCREEN), (1700.0, 780.0));
    }

    #[test]
    fn selbtn_default_origin_and_drag_offset_work() {
        let mut d = DragState::new();
        let base = selbtn_default_origin((200.0, 100.0, 50.0, 20.0), 1080.0, 24.0);
        // cx = 179, cy = 1080 - 110 = 970 -> origin = (167, 958)
        assert_eq!(base, (167.0, 958.0));
        let pos = d.place(base, (24.0, 24.0), &SCREEN);
        assert_eq!(pos, base);

        d.begin((179.0, 970.0), pos);
        let moved = d.drag((179.0, 930.0), (24.0, 24.0), &SCREEN).unwrap();
        assert_eq!(moved, (167.0, 918.0));
        assert_eq!(
            d.end((179.0, 930.0), (24.0, 24.0), &SCREEN),
            DragEnd::Dragged {
                origin: (167.0, 918.0),
                offset: (0.0, -40.0),
            }
        );
        // Scrolling shifts selection down by 30 AX px -> Cocoa y decreases by 30.
        let scrolled = selbtn_default_origin((200.0, 130.0, 50.0, 20.0), 1080.0, 24.0);
        assert_eq!(d.place(scrolled, (24.0, 24.0), &SCREEN), (167.0, 888.0));
    }

    #[test]
    fn exact_threshold_and_stale_drag_and_stray_mouse_up() {
        let mut d = DragState::new();
        // Stray mouseUp without mouseDown does nothing.
        assert_eq!(d.end((100.0, 100.0), PILL_SIZE, &SCREEN), DragEnd::None);

        let base = (500.0, 300.0);
        d.place(base, PILL_SIZE, &SCREEN);

        // Moving exactly THRESHOLD triggers a drag.
        d.begin((540.0, 320.0), base);
        assert_eq!(
            d.drag((540.0 + THRESHOLD, 320.0), PILL_SIZE, &SCREEN),
            Some((500.0 + THRESHOLD, 300.0))
        );
        // Simulate missed mouseUp: cancel_stale_drag clears dragging while keeping offset.
        assert!(d.is_dragging());
        d.cancel_stale_drag();
        assert!(!d.is_dragging());
        assert_eq!(d.offset(), (THRESHOLD, 0.0));
        assert_eq!(d.place(base, PILL_SIZE, &SCREEN), (500.0 + THRESHOLD, 300.0));
    }

    #[test]
    fn auto_expanding_field_keeps_dragged_offset_from_bottom_right() {
        let mut d = DragState::new();
        let primary_h = 1080.0;
        let field_before = (200.0, 400.0, 600.0, 120.0);
        let base_before = pill_default_origin(field_before, primary_h, PILL_SIZE).unwrap();
        let pos = d.place(base_before, PILL_SIZE, &SCREEN);

        // Drag pill 90 pt above the bottom-right Send button.
        d.begin((pos.0 + 20.0, pos.1 + 10.0), pos);
        d.drag((pos.0 + 20.0, pos.1 + 100.0), PILL_SIZE, &SCREEN);
        d.end((pos.0 + 20.0, pos.1 + 100.0), PILL_SIZE, &SCREEN);
        assert_eq!(d.offset(), (0.0, 90.0));

        // Composer grows 40 pt taller downward while typing: bottom-right moves down 40 pt,
        // and the pill follows while staying 90 pt clear of the bottom-right corner.
        let field_after = (200.0, 400.0, 600.0, 160.0);
        let base_after = pill_default_origin(field_after, primary_h, PILL_SIZE).unwrap();
        assert_eq!(base_after, (base_before.0, base_before.1 - 40.0));
        assert_eq!(d.place(base_after, PILL_SIZE, &SCREEN), (base_after.0, base_after.1 + 90.0));
    }
}
