//! Linux accessibility reader over AT-SPI2 (D-Bus), the protocol GTK, Qt, LibreOffice
//! (gtk3 VCL), Firefox, Chromium, Thunderbird, Evolution, and Electron apps speak.
//!
//! Uses the `atspi` proxies already in the build through GPUI (`accesskit_unix`), so no new
//! crate is added. The walk runs on a short-lived thread with its own blocking executor and a
//! hard deadline; nothing here touches the UI thread.
//!
//! Approach from the shipped Python daemon (`daemon/a11y_context.py`): find the app by process
//! id, take its active frame, walk showing nodes, read text through the Text interface.

use std::time::{Duration, Instant};

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::bus::BusProxy;
use atspi::proxy::proxy_ext::ProxyExt;
use atspi::{Interface, Role as AtRole, State};

use aishot_platform::windows::WindowInfo;

use crate::a11y_tree::{Node, Role, Snapshot, MAX_DEPTH, MAX_NODES};

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
/// Characters read from one text node.
const NODE_TEXT_CHARS: i32 = 200_000;
/// Children read per node (huge lists are cut).
const MAX_CHILDREN: usize = 400;

fn role_of(r: AtRole) -> Role {
    use AtRole::*;
    match r {
        DocumentFrame | DocumentText | DocumentWeb | DocumentEmail | DocumentSpreadsheet
        | DocumentPresentation | Terminal | Page => Role::Document,
        Paragraph | BlockQuote | Comment | Footnote | Caption => Role::Paragraph,
        Heading => Role::Heading,
        Label | Static | Text => Role::Text,
        Entry => Role::Edit,
        PasswordText => Role::Edit,
        ListItem | TreeItem | DescriptionTerm | DescriptionValue => Role::ListItem,
        TableCell => Role::Cell,
        TableRow => Role::Row,
        Table | TreeTable | List | ListBox | Tree => Role::Table,
        Link => Role::Link,
        Section | Panel | Grouping | Article | Form | Landmark | ScrollPane | Viewport | Filler
        | SplitPane | HTMLContainer | Embedded => Role::Group,
        Frame | Window | Dialog | Application => Role::Window,
        MenuBar | Menu | MenuItem | CheckMenuItem | RadioMenuItem | TearoffMenuItem | PopupMenu
        | ToolBar | Button | PushButtonMenu | ToggleButton | RadioButton | CheckBox | ComboBox
        | ScrollBar | StatusBar | TitleBar | PageTab | PageTabList | Separator | Slider
        | SpinButton | ToolTip | Ruler | ProgressBar | LevelBar | Notification | InfoBar | Icon
        | Image | Editbar => Role::Chrome,
        _ => Role::Other,
    }
}

/// Longest a single D-Bus call may wait for a reply. A hung app then fails the call instead of
/// keeping the reader thread and its connection alive.
const CALL_TIMEOUT: Duration = Duration::from_millis(150);

/// The accessibility bus (separate from the session bus on GNOME/KDE).
async fn a11y_connection() -> Option<zbus::Connection> {
    let session = zbus::connection::Builder::session()
        .ok()?
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await
        .ok()?;
    let address = BusProxy::new(&session)
        .await
        .ok()?
        .get_address()
        .await
        .ok()?;
    zbus::connection::Builder::address(address.as_str())
        .ok()?
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await
        .ok()
}

async fn proxy<'a>(
    conn: &'a zbus::Connection,
    dest: String,
    path: String,
) -> Option<AccessibleProxy<'a>> {
    AccessibleProxy::builder(conn)
        .destination(dest)
        .ok()?
        .path(path)
        .ok()?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .ok()
}

/// The application whose D-Bus peer runs as `pid`, and its active (else first) frame.
async fn app_frame<'a>(conn: &'a zbus::Connection, pid: u32) -> Option<AccessibleProxy<'a>> {
    let root = proxy(conn, REGISTRY.into(), ROOT_PATH.into()).await?;
    let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    for app in root.get_children().await.ok()? {
        let Some(name) = app.name_as_str().map(str::to_string) else {
            continue;
        };
        let Ok(bus_name) = zbus::names::BusName::try_from(name.as_str()) else {
            continue;
        };
        let app_pid = dbus
            .get_connection_unix_process_id(bus_name)
            .await
            .unwrap_or(0);
        if app_pid != pid {
            continue;
        }
        let app_proxy = proxy(conn, name.clone(), app.path_as_str().to_string()).await?;
        let frames = app_proxy.get_children().await.ok()?;
        let mut first = None;
        for f in frames {
            let Some(fp) = proxy(conn, name.clone(), f.path_as_str().to_string()).await else {
                continue;
            };
            if fp
                .get_state()
                .await
                .is_ok_and(|s| s.contains(State::Active))
            {
                return Some(fp);
            }
            first.get_or_insert(fp);
        }
        return first;
    }
    None
}

