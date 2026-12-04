//! Windows accessibility reader: UI Automation first, MSAA for apps without native UIA.
//!
//! - UI Automation covers Microsoft Office (Word, Excel, PowerPoint, Outlook are full UIA
//!   providers: documents have a TextPattern, Excel cells are DataItems with a Value and an
//!   AutomationId like "B7"), browsers, WinUI/WPF/WinForms apps, Notepad, and most others.
//! - MSAA (IAccessible) covers LibreOffice, which has no native UIA support (UIA only sees one
//!   `Window` node): its Writer document is MSAA role `document` with one child per paragraph,
//!   the paragraph text in `accValue`. Verified on LibreOffice 25.x.
//!
//! Both copy a bounded part of the tree into an [`a11y_tree::Snapshot`]; the shared code finds
//! the selection, the container, and the text window.

use std::time::{Duration, Instant};

use aishot_platform::windows::WindowInfo;
use uiautomation::patterns::{
    UIPatternType, UISelectionItemPattern, UITextPattern, UIValuePattern,
};
use uiautomation::types::{ControlType, TextPatternRangeEndpoint, TextUnit, TreeScope, UIProperty};
use uiautomation::{UIAutomation, UIElement};

use crate::a11y_tree::{Node, Role, Snapshot, MAX_DEPTH, MAX_NODES};

/// Characters read from one document TextPattern (Word, browsers). Enough for a long chapter.
const DOC_TEXT_CHARS: i32 = 200_000;
/// Characters taken before and after the selection inside a TextPattern.
const AROUND_CHARS: i32 = 6_000;

fn role_of(ct: Option<ControlType>) -> Role {
    match ct {
        Some(ControlType::Document) => Role::Document,
        Some(ControlType::Text) => Role::Text,
        Some(ControlType::Edit) => Role::Edit,
        Some(ControlType::Hyperlink) => Role::Link,
        Some(ControlType::ListItem | ControlType::TreeItem) => Role::ListItem,
        Some(ControlType::DataItem) => Role::Cell,
        Some(ControlType::Header | ControlType::HeaderItem) => Role::Heading,
        Some(ControlType::Table | ControlType::DataGrid | ControlType::List) => Role::Table,
        Some(ControlType::Group | ControlType::Pane | ControlType::Custom) => Role::Group,
        Some(ControlType::Window) => Role::Window,
        Some(
            ControlType::MenuBar
            | ControlType::Menu
            | ControlType::MenuItem
            | ControlType::ToolBar
            | ControlType::Button
            | ControlType::SplitButton
            | ControlType::Tab
            | ControlType::TabItem
            | ControlType::ScrollBar
            | ControlType::StatusBar
            | ControlType::TitleBar
            | ControlType::CheckBox
            | ControlType::RadioButton
            | ControlType::ComboBox
            | ControlType::Slider
            | ControlType::Spinner
            | ControlType::ToolTip
            | ControlType::Thumb
            | ControlType::Separator
            | ControlType::Image,
        ) => Role::Chrome,
        _ => Role::Other,
    }
}

/// Text from a TextPattern: the selection plus `AROUND_CHARS` on each side when something is
/// selected (fast on huge documents), else the whole document range (capped).
fn pattern_text(el: &UIElement) -> Option<(String, String)> {
    pattern_text_with(el, true)
}

