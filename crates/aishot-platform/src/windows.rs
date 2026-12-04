//! Enumerate open desktop windows and identify the focused foreground application.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub pid: u32,
    /// Executable or app identifier (e.g. "chrome", "Code", "SumatraPDF").
    pub app: String,
    pub exe_path: String,
    pub title: String,
    pub bounds: WindowBounds,
    pub is_focused: bool,
}

impl WindowInfo {
    pub fn owner_key(&self) -> String {
        if self.id != 0 {
            format!("id:{}", self.id)
        } else {
            format!("pid:{}:{}", self.pid, self.title)
        }
    }
}

/// Return the currently focused foreground window, if detectable.
pub fn active_window() -> Option<WindowInfo> {
    #[cfg(target_os = "windows")]
    {
        return win32::active_window();
    }
    #[cfg(not(target_os = "windows"))]
    {
        list_windows()
            .into_iter()
            .find(|w| w.is_focused)
            .or_else(|| list_windows().into_iter().next())
    }
}

/// Enumerate visible non-minimized application windows in top-to-bottom z-order.
pub fn list_windows() -> Vec<WindowInfo> {
    #[cfg(target_os = "windows")]
    {
        return win32::list_windows();
    }
    #[cfg(not(target_os = "windows"))]
    {
        xcap_fallback_windows()
    }
}

/// Work area (the monitor minus the taskbar) of the monitor containing a physical point, in
/// physical pixels, with that monitor's scale factor. `None` where the OS can't tell.
pub fn work_area_at(px: i32, py: i32) -> Option<(WindowBounds, f32)> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::{POINT, RECT};
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        // SAFETY: plain Win32 queries with stack-owned structs.
        unsafe {
            let mon = MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONEAREST);
            if mon.is_null() {
                return None;
            }
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                rcMonitor: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rcWork: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                dwFlags: 0,
            };
            if GetMonitorInfoW(mon, &mut info) == 0 {
                return None;
            }
            let r = info.rcWork;
            let scale = crate::screen::monitor_info_at_point(px, py)
                .map(|m| m.scale())
                .unwrap_or(1.0);
            Some((
                WindowBounds {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                },
                scale,
            ))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // The monitor's full bounds (macOS/Linux work areas come in a later phase).
        let m = crate::screen::monitor_info_at_point(px, py)?;
        Some((
            WindowBounds {
                x: m.x,
                y: m.y,
                width: m.width as i32,
                height: m.height as i32,
            },
            m.scale(),
        ))
    }
}

/// Move a top-level window (by native handle) to a physical position without resizing it or
/// changing its focus or z-order. Windows only; elsewhere a no-op returning `false`.
pub fn move_window(hwnd: isize, x: i32, y: i32) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        };
        if hwnd == 0 {
            return false;
        }
        // SAFETY: repositions a window this process owns; flags keep size, focus, z-order.
        // Async: the move message is posted, not sent, so it never re-enters the UI
        // framework while it is in the middle of a frame.
        unsafe {
            SetWindowPos(
                hwnd as _,
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            ) != 0
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd, x, y);
        false
    }
}

/// Mouse position in physical virtual-desktop pixels.
pub fn cursor_position() -> Option<(i32, i32)> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetPhysicalCursorPos;
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: GetPhysicalCursorPos writes into the provided POINT.
        let ok = unsafe { GetPhysicalCursorPos(&mut p) };
        (ok != 0).then_some((p.x, p.y))
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

#[cfg(not(target_os = "windows"))]
fn xcap_fallback_windows() -> Vec<WindowInfo> {
    let Ok(wins) = xcap::Window::all() else {
        return Vec::new();
    };
    wins.into_iter()
        .filter_map(|w| {
            if w.is_minimized().unwrap_or(false) {
                return None;
            }
            let title = w.title().unwrap_or_default();
            let app = w.app_name().unwrap_or_default();
            if title.is_empty() && app.is_empty() {
                return None;
            }
            Some(WindowInfo {
                id: w.id().unwrap_or(0) as u64,
                pid: w.pid().unwrap_or(0),
                app,
                exe_path: String::new(),
                title,
                bounds: WindowBounds {
                    x: w.x().unwrap_or(0),
                    y: w.y().unwrap_or(0),
                    width: w.width().unwrap_or(0) as i32,
                    height: w.height().unwrap_or(0) as i32,
                },
                is_focused: false,
            })
        })
        .collect()
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::{WindowBounds, WindowInfo};
    use std::path::Path;
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE,
        WS_EX_TOOLWINDOW,
    };

    fn process_path(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        // SAFETY: Querying process image path with read-only limited handle and closing immediately.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return String::new();
            }
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
            windows_sys::Win32::Foundation::CloseHandle(h);
            if ok == 0 {
                String::new()
            } else {
                String::from_utf16_lossy(&buf[..len as usize])
            }
        }
    }

    fn window_info(hwnd: HWND, fg: HWND) -> Option<WindowInfo> {
        if hwnd.is_null() {
            return None;
        }
        // SAFETY: Read-only Win32 window queries on a valid HWND during EnumWindows / GetForegroundWindow.
        unsafe {
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return None;
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW) != 0 {
                return None;
            }
            let title_len = GetWindowTextLengthW(hwnd);
            if title_len <= 0 {
                return None;
            }
            let mut title_buf = vec![0u16; (title_len + 1) as usize];
            let copied = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
            let title = String::from_utf16_lossy(&title_buf[..copied.max(0) as usize]);
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return None;
            }
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            if width <= 0 || height <= 0 {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let exe_path = process_path(pid);
            let app = Path::new(&exe_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            Some(WindowInfo {
                id: hwnd as usize as u64,
                pid,
                app,
                exe_path,
                title,
                bounds: WindowBounds {
                    x: rect.left,
                    y: rect.top,
                    width,
                    height,
                },
                is_focused: hwnd == fg,
            })
        }
    }

    pub fn active_window() -> Option<WindowInfo> {
        // SAFETY: Standard Win32 foreground HWND query.
        let fg = unsafe { GetForegroundWindow() };
        window_info(fg, fg)
    }

    pub fn list_windows() -> Vec<WindowInfo> {
        struct Ctx {
            fg: HWND,
            out: Vec<WindowInfo>,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam as *mut Ctx);
            if let Some(info) = window_info(hwnd, ctx.fg) {
                ctx.out.push(info);
            }
            1
        }
        // SAFETY: EnumWindows invokes `cb` synchronously with our local Ctx pointer.
        let mut ctx = Ctx {
            fg: unsafe { GetForegroundWindow() },
            out: Vec::new(),
        };
        unsafe {
            EnumWindows(Some(cb), (&mut ctx as *mut Ctx) as LPARAM);
        }
        ctx.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_key_prefers_window_id() {
        let w = WindowInfo {
            id: 42,
            pid: 100,
            title: "Docs".into(),
            ..Default::default()
        };
        assert_eq!(w.owner_key(), "id:42");
        let w2 = WindowInfo {
            id: 0,
            pid: 100,
            title: "Docs".into(),
            ..Default::default()
        };
        assert_eq!(w2.owner_key(), "pid:100:Docs");
    }
}
