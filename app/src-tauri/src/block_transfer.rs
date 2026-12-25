use super::*;
use std::sync::mpsc::{self, Sender};

static TRANSFER_GATE: Mutex<()> = Mutex::new(());
static WAITING: Mutex<Option<Waiter>> = Mutex::new(None);

struct Waiter {
    token: u64,
    label: String,
    sender: Sender<Result<String, String>>,
}

#[derive(Clone, Serialize)]
struct Update {
    body: String,
    revision: String,
}

#[derive(Serialize)]
struct Outcome {
    path: String,
    moved: bool,
    warning: Option<String>,
}

// Every prepared editor gets a release, including when saving fails or a
// receiving window closes. No filesystem lock is held while waiting on JS.
struct Prepared {
    token: u64,
    windows: Vec<(WebviewWindow, Option<Update>)>,
}

impl Prepared {
    fn prepare(&mut self, app: &AppHandle, path: &Path) -> Result<Option<String>, String> {
        let label = label_for(&path.to_string_lossy());
        let Some(window) = app.get_webview_window(&label) else { return Ok(None); };
        let (sender, receiver) = mpsc::channel();
        *WAITING.lock().unwrap() = Some(Waiter { token: self.token, label, sender });
        self.windows.push((window.clone(), None));
        let result = window.emit_to(window.label(), "sticky-block-transfer-prepare", self.token)
            .map_err(|e| e.to_string())
            .and_then(|()| receiver.recv_timeout(Duration::from_secs(8))
                .map_err(|_| "付箋の保存確認がタイムアウトしました".to_owned())?);
        WAITING.lock().unwrap().take();
        result.map(Some)
    }

    fn update(&mut self, path: &Path, text: &str) {
        let label = label_for(&path.to_string_lossy());
        if let Some((_, update)) = self.windows.iter_mut().find(|(window, _)| window.label() == label) {
            *update = Some(Update { body: split_front(text).1.to_owned(), revision: revision_of(text.as_bytes()) });
        }
    }

    fn covers(&self, app: &AppHandle, path: &Path) -> bool {
        let label = label_for(&path.to_string_lossy());
        let Some(current) = app.get_webview_window(&label) else { return true; };
        current.hwnd().ok().is_some_and(|hwnd| self.windows.iter().any(|(window, _)| window.label() == label && window.hwnd().ok() == Some(hwnd)))
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        for (window, update) in &self.windows {
            let _ = window.emit_to(window.label(), "sticky-block-transfer-release", (self.token, update));
        }
    }
}

#[tauri::command]
pub(super) fn block_transfer_ready(window: WebviewWindow, token: u64, revision: Option<String>) -> Result<(), String> {
    let mut waiting = WAITING.lock().unwrap();
    if !waiting.as_ref().is_some_and(|w| w.token == token && w.label == window.label()) {
        return Err("付箋の操作が終了しています".into());
    }
    let waiter = waiting.take().unwrap();
    waiter.sender.send(revision.ok_or("付箋を保存できません。入力を確認してください".into()))
        .map_err(|_| "付箋の操作が終了しています".into())
}

fn indentation(line: &str) -> usize {
    line.bytes().take_while(|&b| matches!(b, b' ' | b'\t')).count()
}

fn fence(line: &str) -> Option<(u8, usize, bool)> {
    let line = line.trim_start();
    let marker = *line.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') { return None; }
    let length = line.bytes().take_while(|&b| b == marker).count();
    (length >= 3).then(|| (marker, length, line[length..].trim().is_empty()))
}

fn fence_ranges(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut open = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some((marker, length, blank)) = fence(line) {
            match open {
                Some((start, expected, count)) if blank && marker == expected && length >= count => {
                    ranges.push((start, i));
                    open = None;
                }
                None => open = Some((i, marker, length)),
                _ => {}
            }
        }
    }
    if let Some((start, _, _)) = open { ranges.push((start, lines.len() - 1)); }
    ranges
}

