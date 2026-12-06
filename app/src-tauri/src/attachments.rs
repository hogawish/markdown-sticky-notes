use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tauri::{Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

use super::{AppState, checked, path_of_window, revision_of};

pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_OVERLAY_BYTES: usize = 1024 * 1024;
const OVERLAY_CHUNK: &[u8; 4] = b"snOT";
// PNG signature, IHDR length/type/data, and its CRC.
const AFTER_IHDR: usize = 33;
const DIRECTORY: &str = "attachments";
static LINKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"!\[[^\r\n\]]*\]\((attachments/[A-Za-z0-9_-]+\.png)\)").unwrap()
});
static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9_-]+\.png\z").unwrap());
static MANAGED_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[a-f0-9]{64}\.png").unwrap());

fn directory(parent: &Path, create: bool) -> Result<PathBuf, String> {
    let dir = parent.join(DIRECTORY);
    if create {
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    if dir.canonicalize().map_err(|error| error.to_string())? != dir || !dir.is_dir() {
        return Err("attachments フォルダの場所を確認してください".into());
    }
    Ok(dir)
}

pub(super) fn png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

fn overlay(png_bytes: &[u8]) -> Option<(&str, &[u8])> {
    let chunk = png_bytes.get(AFTER_IHDR..)?;
    if chunk.get(4..8)? != OVERLAY_CHUNK { return None; }
    let len = u32::from_be_bytes(chunk.get(..4)?.try_into().ok()?) as usize;
    let end = 8usize.checked_add(len)?;
    let checksum = u32::from_be_bytes(chunk.get(end..end.checked_add(4)?)?.try_into().ok()?);
    if crc32fast::hash(chunk.get(4..end)?) != checksum || *chunk.get(8)? != 1 { return None; }
    let payload = chunk.get(9..end)?;
    let json_len = u32::from_be_bytes(payload.get(..4)?.try_into().ok()?) as usize;
    if json_len > MAX_OVERLAY_BYTES { return None; }
    let json = std::str::from_utf8(payload.get(4..4 + json_len)?).ok()?;
    let original = payload.get(4 + json_len..)?;
    png(original).then_some((json, original))
}

fn editable_image(rendered: &[u8], original: &[u8], layers: &str) -> Result<Vec<u8>, String> {
    if !png(rendered) || rendered.get(12..16) != Some(b"IHDR") || rendered.len() < AFTER_IHDR {
        return Err("PNG画像を保存できません".into());
    }
    if layers.len() > MAX_OVERLAY_BYTES {
        return Err("書き込みデータは1 MiBまでです".into());
    }
    let payload_len = 5 + layers.len() + original.len();
    let total = rendered.len() + 12 + payload_len;
    if total > MAX_BYTES {
        return Err("元画像と書き込みを合わせて16 MiBまでです".into());
    }
    // Readers that do not understand the private chunk can still show the rendered PNG.
    let mut output = Vec::with_capacity(total);
    output.extend_from_slice(&rendered[..AFTER_IHDR]);
    output.extend_from_slice(&(payload_len as u32).to_be_bytes());
    let crc_start = output.len();
    output.extend_from_slice(OVERLAY_CHUNK);
    output.push(1);
    output.extend_from_slice(&(layers.len() as u32).to_be_bytes());
    output.extend_from_slice(layers.as_bytes());
    output.extend_from_slice(original);
    output.extend_from_slice(&crc32fast::hash(&output[crc_start..]).to_be_bytes());
    output.extend_from_slice(&rendered[AFTER_IHDR..]);
    Ok(output)
}

pub(super) fn install_imported(folder: &Path, images: impl Iterator<Item = (String, tempfile::NamedTempFile)>) -> Result<(), String> {
    let images: Vec<_> = images.collect();
    if images.is_empty() { return Ok(()); }
    ensure_gitignore(folder)?;
    let destination = directory(folder, true)?;
    for (name, file) in &images {
        let target = destination.join(name);
        if target.try_exists().map_err(|error| error.to_string())?
            && read(&target)? != fs::read(file.path()).map_err(|error| error.to_string())? {
            return Err(format!("取り込み先に内容が異なる同名画像があります（{name}）"));
        }
    }
    for (name, file) in &images {
        let bytes = fs::read(file.path()).map_err(|error| error.to_string())?;
        write(&destination.join(name), &bytes)?;
    }
    Ok(())
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    if path.canonicalize().map_err(|error| error.to_string())? != path || !path.is_file() {
        return Err("画像ファイルの場所を確認してください".into());
    }
    let mut bytes = Vec::new();
    File::open(path).and_then(|file| file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_BYTES || !png(&bytes) {
        return Err("16 MiB以下のPNG画像を使ってください".into());
    }
    Ok(bytes)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return if read(path)? == bytes { Ok(()) }
                else { Err("移動先に内容が異なる同名画像があります".into()) };
        }
        Err(error) => return Err(error.to_string()),
    };
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(error.to_string());
    }
    Ok(())
}

