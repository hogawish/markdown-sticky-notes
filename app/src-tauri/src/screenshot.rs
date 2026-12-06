//! User-initiated selection on the Windows desktop. Only the selected pixels
//! are read into memory, after the selection window is removed.
use super::*;
use std::{
    cell::Cell,
    ffi::c_void,
    ptr::{null, null_mut},
    sync::atomic::AtomicUsize,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    },
    Graphics::{Dwm::DwmFlush, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE},
        WindowsAndMessaging::*,
    },
};

const CLASS: *const u16 = windows_sys::w!("MarkdownStickyNotes.CaptureRegion");
const MAX_PIXELS: usize = 24 * 1024 * 1024;
static SOURCE: AtomicUsize = AtomicUsize::new(0);

pub(super) fn hides_note(hwnd: usize) -> bool {
    SOURCE.load(Ordering::Acquire) == hwnd
}

struct Source {
    hwnd: usize,
    focus_after: Option<usize>,
}
impl Drop for Source {
    fn drop(&mut self) {
        SOURCE.store(0, Ordering::Release);
        unsafe {
            let hwnd = self.hwnd as HWND;
            if IsWindow(hwnd) != 0 && !follow::parked(self.hwnd) {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                if self.focus_after == Some(GetForegroundWindow() as usize) {
                    SetForegroundWindow(hwnd);
                }
            }
        }
        follow::wake();
    }
}

struct Picker {
    bounds: RECT,
    source: HWND,
    start: Cell<Option<POINT>>,
    rect: Cell<Option<RECT>>,
    result: Cell<Option<RECT>>,
    return_focus: Cell<bool>,
    started: std::time::Instant,
}

fn selection(bounds: RECT, a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x).clamp(bounds.left, bounds.right),
        top: a.y.min(b.y).clamp(bounds.top, bounds.bottom),
        right: a.x.max(b.x).clamp(bounds.left, bounds.right),
        bottom: a.y.max(b.y).clamp(bounds.top, bounds.bottom),
    }
}

fn mouse_position(bounds: RECT, lparam: LPARAM) -> Option<POINT> {
    // Mouse messages normally carry signed client coordinates.
    if bounds.right - bounds.left <= i16::MAX as i32
        && bounds.bottom - bounds.top <= i16::MAX as i32
    {
        return Some(POINT {
            x: bounds.left + lparam as i16 as i32,
            y: bounds.top + (lparam >> 16) as i16 as i32,
        });
    }
    let mut cursor = POINT::default();
    (unsafe { GetCursorPos(&mut cursor) } != 0).then_some(cursor)
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Picker;
        let Some(picker) = ptr.as_ref() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_LBUTTONDOWN => {
                if let Some(cursor) = mouse_position(picker.bounds, lparam) {
                    picker.start.set(Some(cursor));
                    SetCapture(hwnd);
                }
            }
            WM_MOUSEMOVE | WM_LBUTTONUP => {
                if let Some(start) = picker.start.get() {
                    if let Some(cursor) = mouse_position(picker.bounds, lparam) {
                        let rect = selection(picker.bounds, start, cursor);
                        if msg == WM_LBUTTONUP {
                            if rect.right - rect.left >= 2 && rect.bottom - rect.top >= 2 {
                                picker.result.set(Some(rect));
                            }
                            picker.return_focus.set(true);
                            DestroyWindow(hwnd);
                        } else {
                            let dirty = [picker.rect.replace(Some(rect)), Some(rect)];
                            for mut area in dirty.into_iter().flatten() {
                                OffsetRect(&mut area, -picker.bounds.left, -picker.bounds.top);
                                InflateRect(&mut area, 2, 2);
                                InvalidateRect(hwnd, &area, 0);
                            }
                        }
                    }
                }
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                FillRect(dc, &paint.rcPaint, GetStockObject(BLACK_BRUSH) as HBRUSH);
                if let Some(mut rect) = picker.rect.get() {
                    OffsetRect(&mut rect, -picker.bounds.left, -picker.bounds.top);
                    FillRect(dc, &rect, GetStockObject(WHITE_BRUSH) as HBRUSH);
                }
                EndPaint(hwnd, &paint);
            }
            WM_ERASEBKGND => return 1,
            WM_KEYDOWN if wparam == VK_ESCAPE as usize => {
                picker.return_focus.set(true);
                DestroyWindow(hwnd);
            }
            WM_RBUTTONDOWN => {
                picker.return_focus.set(true);
                DestroyWindow(hwnd);
            }
            WM_CLOSE | WM_DISPLAYCHANGE => {
                DestroyWindow(hwnd);
            }
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            WM_ACTIVATE if (wparam & 0xffff) == WA_INACTIVE as usize => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            WM_TIMER
                if IsWindow(picker.source) == 0
                    || picker.started.elapsed() >= Duration::from_secs(120) =>
            {
                DestroyWindow(hwnd);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        0
    }
}

