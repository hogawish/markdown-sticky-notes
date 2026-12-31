use tauri::{PhysicalPosition, WebviewWindow};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::{EnumWindows, GetPropW, SetPropW},
};

use super::follow::{self, Rect};

// A window-local marker can be read across BKSF processes without inspecting note content.
const NOTE_WINDOW: *const u16 = windows_sys::w!("MarkdownStickyNotes.NoteWindow");

pub(super) fn mark_note(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        unsafe { SetPropW(hwnd.0 as HWND, NOTE_WINDOW, std::ptr::dangling_mut()); }
    }
}

pub(super) fn avoid_open_notes(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else { return };
    let Some(desired) = follow::rect(hwnd.0 as usize) else { return };
    let Ok(Some(monitor)) = window.current_monitor() else { return };
    let work = monitor.work_area();
    let area = Rect {
        left: work.position.x,
        top: work.position.y,
        right: work.position.x + work.size.width as i32,
        bottom: work.position.y + work.size.height as i32,
    };

    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
        if unsafe { !GetPropW(hwnd, NOTE_WINDOW).is_null() }
            && follow::available(hwnd as usize) && !follow::parked(hwnd as usize)
            && let Some(rect) = follow::rect(hwnd as usize)
        {
            unsafe { &mut *(data as *mut Vec<Rect>) }.push(rect);
        }
        1
    }

    // The card is still hidden, so this snapshot excludes its own window.
    let mut occupied: Vec<Rect> = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut occupied as *mut _ as LPARAM); }
    let step = (36.0 * monitor.scale_factor()).round() as i32;
    let placed = choose_position(desired, area, &occupied, step.max(1));
    if placed != desired {
        let _ = window.set_position(PhysicalPosition::new(placed.left, placed.top));
    }
}

fn overlap(a: Rect, b: Rect) -> i64 {
    let width = a.right.min(b.right) - a.left.max(b.left);
    let height = a.bottom.min(b.bottom) - a.top.max(b.top);
    i64::from(width.max(0)) * i64::from(height.max(0))
}

fn choose_position(desired: Rect, area: Rect, occupied: &[Rect], step: i32) -> Rect {
    let width = desired.right - desired.left;
    let height = desired.bottom - desired.top;
    let at = |x: i32, y: i32| {
        let left = x.clamp(area.left, (area.right - width).max(area.left));
        let top = y.clamp(area.top, (area.bottom - height).max(area.top));
        Rect { left, top, right: left + width, bottom: top + height }
    };
    let base = at(desired.left, desired.top);
    if occupied.iter().all(|&other| overlap(base, other) == 0) {
        return base;
    }

    let score = |candidate: Rect, radius| {
        let (covered_titles, obscures_note) = occupied.iter().fold((0, false), |(titles, obscured), &other| {
            let title = Rect { bottom: (other.top + step).min(other.bottom), ..other };
            (titles + overlap(candidate, title), obscured || overlap(candidate, other) != 0)
        });
        // Prefer keeping existing title bars usable, then an entirely clear spot,
        // then a small offset even if the bodies still overlap.
        (covered_titles, obscures_note, candidate == base, radius)
    };
    let mut best = base;
    let mut best_score = score(base, 0);
    let directions = [(-1, 1), (0, 1), (1, 1), (-1, 0), (1, 0), (-1, -1), (0, -1), (1, -1)];
    for radius in 1..=4 {
        for (dx, dy) in directions {
            let candidate = at(base.left + dx * step * radius, base.top + dy * step * radius);
            let candidate_score = score(candidate, radius);
            if candidate_score < best_score {
                (best, best_score) = (candidate, candidate_score);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    #[test]
    fn keeps_an_unobstructed_position() {
        let area = rect(0, 0, 1200, 800);
        let desired = rect(800, 60, 1150, 380);
        assert_eq!(choose_position(desired, area, &[rect(20, 60, 350, 380)], 36), desired);
    }

    #[test]
    fn cascades_cards_and_keeps_previous_title_bars_clear() {
        let area = rect(0, 0, 1200, 800);
        let first = rect(800, 60, 1150, 380);
        let second = choose_position(first, area, &[first], 36);
        let third = choose_position(first, area, &[first, second], 36);
        assert_eq!(second, rect(764, 96, 1114, 416));
        assert_eq!(third, rect(728, 132, 1078, 452));
    }

    #[test]
    fn fits_a_second_card_on_a_monitor_with_negative_coordinates() {
        let area = rect(-960, -640, 0, 0);
        let desired = rect(-330, -325, 100, -5);
        let first = choose_position(desired, area, &[], 36);
        let second = choose_position(desired, area, &[first], 36);
        assert_ne!(second, first);
        assert!(second.left >= area.left && second.right <= area.right);
        assert!(second.top >= area.top && second.bottom <= area.bottom);
    }
}