/// `whole_if_none`: read the whole document range when nothing is selected. The selection
/// fast path passes `false` so it never reads a 200,000-char document just to find no
/// selection.
fn pattern_text_with(el: &UIElement, whole_if_none: bool) -> Option<(String, String)> {
    let pat = el.get_pattern::<UITextPattern>().ok()?;
    let ranges = pat.get_selection().unwrap_or_default();
    let selection: String = ranges
        .iter()
        .filter_map(|r| r.get_text(16_000).ok())
        .filter(|t| !t.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if selection.is_empty() && !whole_if_none {
        return None;
    }
    if !selection.is_empty() {
        if let Some(range) = ranges.into_iter().next() {
            let around = range;
            let _ = around.move_endpoint_by_unit(
                TextPatternRangeEndpoint::Start,
                TextUnit::Character,
                -AROUND_CHARS,
            );
            let _ = around.move_endpoint_by_unit(
                TextPatternRangeEndpoint::End,
                TextUnit::Character,
                AROUND_CHARS,
            );
            if let Ok(t) = around.get_text(AROUND_CHARS * 2 + 16_000) {
                if !t.trim().is_empty() {
                    return Some((t, selection));
                }
            }
        }
    }
    let t = pat
        .get_document_range()
        .ok()
        .and_then(|r| r.get_text(DOC_TEXT_CHARS).ok())?;
    Some((t, selection))
}

/// Builds the snapshot from a cached element tree. Names, types, password flags, and cell ids
/// come from the cache (no cross-process call); only documents and edits make live calls
/// (their TextPattern), and values are read live only where a node has no name.
struct Build {
    snap: Snapshot,
    deadline: Instant,
}

impl Build {
    fn over(&self) -> bool {
        self.snap.nodes.len() >= MAX_NODES || Instant::now() > self.deadline
    }

    /// Add one element; returns its index if its children should be read too.
    fn add_one(&mut self, el: &UIElement, parent: Option<usize>) -> Option<usize> {
        let ct = el.get_cached_control_type().ok();
        let mut node = Node::new(role_of(ct));
        // Unknown means password: never read it.
        node.password = el.is_cached_password().unwrap_or(true);
        if !node.password {
            node.name = el.get_cached_name().unwrap_or_default();
            // A TextPattern read is a live cross-process call; skip it past the deadline.
            if matches!(node.role, Role::Document | Role::Edit) && !self.over() {
                if let Some((text, sel)) = pattern_text(el) {
                    node.has_selection = !sel.is_empty();
                    if node.has_selection && self.snap.selection.is_empty() {
                        self.snap.selection = sel;
                    }
                    node.text = text;
                }
            }
            if node.text.is_empty()
                && (node.role == Role::Edit
                    || (node.role == Role::Cell && node.name.trim().is_empty()))
            {
                if let Ok(v) = el
                    .get_cached_pattern::<UIValuePattern>()
                    .and_then(|p| p.get_cached_value())
                {
                    if self.snap.url.is_empty()
                        && node.role == Role::Edit
                        && (v.starts_with("http://") || v.starts_with("https://"))
                    {
                        self.snap.url = v.chars().take(500).collect();
                    } else {
                        node.text = v;
                    }
                }
            }
            if node.role == Role::Cell {
                // Excel: AutomationId is the cell name ("B7").
                node.cell_ref = el.get_cached_automation_id().unwrap_or_default();
            }
        }
        let password = node.password;
        // A document with its full text needs no walk below it: its children repeat it.
        let skip_children = password
            || (node.role == Role::Document && node.text.chars().count() > 0)
            || node.role == Role::Chrome;
        let id = self.snap.push(node, parent);
        (!skip_children).then_some(id)
    }
}

/// UI Automation snapshot of a window, within `budget`.
///
/// Each element's children come back with their properties from one cached call
/// (`FindAllBuildCache` on direct children), instead of 4-6 cross-process calls per element.
/// Elements whose own subtree is skipped (chrome, passwords, documents with full text) are
/// never expanded, so menus and toolbars cost one call each at most.
pub fn uia_snapshot(win: &WindowInfo, budget: Duration) -> Option<Snapshot> {
    let deadline = Instant::now() + budget;
    let auto = UIAutomation::new().ok()?;
    let cache = auto.create_cache_request().ok()?;
    for p in [
        UIProperty::ControlType,
        UIProperty::Name,
        UIProperty::IsPassword,
        UIProperty::AutomationId,
        UIProperty::ValueValue,
    ] {
        cache.add_property(p).ok()?;
    }
    cache.add_pattern(UIPatternType::Value).ok()?;
    let control_view = auto.get_control_view_condition().ok()?;
    cache.set_tree_filter(control_view.clone()).ok()?;
    let root = match auto.element_from_handle_build_cache((win.id as isize).into(), &cache) {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("uia: root request failed: {e}");
            return None;
        }
    };
    let mut b = Build {
        snap: Snapshot {
            source: "uia",
            ..Default::default()
        },
        deadline,
    };
    // Breadth-first over (element, parent index, depth); children fetched one batch per
    // element.
    let mut queue = std::collections::VecDeque::from([(root, None::<usize>, 0usize)]);
    while let Some((el, parent, depth)) = queue.pop_front() {
        if depth > MAX_DEPTH || b.over() {
            b.snap.truncated = true;
            break;
        }
        let Some(id) = b.add_one(&el, parent) else {
            continue;
        };
        let kids = el
            .find_all_build_cache(TreeScope::Children, &control_view, &cache)
            .unwrap_or_default();
        // A huge list returns every row at once; queue only what the node cap still allows.
        let room = MAX_NODES.saturating_sub(b.snap.nodes.len() + queue.len());
        for k in kids.into_iter().take(room) {
            queue.push_back((k, Some(id), depth + 1));
        }
    }
    Some(b.snap)
}

