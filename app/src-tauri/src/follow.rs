//! Windows context: only window geometry/identity, never application contents.
use serde::{Deserialize, Serialize};
use windows_sys::Win32::{Foundation::*, System::Threading::*, UI::WindowsAndMessaging::*};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK,SetWinEventHook,UnhookWinEvent};

static FOREGROUND_WAKE:std::sync::OnceLock<std::sync::mpsc::SyncSender<()>>=std::sync::OnceLock::new();
pub fn wake(){if let Some(sender)=FOREGROUND_WAKE.get(){let _=sender.try_send(());}}
unsafe extern "system" fn foreground_changed(_:HWINEVENTHOOK,_:u32,_:HWND,_:i32,_:i32,_:u32,_:u32){
    if let Some(sender)=FOREGROUND_WAKE.get(){let _=sender.try_send(());}
}

/// Wake the existing geometry worker on app activation and move/resize end, without reading input
/// or application contents. The bounded channel coalesces rapid focus changes.
pub fn foreground_changes()->std::sync::mpsc::Receiver<()> {
    let (sender,receiver)=std::sync::mpsc::sync_channel(1);
    assert!(FOREGROUND_WAKE.set(sender).is_ok(),"foreground watcher starts once");
    std::thread::spawn(||unsafe{
        let hooks=[EVENT_SYSTEM_FOREGROUND,EVENT_SYSTEM_MOVESIZEEND].map(|event|
            SetWinEventHook(event,event,std::ptr::null_mut(),Some(foreground_changed),0,0,WINEVENT_OUTOFCONTEXT));
        if hooks.iter().all(|hook|hook.is_null()){eprintln!("Window notifications unavailable; geometry sampling remains active");return;}
        let mut message=MSG::default();
        while GetMessageW(&mut message,std::ptr::null_mut(),0,0)>0{TranslateMessage(&message);DispatchMessageW(&message);}
        for hook in hooks {if !hook.is_null(){UnhookWinEvent(hook);}}
    });
    receiver
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Target {
    pub hwnd: usize,
    pub pid: u32,
    pub born: String,
    pub title: String,
}

impl Target {
    pub fn same_window(&self, other: &Self) -> bool {
        self.hwnd == other.hwnd && self.pid == other.pid && self.born == other.born
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Binding {
    pub target: Target,
    pub right: i32,
    pub top: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }

pub fn process_birth(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() { return None; }
        let mut times = [FILETIME::default(); 4];
        let ok = GetProcessTimes(h, &mut times[0], &mut times[1], &mut times[2], &mut times[3]);
        CloseHandle(h);
        (ok != 0).then(|| (((times[0].dwHighDateTime as u64) << 32) | times[0].dwLowDateTime as u64).to_string())
    }
}

pub fn inspect(hwnd: usize) -> Option<Target> {
    inspect_window(hwnd,false)
}

fn inspect_window(hwnd: usize, allow_own: bool) -> Option<Target> {
    unsafe {
        let h = hwnd as HWND;
        if IsWindow(h) == 0 { return None; }
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == std::process::id() && !allow_own { return None; }
        let mut title = [0u16; 1024];
        let len = GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32);
        Some(Target { hwnd, pid, born: process_birth(pid)?, title: String::from_utf16_lossy(&title[..len.max(0) as usize]) })
    }
}

pub fn valid(target: &Target) -> bool {
    inspect(target.hwnd).is_some_and(|now| now.pid == target.pid && now.born == target.born)
}

pub fn application_name(target:&Target)->Option<String> {
    unsafe {
        let h=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,0,target.pid);
        if h.is_null(){return None;}
        let mut buffer=[0u16;32768];let mut size=buffer.len() as u32;
        let ok=QueryFullProcessImageNameW(h,0,buffer.as_mut_ptr(),&mut size);CloseHandle(h);
        if ok==0{return None;}
        Some(String::from_utf16_lossy(&buffer[..size as usize]).rsplit('\\').next()?.to_lowercase())
    }
}

