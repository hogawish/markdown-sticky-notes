//! 付箋ツール(Tauri版) Phase 1。
//! - 付箋 = 登録した付箋フォルダ直下の1つの .md(先頭に任意のfrontmatter)。
//!   一覧属性だけを読み、frontmatterは元の文字のまま保つ(未知のキーを消さない)。
//! - 位置・大きさ・前面固定・開閉は、付箋ではなくこのPCのローカル設定(config.json)に持つ。
//! - 付箋1枚 = 1ウィンドウ。一覧窓とタスクトレイから開く。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use chrono::TimeZone;
use yaml_rust2::YamlLoader;
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    hash::{Hash, Hasher},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, UNIX_EPOCH},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

// ---------------------------------------------------------------- ローカル設定
mod cli;
mod approval_placement;
mod attachments;
mod chrome_registration;
mod follow;
mod explorer_tabs;
mod file_links;
mod note_export;
mod note_import;
mod note_trash;
mod note_groups;
mod note_parent;
mod decision_question;
mod note_placement;
mod placement_feedback;
mod note_shelf;
mod note_panel;
mod note_recovery;
mod screenshot;
mod marking_escape;
mod note_size;
mod note_displays;
mod folder_move;
mod folder_identity;
mod folder_merge;
mod note_links;
mod tab_context;
mod tab_create;