/// Fast path for a selection: the focused element (or a near ancestor) of the target window's
/// process whose TextPattern reports a selection gives the selection plus `AROUND_CHARS` on
/// each side in two or three calls. Covers Word, Notepad, browsers, Edge PDF, Outlook, and
/// most editors without walking the window.
pub fn focused_snapshot(win: &WindowInfo) -> Option<Snapshot> {
    let auto = UIAutomation::new().ok()?;
    let walker = auto.get_control_view_walker().ok()?;
    let mut el = auto.get_focused_element().ok()?;
    if el.get_process_id().ok()? != win.pid {
        return None;
    }
    for _ in 0..6 {
        if el.is_password().unwrap_or(true) {
            return None;
        }
        if let Some((text, sel)) =
            pattern_text_with(&el, false).filter(|(_, s)| !s.trim().is_empty())
        {
            let mut snap = Snapshot {
                source: "uia",
                selection: sel,
                ..Default::default()
            };
            let w = snap.push(Node::new(Role::Window), None);
            let mut doc = Node::new(Role::Document);
            doc.name = el.get_name().unwrap_or_default();
            doc.text = text;
            doc.has_selection = true;
            snap.push(doc, Some(w));
            return Some(snap);
        }
        el = walker.get_parent(&el).ok()?;
    }
    None
}

/// Values of a few named fields in the window, for finding the open file: a browser's address
/// bar (the first edit box; it holds the path of a local PDF) and a PDF viewer's "Page number"
/// box. Two `FindFirst` calls (about 10-70 ms on a low-end PC), on a worker thread with a
/// hard timeout.
pub fn viewer_fields(win: &WindowInfo, budget: Duration) -> Option<(String, String)> {
    let hwnd = win.id as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-uia-fields".into())
        .spawn(move || {
            let _ = tx.send(viewer_fields_blocking(hwnd));
        })
        .ok()?;
    rx.recv_timeout(budget).ok().flatten()
}

fn viewer_fields_blocking(hwnd: isize) -> Option<(String, String)> {
    let auto = UIAutomation::new().ok()?;
    let root = auto.element_from_handle(hwnd.into()).ok()?;
    let edit = auto
        .create_property_condition(
            UIProperty::ControlType,
            (ControlType::Edit as i32).into(),
            None,
        )
        .ok()?;
    let value = |el: &UIElement| -> String {
        if el.is_password().unwrap_or(true) {
            return String::new();
        }
        el.get_pattern::<UIValuePattern>()
            .and_then(|p| p.get_value())
            .unwrap_or_default()
            .chars()
            .take(2_000)
            .collect()
    };
    // Only the browser's own address bar, never an edit box inside the page (a page could
    // put any path there): Chromium's omnibox class (Chrome, Edge, Brave) or Firefox's id.
    let mut address_cond = None;
    for (prop, v) in [
        (UIProperty::ClassName, "OmniboxViewViews"),
        (UIProperty::ClassName, "BraveOmniboxViewViews"),
        (UIProperty::AutomationId, "urlbar-input"),
    ] {
        let c = auto.create_property_condition(prop, v.into(), None).ok()?;
        address_cond = Some(match address_cond {
            None => c,
            Some(prev) => auto.create_or_condition(prev, c).ok()?,
        });
    }
    let address_cond = auto
        .create_and_condition(edit.clone(), address_cond?)
        .ok()?;
    let address = root
        .find_first(TreeScope::Descendants, &address_cond)
        .map(|e| value(&e))
        .unwrap_or_default();
    let page_name = auto
        .create_property_condition(UIProperty::Name, "Page number".into(), None)
        .ok()?;
    let page_cond = auto.create_and_condition(edit, page_name).ok()?;
    let page = root
        .find_first(TreeScope::Descendants, &page_cond)
        .map(|e| value(&e))
        .unwrap_or_default();
    Some((address, page))
}