pub fn display_app(target: &Target) -> String {
    let names = [
        ("chrome.exe", "Google Chrome"),
        ("msedge.exe", "Microsoft Edge"),
        ("firefox.exe", "Mozilla Firefox"),
        ("code.exe", "Visual Studio Code"),
        ("code - insiders.exe", "Visual Studio Code - Insiders"),
        ("explorer.exe", "エクスプローラー"),
        ("slack.exe", "Slack"),
        ("codex.exe", "Codex"),
        ("claude.exe", "Claude"),
        ("chatgpt.exe", "ChatGPT"),
    ];
    let executable = valid(target).then(|| application_name(target)).flatten();
    for (process, name) in names {
        if executable.as_deref() == Some(process) || target.title == name
            || target.title.strip_suffix(name).is_some_and(|prefix| prefix.ends_with(" - ") || prefix.ends_with(" — "))
        {
            return name.into();
        }
    }
    executable.and_then(|name| name.strip_suffix(".exe").map(str::to_owned))
        .unwrap_or_default()
}

static PICKING:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
pub fn is_picking()->bool {PICKING.load(std::sync::atomic::Ordering::SeqCst)}
static PICK_CANCEL:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
pub fn cancel_pick(){PICK_CANCEL.store(true,std::sync::atomic::Ordering::SeqCst);}

/// Transient picker: only mouse-button state and Escape, for at most 30 seconds.
/// No hook, cursor replacement, input logging or long-lived listener.
pub fn pick_next_window()->Result<Target,String> {
    pick_window_click().map(|(target, _)| target)
}

pub fn pick_window_click() -> Result<(Target, (i32, i32)), String> {
    pick_window_click_allowing(std::collections::HashSet::new())
}

pub fn pick_window_click_allowing(own_notes: std::collections::HashSet<usize>) -> Result<(Target,(i32,i32)),String> {
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState,VK_LBUTTON,VK_RBUTTON,VK_ESCAPE};
    if PICKING.compare_exchange(false,true,Ordering::SeqCst,Ordering::SeqCst).is_err(){return Err("別の付箋でウィンドウを選択中です。Escで中止できます".into())}
    struct Reset;impl Drop for Reset{fn drop(&mut self){PICKING.store(false,Ordering::SeqCst);}}
    let _reset=Reset;
    PICK_CANCEL.store(false,Ordering::SeqCst);
    let button=unsafe{if GetSystemMetrics(SM_SWAPBUTTON)!=0{VK_RBUTTON}else{VK_LBUTTON}} as i32;
    let started=std::time::Instant::now();
    let mut was_down=true; // Ignore the click that started the picker until it is released.
    let mut selected=None;
    while started.elapsed()<std::time::Duration::from_secs(30) {
        unsafe {
            if PICK_CANCEL.load(Ordering::SeqCst) || GetAsyncKeyState(VK_ESCAPE as i32)<0{return Err("cancelled".into())}
            let down=GetAsyncKeyState(button)<0;
            if !down {
                if let Some(target)=selected.take(){return Ok(target)}
            } else if !was_down {
                let mut point=POINT::default();
                if GetCursorPos(&mut point)!=0 {
                    let hit=WindowFromPoint(point);let direct=GetAncestor(hit,GA_ROOT);
                    let root=if own_notes.contains(&(direct as usize)){direct}else{GetAncestor(hit,GA_ROOTOWNER)};
                    if !root.is_null() && root!=GetDesktopWindow() && root!=GetShellWindow() && IsWindowVisible(root)!=0 {
                        let mut class=[0u16;128];let n=GetClassNameW(root,class.as_mut_ptr(),class.len() as i32);
                        let name=String::from_utf16_lossy(&class[..n.max(0) as usize]);
                        if !["Progman","WorkerW","Shell_TrayWnd","Shell_SecondaryTrayWnd"].contains(&name.as_str()) {
                            selected=inspect_window(root as usize,own_notes.contains(&(root as usize))).filter(|t|!t.title.is_empty())
                                .map(|target| (target, (point.x, point.y)));
                        }
                    }
                }
            }
            was_down=down;
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    Err("選択を終了しました。もう一度🔗を押して、貼付先をクリックしてください".into())
}

pub fn candidates() -> Vec<Target> {
    unsafe extern "system" fn each(h: HWND, data: LPARAM) -> i32 {
        let out = unsafe { &mut *(data as *mut Vec<Target>) };
        if unsafe { IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() } {
            if let Some(t) = inspect(h as usize) {
                if !t.title.is_empty() { out.push(t); }
            }
        }
        1
    }
    let mut out = Vec::new();
    unsafe { EnumWindows(Some(each), &mut out as *mut _ as LPARAM); }
    out
}

pub fn rect(hwnd: usize) -> Option<Rect> {
    let mut r = RECT::default();
    (unsafe { GetWindowRect(hwnd as HWND, &mut r) } != 0).then_some(Rect { left:r.left, top:r.top, right:r.right, bottom:r.bottom })
}

pub fn chrome_window(hwnd: usize) -> bool {
    let mut class = [0u16; 32];
    let length = unsafe { GetClassNameW(hwnd as HWND, class.as_mut_ptr(), class.len() as i32) };
    length > 0 && String::from_utf16_lossy(&class[..length as usize]) == "Chrome_WidgetWin_1"
}

pub fn logical_rect(hwnd: usize) -> Option<Rect> {
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_UNAWARE,
    };
    unsafe {
        let prior = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
        if prior.is_null() { return None; }
        let result = rect(hwnd);
        SetThreadDpiAwarenessContext(prior);
        result
    }
}

