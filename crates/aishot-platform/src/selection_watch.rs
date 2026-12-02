//! Detect the end of a text selection without polling the desktop.
//!
//! Windows installs a low-level mouse hook (`WH_MOUSE_LL`); macOS listens with a listen-only
//! `CGEventTap`. Both only report left-button presses and releases. Reading the selection
//! happens later on a worker thread, so the hook returns in microseconds and Windows never
//! removes it for being slow.
//!
//! Each release says whether it looked like a drag or a double click, and whether the cursor was
//! an I-beam. The caller shows the chip only after a drag or double click, and allows the
//! simulated-copy fallback only when the cursor was also over text.
//!
//! Coordinates: Windows reports physical virtual-desktop pixels; macOS reports global points
//! (logical, top-left origin). `screen::monitor_info_at_point` accepts each platform's native
//! unit.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// A press or release of the left mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    MouseDown {
        x: i32,
        y: i32,
    },
    MouseUp {
        x: i32,
        y: i32,
        /// The pointer moved more than a few pixels since the press.
        drag: bool,
        /// A second release within the double-click time, near the first one.
        double_click: bool,
        /// The cursor at release was an I-beam (Windows only; always `false` on macOS).
        text_cursor: bool,
    },
}

impl WatchEvent {
    /// A release that probably ended a text selection.
    pub fn is_selection_gesture(&self) -> bool {
        matches!(self, Self::MouseUp { drag, double_click, .. } if *drag || *double_click)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gesture {
    pub drag: bool,
    pub double_click: bool,
}

/// Squared distance (px) the pointer must move between press and release to count as a drag.
pub const DRAG_THRESHOLD_SQ: i64 = 16;
pub const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(500);
/// Second click must land this close (squared px) to the first one.
const DOUBLE_CLICK_DISTANCE_SQ: i64 = 64;

/// Classify a release from the press point and the previous release. Pure, so it is tested.
pub fn classify_gesture(
    down: Option<(i32, i32, Instant)>,
    x: i32,
    y: i32,
    now: Instant,
    last_up: Option<(i32, i32, Instant)>,
) -> Gesture {
    let dist_sq = |ax: i32, ay: i32| {
        let dx = i64::from(x) - i64::from(ax);
        let dy = i64::from(y) - i64::from(ay);
        dx * dx + dy * dy
    };
    let drag = down.is_some_and(|(dx, dy, _)| dist_sq(dx, dy) > DRAG_THRESHOLD_SQ);
    let double_click = !drag
        && last_up.is_some_and(|(lx, ly, t)| {
            now.duration_since(t) <= DOUBLE_CLICK_WINDOW
                && dist_sq(lx, ly) <= DOUBLE_CLICK_DISTANCE_SQ
        });
    Gesture { drag, double_click }
}

/// Press/release bookkeeping shared by the platform hooks.
#[derive(Debug, Default)]
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
struct Tracker {
    down: Option<(i32, i32, Instant)>,
    /// The cursor was an I-beam at the press (a drag that ends in a margin still started on text).
    down_on_text: bool,
    last_up: Option<(i32, i32, Instant)>,
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
impl Tracker {
    fn press(&mut self, x: i32, y: i32, now: Instant, text_cursor: bool) -> WatchEvent {
        self.down = Some((x, y, now));
        self.down_on_text = text_cursor;
        WatchEvent::MouseDown { x, y }
    }

    fn release(&mut self, x: i32, y: i32, now: Instant, text_cursor: bool) -> WatchEvent {
        let text_cursor = text_cursor || std::mem::take(&mut self.down_on_text);
        let gesture = classify_gesture(self.down.take(), x, y, now, self.last_up);
        // Kept after a double click too: the third click of a triple click (paragraph
        // selection) counts again, so the chip updates to the longer selection.
        self.last_up = Some((x, y, now));
        WatchEvent::MouseUp {
            x,
            y,
            drag: gesture.drag,
            double_click: gesture.double_click,
            text_cursor,
        }
    }
}

/// Listens for left-button presses and releases until dropped.
pub struct SelectionWatcher {
    rx: Receiver<WatchEvent>,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    stop: Box<dyn Fn() + Send>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SelectionWatcher {
    /// `None` when the platform has no hook yet, or the OS refused it (macOS without
    /// Accessibility / Input Monitoring permission).
    pub fn start() -> Option<Self> {
        #[cfg(windows)]
        {
            win::start()
        }
        #[cfg(target_os = "macos")]
        {
            mac::start()
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            None
        }
    }

    /// Next pending event, if any. Never blocks.
    pub fn try_recv(&self) -> Option<WatchEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for SelectionWatcher {
    fn drop(&mut self) {
        (self.stop)();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetCursorInfo, GetMessageW, LoadCursorW, PostThreadMessageW,
        SetWindowsHookExW, UnhookWindowsHookEx, CURSORINFO, CURSOR_SHOWING, HC_ACTION, IDC_IBEAM,
        MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_QUIT,
    };

    use super::{SelectionWatcher, Tracker, WatchEvent};

    /// The hook procedure has no user-data pointer, so its state lives here. Only one watcher
    /// runs per process.
    static HOOK: Mutex<Option<(Sender<WatchEvent>, Tracker)>> = Mutex::new(None);

    pub fn start() -> Option<SelectionWatcher> {
        let (tx, rx) = mpsc::channel();
        {
            let mut hook = HOOK.lock().unwrap_or_else(|p| p.into_inner());
            if hook.is_some() {
                return None;
            }
            *hook = Some((tx, Tracker::default()));
        }
        let thread_id = Arc::new(AtomicU32::new(0));
        let (ready_tx, ready_rx) = mpsc::channel();
        let tid = Arc::clone(&thread_id);
        let thread = std::thread::Builder::new()
            .name("aishot-mouse-hook".into())
            .spawn(move || run(ready_tx, tid))
            .ok();
        let installed = thread.is_some()
            && ready_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or(false);
        let stop = {
            let thread_id = Arc::clone(&thread_id);
            move || {
                let id = thread_id.load(Ordering::SeqCst);
                if id != 0 {
                    // SAFETY: posts WM_QUIT to the hook thread's message queue.
                    unsafe {
                        PostThreadMessageW(id, WM_QUIT, 0, 0);
                    }
                }
                *HOOK.lock().unwrap_or_else(|p| p.into_inner()) = None;
            }
        };
        if !installed {
            stop();
            if let Some(t) = thread {
                let _ = t.join();
            }
            return None;
        }
        Some(SelectionWatcher {
            rx,
            stop: Box::new(stop),
            thread,
        })
    }

    fn run(ready: Sender<bool>, thread_id: Arc<AtomicU32>) {
        // SAFETY: no arguments.
        thread_id.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        // SAFETY: the hook procedure lives in this executable's module; thread id 0 = global.
        let hook = unsafe {
            SetWindowsHookExW(
                WH_MOUSE_LL,
                Some(hook_proc),
                GetModuleHandleW(std::ptr::null()),
                0,
            )
        };
        if hook.is_null() {
            let _ = ready.send(false);
            return;
        }
        let _ = ready.send(true);

        // Low-level hooks are called on this thread while it pumps messages.
        // SAFETY: zeroed MSG is valid; GetMessageW fills it.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: `msg` is valid for each call; returns 0 on WM_QUIT and -1 on error.
        while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {}

        // SAFETY: `hook` was installed above on this thread.
        unsafe {
            UnhookWindowsHookEx(hook);
        }
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let message = wparam as u32;
        if code == HC_ACTION as i32 && (message == WM_LBUTTONDOWN || message == WM_LBUTTONUP) {
            // SAFETY: for WH_MOUSE_LL with HC_ACTION, lParam points to a MSLLHOOKSTRUCT.
            let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
            let (x, y) = (info.pt.x, info.pt.y);
            let now = Instant::now();
            // try_lock: the hook must never block; a dropped event only costs one chip.
            if let Ok(mut guard) = HOOK.try_lock() {
                if let Some((tx, tracker)) = guard.as_mut() {
                    let event = if message == WM_LBUTTONDOWN {
                        tracker.press(x, y, now, cursor_is_text())
                    } else {
                        tracker.release(x, y, now, cursor_is_text())
                    };
                    let _ = tx.send(event);
                }
            }
        }
        // SAFETY: passes the event on to the next hook.
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    fn cursor_is_text() -> bool {
        // SAFETY: CURSORINFO is plain data; cbSize is set as the API requires.
        let mut info: CURSORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        // SAFETY: `info` is valid for the call; IDC_IBEAM is a shared system cursor.
        unsafe {
            if GetCursorInfo(&mut info) == 0 || info.flags & CURSOR_SHOWING == 0 {
                return false;
            }
            let ibeam = LoadCursorW(std::ptr::null_mut(), IDC_IBEAM);
            !ibeam.is_null() && info.hCursor == ibeam
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::{SelectionWatcher, Tracker, WatchEvent};

    type CFTypeRef = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    type TapCallback = unsafe extern "C" fn(*mut c_void, u32, CFTypeRef, *mut c_void) -> CFTypeRef;

    const SESSION_TAP: u32 = 1;
    const HEAD_INSERT: u32 = 0;
    const LISTEN_ONLY: u32 = 1;
    const LEFT_DOWN: u32 = 1;
    const LEFT_UP: u32 = 2;
    const DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    const DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
    const MASK: u64 = (1 << LEFT_DOWN) | (1 << LEFT_UP);

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events: u64,
            callback: TapCallback,
            user_info: *mut c_void,
        ) -> CFTypeRef;
        fn CGEventTapEnable(tap: CFTypeRef, enable: bool);
        fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFMachPortCreateRunLoopSource(
            allocator: CFTypeRef,
            port: CFTypeRef,
            order: isize,
        ) -> CFTypeRef;
        fn CFRunLoopGetCurrent() -> CFTypeRef;
        fn CFRunLoopAddSource(rl: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
        fn CFRunLoopRun();
        fn CFRunLoopStop(rl: CFTypeRef);
        fn CFRelease(cf: CFTypeRef);
        static kCFRunLoopCommonModes: CFTypeRef;
    }

    static HOOK: Mutex<Option<(Sender<WatchEvent>, Tracker)>> = Mutex::new(None);
    /// The live tap, so the callback can re-enable it after macOS disables it.
    static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

    pub fn start() -> Option<SelectionWatcher> {
        let (tx, rx) = mpsc::channel();
        {
            let mut hook = HOOK.lock().unwrap_or_else(|p| p.into_inner());
            if hook.is_some() {
                return None;
            }
            *hook = Some((tx, Tracker::default()));
        }
        let run_loop = Arc::new(AtomicPtr::new(std::ptr::null_mut()));
        let (ready_tx, ready_rx) = mpsc::channel();
        let rl = Arc::clone(&run_loop);
        let thread = std::thread::Builder::new()
            .name("aishot-event-tap".into())
            .spawn(move || run(ready_tx, rl))
            .ok();
        let installed = thread.is_some()
            && ready_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or(false);
        let stop = {
            let run_loop = Arc::clone(&run_loop);
            move || {
                let rl = run_loop.load(Ordering::SeqCst);
                if !rl.is_null() {
                    // SAFETY: CFRunLoopStop may be called from any thread.
                    unsafe { CFRunLoopStop(rl) };
                }
                *HOOK.lock().unwrap_or_else(|p| p.into_inner()) = None;
            }
        };
        if !installed {
            stop();
            if let Some(t) = thread {
                let _ = t.join();
            }
            return None;
        }
        Some(SelectionWatcher {
            rx,
            stop: Box::new(stop),
            thread,
        })
    }

    fn run(ready: Sender<bool>, run_loop: Arc<AtomicPtr<c_void>>) {
        // SAFETY: creates a listen-only tap; the callback only reads the event location.
        let tap = unsafe {
            CGEventTapCreate(
                SESSION_TAP,
                HEAD_INSERT,
                LISTEN_ONLY,
                MASK,
                callback,
                std::ptr::null_mut(),
            )
        };
        if tap.is_null() {
            let _ = ready.send(false);
            return;
        }
        // SAFETY: `tap` is a live CFMachPort.
        let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0) };
        if source.is_null() {
            // SAFETY: we own `tap`.
            unsafe { CFRelease(tap) };
            let _ = ready.send(false);
            return;
        }
        TAP.store(tap, Ordering::SeqCst);
        // SAFETY: the run loop and source belong to this thread; runs until CFRunLoopStop.
        unsafe {
            let rl = CFRunLoopGetCurrent();
            run_loop.store(rl, Ordering::SeqCst);
            CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
            CGEventTapEnable(tap, true);
            let _ = ready.send(true);
            CFRunLoopRun();
            run_loop.store(std::ptr::null_mut(), Ordering::SeqCst);
            TAP.store(std::ptr::null_mut(), Ordering::SeqCst);
            CFRelease(source);
            CFRelease(tap);
        }
    }

    unsafe extern "C" fn callback(
        _proxy: *mut c_void,
        event_type: u32,
        event: CFTypeRef,
        _user: *mut c_void,
    ) -> CFTypeRef {
        if event_type == DISABLED_BY_TIMEOUT || event_type == DISABLED_BY_USER_INPUT {
            let tap = TAP.load(Ordering::SeqCst);
            if !tap.is_null() {
                // SAFETY: `tap` is live while the run loop runs.
                unsafe { CGEventTapEnable(tap, true) };
            }
            return event;
        }
        if event_type != LEFT_DOWN && event_type != LEFT_UP {
            return event;
        }
        // SAFETY: `event` is a live CGEvent passed by the tap.
        let p = unsafe { CGEventGetLocation(event) };
        let (x, y) = (p.x.round() as i32, p.y.round() as i32);
        let now = Instant::now();
        if let Ok(mut guard) = HOOK.try_lock() {
            if let Some((tx, tracker)) = guard.as_mut() {
                let ev = if event_type == LEFT_DOWN {
                    tracker.press(x, y, now, false)
                } else {
                    tracker.release(x, y, now, false)
                };
                let _ = tx.send(ev);
            }
        }
        event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_drag_and_double_click_are_told_apart() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);

        let click = classify_gesture(Some((10, 10, t0)), 12, 12, ms(80), None);
        assert_eq!(
            click,
            Gesture {
                drag: false,
                double_click: false
            }
        );

        let drag = classify_gesture(Some((10, 10, t0)), 30, 10, ms(300), None);
        assert!(drag.drag && !drag.double_click);

        let double = classify_gesture(
            Some((30, 10, ms(250))),
            30,
            10,
            ms(300),
            Some((31, 11, ms(100))),
        );
        assert!(double.double_click);

        let far = classify_gesture(
            Some((300, 10, ms(250))),
            300,
            10,
            ms(300),
            Some((30, 10, ms(100))),
        );
        assert!(
            !far.double_click,
            "second click elsewhere is not a double click"
        );

        let slow = classify_gesture(None, 30, 10, ms(1_000), Some((30, 10, t0)));
        assert!(!slow.double_click);
    }

    #[test]
    fn tracker_reports_double_triple_and_drag_selections() {
        let mut t = Tracker::default();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        t.press(50, 50, t0, true);
        assert!(!t.release(50, 50, ms(60), true).is_selection_gesture());
        t.press(50, 50, ms(150), true);
        assert!(t.release(50, 50, ms(200), true).is_selection_gesture());
        // Third click of a triple click selects a paragraph: shown again.
        t.press(50, 50, ms(280), true);
        assert!(t.release(50, 50, ms(320), true).is_selection_gesture());
        // A lone click later is not a selection.
        t.press(50, 50, ms(1_500), true);
        assert!(!t.release(50, 50, ms(1_560), true).is_selection_gesture());
        // A drag that started on text and ended in the margin still counts as over text.
        t.press(10, 10, ms(2_000), true);
        let up = t.release(200, 12, ms(2_400), false);
        assert!(up.is_selection_gesture());
        assert!(matches!(
            up,
            WatchEvent::MouseUp {
                text_cursor: true,
                ..
            }
        ));
        // A drag that never touched text (moving a window) is not over text.
        t.press(10, 10, ms(3_000), false);
        let up = t.release(200, 12, ms(3_400), false);
        assert!(matches!(
            up,
            WatchEvent::MouseUp {
                text_cursor: false,
                ..
            }
        ));
    }
}