/// Titles of a browser window's tabs, from its tab strip (`TabItem` elements): one
/// `FindAll` call (about 340 ms for 16 tabs on a low-end PC), on a worker thread with a hard
/// timeout. The selected tab is reported too.
pub fn tab_titles(win: &WindowInfo, budget: Duration) -> Option<Vec<(String, bool)>> {
    let hwnd = win.id as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-uia-tabs".into())
        .spawn(move || {
            let _ = tx.send(tab_titles_blocking(hwnd));
        })
        .ok()?;
    rx.recv_timeout(budget).ok().flatten()
}

fn tab_titles_blocking(hwnd: isize) -> Option<Vec<(String, bool)>> {
    let auto = UIAutomation::new().ok()?;
    let cache = auto.create_cache_request().ok()?;
    cache.add_property(UIProperty::Name).ok()?;
    cache
        .add_property(UIProperty::SelectionItemIsSelected)
        .ok()?;
    cache.add_pattern(UIPatternType::SelectionItem).ok()?;
    let root = auto.element_from_handle(hwnd.into()).ok()?;
    let cond = auto
        .create_property_condition(
            UIProperty::ControlType,
            (ControlType::TabItem as i32).into(),
            None,
        )
        .ok()?;
    let tabs = root
        .find_all_build_cache(TreeScope::Descendants, &cond, &cache)
        .ok()?;
    Some(
        tabs.iter()
            .take(100)
            .filter_map(|t| {
                let name = t.get_cached_name().ok()?;
                let selected = t
                    .get_cached_pattern::<UISelectionItemPattern>()
                    .and_then(|p| p.is_cached_selected())
                    .unwrap_or(false);
                (!name.trim().is_empty()).then(|| (name.chars().take(300).collect(), selected))
            })
            .collect(),
    )
}

/// MSAA snapshot (LibreOffice and other apps without native UI Automation).
pub fn msaa_snapshot(win: &WindowInfo, budget: Duration) -> Option<Snapshot> {
    msaa::snapshot(win.id as isize, budget)
}

/// Apps with no native UI Automation: their UIA tree is only the MSAA proxy's window frame,
/// so read MSAA directly (LibreOffice, older Win32 and Java apps).
fn prefers_msaa(win: &WindowInfo) -> bool {
    matches!(
        win.app.to_ascii_lowercase().as_str(),
        "soffice" | "soffice.bin" | "swriter" | "scalc" | "simpress" | "sdraw"
    )
}

/// Readable text in a snapshot (to compare two readers).
fn text_chars(s: &Snapshot) -> usize {
    s.nodes
        .iter()
        .filter(|n| !n.password)
        .map(|n| n.text.chars().count())
        .sum()
}

/// The window's tree: UI Automation, or MSAA when UIA carries no text (LibreOffice: only the
/// frame and toolbars). Both share one deadline.
pub fn snapshot(win: &WindowInfo, budget: Duration) -> Option<Snapshot> {
    // UI Automation's default call timeout is about 20 s and MSAA has none, so a hung app
    // could block a read for that long. Run on a worker thread and stop waiting at the
    // budget; a stuck worker is left to finish on its own (one thread, no locks held).
    let win = win.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-uia".into())
        .spawn(move || {
            let _ = tx.send(snapshot_blocking(&win, budget));
        })
        .ok()?;
    match rx.recv_timeout(budget + Duration::from_millis(150)) {
        Ok(s) => s,
        Err(_) => {
            tracing::debug!("a11y: window read timed out");
            None
        }
    }
}

