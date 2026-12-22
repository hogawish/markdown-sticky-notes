use super::*;
use std::time::Instant;

const DISPLAY_SETTLE: Duration = Duration::from_millis(700);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(300);
const MAX_LAYOUTS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
struct Screen {
    name: String,
    area: cli::Rect,
    primary: bool,
    scale: f64,
}

type Point = (i32, i32);
type Positions = HashMap<String, Point>;

struct Stable {
    screens: Vec<Screen>,
    positions: Positions,
}

struct ReturnNote {
    original: Point,
    displaced: Point,
    parent: Option<String>,
}

struct ReturnLayout {
    screens: Vec<Screen>,
    notes: HashMap<String, ReturnNote>,
}

#[derive(Default)]
struct State {
    stable: Option<Stable>,
    previous: Vec<ReturnLayout>,
    pending: Option<(Vec<Screen>, Instant)>,
    last_sample: Option<Instant>,
    applying: bool,
    reconcile_until: Option<Instant>,
    metrics: Option<[i32; 5]>,
    manual: HashSet<String>,
}

#[derive(Default)]
pub(super) struct Recovery(Mutex<State>);

pub(super) fn is_settling(app: &AppHandle) -> bool {
    let recovery = app.state::<Recovery>();
    let state = recovery.0.lock().unwrap();
    state.pending.is_some() || state.applying || state.metrics.is_some_and(|metrics| metrics != display_metrics())
}

fn display_metrics() -> [i32; 5] {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CMONITORS, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    [SM_CMONITORS, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN]
        .map(|metric| unsafe { GetSystemMetrics(metric) })
}

pub(super) fn ignore_move(window: &tauri::Window, path: &str, point: PhysicalPosition<i32>) -> bool {
    let app = window.app_handle();
    let recovery = app.state::<Recovery>();
    let mut state = recovery.0.lock().unwrap();
    if state.applying { return true; }
    if state.pending.is_none() && state.metrics.is_some_and(|old| old != display_metrics()) {
        // Windows can move notes before the next display polling tick.
        state.pending = Some((Vec::new(), Instant::now()));
        note_panel::cancel_display_gesture(app);
    }
    let settling = state.pending.is_some();
    let continuing_drag = state.manual.contains(path);
    let reconcile = state.reconcile_until.is_some_and(|until| until > Instant::now());
    drop(state);
    if settling && !continuing_drag {
        // Group drag followers never take focus, but their moves are deliberate too.
        let dragging = (follow::drag_in_progress() || follow::primary_button_down()) && {
            let foreground = follow::foreground();
            let is_foreground = window.hwnd().is_ok_and(|hwnd| hwnd.0 as usize == foreground);
            let selected = app.state::<AppState>().drag_group.lock().unwrap().members.clone();
            let group_dragging = follow::drag_in_progress() &&
                selected.iter().any(|label| app.get_webview_window(label)
                    .and_then(|note| note.hwnd().ok()).is_some_and(|hwnd| hwnd.0 as usize == foreground));
            if group_dragging {
                let app_state = app.state::<AppState>();
                let paths: Vec<_> = {
                    let labels = app_state.labels.lock().unwrap();
                    selected.iter().filter_map(|label| labels.get(label).cloned()).collect()
                };
                recovery.0.lock().unwrap().manual.extend(paths);
            }
            is_foreground || (group_dragging && selected.iter().any(|label| label == window.label()))
        };
        if !dragging { return true; }
    }
    // Discard stale notifications from the transition, but keep any fresh
    // user move that matches the native position even during this interval.
    (settling || reconcile) && window.outer_position().is_ok_and(|actual| actual != point)
}

pub(super) fn record_move(app: &AppHandle, path: &str, point: Point, descendants: &[(String, i32, i32)]) {
    let recovery = app.state::<Recovery>();
    let mut state = recovery.0.lock().unwrap();
    let moves = std::iter::once((path, point)).chain(descendants.iter().map(|(path, x, y)| (path.as_str(), (*x, *y))));
    for (path, point) in moves {
        let Some(stable) = state.stable.as_mut() else { continue };
        if stable.positions.insert(path.into(), point) == Some(point) { continue; }
        for layout in &mut state.previous { layout.notes.remove(path); }
        if state.pending.is_some() { state.manual.insert(path.into()); }
    }
}