#[derive(Serialize, Deserialize, Clone, Default)]
struct FolderCfg {
    #[serde(default)]
    id: String,
    path: String,
    label: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct NoteState {
    #[serde(default)]
    parent_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    family_order: Vec<String>,
    x: Option<i32>,
    y: Option<i32>,
    w: Option<u32>,
    h: Option<u32>,
    #[serde(default)]
    pin: bool,
    #[serde(default)]
    open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    minimized: Option<note_shelf::SavedChip>,
    #[serde(default)]
    attachment: Option<follow::Binding>,
    #[serde(default)]
    tab_link: Option<tab_context::TabLink>,
    #[serde(default, skip_serializing_if = "is_zero")]
    attachment_order: u64,
}

fn is_zero(value: &u64) -> bool { *value == 0 }

impl NoteState {
    fn clear_links(&mut self)->(bool,bool){
        let attached=self.attachment.take().is_some();let linked=self.tab_link.take().is_some();let parent=self.parent_note.take().is_some();
        let changed=attached||linked||parent;if changed{self.attachment_order=0;}(changed,attached)
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Config {
    #[serde(default)]
    preferred_folder_id:String,
    #[serde(default)]
    folders: Vec<FolderCfg>,
    #[serde(default)]
    removed_folders: Vec<FolderCfg>,
    /// 付箋のパス → このPCでの状態
    #[serde(default)]
    notes: HashMap<String, NoteState>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    minimized_shelves: HashMap<String, note_shelf::Appearance>,
}

impl Config {
    fn ensure_folder_ids(&mut self){
        let mut ids=HashSet::new();
        for folder in self.folders.iter_mut().chain(self.removed_folders.iter_mut()){
            if folder.id.is_empty(){folder.id=folder_identity::read_id(Path::new(&folder.path)).ok().flatten().unwrap_or_else(||make_id(0));}
            if !ids.insert(folder.id.clone()){
                loop{folder.id=make_id(0);if ids.insert(folder.id.clone()){break;}}
            }
        }
    }
    fn promote_attachment(&mut self, path: &str) -> Option<(follow::Binding, bool)> {
        let root=note_parent::root(self,path)?;
        let path=root.as_str();
        let note = self.notes.get(path)?;
        let binding = note.attachment.clone()?;
        let pin = note.pin;
        let front = self.notes.values().filter(|note| note.pin == pin &&
            note.attachment.as_ref().is_some_and(|other| other.target.hwnd == binding.target.hwnd &&
                other.target.pid == binding.target.pid && other.target.born == binding.target.born))
            .map(|note| note.attachment_order).max().unwrap_or(0);
        if let Some(note) = self.notes.get_mut(path) {
            note.attachment_order = front.saturating_add(1);
        }
        Some((binding, pin))
    }
    fn unregister_folder(&mut self, path: &str) -> bool {
        let Some(index) = self.folders.iter().position(|folder| folder.path == path) else {
            return false;
        };
        let folder = self.folders.remove(index);
        self.removed_folders.retain(|entry| entry.path != path);
        self.removed_folders.insert(0, folder);
        self.removed_folders.truncate(20);
        true
    }

    fn register_folder(&mut self, mut folder: FolderCfg) {
        if let Some(previous)=self.removed_folders.iter().find(|f|f.path==folder.path||(!folder.id.is_empty()&&f.id==folder.id)){
            if folder.id.is_empty(){folder.id=previous.id.clone();}
            folder.label=previous.label.clone();
        }
        if folder.id.is_empty(){
            if folder.id.is_empty(){folder.id=make_id(0);}
        }
        self.removed_folders.retain(|entry| entry.path != folder.path && entry.id != folder.id);
        if !self.folders.iter().any(|entry| entry.path == folder.path) {
            self.folders.push(folder);
        }
    }
}

struct AppState {
    cfg: Mutex<Config>,
    cfg_path: PathBuf,
    /// ウィンドウのラベル → 付箋のパス
    labels: Mutex<HashMap<String, String>>,
    dirty: AtomicBool,
    writes: Mutex<()>,
    config_writes: Mutex<()>,
    moving_folder: Mutex<Vec<PathBuf>>,
    opening_notes: Mutex<HashSet<String>>,
    quit_requested: AtomicBool,
    drag_group: Mutex<DragSelection>,
    note_tools: Mutex<note_parent::Tools>,
}

#[derive(Default)]
struct DragSelection {
    anchor: Option<String>,
    members: Vec<String>,
}

fn config_path(app: &AppHandle) -> PathBuf {
    if let Ok(d) = env::var("STICKY_CONFIG_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d).join("config.json");
        }
    }
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("config.json")
}

fn default_folder() -> PathBuf {
    if let Ok(d) = env::var("STICKY_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("Documents").join("StickyNotes")
}

fn load_cfg(path: &Path) -> Config {
    let mut cfg:Config=match fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t).unwrap_or_else(|_| {
            // 壊れていたら脇へ退避して、空から始める
            let _ = fs::rename(path, path.with_extension("json.corrupt"));
            Config::default()
        }),
        Err(_) => Config::default(),
    };cfg.ensure_folder_ids();cfg
}

fn save_cfg(st: &AppState) {
    let _writer = st.config_writes.lock().unwrap();
    let json = {
        let cfg = st.cfg.lock().unwrap();
        serde_json::to_string_pretty(&*cfg).unwrap_or_default()
    };
    if let Some(dir) = st.cfg_path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(error) = atomic_write(&st.cfg_path, json.as_bytes()) {
        eprintln!("Could not save window settings: {error}");
        mark_dirty(st);
    }
}

fn mark_dirty(st: &AppState) {
    st.dirty.store(true, Ordering::SeqCst);
}

fn strip_unc(s: &str) -> String {
    s.strip_prefix(r"\\?\").unwrap_or(s).to_string()
}

// ---------------------------------------------------------------- ファイル

fn mtime_of(p: &Path) -> Result<String, String> {
    let bytes = read_note_bytes(p)?;
    Ok(revision_of(&bytes))
}

fn revision_of(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

const MAX_NOTE_BYTES: usize = 4 * 1024 * 1024;
const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;
const BOM: char = '\u{feff}';

fn read_note_bytes(p: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    fs::File::open(p).and_then(|file| file.take((MAX_NOTE_BYTES + 1) as u64).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", p.display()))?;
    if bytes.len() > MAX_NOTE_BYTES {
        return Err(format!("{}: 付箋は4 MiBまで開けます", p.display()));
    }
    Ok(bytes)
}

fn read_snapshot(p: &Path) -> Result<(String, String), String> {
    let bytes = read_note_bytes(p)?;
    let revision = revision_of(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| format!("{}: UTF-8ではないため変更せずに停止しました", p.display()))?;
    Ok((text, revision))
}

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path.file_name().ok_or("ファイル名がありません")?.to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() { let _ = fs::remove_file(&temp); }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

fn write_note_text(path: &Path, text: &str) -> Result<(), String> {
    if text.len() > MAX_NOTE_BYTES {
        return Err("付箋は4 MiBまで保存できます".into());
    }
    atomic_write(path, text.as_bytes())
}

/// 先頭の `---` で囲まれた部分(区切り行を含む)と、残りの本文に分ける。frontmatterが無ければ ("", 全体)。
fn split_front(text: &str) -> (&str, &str) {
    let text = text.strip_prefix(BOM).unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    match lines.next() {
        Some(l) if l.trim_end() == "---" => {}
        _ => return ("", text),
    }
    let mut pos = text.find('\n').map(|i| i + 1).unwrap_or(text.len());
    for line in lines {
        pos += line.len();
        if line.trim_end() == "---" {
            return (&text[..pos], &text[pos..]);
        }
    }
    ("", text) // 閉じていなければ、全部を本文として扱う
}

fn original_eol(text: &str) -> &str {
    match text.find('\n') {
        Some(index) if text[..index].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

fn preserve_bom(original: &str, mut updated: String) -> String {
    if original.starts_with(BOM) {
        updated.insert(0, BOM);
    }
    updated
}

fn body_text(text: &str, body: &str) -> String {
    let (front, previous) = split_front(text);
    let normalized = body.replace("\r\n", "\n");
    if previous.replace("\r\n", "\n") == normalized {
        return text.to_owned();
    }
    let eol = original_eol(if previous.contains('\n') { previous } else { text });
    let body = if eol == "\r\n" { normalized.replace('\n', eol) } else { normalized };
    let updated = if front.is_empty() && !split_front(&body).0.is_empty() {
        // Disambiguate a Markdown body that itself begins with a delimiter pair.
        format!("---{eol}---{eol}{body}")
    } else if !front.is_empty() && !front.ends_with('\n') && !body.is_empty() {
        format!("{front}{eol}{body}")
    } else {
        format!("{front}{body}")
    };
    preserve_bom(text, updated)
}

/// frontmatter(区切り行つきの生の文字)から、`key: 値` の値を取り出す。
fn front_value(front: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}:");
    front
        .lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .map(|v| {
            let v = v.split(" #").next().unwrap_or(v).trim();
            v.trim_matches(|c| c == '"' || c == '\'').to_string()
        })
        .filter(|v| !v.is_empty())
}

/// 付箋の色の候補。画面のパレットと同じ。
const COLORS: [&str; 8] = ["yellow", "pink", "blue", "green", "purple", "orange", "white", "gray"];

/// 付箋のidの形式: 日時-4桁の16進。例: 20261110-103000-a3f9
fn make_id(salt: u32) -> String {
    let now = chrono::Local::now();
    format!(
        "{}-{:04x}",
        now.format("%Y%m%d-%H%M%S"),
        (now.timestamp_subsec_nanos().wrapping_add(salt.wrapping_mul(7919))) & 0xffff
    )
}

/// 付箋の全文の、frontmatterの `key` だけを書き換える。他のキーと本文は、元の文字のまま保つ。
/// frontmatterが無い付箋には、id と key を持つfrontmatterを新しく足す。
fn set_front_key(text: &str, key: &str, val: &str) -> String {
    let (front, body) = split_front(text);
    let eol = original_eol(text);
    if front.is_empty() {
        return preserve_bom(text, format!("---{eol}id: {}{eol}{key}: {val}{eol}---{eol}{body}", make_id(0)));
    }
    let prefix = format!("{key}:");
    let mut lines: Vec<String> = front.split_inclusive('\n').map(str::to_owned).collect();
    let eol = |l: &str| if l.ends_with("\r\n") { "\r\n" } else { "\n" };
    if let Some(i) = lines.iter().position(|l| l.starts_with(&prefix)) {
        let e = eol(&lines[i]);
        lines[i] = format!("{key}: {val}{e}");
    } else {
        let last = lines.len() - 1; // 閉じの `---`
        let e = if lines[last].ends_with('\n') { eol(&lines[last]) } else { original_eol(front) };
        lines.insert(last, format!("{key}: {val}{e}"));
    }
    preserve_bom(text, format!("{}{}", lines.concat(), body))
}

fn title_of(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| {
            let l = l.strip_suffix(" -->").and_then(|body| {
                let (text, color) = body.rsplit_once(" <!-- sticky-bg:")?;
                ["gray","brown","orange","yellow","green","blue","purple","pink","red"]
                    .contains(&color).then_some(text)
            }).unwrap_or(l);
            l.trim_start_matches('#').trim().chars().take(60).collect()
        })
        .unwrap_or_else(|| "(空)".into())
}

fn is_md(p: &Path) -> bool {
    p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md")
}

/// エクスプローラーなどに渡すパス。`canonicalize` が付ける `\\?\` を外し、
/// ネットワークの `\\?\UNC\server\share` は `\\server\share` に戻す。
fn shell_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

/// 画面から渡された付箋のパスの検査。登録フォルダの直下の .md だけを受け付ける。
fn checked(st: &AppState, path: &str) -> Result<PathBuf, String> {
    let path = Path::new(path);
    if let Err(error) = path.metadata() {
        // A disconnected folder must not look like a deleted note to polling.
        if error.kind() == std::io::ErrorKind::NotFound {
            let parent = path.parent().and_then(Path::to_str).ok_or("付箋フォルダが見つかりません")?;
            if registered_dir(st, parent).is_ok_and(|dir| dir.read_dir().is_ok()) {
                return Err("gone".into());
            }
            return Err("付箋フォルダにアクセスできません".into());
        }
        return Err(error.to_string());
    }
    let p = path.canonicalize().map_err(|e| e.to_string())?;
    folder_move::ensure_available(st,&p)?;
    let parent = p.parent().map(Path::to_path_buf);
    let folders = st.cfg.lock().unwrap().folders.clone();
    let inside = folders.iter().any(|f| PathBuf::from(&f.path).canonicalize().ok().as_ref()==parent.as_ref()
        && folder_identity::verify(Path::new(&f.path),&f.id).is_ok());
    if !inside || !is_md(&p) {
        return Err("登録した付箋フォルダの外、または .md ではありません".into());
    }
    Ok(p)
}

fn registered_dir(st: &AppState, folder: &str) -> Result<PathBuf, String> {
    let dir = PathBuf::from(folder).canonicalize().map_err(|e| e.to_string())?;
    folder_move::ensure_available(st,&dir)?;
    let ok = st
        .cfg
        .lock()
        .unwrap()
        .folders
        .iter()
        .any(|f| PathBuf::from(&f.path).canonicalize().ok().as_ref() == Some(&dir));
    if ok && dir.is_dir() {
        let cfg=st.cfg.lock().unwrap();let folder=cfg.folders.iter().find(|f|Path::new(&f.path).canonicalize().ok().as_ref()==Some(&dir)).ok_or("登録フォルダがありません")?;
        folder_identity::verify(&dir,&folder.id)?;Ok(dir)
    } else { Err("登録されていないフォルダです".into()) }
}

fn create_note_in(dir: &Path) -> Result<PathBuf, String> {
    let now = chrono::Local::now();
    for i in 0..20u32 {
        let id = make_id(i);
        let p = dir.join(format!("{id}.md"));
        match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(mut f) => {
                let text = format!("---\nid: {id}\ncreated: {}\n---\n", now.format("%Y-%m-%dT%H:%M"));
                f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
                return p.canonicalize().map_err(|e| e.to_string());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("付箋のファイル名を決められませんでした".into())
}

// ---------------------------------------------------------------- ウィンドウ

fn label_for(path: &str) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    format!("note-{:x}", h.finish())
}

fn on_screen(app: &AppHandle, x: i32, y: i32) -> bool {
    app.available_monitors()
        .map(|ms| {
            ms.iter().any(|m| {
                let (p, s) = (m.position(), m.size());
                x >= p.x - 50 && x < p.x + s.width as i32 - 50 && y >= p.y && y < p.y + s.height as i32 - 50
            })
        })
        .unwrap_or(true)
}

/// 外からの指示(コマンドライン)で、付箋の窓を開く・動かすときの指定。
struct OpenRequest {
    placement: cli::Placement,
    /// None: 前面固定は変えない
    pin: Option<bool>,
}

/// 付箋の窓を開く。focus=false なら、いま作業している窓からフォーカスを奪わない(起動時の自動復元用)。
fn open_window(app: &AppHandle, path: &Path, focus: bool) -> Result<(), String> {
    open_window_with(app, path, focus, None, None, None).map(|_| ())
}

/// `open_window` に、位置・前面固定の指示を付けられる版。すでに開いていれば、その窓を動かす。
/// 戻り値は、できあがった窓の位置・大きさ・前面固定(結果ファイル用)。
fn open_window_with(
    app: &AppHandle,
    path: &Path,
    focus: bool,
    req: Option<&OpenRequest>,
    initial_attachment: Option<(follow::Rect, follow::Rect)>,
    restore_key: Option<&str>,
) -> Result<serde_json::Value, String> {
    let st = app.state::<AppState>();
    let moving_gate=st.moving_folder.lock().unwrap();
    if moving_gate.iter().any(|root|path.starts_with(root)){return Err("このフォルダは移動中です".into());}
    let key = path.to_string_lossy().to_string();
    if !st.opening_notes.lock().unwrap().insert(key.clone()){return Err("この付箋を開いています。少し待ってから操作してください".into());}
    struct Opening<'a>{state:&'a AppState,key:String}
    impl Drop for Opening<'_>{fn drop(&mut self){self.state.opening_notes.lock().unwrap().remove(&self.key);}}
    let _opening=Opening{state:&st,key:key.clone()};
    // Never hold the gate while Windows/WebView dispatches back to the UI thread.
    // Folder operations check the pending-open registry before changing files.
    drop(moving_gate);
    let label = label_for(&key);
    if let Some(saved) = restore_key {
        if st.quit_requested.load(Ordering::SeqCst)
            || !st.cfg.lock().unwrap().notes.get(saved).is_some_and(|note| note.open)
            || app.get_webview_window(&label).is_some()
        {
            // The user already opened or closed it while the retry was pending.
            return Ok(serde_json::Value::Null);
        }
    }
    if let Some(w) = app.get_webview_window(&label) {
        let restored = w.hwnd().ok().is_some_and(|hwnd| follow::restore_parked_note(hwnd.0 as usize));
        if restored { note_shelf::remove(app, &label); }
        else { let _ = w.show(); }
        note_shelf::clear_saved(&st, &key);
        let _ = w.unminimize();
        if let Err(error) = note_size::repair_existing(&w, &st, &key) {
            eprintln!("Could not repair note on open: {error}");
        }
        if focus {
            let _ = w.set_focus();
        }
        return apply_request(app, &w, &key, req);
    }
    st.labels.lock().unwrap().insert(label.clone(), key.clone());
    let ns = st.cfg.lock().unwrap().notes.get(&key).cloned().unwrap_or_default();
    let open_count = app
        .webview_windows()
        .keys()
        .filter(|l| l.starts_with("note-"))
        .count() as i32;
    let pin = req.and_then(|r| r.pin).unwrap_or(ns.pin);
    let restore_to_shelf = restore_key.is_some() && ns.minimized.is_some();
    let requested = req.is_some_and(|r| !r.placement.is_keep());
    let prompt_card = decision_question::is_card(path) || (CARD_PARENT_ALIVE.load(Ordering::SeqCst)
        && env::var("BKSF_LIVE_APPROVAL").ok()
            .and_then(|payload| serde_json::from_str::<LiveApprovalCard>(&payload).ok())
            .and_then(|card| card.note.canonicalize().ok())
            .as_deref() == Some(path));
    let place_prompt = initial_attachment.is_none() && !restore_to_shelf && !requested && prompt_card;

    let panel_app = app.clone();
    let panel_source = label.clone();
    let w = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("note.html".into()))
        .on_new_window(move |url, features| note_panel::build(&panel_app, &panel_source, url, features))
        .enable_clipboard_access()
        .title("付箋")
        .inner_size(note_size::STANDARD_WIDTH, note_size::STANDARD_HEIGHT)
        .min_inner_size(note_size::MIN_WIDTH, note_size::MIN_HEIGHT)
        .decorations(false)
        .skip_taskbar(true)
        .always_on_top(pin)
        .visible(initial_attachment.is_none() && !restore_to_shelf && !place_prompt)
        .focused(focus && initial_attachment.is_none() && !restore_to_shelf && !place_prompt)
        .build()
        .map_err(|e| e.to_string())?;

    approval_placement::mark_note(&w);
    note_recovery::watch_failures(&w, &st.cfg_path);
    // 外から位置の指示があれば、それを使う。無ければ、保存した位置・大きさを戻す
    // (画面の外なら、右上から少しずつずらして置く)
    if let Some((source, work_area)) = initial_attachment {
        // Select the target monitor before setting a physical size, then show.
        let place = (|| {
            let size = tab_create::NOTE_SIZE;
            let (x, y) = tab_create::creation_position(source, work_area, size);
            w.set_position(PhysicalPosition::new(x, y))?;
            w.set_size(size)?;
            // Windows can add a native frame and resize across DPI boundaries.
            let outer = w.outer_size()?;
            let (x, y) = tab_create::creation_position(source, work_area, outer);
            w.set_position(PhysicalPosition::new(x, y))?;
            {
                let mut cfg = st.cfg.lock().unwrap();
                let note = cfg.notes.entry(key.clone()).or_default();
                note.x = Some(x);
                note.y = Some(y);
                if let Some(binding) = note.attachment.as_mut() {
                    binding.reposition(source, outer.width as i32, x, y);
                }
            }
            w.show()
        })();
        if let Err(error) = place {
            let _ = w.destroy();
            st.labels.lock().unwrap().remove(&label);
            return Err(error.to_string());
        }
        if focus {
            let _ = w.set_focus();
        }
    } else if !requested {
        match (ns.x, ns.y) {
            (Some(x), Some(y)) if on_screen(app, x, y) => {
                let _ = w.set_position(PhysicalPosition::new(x, y));
            }
            _ => {
                if let Ok(Some(m)) = app.primary_monitor() {
                    let sf = m.scale_factor();
                    let n = open_count % 8;
                    let x = m.position().x + m.size().width as i32 - (320.0 * sf) as i32 - n * 28;
                    let y = m.position().y + (60.0 * sf) as i32 + n * 28;
                    let _ = w.set_position(PhysicalPosition::new(x, y));
                }
            }
        }
        note_size::restore_saved(&w, &ns);
        if place_prompt {
            approval_placement::avoid_open_notes(&w);
            if let Err(error) = w.show() {
                let _ = w.destroy();
                st.labels.lock().unwrap().remove(&label);
                return Err(error.to_string());
            }
            if focus {
                let _ = w.set_focus();
            }
        }
    }
    {
        let mut c = st.cfg.lock().unwrap();
        let e = c.notes.entry(key.clone()).or_default();
        e.open = true;
        e.pin = pin;
        if !restore_to_shelf { e.minimized = None; }
    }
    mark_dirty(&st);
    if restore_to_shelf {
        if let Err(error) = note_shelf::restore_on_startup(&w, &key) {
            eprintln!("Could not schedule minimized note restore: {error}");
            if w.show().is_ok() { note_shelf::clear_saved(&st, &key); }
        }
    }
    apply_request(app, &w, &key, req)
}

fn try_restore_note(app: &AppHandle, saved: &str) -> bool {
    let st = app.state::<AppState>();
    if !st.cfg.lock().unwrap().notes.get(saved).is_some_and(|note| note.open) {
        return true;
    }
    let Ok(path) = checked(&st, saved) else { return false };
    if fs::File::open(&path).is_err() {
        return false;
    }
    open_window_with(app, &path, false, None, None, Some(saved)).is_ok()
}

fn retry_startup_restore(app: AppHandle, mut pending: Vec<String>) {
    std::thread::spawn(move || {
        let mut delay = Duration::from_secs(2);
        while !pending.is_empty() {
            std::thread::sleep(delay);
            if app.state::<AppState>().quit_requested.load(Ordering::SeqCst) {
                break;
            }
            pending.retain(|path| !try_restore_note(&app, path));
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    });
}

/// 外からの指示(位置・前面固定)を、窓に当てる。指示が無ければ、いまの状態を返すだけ。
fn apply_request(
    app: &AppHandle,
    w: &WebviewWindow,
    key: &str,
    req: Option<&OpenRequest>,
) -> Result<serde_json::Value, String> {
    let mut info = serde_json::Map::new();
    if let Some(r) = req {
        if !r.placement.is_keep() {
            apply_placement(app, w, &r.placement, &mut info)?;
        }
        if let Some(on) = r.pin {
            let st = app.state::<AppState>();
            apply_note_pin(w,&st,key,on)?;
            // 開いている付箋の画面の📌も、合わせる
            let _ = app.emit_to(w.label(), "sticky-pin-changed", on);
        }
    }
    let st = app.state::<AppState>();
    info.insert("path".into(), key.into());
    info.insert("pin".into(), st.cfg.lock().unwrap().notes.get(key).map(|n| n.pin).unwrap_or(false).into());
    if let (Ok(p), Ok(s)) = (w.inner_position(), w.inner_size()) {
        // 見えている窓の左上と大きさ(物理px)
        info.insert("x".into(), p.x.into());
        info.insert("y".into(), p.y.into());
        info.insert("width".into(), s.width.into());
        info.insert("height".into(), s.height.into());
    }
    Ok(serde_json::Value::Object(info))
}

fn work_rect(m: &tauri::Monitor) -> cli::Rect {
    let r = m.work_area();
    cli::Rect { x: r.position.x, y: r.position.y, w: r.size.width as i32, h: r.size.height as i32 }
}

/// 指定のモニターを選ぶ。番号は、左から順に1、2、…。戻り値は、(モニター, 番号, 接続台数)。
fn pick_monitor(app: &AppHandle, sel: cli::MonitorSel) -> Result<(tauri::Monitor, usize, usize), String> {
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    if monitors.is_empty() {
        return Err("モニターの情報を取得できません".into());
    }
    let positions: Vec<(i32, i32)> = monitors.iter().map(|m| (m.position().x, m.position().y)).collect();
    let order = cli::monitor_order(&positions);
    match sel {
        cli::MonitorSel::Index(n) => {
            let i = *order
                .get(n - 1)
                .ok_or_else(|| format!("モニター{n}はありません(接続中: {}台)", monitors.len()))?;
            Ok((monitors[i].clone(), n, monitors.len()))
        }
        cli::MonitorSel::Primary => {
            let p = app
                .primary_monitor()
                .map_err(|e| e.to_string())?
                .ok_or("主モニターの情報を取得できません")?;
            let at = (p.position().x, p.position().y);
            let n = order.iter().position(|&i| positions[i] == at).map(|k| k + 1).unwrap_or(1);
            Ok((p, n, monitors.len()))
        }
    }
}

/// 窓の外枠(影・リサイズ用の見えない縁)と、見えている窓の、左上のずれ(物理px)。
fn frame_offset(w: &WebviewWindow) -> Result<(i32, i32), String> {
    let o = w.outer_position().map_err(|e| e.to_string())?;
    let i = w.inner_position().map_err(|e| e.to_string())?;
    Ok((i.x - o.x, i.y - o.y))
}

fn apply_placement(
    app: &AppHandle,
    w: &WebviewWindow,
    p: &cli::Placement,
    info: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    let err = |e: tauri::Error| e.to_string();
    // 大きさは、見えている窓の論理px(DPIに依らない値)で決める。指定が無ければ、いまの見た目の大きさを保つ
    let scale = w.scale_factor().map_err(err)?;
    let cur = w.inner_size().map_err(err)?;
    let lw = p.width.unwrap_or(cur.width as f64 / scale);
    let lh = p.height.unwrap_or(cur.height as f64 / scale);
    match &p.target {
        cli::Target::Keep => {
            w.set_size(LogicalSize::new(lw, lh)).map_err(err)?;
        }
        cli::Target::Absolute { x, y } => {
            w.set_size(LogicalSize::new(lw, lh)).map_err(err)?;
            let (dx, dy) = frame_offset(w)?;
            w.set_position(PhysicalPosition::new(x - dx, y - dy)).map_err(err)?;
        }
        cli::Target::Monitor { sel, anchor, margin } => {
            let (mon, n, total) = pick_monitor(app, *sel)?;
            let area = work_rect(&mon);
            // 先に、そのモニターへ動かす(DPIが違うと、移動で大きさが変わるため、大きさは移動のあとで決め直す)
            w.set_position(PhysicalPosition::new(area.x + 60, area.y + 60)).map_err(err)?;
            std::thread::sleep(Duration::from_millis(80));
            w.set_size(LogicalSize::new(lw, lh)).map_err(err)?;
            std::thread::sleep(Duration::from_millis(80));
            let inner = w.inner_size().map_err(err)?;
            let (dx, dy) = frame_offset(w)?;
            let m = (*margin * mon.scale_factor()).round() as i32;
            let (x, y) = cli::place(area, inner.width as i32, inner.height as i32, *anchor, m);
            w.set_position(PhysicalPosition::new(x - dx, y - dy)).map_err(err)?;
            info.insert("monitor".into(), n.into());
            info.insert("monitors".into(), total.into());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 外からの操作(コマンドライン)

fn resolve_from(cwd: &Path, p: &str) -> PathBuf {
    if Path::new(p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) }
}

fn exec_open(
    app: &AppHandle,
    cwd: &Path,
    path: &str,
    placement: cli::Placement,
    pin: Option<bool>,
    create: bool,
    focus: bool,
) -> Result<serde_json::Value, String> {
    let st = app.state::<AppState>();
    let given = resolve_from(cwd, path);
    if !given.exists() {
        if !create {
            return Err(format!("付箋のファイルがありません: {}(新しく作るときは --create)", given.display()));
        }
        if given.extension().and_then(|e| e.to_str()) != Some("md") {
            return Err("--create で作れるのは .md だけです".into());
        }
        // 作れるのは、登録したフォルダの直下だけ
        let parent = given.parent().ok_or("親フォルダがありません")?;
        registered_dir(&st, &parent.to_string_lossy())?;
        fs::OpenOptions::new().write(true).create_new(true).open(&given).map_err(|e| e.to_string())?;
    }
    let p = checked(&st, &given.to_string_lossy())?;
    let key = p.to_string_lossy().to_string();
    let attached = st.cfg.lock().unwrap().notes.get(&key).is_some_and(|n| n.attachment.is_some());
    if attached && (!placement.is_keep() || pin.is_some()) {
        return Err("他のアプリの窓に貼り付けている付箋は、位置・前面固定を外から変えられません(貼り付けを外してください)".into());
    }
    open_window_with(app, &p, focus, Some(&OpenRequest { placement, pin }), None, None)
}

/// 付箋の窓を閉じるよう求める。保存してから閉じる(保存に失敗・競合したときは、入力を残して閉じない)。
fn exec_close(app: &AppHandle, cwd: &Path, path: &str) -> Result<serde_json::Value, String> {
    let st = app.state::<AppState>();
    let p = checked(&st, &resolve_from(cwd, path).to_string_lossy())?;
    let key = p.to_string_lossy().to_string();
    match app.get_webview_window(&label_for(&key)) {
        None => Ok(serde_json::json!({ "path": key, "state": "not-open" })),
        Some(w) => {
            w.close().map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "path": key, "state": "close-requested" }))
        }
    }
}

#[tauri::command]
fn close_from_list(window: WebviewWindow, path: String) -> Result<(), String> {
    if !["list","merge-notes"].contains(&window.label()) { return Err("付箋の一覧から閉じてください".into()); }
    exec_close(window.app_handle(), Path::new(""), &path).map(|_| ())
}

/// 結果を、`--result` で指定されたファイルへ書く(指定が無ければ、書かない)。
fn write_result(cwd: &Path, result: Option<&str>, res: Result<serde_json::Value, String>) {
    let Some(r) = result else {
        if let Err(e) = &res {
            eprintln!("付箋の操作に失敗しました: {e}");
        }
        return;
    };
    let target = resolve_from(cwd, r);
    if target.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() != Some("json") {
        return;
    }
    let json = match res {
        Ok(serde_json::Value::Object(mut m)) => {
            m.insert("ok".into(), true.into());
            serde_json::Value::Object(m)
        }
        Ok(other) => serde_json::json!({ "ok": true, "result": other }),
        Err(message) => serde_json::json!({ "ok": false, "error": message }),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&json) {
        if let Err(e) = atomic_write(&target, &bytes) {
            eprintln!("結果ファイルを書けませんでした: {e}");
        }
    }
}

/// コマンドライン(`open` / `close`)なら実行して true を返す。普通の起動なら、何もせず false。
fn run_cli(app: &AppHandle, args: &[String], cwd: &str) -> bool {
    match cli::parse(args.get(1..).unwrap_or(&[])) {
        Ok(None) => false,
        Err(e) => {
            write_result(Path::new(cwd), e.result.as_deref(), Err(e.message));
            true
        }
        Ok(Some(cmd)) => {
            let app = app.clone();
            let cwd = cwd.to_string();
            // 窓の作成は、イベントを受け取った側のスレッドを止めないよう、別スレッドで行う
            std::thread::spawn(move || {
                let cwd = Path::new(&cwd);
                let res = match &cmd {
                    cli::Command::Open { path, placement, pin, create, focus, .. } => {
                        exec_open(&app, cwd, path, placement.clone(), *pin, *create, *focus)
                    }
                    cli::Command::Close { path, .. } => exec_close(&app, cwd, path),
                };
                write_result(cwd, cmd.result(), res);
            });
            true
        }
    }
}

/// 一覧窓を出す。focus=false なら、フォーカスを奪わない(起動時の自動表示用)。
fn show_list(app: &AppHandle, focus: bool) {
    if let Some(w) = app.get_webview_window("list") {
        let _ = w.show();
        let _ = w.unminimize();
        if focus {
            let _ = w.set_focus();
        }
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "list", WebviewUrl::App("index.html".into()))
        .title("付箋の一覧")
        .inner_size(680.0, 640.0)
        .min_inner_size(380.0, 280.0)
        .focused(focus)
        .build();
}

/// ショートカット一覧の窓(独立した窓)を出す。すでに開いていれば、前に出す。
fn show_shortcuts(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("shortcuts") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "shortcuts", WebviewUrl::App("shortcuts.html".into()))
        .title("付箋のショートカット一覧")
        .inner_size(600.0, 720.0)
        .min_inner_size(380.0, 280.0)
        .build();
}

fn bring_all_front(app: &AppHandle) {
    let st = app.state::<AppState>();
    for (label, w) in app.webview_windows() {
        if !label.starts_with("note-") {
            continue;
        }
        if w.hwnd().ok().is_some_and(|hwnd| follow::parked(hwnd.0 as usize)) {
            continue;
        }
        let pin = st
            .labels
            .lock()
            .unwrap()
            .get(&label)
            .and_then(|p| st.cfg.lock().unwrap().notes.get(p).map(|n| n.pin))
            .unwrap_or(false);
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_always_on_top(true); // 一度いちばん前に出して、固定していなければ戻す
        if !pin {
            let _ = w.set_always_on_top(false);
        }
    }
}

fn new_note_in_first_folder(app: &AppHandle) {
    let st = app.state::<AppState>();
    let writer=st.writes.lock().unwrap();
    let first = st.cfg.lock().unwrap().folders.first().map(|f| f.path.clone());
    match first {
        Some(f) => {
            if let Ok(dir) = PathBuf::from(&f).canonicalize() {
                if let Ok(p) = create_note_in(&dir) {
                    drop(writer);
                    let _ = open_window(app, &p, true);
                }
            }
        }
        None => show_list(app, true),
    }
}

// ---------------------------------------------------------------- コマンド: 一覧窓

#[derive(Serialize)]
struct FolderInfo {
    id: String,
    identity_error:Option<String>,
    path: String,
    display: String,
    label: String,
    ok: bool,
}

#[derive(Serialize)]
struct NoteInfo {
    renderer_failure: Option<note_recovery::NoteFailure>,
    parent_target: Option<String>,
    group_id: String,
    group_title: String,
    path: String,
    name: String,
    title: String,
    color: Option<String>,
    folder_label: String,
    folder_path: String,
    updated: u64,
    created: u64,
    tags: Vec<String>,
    status: String,
    body: String,
    metadata_error: Option<String>,
    revision: String,
    archived: bool,
    open: bool,
    window_target: Option<String>,
    tab_target: Option<String>,
    link_app: Option<String>,
}

#[derive(Default, Debug)]
struct NoteMetadata {
    title: Option<String>,
    tags: Vec<String>,
    status: String,
    created: Option<u64>,
    error: Option<String>,
    archived: bool,
}

fn created_millis(value: &str) -> Option<u64> {
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(value) {
        return u64::try_from(date.timestamp_millis()).ok();
    }
    let local = ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter().find_map(|format| chrono::NaiveDateTime::parse_from_str(value, format).ok())
        .or_else(|| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0));
    let date = chrono::Local.from_local_datetime(&local?).earliest()?;
    u64::try_from(date.timestamp_millis()).ok()
}

fn parse_frontmatter(front: &str) -> Result<yaml_rust2::Yaml, String> {
    use yaml_rust2::parser::{Event, Parser};

    if front.is_empty() { return Ok(yaml_rust2::Yaml::Null); }
    if front.len() > MAX_FRONTMATTER_BYTES {
        return Err("frontmatterは64 KiBまでです".into());
    }
    let lines: Vec<_> = front.lines().collect();
    let yaml = lines[1..lines.len().saturating_sub(1)].join("\n");
    // Check parser events before the loader can expand aliases or build nested values.
    let mut parser = Parser::new_from_str(&yaml);
    let mut depth = 0;
    loop {
        match parser.next_token().map_err(|error| error.to_string())?.0 {
            Event::Alias(_) => return Err("frontmatterのYAMLエイリアスには対応していません".into()),
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                depth += 1;
                if depth > 32 { return Err("frontmatterの階層は32段までです".into()); }
            }
            Event::MappingEnd | Event::SequenceEnd => depth -= 1,
            Event::StreamEnd => break,
            _ => {}
        }
    }
    let parsed = YamlLoader::load_from_str(&yaml).map_err(|error| error.to_string())?;
    let document = parsed.into_iter().next().unwrap_or(yaml_rust2::Yaml::Null);
    if !matches!(document, yaml_rust2::Yaml::Hash(_) | yaml_rust2::Yaml::Null) {
        return Err("frontmatterはキーと値の形式で指定してください".into());
    }
    Ok(document)
}