fn parent(path: &Path) -> Result<&Path, String> {
    path.parent().ok_or_else(|| "付箋の親フォルダがありません".into())
}

fn ensure_gitignore(folder: &Path) -> Result<(), String> {
    let path = folder.join(".gitignore");
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    file.write_all(b"/attachments/\n").map_err(|error| error.to_string())
}

fn linked_names(source_folder: &Path, markdown: &str) -> Result<std::collections::HashSet<String>, String> {
    let mut names: std::collections::HashSet<String> = LINKS.captures_iter(markdown)
        .map(|capture| capture[1][DIRECTORY.len() + 1..].to_owned()).collect();
    let lowercase = markdown.to_ascii_lowercase();
    for name in MANAGED_NAME.find_iter(&lowercase).map(|found| found.as_str()) {
        if source_folder.join(DIRECTORY).join(name).try_exists().map_err(|error| error.to_string())? {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

pub(super) fn for_each_linked(
    source: &Path,
    markdown: &str,
    mut visit: impl FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let folder = parent(source)?;
    let names = linked_names(folder, markdown)?;
    if names.is_empty() { return Ok(()); }
    let from = directory(folder, false)?;
    for name in names {
        let bytes = read(&from.join(&name)).map_err(|error| format!("{name}: {error}"))?;
        visit(&name, &bytes).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}

pub(super) fn copy_linked(source: &Path, destination: &Path, markdown: &str) -> Result<(), String> {
    let folder = parent(source)?;
    let names = linked_names(folder, markdown)?;
    if names.is_empty() { return Ok(()); }
    let from = directory(folder, false)?;
    ensure_gitignore(destination)?;
    let to = directory(destination, true)?;
    for name in names {
        let bytes = read(&from.join(&name)).map_err(|error| format!("{name}: {error}"))?;
        write(&to.join(&name), &bytes).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}

#[tauri::command]
pub(super) fn save_image(window: WebviewWindow, state: State<'_, AppState>, data: String) -> Result<String, String> {
    if data.len() > MAX_BYTES.div_ceil(3) * 4 { return Err("画像は16 MiBまでです".into()); }
    let bytes = STANDARD.decode(data).map_err(|_| "画像を読み取れませんでした")?;
    save_png(&window, &state, &bytes)
}

pub(super) fn save_png(window: &WebviewWindow, state: &AppState, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_BYTES || !png(bytes) { return Err("16 MiB以下のPNG画像を使ってください".into()); }
    let _writer = state.writes.lock().unwrap();
    let path = checked(state, &path_of_window(state, window)?)?;
    let filename = format!("{}.png", revision_of(bytes));
    let folder = parent(&path)?;
    ensure_gitignore(folder)?;
    write(&directory(folder, true)?.join(&filename), bytes)?;
    Ok(format!("{DIRECTORY}/{filename}"))
}

#[tauri::command]
pub(super) fn read_image(window: WebviewWindow, state: State<'_, AppState>, relative: String) -> Result<tauri::ipc::Response, String> {
    note_image(&window, &state, &relative).map(tauri::ipc::Response::new)
}

fn note_image(window: &WebviewWindow, state: &AppState, relative: &str) -> Result<Vec<u8>, String> {
    let path = checked(state, &path_of_window(state, window)?)?;
    image_for_note(&path, relative)
}

#[tauri::command]
pub(super) async fn read_image_from_list(window: WebviewWindow, state: State<'_, AppState>, path: String, relative: String) -> Result<tauri::ipc::Response, String> {
    if window.label() != "list" { return Err("付箋の一覧から開いてください".into()); }
    let path = checked(&state, &path)?;
    image_for_note(&path, &relative).map(tauri::ipc::Response::new)
}

fn image_for_note(path: &Path, relative: &str) -> Result<Vec<u8>, String> {
    let name = relative.strip_prefix("attachments/").filter(|name| NAME.is_match(name))
        .ok_or("attachments 内のPNG画像を指定してください")?;
    let dir = directory(parent(path)?, false)?;
    read(&dir.join(name))
}

struct ImageViewer {
    bytes: Vec<u8>,
    source: String,
    on_save: tauri::ipc::Channel<ViewerSave>,
    pending: Option<PendingViewerSave>,
    _closed: tauri::async_runtime::Sender<()>,
}

#[derive(Clone, serde::Serialize)]
pub(super) struct ViewerSave {
    viewer: String,
    attempt: u64,
    relative: String,
}

struct PendingViewerSave {
    attempt: u64,
    reply: tauri::async_runtime::Sender<Result<(), String>>,
}

#[derive(Default)]
pub(super) struct ImageViewers(std::sync::Mutex<std::collections::HashMap<String, ImageViewer>>);

pub(super) fn forget_viewer_source(app: &tauri::AppHandle, source: &str) {
    let state = app.state::<ImageViewers>();
    let mut viewers = state.0.lock().unwrap();
    for viewer in viewers.values_mut().filter(|viewer| viewer.source == source) {
        viewer.source.clear();
        viewer.pending.take();
    }
}

#[tauri::command]
pub(super) async fn open_image_viewer(window: WebviewWindow, state: State<'_, AppState>, relative: String, on_save: tauri::ipc::Channel<ViewerSave>) -> Result<(), String> {
    let bytes = note_image(&window, &state, &relative)?;
    let app = window.app_handle();
    let label = format!("image-{}", super::TEMP_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let (closed, mut result) = tauri::async_runtime::channel(1);
    app.state::<ImageViewers>().0.lock().unwrap().insert(label.clone(), ImageViewer {
        bytes, source: window.label().into(), on_save, pending: None, _closed: closed,
    });
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("image-viewer.html".into()))
        .title("添付画像")
        .center()
        .min_inner_size(280.0, 200.0)
        .resizable(true)
        .visible(false);
    let size = window.current_monitor().ok().flatten().map(|monitor| {
        let area = monitor.work_area().size;
        let scale = monitor.scale_factor();
        ((area.width as f64 / scale * 0.8).min(1100.0), (area.height as f64 / scale * 0.8).min(800.0))
    }).unwrap_or((900.0, 680.0));
    let viewer = match builder.inner_size(size.0, size.1).build() {
        Ok(viewer) => viewer,
        Err(error) => {
            app.state::<ImageViewers>().0.lock().unwrap().remove(&label);
            return Err(error.to_string());
        }
    };
    let app = app.clone();
    let key = label.clone();
    viewer.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            app.state::<ImageViewers>().0.lock().unwrap().remove(&key);
        }
    });
    if let Err(error) = viewer.show().and_then(|()| viewer.set_focus()) {
        let _ = viewer.destroy();
        return Err(error.to_string());
    }
    let _ = result.recv().await;
    Ok(())
}

#[tauri::command]
pub(super) fn read_viewer_image(window: WebviewWindow, viewers: State<'_, ImageViewers>, original: Option<bool>) -> Result<tauri::ipc::Response, String> {
    viewers.0.lock().unwrap().get(window.label()).map(|viewer| {
        if original == Some(true) {
            return overlay(&viewer.bytes).map(|(_, image)| image.to_vec()).unwrap_or_else(|| viewer.bytes.clone());
        }
        viewer.bytes.clone()
    })
        .map(tauri::ipc::Response::new)
        .ok_or_else(|| "画像を開けませんでした".into())
}

#[tauri::command]
pub(super) fn read_viewer_overlay(window: WebviewWindow, viewers: State<'_, ImageViewers>) -> Option<String> {
    let viewers = viewers.0.lock().unwrap();
    overlay(&viewers.get(window.label())?.bytes).map(|(json, _)| json.to_owned())
}

#[tauri::command]
pub(super) async fn save_viewer_annotation(
    window: WebviewWindow, state: State<'_, AppState>, data: String, layers: String,
) -> Result<(), String> {
    let app = window.app_handle();
    let viewers = app.state::<ImageViewers>();
    if data.len() > MAX_BYTES.div_ceil(3) * 4 { return Err("画像は16 MiBまでです".into()); }
    let rendered = STANDARD.decode(data).map_err(|_| "画像を読み取れませんでした")?;
    let (source, image) = {
        let viewers = viewers.0.lock().unwrap();
        let viewer = viewers.get(window.label()).ok_or("画像ビューアーが見つかりません")?;
        let original = overlay(&viewer.bytes).map_or(viewer.bytes.as_slice(), |(_, original)| original);
        (viewer.source.clone(), editable_image(&rendered, original, &layers)?)
    };
    let source = (!source.is_empty()).then(|| app.get_webview_window(&source)).flatten()
        .ok_or("元の付箋が閉じられました")?;
    let relative = save_png(&source, &state, &image)?;
    let attempt = super::TEMP_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (reply, mut result) = tauri::async_runtime::channel(1);
    {
        let mut viewers = viewers.0.lock().unwrap();
        let viewer = viewers.get_mut(window.label()).ok_or("画像ビューアーが閉じられました")?;
        if viewer.source.is_empty() { return Err("元の付箋が閉じられました".into()); }
        if viewer.pending.is_some() { return Err("保存中です".into()); }
        viewer.pending = Some(PendingViewerSave { attempt, reply });
        if let Err(error) = viewer.on_save.send(ViewerSave { viewer: window.label().into(), attempt, relative }) {
            viewer.pending.take();
            return Err(error.to_string());
        }
    }
    match tokio::time::timeout(std::time::Duration::from_secs(15), result.recv()).await {
        Ok(Some(saved)) => saved,
        Ok(None) => Err("付箋への保存を確認できませんでした".into()),
        Err(_) => {
            let mut viewers = viewers.0.lock().unwrap();
            if let Some(viewer) = viewers.get_mut(window.label()).filter(|viewer| {
                viewer.pending.as_ref().is_some_and(|pending| pending.attempt == attempt)
            }) {
                viewer.pending.take();
            }
            Err("付箋から保存結果が返りませんでした。もう一度保存してください".into())
        }
    }
}

#[tauri::command]
pub(super) fn finish_viewer_annotation(
    window: WebviewWindow, viewers: State<'_, ImageViewers>, viewer: String, attempt: u64, error: Option<String>,
) -> Result<(), String> {
    let reply = viewers.0.lock().unwrap().get_mut(&viewer)
        .filter(|viewer| viewer.source == window.label() &&
            viewer.pending.as_ref().is_some_and(|pending| pending.attempt == attempt))
        .and_then(|viewer| viewer.pending.take()).ok_or("保存中の画像が見つかりません")?;
    reply.reply.try_send(error.map_or(Ok(()), Err)).map_err(|error| error.to_string())
}

#[derive(serde::Serialize)]
pub(super) struct UnusedImage {
    folder: String,
    name: String,
}

fn unused_in_folder(folder: &Path, registered: &[PathBuf]) -> Result<Vec<String>, String> {
    let images = folder.join(DIRECTORY);
    if !images.try_exists().map_err(|error| error.to_string())? { return Ok(Vec::new()); }
    let images = directory(folder, false)?;
    let mut names = std::collections::HashSet::new();
    for entry in fs::read_dir(images).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let managed = name.strip_suffix(".png").is_some_and(|hash| {
            hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        });
        if managed && entry.file_type().map_err(|error| error.to_string())?.is_file() {
            names.insert(name);
        }
    }
    if names.is_empty() { return Ok(Vec::new()); }

    for (note_folder, location) in registered.iter().flat_map(|dir| [(dir, dir.clone()), (dir, dir.join(".trash"))]) {
        if !location.try_exists().map_err(|error| error.to_string())? { continue; }
        if location.canonicalize().map_err(|error| error.to_string())? != location {
            return Err("付箋のゴミ箱の場所を確認してください".into());
        }
        for entry in fs::read_dir(location).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            if !path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("md")) { continue; }
            if entry.file_type().map_err(|error| error.to_string())?.is_dir() { continue; }
            if path.canonicalize().map_err(|error| error.to_string())? != path {
                return Err("添付画像を確認できない付箋があります".into());
            }
            let (text, _) = super::read_snapshot(&path)?;
            let mut text = text.to_ascii_lowercase();
            if note_folder != folder {
                // A standard image link with its own local copy cannot reference this folder.
                // Keep ambiguous links (including cross-folder paths) as protective mentions.
                text = LINKS.replace_all(&text, |capture: &regex::Captures<'_>| {
                    let link = capture.get(1).unwrap().as_str();
                    if note_folder.join(link).is_file() { String::new() }
                    else { capture.get(0).unwrap().as_str().to_owned() }
                }).into_owned();
            }
            // A filename mention also protects reference-style links and Markdown edited elsewhere.
            names.retain(|name| !text.contains(name));
        }
    }
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_unstable();
    Ok(names)
}

