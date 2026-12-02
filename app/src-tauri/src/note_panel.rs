use super::*;

pub(super) fn label(note: &str) -> String { format!("panel-{note}") }

pub(super) fn build(
    app: &AppHandle,
    source: &str,
    url: tauri::Url,
    features: tauri::webview::NewWindowFeatures,
) -> tauri::webview::NewWindowResponse<tauri::Wry> {
    use tauri::webview::NewWindowResponse;
    if url.as_str() != "about:blank" { return NewWindowResponse::Deny; }
    match WebviewWindowBuilder::new(app, label(source), WebviewUrl::External(url))
        .window_features(features)
        .title("付箋メニュー")
        .inner_size(280.0, 240.0)
        .decorations(false).resizable(false).skip_taskbar(true).always_on_top(true)
        .visible(false).focused(false)
        .on_navigation(|url| url.as_str() == "about:blank")
        .build()
    {
        Ok(window) => NewWindowResponse::Create { window },
        Err(error) => { eprintln!("Could not open note panel: {error}"); NewWindowResponse::Deny }
    }
}

fn validate_source(state: &AppState, window: &WebviewWindow) -> Result<(), String> {
    if note_shelf::is_shelf(window.label()) { return Ok(()); }
    path_of_window(state, window).map(|_| ())
}

fn source_pixels(window: &WebviewWindow, pixel_ratio: Option<f64>) -> Result<f64, String> {
    match pixel_ratio.filter(|scale| (0.25..=8.0).contains(scale)) {
        Some(scale) => Ok(scale),
        None => window.scale_factor().map_err(|e| e.to_string()),
    }
}

async fn on_panel_thread(
    window: &WebviewWindow,
    operation: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let (done, result) = std::sync::mpsc::sync_channel(1);
    window.run_on_main_thread(move || { let _ = done.send(operation()); })
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || result.recv()).await
        .map_err(|e| e.to_string())?.map_err(|e| e.to_string())?
}