fn read_screens(app: &AppHandle) -> Option<Vec<Screen>> {
    let primary = app.primary_monitor().ok().flatten().map(|m| *m.position());
    let mut screens: Vec<_> = app.available_monitors().ok()?.iter().map(|m| Screen {
        name: m.name().cloned().unwrap_or_default(),
        area: work_rect(m),
        primary: primary.as_ref() == Some(m.position()),
        scale: m.scale_factor(),
    }).collect();
    screens.sort_by_key(|s| (s.area.x, s.area.y, s.area.w, s.area.h));
    (!screens.is_empty()).then_some(screens)
}

fn positions(cfg: &Config) -> Positions {
    cfg.notes.iter().filter_map(|(path, note)| Some((path.clone(), (note.x?, note.y?)))).collect()
}

fn placement_root(cfg: &Config, open: &HashSet<String>, path: &str) -> Option<String> {
    let mut seen = HashSet::new();
    let mut current = path;
    let mut root = None;
    while seen.insert(current) {
        let parent = cfg.notes.get(current)?.parent_note.as_deref();
        if open.contains(current) {
            root = Some(current.to_owned());
            if parent.is_none_or(|parent| !open.contains(parent)) { break; }
        }
        let Some(parent) = parent else { break };
        current = parent;
    }
    root
}

fn valid_return(cfg: &Config, before: &Positions, path: &str, entry: &ReturnNote) -> bool {
    before.get(path) == Some(&entry.displaced) &&
        cfg.notes.get(path).is_some_and(|note| note.attachment.is_none() && note.parent_note == entry.parent)
}

fn containing_screen(screens: &[Screen], (x, y): Point) -> usize {
    screens.iter().enumerate().min_by_key(|(_, screen)| {
        let r = screen.area;
        let dx = i64::from(x) - i64::from(x.clamp(r.x, r.x.saturating_add(r.w)));
        let dy = i64::from(y) - i64::from(y.clamp(r.y, r.y.saturating_add(r.h)));
        dx.unsigned_abs() + dy.unsigned_abs()
    }).map(|(index, _)| index).unwrap_or_default()
}

fn reachable_title(screens: &[Screen], (x, y): Point) -> Point {
    let clip = |screen: &Screen| {
        let r = screen.area;
        (x.clamp(r.x, r.x.saturating_add(r.w.saturating_sub(72).max(0))),
            y.clamp(r.y, r.y.saturating_add(r.h.saturating_sub(32).max(0))))
    };
    screens.iter().map(clip).min_by_key(|&(px, py)| {
        i64::from(x).abs_diff(i64::from(px)) + i64::from(y).abs_diff(i64::from(py))
    }).unwrap_or((x, y))
}

fn desktop_destinations(
    roots: &Positions, previous: &[Screen], next: &[Screen], remembered: Option<&Positions>,
) -> Positions {
    let fallback = next.iter().find(|s| s.primary).unwrap_or(&next[0]);
    let mut by_screen: HashMap<usize, Vec<(&String, Point)>> = HashMap::new();
    let mut destinations = Positions::new();
    for (path, &xy) in roots {
        if let Some(&saved) = remembered.and_then(|known| known.get(path)) {
            destinations.insert(path.clone(), saved);
        } else {
            by_screen.entry(containing_screen(previous, xy)).or_default().push((path, xy));
        }
    }
    for (index, roots) in by_screen {
        let source = &previous[index];
        let target = next.iter().find(|s| !source.name.is_empty() && s.name == source.name).unwrap_or(fallback);
        let from = source.area;
        let to = target.area;
        if from == to {
            destinations.extend(roots.into_iter().map(|(path, point)| (path.clone(), point)));
            continue;
        }
        let x_bounds = (to.x, to.x.saturating_add(to.w.saturating_sub(72).max(0)));
        let y_bounds = (to.y, to.y.saturating_add(to.h.saturating_sub(32).max(0)));
        let offset = |axis: fn(Point) -> i32, start: i32, (low, high): (i32, i32)| {
            let min = roots.iter().map(|(_, xy)| axis(*xy)).min().unwrap();
            let max = roots.iter().map(|(_, xy)| axis(*xy)).max().unwrap();
            let desired = min.saturating_sub(start).saturating_add(low);
            let room = high.saturating_sub(max.saturating_sub(min)).max(low);
            desired.clamp(low, room).saturating_sub(min)
        };
        let dx = offset(|xy| xy.0, from.x, x_bounds);
        let dy = offset(|xy| xy.1, from.y, y_bounds);
        for (path, (x, y)) in roots {
            // An oversized desktop must still leave each independent title reachable.
            destinations.insert(path.clone(), (
                x.saturating_add(dx).clamp(x_bounds.0, x_bounds.1),
                y.saturating_add(dy).clamp(y_bounds.0, y_bounds.1),
            ));
        }
    }
    destinations
}

