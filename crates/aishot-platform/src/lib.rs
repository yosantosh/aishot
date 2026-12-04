//! OS services for AIShot: screen capture, window list, selected text, and global hotkeys.
//!
//! Each service sits behind a trait in [`traits`], so the ask pipeline can run with the
//! [`mock`] implementations in tests on any OS.

pub mod autostart;
pub mod browser_host;
pub mod clipboard;
pub mod hotkey;
pub mod instance;
pub mod mock;
pub mod motion;
pub mod permissions;
pub mod printscreen;
pub mod screen;
pub mod selection;
pub mod selection_watch;
pub mod traits;
pub mod windows;

pub use traits::{Platform, PlatformError, ScreenCapture, SelectionReader, WindowLister};
