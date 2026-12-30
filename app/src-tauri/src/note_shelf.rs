use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::mpsc;
use std::time::Instant;
use tauri::menu::{CheckMenuItem, Submenu};
use tauri_plugin_dialog::DialogExt;

const PREFIX: &str = "minimized-notes-";
const RESTORE_MENU: &str = "restore-minimized:";
const CHANGED: &str = "sticky-minimized-shelf";
const LAYOUT_MENU: &str = "shelf-layout:";

pub(super) fn is_shelf(label: &str) -> bool { label.starts_with(PREFIX) }

#[derive(Clone)]
struct Screen {
    label: String,
    key: String,
    work: cli::Rect,
    scale: f64,
}

impl Screen {
    fn from_monitor(monitor: &tauri::Monitor) -> Self {
        let label = format!("{PREFIX}{}-{}", monitor.position().x, monitor.position().y);
        Self {
            key: monitor.name().filter(|name| !name.is_empty()).cloned().unwrap_or_else(|| label.clone()),
            label,
            work: work_rect(monitor),
            scale: monitor.scale_factor(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct SavedChip {
    monitor: String,
    order: u64,
    title: String,
    color: String,
}

#[derive(Clone, Serialize)]
pub(super) struct Chip {
    label: String,
    title: String,
    color: String,
}

struct MinimizedNote {
    screen: Screen,
    chip: Chip,
    order: u64,
}

// Session-only UI state. The note window and its saved geometry stay intact.
#[derive(Default)]
pub(super) struct Shelf {
    notes: Mutex<Vec<MinimizedNote>>,
    batch: Mutex<Option<MinimizeBatch>>,
    next_batch: AtomicU32,
    next_order: AtomicU64,
    revision: AtomicU32,
    starting: AtomicBool,
}

struct MinimizeBatch {
    id: u32,
    pending: HashSet<String>,
    events: mpsc::Sender<(bool, String)>,
}

impl Shelf {
    pub(super) fn new(cfg: &Config) -> Self {
        let next = cfg.notes.values().filter_map(|note| note.minimized.as_ref())
            .map(|chip| chip.order).max().map_or(0, |order| order.saturating_add(1));
        Self {
            next_order: AtomicU64::new(next),
            starting: AtomicBool::new(true),
            ..Self::default()
        }
    }

    fn record(&self, id: u32, label: &str, ok: bool, title: String) {
        let mut batch = self.batch.lock().unwrap();
        let Some(batch) = batch.as_mut().filter(|batch| batch.id == id) else { return };
        if batch.pending.remove(label) {
            let _ = batch.events.send((ok, title));
        }
    }
}

fn chips(app: &AppHandle, label: &str) -> Vec<Chip> {
    app.state::<Shelf>().notes.lock().unwrap().iter()
        .filter(|note| note.screen.label == label)
        .map(|note| note.chip.clone())
        .collect()
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Edge {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChipSize {
    ExtraSmall,
    Small,
    #[default]
    Normal,
    Large,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Appearance {
    edge: Edge,
    size: ChipSize,
    stacked: bool,
}

#[derive(Clone, Serialize)]
pub(super) struct Layout {
    vertical: bool,
    stacked: bool,
    chip_width: usize,
    chip_height: usize,
    step: usize,
    font_size: usize,
}

impl Appearance {
    fn layout(self) -> Layout {
        let vertical = matches!(self.edge, Edge::Left | Edge::Right);
        let (chip_width, chip_height, font_size, title_height) = match self.size {
            ChipSize::ExtraSmall => (84, 20, 10, 15),
            ChipSize::Small => (120, 26, 11, 19),
            ChipSize::Normal => (160, 30, 12, 21),
            ChipSize::Large => (212, 38, 14, 24),
        };
        let step = match (vertical, self.stacked) {
            (false, false) => chip_width + 4,
            (true, false) => chip_height + 4,
            (false, true) => chip_width / 2,
            (true, true) => title_height,
        };
        Layout { vertical, stacked: self.stacked, chip_width, chip_height, step, font_size }
    }
}

impl Layout {
    fn bounds(&self, screen: &Screen, edge: Edge, count: usize) -> (PhysicalSize<u32>, (i32, i32)) {
        let px = |value: usize| (value as f64 * screen.scale).round() as i32;
        let gap = px(8);
        let additional = count.saturating_sub(1).saturating_mul(self.step);
        let (width, height) = if self.vertical {
            (self.chip_width + 8, (self.chip_height + 8).saturating_add(additional))
        } else {
            ((self.chip_width + 8).saturating_add(additional), self.chip_height + 8)
        };
        let work = &screen.work;
        let width = px(width).min((work.w - gap * 2).max(1));
        let height = px(height).min((work.h - gap * 2).max(1));
        let x = work.x + if edge == Edge::Right { work.w - width - gap } else { gap };
        let y = work.y + if edge == Edge::Bottom { work.h - height - gap } else { gap };
        (PhysicalSize::new(width as u32, height as u32), (x, y))
    }
}

fn current_screen(app: &AppHandle, label: &str) -> Option<Screen> {
    app.state::<Shelf>().notes.lock().unwrap().iter()
        .find(|note| note.screen.label == label)
        .map(|note| note.screen.clone())
}

fn appearance(app: &AppHandle, screen: &Screen) -> Appearance {
    app.state::<AppState>().cfg.lock().unwrap().minimized_shelves
        .get(&screen.key).copied().unwrap_or_default()
}

#[derive(Clone, Serialize)]
pub(super) struct Snapshot {
    revision: u32,
    layout: Layout,
    chips: Vec<Chip>,
}

fn refresh(app: &AppHandle, screen: &Screen) -> Result<(), String> {
    let Some(window) = app.get_webview_window(&screen.label) else { return Ok(()) };
    let chips = chips(app, &screen.label);
    let native = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
    let appearance = appearance(app, screen);
    let layout = appearance.layout();
    if chips.is_empty() {
        follow::hide(native);
    } else {
        let (size, position) = layout.bounds(screen, appearance.edge, chips.len());
        window.set_size(size).map_err(|e| e.to_string())?;
        follow::place_feedback(native, position);
    }
    let revision = app.state::<Shelf>().revision.fetch_add(1, Ordering::Relaxed) + 1;
    app.emit_to(&screen.label, CHANGED, Snapshot { revision, layout, chips })
        .map_err(|error| error.to_string())
}

pub(super) fn remove(app: &AppHandle, label: &str) {
    let shelf = app.state::<Shelf>();
    let screen = {
        let mut notes = shelf.notes.lock().unwrap();
        notes.iter().position(|note| note.chip.label == label)
            .map(|index| notes.remove(index).screen)
    };
    if let Some(screen) = screen {
        let app = app.clone();
        let dispatcher = app.clone();
        let _ = dispatcher.run_on_main_thread(move || {
            if let Err(error) = refresh(&app, &screen) { eprintln!("Could not update minimized notes: {error}"); }
        });
    }
}

fn publish(app: &AppHandle, screen: &Screen) -> Result<(), String> {
    if app.get_webview_window(&screen.label).is_none() {
        let panel_app = app.clone();
        let panel_source = screen.label.clone();
        WebviewWindowBuilder::new(app, &screen.label, WebviewUrl::App("minimized-notes.html".into()))
            .on_new_window(move |url, features| note_panel::build(&panel_app, &panel_source, url, features))
            .title("最小化した付箋")
            .inner_size(172.0, 38.0)
            .decorations(false).resizable(false).transparent(true).shadow(false)
            .skip_taskbar(true).always_on_top(true).visible(false).focused(false)
            .build().map_err(|e| e.to_string())?;
    }
    refresh(app, screen)
}

fn park(app: &AppHandle, window: &WebviewWindow, screen: Screen, saved: &SavedChip, defer: bool) -> Result<(), String> {
    let shelf = app.state::<Shelf>();
    let mut notes = shelf.notes.lock().unwrap();
    if notes.iter().any(|note| note.chip.label == window.label()) { return Ok(()); }
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
    follow::park_note(hwnd)?;
    let index = notes.partition_point(|note| note.order <= saved.order);
    let chip = Chip { label: window.label().into(), title: saved.title.clone(), color: saved.color.clone() };
    notes.insert(index, MinimizedNote { screen: screen.clone(), chip, order: saved.order });
    drop(notes);
    if !defer {
        if let Err(error) = publish(app, &screen) {
            follow::restore_parked_note(hwnd);
            remove(app, window.label());
            return Err(error);
        }
    }
    forget_drag_member(app, &app.state::<AppState>(), window.label());
    follow::wake();
    Ok(())
}

pub(super) fn restore_on_startup(window: &WebviewWindow, path: &str) -> Result<(), String> {
    let app = window.app_handle().clone();
    let window = window.clone();
    let path = path.to_owned();
    let dispatcher = app.clone();
    dispatcher.run_on_main_thread(move || {
        let state = app.state::<AppState>();
        if state.quit_requested.load(Ordering::SeqCst) || app.get_webview_window(window.label()).is_none() { return; }
        let saved = state.cfg.lock().unwrap().notes.get(&path)
            .filter(|note| note.open).and_then(|note| note.minimized.clone());
        let Some(saved) = saved else { return };
        let result = (|| {
            let screen = app.available_monitors().map_err(|e| e.to_string())?.iter()
                .map(Screen::from_monitor).find(|screen| screen.key == saved.monitor);
            let screen = match screen {
                Some(screen) => screen,
                None => app.primary_monitor().map_err(|e| e.to_string())?.as_ref()
                    .map(Screen::from_monitor).ok_or("表示できるモニターがありません")?,
            };
            let defer = app.state::<Shelf>().starting.load(Ordering::Relaxed);
            park(&app, &window, screen, &saved, defer)
        })();
        if let Err(error) = result {
            eprintln!("Could not restore note to the minimized shelf: {error}");
            if window.show().is_ok() {
                clear_saved(&state, &path);
            }
        }
    }).map_err(|error| error.to_string())
}

pub(super) fn finish_startup(app: &AppHandle) -> Result<(), String> {
    let app = app.clone();
    let dispatcher = app.clone();
    // This runs after the queued initial restore calls. Keep the new shelf
    // WebView hidden/uncreated until it can read the complete initial list.
    dispatcher.run_on_main_thread(move || {
        let shelf = app.state::<Shelf>();
        shelf.starting.store(false, Ordering::Relaxed);
        let screens: HashMap<_, _> = shelf.notes.lock().unwrap().iter()
            .map(|note| (note.screen.label.clone(), note.screen.clone())).collect();
        for screen in screens.into_values() {
            if let Err(error) = publish(&app, &screen) {
                eprintln!("Could not show restored minimized notes: {error}");
                for chip in chips(&app, &screen.label) {
                    let Some(window) = app.get_webview_window(&chip.label) else { continue };
                    let Ok(hwnd) = window.hwnd() else { continue };
                    if follow::restore_parked_note(hwnd.0 as usize) {
                        let state = app.state::<AppState>();
                        if let Ok(path) = path_of_window(&state, &window) { clear_saved(&state, &path); }
                        remove(&app, window.label());
                    }
                }
            }
        }
    }).map_err(|error| error.to_string())
}

pub(super) fn clear_saved(state: &AppState, path: &str) {
    let mut cfg = state.cfg.lock().unwrap();
    if let Some(note) = cfg.notes.get_mut(path) {
        if note.minimized.take().is_some() {
            mark_dirty(state);
        }
    }
}

#[tauri::command]
pub(super) async fn minimize_note(window: WebviewWindow, title: String, color: String) -> Result<(), String> {
    let app = window.app_handle().clone();
    let path = path_of_window(&app.state::<AppState>(), &window)?;
    let monitor = window.current_monitor().map_err(|e| e.to_string())?
        .ok_or("付箋のあるモニターを取得できません")?;
    let screen = Screen::from_monitor(&monitor);

    // Serialize the native visibility update with the shelf entry and saved order.
    let dispatcher = app.clone();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    dispatcher.run_on_main_thread(move || {
        let result = (|| {
            let state = app.state::<AppState>();
            if state.quit_requested.load(Ordering::SeqCst) { return Err("付箋ツールを終了しています".into()); }
            let shelf = app.state::<Shelf>();
            if shelf.notes.lock().unwrap().iter().any(|note| note.chip.label == window.label()) {
                return Ok(());
            }
            let saved = SavedChip {
                monitor: screen.key.clone(),
                order: shelf.next_order.fetch_add(1, Ordering::Relaxed),
                title: title.chars().take(256).collect(),
                color: if is_hex_color(&color) { color } else { "#fff3a3".into() },
            };
            park(&app, &window, screen, &saved, false)?;
            state.cfg.lock().unwrap().notes.entry(path).or_default().minimized = Some(saved);
            mark_dirty(&state);
            Ok(())
        })();
        let _ = send.send(result);
    }).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || receive.recv().map_err(|e| e.to_string())?)
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) fn minimized_notes(window: WebviewWindow) -> Result<Vec<Chip>, String> {
    if !is_shelf(window.label()) { return Err("最小化した付箋の画面から操作してください".into()); }
    Ok(chips(window.app_handle(), window.label()))
}

fn restore_note(app: &AppHandle, label: &str, focus: bool) -> Result<WebviewWindow, String> {
    let note = app.get_webview_window(label).ok_or("付箋が見つかりません")?;
    let state = app.state::<AppState>();
    let path = path_of_window(&state, &note)?;
    open_window(app, Path::new(&path), focus)?;
    if let Err(error) = promote_note_window(&note, &state, &path) {
        eprintln!("Could not raise restored note: {error}");
    }
    Ok(note)
}

#[tauri::command]
pub(super) async fn restore_minimized_note(window: WebviewWindow, label: String) -> Result<(), String> {
    let app = window.app_handle();
    if !minimized_notes(window.clone())?.iter().any(|chip| chip.label == label) {
        return Err("付箋が見つかりません".into());
    }
    restore_note(app, &label, true).map(|_| ())
}

#[tauri::command]
pub(super) fn minimized_shelf_snapshot(window: WebviewWindow) -> Result<Snapshot, String> {
    if !is_shelf(window.label()) { return Err("最小化した付箋の画面から操作してください".into()); }
    let app = window.app_handle();
    let revision = app.state::<Shelf>().revision.load(Ordering::Relaxed);
    let layout = current_screen(app, window.label())
        .map(|screen| appearance(app, &screen)).unwrap_or_default().layout();
    Ok(Snapshot { revision, layout, chips: chips(app, window.label()) })
}

#[derive(Clone, Copy)]
enum Preference {
    Edge(Edge),
    Size(ChipSize),
    Stack(bool),
    ToggleStack,
}

fn update_appearance(app: &AppHandle, label: &str, preference: Preference) -> Result<(), String> {
    let dispatcher = app.clone();
    let app = app.clone();
    let label = label.to_owned();
    dispatcher.run_on_main_thread(move || {
        let Some(screen) = current_screen(&app, &label) else { return };
        let state = app.state::<AppState>();
        {
            let mut cfg = state.cfg.lock().unwrap();
            let appearance = cfg.minimized_shelves.entry(screen.key.clone()).or_default();
            let previous = *appearance;
            match preference {
                Preference::Edge(edge) => appearance.edge = edge,
                Preference::Size(size) => appearance.size = size,
                Preference::Stack(stacked) => appearance.stacked = stacked,
                Preference::ToggleStack => appearance.stacked = !appearance.stacked,
            }
            if previous == *appearance { return; }
        }
        mark_dirty(&state);
        if let Err(error) = refresh(&app, &screen) {
            eprintln!("Could not update minimized notes: {error}");
        }
    }).map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) fn toggle_minimized_stack(window: WebviewWindow) -> Result<(), String> {
    if !is_shelf(window.label()) { return Err("最小化した付箋の画面から操作してください".into()); }
    update_appearance(window.app_handle(), window.label(), Preference::ToggleStack)
}

fn preference_menu(
    window: &WebviewWindow,
    title: &str,
    options: &[(&str, &str, bool)],
) -> tauri::Result<Submenu<tauri::Wry>> {
    let app = window.app_handle();
    let submenu = Submenu::new(app, title, true)?;
    for &(id, text, checked) in options {
        let id = format!("{LAYOUT_MENU}{id}:{}", window.label());
        let item = CheckMenuItem::with_id(app, id, text, true, checked, None::<&str>)?;
        submenu.append(&item)?;
    }
    Ok(submenu)
}

#[tauri::command]
pub(super) async fn open_minimized_menu(window: WebviewWindow) -> Result<(), String> {
    let app = window.app_handle();
    let Some(screen) = current_screen(app, window.label()) else { return Ok(()) };
    let prefs = appearance(app, &screen);
    let result = (|| {
        let restore = MenuItem::with_id(
            app, format!("{RESTORE_MENU}{}", window.label()),
            "この画面の付箋をすべて戻す", chips(app, window.label()).len() >= 2, None::<&str>,
        )?;
        let edge = preference_menu(&window, "位置", &[
            ("top", "上", prefs.edge == Edge::Top),
            ("bottom", "下", prefs.edge == Edge::Bottom),
            ("left", "左", prefs.edge == Edge::Left),
            ("right", "右", prefs.edge == Edge::Right),
        ])?;
        let size = preference_menu(&window, "大きさ", &[
            ("extra-small", "極小", prefs.size == ChipSize::ExtraSmall),
            ("small", "小", prefs.size == ChipSize::Small),
            ("normal", "標準", prefs.size == ChipSize::Normal),
            ("large", "大", prefs.size == ChipSize::Large),
        ])?;
        let arrangement = preference_menu(&window, "並べ方", &[
            ("row", "並べる", !prefs.stacked),
            ("stack", "重ねる", prefs.stacked),
        ])?;
        let menu = Menu::with_items(app, &[&restore, &edge, &size, &arrangement])?;
        window.popup_menu(&menu)
    })();
    result.map_err(|e| e.to_string())
}

pub(super) fn on_menu_event(app: &AppHandle, event: tauri::menu::MenuEvent) {
    let id = event.id().as_ref();
    if let Some(screen) = id.strip_prefix(RESTORE_MENU) {
        let notes = chips(app, screen);
        let app = app.clone();
        std::thread::spawn(move || restore_screen(&app, notes));
        return;
    }
    let Some((option, label)) = id.strip_prefix(LAYOUT_MENU).and_then(|id| id.split_once(':')) else { return };
    let preference = match option {
        "top" => Preference::Edge(Edge::Top),
        "bottom" => Preference::Edge(Edge::Bottom),
        "left" => Preference::Edge(Edge::Left),
        "right" => Preference::Edge(Edge::Right),
        "extra-small" => Preference::Size(ChipSize::ExtraSmall),
        "small" => Preference::Size(ChipSize::Small),
        "normal" => Preference::Size(ChipSize::Normal),
        "large" => Preference::Size(ChipSize::Large),
        "row" => Preference::Stack(false),
        "stack" => Preference::Stack(true),
        _ => return,
    };
    if let Err(error) = update_appearance(app, label, preference) {
        eprintln!("Could not update minimized notes: {error}");
    }
}

#[tauri::command]
pub(super) async fn restore_minimized_screen(window: WebviewWindow) -> Result<(), String> {
    let notes = minimized_notes(window.clone())?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || restore_screen(&app, notes))
        .await.map_err(|error| error.to_string())
}

fn restore_screen(app: &AppHandle, notes: Vec<Chip>) {
    let mut last = None;
    for chip in notes {
        match restore_note(app, &chip.label, false) {
            Ok(note) => last = Some(note),
            Err(error) => eprintln!("Could not restore minimized note: {error}"),
        }
    }
    if let Some(note) = last { let _ = note.set_focus(); }
}

#[tauri::command]
pub(super) async fn minimize_drag_selection(window: WebviewWindow) -> Result<(), String> {
    let app = window.app_handle();
    let state = app.state::<AppState>();
    path_of_window(&state, &window)?;
    let members = state.drag_group.lock().unwrap().members.clone();
    if !members.iter().any(|label| label == window.label()) {
        return Err("最小化する付箋を選択してください".into());
    }
    minimize_batch(app, members).await
}

pub(super) async fn minimize_open_notes(app: &AppHandle) -> Result<(), String> {
    let parked: HashSet<_> = app.state::<Shelf>().notes.lock().unwrap().iter()
        .map(|note| note.chip.label.clone()).collect();
    let members = app.webview_windows().into_keys()
        .filter(|label| label.starts_with("note-") && !parked.contains(label))
        .collect();
    minimize_batch(app, members).await
}

#[tauri::command]
pub(super) async fn minimize_all_notes(window: WebviewWindow) -> Result<(), String> {
    let app = window.app_handle();
    if window.label() != "list" {
        path_of_window(&app.state::<AppState>(), &window)?;
    }
    minimize_open_notes(app).await
}

pub(super) fn minimize_from_tray(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = minimize_open_notes(&app).await {
            app.dialog().message(error).title("すべて最小化").show(|_| {});
        }
    });
}

async fn minimize_batch(app: &AppHandle, members: Vec<String>) -> Result<(), String> {
    if members.is_empty() { return Ok(()); }
    let shelf = app.state::<Shelf>();
    let id = shelf.next_batch.fetch_add(1, Ordering::Relaxed);
    let (events, receive) = mpsc::channel();
    {
        let mut batch = shelf.batch.lock().unwrap();
        if batch.is_some() { return Err("一括最小化を処理中です".into()); }
        *batch = Some(MinimizeBatch { id, pending: members.iter().cloned().collect(), events });
    }
    for label in &members {
        // Each editor owns its unsaved text and reports the result after parking.
        if app.get_webview_window(label).is_none() || app.emit_to(label.as_str(), "sticky-minimize-selection", id).is_err() {
            shelf.record(id, label, false, String::new());
        }
    }

    let total = members.len();
    let outcomes = tauri::async_runtime::spawn_blocking(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        (0..total).map_while(|_| receive.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok())
            .collect::<Vec<_>>()
    }).await;
    *shelf.batch.lock().unwrap() = None;
    let outcomes = outcomes.map_err(|error| error.to_string())?;
    let minimized = outcomes.iter().filter(|(ok, _)| *ok).count();
    if minimized != total {
        let mut message = format!("{total}枚のうち{minimized}枚を最小化しました。残った付箋の保存状態を確認してください。");
        for (_, title) in outcomes.iter().filter(|(ok, title)| !ok && !title.is_empty()).take(8) {
            message.push_str(&format!("\n・{title}"));
        }
        if outcomes.len() < total {
            message.push_str(&format!("\n応答を確認できなかった付箋が{}枚あります。", total - outcomes.len()));
        }
        app.dialog().message(message).title("一括最小化").show(|_| {});
    }
    Ok(())
}

#[tauri::command]
pub(super) fn report_minimized_selection(window: WebviewWindow, id: u32, ok: bool, title: String) -> Result<(), String> {
    let app = window.app_handle();
    path_of_window(&app.state::<AppState>(), &window)?;
    let title = title.chars().filter(|c| !c.is_control()).take(80).collect();
    app.state::<Shelf>().record(id, window.label(), ok, title);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimized_stack_bounds_follow_work_area_and_scale() {
        let screen = Screen {
            label: "fixture".into(),
            key: "fixture".into(),
            work: cli::Rect { x: -1200, y: 30, w: 1200, h: 750 },
            scale: 1.5,
        };
        let normal = Appearance::default();
        assert_eq!(normal.layout().bounds(&screen, normal.edge, 3),
            (PhysicalSize::new(744, 57), (-1188, 711)));

        let stack = Appearance { stacked: true, ..normal };
        assert_eq!(stack.layout().bounds(&screen, stack.edge, 3),
            (PhysicalSize::new(492, 57), (-1188, 711)));

        let right = Appearance { edge: Edge::Right, size: ChipSize::Large, ..stack };
        assert_eq!(right.layout().bounds(&screen, right.edge, 3),
            (PhysicalSize::new(330, 141), (-342, 42)));
        assert_eq!(right.layout().bounds(&screen, right.edge, 100).0.height, 726);

        let compact = Appearance { size: ChipSize::ExtraSmall, ..stack };
        assert_eq!(compact.layout().bounds(&screen, compact.edge, 3),
            (PhysicalSize::new(264, 42), (-1188, 726)));
    }
}