fn native_position(hwnd: usize) -> Option<Point> {
    follow::rect(hwnd).map(|rect| (rect.left, rect.top))
}

fn move_window(hwnd: usize, destination: Point) -> Option<Point> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    };
    if native_position(hwnd) != Some(destination) {
        let moved = unsafe {
            SetWindowPos(hwnd as _, std::ptr::null_mut(), destination.0, destination.1, 0, 0,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSIZE | SWP_NOZORDER)
        };
        if moved == 0 {
            eprintln!("Could not recover note position: {}", std::io::Error::last_os_error());
        }
    }
    native_position(hwnd)
}

fn apply(app: &AppHandle, old: &Stable, screens: &[Screen], history: &mut Vec<ReturnLayout>, manual: &HashSet<String>) {
    let st = app.state::<AppState>();
    let labels = st.labels.lock().unwrap().clone();
    let live: HashMap<_, _> = labels.into_iter().filter_map(|(label, path)| {
        let window = app.get_webview_window(&label)?;
        let hwnd = window.hwnd().ok()?.0 as usize;
        Some((path, (window, hwnd)))
    }).collect();
    let open: HashSet<_> = live.keys().cloned().collect();
    let source = st.cfg.lock().unwrap().clone();
    let mut before = positions(&source);
    for (path, xy) in before.iter_mut() {
        if let Some(saved) = old.positions.get(path) { *xy = *saved; }
        if manual.contains(path) {
            if let Some(actual) = live.get(path).and_then(|(_, hwnd)| native_position(*hwnd)) { *xy = actual; }
        }
    }
    let mut families = HashMap::<String, Vec<String>>::new();
    for path in before.keys() {
        if let Some(root) = placement_root(&source, &open, path) {
            families.entry(root).or_default().push(path.clone());
        }
    }
    let desktop: Positions = families.keys().filter_map(|root| {
        (source.notes.get(root)?.attachment.is_none()).then_some((root.clone(), *before.get(root)?))
    }).collect();
    let restorable: HashSet<_> = families.iter().flat_map(|(root, members)| {
        let is_desktop_root = desktop.contains_key(root);
        let open = &open;
        members.iter().filter(move |path| open.contains(*path) && (*path != root || is_desktop_root)).cloned()
    }).collect();
    let mut remembered = if old.screens == screens {
        before.iter().filter(|(path, _)| restorable.contains(*path))
            .map(|(path, &xy)| (path.clone(), xy)).collect::<Positions>()
    } else {
        history.iter().find(|layout| layout.screens == screens)
            .into_iter().flat_map(|layout| layout.notes.iter())
            .filter(|(path, entry)| restorable.contains(*path) && valid_return(&source, &before, path, entry))
            .map(|(path, entry)| (path.clone(), entry.original)).collect()
    };
    for path in manual.iter().filter(|path| restorable.contains(*path)) {
        if let Some(&xy) = before.get(path) { remembered.insert(path.clone(), reachable_title(screens, xy)); }
    }
    let destinations = desktop_destinations(&desktop, &old.screens, screens, Some(&remembered));
    let mut measured = Positions::new();
    for (root, members) in families {
        let Some(&(old_x, old_y)) = before.get(&root) else { continue };
        let hwnd = live[&root].1;
        let position = match destinations.get(&root) {
            Some(&destination) => move_window(hwnd, destination),
            None => native_position(hwnd),
        };
        let Some((x, y)) = position else { continue };
        measured.insert(root.clone(), (x, y));
        for path in members.into_iter().filter(|path| *path != root) {
            let (px, py) = before[&path];
            let translated = (x.saturating_add(px.saturating_sub(old_x)), y.saturating_add(py.saturating_sub(old_y)));
            let destination = if restorable.contains(&path) {
                reachable_title(screens, remembered.get(&path).copied().unwrap_or(translated))
            } else {
                translated
            };
            let position = match live.get(&path) {
                Some((_, hwnd)) => move_window(*hwnd, destination),
                None => Some(destination),
            };
            if let Some(position) = position { measured.insert(path, position); }
        }
    }
    let mut changed = false;
    let mut cfg = st.cfg.lock().unwrap();
    measured.retain(|path, point| {
        let (x, y) = *point;
        let Some(note) = cfg.notes.get_mut(path) else { return false };
        let old = &source.notes[path];
        if note.parent_note != old.parent_note || note.attachment.is_some() != old.attachment.is_some() {
            return false;
        }
        changed |= (note.x, note.y) != (Some(x), Some(y));
        (note.x, note.y) = (Some(x), Some(y));
        true
    });
    drop(cfg);
    if changed { mark_dirty(&st); }
    for window in app.webview_windows().values() {
        if window.label().starts_with("note-") || window.label().starts_with("panel-") || note_shelf::is_shelf(window.label()) {
            if let Err(error) = note_panel::notify_position(window) {
                eprintln!("Could not synchronize display position: {error}");
            }
        }
    }
    for (window, _) in live.values() { let _ = window.emit("sticky-display-layout", ()); }

    history.retain(|layout| layout.screens != old.screens && layout.screens != screens);
    for layout in history.iter_mut() {
        layout.notes.retain(|path, entry| {
            if !restorable.contains(path) || !valid_return(&source, &before, path, entry) { return false; }
            let Some(&actual) = measured.get(path) else { return false };
            entry.displaced = actual;
            true
        });
    }
    if old.screens != screens {
        let notes = restorable.into_iter().filter_map(|path| {
            if manual.contains(&path) { return None; }
            let original = before[&path];
            let displaced = *measured.get(&path)?;
            let parent = source.notes[&path].parent_note.clone();
            (original != displaced).then_some((path, ReturnNote { original, displaced, parent }))
        }).collect();
        history.push(ReturnLayout { screens: old.screens.clone(), notes });
        if history.len() > MAX_LAYOUTS { history.remove(0); }
    }
}