fn note_metadata(front: &str) -> NoteMetadata {
    let document = match parse_frontmatter(front) {
        Ok(document) => document,
        Err(error) => return NoteMetadata { error: Some(error), ..Default::default() },
    };
    let mut metadata = NoteMetadata::default();
    metadata.title = document["title"].as_str().map(str::trim).filter(|title| !title.is_empty()).map(str::to_owned);
    if let Some(archived) = document["archived"].as_bool() { metadata.archived = archived; }
    else if !matches!(document["archived"], yaml_rust2::Yaml::BadValue | yaml_rust2::Yaml::Null) {
        metadata.error = Some("archivedはtrueまたはfalseで指定してください".into());
    }
    match &document["tags"] {
        yaml_rust2::Yaml::Array(tags) => {
            for tag in tags {
                if let Some(value) = tag.as_str() { if !value.is_empty() && !metadata.tags.iter().any(|tag| tag == value) { metadata.tags.push(value.to_owned()); } }
                else { metadata.error = Some("tagsは文字列または文字列の配列で指定してください".into()); }
            }
        }
        yaml_rust2::Yaml::String(value) => { if !value.is_empty() { metadata.tags.push(value.to_owned()); } },
        yaml_rust2::Yaml::Null | yaml_rust2::Yaml::BadValue => {},
        _ => metadata.error = Some("tagsは文字列または文字列の配列で指定してください".into()),
    }
    if let Some(status) = document["status"].as_str() { metadata.status = status.to_owned(); }
    else if !matches!(document["status"], yaml_rust2::Yaml::BadValue | yaml_rust2::Yaml::Null) {
        metadata.error = Some("statusは文字列で指定してください".into());
    }
    if let Some(created) = document["created"].as_str() {
        metadata.created = created_millis(created);
        if metadata.created.is_none() { metadata.error = Some("createdの日付を解釈できないため、ファイルの作成日時を使用します".into()); }
    }
    metadata
}

fn folder_info(folders: &[FolderCfg]) -> Vec<FolderInfo> {
    folders.iter()
        .map(|f| FolderInfo {
            id:f.id.clone(),
            ok: Path::new(&f.path).is_dir()&&folder_identity::verify(Path::new(&f.path),&f.id).is_ok(),
            identity_error:folder_identity::tracking_error(Path::new(&f.path),&f.id),
            display: strip_unc(&f.path),
            path: f.path.clone(),
            label: f.label.clone(),
        })
        .collect()
}

#[derive(Serialize)]
struct FolderRegistrations {
    active: Vec<FolderInfo>,
    removed: Vec<FolderInfo>,
}

#[tauri::command]
fn get_folders(state: State<'_, AppState>) -> FolderRegistrations {
    let (active, removed) = {
        let cfg = state.cfg.lock().unwrap();
        (cfg.folders.clone(), cfg.removed_folders.clone())
    };
    FolderRegistrations { active: folder_info(&active), removed: folder_info(&removed) }
}

#[tauri::command]
fn list_notes(app: AppHandle, state: State<'_, AppState>) -> Vec<NoteInfo> {
    let cfg = state.cfg.lock().unwrap().clone();
    let renderer_failures = note_recovery::detected();
    let mut out = Vec::new();
    for f in &cfg.folders {
        if folder_identity::verify(Path::new(&f.path),&f.id).is_err(){continue;}
        let Ok(dir) = PathBuf::from(&f.path).canonicalize() else { continue };
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.filter_map(|e| e.ok()) {
            let entry_path = e.path();
            if entry_path.extension().and_then(|extension| extension.to_str()) != Some("md") { continue; }
            let Ok(p) = entry_path.canonicalize() else { continue };
            if p.parent() != Some(dir.as_path()) || !is_md(&p) {
                continue;
            }
            let (text, revision, read_error) = match read_snapshot(&p) {
                Ok((text, revision)) => (text, revision, None),
                Err(error) => (String::new(), String::new(), Some(error)),
            };
            let (front, body) = split_front(&text);
            let metadata = match read_error {
                Some(error) => NoteMetadata { error: Some(error), ..Default::default() },
                None => note_metadata(front),
            };
            let file_metadata = fs::metadata(&p).ok();
            let updated = file_metadata.as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let created = metadata.created.or_else(|| file_metadata.as_ref().and_then(|m| m.created().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64))
                .unwrap_or(updated);
            let key = p.to_string_lossy().to_string();
            let name = e.file_name().to_string_lossy().into_owned();
            let title = metadata.title.unwrap_or_else(|| {
                if revision.is_empty() { name.clone() } else { title_of(body) }
            });
            let state = cfg.notes.get(&key);
            let (group_id,group_title)=note_parent::family(&cfg,&key);
            let parent_target=state.and_then(|n|n.parent_note.as_ref()).map(|_|group_title.clone());
            let label = label_for(&key);
            let open = app.get_webview_window(&label).is_some();
            out.push(NoteInfo {
                parent_target,
                group_id,
                group_title,
                open,
                renderer_failure: if open { renderer_failures.get(&label).copied() } else { None },
                window_target: state.and_then(|note| note.attachment.as_ref())
                    .map(|binding| binding.target.title.clone()),
                tab_target: state.and_then(|note| note.tab_link.as_ref())
                    .map(|link| link.tab.label.clone()),
                link_app: state.and_then(|note| {
                    let target = note.tab_link.as_ref().map(|link| &link.target)
                        .or_else(|| note.attachment.as_ref().map(|binding| &binding.target))?;
                    Some(follow::display_app(target))
                }),
                name,
                title,
                color: front_value(front, "color"),
                folder_label: f.label.clone(),
                folder_path: strip_unc(&f.path),
                updated,
                created,
                tags: metadata.tags,
                status: metadata.status,
                body: body.to_owned(),
                metadata_error: metadata.error,
                revision,
                archived: metadata.archived,
                path: key,
            });
        }
    }
    out
}

#[tauri::command]
async fn open_note_window(app: AppHandle, path: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let path = checked(&state, &path)?;
    open_window(&app, &path, true)?;
    let key = path.to_string_lossy();
    if let Some(window) = app.get_webview_window(&label_for(&key)) {
        promote_note_window(&window, &state, &key)?;
    }
    Ok(())
}

#[tauri::command]
async fn new_note(app: AppHandle, folder: String) -> Result<String, String> {
    let state=app.state::<AppState>();let writer=state.writes.lock().unwrap();
    let dir = registered_dir(&state, &folder)?;
    let p = create_note_in(&dir)?;
    drop(writer);
    open_window(&app, &p, true)?;
    Ok(p.to_string_lossy().into_owned())
}

#[tauri::command]
fn add_folder(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let dir = PathBuf::from(&path).canonicalize().map_err(|e| format!("{path}: {e}"))?;
    if !dir.is_dir() {
        return Err("フォルダではありません".into());
    }
    let key = dir.to_string_lossy().to_string();
    let label = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| strip_unc(&key));
    let id=folder_identity::adopt_or_create(&dir)?;
    let incoming_ids=folder_identity::ids(&dir,&id)?;
    {
        let mut cfg=state.cfg.lock().unwrap();
        if cfg.folders.iter().any(|f|Path::new(&f.path).canonicalize().ok().as_ref()!=Some(&dir)&&folder_identity::ids(Path::new(&f.path),&f.id).is_ok_and(|ids|ids.iter().any(|id|incoming_ids.contains(id)))){
            return Err("同じIDの登録があります。元の登録の「場所を探す」からつなぎ直してください".into());
        }
        cfg.register_folder(FolderCfg { path:key,label,id });
    }
    save_cfg(&state);
    Ok(())
}

#[tauri::command]
fn remove_folder(app: AppHandle, state: State<'_, AppState>, path: String) -> Result<(), String> {
    let dir = PathBuf::from(&path);
    let has_open_notes = state.labels.lock().unwrap().iter().any(|(label, p)| {
        Path::new(p).parent() == Some(dir.as_path()) && app.get_webview_window(label).is_some()
    });
    if has_open_notes {
        return Err("入力を保つため、このフォルダの付箋を保存して閉じてから外してください".into());
    }
    let removed = state.cfg.lock().unwrap().unregister_folder(&path);
    if removed {
        save_cfg(&state);
    }
    Ok(())
}

#[tauri::command]
fn restore_folder(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let dir = Path::new(&path);
    if !dir.is_dir() {
        return Err("元の場所でフォルダを開けません。接続や移動先を確認してください".into());
    }
    {
        let mut config = state.cfg.lock().unwrap();
        let folder = config.removed_folders.iter().find(|folder| folder.path == path)
            .cloned().ok_or("登録解除の履歴にありません")?;
        folder_identity::verify(dir,&folder.id)?;
        folder_identity::ensure(dir,&folder.id)?;
        let ids=folder_identity::ids(dir,&folder.id)?;
        if config.folders.iter().any(|f|folder_identity::ids(Path::new(&f.path),&f.id).is_ok_and(|other|other.iter().any(|id|ids.contains(id)))){return Err("このフォルダのIDは既存の登録で使用されています".into());}
        config.register_folder(folder);
    }
    save_cfg(&state);
    Ok(())
}

fn is_existing_app_link(uri: &str) -> bool {
    static ALLOWED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let uuid = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}";
        regex::Regex::new(&format!(
            r"\A(?:(?i:(?:codex://threads/|claude://claude\.ai/chat/){uuid}|slack://channel\?(?:team=[TE][a-z0-9]+&id=[CGD][a-z0-9]+|id=[CGD][a-z0-9]+&team=[TE][a-z0-9]+))|(?i:claude://claude\.ai)/epitaxy/local_{uuid})\z"
        )).expect("valid app link pattern")
    });
    uri.len() <= 256 && ALLOWED.is_match(uri)
}

#[test]
fn only_existing_conversation_and_channel_links_can_open() {
    for uri in [
        "codex://threads/12345678-1234-1234-1234-123456789abc",
        "claude://claude.ai/chat/12345678-1234-1234-1234-123456789abc",
        "claude://claude.ai/epitaxy/local_12345678-1234-1234-1234-123456789abc",
        "slack://channel?team=T12345&id=C12345",
        "slack://channel?id=G12345&team=T12345",
    ] {
        assert!(is_existing_app_link(uri), "{uri}");
    }
    for uri in [
        "codex://threads/new?prompt=test",
        "codex://threads/12345678-1234-1234-1234-123456789abc?extra=1",
        "claude://code/new",
        "claude://claude.ai/epitaxy/local_12345678-1234-1234-1234-123456789abc?extra=1",
        "claude://claude.ai/epitaxy/local_12345678-1234-1234-1234-123456789abc#extra",
        "claude://claude.ai/epitaxy/local_12345678-1234-1234-1234-123456789abc/extra",
        "claude://claude.ai/epitaxy/local_12345678-1234-1234-1234-123456789ABC",
        "claude://claude.ai/epitaxy/local_not-a-uuid",
        "claude://claude.ai/epitaxy/12345678-1234-1234-1234-123456789abc",
        "claude://claude.ai.evil.test/epitaxy/local_12345678-1234-1234-1234-123456789abc",
        "claude://claude.ai@evil.test/epitaxy/local_12345678-1234-1234-1234-123456789abc",
        "claude://claude.ai/epitaxy/local_%31%32%33%34%35%36%37%38-1234-1234-1234-123456789abc",
        "claude://claude.ai.evil.test/chat/12345678-1234-1234-1234-123456789abc",
        "slack://share-file?team=T12345&id=F12345",
        "slack://channel?team=T12345&id=C12345&id=C99999",
        "file:///test.exe",
    ] {
        assert!(!is_existing_app_link(uri), "{uri}");
    }
}