fn snapshot_blocking(win: &WindowInfo, budget: Duration) -> Option<Snapshot> {
    let t0 = Instant::now();
    if prefers_msaa(win) {
        if let Some(m) = msaa_snapshot(win, budget).filter(|m| text_chars(m) > 0) {
            return Some(m);
        }
    }
    if let Some(f) = focused_snapshot(win) {
        tracing::trace!(
            ms = t0.elapsed().as_millis() as u64,
            "uia: focused selection"
        );
        return Some(f);
    }
    let uia = uia_snapshot(win, budget.saturating_sub(t0.elapsed()));
    tracing::trace!(
        nodes = uia.as_ref().map_or(0, |s| s.nodes.len()),
        text = uia.as_ref().map_or(0, text_chars),
        truncated = uia.as_ref().is_some_and(|s| s.truncated),
        ms = t0.elapsed().as_millis() as u64,
        "uia snapshot"
    );
    let thin = uia.as_ref().is_none_or(|s| text_chars(s) == 0);
    if thin && !prefers_msaa(win) {
        let left = budget.saturating_sub(t0.elapsed());
        if let Some(m) = msaa_snapshot(win, left.max(Duration::from_millis(150))) {
            if text_chars(&m) > uia.as_ref().map_or(0, text_chars) {
                return Some(m);
            }
        }
    }
    uia
}

mod msaa {
    use std::time::{Duration, Instant};

    use windows::core::{Interface, BSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, IDispatch, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_DISPATCH, VT_I4};
    use windows::Win32::UI::Accessibility::{
        AccessibleChildren, AccessibleObjectFromWindow, IAccessible,
    };

    use crate::a11y_tree::{Node, Role, Snapshot, MAX_DEPTH, MAX_NODES};

    const OBJID_CLIENT: u32 = 0xFFFF_FFFC;
    const STATE_PROTECTED: i32 = 0x2000_0000;
    const STATE_INVISIBLE: i32 = 0x8000;
    const CHILD_SELF: i32 = 0;

    // MSAA roles, oleacc.h ROLE_SYSTEM_*.
    const TITLEBAR: i32 = 0x01;
    const MENUBAR: i32 = 0x02;
    const SCROLLBAR: i32 = 0x03;
    const GRIP: i32 = 0x04;
    const STATUSBAR: i32 = 0x17;
    const WINDOW: i32 = 0x09;
    const CLIENT: i32 = 0x0A;
    const MENUPOPUP: i32 = 0x0B;
    const MENUITEM: i32 = 0x0C;
    const TOOLTIP: i32 = 0x0D;
    const DOCUMENT: i32 = 0x0F;
    const PANE: i32 = 0x10;
    const GROUPING: i32 = 0x14;
    const SEPARATOR: i32 = 0x15;
    const TOOLBAR: i32 = 0x16;
    const TABLE: i32 = 0x18;
    const ROW: i32 = 0x1C;
    const CELL: i32 = 0x1D;
    const LINK: i32 = 0x1E;
    const LIST: i32 = 0x21;
    const LISTITEM: i32 = 0x22;
    const OUTLINE: i32 = 0x23;
    const OUTLINEITEM: i32 = 0x24;
    const PAGETAB: i32 = 0x25;
    const PAGETABLIST: i32 = 0x3C;
    const STATICTEXT: i32 = 0x29;
    const TEXT: i32 = 0x2A;
    const PUSHBUTTON: i32 = 0x2B;
    const CHECKBUTTON: i32 = 0x2C;
    const RADIOBUTTON: i32 = 0x2D;
    const COMBOBOX: i32 = 0x2E;
    const SLIDER: i32 = 0x33;
    const SPINBUTTON: i32 = 0x34;
    const BUTTONDROPDOWN: i32 = 0x38;
    const BUTTONMENU: i32 = 0x39;
    const SPLITBUTTON: i32 = 0x3E;

    fn role_of(r: i32) -> Role {
        match r {
            DOCUMENT => Role::Document,
            TEXT => Role::Edit,
            STATICTEXT => Role::Text,
            CELL => Role::Cell,
            ROW => Role::Row,
            TABLE | LIST | OUTLINE => Role::Table,
            LINK => Role::Link,
            LISTITEM | OUTLINEITEM => Role::ListItem,
            WINDOW => Role::Window,
            CLIENT | PANE | GROUPING => Role::Group,
            TITLEBAR | MENUBAR | SCROLLBAR | GRIP | STATUSBAR | MENUPOPUP | MENUITEM | TOOLTIP
            | SEPARATOR | TOOLBAR | PAGETAB | PAGETABLIST | PUSHBUTTON | CHECKBUTTON
            | RADIOBUTTON | COMBOBOX | SLIDER | SPINBUTTON | BUTTONDROPDOWN | BUTTONMENU
            | SPLITBUTTON => Role::Chrome,
            _ => Role::Other,
        }
    }

    fn self_var() -> VARIANT {
        VARIANT::from(CHILD_SELF)
    }