fn pick_region(source: HWND) -> Result<(Option<RECT>, bool), String> {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err("画面の範囲を取得できません".into());
        }
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let picker = Picker {
            bounds: RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            },
            source,
            start: Cell::new(None),
            rect: Cell::new(None),
            result: Cell::new(None),
            return_focus: Cell::new(false),
            started: std::time::Instant::now(),
        };
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            CLASS,
            windows_sys::w!("スクショの範囲を選択"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            (&picker as *const Picker).cast::<c_void>(),
        );
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if SetLayeredWindowAttributes(hwnd, 0, 80, LWA_ALPHA) == 0
            || SetTimer(hwnd, 1, 250, None) == 0
        {
            let error = std::io::Error::last_os_error().to_string();
            DestroyWindow(hwnd);
            return Err(error);
        }
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            DestroyWindow(hwnd);
            return Err("範囲選択を前面に出せませんでした".into());
        }
        follow::hide(source as usize);
        let mut message = MSG::default();
        while IsWindow(hwnd) != 0 && GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        ReleaseCapture();
        Ok((picker.result.get(), picker.return_focus.get()))
    }
}

fn capture_region(rect: RECT) -> Result<Vec<u8>, String> {
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .filter(|pixels| *pixels <= MAX_PIXELS)
        .ok_or("選んだ範囲が広すぎます")?;
    let mut rgb = Vec::with_capacity(pixels * 3);
    unsafe {
        // Wait for the compositor to drop the selection overlay.
        DwmFlush();
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err("画面を読み取れませんでした".into());
        }
        let memory = CreateCompatibleDC(screen);
        let mut bitmap = BITMAPINFO::default();
        bitmap.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bitmap.bmiHeader.biWidth = width;
        bitmap.bmiHeader.biHeight = -height;
        bitmap.bmiHeader.biPlanes = 1;
        bitmap.bmiHeader.biBitCount = 32;
        let mut bits = null_mut();
        let dib = CreateDIBSection(screen, &bitmap, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut copied = false;
        if !memory.is_null() && !dib.is_null() && !bits.is_null() {
            let old = SelectObject(memory, dib);
            copied = BitBlt(
                memory,
                0,
                0,
                width,
                height,
                screen,
                rect.left,
                rect.top,
                SRCCOPY | CAPTUREBLT,
            ) != 0;
            if copied {
                GdiFlush();
                for bgra in
                    std::slice::from_raw_parts(bits.cast::<u8>(), pixels * 4).chunks_exact(4)
                {
                    rgb.extend_from_slice(&[bgra[2], bgra[1], bgra[0]]);
                }
            }
            SelectObject(memory, old);
        }
        if !dib.is_null() {
            DeleteObject(dib);
        }
        if !memory.is_null() {
            DeleteDC(memory);
        }
        ReleaseDC(null_mut(), screen);
        if !copied {
            return Err("画面を撮影できませんでした".into());
        }
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&rgb))
        .map_err(|error| error.to_string())?;
    if bytes.len() > attachments::MAX_BYTES {
        return Err("画像は16 MiBまでです。範囲を狭くしてください".into());
    }
    Ok(bytes)
}

#[tauri::command]
pub(super) async fn capture_note_image(window: WebviewWindow) -> Result<Option<String>, String> {
    let app = window.app_handle().clone();
    let state = app.state::<AppState>();
    path_of_window(&state, &window)?;
    let hwnd = window.hwnd().map_err(|error| error.to_string())?.0 as usize;
    if follow::parked(hwnd) {
        return Err("付箋を開いてから撮影してください".into());
    }
    let image = tauri::async_runtime::spawn_blocking(move || -> Result<Option<Vec<u8>>, String> {
        SOURCE
            .compare_exchange(0, hwnd, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "すでにスクショの範囲を選択しています")?;
        let mut source = Source { hwnd, focus_after: None };
        let dpi =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let result = pick_region(hwnd as HWND).and_then(|(rect, return_focus)| {
            // A deliberate finish can restore the source. A focus-loss
            // cancellation or a subsequent app switch must leave focus alone.
            if return_focus {
                source.focus_after = Some(unsafe { GetForegroundWindow() } as usize);
            }
            rect.map(capture_region).transpose()
        });
        if !dpi.is_null() {
            unsafe {
                SetThreadDpiAwarenessContext(dpi);
            }
        }
        drop(source);
        result
    })
    .await
    .map_err(|error| error.to_string())??;
    let Some(image) = image else {
        return Ok(None);
    };
    attachments::save_png(&window, &state, &image).map(Some)
}