#[tauri::command]
pub(super) async fn track_marking_pointer(
    window: WebviewWindow, state: State<'_, AppState>, x: f64, y: f64, serial: u32, input: &str,
    pixel_ratio: Option<f64>,
) -> Result<Option<(f64, f64, bool)>, String> {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_MENU},
            WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, IsWindow, SM_SWAPBUTTON},
        },
    };

    validate_source(&state, &window)?;
    let input = match input {
        "alt" => VK_MENU,
        "middle" => VK_MBUTTON,
        "right" => unsafe { if GetSystemMetrics(SM_SWAPBUTTON) == 0 { VK_RBUTTON } else { VK_LBUTTON } },
        _ => return Err("不明なマウスメニュー入力です".into()),
    };
    if (unsafe { GetAsyncKeyState(i32::from(input)) }) >= 0 { return Ok(None); }
    let scale = source_pixels(&window, pixel_ratio)?;
    let origin = window.inner_position().map_err(|e| e.to_string())?;
    // The press used to place the popup is also the anchor for native motion.
    let anchor = (f64::from(origin.x) + x * scale, f64::from(origin.y) + y * scale);
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as usize;

    // A separate popup can receive the release before the note's WebView sees it.
    // Track just this press in screen coordinates, even when the pointer leaves both windows.
    tauri::async_runtime::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut previous = None;
        while (input == VK_MBUTTON || std::time::Instant::now() < deadline) && unsafe { IsWindow(hwnd as _) } != 0 {
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor) } == 0 { break; }
            let delta = ((f64::from(cursor.x) - anchor.0) / scale, (f64::from(cursor.y) - anchor.1) / scale);
            if (unsafe { GetAsyncKeyState(i32::from(input)) }) >= 0 {
                let alt_down = (unsafe { GetAsyncKeyState(i32::from(VK_MENU)) }) < 0;
                return Some((delta.0, delta.1, alt_down));
            }
            if previous != Some(delta) {
                let _ = window.emit("sticky-marking-motion", (serial, delta.0, delta.1));
                previous = Some(delta);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        None
    }).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub(super) async fn show_note_panel(
    window: WebviewWindow,
    state: State<'_, AppState>,
    x: i32, y: i32, width: i32, height: i32, focus: bool, centered: Option<bool>, preview: Option<bool>,
    pixel_ratio: Option<f64>, keep_focus: Option<bool>,
) -> Result<(f64, f64, f64), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    };
    validate_source(&state, &window)?;
    let app = window.app_handle();
    let panel = app.get_webview_window(&label(window.label())).ok_or("メニューの窓が見つかりません")?;
    let origin = window.inner_position().map_err(|e| e.to_string())?;
    let source_scale = source_pixels(&window, pixel_ratio)?;
    let anchor = (
        origin.x.saturating_add((x as f64 * source_scale).round() as i32),
        origin.y.saturating_add((y as f64 * source_scale).round() as i32),
    );
    let monitor = app.monitor_from_point(anchor.0 as f64, anchor.1 as f64)
        .map_err(|e| e.to_string())?.or(window.current_monitor().map_err(|e| e.to_string())?)
        .ok_or("メニューを置く画面が見つかりません")?;
    let area = work_rect(&monitor);
    let scale = monitor.scale_factor();
    let pixels = |value: i32| (value as f64 * scale).round() as i32;
    let width = pixels(width.clamp(160, 480)).min(area.w).max(1);
    let height = pixels(height.clamp(24, 1000)).min(area.h).max(1);
    let (left, top) = if centered == Some(true) {
        (anchor.0.saturating_sub(width / 2), anchor.1.saturating_sub(height / 2))
    } else {
        let top = if anchor.1.saturating_add(height) <= area.y + area.h { anchor.1 } else { anchor.1.saturating_sub(height) };
        (anchor.0, top)
    };
    let x = left.clamp(area.x, area.x + area.w.saturating_sub(width).max(0));
    let y = top.clamp(area.y, area.y + area.h.saturating_sub(height).max(0));
    panel.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string())?;
    panel.set_size(PhysicalSize::new(width as u32, height as u32)).map_err(|e| e.to_string())?;
    if focus || preview == Some(true) || keep_focus == Some(true) {
        let hwnd = panel.hwnd().map_err(|e| e.to_string())?.0 as usize;
        panel.set_focusable(focus).map_err(|e| e.to_string())?;
        panel.set_ignore_cursor_events(preview == Some(true)).map_err(|e| e.to_string())?;
        // Passive panels are shown without activating them. Only gesture
        // previews let the mouse pass through; the block menu accepts clicks.
        if focus { panel.show().map_err(|e| e.to_string())?; }
        let flags = if focus { 0 } else { SWP_SHOWWINDOW };
        on_panel_thread(&panel, move || {
            let raised = unsafe {
                SetWindowPos(hwnd as _, HWND_TOPMOST, 0, 0, 0, 0,
                    flags | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE)
            };
            if raised == 0 { return Err(std::io::Error::last_os_error().to_string()); }
            Ok(())
        }).await?;
        if focus { panel.set_focus().map_err(|e| e.to_string())?; }
    }
    Ok(((f64::from(anchor.0) - f64::from(x)) / scale,
        (f64::from(anchor.1) - f64::from(y)) / scale, source_scale / scale))
}

#[tauri::command]
pub(super) async fn hide_note_panel(window: WebviewWindow) -> Result<(), String> {
    if !window.label().starts_with("note-") && !note_shelf::is_shelf(window.label()) {
        return Err("付箋から操作してください".into());
    }
    if let Some(panel) = window.app_handle().get_webview_window(&label(window.label())) {
        panel.hide().map_err(|e| e.to_string())?;
        // Native previews bypass Tauri's visibility cache. Hide those too.
        let hwnd = panel.hwnd().map_err(|e| e.to_string())?.0 as usize;
        on_panel_thread(&panel, move || {
            follow::hide(hwnd);
            Ok(())
        }).await?;
    }
    Ok(())
}