#[derive(Serialize, Deserialize)]
struct LiveApprovalCard {
    note: PathBuf,
    command: String,
    tool: String,
    link: Option<String>,
    expires_at_ms: u64,
}

static CARD_PARENT_ALIVE: AtomicBool = AtomicBool::new(false);

fn watch_card_parent(app: &AppHandle) {
    if env::var("STICKY_NO_SINGLE").as_deref() != Ok("1") { return; }
    let expiry = match env::var("BKSF_LIVE_APPROVAL") {
        Ok(payload) => serde_json::from_str::<LiveApprovalCard>(&payload).ok().map(|card| Some(card.expires_at_ms)),
        Err(_) => decision_question::initialize(),
    };
    let Some(expiry) = expiry else { return };
    CARD_PARENT_ALIVE.store(true, Ordering::SeqCst);

    // The parent keeps an inherited pipe open while its request is pending.
    // A host that cancels the hook releases the last writer, even on Windows.
    let owner = app.clone();
    std::thread::spawn(move || {
        let mut eof = [0u8; 1];
        let _ = std::io::stdin().read(&mut eof);
        CARD_PARENT_ALIVE.store(false, Ordering::SeqCst);
        owner.exit(0);
    });
    if let Some(file) = decision_question::completion_file() {
        let owner = app.clone();
        std::thread::spawn(move || {
            while CARD_PARENT_ALIVE.load(Ordering::SeqCst) {
                if file.is_file() {
                    CARD_PARENT_ALIVE.store(false, Ordering::SeqCst);
                    owner.exit(0);
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }
    let Some(expiry) = expiry else { return };
    let deadline = app.clone();
    std::thread::spawn(move || {
        let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
        std::thread::sleep(Duration::from_millis(expiry.saturating_sub(now).min(300_000)));
        CARD_PARENT_ALIVE.store(false, Ordering::SeqCst);
        deadline.exit(0);
    });
}

// The hook starts a dedicated process with this request and a private stdout
// pipe. Markdown and ordinary app invocations cannot supply a decision.
#[tauri::command]
fn live_approval_card(window: WebviewWindow, decision: Option<String>) -> Result<Option<LiveApprovalCard>, String> {
    if let Ok(payload) = env::var("BKSF_LIVE_APPROVAL") {
        let card: LiveApprovalCard = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
        let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
        if !CARD_PARENT_ALIVE.load(Ordering::SeqCst) || now >= card.expires_at_ms {
            return Err("この承認要求は終了しています".into());
        }
        let state = window.app_handle().state::<AppState>();
        let path = path_of_window(&state, &window).ok().and_then(|path| fs::canonicalize(path).ok());
        if path.is_none() || path != fs::canonicalize(&card.note).ok() {
            return Ok(None);
        }
        if let Some(decision) = decision {
            if decision == "ready" {
                let mut output = std::io::stdout().lock();
                writeln!(output, "BKSF_READY").and_then(|_| output.flush()).map_err(|error| error.to_string())?;
                return Ok(None);
            }
            static ANSWERED: AtomicBool = AtomicBool::new(false);
            if !matches!(decision.as_str(), "allow" | "deny") {
                return Err("この操作は選べません".into());
            }
            if ANSWERED.swap(true, Ordering::SeqCst) {
                return Err("この要求は回答済みです".into());
            }
            let mut output = std::io::stdout().lock();
            writeln!(output, "BKSF_DECISION:{decision}").and_then(|_| output.flush())
                .map_err(|error| error.to_string())?;
            window.app_handle().exit(0);
        }
        return Ok(Some(card));
    }
    Ok(None)
}

// Isolated trial only. A release build exposes no decisions.
#[tauri::command]
fn approval_card_trial(window: WebviewWindow, decision: Option<String>) -> Result<bool, String> {
    #[cfg(debug_assertions)]
    if let Some(receipt) = env::var_os("BKSF_APPROVAL_TRIAL_RECEIPT").map(PathBuf::from) {
        let state = window.app_handle().state::<AppState>();
        let Some(run) = receipt.parent() else { return Ok(false) };
        let path = path_of_window(&state, &window).ok().and_then(|path| PathBuf::from(path).canonicalize().ok());
        if path.is_none() || path != run.join("approval.md").canonicalize().ok() || receipt.exists() {
            return Ok(false);
        }
        if let Some(decision) = decision {
            if !matches!(decision.as_str(), "allow" | "deny") {
                return Err("この操作は選べません".into());
            }
            let mut file = fs::OpenOptions::new().write(true).create_new(true).open(receipt)
                .map_err(|error| error.to_string())?;
            file.write_all(decision.as_bytes()).map_err(|error| error.to_string())?;
            window.app_handle().exit(0);
        }
        return Ok(true);
    }
    let _ = (window, decision);
    Ok(false)
}

#[tauri::command]
async fn open_app_link(app: AppHandle, window: WebviewWindow, uri: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;

    if !window.label().starts_with("note-") || !is_existing_app_link(&uri) {
        return Err("既存のCodex・Claudeチャット、またはSlackチャンネルのリンクを指定してください".into());
    }
    // A user click may hand focus to Claude; background callers must not steal it.
    let origin = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
    let focus_claude = uri.to_ascii_lowercase().starts_with("claude://")
        && follow::foreground() == origin;
    tauri::async_runtime::spawn_blocking(move || {
        app.opener().open_url(uri, None::<&str>).map_err(|error| {
            format!("Windowsでリンクを開けませんでした。対応するアプリがインストールされているか確認してください（{error}）")
        })?;
        if focus_claude {
            // One bounded attempt for an already-running, unambiguous Claude window.
            std::thread::sleep(Duration::from_millis(150));
            if follow::foreground() == origin {
                let candidates = follow::candidates().into_iter().filter_map(|target| {
                    let executable = follow::application_name(&target)?;
                    Some((target, executable))
                });
                if let Some(target) = single_claude_window(candidates) {
                    follow::activate(&target);
                }
            }
        }
        Ok(())
    }).await.map_err(|error| error.to_string())?
}

fn single_claude_window(candidates: impl IntoIterator<Item = (follow::Target, String)>) -> Option<follow::Target> {
    let mut matching = candidates.into_iter()
        .filter(|(_, executable)| executable.eq_ignore_ascii_case("claude.exe"))
        .map(|(target, _)| target);
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

#[test]
fn claude_focus_requires_one_matching_window() {
    let window = |hwnd, executable: &str| (follow::Target {
        hwnd, pid: 1, born: "test".into(), title: "arbitrary title".into(),
    }, executable.to_owned());
    assert!(single_claude_window([]).is_none());
    assert!(single_claude_window([window(1, "chrome.exe")]).is_none());
    assert_eq!(single_claude_window([window(1, "Claude.exe"), window(2, "chrome.exe")]).unwrap().hwnd, 1);
    assert!(single_claude_window([window(1, "claude.exe"), window(2, "claude.exe")]).is_none());
}

/// 登録したフォルダを、エクスプローラーで開く。登録していないフォルダは開かない。
#[tauri::command]
fn open_folder(app: AppHandle, state: State<'_, AppState>, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = registered_dir(&state, &path)?;
    app.opener()
        .open_path(shell_path(&dir), None::<&str>)
        .map_err(|e| e.to_string())
}

/// 付箋の一覧の窓を開く(タスクトレイの左クリックと同じ)。付箋の窓のメニューから呼ぶ。
#[tauri::command]
async fn open_list(app: AppHandle) -> Result<(), String> {
    show_list(&app, true);
    Ok(())
}

/// ショートカット一覧の窓を開く。付箋の窓のメニューから呼ぶ。
#[tauri::command]
async fn open_shortcuts(app: AppHandle) -> Result<(), String> {
    show_shortcuts(&app);
    Ok(())
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    request_quit(&app);
}

fn request_quit(app: &AppHandle) {
    app.state::<AppState>().quit_requested.store(true, Ordering::SeqCst);
    let notes: Vec<_> = app.webview_windows().into_iter().filter(|(label, _)| label.starts_with("note-")).collect();
    if notes.is_empty() { app.exit(0); }
    else {
        for (_, window) in notes {
            if let Err(error) = window.close() { eprintln!("Could not request note close: {error}"); }
        }
    }
}

#[tauri::command]
fn cancel_quit(state: State<'_, AppState>) {
    state.quit_requested.store(false, Ordering::SeqCst);
}

// ---------------------------------------------------------------- コマンド: 付箋の窓

#[derive(Serialize)]
struct NoteInit {
    path: String,
    pin: bool,
    #[serde(flatten)]
    data: NoteData,
}

fn path_of_window(st: &AppState, window: &WebviewWindow) -> Result<String, String> {
    st.labels
        .lock()
        .unwrap()
        .get(window.label())
        .cloned()
        .ok_or_else(|| "この窓の付箋が分かりません".to_string())
}

fn load(p: &Path) -> Result<NoteData, String> {
    let (text, revision) = read_snapshot(p)?;
    let (front, body) = split_front(&text);
    let metadata = note_metadata(front);
    Ok(NoteData {
        body: body.to_owned(),
        mtime: revision,
        color: front_value(front, "color"),
        border: front_value(front, "border"),
        border_color: front_value(front, "border_color"),
        archived: metadata.archived,
        tags: metadata.tags,
        title: metadata.title,
    })
}

#[tauri::command]
fn note_init(window: WebviewWindow, state: State<'_, AppState>) -> Result<NoteInit, String> {
    let path = path_of_window(&state, &window)?;
    let p = checked(&state, &path)?;
    let data = load(&p)?;
    let pin = state.cfg.lock().unwrap().notes.get(&path).map(|n| n.pin).unwrap_or(false);
    note_recovery::clear_failure(window.label());
    Ok(NoteInit { path, pin, data })
}

#[derive(Serialize)]
struct NoteReference {
    id: Option<String>,
    path: String,
}

#[tauri::command]
fn note_reference(window: WebviewWindow, state: State<'_, AppState>) -> Result<NoteReference, String> {
    let path = checked(&state, &path_of_window(&state, &window)?)?;
    let (text, _) = read_snapshot(&path)?;
    let id = parse_frontmatter(split_front(&text).0).ok().and_then(|document| {
        document["id"].as_str()
            .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
            .map(str::to_owned)
    });
    Ok(NoteReference { id, path: shell_path(&path) })
}

#[derive(Serialize)]
struct NoteData {
    title: Option<String>,
    body: String,
    mtime: String,
    color: Option<String>,
    border: Option<String>,
    border_color: Option<String>,
    archived: bool,
    tags: Vec<String>,
}

#[tauri::command]
fn read_note(state: State<'_, AppState>, path: String) -> Result<NoteData, String> {
    load(&checked(&state, &path)?)
}

fn tags_text(text: &str, tags: &[String]) -> Result<String, String> {
    use yaml_rust2::Yaml;
    let value = serde_json::to_string(tags).map_err(|e| e.to_string())?;
    let expected = Yaml::Array(tags.iter().cloned().map(Yaml::String).collect());
    metadata_text(text, "tags", &value, expected)
}

fn metadata_text(text: &str, field: &str, value: &str, expected: yaml_rust2::Yaml) -> Result<String, String> {
    use yaml_rust2::Yaml;
    let (front, body) = split_front(text);
    let original = parse_frontmatter(front)?;
    let key = Yaml::String(field.into());
    let double_quoted = format!("\"{field}\"");
    let single_quoted = format!("'{field}'");
    let mut lines: Vec<_> = front.split_inclusive('\n').collect();
    let eol = if front.starts_with("---\r\n") { "\r\n" } else { "\n" };
    let out = if let Some(start) = lines.iter().position(|line| {
        line.split_once(':').is_some_and(|(name, _)| {
            let name = name.trim_end();
            name == field || name == double_quoted || name == single_quoted
        })
    }) {
        let end = (start + 1..lines.len()).find(|&index| {
            let line = lines[index];
            let trimmed = line.trim_start();
            trimmed == line && !trimmed.starts_with("- ") && !trimmed.starts_with('#')
        }).unwrap_or(lines.len());
        // Standalone comments belong to the file, even between sequence items.
        let comments: String = lines[start + 1..end].iter()
            .filter(|line| line.trim_start().starts_with('#')).copied().collect();
        lines.drain(start..end);
        preserve_bom(text, format!("{}{field}: {value}{eol}{comments}{}{body}", lines[..start].concat(), lines[start..].concat()))
    } else {
        set_front_key(text, field, value)
    };
    let updated = parse_frontmatter(split_front(&out).0)?;
    let others_match = match (original, &updated) {
        (Yaml::Hash(mut old), Yaml::Hash(new)) => {
            old.remove(&key);
            let mut remaining = new.clone();
            remaining.remove(&key);
            old == remaining
        }
        (Yaml::Null, Yaml::Hash(_)) => true,
        _ => false,
    };
    if updated[field] != expected || !others_match {
        return Err(format!("この形式の{field}欄は付箋から変更できません"));
    }
    Ok(out)
}

#[tauri::command]
fn set_tags(window: WebviewWindow, state: State<'_, AppState>, tags: Vec<String>, base_mtime: String) -> Result<String, String> {
    let path = path_of_window(&state, &window)?;
    write_tags(&state, &path, &tags, &base_mtime)
}

#[tauri::command]
fn set_tags_from_list(state: State<'_, AppState>, path: String, tags: Vec<String>, base_mtime: String) -> Result<String, String> {
    write_tags(&state, &path, &tags, &base_mtime)
}

#[tauri::command]
fn set_status_from_list(window: WebviewWindow, state: State<'_, AppState>, path: String, status: String, base_mtime: String) -> Result<String, String> {
    if window.label() != "list" { return Err("付箋の一覧から編集してください".into()); }
    let status = status.trim();
    if status.contains(['\r', '\n']) { return Err("Statusは1行で入力してください".into()); }
    let status = (!status.is_empty()).then_some(status);
    write_metadata(&state, &path, &base_mtime, |text| {
        let value = serde_json::to_string(&status).map_err(|error| error.to_string())?;
        let expected = status.map_or(yaml_rust2::Yaml::Null, |value| yaml_rust2::Yaml::String(value.into()));
        metadata_text(text, "status", &value, expected)
    })
}

fn write_tags(state: &AppState, path: &str, tags: &[String], base_mtime: &str) -> Result<String, String> {
    write_metadata(state, path, base_mtime, |text| tags_text(text, tags))
}

fn duplicate_note_text(text: &str, id: &str, created: &str) -> Result<String, String> {
    let update = |text: &str, field: &str, value: &str| {
        let quoted = serde_json::to_string(value).map_err(|error| error.to_string())?;
        metadata_text(text, field, &quoted, yaml_rust2::Yaml::String(value.into()))
    };
    let text = update(text, "created", created)?;
    let text = update(&text, "id", id)?;
    if note_metadata(split_front(&text).0).archived { archive_text(&text, false) } else { Ok(text) }
}

fn duplicate_note_file(state: &AppState, path: &str, base_mtime: &str) -> Result<PathBuf, String> {
    let _writer = state.writes.lock().unwrap();
    let source = checked(state, path)?;
    let folder = source.parent().ok_or("付箋フォルダがありません")?;
    let (text, revision) = read_snapshot(&source)?;
    if revision != base_mtime { return Err("conflict".into()); }
    let created = chrono::Local::now().format("%Y-%m-%dT%H:%M").to_string();
    for salt in 0..20 {
        let id = make_id(salt);
        let destination = folder.join(format!("{id}.md"));
        let text = duplicate_note_text(&text, &id, &created)?;
        if text.len() > MAX_NOTE_BYTES { return Err("付箋は4 MiBまで保存できます".into()); }
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|error| error.to_string())?;
        file.write_all(text.as_bytes()).and_then(|()| file.as_file().sync_all())
            .map_err(|error| error.to_string())?;
        match file.persist_noclobber(&destination) {
            Ok(_) => return Ok(destination),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("複製先のファイル名を決められませんでした".into())
}

#[tauri::command]
async fn duplicate_note(window: WebviewWindow, base_mtime: String) -> Result<(), String> {
    let app = window.app_handle();
    let state = app.state::<AppState>();
    let source = path_of_window(&state, &window)?;
    let destination = duplicate_note_file(&state, &source, &base_mtime)?;
    open_window(app, &destination, true)
        .map_err(|error| format!("複製は一覧に追加されましたが、開けませんでした: {error}"))
}

#[tauri::command]
fn set_note_title(window: WebviewWindow, state: State<'_, AppState>, title: String, base_mtime: String) -> Result<String, String> {
    let path = path_of_window(&state, &window)?;
    let title = title.trim();
    if title.contains(['\r', '\n']) {
        return Err("タイトルは1行で入力してください".into());
    }
    let title = (!title.is_empty()).then_some(title);
    write_metadata(&state, &path, &base_mtime, |text| {
        let value = serde_json::to_string(&title).map_err(|e| e.to_string())?;
        let expected = title.map_or(yaml_rust2::Yaml::Null, |name| yaml_rust2::Yaml::String(name.into()));
        metadata_text(text, "title", &value, expected)
    })
}

fn write_metadata(
    state: &AppState,
    path: &str,
    base_mtime: &str,
    update: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    let _writer = state.writes.lock().unwrap();
    let path = checked(state, path)?;
    let (text, revision) = read_snapshot(&path)?;
    if revision != base_mtime {
        return Err("conflict".into());
    }
    let out = update(&text)?;
    if mtime_of(&path)? != revision {
        return Err("conflict".into());
    }
    write_note_text(&path, &out)?;
    Ok(revision_of(out.as_bytes()))
}

fn archive_text(text: &str, archived: bool) -> Result<String, String> {
    let (front, _) = split_front(text);
    parse_frontmatter(front).map_err(|error| format!("frontmatterの構文を確認してください。元ファイルは変更していません: {error}"))?;
    // Preserve raw unknown keys, comments and body. Recognize quoted scalar keys too.
    let mut out = String::new();
    let mut replaced = false;
    let value = if archived { "true" } else { "false" };
    for line in front.split_inclusive('\n') {
        let is_key = !line.starts_with(char::is_whitespace)
            && line.split_once(':').map(|(key, _)| key.trim().trim_matches(['\'', '"']) == "archived").unwrap_or(false);
        if is_key {
            out.push_str(&format!("archived: {value}{}", if line.ends_with("\r\n") { "\r\n" } else { "\n" }));
            replaced = true;
        } else { out.push_str(line); }
    }
    let out = if replaced { preserve_bom(text, format!("{}{}", out, split_front(text).1)) }
        else { set_front_key(text, "archived", value) };
    if parse_frontmatter(split_front(&out).0).ok().and_then(|doc| doc["archived"].as_bool()) != Some(archived) {
        return Err("archived属性は単独の行にtrue/falseで指定してください。元ファイルは変更していません".into());
    }
    Ok(out)
}

fn write_archive(st: &AppState, path: &str, archived: bool, base_revision: &str) -> Result<String, String> {
    let _writer = st.writes.lock().unwrap();
    let file = checked(st, path)?;
    let (text, revision) = read_snapshot(&file)?;
    if revision != base_revision { return Err("他で変更されました。一覧を更新してからやり直してください".into()); }
    let out = archive_text(&text, archived)?;
    if mtime_of(&file)? != revision { return Err("他で変更されました。元ファイルは変更していません".into()); }
    write_note_text(&file, &out)?;
    Ok(revision_of(out.as_bytes()))
}

#[tauri::command]
fn archive_note(window: WebviewWindow, state: State<'_, AppState>, archived: bool, base_mtime: String) -> Result<String, String> {
    let path = path_of_window(&state, &window)?;
    write_archive(&state, &path, archived, &base_mtime)
}

#[tauri::command]
fn archive_from_list(app: AppHandle, state: State<'_, AppState>, path: String, archived: bool, base_mtime: String, closed_only: Option<bool>) -> Result<(), String> {
    let file = checked(&state, &path)?;
    let key = file.to_string_lossy().to_string();
    let label = label_for(&key);
    if app.get_webview_window(&label).is_some() {
        if closed_only == Some(true) {
            return Err("開いている付箋です。入力を保存して閉じてから、一覧でやり直してください".into());
        }
        // Only that note window receives the request and saves any current edits first.
        app.emit_to(label.as_str(), "sticky-archive-request", archived).map_err(|e| e.to_string())?;
    } else { write_archive(&state, &key, archived, &base_mtime)?; }
    Ok(())
}

#[derive(Serialize)]
struct MoveResult { path: String, mtime: String }

fn move_file_preserving_bytes(source: &Path, destination: &Path, base_revision: &str) -> Result<String, String> {
    let bytes = read_note_bytes(source)?;
    let revision = revision_of(&bytes);
    if revision != base_revision { return Err("他で変更されました。一覧を更新してからやり直してください".into()); }
    let metadata = fs::metadata(source).map_err(|e| e.to_string())?;
    let mut target = fs::OpenOptions::new().write(true).create_new(true).open(destination)
        .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists {
            "移動先に同名ファイルがあります。上書きはしていません".into()
        } else { e.to_string() })?;
    let result = (|| -> Result<(), String> {
        target.write_all(&bytes).map_err(|e| e.to_string())?;
        target.sync_all().map_err(|e| e.to_string())?;
        if let Ok(modified) = metadata.modified() {
            target.set_times(fs::FileTimes::new().set_modified(modified)).map_err(|e| e.to_string())?;
        }
        drop(target);
        if read_note_bytes(source)? != bytes {
            return Err("コピー中に元の付箋が変わりました。元ファイルは残しています".into());
        }
        if read_note_bytes(destination)? != bytes {
            return Err("移動先で内容が変わりました。両方のファイルを残しています".into());
        }
        fs::remove_file(source).map_err(|e| format!("元ファイルを片付けられません: {e}"))?;
        Ok(())
    })();
    if let Err(error) = result {
        // Remove only our unchanged copy; never overwrite/delete somebody else's edits.
        if read_note_bytes(destination).ok().as_deref() == Some(bytes.as_slice()) { let _ = fs::remove_file(destination); }
        return Err(error);
    }
    Ok(revision)
}

fn move_note_file(st: &AppState, path: &str, folder: &str, base_revision: &str) -> Result<MoveResult, String> {
    let _writer = st.writes.lock().unwrap();
    let source = checked(st, path)?;
    let directory = registered_dir(st, folder)?;
    let destination = directory.join(source.file_name().ok_or("ファイル名がありません")?);
    if destination == source { return Ok(MoveResult {path:source.to_string_lossy().to_string(),mtime:mtime_of(&source)?}); }
    let (text, revision) = read_snapshot(&source)?;
    if revision != base_revision { return Err("他で変更されました。一覧を更新してからやり直してください".into()); }
    if destination.exists() { return Err("移動先に同名ファイルがあります。上書きはしていません".into()); }
    attachments::copy_linked(&source, &directory, &text)?;
    let revision = move_file_preserving_bytes(&source, &destination, base_revision)?;
    let previous = source.to_string_lossy().to_string();
    let next = destination.to_string_lossy().to_string();
    {
        let mut config = st.cfg.lock().unwrap();
        if let Some(mut position) = config.notes.remove(&previous) {
            position.open = false;
            position.minimized = None;
            config.notes.insert(next.clone(), position);
        }
        note_parent::retarget(&mut config,&previous,Some(&next));
    }
    for target in st.labels.lock().unwrap().values_mut() { if *target == previous { *target = next.clone(); } }
    save_cfg(st);
    Ok(MoveResult {path:next,mtime:revision})
}

#[tauri::command]
fn move_note(window: WebviewWindow, state: State<'_, AppState>, folder: String, base_mtime: String) -> Result<MoveResult, String> {
    let result=move_note_file(&state, &path_of_window(&state,&window)?, &folder, &base_mtime)?;
    let _=window.app_handle().emit("sticky-parent-changed",());
    Ok(result)
}

#[tauri::command]
fn move_from_list(app: AppHandle, state: State<'_, AppState>, path: String, folder: String, base_mtime: String) -> Result<(), String> {
    let source = checked(&state, &path)?;
    registered_dir(&state, &folder)?;
    let key = source.to_string_lossy().to_string();
    let label = label_for(&key);
    if app.get_webview_window(&label).is_some() {
        app.emit_to(label.as_str(), "sticky-move-request", folder).map_err(|e| e.to_string())?;
    } else { move_note_file(&state, &key, &folder, &base_mtime)?;let _=app.emit("sticky-parent-changed",()); }
    Ok(())
}

fn is_hex_color(color: &str) -> bool {
    color.strip_prefix('#').is_some_and(|hex|
        hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Save the appearance together, preserving the Markdown body.
/// 読み込み時からディスク上で変わっていたら、上書きせず "conflict" を返す。
#[tauri::command]
fn set_color(state: State<'_, AppState>, path: String, color: String, border: Option<String>, border_color: Option<String>, base_mtime: String) -> Result<String, String> {
    let _writer = state.writes.lock().unwrap();
    let custom = is_hex_color(&color);
    if !custom && !COLORS.contains(&color.as_str()) {
        return Err("使えない色です".into());
    }
    let p = checked(&state, &path)?;
    let (text, revision) = read_snapshot(&p)?;
    if revision != base_mtime {
        return Err("conflict".into());
    }
    let color_value = if custom { format!("\"{color}\"") } else { color };
    let mut out = set_front_key(&text, "color", &color_value);
    if let Some(border) = border {
        if !["thin", "none", "stripe"].contains(&border.as_str()) {
            return Err("使えない枠です".into());
        }
        out = set_front_key(&out, "border", &border);
    }
    if let Some(border_color) = border_color {
        let value = if border_color == "auto" {
            border_color
        } else if is_hex_color(&border_color) {
            format!("\"{border_color}\"")
        } else {
            return Err("使えない枠色です".into());
        };
        out = set_front_key(&out, "border_color", &value);
    }
    if mtime_of(&p)? != revision { return Err("conflict".into()); }
    write_note_text(&p, &out)?;
    Ok(revision_of(out.as_bytes()))
}

#[tauri::command]
fn note_mtime(state: State<'_, AppState>, path: String) -> Result<String, String> {
    mtime_of(&checked(&state, &path)?)
}

/// 本文を保存する。読み込み時からディスク上で変わっていたら、上書きせず "conflict" を返す。
#[tauri::command]
fn save_note(state: State<'_, AppState>, path: String, body: String, base_mtime: String) -> Result<String, String> {
    if body.len() > MAX_NOTE_BYTES { return Err("付箋は4 MiBまで保存できます".into()); }
    let _writer = state.writes.lock().unwrap();
    let p = checked(&state, &path)?;
    let (text, revision) = read_snapshot(&p)?;
    if revision != base_mtime {
        return Err("conflict".into());
    }
    let out = body_text(&text, &body);
    if out == text { return Ok(revision); }
    // 一時ファイルに書いてから置き換える(途中で止まっても、元のファイルを壊さない)
    if mtime_of(&p)? != revision { return Err("conflict".into()); }
    write_note_text(&p, &out)?;
    Ok(revision_of(out.as_bytes()))
}

#[tauri::command]
fn set_pin(window: WebviewWindow, state: State<'_, AppState>, on: bool) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    apply_note_pin(&window,&state,&path,on)?;
    follow::wake();
    Ok(())
}

fn apply_note_pin(window:&WebviewWindow,state:&AppState,path:&str,on:bool)->Result<(),String>{
    state.cfg.lock().unwrap().notes.entry(path.to_owned()).or_default().pin=on;
    mark_dirty(state);
    window.set_always_on_top(on).map_err(|e| e.to_string())?;
    follow::force_pin(window.hwnd().map_err(|e|e.to_string())?.0 as usize,on)
}

#[tauri::command]
fn close_note(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    if decision_question::is_card(Path::new(&path)) {
        window.app_handle().exit(0);
        return Ok(());
    }
    {
        let mut cfg = state.cfg.lock().unwrap();
        let note = cfg.notes.entry(path).or_default();
        note.open = state.quit_requested.load(Ordering::SeqCst);
        if !note.open { note.minimized = None; }
    }
    mark_dirty(&state);
    window.destroy().map_err(|e| e.to_string())?;
    state.labels.lock().unwrap().remove(window.label());
    if state.quit_requested.load(Ordering::SeqCst) && state.labels.lock().unwrap().is_empty() {
        window.app_handle().exit(0);
    }
    Ok(())
}

/// この付箋のファイルの場所を、エクスプローラーでファイルを選んだ状態で開く。
#[tauri::command]
fn reveal_note(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    let p = checked(&state, &path)?;
    tauri_plugin_opener::reveal_item_in_dir(shell_path(&p)).map_err(|e| e.to_string())
}

fn trash_note_file(state: &AppState, path: &str, base_mtime: &str) -> Result<(), String> {
    let removed={
        let _writer = state.writes.lock().unwrap();
        let p = checked(state, path)?;
        let (_, revision) = read_snapshot(&p)?;
        if revision != base_mtime {
            return Err("別の場所で変更されました。付箋の状態を確認してからやり直してください".into());
        }
        let trash = p.parent().ok_or("親フォルダがありません")?.join(".trash");
        fs::create_dir_all(&trash).map_err(|e| e.to_string())?;
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let dest = trash.join(format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), name));
        move_file_preserving_bytes(&p, &dest, &revision)?;
        p.to_string_lossy().into_owned()
    };
    {let mut cfg=state.cfg.lock().unwrap();cfg.notes.remove(&removed);note_parent::retarget(&mut cfg,&removed,None);}
    mark_dirty(state);
    Ok(())
}

/// 付箋を同じフォルダの .trash へ移す。
#[tauri::command]
fn trash_note(window: WebviewWindow, state: State<'_, AppState>, base_mtime: String) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    trash_note_file(&state, &path, &base_mtime)?;
    let _=window.app_handle().emit("sticky-parent-changed",());
    window.destroy().map_err(|e| e.to_string())?;
    state.labels.lock().unwrap().remove(window.label());
    if state.quit_requested.load(Ordering::SeqCst) && state.labels.lock().unwrap().is_empty() {
        window.app_handle().exit(0);
    }
    Ok(())
}

#[tauri::command]
fn trash_from_list(app: AppHandle, state: State<'_, AppState>, path: String, base_mtime: String) -> Result<(), String> {
    let file = checked(&state, &path)?;
    let key = file.to_string_lossy();
    if app.get_webview_window(&label_for(&key)).is_some() {
        return Err("開いている付箋です。入力を保存して閉じてから、一覧でやり直してください".into());
    }
    trash_note_file(&state, &key, &base_mtime)?;
    let _=app.emit("sticky-parent-changed",());
    Ok(())
}

// ---------------------------------------------------------------- 起動

#[tauri::command]
fn attachment_targets() -> Vec<follow::Target> { follow::candidates() }

#[tauri::command]
fn cancel_attachment_pick(){follow::cancel_pick();}

#[tauri::command]
async fn pick_attachment_target(window:WebviewWindow)->Result<follow::Target,String> {
    let own_notes=window.app_handle().webview_windows().into_iter().filter(|(label,_)|label.starts_with("note-")&&label!=window.label())
        .filter_map(|(_,w)|w.hwnd().ok().map(|h|h.0 as usize)).collect();
    tauri::async_runtime::spawn_blocking(move||follow::pick_window_click_allowing(own_notes).map(|v|v.0)).await.map_err(|e|e.to_string())?
}

#[tauri::command]
async fn pick_tab_link(window: WebviewWindow, state: State<'_, AppState>) -> Result<tab_context::TabLink, String> {
    let root = tab_context::root(&state.cfg_path);
    let link = tauri::async_runtime::spawn_blocking(move || {
        let (target, point) = follow::pick_window_click().map_err(|error| {
            if error == "cancelled" { error } else { "タブを選べませんでした。もう一度「クリックでタブをリンク」を押してください".into() }
        })?;
        // Let the target process the mouse release before querying its active tab.
        std::thread::sleep(Duration::from_millis(100));
        if follow::application_name(&target).as_deref() == Some("explorer.exe") {
            return explorer_tabs::pick(target, point);
        }
        tab_context::picked_tab(&root, target)
    }).await.map_err(|error| error.to_string())??;
    let path = path_of_window(&state, &window)?;
    state.cfg.lock().unwrap().notes.entry(path).or_default().tab_link = Some(link.clone());
    mark_dirty(&state);
    Ok(link)
}

#[tauri::command]
fn get_attachment(window: WebviewWindow, state: State<'_, AppState>) -> Result<Option<LinkDisplay<follow::Binding>>, String> {
    let path = path_of_window(&state, &window)?;
    let binding = state.cfg.lock().unwrap().notes.get(&path).and_then(|n| n.attachment.clone());
    Ok(binding.map(|value| LinkDisplay { app: follow::display_app(&value.target), value }))
}

#[derive(Serialize)]
struct LinkDisplay<T> {
    #[serde(flatten)]
    value: T,
    app: String,
}

#[tauri::command]
fn attach_window(window: WebviewWindow, state: State<'_, AppState>, target: follow::Target) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    if target.pid==std::process::id() {
        let parent=window.app_handle().webview_windows().into_iter().find(|(label,w)|label.starts_with("note-")&&w.hwnd().ok().is_some_and(|h|h.0 as usize==target.hwnd))
            .map(|(_,w)|path_of_window(&state,&w)).transpose()?.ok_or("貼付先の付箋が閉じられました")?;
        return note_parent::attach_to(window.app_handle(),&state,&path,&parent);
    }
    if !follow::valid(&target) { return Err("貼付先が閉じられました。一覧を更新して選び直してください".into()); }
    let mut cfg = state.cfg.lock().unwrap();
    let note = cfg.notes.entry(path).or_default();
    note.attachment = Some(follow::Binding { target, right:-16, top:56 });
    note.parent_note = None;
    note.attachment_order = 0;
    drop(cfg);
    mark_dirty(&state);
    let _=window.app_handle().emit("sticky-parent-changed",());
    Ok(())
}

#[tauri::command]
fn raise_attachment_group(window: WebviewWindow, state: State<'_, AppState>, held:Option<bool>, control:Option<bool>)->Result<(),String> {
    let path = path_of_window(&state, &window)?;
    if held==Some(true)&&follow::primary_button_down()&&!follow::is_picking(){
        state.note_tools.lock().unwrap().held_note=Some(path.clone());
    }
    if held==Some(true)&&!follow::is_picking(){note_parent::hold_control(window.app_handle(),&state,&path,control==Some(true));}
    promote_note_window(&window, &state, &path)
}

fn promote_note_window(window: &WebviewWindow, state: &AppState, path: &str) -> Result<(), String> {
    note_parent::raise_family(window.app_handle(),state,path,window.hwnd().map_err(|e|e.to_string())?.0 as usize,true)
}

#[tauri::command]
fn attachment_tabs(state: State<'_, AppState>,target:follow::Target)->Vec<tab_context::TabRef>{
    tab_context::choices(&tab_context::root(&state.cfg_path),&target)
}

#[tauri::command]
fn get_tab_link(window: WebviewWindow, state: State<'_, AppState>) -> Result<Option<LinkDisplay<tab_context::TabLink>>, String> {
    let path=path_of_window(&state,&window)?;
    let link = state.cfg.lock().unwrap().notes.get(&path).and_then(|n|n.tab_link.clone());
    Ok(link.map(|value| LinkDisplay { app: follow::display_app(&value.target), value }))
}
#[tauri::command]
fn set_tab_link(window: WebviewWindow, state: State<'_, AppState>, link:Option<tab_context::TabLink>) -> Result<(),String> {
    let path=path_of_window(&state,&window)?;
    if let Some(link)=&link {
        if !tab_context::is_current(&tab_context::root(&state.cfg_path),&link.target,&link.tab) {
            return Err("タブが変わりました。一覧を更新して選び直してください".into());
        }
    }
    state.cfg.lock().unwrap().notes.entry(path).or_default().tab_link=link;
    mark_dirty(&state);Ok(())
}
#[tauri::command]
async fn activate_tab_link(window: WebviewWindow, state: State<'_, AppState>) -> Result<(),String> {
    let path=path_of_window(&state,&window)?;
    let (link, attachment) = {
        let config = state.cfg.lock().unwrap();
        let note = config.notes.get(&path).ok_or("タブのリンクがありません")?;
        let link = note.tab_link.clone().ok_or("タブのリンクがありません")?;
        (link, note.attachment.as_ref().map(|binding| binding.target.clone()))
    };
    let root=tab_context::root(&state.cfg_path);
    let (link, attachment, destination) = tauri::async_runtime::spawn_blocking(move || {
        let destination = tab_context::activate(&root, &link, attachment.as_ref())?;
        Ok::<_, String>((link, attachment, destination))
    }).await.map_err(|error| error.to_string())??;
    let (Some(attachment), Some(destination)) = (attachment, destination) else { return Ok(()); };
    let mut config = state.cfg.lock().unwrap();
    if let Some(note) = config.notes.get_mut(&path) {
        if let (Some(current), Some(binding)) = (&mut note.tab_link, &mut note.attachment) {
            if current.tab == link.tab && current.target.same_window(&link.target)
                && binding.target.same_window(&attachment)
            {
                current.target = destination.clone();
                binding.target = destination;
                note.attachment_order = 0;
                mark_dirty(&state);
            }
        }
    }
    Ok(())
}

#[tauri::command]
fn detach_window(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    let pin = {
        let mut cfg = state.cfg.lock().unwrap();
        let n = cfg.notes.entry(path).or_default(); n.attachment = None; n.parent_note=None; n.pin
    };
    follow::detach(window.hwnd().map_err(|e| e.to_string())?.0 as usize,pin);
    mark_dirty(&state);
    let _=window.app_handle().emit("sticky-parent-changed",());
    Ok(())
}

#[tauri::command]
fn clear_links_from_list(app: AppHandle, state: State<'_, AppState>, paths: Vec<String>) -> Result<usize, String> {
    let _writer = state.writes.lock().unwrap();
    let paths = paths.into_iter().map(|path| checked(&state, &path))
        .collect::<Result<Vec<_>, _>>()?;
    let mut changed = Vec::new();
    {
        let mut cfg = state.cfg.lock().unwrap();
        for path in paths {
            let key = path.to_string_lossy();
            let Some(note) = cfg.notes.get_mut(key.as_ref()) else { continue };
            let (did_change,attached)=note.clear_links();
            if did_change {
                changed.push((label_for(&key), attached, note.pin));
            }
        }
    }
    if !changed.is_empty() {
        mark_dirty(&state);
    }
    drop(_writer);
    let _=app.emit("sticky-parent-changed",());
    for (label, attached, pin) in &changed {
        if let Some(window) = app.get_webview_window(label) {
            if *attached {
                if let Ok(hwnd) = window.hwnd() {
                    follow::detach(hwnd.0 as usize, *pin);
                }
            }
            let _ = window.emit("sticky-links-cleared", ());
        }
    }
    Ok(changed.len())
}

#[tauri::command]
fn select_note_for_drag(window: WebviewWindow, state: State<'_, AppState>, extend: bool) {
    let label = window.label();
    if !label.starts_with("note-") { return; }
    let app = window.app_handle();
    if !extend {
        reset_drag_selection(app, &state, Some(label));
        return;
    }
    let mut selection = state.drag_group.lock().unwrap();
    let anchor = selection.anchor.get_or_insert_with(|| label.to_owned()).clone();
    for item in [anchor, label.to_owned()] {
        if !selection.members.contains(&item) {
            let _ = app.emit_to(item.as_str(), "sticky-drag-selected", true);
            selection.members.push(item);
        }
    }
}

fn reset_drag_selection(app: &AppHandle, state: &AppState, anchor: Option<&str>) {
    let mut selection = state.drag_group.lock().unwrap();
    selection.anchor = anchor.map(str::to_owned);
    for label in selection.members.drain(..) {
        let _ = app.emit_to(label.as_str(), "sticky-drag-selected", false);
    }
}

fn forget_drag_member(app: &AppHandle, state: &AppState, label: &str) {
    let removed = {
        let mut selection = state.drag_group.lock().unwrap();
        let count = selection.members.len();
        selection.members.retain(|member| member != label);
        if selection.anchor.as_deref() == Some(label) {
            selection.anchor = selection.members.first().cloned();
        }
        count != selection.members.len()
    };
    if removed { let _ = app.emit_to(label, "sticky-drag-selected", false); }
}

#[tauri::command]
fn select_note_branch(window: WebviewWindow, state: State<'_, AppState>) -> Result<(), String> {
    let path = path_of_window(&state, &window)?;
    let app = window.app_handle();
    let branch = note_parent::branch_paths(&state.cfg.lock().unwrap(), &path);
    let members: Vec<_> = branch.iter().map(|path| label_for(path))
        .filter(|label| app.get_webview_window(label).and_then(|note| note.hwnd().ok())
            .is_some_and(|hwnd| follow::available(hwnd.0 as usize)))
        .collect();

    let old = {
        let mut selection = state.drag_group.lock().unwrap();
        selection.anchor = Some(window.label().to_owned());
        std::mem::replace(&mut selection.members, members.clone())
    };
    for label in old.iter().filter(|label| !members.contains(label)) {
        let _ = app.emit_to(label.as_str(), "sticky-drag-selected", false);
    }
    for label in members {
        let _ = app.emit_to(label.as_str(), "sticky-drag-selected", true);
    }
    Ok(())
}

#[tauri::command]
fn organize_drag_selection(window: WebviewWindow, state: State<'_, AppState>, trash: bool) -> Result<(), String> {
    path_of_window(&state, &window)?;
    let app = window.app_handle();
    let members = state.drag_group.lock().unwrap().members.clone();
    if members.len() < 2 || !members.iter().any(|label| label == window.label()) {
        return Err("Shiftクリックで付箋を2枚以上選んでください".into());
    }
    let targets = members.iter().map(|label| app.get_webview_window(label)
        .ok_or("選択した付箋が閉じられました。選び直してください"))
        .collect::<Result<Vec<_>, _>>()?;
    // Each note owns its unsaved editor state and uses its existing save and revision checks.
    for target in targets.iter().filter(|target| target.label() != window.label()).chain(std::iter::once(&window)) {
        app.emit_to(target.label(), "sticky-organize-selection", trash).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn drag_note(window: WebviewWindow, state: State<'_, AppState>, held_only:Option<bool>) -> Result<(), String> {
    path_of_window(&state, &window)?;
    if held_only==Some(true)&&!follow::primary_button_down(){return Ok(());}
    let leader = window.hwnd().map_err(|error| error.to_string())?.0 as usize;
    let selected = state.drag_group.lock().unwrap().members.clone();
    let followers = if selected.iter().any(|label| label == window.label()) {
        selected.iter()
            .filter_map(|label| window.app_handle().get_webview_window(label))
            .filter_map(|note| note.hwnd().ok().map(|hwnd| hwnd.0 as usize))
            .filter(|hwnd| *hwnd != leader && follow::available(*hwnd))
            .collect::<Vec<_>>()
    } else {
        select_note_for_drag(window.clone(), state, false);
        Vec::new()
    };
    if held_only == Some(true) {
        follow::drag_with_cursor(leader, followers);
        return Ok(());
    }
    if !followers.is_empty() {
        follow::drag_together(leader, followers);
    }
    window.start_dragging().map_err(|error| error.to_string())
}

#[tauri::command]
async fn arrange_notes(window: WebviewWindow, state: State<'_, AppState>, layout: String, direction: String, first_in_front: bool) -> Result<(), String> {
    let selected = state.drag_group.lock().unwrap().members.clone();
    if !selected.iter().any(|label| label == window.label()) {
        return Ok(());
    }
    let mut notes = Vec::new();
    for label in selected {
        if let Some(note) = window.app_handle().get_webview_window(&label) {
            let hwnd = note.hwnd().map_err(|error| error.to_string())?.0 as usize;
            if let Some(rect) = follow::rect(hwnd).filter(|_| follow::available(hwnd)) {
                notes.push((label, hwnd, rect));
            }
        }
    }
    if notes.len() < 2 { return Ok(()); }
    let monitor = window.current_monitor().map_err(|error| error.to_string())?
        .ok_or("表示中のモニターが見つかりません")?;
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let gap = (8.0 * scale).round() as i32;
    let overlap_step = (32.0 * scale).round() as i32;
    let (horizontal, vertical) = match direction.as_str() {
        "right" => (1, 0),
        "left" => (-1, 0),
        "down" => (0, 1),
        "up" => (0, -1),
        "down-right" => (1, 1),
        "down-left" => (-1, 1),
        "up-right" => (1, -1),
        "up-left" => (-1, -1),
        _ => return Err("不明な整列方向です".into()),
    };
    let stack = match layout.as_str() {
        "stack" => true,
        "spread" => false,
        _ => return Err("不明な整列方法です".into()),
    };
    let mut x = 0;
    let mut y = 0;
    let mut width = 0;
    let mut height = 0;
    let mut left = 0;
    let mut top = 0;
    let mut last_size = (0, 0);
    let mut positions = Vec::new();
    for (index, (label, hwnd, rect)) in notes.iter().enumerate() {
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if index > 0 {
            let step_x = if stack { overlap_step } else if horizontal < 0 { w + gap } else { last_size.0 + gap };
            let step_y = if stack { overlap_step } else if vertical < 0 { h + gap } else { last_size.1 + gap };
            x += horizontal * step_x;
            y += vertical * step_y;
        }
        last_size = (w, h);
        left = left.min(x);
        top = top.min(y);
        width = width.max(x + w);
        height = height.max(y + h);
        positions.push((label, *hwnd, x, y, w));
    }
    let start_x = (notes[0].2.left + left).clamp(area.position.x, area.position.x + (area.size.width as i32 - width + left).max(0)) - left;
    let start_y = (notes[0].2.top + top).clamp(area.position.y, area.position.y + (area.size.height as i32 - height + top).max(0)) - top;
    let max_x = area.position.x + (area.size.width as i32 - overlap_step).max(0);
    let max_y = area.position.y + (area.size.height as i32 - overlap_step).max(0);
    if first_in_front { positions.reverse(); }
    {
        let labels = state.labels.lock().unwrap().clone();
        let mut config = state.cfg.lock().unwrap();
        let front = config.notes.values().map(|note| note.attachment_order).max().unwrap_or(0);
        for (index, (label, _, x, y, w)) in positions.iter().enumerate() {
            if let Some(note) = labels.get(*label).and_then(|path| config.notes.get_mut(path)) {
                if let Some(binding) = &mut note.attachment {
                    if let Some(rect) = follow::rect(binding.target.hwnd) {
                        binding.reposition(rect, *w, (start_x + x).min(max_x), (start_y + y).min(max_y));
                        note.attachment_order = front.saturating_add(index as u64 + 1);
                    }
                }
            }
        }
    }
    mark_dirty(&state);
    for (_, hwnd, x, y, _) in positions {
        follow::arrange_note(hwnd, (start_x + x).min(max_x), (start_y + y).min(max_y));
    }
    Ok(())
}

fn start_following(app: AppHandle) {
    std::thread::spawn(move || {
        // Native geometry sampling; no agent calls, screenshots, or content reading.
        let mut previous: HashMap<String,(usize,follow::Rect,(i32,i32))> = HashMap::new();
        let mut waiting_for_tab = HashMap::<String, usize>::new();
        let mut parent_followed=HashSet::<String>::new();
        let foreground_events=follow::foreground_changes();
        loop {
            // Foreground changes need immediate restacking; geometry retains
            // the existing sampling interval when no activation occurs.
            let _=foreground_events.recv_timeout(Duration::from_millis(120));
            let st = app.state::<AppState>();
            if note_displays::observe(&app, &st) {
                previous.clear();
                continue;
            }
            let labels = st.labels.lock().unwrap().clone();
            note_size::recover_due(&app, &st);
            note_parent::release_hold(&app,&st);
            note_placement::observe(&st);
            placement_feedback::tick(&app,&st);
            tab_create::poll(&app,&st);
            note_parent::watch_layer_focus(&app,&st);
            previous.retain(|label,_| labels.contains_key(label));
            waiting_for_tab.retain(|label, _| labels.contains_key(label));
            let mut bindings: Vec<_> = {
                let opening = st.opening_notes.lock().unwrap().clone();
                let cfg = st.cfg.lock().unwrap();
                labels.iter().filter(|(_, path)| !opening.contains(*path)).filter_map(|(label,path)| cfg.notes.get(path).and_then(|n|
                    n.attachment.clone().map(|b| (label.clone(),path.clone(),b,n.pin,n.attachment_order)))).collect()
            };
            // Work from back to front and anchor each note to the one below it.
            let control_root={let cfg=st.cfg.lock().unwrap();let tools=st.note_tools.lock().unwrap();tools.control_note.as_ref().and_then(|p|note_parent::root(&cfg,p))};
            bindings.sort_unstable_by(|a,b| (a.2.target.hwnd,a.3,control_root.as_ref()==Some(&a.1),a.4,&a.0).cmp(&(b.2.target.hwnd,b.3,control_root.as_ref()==Some(&b.1),b.4,&b.0)));
            let mut anchors = HashMap::new();
            let mut layers={let cfg=st.cfg.lock().unwrap();note_parent::Layers::new(&app,&cfg)};
            for (label,path,mut b,pin,_) in bindings {
                let Some(w) = app.get_webview_window(&label) else { continue };
                let Ok(h) = w.hwnd() else { continue };
                if !follow::valid(&b.target) {
                    let mut config = st.cfg.lock().unwrap();
                    let Some(note) = config.notes.get_mut(&path) else { continue; };
                    if !note.attachment.as_ref().is_some_and(|current| current.target.same_window(&b.target)) {
                        continue;
                    }
                    let recoverable = note.tab_link.as_ref().is_some_and(|link|
                        tab_context::same_process(&link.target, &b.target)
                        && tab_context::is_chrome_link(&tab_context::root(&st.cfg_path), link));
                    if recoverable {
                        if waiting_for_tab.insert(label.clone(), b.target.hwnd) != Some(b.target.hwnd) {
                            previous.remove(&label);
                            follow::detach(h.0 as usize, pin);
                        }
                        continue;
                    }
                    note.attachment = None;
                    drop(config);
                    mark_dirty(&st); previous.remove(&label);
                    follow::detach(h.0 as usize,pin);
                    let _ = w.emit("attachment-ended",());
                    continue;
                }
                waiting_for_tab.remove(&label);
                if !follow::available(b.target.hwnd) {
                    layers.follow(&path,h.0 as usize,b.target.hwnd,pin,&mut anchors,None,false);
                    previous.remove(&label);
                    continue;
                }
                let Some(r) = follow::rect(b.target.hwnd) else { continue };
                let Some(note_rect) = follow::rect(h.0 as usize) else { continue };
                let width = note_rect.right - note_rect.left;
                if let Some((old_target,old_rect,last_position)) = previous.get(&label) {
                    if *old_target == b.target.hwnd && (note_rect.left,note_rect.top) != *last_position {
                        b.reposition(*old_rect,width,note_rect.left,note_rect.top);
                        if let Some(current) = st.cfg.lock().unwrap().notes.get_mut(&path).and_then(|n| n.attachment.as_mut()) {
                            if current.target.hwnd == b.target.hwnd && current.target.born == b.target.born {
                                current.right = b.right; current.top = b.top; mark_dirty(&st);
                            }
                        }
                    }
                }
                let position = b.position(r,width);
                // Commit the complete geometry before native moves emit events.
                // Replaying those events must not translate descendants again.
                if (note_rect.left,note_rect.top)!=position{
                    let mut cfg=st.cfg.lock().unwrap();
                    note_parent::moved(&mut cfg,&path,position.0,position.1);
                    mark_dirty(&st);
                }
                layers.follow(&path,h.0 as usize,b.target.hwnd,pin,&mut anchors,Some(position),false);
                previous.insert(label,(b.target.hwnd,r,position));
            }
            // Standalone trees and descendants whose parent was closed keep
            // their positions. Releasing a parent also releases inherited pin.
            for (label,path) in &labels {
                if layers.visited.contains(path){continue;}
                let (parent,pin)={let cfg=st.cfg.lock().unwrap();let Some(n)=cfg.notes.get(path) else{continue};(n.parent_note.clone(),n.pin)};
                if parent.is_some_and(|p|app.get_webview_window(&label_for(&p)).is_some()){continue;}
                let Some(window)=app.get_webview_window(label) else{continue};let Ok(h)=window.hwnd() else{continue};let hwnd=h.0 as usize;
                if parent_followed.contains(path){follow::detach(hwnd,pin);}
                layers.follow(path,hwnd,hwnd,pin,&mut anchors,None,false);
            }
            parent_followed=layers.followed;
        }
    });
}

fn watch_drag_selection(app: AppHandle) {
    std::thread::spawn(move || {
        let mut was_down = false;
        loop {
            std::thread::sleep(Duration::from_millis(16));
            let down = follow::primary_button_down();
            if down && !was_down {
                let state = app.state::<AppState>();
                let has_selection = state.drag_group.lock().unwrap().anchor.is_some();
                if has_selection {
                    let target = follow::window_under_cursor();
                    let on_note = app.webview_windows().iter().any(|(label, window)| {
                        (label.starts_with("note-") || label.starts_with("panel-note-")) && window.hwnd().is_ok_and(|hwnd| hwnd.0 as usize == target)
                    });
                    if !on_note {
                        reset_drag_selection(&app, &state, None);
                    }
                }
            }
            was_down = down;
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Only local debug trial copies opt in. Production installations never read this marker.
    #[cfg(debug_assertions)]
    if env::var_os("STICKY_CONFIG_DIR").is_none(){if let Some(dir)=env::current_exe().ok().and_then(|p|p.parent().map(Path::to_path_buf)){
        if dir.join(".sticky-local-trial").is_file(){
            // Startup precedes all worker threads.
            unsafe{env::set_var("STICKY_CONFIG_DIR",dir.join("profile"));env::set_var("STICKY_DIR",dir.join("notes"));env::set_var("STICKY_NO_SINGLE","1");env::set_var("WEBVIEW2_USER_DATA_FOLDER",dir.join("webview"));}
        }
    }}
    let args:Vec<_>=env::args().collect();
    if args.len() == 2 && args[1] == "--register-chrome-host" {
        if let Err(error) = chrome_registration::register_current_installation() {
            eprintln!("Chrome host registration failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() == 2 && args[1] == "--unregister-chrome-host" {
        chrome_registration::unregister_current_installation();
        return;
    }
    let source=if args.iter().any(|a|a.starts_with("chrome-extension://")){Some("chrome")}
        else if args.get(1).is_some_and(|a|a=="--tab-host"){args.get(2).map(String::as_str)}else{None};
    if let Some(source)=source {
        if !["chrome","vscode"].contains(&source) && !(cfg!(debug_assertions)&&source=="fixture"){return;}
        let root=env::var("STICKY_CONFIG_DIR").ok().filter(|s|!s.is_empty()).map(PathBuf::from)
            .or_else(||env::var("APPDATA").ok().map(|d|PathBuf::from(d).join("io.github.hogawish.stickynotes")));
        if let Some(root)=root{tab_context::run_host(source,root);}
        return;
    }
    let mut builder = tauri::Builder::default();
    // 二重起動の防止。試験が、動いている本番の付箋ツールと衝突しないよう、環境変数で外せる
    if env::var("STICKY_NO_SINGLE").is_err() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            // 2つ目の起動は、引数を既存のほうへ渡して終わる。
            // open / close ならその操作を行い、そうでなければ、既存のほうの一覧を出す
            if !run_cli(app, &args, &cwd) {
                let app = app.clone();
                std::thread::spawn(move || show_list(&app, true));
            }
        }));
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .on_menu_event(note_shelf::on_menu_event)
        .on_window_event(|window, event| {
            let label = window.label().to_string();
            if matches!(event, WindowEvent::Destroyed) {
                marking_escape::release(label.strip_prefix("panel-").unwrap_or(&label), None);
                note_panel::forget_press(label.strip_prefix("panel-").unwrap_or(&label), None);
            }
            if let Some(note_label) = label.strip_prefix("panel-") {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.app_handle().emit_to(note_label, "sticky-dismiss-note-panel", ());
                }
                return;
            }
            if !label.starts_with("note-") {
                return;
            }
            let app = window.app_handle();
            let st = app.state::<AppState>();
            if matches!(event, WindowEvent::Destroyed) {
                note_recovery::clear_failure(&label);
                attachments::forget_viewer_source(app, &label);
                note_shelf::remove(app, &label);
                note_size::remove(app, &label);
                if let Some(panel) = app.get_webview_window(&note_panel::label(&label)) { let _ = panel.destroy(); }
                let cancelled=st.note_tools.lock().unwrap().forget_window(&label);
                if cancelled{let _=app.emit("sticky-parent-pick",Option::<String>::None);}
                forget_drag_member(app, &st, &label);
            }
            let Some(path) = st.labels.lock().unwrap().get(&label).cloned() else { return };
            match event {
                WindowEvent::Focused(true) if !follow::is_picking() => {
                    if let Ok(hwnd)=window.hwnd(){
                        if let Err(error)=note_parent::raise_family(app,&st,&path,hwnd.0 as usize,false){eprintln!("Could not raise note family: {error}");}
                    }
                }
                WindowEvent::Moved(p) if p.x > -30000 && p.y > -30000 => {
                    if note_displays::ignore_move(window, &path, *p) { return; }
                    let selected=st.drag_group.lock().unwrap().members.clone();
                    let independent=if selected.contains(&label){
                        let labels=st.labels.lock().unwrap();selected.iter().filter_map(|label|labels.get(label).cloned()).collect()
                    }else{HashSet::new()};
                    let mut c = st.cfg.lock().unwrap();
                    let children=if independent.is_empty(){note_parent::moved(&mut c,&path,p.x,p.y)}
                        else{note_parent::moved_excluding(&mut c,&path,p.x,p.y,&independent)};
                    drop(c);
                    note_displays::record_move(app, &path, (p.x, p.y), &children);
                    for (child,x,y) in children {
                        if let Some(note)=app.get_webview_window(&label_for(&child)) {let _=note.set_position(PhysicalPosition::new(x,y));}
                    }
                    mark_dirty(&st);
                }
                WindowEvent::Resized(size) => note_size::resized(window, &st, path, *size),
                WindowEvent::ScaleFactorChanged { .. } => {
                    note_panel::cancel_display_gesture(app);
                    note_size::schedule(window);
                }
                _ => {}
            }
        })
        .setup(|app| {
            watch_card_parent(app.handle());
            let cfg_path = config_path(app.handle());
            let mut cfg = load_cfg(&cfg_path);
            if cfg.folders.is_empty() && cfg.removed_folders.is_empty() {
                // 初回は、既定の付箋フォルダを1つ登録する
                let d = default_folder();
                let _ = fs::create_dir_all(&d);
                if let Ok(c) = d.canonicalize() {
                    let key = c.to_string_lossy().to_string();
                    let label = c
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| strip_unc(&key));
                    let id=folder_identity::read_id(&c).ok().flatten().unwrap_or_else(||make_id(0));
                    cfg.folders.push(FolderCfg { path: key, label, id });
                }
            }
            for folder in &cfg.folders{if Path::new(&folder.path).is_dir(){if let Err(e)=folder_identity::ensure(Path::new(&folder.path),&folder.id){eprintln!("Could not initialize folder identity: {e}");}}}
            app.manage(note_shelf::Shelf::new(&cfg));
            app.manage(AppState {
                cfg: Mutex::new(cfg),
                cfg_path,
                labels: Mutex::new(HashMap::new()),
                dirty: AtomicBool::new(true),
                writes: Mutex::new(()),
                config_writes: Mutex::new(()),
                moving_folder: Mutex::new(vec![]),
                opening_notes: Mutex::default(),
                quit_requested: AtomicBool::new(false),
                drag_group: Mutex::default(),
                note_tools: Mutex::default(),
            });

            app.manage(note_size::Recovery::default());
            app.manage(note_displays::Recovery::default());
            // 設定の書き出し(動かしている間は、まとめて2秒おき)
            if let Err(error)=placement_feedback::setup(app.handle()){eprintln!("Could not prepare placement feedback: {error}");}
            start_following(app.handle().clone());
            watch_drag_selection(app.handle().clone());
            if let Err(error)=tab_create::register_ui(&app.state::<AppState>()){eprintln!("Could not register tab creation endpoint: {error}");}
            if let Ok(executable)=env::current_exe(){
                let location=app.state::<AppState>().cfg_path.with_file_name("tab-host.json");
                if let Some(parent)=location.parent(){let _=fs::create_dir_all(parent);}
                if let Ok(bytes)=serde_json::to_vec(&serde_json::json!({"executable":executable})) {
                    if let Err(error)=atomic_write(&location,&bytes){eprintln!("Could not write tab host location: {error}");}
                }
            }
            let h = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(2));
                let st = h.state::<AppState>();
                if st.dirty.swap(false, Ordering::SeqCst) {
                    save_cfg(&st);
                }
            });

            // 前回開いていた付箋を戻す。無ければ一覧を出す
            let st = app.state::<AppState>();
            let to_open: Vec<String> = st
                .cfg
                .lock()
                .unwrap()
                .notes
                .iter()
                .filter(|(_, n)| n.open)
                .map(|(p, _)| p.clone())
                .collect();
            let previous_count = to_open.len();
            let pending: Vec<_> = to_open.into_iter()
                .filter(|path| !try_restore_note(app.handle(), path))
                .collect();
            if let Err(error) = note_shelf::finish_startup(app.handle()) {
                eprintln!("Could not finish restoring minimized notes: {error}");
            }
            // コマンドライン付きで起動されたとき(動いているアプリが無かった場合)も、同じ処理で実行する
            let startup_args: Vec<String> = env::args().collect();
            let cli_start = !matches!(cli::parse(startup_args.get(1..).unwrap_or(&[])), Ok(None));
            if pending.len() == previous_count && !cli_start {
                show_list(app.handle(), false);
            }
            if !pending.is_empty() {
                retry_startup_restore(app.handle().clone(), pending);
            }
            if cli_start {
                let cwd = env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                run_cli(app.handle(), &startup_args, &cwd);
            }

            // タスクトレイ
            let m_new = MenuItem::with_id(app, "new", "新規付箋", true, None::<&str>)?;
            let m_list = MenuItem::with_id(app, "list", "一覧を開く", true, None::<&str>)?;
            let m_front = MenuItem::with_id(app, "front", "すべて前面へ", true, None::<&str>)?;
            let m_minimize = MenuItem::with_id(app, "minimize-all", "すべて最小化", true, None::<&str>)?;
            let m_quit = MenuItem::with_id(app, "quit", "終了", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&m_new, &m_list, &m_front, &m_minimize, &m_quit])?;
            let mut tray = TrayIconBuilder::new()
                .tooltip("付箋")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    let app = app.clone();
                    match event.id().as_ref() {
                        "new" => {
                            std::thread::spawn(move || new_note_in_first_folder(&app));
                        }
                        "list" => {
                            std::thread::spawn(move || show_list(&app, true));
                        }
                        "front" => bring_all_front(&app),
                        "minimize-all" => note_shelf::minimize_from_tray(app),
                        "quit" => request_quit(&app),
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle().clone();
                        std::thread::spawn(move || show_list(&app, true));
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_folders,
            list_notes,
            open_note_window,
            open_app_link,
            approval_card_trial,
            live_approval_card,
            decision_question::live_decision_question,
            file_links::reveal_file_link,
            new_note,
            add_folder,
            remove_folder,
            restore_folder,
            folder_move::plan_folder_move,
            folder_move::move_registered_folder,
            folder_move::rename_folder_label,
            folder_identity::find_folder_location,
            folder_identity::reconnect_folder,
            folder_merge::plan_folder_merge,
            folder_merge::merge_registered_folders,
            note_links::note_link, note_links::note_links,
            note_reference,
            note_links::open_note_link,
            open_folder,
            open_list,
            open_shortcuts,
            reveal_note,
            quit_app,
            cancel_quit,
            note_init,
            read_note,
            attachments::save_image,
            screenshot::capture_note_image,
            attachments::read_image,
            attachments::read_image_from_list,
            attachments::open_image_viewer,
            attachments::read_viewer_image,
            attachments::read_viewer_overlay,
            attachments::save_viewer_annotation,
            attachments::finish_viewer_annotation,
            attachments::unused_images,
            attachments::trash_unused_images,
            note_export::export_notes,
            note_import::import_notes,
            note_mtime,
            save_note,
            set_color, set_tags, set_tags_from_list, set_status_from_list, set_note_title,
            set_pin,
            close_note,
            note_panel::show_note_panel,
            note_panel::sync_note_display,
            note_panel::hide_note_panel,
            note_panel::note_panel_has_focus,
            note_panel::track_marking_pointer,
            note_size::reset_note_size,
            note_shelf::minimize_note,
            note_shelf::minimized_notes,
            note_shelf::minimized_shelf_snapshot,
            note_shelf::toggle_minimized_stack,
            note_shelf::restore_minimized_note,
            note_shelf::restore_minimized_screen,
            note_shelf::open_minimized_menu,
            select_note_branch,
            note_shelf::minimize_drag_selection,
            note_shelf::minimize_all_notes,
            note_shelf::report_minimized_selection,
            duplicate_note,
            note_groups::organize_notes,
            note_parent::begin_note_parent_pick, note_parent::cancel_note_parent_pick, note_parent::attach_note_parent,
            note_parent::detach_note_parent, note_parent::get_note_parent, note_parent::open_selected_merge, note_parent::selected_merge_paths,
            note_parent::set_note_family,
            note_parent::end_note_hold,
            note_parent::set_note_menu_open,
            note_parent::detach_layer_members,
            note_parent::open_layer_order, note_parent::get_layer_order, note_parent::set_layer_order,
            close_from_list,
            note_recovery::reload_note_from_list,
            trash_note,
            trash_from_list,
            note_trash::list_trash, note_trash::change_trash,
            archive_note,
            archive_from_list,
            move_note,
            move_from_list,
            select_note_for_drag, drag_note, arrange_notes, organize_drag_selection,
            note_placement::place_note_family, note_placement::toggle_family_pin, note_placement::retreat_note_family,
            tab_create::select_creation_folder,
            note_placement::nudge_note_family, note_placement::reset_note_position,
            note_placement::reset_note_positions,
            placement_feedback::show_placement_feedback, placement_feedback::placement_feedback_init,
            attachment_targets, attachment_tabs, raise_attachment_group, pick_attachment_target, pick_tab_link, cancel_attachment_pick, get_attachment, attach_window, detach_window, get_tab_link, set_tab_link, activate_tab_link, clear_links_from_list
        ])
        .manage(attachments::ImageViewers::default())
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| match event {
            // 窓を全部閉じても、トレイに残って動き続ける(終了はトレイ・一覧窓から)
            tauri::RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
            tauri::RunEvent::Exit => save_cfg(&app.state::<AppState>()),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::{atomic_write, front_value, read_snapshot, revision_of, set_front_key, shell_path, split_front, title_of};
    use std::path::Path;

    #[test]
    fn clicked_attachment_order_survives_reload_and_respects_pin_groups() {
        let mut cfg = super::Config::default();
        let attachment = super::follow::Binding {
            target: super::follow::Target { hwnd: 1, pid: 2, born: "test".into(), title: "Test".into() },
            right: 0, top: 0,
        };
        for (name, pin) in [("a", false), ("b", false), ("pinned", true)] {
            cfg.notes.insert(name.into(), super::NoteState {
                attachment: Some(attachment.clone()), pin, ..Default::default()
            });
        }
        for name in ["a", "b", "a", "pinned"] {
            assert!(cfg.promote_attachment(name).is_some());
        }
        let saved = serde_json::to_string(&cfg).unwrap();
        let restored: super::Config = serde_json::from_str(&saved).unwrap();
        assert!(restored.notes["a"].attachment_order > restored.notes["b"].attachment_order);
        assert_eq!(restored.notes["pinned"].attachment_order, 1);
        let older: super::NoteState = serde_json::from_str("{}").unwrap();
        assert_eq!(older.attachment_order, 0);
    }

    #[test]
    fn folder_removal_history_survives_reload_and_registration_consumes_it() {
        let mut config: super::Config = serde_json::from_str(r#"{"folders":[{"path":"notes","label":"Notes"}]}"#).unwrap();
        assert!(config.removed_folders.is_empty());
        assert!(!config.unregister_folder("unknown"));
        assert!(config.unregister_folder("notes"));
        assert!(!config.unregister_folder("notes"));
        assert!(config.folders.is_empty());

        let encoded = serde_json::to_string(&config).unwrap();
        let mut reloaded: super::Config = serde_json::from_str(&encoded).unwrap();
        let folder = reloaded.removed_folders[0].clone();
        assert_eq!(folder.label, "Notes");
        reloaded.register_folder(folder.clone());
        reloaded.register_folder(folder);
        assert!(reloaded.removed_folders.is_empty());
        assert_eq!(reloaded.folders.len(), 1);
    }

    #[test]
    fn body_keeps_bom_and_crlf_and_protects_leading_markdown_rules() {
        let original = "\u{feff}First\r\nSecond\r\n";
        let draft = "---\nHeading\n---\nText\n";
        let updated = super::body_text(original, draft);
        assert_eq!(updated, "\u{feff}---\r\n---\r\n---\r\nHeading\r\n---\r\nText\r\n");
        assert_eq!(split_front(&updated).1, draft.replace('\n', "\r\n"));
        assert_eq!(super::body_text(&updated, draft), updated);
        assert_eq!(super::body_text("---\r\nid: x\r\n---", "Text"), "---\r\nid: x\r\n---\r\nText");
    }

    #[test]
    fn metadata_edits_keep_bom_and_crlf() {
        let plain = "\u{feff}First\r\nSecond\r\n";
        let tagged = super::tags_text(plain, &["review".into()]).unwrap();
        let titled = super::metadata_text(&tagged, "title", "\"Heading\"", yaml_rust2::Yaml::String("Heading".into())).unwrap();
        let archived = super::archive_text(&titled, true).unwrap();
        assert!(archived.starts_with("\u{feff}---\r\n"));
        assert!(!archived.replace("\r\n", "").contains('\n'));
        assert_eq!(split_front(&archived).1, "First\r\nSecond\r\n");
    }

    #[test]
    fn frontmatter_bounds_allow_ordinary_markdown_and_yaml_metadata() {
        assert!(super::parse_frontmatter("---\nlabels: [look, keep]\n---\n").is_ok());
        let too_large = format!("---\ntitle: {}\n---\n", "x".repeat(super::MAX_FRONTMATTER_BYTES));
        assert!(super::parse_frontmatter(&too_large).is_err());
        let nested = format!("---\nvalue: {}x{}\n---\n", "[".repeat(33), "]".repeat(33));
        assert!(super::parse_frontmatter(&nested).is_err());
        assert!(super::parse_frontmatter("---\na: &entry [look]\nb: *entry\n---\n").is_err());
    }

    #[test]
    fn ipc_file_scope_requires_a_markdown_file_in_a_registered_directory() {
        use super::{AppState, Config, FolderCfg, checked, registered_dir};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join(format!("ipc-scope-{}", std::process::id()));
        let registered = root.join("registered");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(registered.join("folder.md")).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let state = AppState {
            cfg: Config { folders: vec![FolderCfg { path: registered.display().to_string(), label: "Fixture".into(), ..Default::default() }], ..Default::default() }.into(),
            cfg_path: root.join("config.json"),
            labels: Default::default(), dirty: Default::default(), writes: Default::default(),
            config_writes: Default::default(), quit_requested: Default::default(),
            drag_group: Default::default(),
            note_tools: Default::default(),
            moving_folder: Default::default(),
            opening_notes: Default::default(),
        };
        for path in [registered.join("note.md"), registered.join("text.txt"), elsewhere.join("note.md")] {
            std::fs::write(path, b"body").unwrap();
        }
        assert!(checked(&state, &registered.join("note.md").display().to_string()).is_ok());
        for path in [registered.join("text.txt"), registered.join("folder.md"), registered.join("../elsewhere/note.md")] {
            assert!(checked(&state, &path.display().to_string()).is_err());
        }
        assert!(registered_dir(&state, &elsewhere.display().to_string()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shell_path_strips_the_extended_prefix_for_explorer() {
        assert_eq!(shell_path(Path::new(r"\\?\C:\Users\me\Notes")), r"C:\Users\me\Notes");
        assert_eq!(shell_path(Path::new(r"\\?\UNC\server\share\notes")), r"\\server\share\notes");
        assert_eq!(shell_path(Path::new(r"C:\Notes")), r"C:\Notes");
        assert_eq!(shell_path(Path::new(r"\\server\share")), r"\\server\share");
    }

    #[test]
    fn editing_tags_preserves_body_and_other_metadata() {
        let original = "---\r\nid: keep\r\n' tags ': unrelated\r\n\"tags\":\r\n  - old\r\n  # keep comment\r\nstatus: review\r\n---\r\nBody\r\n";
        let tags = vec!["maya, dg".into(), "look #1".into(), "制作".into()];
        let updated = super::tags_text(original, &tags).unwrap();
        assert_eq!(super::note_metadata(&updated).tags, tags);
        assert_eq!(split_front(&updated).1, "Body\r\n");
        assert!(updated.contains("  # keep comment\r\nstatus: review\r\n"));
        assert!(updated.contains("' tags ': unrelated\r\n"));
        let cleared = super::tags_text(&updated, &[]).unwrap();
        assert!(super::note_metadata(&cleared).tags.is_empty());
        let plain = super::tags_text("Plain body", &tags).unwrap();
        assert_eq!(split_front(&plain).1, "Plain body");
        assert_eq!(super::note_metadata(&plain).tags, tags);
    }

    #[test]
    fn metadata_reads_real_yaml_without_changing_the_source() {
        let text = "---\ntags:\n  - 'maya, dg'\n  - 'look #1'\nstatus: 'review #2'\ncreated: '2026-11-10T10:30:00+09:00'\nunknown: {keep: true}\n---\nBody\n";
        let (front, _) = split_front(text);
        let metadata = super::note_metadata(front);
        assert_eq!(metadata.tags, vec!["maya, dg", "look #1"]);
        assert_eq!(metadata.status, "review #2");
        assert_eq!(metadata.created, super::created_millis("2026-11-10T01:30:00Z"));
        assert!(metadata.error.is_none());
        assert!(text.contains("unknown: {keep: true}"));
    }

    #[test]
    fn missing_and_invalid_metadata_do_not_stop_plain_notes() {
        let metadata = super::note_metadata("");
        assert!(metadata.tags.is_empty());
        assert!(metadata.status.is_empty());
        assert!(metadata.created.is_none());
        assert!(super::note_metadata("---\ntags: [broken\n---\n").error.is_some());
        let metadata = super::note_metadata("---\ntags: [work, work]\nstatus: custom-state\n---\n");
        assert_eq!(metadata.tags, vec!["work"]);
        assert_eq!(metadata.status, "custom-state");
    }

    #[test]
    fn archive_roundtrip_preserves_status_body_unknown_keys_and_file_id() {
        let text = "---\nid: keep-id\nstatus: review\ntags: [look]\nunknown: {keep: true}\n---\nHuman draft\n";
        let archived = super::archive_text(text, true).unwrap();
        assert!(super::note_metadata(split_front(&archived).0).archived);
        let restored = super::archive_text(&archived, false).unwrap();
        assert!(!super::note_metadata(split_front(&restored).0).archived);
        for expected in ["id: keep-id", "status: review", "unknown: {keep: true}", "Human draft\n"] {
            assert!(archived.contains(expected)); assert!(restored.contains(expected));
        }
        let quoted = super::archive_text("---\n'archived': true\ncreated: not-a-date\n---\nBody", false).unwrap();
        assert!(!super::note_metadata(split_front(&quoted).0).archived);
        assert_eq!(quoted.matches("archived:").count(), 1);
        assert!(super::archive_text("---\ntags: [invalid\n---\nBody", true).is_err());
    }

    #[test]
    fn duplicate_keeps_content_and_metadata_with_a_fresh_identity() {
        let source = "\u{feff}---\r\n'id': original\r\ncreated: '2025-02-02T03:04'\r\narchived: true\r\ntags: [作業]\r\nstatus: review\r\ncolor: blue\r\ncustom: {keep: true}\r\n---\r\n本文\r\n![](attachments/example.png)\r\n";
        let copy = super::duplicate_note_text(source, "duplicate-id", "2026-11-17T12:00").unwrap();
        let (front, body) = split_front(&copy);
        let original_document = super::parse_frontmatter(split_front(source).0).unwrap();
        let document = super::parse_frontmatter(front).unwrap();
        assert_eq!(document["id"].as_str(), Some("duplicate-id"));
        assert_eq!(document["created"].as_str(), Some("2026-11-17T12:00"));
        assert_eq!(document["archived"].as_bool(), Some(false));
        for key in ["tags", "status", "color", "custom"] {
            assert_eq!(document[key], original_document[key]);
        }
        assert!(copy.starts_with('\u{feff}'));
        assert_eq!(body, split_front(source).1);
        let plain = super::duplicate_note_text("本文のみ", "new-id", "2026-11-17T12:00").unwrap();
        assert_eq!(front_value(split_front(&plain).0, "id").as_deref(), Some("new-id"));
        assert_eq!(split_front(&plain).1, "本文のみ");
    }

    #[test]
    fn move_keeps_exact_bytes_and_refuses_collisions_or_changed_sources() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join(format!("move-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("source.md"); let destination = root.join("destination.md");
        let bytes = b"---\nid: stable\nstatus: review\n---\nDraft\n";
        std::fs::write(&source,bytes).unwrap();
        std::fs::write(&destination,b"other person's note").unwrap();
        assert!(super::move_file_preserving_bytes(&source,&destination,&revision_of(bytes)).is_err());
        assert_eq!(std::fs::read(&destination).unwrap(),b"other person's note");
        std::fs::remove_file(&destination).unwrap();
        assert!(super::move_file_preserving_bytes(&source,&destination,"stale revision").is_err());
        assert!(!destination.exists());
        let revision = super::move_file_preserving_bytes(&source,&destination,&revision_of(bytes)).unwrap();
        assert_eq!(revision,revision_of(bytes));
        assert!(!source.exists()); assert_eq!(std::fs::read(&destination).unwrap(),bytes);
        std::fs::remove_file(&destination).unwrap(); std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn snapshot_token_matches_exact_file_bytes_and_invalid_utf8_is_rejected() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join(format!("snapshot-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("note.md");
        atomic_write(&file, b"first").unwrap();
        let (body, revision) = read_snapshot(&file).unwrap();
        assert_eq!(body, "first");
        assert_eq!(revision, revision_of(b"first"));
        atomic_write(&file, b"other").unwrap();
        assert_ne!(read_snapshot(&file).unwrap().1, revision);
        atomic_write(&file, &[0xff]).unwrap();
        assert!(read_snapshot(&file).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), vec![0xff]);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn front_value_reads() {
        let f = "---\nid: a\ncolor: pink\nx: \"q\"\ny: z # memo\n---\n";
        assert_eq!(front_value(f, "color").as_deref(), Some("pink"));
        assert_eq!(front_value(f, "x").as_deref(), Some("q"));
        assert_eq!(front_value(f, "y").as_deref(), Some("z"));
        assert_eq!(front_value(f, "none"), None);
    }

    #[test]
    fn set_key_replaces_existing() {
        let t = "---\nid: a\ncolor: yellow\nfoo: keep\n---\n本文\n";
        assert_eq!(set_front_key(t, "color", "blue"), "---\nid: a\ncolor: blue\nfoo: keep\n---\n本文\n");
    }

    #[test]
    fn set_key_inserts_before_closing() {
        let t = "---\nid: a\nfoo: keep\n---\n本文\n";
        assert_eq!(set_front_key(t, "color", "blue"), "---\nid: a\nfoo: keep\ncolor: blue\n---\n本文\n");
    }

    #[test]
    fn set_key_keeps_crlf() {
        let t = "---\r\nid: a\r\n---\r\n本文";
        assert_eq!(set_front_key(t, "color", "pink"), "---\r\nid: a\r\ncolor: pink\r\n---\r\n本文");
    }

    #[test]
    fn set_key_adds_front_when_none() {
        let out = set_front_key("本文だけ\n", "color", "green");
        assert!(out.starts_with("---\nid: "));
        assert!(out.ends_with("\ncolor: green\n---\n本文だけ\n"));
    }

    #[test]
    fn set_key_on_front_only_note() {
        assert_eq!(set_front_key("---\nid: a\n---\n", "color", "gray"), "---\nid: a\ncolor: gray\n---\n");
    }

    #[test]
    fn no_front() {
        assert_eq!(split_front("本文だけ\n2行目"), ("", "本文だけ\n2行目"));
        assert_eq!(split_front(""), ("", ""));
    }

    #[test]
    fn with_front_keeps_raw() {
        let t = "---\nid: a\nfoo: keep\n---\n本文\n";
        assert_eq!(split_front(t), ("---\nid: a\nfoo: keep\n---\n", "本文\n"));
    }

    #[test]
    fn crlf_front() {
        let t = "---\r\nid: a\r\n---\r\n本文";
        assert_eq!(split_front(t), ("---\r\nid: a\r\n---\r\n", "本文"));
    }

    #[test]
    fn unterminated_front_is_body() {
        let t = "---\nid: a\n本文";
        assert_eq!(split_front(t), ("", t));
    }

    #[test]
    fn front_only() {
        assert_eq!(split_front("---\nid: a\n---\n"), ("---\nid: a\n---\n", ""));
    }

    #[test]
    fn titles() {
        assert_eq!(title_of("\n\n# 見出し\n本文"), "見出し");
        assert_eq!(title_of("# 見出し <!-- sticky-bg:yellow -->\n本文"), "見出し");
        assert_eq!(title_of(""), "(空)");
        assert_eq!(title_of("   \n"), "(空)");
    }
}
