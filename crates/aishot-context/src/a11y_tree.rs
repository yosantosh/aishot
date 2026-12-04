//! Platform-neutral accessibility snapshot and the context logic that runs on it.
//!
//! Each OS reader (Windows UI Automation + MSAA, macOS AX, Linux AT-SPI) copies a bounded part
//! of the window's tree into a [`Snapshot`]: roles, names, values, text, and which node holds
//! the selection. Everything after that is shared and tested on any OS:
//! - find the node that holds the selection (by selection state, else by text),
//! - climb to the container that holds enough surrounding text (a paragraph is too little, the
//!   whole window too much: a message, a page, a section, a slide, a sheet region),
//! - skip window chrome (menus, toolbars, buttons, tabs, status bars),
//! - cut a window of text around the selection within the budget.
//!
//! Approach ported from the Linux daemon (`daemon/a11y_context.py`), which shipped and worked.

use aishot_core::prompt::SourceContext;
use aishot_platform::windows::WindowInfo;

/// Most nodes a reader copies (keeps the walk inside its deadline on huge pages).
pub const MAX_NODES: usize = 2500;
pub const MAX_DEPTH: usize = 45;
/// Characters of context returned around the selection.
pub const CONTEXT_CHARS: usize = 24_000;
pub const SIDE_CHARS: usize = 6_000;
/// A container is "enough" once it holds this much text (or 4x the selection).
const ENOUGH_CHARS: usize = 1_200;

/// What a node is, normalized across platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The main content area: a document, page, web area, or editor.
    Document,
    Paragraph,
    Heading,
    /// Static text or a label.
    Text,
    /// A text box, single or multi line.
    Edit,
    ListItem,
    /// A table or spreadsheet cell.
    Cell,
    /// A row of cells.
    Row,
    Table,
    Link,
    /// Grouping containers: panes, sections, articles, groups.
    Group,
    /// Menus, toolbars, buttons, tabs, scroll bars, status bars, title bars.
    Chrome,
    Window,
    Other,
}

impl Role {
    fn is_chrome(self) -> bool {
        matches!(self, Role::Chrome)
    }

    /// Roles whose own text is the unit of reading (don't also add every child's text).
    fn is_text_unit(self) -> bool {
        matches!(
            self,
            Role::Paragraph | Role::Heading | Role::Text | Role::Cell | Role::ListItem | Role::Link
        )
    }
}

/// One copied node. `parent` is `None` for the root.
#[derive(Debug, Clone)]
pub struct Node {
    pub role: Role,
    pub name: String,
    /// Value (text boxes, cells, address bars) or full text (documents, paragraphs).
    pub text: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The node reports a non-empty text selection.
    pub has_selection: bool,
    /// Secure text: never read, and nothing below it either.
    pub password: bool,
    /// Spreadsheet cell name ("B7"), when the platform reports it.
    pub cell_ref: String,
}

impl Node {
    pub fn new(role: Role) -> Self {
        Self {
            role,
            name: String::new(),
            text: String::new(),
            parent: None,
            children: Vec::new(),
            has_selection: false,
            password: false,
            cell_ref: String::new(),
        }
    }

    /// The node's own readable content: text if any, else the name. Names of chrome and of
    /// big containers ("Document", window titles) are labels, not content.
    fn own_text(&self) -> &str {
        if self.password {
            return "";
        }
        let t = self.text.trim();
        if !t.is_empty() {
            return t;
        }
        match self.role {
            Role::Paragraph
            | Role::Heading
            | Role::Text
            | Role::Cell
            | Role::ListItem
            | Role::Link
            | Role::Edit => self.name.trim(),
            _ => "",
        }
    }
}

/// A bounded copy of one window's accessibility tree.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub nodes: Vec<Node>,
    /// Browser address bar value, if the reader found one.
    pub url: String,
    /// Selected text as the platform reported it (may be empty).
    pub selection: String,
    /// Which platform API produced it ("uia", "msaa", "ax", "atspi"), for logs and the dump.
    pub source: &'static str,
    /// Nodes copied, and whether the walk stopped at the deadline or node cap.
    pub truncated: bool,
}

impl Snapshot {
    /// Add a node under `parent`, returning its index.
    pub fn push(&mut self, mut node: Node, parent: Option<usize>) -> usize {
        let id = self.nodes.len();
        node.parent = parent;
        if let Some(p) = parent {
            self.nodes[p].children.push(id);
        }
        self.nodes.push(node);
        id
    }