pub fn foreground() -> usize { unsafe { GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) as usize } }
pub fn retreat_keys_down()->bool{
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState,VK_CONTROL,VK_MENU,VK_SPACE,VK_SHIFT,VK_LWIN,VK_RWIN};
    unsafe{[VK_CONTROL,VK_MENU,VK_SPACE].iter().all(|k|GetAsyncKeyState(*k as i32)<0)&&[VK_SHIFT,VK_LWIN,VK_RWIN].iter().all(|k|GetAsyncKeyState(*k as i32)>=0)}
}
pub fn placement_keys_down()->bool{
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState,VK_CONTROL,VK_MENU,VK_LWIN,VK_RWIN};
    unsafe{[VK_CONTROL,VK_MENU].iter().all(|k|GetAsyncKeyState(*k as i32)<0)&&[VK_LWIN,VK_RWIN].iter().all(|k|GetAsyncKeyState(*k as i32)>=0)}
}
pub fn place_feedback(hwnd:usize,(x,y):(i32,i32)){
    unsafe{
        let h=hwnd as HWND;
        if IsWindowVisible(h)!=0&&rect(hwnd).is_some_and(|r|(r.left,r.top)==(x,y)){return;}
        SetWindowPos(h,HWND_TOPMOST,x,y,0,0,SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER|SWP_SHOWWINDOW);
    }
}

pub fn place_behind(hwnd:usize,anchor:usize,target:usize,(x,y):(i32,i32)){
    unsafe{
        let note=hwnd as HWND;
        let topmost=|h:usize|GetWindowLongPtrW(h as HWND,GWL_EXSTYLE) as u32&WS_EX_TOPMOST!=0;
        let flags=SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER|show_note_flag(hwnd);
        if topmost(hwnd){SetWindowPos(note,HWND_NOTOPMOST,x,y,0,0,flags);}
        let after=if anchor==target&&topmost(target){HWND_TOP}else{anchor as HWND};
        // Avoid restacking an already-adjacent family on every geometry tick.
        if GetWindow(note,GW_HWNDPREV)==after&&rect(hwnd).is_some_and(|r|(r.left,r.top)==(x,y)){return;}
        SetWindowPos(note,after,x,y,0,0,flags);
    }
}
// Keep tracking the real note rectangle while its chip is on the shelf.
const PARKED_NOTE: *const u16 = windows_sys::w!("MarkdownStickyNotes.Minimized");

