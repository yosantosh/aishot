//! Read the OS "reduce motion" setting, so `ui.motion = "system"` follows it.
//!
//! - Windows: Settings > Accessibility > Visual effects > Animation effects
//!   (`SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`).
//! - macOS: System Settings > Accessibility > Display > Reduce motion
//!   (`defaults read com.apple.universalaccess reduceMotion`).
//! - Linux: GNOME `org.gnome.desktop.interface enable-animations`.

/// True if the user asked the OS for less motion. Unknown = false.
pub fn os_prefers_reduced_motion() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
        };
        let mut enabled: i32 = 1;
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes a BOOL into the provided pointer.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut enabled as *mut i32).cast(),
                0,
            )
        };
        ok != 0 && enabled == 0
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("defaults")
            .args(["read", "com.apple.universalaccess", "reduceMotion"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "false")
    }
}