fn registered_folders(state: &AppState) -> Result<Vec<(String, PathBuf)>, String> {
    let folders = state.cfg.lock().unwrap().folders.clone();
    folders.into_iter().filter_map(|folder| {
        let path = Path::new(&folder.path);
        match path.try_exists() {
            Ok(false) => None,
            Ok(true) => Some(super::registered_dir(state, &folder.path).map(|path| (folder.path, path))),
            Err(error) => Some(Err(error.to_string())),
        }
    }).collect()
}

#[tauri::command]
pub(super) fn unused_images(state: State<'_, AppState>) -> Result<Vec<UnusedImage>, String> {
    let folders = registered_folders(&state)?;
    let paths: Vec<_> = folders.iter().map(|(_, directory)| directory.clone()).collect();
    let mut unused = Vec::new();
    for (folder, directory) in folders {
        for name in unused_in_folder(&directory, &paths)? {
            unused.push(UnusedImage { folder: folder.clone(), name });
        }
    }
    Ok(unused)
}

#[tauri::command]
pub(super) fn trash_unused_images(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    images: std::collections::BTreeMap<String, Vec<String>>,
) -> Result<usize, String> {
    let _writer = state.writes.lock().unwrap();
    let paths: Vec<_> = registered_folders(&state)?.into_iter().map(|(_, path)| path).collect();
    let mut moves = Vec::new();
    for (folder, selected) in images {
        let directory = super::registered_dir(&state, &folder)?;
        let open = state.labels.lock().unwrap().iter().any(|(label, path)| {
            Path::new(path).parent() == Some(directory.as_path()) && app.get_webview_window(label).is_some()
        });
        if open {
            return Err(format!("{} の付箋を保存して閉じてから、もう一度確認してください", super::strip_unc(&folder)));
        }
        let current = unused_in_folder(&directory, &paths)?;
        let source = directory.join(DIRECTORY);
        moves.extend(current.into_iter().filter(|name| selected.contains(name))
            .map(|name| (source.clone(), name)));
    }
    let mut moved = 0;
    for (source, name) in moves {
        let result = (|| -> Result<(), String> {
            let trash = source.join(".trash");
            match fs::create_dir(&trash) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.to_string()),
            }
            if trash.canonicalize().map_err(|error| error.to_string())? != trash {
                return Err("画像のゴミ箱の場所を確認してください".into());
            }
            let original = source.join(&name);
            let bytes = read(&original)?;
            write(&trash.join(&name), &bytes)?;
            if read(&original)? != bytes { return Err("画像が変更されました".into()); }
            fs::remove_file(original).map_err(|error| error.to_string())
        })();
        result.map_err(|error| format!("{moved}件を移動しました。残りの処理を中断しました（{name}: {error}）"))?;
        moved += 1;
    }
    Ok(moved)
}