fn extract(body: &str, first: usize, last: usize) -> Result<(String, String), String> {
    static LIST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^[ \t]*(?:[-*+]|\d+[.)])[ \t]+").unwrap());
    let body = body.replace("\r\n", "\n");
    let lines: Vec<_> = body.split('\n').collect();
    if first == 0 || first > last || last > lines.len() { return Err("本文の行範囲を確認してください".into()); }
    let (mut start, mut end) = (first - 1, last - 1);
    let fences = fence_ranges(&lines);
    let mut i = start;
    let mut fence_index = fences.partition_point(|&(_, to)| to < i);
    while i <= end {
        while fences.get(fence_index).is_some_and(|&(_, to)| to < i) { fence_index += 1; }
        if let Some(&(from, to)) = fences.get(fence_index).filter(|&&(from, _)| from <= i) {
            start = start.min(from);
            end = end.max(to);
            i = to + 1;
            continue;
        }
        if LIST.is_match(lines[i]) {
            let base = indentation(lines[i]);
            let mut child = i + 1;
            let mut last_child = i;
            while child < lines.len() {
                if lines[child].trim().is_empty() { child += 1; continue; }
                if indentation(lines[child]) <= base { break; }
                last_child = child;
                child += 1;
            }
            end = end.max(last_child);
        }
        i += 1;
    }
    let selected = &lines[start..=end];
    let indent = selected.iter().filter(|line| !line.trim().is_empty()).map(|line| indentation(line)).min()
        .ok_or("本文が空のブロックです")?;
    let block = selected.iter().map(|line| &line[indent.min(indentation(line))..]).collect::<Vec<_>>().join("\n");
    let remaining = lines[..start].iter().chain(&lines[end + 1..]).copied().collect::<Vec<_>>().join("\n");
    Ok((block, remaining))
}

fn appended_body(body: &str, block: &str) -> String {
    if body.trim().is_empty() { return block.to_owned(); }
    // Keep the existing body verbatim. A blank separator prevents lists and
    // headings from accidentally merging across the transfer boundary.
    let body = body.replace("\r\n", "\n");
    let separator = if body.ends_with("\n\n") { "" } else if body.ends_with('\n') { "\n" } else { "\n\n" };
    format!("{body}{separator}{block}")
}