    fn chrome_above(&self, mut id: usize) -> bool {
        loop {
            let n = &self.nodes[id];
            if n.role.is_chrome() || n.password {
                return true;
            }
            match n.parent {
                Some(p) => id = p,
                None => return false,
            }
        }
    }

    /// All readable text under `id`, in reading order, chrome skipped, consecutive duplicates
    /// dropped. A node that is a text unit contributes its own text and not its children's.
    pub fn text_under(&self, id: usize, limit: usize) -> String {
        let mut out = String::new();
        let mut last = String::new();
        let mut stack = vec![id];
        let mut len = 0usize;
        while let Some(i) = stack.pop() {
            // `limit` counts characters (callers compare character counts; bytes would let CJK
            // text run 3x past it).
            if len >= limit {
                break;
            }
            let n = &self.nodes[i];
            if n.password || (n.role.is_chrome() && i != id) {
                continue;
            }
            let own = n.own_text();
            // A document or edit with full text is the whole content: take it and stop.
            let whole = matches!(n.role, Role::Document | Role::Edit) && own.chars().count() > 0;
            if !own.is_empty() && (n.role.is_text_unit() || whole || n.children.is_empty()) {
                let key = norm(own);
                // Single characters count when they are a cell value ("5"); elsewhere they are
                // usually icons or separators.
                let long_enough = key.chars().count() >= 2 || n.role == Role::Cell;
                if key != last && long_enough {
                    len += own.chars().count() + usize::from(!out.is_empty());
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(own);
                    last = key;
                }
                if n.role.is_text_unit() || whole {
                    continue;
                }
            }
            for &c in n.children.iter().rev() {
                stack.push(c);
            }
        }
        out
    }

    /// The node is inside a document (web page, editor body), not the app's own chrome.
    pub fn inside_document(&self, id: usize) -> bool {
        let mut cur = self.nodes[id].parent;
        while let Some(p) = cur {
            if self.nodes[p].role == Role::Document {
                return true;
            }
            cur = self.nodes[p].parent;
        }
        false
    }

    fn depth_of(&self, mut id: usize) -> usize {
        let mut d = 0;
        while let Some(p) = self.nodes[id].parent {
            d += 1;
            id = p;
        }
        d
    }

