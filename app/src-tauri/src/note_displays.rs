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

#[derive(Default)]
struct State {
    stable: Option<Stable>,
    previous: Vec<Stable>,
    pending: Option<(Vec<Screen>, Instant)>,
    last_sample: Option<Instant>,
    applying: bool,
    ignore_moves_until: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Recovery(Mutex<State>);

pub(super) fn in_transition(app: &AppHandle) -> bool {
    let recovery = app.state::<Recovery>();
    let state = recovery.0.lock().unwrap();
    state.pending.is_some() || state.applying ||
        state.ignore_moves_until.is_some_and(|until| until > Instant::now())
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

fn containing_screen(screens: &[Screen], (x, y): Point) -> usize {
    screens.iter().enumerate().min_by_key(|(_, screen)| {
        let r = screen.area;
        let dx = i64::from(x) - i64::from(x.clamp(r.x, r.x.saturating_add(r.w)));
        let dy = i64::from(y) - i64::from(y.clamp(r.y, r.y.saturating_add(r.h)));
        dx.unsigned_abs() + dy.unsigned_abs()
    }).map(|(index, _)| index).unwrap_or_default()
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

fn apply(app: &AppHandle, old: &Stable, screens: &[Screen], remembered: Option<&Positions>) {
    let st = app.state::<AppState>();
    let labels = st.labels.lock().unwrap().clone();
    let (moves, changed) = {
        let mut cfg = st.cfg.lock().unwrap();
        let mut current = positions(&cfg);
        // Keep notes opened or created after the last sample as well.
        for (path, xy) in &old.positions {
            if current.contains_key(path) { current.insert(path.clone(), *xy); }
        }
        let mut families = HashMap::<String, Vec<String>>::new();
        for path in labels.values() {
            let root = note_parent::root(&cfg, path).unwrap_or_else(|| path.clone());
            families.entry(root).or_default();
        }
        for path in current.keys() {
            let root = note_parent::root(&cfg, path).unwrap_or_else(|| path.clone());
            if let Some(family) = families.get_mut(&root) { family.push(path.clone()); }
        }
        let mut unattached = Positions::new();
        let mut roots = Positions::new();
        for root in families.keys() {
            let Some(&xy) = current.get(root) else { continue };
            if cfg.notes.get(root).is_some_and(|note| note.attachment.is_some()) {
                if let Some(window) = app.get_webview_window(&label_for(root)) {
                    if let Ok(position) = window.outer_position() {
                        roots.insert(root.clone(), (position.x, position.y));
                    }
                }
            } else {
                unattached.insert(root.clone(), xy);
            }
        }
        roots.extend(desktop_destinations(&unattached, &old.screens, screens, remembered));
        let mut moves = Positions::new();
        let mut changed = false;
        for (root, members) in families {
            let Some(&(x, y)) = roots.get(&root) else { continue };
            let (old_x, old_y) = current[&root];
            for path in members {
                let (px, py) = current[&path];
                let destination = (x.saturating_add(px.saturating_sub(old_x)), y.saturating_add(py.saturating_sub(old_y)));
                let note = cfg.notes.get_mut(&path).unwrap();
                changed |= (note.x, note.y) != (Some(destination.0), Some(destination.1));
                (note.x, note.y) = (Some(destination.0), Some(destination.1));
                moves.insert(path, destination);
            }
        }
        (moves, changed)
    };
    if changed { mark_dirty(&st); }
    for (label, path) in labels {
        let Some(&(x, y)) = moves.get(&path) else { continue };
        if let Some(window) = app.get_webview_window(&label) {
            if !window.outer_position().is_ok_and(|p| (p.x, p.y) == (x, y)) {
                let _ = window.set_position(PhysicalPosition::new(x, y));
            }
            let _ = window.emit("sticky-display-layout", ());
        }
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
            state.pending = Some((Vec::new(), now));
        }
        return state.pending.is_some() || state.applying;
    };
    let (old, remembered) = {
        let mut state = recovery.0.lock().unwrap();
        if state.applying || state.ignore_moves_until.is_some_and(|until| until > now) { return true; }
        if state.stable.is_none() {
            state.stable = Some(Stable { screens, positions: positions(&st.cfg.lock().unwrap()) });
            state.last_sample = Some(now);
            return false;
        }
        let unchanged = state.stable.as_ref().is_some_and(|stable| stable.screens == screens);
        if unchanged && state.pending.is_none() {
            if state.last_sample.is_none_or(|last| now.duration_since(last) >= SAMPLE_INTERVAL) {
                state.stable.as_mut().unwrap().positions = positions(&st.cfg.lock().unwrap());
                state.last_sample = Some(now);
            }
            return false;
        }
        match &state.pending {
            Some((candidate, since)) if *candidate == screens => {
                if now.duration_since(*since) < DISPLAY_SETTLE { return true; }
            }
            _ => {
                state.pending = Some((screens, now));
                return true;
            }
        }
        state.applying = true;
        state.pending = None;
        let old = state.stable.take().unwrap();
        let remembered = if old.screens == screens {
            Some(old.positions.clone())
        } else {
            state.previous.iter().rev().find(|layout| layout.screens == screens).map(|layout| layout.positions.clone())
        };
        (old, remembered)
    };
    let app = app.clone();
    let dispatch = app.clone();
    if dispatch.run_on_main_thread(move || {
        apply(&app, &old, &screens, remembered.as_ref());
        let recovered = positions(&app.state::<AppState>().cfg.lock().unwrap());
        let recovery = app.state::<Recovery>();
        let mut state = recovery.0.lock().unwrap();
        state.previous.retain(|layout| layout.screens != old.screens);
        state.previous.push(old);
        if state.previous.len() > MAX_LAYOUTS { state.previous.remove(0); }
        state.stable = Some(Stable { screens, positions: recovered });
        state.applying = false;
        state.ignore_moves_until = Some(Instant::now() + SAMPLE_INTERVAL);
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
}