// Called before following attached windows, which would otherwise interpret a
// Windows move during a topology change as the user adjusting an attachment.
pub(super) fn observe(app: &AppHandle, st: &AppState) -> bool {
    let recovery = app.state::<Recovery>();
    let now = Instant::now();
    let Some(screens) = read_screens(app) else {
        let mut state = recovery.0.lock().unwrap();
        if state.stable.is_some() && !state.applying {
            // Display switching can briefly report no monitors. Keep the last
            // geometry until the next usable layout has settled.
            if state.pending.is_none() { note_panel::cancel_display_gesture(app); }
            state.pending = Some((Vec::new(), now));
        }
        return state.pending.is_some() || state.applying;
    };
    let (old, mut history, manual, metrics) = {
        let mut state = recovery.0.lock().unwrap();
        if state.applying { return true; }
        let metrics = display_metrics();
        if state.stable.is_none() {
            state.stable = Some(Stable { screens, positions: positions(&st.cfg.lock().unwrap()) });
            state.last_sample = Some(now);
            state.metrics = Some(metrics);
            return false;
        }
        let unchanged = state.stable.as_ref().is_some_and(|stable| stable.screens == screens);
        if unchanged && state.pending.is_none() {
            state.metrics = Some(metrics);
            if state.last_sample.is_none_or(|last| now.duration_since(last) >= SAMPLE_INTERVAL) {
                state.stable.as_mut().unwrap().positions = positions(&st.cfg.lock().unwrap());
                state.last_sample = Some(now);
            }
            return false;
        }
        match &state.pending {
            Some((candidate, since)) if *candidate == screens => {
                if now.duration_since(*since) < DISPLAY_SETTLE || follow::drag_in_progress() ||
                    (!state.manual.is_empty() && follow::primary_button_down()) { return true; }
            }
            _ => {
                state.pending = Some((screens, now));
                note_panel::cancel_display_gesture(app);
                return true;
            }
        }
        state.applying = true;
        state.pending = None;
        let old = state.stable.take().unwrap();
        (old, std::mem::take(&mut state.previous), std::mem::take(&mut state.manual), metrics)
    };
    let app = app.clone();
    let dispatch = app.clone();
    if dispatch.run_on_main_thread(move || {
        apply(&app, &old, &screens, &mut history, &manual);
        let recovered = positions(&app.state::<AppState>().cfg.lock().unwrap());
        let recovery = app.state::<Recovery>();
        let mut state = recovery.0.lock().unwrap();
        state.previous = history;
        state.stable = Some(Stable { screens, positions: recovered });
        state.metrics = Some(metrics);
        state.applying = false;
        state.reconcile_until = Some(Instant::now() + SAMPLE_INTERVAL);
    }).is_err() {
        recovery.0.lock().unwrap().applying = false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(name: &str, x: i32, w: i32, primary: bool) -> Screen {
        Screen { name: name.into(), area: cli::Rect { x, y: 0, w, h: 900 }, primary, scale: 1.0 }
    }

    #[test]
    fn a_disconnected_monitor_moves_notes_together_and_restores_them_on_return() {
        let wide = [screen("primary", 0, 1400, true), screen("external", 1400, 1400, false)];
        let narrow = [screen("primary", 0, 1100, true)];
        let before = Positions::from([("a".into(), (2190, 100)), ("b".into(), (2480, 186))]);
        let mapped = desktop_destinations(&before, &wide, &narrow, None);
        assert_eq!(mapped["b"].0 - mapped["a"].0, 290);
        assert_eq!(mapped["b"].1 - mapped["a"].1, 86);
        assert!(mapped["b"].0 < narrow[0].area.w);
        assert_eq!(desktop_destinations(&mapped, &narrow, &wide, Some(&before)), before);
    }

    #[test]
    fn changing_monitor_origin_preserves_its_local_coordinates() {
        let previous = [screen("external", -1400, 1400, false), screen("primary", 0, 1400, true)];
        let next = [screen("primary", 0, 1400, true), screen("external", 1400, 1400, false)];
        let before = Positions::from([("a".into(), (-1100, 200)), ("b".into(), (150, 90))]);
        let mapped = desktop_destinations(&before, &previous, &next, None);
        assert_eq!(mapped["a"], (1700, 200));
        assert_eq!(mapped["b"], before["b"]);
    }

    #[test]
    fn an_open_child_with_a_closed_parent_forms_its_own_placement_branch() {
        let mut cfg = Config::default();
        cfg.notes.insert("parent".into(), NoteState::default());
        cfg.notes.insert("child".into(), NoteState { parent_note: Some("parent".into()), ..Default::default() });
        cfg.notes.insert("grandchild".into(), NoteState { parent_note: Some("child".into()), ..Default::default() });
        let open = HashSet::from(["child".into(), "grandchild".into()]);
        assert_eq!(placement_root(&cfg, &open, "child").as_deref(), Some("child"));
        assert_eq!(placement_root(&cfg, &open, "grandchild").as_deref(), Some("child"));
        assert_eq!(cfg.notes["child"].parent_note.as_deref(), Some("parent"));
    }

    #[test]
    fn moving_or_reparenting_a_displaced_note_retires_its_return_position() {
        let mut cfg = Config::default();
        cfg.notes.insert("note".into(), NoteState::default());
        let record = ReturnNote { original: (1900, 200), displaced: (800, 200), parent: None };
        let mut positions = Positions::from([("note".into(), record.displaced)]);
        assert!(valid_return(&cfg, &positions, "note", &record));
        positions.insert("note".into(), (810, 200));
        assert!(!valid_return(&cfg, &positions, "note", &record));
        positions.insert("note".into(), record.displaced);
        cfg.notes.get_mut("note").unwrap().parent_note = Some("parent".into());
        assert!(!valid_return(&cfg, &positions, "note", &record));
    }

    #[test]
    fn a_child_crossing_to_a_removed_monitor_has_a_reachable_title() {
        let remaining = [screen("primary", 0, 1400, true)];
        assert_eq!(reachable_title(&remaining, (1600, 200)), (1328, 200));
        assert_eq!(reachable_title(&remaining, (500, 180)), (500, 180));
    }
}
