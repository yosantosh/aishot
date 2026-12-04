//! macOS accessibility reader over the AX API (`AXUIElement`), the protocol AppKit, SwiftUI,
//! WebKit (Safari, Mail), Chromium, Electron, Microsoft Office for Mac, LibreOffice
//! (NSAccessibility), Pages, Numbers, and Keynote speak.
//!
//! Needs the Accessibility permission (System Settings > Privacy & Security > Accessibility);
//! without it every call fails and this returns `None`.
//!
//! The walk runs on a short-lived thread with a hard deadline and a per-call messaging timeout,
//! so an unresponsive app can't stall the caller.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use aishot_platform::windows::WindowInfo;

use crate::a11y_tree::{Node, Role, Snapshot, MAX_DEPTH, MAX_NODES};

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type AXUIElementRef = *const c_void;
type AXError = i32;
type CFIndex = isize;

const AX_SUCCESS: AXError = 0;
const UTF8: u32 = 0x0800_0100;
/// Seconds one AX call may wait for the app before failing.
const MESSAGING_TIMEOUT: f32 = 0.15;
const MAX_CHILDREN: CFIndex = 400;
/// `kCFNumberSInt64Type`.
const K_CF_NUMBER_SINT64_TYPE: CFIndex = 4;

// SAFETY (all extern blocks): signatures follow Apple's ApplicationServices / CoreFoundation
// headers; every returned reference is released through `Cf`.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
    fn AXIsProcessTrusted() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: bool,
    ) -> CFStringRef;
    fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    fn CFStringGetCString(s: CFStringRef, buf: *mut u8, size: CFIndex, encoding: u32) -> bool;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFArrayRef, i: CFIndex) -> CFTypeRef;
    fn CFBooleanGetValue(b: CFTypeRef) -> bool;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(n: CFTypeRef, the_type: CFIndex, value_ptr: *mut c_void) -> bool;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

/// An owned CoreFoundation reference, released on drop.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we own one reference to this object.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cfstr(s: &str) -> Cf {
    // SAFETY: creates a CFString from valid UTF-8 bytes; the result is owned.
    Cf(unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            UTF8,
            false,
        )
    })
}

/// Longest value converted (UTF-16 units). A huge text area isn't copied whole: the context
/// window only keeps 24,000 chars around the selection anyway.
const MAX_STRING_UNITS: CFIndex = 200_000;