    /// The node holding the selection: the deepest one that reports a selection (macOS and
    /// Linux also report it on big ancestors such as the web area), else the smallest readable
    /// node whose text contains it.
    pub fn find_selection_node(&self, selected: &str) -> Option<usize> {
        if let Some(i) = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| n.has_selection && !n.password && !self.chrome_above(*i))
            .max_by_key(|(i, _)| self.depth_of(*i))
            .map(|(i, _)| i)
        {
            return Some(i);
        }
        let probe: String = norm(selected).chars().take(60).collect();
        if probe.chars().count() < 3 {
            return None;
        }
        self.nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| !n.password && !self.chrome_above(*i))
            .filter(|(_, n)| norm(n.own_text()).contains(&probe))
            .min_by_key(|(_, n)| n.own_text().len())
            .map(|(i, _)| i)
    }

    /// Climb from `start` to the container that holds enough text around the selection,
    /// stopping below the window root and before a container gets far too big.
    pub fn context_container(&self, start: usize, selected: &str) -> usize {
        let want = ENOUGH_CHARS.max(selected.chars().count() * 4);
        let mut best = start;
        let mut best_len = self.text_under(start, CONTEXT_CHARS * 3).chars().count();
        let mut cur = start;
        for _ in 0..10 {
            if best_len >= want {
                break;
            }
            let Some(parent) = self.nodes[cur].parent else {
                break;
            };
            if matches!(self.nodes[parent].role, Role::Window)
                || self.nodes[parent].parent.is_none()
            {
                break;
            }
            let len = self.text_under(parent, CONTEXT_CHARS * 3).chars().count();
            if len > CONTEXT_CHARS * 3 {
                break;
            }
            if len > best_len {
                best = parent;
                best_len = len;
            }
            cur = parent;
        }
        best
    }

    /// The main reading area when there's no selection to anchor on (quick ask): the
    /// document with the most text, else the root.
    pub fn main_content(&self) -> usize {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| n.role == Role::Document && !self.chrome_above(*i))
            .max_by_key(|(i, _)| self.text_under(*i, CONTEXT_CHARS).len())
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    /// Spreadsheets: the selected cell's row plus the rows above and below, as
    /// "B7: value" lines, so formulas and labels around the selection are included.
    pub fn cells_around(&self, cell: usize, rows_each_side: usize) -> Option<String> {
        let n = &self.nodes[cell];
        if n.role != Role::Cell {
            return None;
        }
        // Excel over UI Automation has no row elements: cells sit directly under the sheet,
        // named "B7". Group them by the row number in the name.
        if !n.parent.is_some_and(|p| self.nodes[p].role == Role::Row) {
            return self.cells_around_by_ref(cell, rows_each_side);
        }
        let row = n.parent.filter(|&p| self.nodes[p].role == Role::Row)?;
        let table = self.nodes[row].parent?;
        let rows = &self.nodes[table].children;
        let pos = rows.iter().position(|&r| r == row)?;
        let from = pos.saturating_sub(rows_each_side);
        let to = (pos + rows_each_side + 1).min(rows.len());
        let mut out = Vec::new();
        for &r in &rows[from..to] {
            let line: Vec<String> = self.nodes[r]
                .children
                .iter()
                .map(|&c| &self.nodes[c])
                .filter(|c| !c.own_text().is_empty())
                .map(|c| {
                    if c.cell_ref.is_empty() {
                        c.own_text().to_string()
                    } else {
                        format!("{}: {}", c.cell_ref, c.own_text())
                    }
                })
                .collect();
            if !line.is_empty() {
                out.push(line.join(" | "));
            }
        }
        (!out.is_empty()).then(|| out.join("\n"))
    }

    /// Rows around `cell` when cells carry A1-style names but no row elements (Excel).
    fn cells_around_by_ref(&self, cell: usize, rows_each_side: usize) -> Option<String> {
        let (_, row) = split_cell_ref(&self.nodes[cell].cell_ref)?;
        let parent = self.nodes[cell].parent?;
        let from = row.saturating_sub(rows_each_side as u32);
        let to = row + rows_each_side as u32;
        let mut rows: std::collections::BTreeMap<u32, Vec<(String, String)>> = Default::default();
        for &c in &self.nodes[parent].children {
            let n = &self.nodes[c];
            if n.role != Role::Cell || n.password || n.own_text().is_empty() {
                continue;
            }
            if let Some((col, r)) = split_cell_ref(&n.cell_ref) {
                if (from..=to).contains(&r) {
                    rows.entry(r)
                        .or_default()
                        .push((col, n.own_text().to_string()));
                }
            }
        }
        let lines: Vec<String> = rows
            .into_iter()
            .map(|(r, cells)| {
                cells
                    .into_iter()
                    .map(|(col, v)| format!("{col}{r}: {v}"))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// "B7" to ("B", 7); `None` for anything that isn't an A1-style cell name.
fn split_cell_ref(s: &str) -> Option<(String, u32)> {
    let s = s.trim();
    let digits = s.find(|c: char| c.is_ascii_digit())?;
    let (col, row) = s.split_at(digits);
    // Excel columns are 1-3 letters (A..XFD); "Sheet1" is not a cell.
    if !(1..=3).contains(&col.len())
        || !col.chars().all(|c| c.is_ascii_alphabetic())
        || !row.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((col.to_ascii_uppercase(), row.parse().ok()?))
}

/// Structure summary without content: node counts per role, text sizes, selection, source.
/// Safe to share (no names, values, or text).
pub fn describe(snap: &Snapshot) -> String {
    use std::collections::BTreeMap;
    let mut roles: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for n in &snap.nodes {
        let e = roles.entry(format!("{:?}", n.role)).or_default();
        e.0 += 1;
        e.1 += n.own_text().chars().count();
    }
    let mut out = format!(
        "source: {}  nodes: {}{}  selection reported: {} ({} chars)  url found: {}\nroles (count / text chars):",
        snap.source,
        snap.nodes.len(),
        if snap.truncated { " (stopped at limit)" } else { "" },
        snap.nodes.iter().any(|n| n.has_selection) || !snap.selection.is_empty(),
        snap.selection.chars().count(),
        !snap.url.is_empty(),
    );
    for (role, (count, chars)) in roles {
        out.push_str(&format!(" {role} {count}/{chars}"));
    }
    out.push_str(&format!(
        "\npassword fields skipped: {}",
        snap.nodes.iter().filter(|n| n.password).count()
    ));
    out
}

pub fn norm(text: &str) -> String {
    text.replace('\u{2019}', "'")
        .replace(['\u{201c}', '\u{201d}'], "\"")
        .replace('\u{fffc}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Lower-cased non-whitespace characters of `s`, each with its char index in `s`, so a match
/// found in the squashed text maps back to an exact position in the original.
fn squash_with_index(s: &str) -> (Vec<char>, Vec<usize>) {
    let mut out = Vec::new();
    let mut idx = Vec::new();
    for (i, c) in s.chars().enumerate() {
        let c = match c {
            '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            c => c,
        };
        if c.is_whitespace() || c == '\u{fffc}' {
            continue;
        }
        for l in c.to_lowercase() {
            out.push(l);
            idx.push(i);
        }
    }
    (out, idx)
}

/// A bounded window of `CONTEXT_CHARS` around `selected` inside `full`.
pub fn window_around_text(full: &str, selected: &str) -> String {
    let chars: Vec<char> = full.chars().collect();
    if chars.len() <= CONTEXT_CHARS {
        return full.to_string();
    }
    // Match ignoring whitespace and case, then map back to the original char index.
    let (hay, hay_idx) = squash_with_index(full);
    let (needle, _) = squash_with_index(selected);
    let needle: Vec<char> = needle.into_iter().take(60).collect();
    let found = (needle.len() >= 3)
        .then(|| {
            hay.windows(needle.len())
                .position(|w| w == needle.as_slice())
        })
        .flatten();
    let Some(pos) = found else {
        return format!("{} …", chars[..CONTEXT_CHARS].iter().collect::<String>());
    };
    let approx_char = hay_idx[pos].min(chars.len());
    let sel_chars = selected.chars().count();
    let start = approx_char.saturating_sub(SIDE_CHARS);
    let end = (approx_char + sel_chars + SIDE_CHARS).min(chars.len());
    let mid: String = chars[start..end].iter().collect();
    format!(
        "{}{}{}",
        if start > 0 { "… " } else { "" },
        mid,
        if end < chars.len() { " …" } else { "" }
    )
}

/// The context for a selection (or, with an empty selection, for the window's main content).
/// `None` when the tree gives nothing beyond the selection itself.
pub fn context_from_snapshot(
    snap: &Snapshot,
    win: Option<&WindowInfo>,
    selected: &str,
) -> Option<SourceContext> {
    if snap.nodes.is_empty() {
        return None;
    }
    let selected = if selected.trim().is_empty() {
        snap.selection.as_str()
    } else {
        selected
    };
    let (text, scope) = match (!selected.trim().is_empty())
        .then(|| snap.find_selection_node(selected))
        .flatten()
    {
        Some(node) => {
            if let Some(cells) = snap.cells_around(node, 3) {
                (cells, "the spreadsheet rows around the selected cell")
            } else {
                let c = snap.context_container(node, selected);
                (
                    snap.text_under(c, CONTEXT_CHARS * 3),
                    "the text around the selection in the active window",
                )
            }
        }
        None => (
            snap.text_under(snap.main_content(), CONTEXT_CHARS * 3),
            "visible text read from the active application window",
        ),
    };
    let text = text.trim();
    // Only useful if it adds meaningfully more than the selection itself.
    if text.chars().count() <= selected.trim().chars().count() + 40 {
        return None;
    }
    Some(SourceContext {
        file_name: String::new(),
        location: if snap.url.is_empty() {
            "active window text".into()
        } else {
            "browser accessibility view".into()
        },
        app: win.map(|w| w.app.clone()).unwrap_or_default(),
        window_title: win.map(|w| w.title.clone()).unwrap_or_default(),
        url: snap.url.clone(),
        scope_desc: scope.into(),
        text: window_around_text(text, selected),
        has_window_image: false,
        session: String::new(),
        intent_hint: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_node(role: Role, text: &str) -> Node {
        let mut n = Node::new(role);
        n.text = text.into();
        n
    }

    /// Window > [toolbar > buttons], Document > [section A > paras], [section B > paras].
    fn doc_tree() -> Snapshot {
        let mut s = Snapshot::default();
        let win = s.push(Node::new(Role::Window), None);
        let bar = s.push(Node::new(Role::Chrome), Some(win));
        let mut b = Node::new(Role::Chrome);
        b.name = "Bold".into();
        s.push(b, Some(bar));
        let doc = s.push(Node::new(Role::Document), Some(win));
        let a = s.push(Node::new(Role::Group), Some(doc));
        s.push(text_node(Role::Heading, "Chapter 1: Cells"), Some(a));
        s.push(
            text_node(
                Role::Paragraph,
                "Mitochondria are the powerhouse of the cell.",
            ),
            Some(a),
        );
        let bsec = s.push(Node::new(Role::Group), Some(doc));
        s.push(text_node(Role::Heading, "Chapter 2: Plants"), Some(bsec));
        s.push(
            text_node(
                Role::Paragraph,
                "Photosynthesis converts light energy into chemical energy.",
            ),
            Some(bsec),
        );
        s.push(
            text_node(
                Role::Paragraph,
                "Chlorophyll absorbs mostly blue and red light.",
            ),
            Some(bsec),
        );
        s
    }

    #[test]
    fn selection_climbs_to_the_section_and_skips_chrome() {
        let s = doc_tree();
        let node = s.find_selection_node("converts light energy").unwrap();
        assert!(s.nodes[node].text.starts_with("Photosynthesis"));
        let ctx = context_from_snapshot(&s, None, "converts light energy").unwrap();
        assert!(ctx.text.contains("Chlorophyll absorbs"));
        assert!(ctx.text.contains("Chapter 2: Plants"));
        // The whole document is small, so the climb continues to it.
        assert!(ctx.text.contains("Mitochondria"));
        // Toolbar labels are never content.
        assert!(!ctx.text.contains("Bold"));
    }

    #[test]
    fn reported_selection_wins_over_text_match() {
        let mut s = doc_tree();
        // "energy" appears in a paragraph, but the platform says another node holds it.
        let other = s
            .nodes
            .iter()
            .position(|n| n.text.starts_with("Mitochondria"))
            .unwrap();
        s.nodes[other].has_selection = true;
        assert_eq!(s.find_selection_node("energy"), Some(other));
    }

    #[test]
    fn password_fields_are_never_read() {
        let mut s = doc_tree();
        let doc = s
            .nodes
            .iter()
            .position(|n| n.role == Role::Document)
            .unwrap();
        let mut pw = text_node(Role::Edit, "hunter2-secret");
        pw.password = true;
        s.push(pw, Some(doc));
        assert!(!s.text_under(0, 100_000).contains("hunter2"));
        assert!(s.find_selection_node("hunter2-secret").is_none());
    }

    #[test]
    fn spreadsheet_cell_gives_rows_around_it() {
        let mut s = Snapshot::default();
        let win = s.push(Node::new(Role::Window), None);
        let table = s.push(Node::new(Role::Table), Some(win));
        let mut target = 0;
        for r in 1..=9 {
            let row = s.push(Node::new(Role::Row), Some(table));
            for (col, val) in [("A", format!("Item {r}")), ("B", format!("{}", r * 10))] {
                let mut c = text_node(Role::Cell, &val);
                c.cell_ref = format!("{col}{r}");
                let id = s.push(c, Some(row));
                if r == 5 && col == "B" {
                    target = id;
                }
            }
        }
        s.nodes[target].has_selection = true;
        let around = s.cells_around(target, 2).unwrap();
        assert_eq!(around.lines().count(), 5);
        assert!(around.starts_with("A3: Item 3 | B3: 30"));
        assert!(around.contains("B5: 50"));
        assert!(!around.contains("Item 8"));
        let ctx = context_from_snapshot(&s, None, "50").unwrap();
        assert!(ctx.scope_desc.contains("spreadsheet"));
    }

    #[test]
    fn no_selection_reads_the_main_document() {
        let s = doc_tree();
        let ctx = context_from_snapshot(&s, None, "").unwrap();
        assert!(ctx.text.contains("Mitochondria") && ctx.text.contains("Chlorophyll"));
        assert!(!ctx.text.contains("Bold"));
    }

    #[test]
    fn tiny_trees_add_nothing() {
        let mut s = Snapshot::default();
        let w = s.push(Node::new(Role::Window), None);
        s.push(
            text_node(Role::Paragraph, "just the selected words"),
            Some(w),
        );
        assert!(context_from_snapshot(&s, None, "just the selected words").is_none());
    }

    #[test]
    fn whole_document_text_is_taken_once() {
        // Word and browsers: the Document node itself has the full text, and its children
        // repeat pieces of it. Take the document text once.
        let mut s = Snapshot::default();
        let w = s.push(Node::new(Role::Window), None);
        let full = "Line one of the report.\nLine two of the report.\nLine three.";
        let d = s.push(text_node(Role::Document, full), Some(w));
        s.push(
            text_node(Role::Paragraph, "Line one of the report."),
            Some(d),
        );
        let t = s.text_under(d, 10_000);
        assert_eq!(t.matches("Line one").count(), 1);
    }

    #[test]
    fn excel_cells_without_rows_group_by_cell_name() {
        // UI Automation in Excel: cells are direct children of the sheet, named "B7".
        let mut s = Snapshot::default();
        let w = s.push(Node::new(Role::Window), None);
        let sheet = s.push(Node::new(Role::Table), Some(w));
        let mut target = 0;
        for r in 1..=9u32 {
            for (col, val) in [("A", format!("Item {r}")), ("B", format!("{}", r))] {
                let mut c = text_node(Role::Cell, &val);
                c.cell_ref = format!("{col}{r}");
                let id = s.push(c, Some(sheet));
                if r == 5 && col == "B" {
                    target = id;
                }
            }
        }
        let around = s.cells_around(target, 1).unwrap();
        assert_eq!(
            around,
            "A4: Item 4 | B4: 4\nA5: Item 5 | B5: 5\nA6: Item 6 | B6: 6"
        );
        assert_eq!(split_cell_ref("aa12"), Some(("AA".into(), 12)));
        assert_eq!(split_cell_ref("Sheet1"), None);
    }

    #[test]
    fn page_fields_are_inside_the_document() {
        // A text box in the web page is not the browser's address bar.
        let mut s = Snapshot::default();
        let w = s.push(Node::new(Role::Window), None);
        let bar = s.push(Node::new(Role::Edit), Some(w));
        let page = s.push(Node::new(Role::Document), Some(w));
        let form = s.push(Node::new(Role::Group), Some(page));
        let field = s.push(Node::new(Role::Edit), Some(form));
        assert!(!s.inside_document(bar));
        assert!(s.inside_document(field));
    }

    #[test]
    fn deepest_reported_selection_wins() {
        // macOS/Linux report the selection on the web area and on the paragraph inside it.
        let mut s = doc_tree();
        let doc = s
            .nodes
            .iter()
            .position(|n| n.role == Role::Document)
            .unwrap();
        let para = s
            .nodes
            .iter()
            .position(|n| n.text.starts_with("Chlorophyll"))
            .unwrap();
        s.nodes[doc].has_selection = true;
        s.nodes[para].has_selection = true;
        assert_eq!(s.find_selection_node("anything"), Some(para));
    }

    #[test]
    fn window_survives_heavy_whitespace_and_counts_chars() {
        // Lots of runs of spaces before the selection: the cut must still contain it.
        let big = format!(
            "{}TARGET sentence{}",
            "word      \n\n\t   ".repeat(6_000),
            " tail".repeat(6_000)
        );
        let w = window_around_text(&big, "TARGET sentence");
        assert!(w.contains("TARGET sentence"));
        // CJK text: the limit is in characters, not bytes.
        let mut s = Snapshot::default();
        let r = s.push(Node::new(Role::Window), None);
        for i in 0..10 {
            s.push(
                text_node(Role::Paragraph, &format!("{i}{}", "光合作用".repeat(50))),
                Some(r),
            );
        }
        let t = s.text_under(r, 1_000);
        assert!(t.chars().count() >= 1_000);
    }

    #[test]
    fn window_is_cut_around_the_selection() {
        let big = format!("{}NEEDLE here{}", "a ".repeat(20_000), " b".repeat(20_000));
        let w = window_around_text(&big, "NEEDLE here");
        assert!(w.contains("NEEDLE here"));
        assert!(w.chars().count() < big.chars().count());
        assert!(w.starts_with("… ") && w.ends_with(" …"));
    }
}
