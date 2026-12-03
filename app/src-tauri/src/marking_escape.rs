//! Reserve Alt+Escape only while a note's Alt marking preview is open.
use super::*;
use std::{
    sync::mpsc::{SyncSender, sync_channel},
    thread::JoinHandle,
};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{
            MOD_ALT, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE,
        },
        WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetForegroundWindow, GetMessageW, KillTimer, MSG, PM_NOREMOVE,
            PeekMessageW, PostThreadMessageW, SetTimer, WM_HOTKEY, WM_QUIT, WM_TIMER,
        },
    },
};

const HOTKEY_ID: i32 = 1;

struct Capture {
    thread_id: u32,
    worker: JoinHandle<()>,
    owner: String,
    hwnd: usize,
    serial: u32,
    cancelled: bool,
}

static ACTIVE: Mutex<Option<Capture>> = Mutex::new(None);

pub(super) fn arm(
    window: WebviewWindow,
    popup: usize,
    attachment: Option<usize>,
    serial: u32,
) -> Result<(), String> {
    let hwnd = window.hwnd().map_err(|err| err.to_string())?.0 as usize;
    let scope = scope(hwnd, Some(popup), attachment);
    let previous = {
        let mut active = ACTIVE.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|capture| capture.hwnd == hwnd && capture.serial == serial)
        {
            return Ok(());
        }
        active.take()
    };
    stop(previous);
    if !in_scope(&scope) {
        return Ok(());
    }

    let owner = window.label().to_owned();
    let (ready, registration) = sync_channel(0);
    let (published, start) = sync_channel(0);
    let worker = std::thread::Builder::new()
        .name("marking-escape".into())
        .spawn(move || run_hotkey(window, serial, scope, ready, start))
        .map_err(|err| err.to_string())?;
    let thread_id = registration
        .recv_timeout(Duration::from_millis(500))
        .map_err(|err| err.to_string())??;
    *ACTIVE.lock().unwrap() = Some(Capture {
        thread_id,
        worker,
        owner,
        hwnd,
        serial,
        cancelled: false,
    });
    published.send(()).map_err(|err| err.to_string())?;
    Ok(())
}

fn run_hotkey(
    window: WebviewWindow,
    serial: u32,
    scope: [usize; 3],
    ready: SyncSender<Result<u32, String>>,
    start: std::sync::mpsc::Receiver<()>,
) {
    let mut message = MSG::default();
    let no_window = std::ptr::null_mut();
    // Create the message queue before publishing the thread ID used by stop().
    unsafe {
        PeekMessageW(&mut message, no_window, 0, 0, PM_NOREMOVE);
    }
    if unsafe {
        RegisterHotKey(
            no_window,
            HOTKEY_ID,
            MOD_ALT | MOD_NOREPEAT,
            u32::from(VK_ESCAPE),
        )
    } == 0
    {
        let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
        return;
    }

    // A native timer releases the global registration even if the renderer
    // misses blur, disappears, or never asks to close the panel.
    let timer = unsafe { SetTimer(no_window, 0, 32, None) };
    if timer == 0 {
        let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
        unsafe {
            UnregisterHotKey(no_window, HOTKEY_ID);
        }
        return;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(31);
    let thread_id = unsafe { GetCurrentThreadId() };
    if ready.send(Ok(thread_id)).is_ok() && start.recv().is_ok() {
        while unsafe { GetMessageW(&mut message, no_window, 0, 0) } > 0 {
            let expired = message.message == WM_TIMER
                && (!in_scope(&scope) || std::time::Instant::now() >= deadline);
            if expired || (message.message == WM_HOTKEY && message.wParam == HOTKEY_ID as usize) {
                notify_cancel(&window, serial, thread_id);
                break;
            }
        }
    }
    unsafe {
        KillTimer(no_window, timer);
        UnregisterHotKey(no_window, HOTKEY_ID);
    }
}

fn notify_cancel(window: &WebviewWindow, serial: u32, thread_id: u32) {
    {
        let mut active = ACTIVE.lock().unwrap();
        let Some(capture) = active.as_mut().filter(|c| c.thread_id == thread_id) else {
            return;
        };
        capture.cancelled = true;
    }
    let target = window.clone();
    tauri::async_runtime::spawn(async move {
        let _ = target.emit_to(target.label(), "sticky-marking-cancelled", serial);
    });
}

pub(super) fn cancelled(hwnd: usize, serial: u32) -> bool {
    ACTIVE.lock().unwrap().as_ref().is_some_and(|capture| {
        capture.hwnd == hwnd && capture.serial == serial && capture.cancelled
    })
}

fn native_root(hwnd: usize) -> usize {
    unsafe { GetAncestor(hwnd as _, GA_ROOT) as usize }
}

pub(super) fn scope(source: usize, popup: Option<usize>, attachment: Option<usize>) -> [usize; 3] {
    [
        native_root(source),
        popup.map(native_root).unwrap_or(0),
        attachment.map(native_root).unwrap_or(0),
    ]
}

pub(super) fn in_scope(scope: &[usize; 3]) -> bool {
    let foreground = native_root(unsafe { GetForegroundWindow() } as usize);
    foreground != 0 && scope.contains(&foreground)
}

pub(super) fn release(owner: &str, serial: Option<u32>) {
    let previous = {
        let mut active = ACTIVE.lock().unwrap();
        if !active
            .as_ref()
            .is_some_and(|c| c.owner == owner && serial.is_none_or(|serial| c.serial == serial))
        {
            return;
        }
        active.take()
    };
    stop(previous);
}

fn stop(capture: Option<Capture>) {
    if let Some(capture) = capture {
        if unsafe { PostThreadMessageW(capture.thread_id, WM_QUIT, 0, 0) } != 0 {
            let _ = capture.worker.join();
        }
    }
}