fn to_string(s: CFTypeRef) -> Option<String> {
    // SAFETY: type-checked before use; the buffer is sized for the worst-case UTF-8 length.
    unsafe {
        if s.is_null() || CFGetTypeID(s) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(s);
        if len > MAX_STRING_UNITS {
            return None;
        }
        let cap = len * 4 + 1;
        let mut buf = vec![0u8; cap as usize];
        if !CFStringGetCString(s, buf.as_mut_ptr(), cap, UTF8) {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        buf.truncate(end);
        String::from_utf8(buf).ok()
    }
}

fn attr(el: AXUIElementRef, name: &str) -> Option<Cf> {
    let key = cfstr(name);
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: `el` is a live AXUIElement; on success `out` is an owned (+1) reference.
    let err = unsafe { AXUIElementCopyAttributeValue(el, key.0, &mut out) };
    (err == AX_SUCCESS && !out.is_null()).then_some(Cf(out))
}

fn attr_string(el: AXUIElementRef, name: &str) -> String {
    attr(el, name)
        .and_then(|v| to_string(v.0))
        .unwrap_or_default()
}

/// A secure (password) field, or a text-entry element whose subrole can't be read: fail closed
/// so a timeout never exposes a password's value.
fn is_secure(el: AXUIElementRef) -> bool {
    let role = attr_string(el, "AXRole");
    match attr(el, "AXSubrole").and_then(|v| to_string(v.0)) {
        Some(sub) => sub == "AXSecureTextField",
        None => matches!(
            role.as_str(),
            "AXTextField" | "AXTextArea" | "AXComboBox" | ""
        ),
    }
}

fn attr_bool(el: AXUIElementRef, name: &str) -> bool {
    attr(el, name).is_some_and(|v| {
        // SAFETY: type-checked before reading.
        unsafe { CFGetTypeID(v.0) == CFBooleanGetTypeID() && CFBooleanGetValue(v.0) }
    })
}

fn attr_i64(el: AXUIElementRef, name: &str) -> Option<i64> {
    let v = attr(el, name)?;
    let mut out: i64 = 0;
    // SAFETY: type-checked; CFNumberGetValue writes one SInt64 into `out`.
    unsafe {
        if CFGetTypeID(v.0) != CFNumberGetTypeID() {
            return None;
        }
        CFNumberGetValue(v.0, K_CF_NUMBER_SINT64_TYPE, (&mut out as *mut i64).cast()).then_some(out)
    }
}

/// Child elements, each retained so they outlive the array.
fn children(el: AXUIElementRef) -> Vec<Cf> {
    let Some(arr) = attr(el, "AXChildren") else {
        return Vec::new();
    };
    // SAFETY: type-checked; each element is retained before the array is released.
    unsafe {
        if CFGetTypeID(arr.0) != CFArrayGetTypeID() {
            return Vec::new();
        }
        let n = CFArrayGetCount(arr.0).min(MAX_CHILDREN);
        (0..n)
            .map(|i| Cf(CFRetain(CFArrayGetValueAtIndex(arr.0, i))))
            .collect()
    }
}

fn role_of(ax_role: &str, subrole: &str) -> Role {
    let _ = subrole;
    match ax_role {
        "AXWebArea" | "AXTextArea" | "AXDocument" => Role::Document,
        "AXStaticText" => Role::Text,
        "AXHeading" => Role::Heading,
        "AXTextField" | "AXSearchField" => Role::Edit,
        "AXCell" => Role::Cell,
        "AXRow" => Role::Row,
        "AXTable" | "AXOutline" | "AXList" | "AXBrowser" => Role::Table,
        "AXLink" => Role::Link,
        "AXGroup" | "AXScrollArea" | "AXSplitGroup" | "AXLayoutArea" | "AXLayoutItem" => {
            Role::Group
        }
        "AXWindow" | "AXApplication" | "AXSheet" | "AXDrawer" => Role::Window,
        "AXMenuBar"
        | "AXMenu"
        | "AXMenuItem"
        | "AXMenuBarItem"
        | "AXToolbar"
        | "AXButton"
        | "AXPopUpButton"
        | "AXMenuButton"
        | "AXCheckBox"
        | "AXRadioButton"
        | "AXTabGroup"
        | "AXScrollBar"
        | "AXSlider"
        | "AXIncrementor"
        | "AXSplitter"
        | "AXImage"
        | "AXDisclosureTriangle"
        | "AXRuler"
        | "AXValueIndicator"
        | "AXBusyIndicator"
        | "AXProgressIndicator"
        | "AXColorWell" => Role::Chrome,
        _ => Role::Other,
    }
}

fn walk(app: AXUIElementRef, deadline: Instant) -> Snapshot {
    let mut snap = Snapshot {
        source: "ax",
        ..Default::default()
    };
    // The focused window, else the app's main window.
    let Some(window) = attr(app, "AXFocusedWindow").or_else(|| attr(app, "AXMainWindow")) else {
        return snap;
    };
    // The app reports the selection directly on the focused element (fast, exact), unless
    // that element is (or might be) a secure field.
    if let Some(focused) = attr(app, "AXFocusedUIElement") {
        if !is_secure(focused.0) {
            snap.selection = attr_string(focused.0, "AXSelectedText");
        }
    }
    // SAFETY: retained for the stack; released when each `Cf` drops.
    let mut stack: Vec<(Cf, Option<usize>, usize)> =
        vec![(Cf(unsafe { CFRetain(window.0) }), None, 0)];
    while let Some((el, parent, depth)) = stack.pop() {
        if snap.nodes.len() >= MAX_NODES || Instant::now() > deadline {
            snap.truncated = true;
            break;
        }
        let Some(ax_role) = attr(el.0, "AXRole").and_then(|v| to_string(v.0)) else {
            // A role that can't be read (timeout, dead element) is never read further.
            continue;
        };
        let subrole = attr_string(el.0, "AXSubrole");
        let mut node = Node::new(role_of(&ax_role, &subrole));
        node.password = is_secure(el.0);
        if !node.password {
            node.name = attr_string(el.0, "AXTitle");
            if node.name.is_empty() {
                node.name = attr_string(el.0, "AXDescription");
            }
            node.text = attr_string(el.0, "AXValue");
            if !attr_string(el.0, "AXSelectedText").is_empty() {
                node.has_selection = true;
            }
            if ax_role == "AXCell" {
                node.cell_ref = attr_string(el.0, "AXIdentifier");
            }
            // Browser address bars are text fields whose value is the URL.
            if ax_role == "AXTextField"
                && snap.url.is_empty()
                && (node.text.starts_with("http://") || node.text.starts_with("https://"))
            {
                snap.url = node.text.chars().take(500).collect();
            }
            if attr_bool(el.0, "AXHidden") {
                continue;
            }
        }
        let stop = node.password
            || node.role == Role::Chrome
            || (node.role == Role::Document && node.text.chars().count() > 0);
        let id = snap.push(node, parent);
        if stop || depth >= MAX_DEPTH {
            continue;
        }
        for c in children(el.0).into_iter().rev() {
            stack.push((c, Some(id), depth + 1));
        }
    }
    snap
}

/// Browser tab titles of the app's focused window: the children of its `AXTabGroup` (Safari,
/// Chrome, Edge, Brave, Firefox), with `AXValue` true for the selected tab. Walks the window's
/// chrome only (never into `AXWebArea`), at most 600 elements.
pub fn tab_titles(win: &WindowInfo, budget: Duration) -> Option<Vec<(String, bool)>> {
    // SAFETY: no arguments.
    if win.pid == 0 || !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let pid = win.pid as i32;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-ax-tabs".into())
        .spawn(move || {
            // SAFETY: owned application element with a call timeout; `Cf` releases each
            // reference.
            let app = Cf(unsafe { AXUIElementCreateApplication(pid) });
            if app.0.is_null() {
                let _ = tx.send(None);
                return;
            }
            unsafe { AXUIElementSetMessagingTimeout(app.0, MESSAGING_TIMEOUT) };
            let deadline = Instant::now() + budget;
            let Some(window) =
                attr(app.0, "AXFocusedWindow").or_else(|| attr(app.0, "AXMainWindow"))
            else {
                let _ = tx.send(None);
                return;
            };
            let mut out = Vec::new();
            // SAFETY: retained for the stack; released when each `Cf` drops.
            let mut stack: Vec<(Cf, usize)> = vec![(Cf(unsafe { CFRetain(window.0) }), 0)];
            let mut visited = 0usize;
            while let Some((el, depth)) = stack.pop() {
                visited += 1;
                if visited > 600 || out.len() >= 100 || Instant::now() > deadline {
                    break;
                }
                let role = attr_string(el.0, "AXRole");
                if role == "AXTabGroup" {
                    for tab in children(el.0) {
                        let title = attr_string(tab.0, "AXTitle");
                        if !title.trim().is_empty() {
                            // Tabs are radio buttons: AXValue is a CFNumber 1 when selected
                            // (a CFBoolean in some builds).
                            let selected = attr_bool(tab.0, "AXValue")
                                || attr_i64(tab.0, "AXValue") == Some(1);
                            out.push((title.chars().take(300).collect(), selected));
                        }
                    }
                    continue;
                }
                if role == "AXWebArea" || depth >= 15 {
                    continue;
                }
                for c in children(el.0).into_iter().rev() {
                    stack.push((c, depth + 1));
                }
            }
            let _ = tx.send(Some(out));
        })
        .ok()?;
    rx.recv_timeout(budget + Duration::from_millis(150))
        .ok()
        .flatten()
}

/// `AXDocument` of the app's focused (else main) window: the open file as a `file://` URL
/// (Preview, TextEdit, Pages, Numbers, Keynote, Office for Mac, and other document apps).
pub fn window_document(win: &WindowInfo) -> Option<String> {
    // SAFETY: no arguments.
    if win.pid == 0 || !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let pid = win.pid as i32;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-ax-doc".into())
        .spawn(move || {
            // SAFETY: an owned application element with a call timeout; attributes are owned
            // references released by `Cf`.
            let app = Cf(unsafe { AXUIElementCreateApplication(pid) });
            if app.0.is_null() {
                let _ = tx.send(None);
                return;
            }
            unsafe { AXUIElementSetMessagingTimeout(app.0, MESSAGING_TIMEOUT) };
            let doc = attr(app.0, "AXFocusedWindow")
                .or_else(|| attr(app.0, "AXMainWindow"))
                .map(|w| attr_string(w.0, "AXDocument"))
                .filter(|d| !d.is_empty());
            let _ = tx.send(doc);
        })
        .ok()?;
    rx.recv_timeout(Duration::from_millis(400)).ok().flatten()
}

/// AX snapshot of the window's application, within `budget`. `None` without the
/// Accessibility permission.
pub fn snapshot(win: &WindowInfo, budget: Duration) -> Option<Snapshot> {
    if win.pid == 0 {
        return None;
    }
    // SAFETY: no arguments.
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }
    let pid = win.pid as i32;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-ax".into())
        .spawn(move || {
            // SAFETY: creates an owned application element and sets its call timeout.
            let app = Cf(unsafe { AXUIElementCreateApplication(pid) });
            if app.0.is_null() {
                let _ = tx.send(None);
                return;
            }
            // The timeout set on the application element applies to calls on elements
            // obtained from it; the system-wide element gets it too as a global default for
            // this process, so no single call can block for macOS's ~6 s default.
            unsafe {
                AXUIElementSetMessagingTimeout(app.0, MESSAGING_TIMEOUT);
                let system = Cf(AXUIElementCreateSystemWide());
                if !system.0.is_null() {
                    AXUIElementSetMessagingTimeout(system.0, MESSAGING_TIMEOUT);
                }
            }
            let snap = walk(app.0, Instant::now() + budget);
            let _ = tx.send(Some(snap));
        })
        .ok()?;
    rx.recv_timeout(budget + Duration::from_millis(150))
        .ok()
        .flatten()
}