    fn i4(v: &VARIANT) -> Option<i32> {
        (v.vt() == VT_I4).then(|| i32::try_from(v).ok()).flatten()
    }

    fn bstr(r: windows::core::Result<BSTR>) -> String {
        r.map(|b| b.to_string()).unwrap_or_default()
    }

    fn children(acc: &IAccessible) -> Vec<IAccessible> {
        // SAFETY: plain COM calls on a live interface; the VARIANT array is sized to the count.
        let n = match unsafe { acc.accChildCount() } {
            Ok(n) => n,
            Err(e) => {
                tracing::trace!("msaa: accChildCount failed: {e}");
                return Vec::new();
            }
        };
        if n <= 0 {
            return Vec::new();
        }
        let mut arr = vec![VARIANT::default(); n.min(2_000) as usize];
        let mut got = 0i32;
        if let Err(e) = unsafe { AccessibleChildren(acc, 0, &mut arr, &mut got) } {
            tracing::trace!("msaa: AccessibleChildren({n}) failed: {e}");
            return Vec::new();
        }
        arr.truncate(got.max(0) as usize);
        arr.iter()
            .filter_map(|v| {
                // Simple child elements (VT_I4 ids) carry no separate text.
                if v.vt() != VT_DISPATCH {
                    return None;
                }
                let disp = IDispatch::try_from(v).ok()?;
                disp.cast::<IAccessible>().ok()
            })
            .collect()
    }

    /// Balances a successful `CoInitializeEx` on this thread.
    struct ComGuard(bool);

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs with the successful CoInitializeEx below on the same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    pub fn snapshot(hwnd: isize, budget: Duration) -> Option<Snapshot> {
        let deadline = Instant::now() + budget;
        // Cross-process MSAA calls need COM on this thread (UI Automation initializes it on its
        // own; MSAA doesn't). A thread already in another apartment keeps it (RPC_E_CHANGED_MODE
        // is not an error here).
        // SAFETY: standard per-thread COM initialization, undone by the guard.
        let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: standard MSAA entry point; on success `ptr` holds an IAccessible reference.
        unsafe {
            AccessibleObjectFromWindow(
                HWND(hwnd as *mut _),
                OBJID_CLIENT,
                &IAccessible::IID,
                &mut ptr,
            )
            .ok()?;
        }
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is an owned IAccessible from the call above.
        let root = unsafe { IAccessible::from_raw(ptr) };
        let mut snap = Snapshot {
            source: "msaa",
            ..Default::default()
        };
        let mut stack: Vec<(IAccessible, Option<usize>, usize)> = vec![(root, None, 0)];
        while let Some((acc, parent, depth)) = stack.pop() {
            if snap.nodes.len() >= MAX_NODES || Instant::now() > deadline {
                snap.truncated = true;
                break;
            }
            let me = self_var();
            // SAFETY: COM property reads on a live interface.
            let role = unsafe { acc.get_accRole(&me) }
                .ok()
                .and_then(|v| i4(&v))
                .unwrap_or(-1);
            // A state that can't be read counts as protected: fail closed, never read a
            // possible password's value.
            let state = unsafe { acc.get_accState(&me) }
                .ok()
                .and_then(|v| i4(&v))
                .unwrap_or(STATE_PROTECTED);
            if state & STATE_INVISIBLE != 0 && depth > 2 {
                continue;
            }
            let mut node = Node::new(role_of(role));
            node.password = state & STATE_PROTECTED != 0;
            if !node.password {
                node.name = bstr(unsafe { acc.get_accName(&me) });
                node.text = bstr(unsafe { acc.get_accValue(&me) });
                // LibreOffice paragraphs are role "client" with the text as the value.
                if role == CLIENT && !node.text.trim().is_empty() {
                    node.role = Role::Paragraph;
                }
            }
            let chrome = node.role == Role::Chrome;
            let password = node.password;
            let id = snap.push(node, parent);
            if chrome || password || depth >= MAX_DEPTH {
                continue;
            }
            let kids = children(&acc);
            for k in kids.into_iter().rev() {
                stack.push((k, Some(id), depth + 1));
            }
        }
        // Children are pushed onto the stack in reverse, so they are popped (and added to the
        // parent) in their original order: no reordering needed.
        Some(snap)
    }
}
