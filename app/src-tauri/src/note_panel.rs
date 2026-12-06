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
        .visible(false).focused(false).focusable(false)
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

#[tauri::command]
pub(super) fn note_panel_has_focus(window: WebviewWindow, state: State<'_, AppState>) -> Result<bool, String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    validate_source(&state, &window)?;
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() {
        return Ok(false);
    }
    let panel = window.app_handle().get_webview_window(&label(window.label()));
    Ok(window.hwnd().is_ok_and(|hwnd| hwnd.0 == foreground)
        || panel.is_some_and(|panel| panel.hwnd().is_ok_and(|hwnd| hwnd.0 == foreground)))
}

fn linked_window(state: &AppState, window: &WebviewWindow) -> Option<usize> {
    let path = path_of_window(state, window).ok()?;
    let (root, target) = {
        let cfg = state.cfg.lock().unwrap();
        let root = note_parent::root(&cfg, &path)?;
        let target = cfg.notes.get(&root)?.attachment.as_ref()?.target.clone();
        (root, target)
    };
    (window.app_handle().get_webview_window(&label_for(&root)).is_some() && follow::valid(&target))
        .then_some(target.hwnd)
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum MarkingPointerEnd {
    Released(f64, f64, bool),
    Cancelled,
}

#[tauri::command]
pub(super) async fn track_marking_pointer(
    window: WebviewWindow, state: State<'_, AppState>, x: f64, y: f64, serial: u32, input: &str,
    pixel_ratio: Option<f64>,
) -> Result<Option<MarkingPointerEnd>, String> {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_MENU},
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
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
    let popup = window.app_handle().get_webview_window(&label(window.label()))
        .and_then(|panel| panel.hwnd().ok()).map(|hwnd| hwnd.0 as usize);
    let scope = marking_escape::scope(hwnd, popup, linked_window(&state, &window));
    if !marking_escape::in_scope(&scope) || marking_escape::cancelled(hwnd, serial) {
        return Ok(Some(MarkingPointerEnd::Cancelled));
    }
    if (unsafe { GetAsyncKeyState(i32::from(input)) }) >= 0 { return Ok(None); }
    let scale = source_pixels(&window, pixel_ratio)?;
    let origin = window.inner_position().map_err(|e| e.to_string())?;
    // The press used to place the popup is also the anchor for native motion.
    let anchor = (f64::from(origin.x) + x * scale, f64::from(origin.y) + y * scale);

    // A separate popup can receive the release before the note's WebView sees it.
    // Track just this press in screen coordinates, even when the pointer leaves both windows.
    tauri::async_runtime::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut previous = None;
        while (input == VK_MBUTTON || std::time::Instant::now() < deadline) && unsafe { IsWindow(hwnd as _) } != 0 {
            if !marking_escape::in_scope(&scope) || marking_escape::cancelled(hwnd, serial) ||
                (unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE)) }) < 0 {
                return Some(MarkingPointerEnd::Cancelled);
            }
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor) } == 0 { break; }
            let delta = ((f64::from(cursor.x) - anchor.0) / scale, (f64::from(cursor.y) - anchor.1) / scale);
            if (unsafe { GetAsyncKeyState(i32::from(input)) }) >= 0 {
                let alt_down = (unsafe { GetAsyncKeyState(i32::from(VK_MENU)) }) < 0;
                return Some(MarkingPointerEnd::Released(delta.0, delta.1, alt_down));
            }
            if previous != Some(delta) {
                let _ = window.emit_to(window.label(), "sticky-marking-motion", (serial, delta.0, delta.1));
                previous = Some(delta);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        Some(MarkingPointerEnd::Cancelled)
    }).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub(super) async fn show_note_panel(
    window: WebviewWindow,
    state: State<'_, AppState>,
    x: i32, y: i32, width: i32, height: i32, focus: bool, centered: Option<bool>, preview: Option<bool>,
    pixel_ratio: Option<f64>, keep_focus: Option<bool>, marking_serial: Option<u32>, marking_alt: Option<bool>,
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
        let source = window.clone();
        let marking = marking_serial.filter(|_| preview == Some(true) && marking_alt == Some(true))
            .map(|serial| (serial, linked_window(&state, &window)));
        on_panel_thread(&panel, move || {
            if let Some((serial, attachment)) = marking {
                if let Err(error) = marking_escape::arm(source, hwnd, attachment, serial) {
                    eprintln!("Could not capture marking-menu Escape: {error}");
                }
            }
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
pub(super) async fn hide_note_panel(window: WebviewWindow, marking_serial: Option<u32>, focus_note: Option<bool>) -> Result<(), String> {
    if !window.label().starts_with("note-") && !note_shelf::is_shelf(window.label()) {
        return Err("付箋から操作してください".into());
    }
    let owner = window.label().to_owned();
    if let Some(panel) = window.app_handle().get_webview_window(&label(&owner)) {
        let hwnd = panel.hwnd().map_err(|e| e.to_string())?.0 as usize;
        if let Some(serial) = marking_serial {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SetWindowPos, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
                SWP_NOSIZE, SWP_NOZORDER,
            };
            // The gesture preview was shown natively without activation. Hide
            // it the same way, so Windows doesn't activate the next window.
            return on_panel_thread(&panel, move || {
                let hidden = unsafe {
                    SetWindowPos(hwnd as _, std::ptr::null_mut(), 0, 0, 0, 0,
                        SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOMOVE | SWP_NOSIZE)
                };
                marking_escape::release(&owner, Some(serial));
                if hidden == 0 { return Err(std::io::Error::last_os_error().to_string()); }
                Ok(())
            }).await;
        }
        if focus_note == Some(true) {
            let source = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
            on_panel_thread(&panel, move || {
                use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
                unsafe {
                    if GetForegroundWindow() == hwnd as _ {
                        SetForegroundWindow(source as _);
                    }
                }
                Ok(())
            }).await?;
        }
        panel.hide().map_err(|e| e.to_string())?;
        // Passive panels are shown outside Tauri's visibility cache as well.
        on_panel_thread(&panel, move || {
            follow::hide(hwnd);
            Ok(())
        }).await?;
    }
    Ok(())
}
