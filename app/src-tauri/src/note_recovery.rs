use super::*;
use std::sync::LazyLock;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, ProcessFailedEventHandler};

const MAX_LOG_BYTES: u64 = 64 * 1024;
static LOG_WRITE: Mutex<()> = Mutex::new(());
static DETECTED: LazyLock<Mutex<HashMap<String, NoteFailure>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NoteFailure {
    Unresponsive,
    RendererExited,
}

fn note_failure(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> Option<NoteFailure> {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => Some(NoteFailure::Unresponsive),
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => Some(NoteFailure::RendererExited),
        _ => None,
    }
}

pub(super) fn detected() -> HashMap<String, NoteFailure> {
    DETECTED.lock().unwrap().clone()
}

pub(super) fn clear_failure(label: &str) {
    DETECTED.lock().unwrap().remove(label);
}

fn failure_kind(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> &'static str {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => "BrowserProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "RenderProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => "RenderProcessUnresponsive",
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => "FrameRenderProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED => "UtilityProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED => "SandboxHelperProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => "GpuProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED => "PpapiPluginProcessExited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED => "PpapiBrokerProcessExited",
        _ => "UnknownProcessFailure",
    }
}

fn log_failure(path: &Path, timestamp: &str, kind: &str) -> std::io::Result<()> {
    let _guard = LOG_WRITE.lock().unwrap();
    let entry = format!("{timestamp}\t{kind}\n");
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path)?;
    if file.metadata()?.len() + entry.len() as u64 > MAX_LOG_BYTES {
        drop(file);
        atomic_write(path, entry.as_bytes()).map_err(std::io::Error::other)
    } else {
        file.write_all(entry.as_bytes())
    }
}

pub(super) fn watch_failures(window: &WebviewWindow, cfg_path: &Path) {
    let log = cfg_path.with_file_name("webview-failures.log");
    let label = window.label().to_owned();
    if let Err(error) = window.with_webview(move |view| {
        let result = unsafe {
            view.controller().CoreWebView2().and_then(|core| {
                // The WebView owns this subscription until the window is destroyed.
                let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
                    if let Some(args) = args { args.ProcessFailedKind(&mut kind)?; }
                    if let Some(failure) = note_failure(kind) {
                        DETECTED.lock().unwrap().insert(label.clone(), failure);
                    }
                    let kind = failure_kind(kind);
                    let timestamp = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false);
                    let log = log.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        if let Err(error) = log_failure(&log, &timestamp, kind) {
                            eprintln!("Could not record WebView2 failure: {error}");
                        }
                    });
                    Ok(())
                }));
                let mut token = 0;
                core.add_ProcessFailed(&handler, &mut token)
            })
        };
        if let Err(error) = result { eprintln!("Could not subscribe to WebView2 failures: {error}"); }
    }) {
        eprintln!("Could not access note WebView2: {error}");
    }
}

#[tauri::command]
pub(super) async fn reload_note_from_list(window: WebviewWindow, state: State<'_, AppState>, path: String) -> Result<(), String> {
    if window.label() != "list" { return Err("付箋の一覧から操作してください".into()); }
    let path = checked(&state, &path)?;
    let label = label_for(&path.to_string_lossy());
    let app = window.app_handle();
    let note = app.get_webview_window(&label).ok_or("付箋はすでに閉じています")?;
    if let Some(panel) = app.get_webview_window(&note_panel::label(&label)) {
        panel.destroy().map_err(|e| e.to_string())?;
    }
    let (done, result) = std::sync::mpsc::sync_channel(1);
    note.with_webview(move |view| {
        // Native Reload can run even when the editor cannot process JavaScript.
        let result = unsafe { view.controller().CoreWebView2().and_then(|core| core.Reload()) }
            .map_err(|e| e.to_string());
        let _ = done.send(result);
    }).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || result.recv_timeout(Duration::from_secs(3))).await
        .map_err(|e| e.to_string())?.map_err(|_| "再読み込みの応答を確認できませんでした".to_owned())??;
    state.quit_requested.store(false, Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_main_frame_renderer_failures_mark_the_note() {
        assert!(matches!(note_failure(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE), Some(NoteFailure::Unresponsive)));
        assert!(matches!(note_failure(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED), Some(NoteFailure::RendererExited)));
        assert!(note_failure(COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED).is_none());
        assert!(note_failure(COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED).is_none());
    }

    #[test]
    fn failure_log_contains_only_timestamp_and_kind_and_has_a_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("failures.log");
        let timestamp = "2026-12-23T09:12:15.000+09:00";
        let kind = failure_kind(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE);
        log_failure(&log, timestamp, kind).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), format!("{timestamp}\tRenderProcessUnresponsive\n"));
        fs::write(&log, vec![b'x'; MAX_LOG_BYTES as usize]).unwrap();
        log_failure(&log, timestamp, kind).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), format!("{timestamp}\tRenderProcessUnresponsive\n"));
    }
}