#[cfg(test)]
mod overlay_tests {
    use super::*;

    #[test]
    fn editable_png_keeps_the_rendered_pixels_and_carries_the_original_on_copy() {
        fn image(pixel: [u8; 3]) -> Vec<u8> {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder.write_header().unwrap().write_image_data(&pixel).unwrap();
            bytes
        }
        let original = image([200, 200, 200]);
        let rendered = image([200, 0, 0]);
        let layers = r##"[{"type":"text","text":"確認","color":"#c80000","start":[0,0],"size":12}]"##;
        let editable = editable_image(&rendered, &original, layers).unwrap();
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let source = root.join("source");
        let destination = root.join("destination");
        fs::create_dir_all(source.join(DIRECTORY)).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("attachments/edit.png"), &editable).unwrap();
        copy_linked(&source.join("note.md"), &destination, "![](attachments/edit.png)").unwrap();
        let stored = fs::read(destination.join("attachments/edit.png")).unwrap();
        assert_eq!(overlay(&stored), Some((layers, original.as_slice())));

        let mut reader = png::Decoder::new(io::Cursor::new(&stored)).read_info().unwrap();
        let mut pixels = [0; 3];
        reader.next_frame(&mut pixels).unwrap();
        assert_eq!(pixels, [200, 0, 0]);
        let mut damaged = stored;
        damaged[AFTER_IHDR + 9] ^= 1;
        assert_eq!(overlay(&damaged), None);
    }
}