pub fn park_note(hwnd: usize) -> Result<(), String> {
    if unsafe { SetPropW(hwnd as HWND, PARKED_NOTE, std::ptr::dangling_mut()) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    hide(hwnd);
    Ok(())
}

pub fn restore_parked_note(hwnd: usize) -> bool {
    unsafe {
        let hwnd = hwnd as HWND;
        if RemovePropW(hwnd, PARKED_NOTE).is_null() { return false; }
        // Tauri can still cache its original visible state after a native hide.
        // Restore through the same native layer that parked it.
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        true
    }
}

pub fn parked(hwnd: usize) -> bool {
    unsafe { !GetPropW(hwnd as HWND, PARKED_NOTE).is_null() }
}

fn show_note_flag(hwnd: usize) -> u32 {
    if parked(hwnd) || super::screenshot::hides_note(hwnd) { SWP_HIDEWINDOW } else { SWP_SHOWWINDOW }
}

pub fn available(hwnd: usize) -> bool { unsafe { IsWindowVisible(hwnd as HWND) != 0 && IsIconic(hwnd as HWND) == 0 } }

pub fn primary_button_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(button as i32) < 0
    }
}
pub fn front_keys_down()->bool{
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState,VK_CONTROL,VK_SHIFT,VK_MENU,VK_LWIN,VK_RWIN};
    unsafe{
        GetAsyncKeyState(VK_CONTROL as i32)<0 && GetAsyncKeyState(VK_SHIFT as i32)<0
            && [VK_MENU,VK_LWIN,VK_RWIN].iter().all(|key|GetAsyncKeyState(*key as i32)>=0)
    }
}

pub fn window_under_cursor() -> usize {
    let mut point = POINT::default();
    unsafe {
        if GetCursorPos(&mut point) == 0 { return 0; }
        GetAncestor(WindowFromPoint(point), GA_ROOT) as usize
    }
}

