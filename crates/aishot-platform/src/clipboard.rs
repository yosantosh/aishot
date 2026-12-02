//! Snapshot and restore the whole clipboard around the copy-selection fallback.
//!
//! The fallback has to send Ctrl+C (or Cmd+C) to the focused app, which replaces whatever the
//! user had copied. On Windows every memory-backed clipboard format is copied as raw bytes and
//! put back, so text, rich text, HTML, tables, file lists, and images (`CF_DIB`) survive. Image
//! handle formats such as `CF_BITMAP` are rebuilt by Windows from `CF_DIB`. macOS/Linux restore
//! text and images through `arboard`.

/// Skip snapshots larger than this; restoring a huge image would stall the selection path.
/// The fallback is skipped too, so the user's clipboard is never lost.
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{GlobalFree, HWND};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
        GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };

    use super::MAX_SNAPSHOT_BYTES;

    /// Formats whose data is not plain global memory: GDI handles, metafiles, owner-drawn and
    /// private formats. Windows synthesizes the image ones from `CF_DIB`.
    pub(super) fn is_handle_format(format: u32) -> bool {
        matches!(format, 2 | 3 | 9 | 14 | 0x0080 | 0x0082 | 0x0083 | 0x008E)
            || (0x0200..=0x03FF).contains(&format)
    }

    pub struct ClipboardSnapshot {
        formats: Vec<(u32, Vec<u8>)>,
    }

    impl ClipboardSnapshot {
        pub fn is_empty(&self) -> bool {
            self.formats.is_empty()
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Another app may hold the clipboard for a moment; retry briefly.
    fn open(owner: HWND) -> bool {
        for _ in 0..10 {
            // SAFETY: `owner` is null or a window created by this thread.
            if unsafe { OpenClipboard(owner) } != 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The clipboard change counter. It only moves when some app writes the clipboard.
    pub fn sequence() -> u32 {
        // SAFETY: no arguments.
        unsafe { GetClipboardSequenceNumber() }
    }

    /// `None` when the clipboard can't be opened or holds more than `MAX_SNAPSHOT_BYTES`.
    pub fn snapshot() -> Option<ClipboardSnapshot> {
        if !open(std::ptr::null_mut()) {
            return None;
        }
        let mut formats = Vec::new();
        let mut total = 0usize;
        let mut too_big = false;
        // SAFETY: the clipboard is open on this thread; each handle is locked only while read.
        unsafe {
            let mut format = EnumClipboardFormats(0);
            while format != 0 {
                if !is_handle_format(format) {
                    let handle = GetClipboardData(format);
                    if !handle.is_null() {
                        let size = GlobalSize(handle);
                        total = total.saturating_add(size);
                        if total > MAX_SNAPSHOT_BYTES {
                            too_big = true;
                            break;
                        }
                        let ptr = GlobalLock(handle);
                        if !ptr.is_null() {
                            let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
                            GlobalUnlock(handle);
                            formats.push((format, bytes));
                        }
                    }
                }
                format = EnumClipboardFormats(format);
            }
            CloseClipboard();
        }
        (!too_big).then_some(ClipboardSnapshot { formats })
    }

    /// Put the snapshot back, but only while the clipboard still holds the copy we caused
    /// (`expected_sequence`). Returns whether it was restored.
    pub fn restore(snapshot: &ClipboardSnapshot, expected_sequence: u32) -> bool {
        if sequence() != expected_sequence {
            return false;
        }
        // SetClipboardData fails after EmptyClipboard unless the clipboard was opened with a
        // window, so use a hidden message-only window as the owner.
        let class = wide("STATIC");
        // SAFETY: creates a message-only window of a system class; destroyed below.
        let owner = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if owner.is_null() {
            return false;
        }
        let restored = open(owner) && {
            // SAFETY: the clipboard is open and owned by `owner`; each handle passed to
            // SetClipboardData becomes the system's, and is freed here only if that call failed.
            unsafe {
                EmptyClipboard();
                for (format, bytes) in &snapshot.formats {
                    set_bytes(*format, bytes);
                }
                // The restored content is a duplicate of what the user copied earlier, so keep
                // it out of Win+V history and the cloud clipboard.
                for name in ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
                    let format = RegisterClipboardFormatW(wide(name).as_ptr());
                    if format != 0 {
                        set_bytes(format, &0u32.to_ne_bytes());
                    }
                }
                CloseClipboard();
            }
            true
        };
        // SAFETY: `owner` was created above on this thread.
        unsafe {
            DestroyWindow(owner);
        }
        restored
    }

    /// # Safety
    /// The clipboard must be open and owned by this thread.
    unsafe fn set_bytes(format: u32, bytes: &[u8]) {
        // SAFETY: allocates, fills, and hands a global memory block to the clipboard.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if handle.is_null() {
                return;
            }
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                GlobalFree(handle);
                return;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            GlobalUnlock(handle);
            if SetClipboardData(format, handle).is_null() {
                GlobalFree(handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::borrow::Cow;

    use arboard::{Clipboard, ImageData};

    use super::MAX_SNAPSHOT_BYTES;

    pub struct ClipboardSnapshot {
        text: Option<String>,
        image: Option<(usize, usize, Vec<u8>)>,
    }

    impl ClipboardSnapshot {
        pub fn is_empty(&self) -> bool {
            self.text.is_none() && self.image.is_none()
        }
    }

    /// No cheap change counter through `arboard`; callers compare text instead.
    pub fn sequence() -> u32 {
        0
    }

    pub fn snapshot() -> Option<ClipboardSnapshot> {
        let mut clipboard = Clipboard::new().ok()?;
        let text = clipboard.get_text().ok();
        let image = match clipboard.get_image() {
            Ok(i) if i.bytes.len() > MAX_SNAPSHOT_BYTES => return None,
            Ok(i) => Some((i.width, i.height, i.bytes.into_owned())),
            Err(_) => None,
        };
        Some(ClipboardSnapshot { text, image })
    }

    pub fn restore(snapshot: &ClipboardSnapshot, _expected_sequence: u32) -> bool {
        let Ok(mut clipboard) = Clipboard::new() else {
            return false;
        };
        if let Some((width, height, bytes)) = &snapshot.image {
            return clipboard
                .set_image(ImageData {
                    width: *width,
                    height: *height,
                    bytes: Cow::Owned(bytes.clone()),
                })
                .is_ok();
        }
        match &snapshot.text {
            Some(text) => clipboard.set_text(text.clone()).is_ok(),
            None => clipboard.clear().is_ok(),
        }
    }
}

pub use imp::{restore, sequence, snapshot, ClipboardSnapshot};

#[cfg(all(test, windows))]
mod tests {
    use super::imp::is_handle_format;

    #[test]
    fn gdi_handles_are_not_copied_as_memory() {
        assert!(is_handle_format(2)); // CF_BITMAP
        assert!(is_handle_format(3)); // CF_METAFILEPICT
        assert!(is_handle_format(9)); // CF_PALETTE
        assert!(is_handle_format(0x0082)); // CF_DSPBITMAP
        assert!(is_handle_format(0x0200)); // private formats
        assert!(is_handle_format(0x0300)); // GDI object range
        assert!(!is_handle_format(1)); // CF_TEXT
        assert!(!is_handle_format(8)); // CF_DIB
        assert!(!is_handle_format(13)); // CF_UNICODETEXT
        assert!(!is_handle_format(15)); // CF_HDROP
        assert!(!is_handle_format(0xC000)); // registered format
    }
}
