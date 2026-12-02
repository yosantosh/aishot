//! Windows 11 gives the Print Screen key to the Snipping Tool by default, so AIShot never sees
//! it. The switch is the per-user value `PrintScreenKeyForSnippingEnabled` under
//! `HKCU\Control Panel\Keyboard` (Settings > Bluetooth & devices > Keyboard > "Use the Print
//! screen key to open screen capture"). Missing means "on" on current Windows 11 builds.
//!
//! AIShot turns it off only after the user agrees, and keeps the old value so it can be put back.
//! No admin rights are needed. Windows may need a sign-out before the change takes effect.

/// The registry value as found before AIShot changed it: `None` = value was missing.
pub type Previous = Option<u32>;

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD,
        RRF_RT_REG_DWORD,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_YESNO,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const SUBKEY: &str = r"Control Panel\Keyboard";
    const VALUE: &str = "PrintScreenKeyForSnippingEnabled";

    pub fn read() -> Option<u32> {
        let (key, val) = (wide(SUBKEY), wide(VALUE));
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: valid null-terminated wide strings and a correctly sized output buffer.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                val.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        (rc == ERROR_SUCCESS).then_some(data)
    }

    pub fn write(v: u32) -> std::io::Result<()> {
        let (key, val) = (wide(SUBKEY), wide(VALUE));
        // SAFETY: valid wide strings; data points to a u32 of the stated size.
        let rc = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                val.as_ptr(),
                REG_DWORD,
                (&v as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc as i32))
        }
    }

    pub fn delete() {
        let (key, val) = (wide(SUBKEY), wide(VALUE));
        // SAFETY: valid wide strings.
        unsafe {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr());
        }
    }

    pub fn ask(title: &str, text: &str) -> bool {
        let (t, m) = (wide(title), wide(text));
        // SAFETY: valid wide strings, no owner window.
        let r = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                m.as_ptr(),
                t.as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
            )
        };
        r == IDYES
    }

    pub fn inform(title: &str, text: &str) {
        let (t, m) = (wide(title), wide(text));
        // SAFETY: valid wide strings, no owner window.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                m.as_ptr(),
                t.as_ptr(),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
        }
    }
}

/// True if pressing Print Screen opens the Windows Snipping Tool instead of reaching apps.
pub fn snipping_owns_key() -> bool {
    #[cfg(windows)]
    {
        imp::read() != Some(0)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Hand Print Screen to apps (AIShot). Returns the previous value so it can be restored.
pub fn claim() -> std::io::Result<Previous> {
    #[cfg(windows)]
    {
        let prev = imp::read();
        imp::write(0)?;
        Ok(prev)
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// Put the Windows setting back the way it was (used by Settings and on uninstall).
pub fn restore(previous: Previous) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        match previous {
            Some(v) => imp::write(v),
            None => {
                imp::delete();
                Ok(())
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = previous;
        Ok(())
    }
}

pub const ASK_TITLE: &str = "AIShot: use the Print Screen key?";
pub const ASK_TEXT: &str = "Windows currently opens its own Snipping Tool when you press Print Screen, so AIShot can't receive the key.\n\nTurn off that Windows setting so Print Screen opens AIShot?\n\n• You can change this back any time in AIShot Settings or in Windows Settings > Bluetooth & devices > Keyboard.\n• Win+Shift+S still opens the Snipping Tool.\n• Win+Shift+A (or Ctrl+Alt+A) opens AIShot even if you choose No.";
pub const DONE_TEXT: &str = "Done. If Print Screen still opens the Snipping Tool, sign out of Windows and back in once.\n\nUntil then, Win+Shift+A (or Ctrl+Alt+A) opens AIShot.";

/// Ask the user (native dialog) whether AIShot may take the key.
pub fn ask_permission() -> bool {
    #[cfg(windows)]
    {
        imp::ask(ASK_TITLE, ASK_TEXT)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn tell_user_done() {
    #[cfg(windows)]
    imp::inform("AIShot", DONE_TEXT);
}