pub fn arrange_note(hwnd: usize, x: i32, y: i32) {
    unsafe {
        SetWindowPos(hwnd as HWND, HWND_TOP, x, y, 0, 0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
}

static ACTIVE_DRAGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct ActiveDrag;
impl ActiveDrag {
    fn start() -> Self {
        ACTIVE_DRAGS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}
impl Drop for ActiveDrag {
    fn drop(&mut self) { ACTIVE_DRAGS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst); }
}

pub fn drag_in_progress() -> bool { ACTIVE_DRAGS.load(std::sync::atomic::Ordering::SeqCst) != 0 }

pub fn drag_together(leader: usize, followers: Vec<usize>) {
    let Some(origin) = rect(leader) else { return };
    let followers = followers.into_iter().filter_map(|hwnd| rect(hwnd).map(|r| (hwnd, r)))
        .collect::<Vec<_>>();
    let active = ActiveDrag::start();
    std::thread::spawn(move || {
        let _active = active;
        let mut previous = (0, 0);
        let mut moved = false;
        loop {
            let pressed = primary_button_down();
            let Some(current) = rect(leader) else { break };
            let delta = (current.left - origin.left, current.top - origin.top);
            if delta != previous || (!pressed && moved) {
                let async_move = if pressed { SWP_ASYNCWINDOWPOS } else { 0 };
                for (hwnd, original) in &followers {
                    unsafe {
                        SetWindowPos(*hwnd as HWND, std::ptr::null_mut(),
                            original.left + delta.0, original.top + delta.1, 0, 0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | async_move);
                    }
                }
                previous = delta;
                moved = true;
            }
            if !pressed { break; }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    });
}

/// The WebView owns the mouse press for a body drag. Move the note from the
/// physical cursor position without entering Windows' caption-drag loop.
pub fn drag_with_cursor(leader: usize, followers: Vec<usize>) {
    let active = ActiveDrag::start();
    std::thread::spawn(move || {
        let _active = active;
        move_with_cursor(leader, followers, || {
            if !primary_button_down() { return None; }
            let mut cursor = POINT::default();
            (unsafe { GetCursorPos(&mut cursor) } != 0).then_some(cursor)
        });
        wake();
    });
}

fn move_with_cursor(leader: usize, followers: Vec<usize>, mut sample: impl FnMut() -> Option<POINT>) {
    let Some(anchor) = sample() else { return; };
    let windows: Vec<_> = std::iter::once(leader).chain(followers)
        .filter_map(|hwnd| rect(hwnd).map(|bounds| (hwnd, bounds))).collect();
    if windows.first().map(|(hwnd, _)| *hwnd) != Some(leader) { return; }
    let mut previous = (0, 0);
    let mut moved = false;
    while let Some(cursor) = sample() {
        if unsafe { IsWindow(leader as HWND) } == 0 { break; }
        let delta = (cursor.x.saturating_sub(anchor.x), cursor.y.saturating_sub(anchor.y));
        if delta != previous {
            for (hwnd, bounds) in &windows {
                unsafe {
                    SetWindowPos(*hwnd as HWND, std::ptr::null_mut(),
                        bounds.left.saturating_add(delta.0), bounds.top.saturating_add(delta.1), 0, 0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
                }
            }
            previous = delta;
            moved = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    if moved {
        // Flush the last queued asynchronous move before recovery can sample
        // the final positions of this drag.
        for (hwnd, bounds) in windows {
            unsafe {
                SetWindowPos(hwnd as HWND, std::ptr::null_mut(),
                    bounds.left.saturating_add(previous.0), bounds.top.saturating_add(previous.1), 0, 0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn body_drag_moves_real_windows_by_the_cursor_delta() {
    struct TestWindow(HWND);
    impl Drop for TestWindow {
        fn drop(&mut self) { unsafe { DestroyWindow(self.0); } }
    }
    let create = |x, y| {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(0, class.as_ptr(), std::ptr::null(), WS_POPUP,
                x, y, 300, 210, std::ptr::null_mut(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null())
        };
        assert!(!hwnd.is_null());
        TestWindow(hwnd)
    };
    let leader = create(200, 120);
    let follower = create(360, 260);
    let mut samples = [POINT { x: 220, y: 150 }, POINT { x: 314, y: 198 }].into_iter();
    move_with_cursor(leader.0 as usize, vec![follower.0 as usize], || samples.next());
    for (window, x, y) in [(leader, 294, 168), (follower, 454, 308)] {
        let bounds = rect(window.0 as usize).unwrap();
        assert_eq!((bounds.left, bounds.top, bounds.right - bounds.left, bounds.bottom - bounds.top), (x, y, 300, 210));
    }
}

/// Only called by the user's explicit return-to-tab action.
pub fn activate(target:&Target) {
    if !valid(target){return;}
    unsafe {
        if IsIconic(target.hwnd as HWND)!=0 {ShowWindowAsync(target.hwnd as HWND,SW_RESTORE);}
        SetForegroundWindow(target.hwnd as HWND);
    }
}

/// Explicit note click raises the group without handing focus to the target.
fn own_stack_above(note:HWND,target:HWND)->bool {
    unsafe {
        let mut current=GetWindow(note,GW_HWNDNEXT);
        while !current.is_null(){
            if current==target{return true;}
            if IsWindowVisible(current)!=0 {
                let mut pid=0;GetWindowThreadProcessId(current,&mut pid);
                if pid!=std::process::id(){return false;}
            }
            current=GetWindow(current,GW_HWNDNEXT);
        }
        false
    }
}

pub fn raise_group(note:usize,target:&Target,pin:bool,restore_minimized:bool)->Result<(),String> {
    if !valid(target){return Ok(())}
    unsafe {
        let target_window=target.hwnd as HWND;
        if IsIconic(target_window) != 0 {
            // Windows can focus a note while minimizing its target. Only a
            // direct action on the note or list should restore the target.
            if !restore_minimized {
                return Ok(());
            }
            ShowWindowAsync(target_window, SW_SHOWNOACTIVATE);
        }
        // Clicking a parent/child already raises that note. If only our own
        // notes separate it from the app, raising the app again would put the
        // remaining relatives behind the app until the geometry worker runs.
        if own_stack_above(note as HWND,target_window){return Ok(());}
        if SetWindowPos(target_window,if pin{HWND_TOP}else{note as HWND},0,0,0,0,
            SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER|SWP_ASYNCWINDOWPOS)==0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if let Some(r)=rect(note){
            place_note(note, if pin { HWND_TOPMOST as usize } else { 0 }, target.hwnd, (r.left,r.top), pin);
        }
    }
    Ok(())
}

/// No activation/focus change, even when returning from another app.
pub fn hide(hwnd: usize) {
    unsafe {
        if IsWindowVisible(hwnd as HWND) != 0 { ShowWindow(hwnd as HWND, SW_HIDE); }
    }
}

/// Only for explicit activation: raise the backmost member of each native band,
/// then let the family controller place the remaining members in saved order.
pub fn bring_note_front(hwnd:usize,target:usize,pin:bool){
    unsafe{
        let topmost=pin||(GetWindowLongPtrW(target as HWND,GWL_EXSTYLE) as u32&WS_EX_TOPMOST)!=0;
        let was_topmost=(GetWindowLongPtrW(hwnd as HWND,GWL_EXSTYLE) as u32&WS_EX_TOPMOST)!=0;
        SetWindowPos(hwnd as HWND,if topmost{HWND_TOPMOST}else if was_topmost{HWND_NOTOPMOST}else{HWND_TOP},0,0,0,0,
            SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER);
    }
}

/// Explicit pin commands also reconcile the real style after raw family placement.
/// Runtime caches alone can report "already normal" while WS_EX_TOPMOST remains.
pub fn force_pin(hwnd:usize,on:bool)->Result<(),String>{
    unsafe{
        if SetWindowPos(hwnd as HWND,if on{HWND_TOPMOST}else{HWND_NOTOPMOST},0,0,0,0,
            SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER)==0{
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

/// Place immediately above the next window in the stack, without activating either.
pub fn place_note(hwnd: usize, anchor: usize, target: usize, (x,y): (i32,i32), pin: bool) -> bool {
    unsafe {
        let note=hwnd as HWND;
        let flags=SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER;
        let topmost = |window| (GetWindowLongPtrW(window,GWL_EXSTYLE) as u32 & WS_EX_TOPMOST)!=0;
        let in_top_band = pin || topmost(target as HWND);
        let band_top = if in_top_band { HWND_TOPMOST } else { HWND_TOP };
        let note_topmost = topmost(note);
        let mut changed=false;
        if note_topmost != in_top_band {
            let band = if in_top_band { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let show=if IsWindowVisible(note)==0{show_note_flag(hwnd)}else{0};
            changed=SetWindowPos(note,band,x,y,0,0,flags|show)!=0;
        }
        let same_position=rect(hwnd).is_some_and(|r|r.left==x&&r.top==y);
        let hidden=IsWindowVisible(note)==0;
        let visibility = match (hidden, parked(hwnd) || super::screenshot::hides_note(hwnd)) {
            (true, false) => SWP_SHOWWINDOW,
            (false, true) => SWP_HIDEWINDOW,
            _ => 0,
        };
        let flags=flags|(if same_position{SWP_NOMOVE}else{0})|visibility;
        if anchor == hwnd || (anchor == 0 && pin) {
            if same_position&&visibility==0{return changed;}
            return SetWindowPos(note,std::ptr::null_mut(),x,y,0,0,flags|SWP_NOZORDER)!=0||changed;
        }
        let before = if anchor == 0 || anchor == HWND_TOPMOST as usize {
            std::ptr::null_mut()
        } else {
            GetWindow(anchor as HWND,GW_HWNDPREV)
        };
        if before == note {
            if same_position&&visibility==0{return changed;}
            SetWindowPos(note,std::ptr::null_mut(),x,y,0,0,flags|SWP_NOZORDER)!=0||changed
        } else {
            let after = if before.is_null() || topmost(before) != in_top_band { band_top } else { before };
            let placed=SetWindowPos(note,after,x,y,0,0,flags)!=0;
            #[cfg(test)] if !placed {eprintln!("SetWindowPos failed: {}",GetLastError());}
            placed||changed
        }
    }
}

pub fn detach(hwnd: usize, pin: bool) {
    unsafe { SetWindowPos(hwnd as HWND, if pin { HWND_TOPMOST } else { HWND_NOTOPMOST },0,0,0,0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | show_note_flag(hwnd)); }
}

impl Binding {
    pub fn position(&self, rect: Rect, width: i32) -> (i32,i32) {
        (rect.right - width + self.right, rect.top + self.top)
    }
    pub fn reposition(&mut self, rect: Rect, width: i32, x: i32, y: i32) {
        self.right = x + width - rect.right;
        self.top = y - rect.top;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_descendants_stay_above_parent_and_inherit_its_topmost_band() {
        struct Windows(Vec<HWND>);
        impl Drop for Windows { fn drop(&mut self){for h in self.0.iter().rev(){unsafe{DestroyWindow(*h);}}} }
        unsafe {
            let class:Vec<u16>="STATIC\0".encode_utf16().collect();
            let title:Vec<u16>="Sticky layering fixture\0".encode_utf16().collect();
            let mut windows=Windows(Vec::new());
            for _ in 0..4 {
                let h=CreateWindowExW(0,class.as_ptr(),title.as_ptr(),WS_POPUP,-25000,-25000,80,80,std::ptr::null_mut(),std::ptr::null_mut(),std::ptr::null_mut(),std::ptr::null());
                assert!(!h.is_null(),"fixture window creation");windows.0.push(h);
            }
            let [target,parent,child,grandchild]=windows.0.clone().try_into().unwrap();
            // Repeat OFF with the style externally set between requests. This
            // models a runtime cache that never observed raw TOPMOST placement.
            force_pin(parent as usize,false).unwrap();
            SetWindowPos(parent,HWND_TOPMOST,0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE);
            force_pin(parent as usize,false).unwrap();
            assert_eq!(GetWindowLongPtrW(parent,GWL_EXSTYLE) as u32&WS_EX_TOPMOST,0);
            let place=||{
                [place_note(parent as usize,target as usize,target as usize,(-25000,-25000),false),
                place_note(child as usize,parent as usize,parent as usize,(-25000,-25000),false),
                place_note(grandchild as usize,child as usize,child as usize,(-25000,-25000),false)]
            };
            let above=|upper,lower|{
                let mut cursor=GetWindow(lower,GW_HWNDPREV);
                while !cursor.is_null(){if cursor==upper{return true;}cursor=GetWindow(cursor,GW_HWNDPREV);}
                false
            };
            place();assert!(above(parent,target)&&above(child,parent)&&above(grandchild,child));
            assert!(own_stack_above(grandchild,target));
            SetWindowPos(parent,HWND_TOP,0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE);
            assert!(own_stack_above(parent,target));
            place();
            for _ in 0..100 {
                assert!(!place_note(parent as usize,target as usize,target as usize,(-25000,-25000),false));
                assert!(!place_note(child as usize,parent as usize,parent as usize,(-25000,-25000),false));
                assert!(!place_note(grandchild as usize,child as usize,child as usize,(-25000,-25000),false));
            }
            // Reproduce the former sibling fight: both request the same slot.
            place_note(grandchild as usize,parent as usize,parent as usize,(-25000,-25000),false);
            assert!(place_note(child as usize,parent as usize,parent as usize,(-25000,-25000),false));
            assert!(place_note(grandchild as usize,parent as usize,parent as usize,(-25000,-25000),false));
            // A shared running anchor gives the entire family one stable order.
            place_note(child as usize,grandchild as usize,parent as usize,(-25000,-25000),false);
            for _ in 0..100 {
                assert!(!place_note(parent as usize,target as usize,target as usize,(-25000,-25000),false));
                assert!(!place_note(grandchild as usize,parent as usize,parent as usize,(-25000,-25000),false));
                assert!(!place_note(child as usize,grandchild as usize,parent as usize,(-25000,-25000),false));
            }
            place();
            SetWindowPos(target,HWND_TOP,0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE);
            let changed=place();assert!(above(child,target)&&above(grandchild,target),"native changed={changed:?}; parent/target={} child/parent={} grand/child={} child/target={} grand/target={}",above(parent,target),above(child,parent),above(grandchild,child),above(child,target),above(grandchild,target));
            detach(parent as usize,true);
            place_note(child as usize,parent as usize,parent as usize,(-25000,-25000),false);
            place_note(grandchild as usize,child as usize,child as usize,(-25000,-25000),false);
            for h in [child,grandchild]{assert_ne!(GetWindowLongPtrW(h,GWL_EXSTYLE) as u32 & WS_EX_TOPMOST,0);}
            detach(parent as usize,false);place();
            for h in [parent,child,grandchild]{assert_eq!(GetWindowLongPtrW(h,GWL_EXSTYLE) as u32 & WS_EX_TOPMOST,0);}

            park_note(parent as usize).unwrap();
            place();
            assert!(!available(parent as usize) && available(child as usize) && available(grandchild as usize));
            detach(parent as usize, true);
            assert!(!available(parent as usize));
            place_behind(parent as usize, target as usize, target as usize, (-24990, -24980));
            assert!(!available(parent as usize));
            let moved = rect(parent as usize).unwrap();
            assert_eq!((moved.left, moved.top), (-24990, -24980));
            assert!(restore_parked_note(parent as usize));
            assert!(available(parent as usize));
            assert_eq!(rect(parent as usize).map(|r| (r.left, r.top)), Some((-24990, -24980)));
            place();
            // Temporary retreat overrides even a native topmost band, preserves
            // family order and restores the normal placement without new windows.
            for h in [parent,child,grandchild]{force_pin(h as usize,true).unwrap();}
            for _ in 0..20{
                place_behind(grandchild as usize,target as usize,target as usize,(-25000,-25000));
                place_behind(child as usize,grandchild as usize,target as usize,(-25000,-25000));
                place_behind(parent as usize,child as usize,target as usize,(-25000,-25000));
                assert!(above(target,grandchild)&&above(grandchild,child)&&above(child,parent));
                for h in [parent,child,grandchild]{assert_eq!(GetWindowLongPtrW(h,GWL_EXSTYLE) as u32 & WS_EX_TOPMOST,0);}
            }
            place();assert!(above(parent,target)&&above(child,parent)&&above(grandchild,child));
        }
    }
    #[test]
    fn follows_right_edge_and_keeps_dragged_offset() {
        let mut b = Binding { target:Target { hwnd:0,pid:0,born:String::new(),title:String::new() },right:-16,top:50 };
        let r = Rect { left:100,top:200,right:1100,bottom:1000 };
        assert_eq!(b.position(r,280),(804,250));
        b.reposition(r,280,700,300);
        assert_eq!(b.position(Rect {right:1400,top:400,..r},280),(1000,500));
    }
}