async fn walk(conn: &zbus::Connection, frame: AccessibleProxy<'_>, deadline: Instant) -> Snapshot {
    let mut snap = Snapshot {
        source: "atspi",
        ..Default::default()
    };
    let dest = frame.inner().destination().to_string();
    let mut stack: Vec<(String, Option<usize>, usize)> =
        vec![(frame.inner().path().to_string(), None, 0)];
    while let Some((path, parent, depth)) = stack.pop() {
        if snap.nodes.len() >= MAX_NODES || Instant::now() > deadline {
            snap.truncated = true;
            break;
        }
        let Some(acc) = proxy(conn, dest.clone(), path).await else {
            continue;
        };
        let state = acc.get_state().await.unwrap_or_default();
        if depth > 1 && !state.contains(State::Showing) {
            continue;
        }
        // A role that can't be read could be a password field: skip the node (fail closed).
        let Ok(at_role) = acc.get_role().await else {
            continue;
        };
        let mut node = Node::new(role_of(at_role));
        node.password = at_role == AtRole::PasswordText;
        if !node.password {
            node.name = acc.name().await.unwrap_or_default();
            let ifaces = acc.get_interfaces().await.unwrap_or_default();
            if ifaces.contains(Interface::Text) {
                if let Ok(proxies) = acc.proxies().await {
                    if let Ok(text) = proxies.text().await {
                        let n = text.character_count().await.unwrap_or(0);
                        if n > 0 {
                            node.text = text
                                .get_text(0, n.min(NODE_TEXT_CHARS))
                                .await
                                .unwrap_or_default();
                        }
                        if text.get_nselections().await.unwrap_or(0) > 0 {
                            if let Ok((s, e)) = text.get_selection(0).await {
                                if e > s {
                                    node.has_selection = true;
                                    if snap.selection.is_empty() {
                                        snap.selection =
                                            text.get_text(s, e).await.unwrap_or_default();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if node.role == Role::Edit
                && snap.url.is_empty()
                && (node.text.starts_with("http://") || node.text.starts_with("https://"))
            {
                snap.url = node.text.chars().take(500).collect();
            }
        }
        let stop = node.password
            || node.role == Role::Chrome
            // A document with its full text needs no walk below it.
            || (node.role == Role::Document && !node.text.trim().is_empty())
            || node.role == Role::Paragraph;
        let id = snap.push(node, parent);
        if stop || depth >= MAX_DEPTH {
            continue;
        }
        let kids = acc.get_children().await.unwrap_or_default();
        for k in kids.into_iter().take(MAX_CHILDREN).rev() {
            stack.push((k.path_as_str().to_string(), Some(id), depth + 1));
        }
    }
    snap
}

/// Names of `PageTab` nodes (browser tab strips) under the active frame, with whether each is
/// selected. Walks only until tabs are found, at most 600 nodes.
async fn walk_tabs(
    conn: &zbus::Connection,
    frame: AccessibleProxy<'_>,
    deadline: Instant,
) -> Vec<(String, bool)> {
    let dest = frame.inner().destination().to_string();
    let mut stack = vec![(frame.inner().path().to_string(), 0usize)];
    let mut out = Vec::new();
    let mut visited = 0usize;
    while let Some((path, depth)) = stack.pop() {
        visited += 1;
        if visited > 600 || out.len() >= 100 || Instant::now() > deadline {
            break;
        }
        let Some(acc) = proxy(conn, dest.clone(), path).await else {
            continue;
        };
        let Ok(role) = acc.get_role().await else {
            continue;
        };
        if role == AtRole::PageTab {
            let name = acc.name().await.unwrap_or_default();
            let state = acc.get_state().await.unwrap_or_default();
            if !name.trim().is_empty() {
                out.push((
                    name.chars().take(300).collect(),
                    state.contains(State::Selected),
                ));
            }
            continue;
        }
        // Tab strips are in the window's chrome, never inside the page.
        if matches!(role, AtRole::DocumentWeb | AtRole::DocumentFrame) || depth >= 20 {
            continue;
        }
        let kids = acc.get_children().await.unwrap_or_default();
        for k in kids.into_iter().take(MAX_CHILDREN).rev() {
            stack.push((k.path_as_str().to_string(), depth + 1));
        }
    }
    out
}

/// Browser tab titles of the window's application, within `budget`.
pub fn tab_titles(win: &WindowInfo, budget: Duration) -> Option<Vec<(String, bool)>> {
    if win.pid == 0 {
        return None;
    }
    let pid = win.pid;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aishot-atspi-tabs".into())
        .spawn(move || {
            let deadline = Instant::now() + budget;
            let tabs = futures_lite::future::block_on(async move {
                let conn = a11y_connection().await?;
                let frame = app_frame(&conn, pid).await?;
                Some(walk_tabs(&conn, frame, deadline).await)
            });
            let _ = tx.send(tabs);
        })
        .ok()?;
    rx.recv_timeout(budget + Duration::from_millis(100))
        .ok()
        .flatten()
}

/// AT-SPI snapshot of the window's application, within `budget`.
pub fn snapshot(win: &WindowInfo, budget: Duration) -> Option<Snapshot> {
    if win.pid == 0 {
        return None;
    }
    let pid = win.pid;
    let (tx, rx) = std::sync::mpsc::channel();
    // D-Bus calls block on replies; a stalled app must not hold the caller past the budget.
    std::thread::Builder::new()
        .name("aishot-atspi".into())
        .spawn(move || {
            let deadline = Instant::now() + budget;
            let snap = futures_lite::future::block_on(async move {
                let conn = a11y_connection().await?;
                let frame = app_frame(&conn, pid).await?;
                Some(walk(&conn, frame, deadline).await)
            });
            let _ = tx.send(snap);
        })
        .ok()?;
    rx.recv_timeout(budget + Duration::from_millis(100))
        .ok()
        .flatten()
}