fn create_with_body(folder: &Path, block: &str) -> Result<PathBuf, String> {
    let created = chrono::Local::now().format("%Y-%m-%dT%H:%M");
    for salt in 0..20 {
        let id = make_id(salt);
        let text = format!("---\nid: {id}\ncreated: {created}\n---\n{block}");
        if text.len() > MAX_NOTE_BYTES { return Err("付箋は4 MiBまで保存できます".into()); }
        let destination = folder.join(format!("{id}.md"));
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).and_then(|()| file.as_file().sync_all()).map_err(|e| e.to_string())?;
        match file.persist_noclobber(&destination) {
            Ok(_) => return Ok(destination),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("付箋のファイル名を決められませんでした".into())
}

pub(super) fn transfer(
    app: &AppHandle, source: &str, destination: Option<&str>, first: usize, last: usize,
    move_blocks: bool, expected_revision: Option<&str>, focus: bool,
) -> Result<serde_json::Value, String> {
    let _gate = TRANSFER_GATE.try_lock().map_err(|_| "別のブロック移動を処理中です")?;
    let state = app.state::<AppState>();
    let source = checked(&state, source)?;
    let target = destination.map(|path| checked(&state, path)).transpose()?;
    if target.as_ref() == Some(&source) { return Err("別の付箋を選んでください".into()); }
    let initial = mtime_of(&source)?;
    if expected_revision.is_some_and(|revision| revision != initial) { return Err("元の付箋が変更されました".into()); }
    let mut prepared = Prepared { token: TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed), windows: Vec::new() };
    if prepared.prepare(app, &source)?.is_some_and(|revision| revision != initial) {
        return Err("元の付箋が変更されました。行範囲を確認してやり直してください".into());
    }
    let target_revision = match &target {
        Some(path) => prepared.prepare(app, path)?,
        None => None,
    };
    let (destination, moved, warning) = {
        let _writer = state.writes.lock().unwrap();
        let source_checked = checked(&state, &source.to_string_lossy())?;
        if source_checked != source || !prepared.covers(app, &source) { return Err("元の付箋の状態が変わりました".into()); }
        let (text, revision) = read_snapshot(&source)?;
        if revision != initial { return Err("元の付箋が変更されました".into()); }
        let (block, remaining) = extract(split_front(&text).1, first, last)?;
        let destination = match &target {
            Some(path) => {
                if checked(&state, &path.to_string_lossy())? != *path || !prepared.covers(app, path) {
                    return Err("移動先の付箋の状態が変わりました".into());
                }
                let (original, revision) = read_snapshot(path)?;
                if target_revision.as_ref().is_some_and(|expected| *expected != revision) { return Err("移動先の付箋が変更されました".into()); }
                let (front, body) = split_front(&original);
                let metadata = note_metadata(front);
                if metadata.archived || metadata.error.is_some() { return Err("移動先の付箋を確認してください".into()); }
                let out = body_text(&original, &appended_body(body, &block));
                if out.len() > MAX_NOTE_BYTES { return Err("付箋は4 MiBまで保存できます".into()); }
                if source.parent() != path.parent() {
                    attachments::copy_linked(&source, path.parent().ok_or("移動先フォルダがありません")?, &block)?;
                }
                if mtime_of(path)? != revision { return Err("移動先の付箋が変更されました".into()); }
                write_note_text(path, &out)?;
                prepared.update(path, &out);
                path.clone()
            }
            None => create_with_body(source.parent().ok_or("付箋フォルダがありません")?, &block)?,
        };
        // A failure after the destination is committed leaves a copy. Never
        // remove the source until its destination has been durably written.
        let (moved, warning) = if move_blocks {
            let out = body_text(&text, &remaining);
            let result = mtime_of(&source).and_then(|current| {
                if current != revision { return Err("元の付箋が変更されました".into()); }
                write_note_text(&source, &out)
            });
            match result {
                Ok(()) => { prepared.update(&source, &out); (true, None) }
                Err(error) => (false, Some(format!("コピー先に保存しました。元の本文は残っています: {error}"))),
            }
        } else { (false, None) };
        (destination, moved, warning)
    };
    drop(prepared);
    let mut warning = warning;
    if focus {
        if let Err(error) = open_window(app, &destination, true) {
            warning = Some(format!("{}付箋を開けませんでした: {error}", warning.map(|w| format!("{w}\n")).unwrap_or_default()));
        }
    }
    serde_json::to_value(Outcome { path: destination.to_string_lossy().into_owned(), moved, warning }).map_err(|e| e.to_string())
}

#[tauri::command]
pub(super) async fn transfer_blocks(
    window: WebviewWindow, state: State<'_, AppState>, destination: Option<String>,
    first: usize, last: usize, move_blocks: bool, base_mtime: String,
) -> Result<serde_json::Value, String> {
    let source = path_of_window(&state, &window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || transfer(&app, &source, destination.as_deref(), first, last, move_blocks, Some(&base_mtime), true))
        .await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_parent_children_and_multiple_blocks_without_losing_backgrounds() {
        let body = "before\n  - parent\n    - child <!-- sticky:bg=blue -->\n  - next\n    - child2\nafter";
        let (block, remaining) = extract(body, 2, 4).unwrap();
        assert_eq!(block, "- parent\n  - child <!-- sticky:bg=blue -->\n- next\n  - child2");
        assert_eq!(remaining, "before\nafter");
    }
    #[test]
    fn extracts_complete_fence_and_preserves_relative_indent() {
        let (block, remaining) = extract("before\n  ~~~rs\n    code\n  ~~~\nafter", 3, 3).unwrap();
        assert_eq!(block, "~~~rs\n  code\n~~~");
        assert_eq!(remaining, "before\nafter");
        assert!(extract("one", 2, 2).is_err());
    }
}
