//! Document context: split a file into units (pages, slides, paragraphs, lines, rows), find where
//! a selection or the on-screen text is, and cut a bounded window around it.
//!
//! Budgets (tokens ≈ chars / 4), same as the Linux daemon:
//! - whole file if ≤ 6k tokens (PDF/PPTX/EPUB also ≤ 10 pages/slides/chapters)
//! - paged: previous + current + next unit (≤ 2k tokens each) + title-page excerpt
//! - prose: the paragraph ± ~1.5k tokens + heading path
//! - code: first 30 lines + 80 lines either side
//! - sheets: sheet names + header + 25 rows either side (≤ 30 columns)

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use once_cell::sync::Lazy;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, Event};
use quick_xml::Reader;
use regex::Regex;

pub const CHARS_PER_TOKEN: usize = 4;
pub const FULL_DOC_TOKENS: usize = 6000;
pub const SELECTION_TOKENS: usize = 2000;
pub const PAGE_TOKENS: usize = 2000;
pub const PAGED_FULL_MAX: usize = 10;
pub const PROSE_SIDE_TOKENS: usize = 1500;
pub const CODE_HEAD_LINES: usize = 30;
pub const CODE_SIDE_LINES: usize = 80;
pub const ROW_SIDE: usize = 25;
pub const MAX_COLS: usize = 30;
pub const MAX_SHEET_ROWS: usize = 5000;

const CODE_EXTS: &[&str] = &[
    "py", "js", "jsx", "ts", "tsx", "go", "rs", "c", "cpp", "h", "hpp", "java", "kt", "sh", "json",
    "yaml", "yml", "toml", "xml", "html", "css", "sql", "tex",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Paged,
    Prose,
    Code,
    Sheet,
}

#[derive(Debug, Clone)]
pub struct DocUnits {
    pub kind: Kind,
    pub units: Vec<String>,
    pub labels: Vec<String>,
    pub unit_name: &'static str,
    /// prose: unit index -> heading level
    pub headings: HashMap<usize, u8>,
    /// sheet: sheet name of each unit + header row per sheet
    pub sheet_of: Vec<String>,
    pub header_of: HashMap<String, String>,
    norm: Vec<String>,
}

impl DocUnits {
    fn new(kind: Kind, units: Vec<String>, labels: Vec<String>, unit_name: &'static str) -> Self {
        let norm = units.iter().map(|u| norm(u)).collect();
        Self {
            kind,
            units,
            labels,
            unit_name,
            headings: HashMap::new(),
            sheet_of: Vec::new(),
            header_of: HashMap::new(),
            norm,
        }
    }
    pub fn normalized(&self) -> &[String] {
        &self.norm
    }
    fn total_chars(&self) -> usize {
        self.units.iter().map(|u| u.len() + 1).sum()
    }
}

pub fn est_tokens(s: &str) -> usize {
    s.chars().count().div_ceil(CHARS_PER_TOKEN)
}

fn cap(s: &str, tokens: usize) -> String {
    let limit = tokens * CHARS_PER_TOKEN;
    if s.chars().count() <= limit {
        s.to_string()
    } else {
        let t: String = s.chars().take(limit).collect();
        format!("{} …", t.trim_end())
    }
}

static HYPHEN: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\w)-\s*\n\s*(\w)").unwrap());
static WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());
static WORD: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\w']{4,}").unwrap());

/// Normalize for matching: join hyphenation, unify ligatures/quotes, collapse whitespace, lowercase.
pub fn norm(text: &str) -> String {
    let t = HYPHEN.replace_all(text, "$1$2");
    let t = t
        .replace('\u{fb01}', "fi")
        .replace('\u{fb02}', "fl")
        .replace('\u{00ad}', "")
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"");
    WS.replace_all(&t, " ").trim().to_lowercase()
}

fn words(s: &str) -> HashSet<String> {
    WORD.find_iter(s).map(|m| m.as_str().to_string()).collect()
}

// ----------------------------------------------------------------------
// Extraction
// ----------------------------------------------------------------------

/// Load a file into units. PDFs use `pdftotext` (Poppler) if present; the Windows app bundles it.
pub fn load(path: &Path) -> Option<DocUnits> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => pdf(path),
        "pptx" => pptx(path),
        "docx" => docx(path),
        "xlsx" | "xlsm" => xlsx(path),
        "epub" => epub(path),
        "csv" | "tsv" => csv(path, if ext == "tsv" { '\t' } else { ',' }),
        _ => text(path, &ext),
    }
}

/// `pdftotext` is stopped after this long, so a crafted PDF can't hang context gathering.
const PDF_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

fn pdf(path: &Path) -> Option<DocUnits> {
    let bin = crate::process::find_binary(&["pdftotext"], &[])?;
    let mut cmd = std::process::Command::new(bin);
    // `--` stops a file named like `-opw` from being read as an option.
    cmd.args(["-layout", "-q", "--"])
        .arg(path)
        .arg("-")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().ok()?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    // Keep the first 32 MB and discard the rest, so a huge PDF never blocks on a full pipe.
    let reader = std::thread::spawn(move || {
        let mut stdout = stdout;
        let text = read_capped(&mut stdout, MAX_ZIP_ENTRY_BYTES);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        text
    });
    let deadline = std::time::Instant::now() + PDF_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let raw = reader.join().ok().flatten()?;
    let mut pages: Vec<String> = raw
        .split('\u{0c}')
        .map(|p| {
            Regex::new(r"[ \t]+")
                .unwrap()
                .replace_all(p, " ")
                .trim()
                .to_string()
        })
        .collect();
    while pages.last().is_some_and(|p| p.is_empty()) {
        pages.pop();
    }
    if pages.is_empty() {
        return None;
    }
    let labels = (1..=pages.len()).map(|i| format!("Page {i}")).collect();
    Some(DocUnits::new(Kind::Paged, pages, labels, "Page"))
}

/// Most bytes read from one zip entry. A real `document.xml` or sheet is a few MB; a zip bomb
/// expands far past this, so reading stops instead of exhausting memory.
pub const MAX_ZIP_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
/// Most bytes read from a plain text or CSV file.
pub const MAX_TEXT_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Read up to `limit` bytes as UTF-8 (lossy), so a huge or crafted file can't exhaust memory.
fn read_capped(reader: impl Read, limit: u64) -> Option<String> {
    let mut buf = Vec::new();
    reader.take(limit).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn read_text_file(path: &Path) -> Option<String> {
    read_capped(std::fs::File::open(path).ok()?, MAX_TEXT_FILE_BYTES)
}

fn zip_text(path: &Path, name: &str) -> Option<String> {
    let f = std::fs::File::open(path).ok()?;
    let mut z = zip::ZipArchive::new(f).ok()?;
    let e = z.by_name(name).ok()?;
    if e.size() > MAX_ZIP_ENTRY_BYTES {
        return None;
    }
    read_capped(e, MAX_ZIP_ENTRY_BYTES)
}

fn zip_names(path: &Path) -> Vec<String> {
    let Ok(f) = std::fs::File::open(path) else {
        return vec![];
    };
    let Ok(z) = zip::ZipArchive::new(f) else {
        return vec![];
    };
    z.file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .collect()
}

fn local(name: &str) -> &[u8] {
    let name = name.as_bytes();
    match name.iter().rposition(|&b| b == b':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// Text of an entity or character reference (`&amp;`, `&#233;`), which quick-xml reports separately.
fn ref_text(r: &BytesRef<'_>) -> Option<String> {
    if r.is_char_ref() {
        return r.resolve_char_ref().ok().flatten().map(String::from);
    }
    resolve_predefined_entity(&r.xml10_content()).map(str::to_string)
}

/// Paragraph texts of an OOXML/ODF document: text of <t> inside each <p>, with optional style.
fn xml_paragraphs(xml: &str, para: &[u8], text_tag: &[u8]) -> Vec<(String, String)> {
    let mut r = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut style = String::new();
    let mut in_p = 0usize;
    let mut in_t = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = local(e.name().as_ref()).to_vec();
                if n == para {
                    in_p += 1;
                    if in_p == 1 {
                        cur.clear();
                        style.clear();
                    }
                } else if n == text_tag {
                    in_t = true;
                }
            }
            Ok(Event::Empty(e)) => {
                if local(e.name().as_ref()) == b"pStyle" {
                    for a in e.attributes().flatten() {
                        if local(a.key.as_ref()) == b"val" {
                            style = a.value.into_owned();
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_t || (in_p > 0 && text_tag.is_empty()) => {
                cur.push_str(&t.xml10_content());
            }
            Ok(Event::GeneralRef(r)) if in_t || (in_p > 0 && text_tag.is_empty()) => {
                if let Some(s) = ref_text(&r) {
                    cur.push_str(&s);
                }
            }
            Ok(Event::End(e)) => {
                let n = local(e.name().as_ref()).to_vec();
                if n == text_tag {
                    in_t = false;
                } else if n == para && in_p > 0 {
                    in_p -= 1;
                    if in_p == 0 && !cur.trim().is_empty() {
                        out.push((cur.trim().to_string(), style.clone()));
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn docx(path: &Path) -> Option<DocUnits> {
    let xml = zip_text(path, "word/document.xml")?;
    let paras = xml_paragraphs(&xml, b"p", b"t");
    if paras.is_empty() {
        return None;
    }
    let heading = Regex::new(r"(?i)^(heading|title)\s*(\d*)").unwrap();
    let mut headings = HashMap::new();
    let mut units = Vec::new();
    for (i, (t, style)) in paras.into_iter().enumerate() {
        if let Some(c) = heading.captures(&style) {
            let lvl = if c[1].eq_ignore_ascii_case("title") {
                1
            } else {
                c[2].parse().unwrap_or(1)
            };
            headings.insert(i, lvl);
        }
        units.push(t);
    }
    let labels = (1..=units.len()).map(|i| format!("¶{i}")).collect();
    let mut d = DocUnits::new(Kind::Prose, units, labels, "Paragraph");
    d.headings = headings;
    Some(d)
}

fn pptx(path: &Path) -> Option<DocUnits> {
    let num = Regex::new(r"ppt/slides/slide(\d+)\.xml$").unwrap();
    let mut slides: Vec<(u32, String)> = zip_names(path)
        .into_iter()
        .filter_map(|n| {
            num.captures(&n)
                .map(|c| (c[1].parse().unwrap_or(0), n.clone()))
        })
        .collect();
    slides.sort();
    let units: Vec<String> = slides
        .iter()
        .map(|(_, n)| {
            xml_paragraphs(&zip_text(path, n).unwrap_or_default(), b"p", b"t")
                .into_iter()
                .map(|(t, _)| t)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    if units.is_empty() {
        return None;
    }
    let labels = (1..=units.len()).map(|i| format!("Slide {i}")).collect();
    Some(DocUnits::new(Kind::Paged, units, labels, "Slide"))
}

/// Column index from a cell reference like `AB12`. Excel stops at `XFD` (3 letters), so longer
/// letter runs from a crafted file are rejected instead of overflowing.
fn col_index(r: &str) -> Option<usize> {
    let letters: Vec<char> = r.chars().take_while(|c| c.is_ascii_uppercase()).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let n = letters
        .iter()
        .fold(0usize, |n, &c| n * 26 + (c as usize - 64));
    Some(n - 1)
}

fn xlsx(path: &Path) -> Option<DocUnits> {
    let shared: Vec<String> = zip_text(path, "xl/sharedStrings.xml")
        .map(|x| {
            xml_paragraphs(&x, b"si", b"t")
                .into_iter()
                .map(|(t, _)| t)
                .collect()
        })
        .unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    if let Some(wb) = zip_text(path, "xl/workbook.xml") {
        let re = Regex::new(r#"<sheet\b[^>]*\bname="([^"]+)""#).unwrap();
        names = re.captures_iter(&wb).map(|c| c[1].to_string()).collect();
    }
    let num = Regex::new(r"xl/worksheets/sheet(\d+)\.xml$").unwrap();
    let mut files: Vec<(u32, String)> = zip_names(path)
        .into_iter()
        .filter_map(|n| {
            num.captures(&n)
                .map(|c| (c[1].parse().unwrap_or(0), n.clone()))
        })
        .collect();
    files.sort();
    let mut sheets = Vec::new();
    for (idx, (_, f)) in files.iter().enumerate() {
        let xml = zip_text(path, f).unwrap_or_default();
        let mut r = Reader::from_str(&xml);
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut row: HashMap<usize, String> = HashMap::new();
        let (mut col, mut typ, mut in_v) = (None, String::new(), false);
        let mut cell = String::new();
        loop {
            match r.read_event() {
                Ok(Event::Start(e)) => match local(e.name().as_ref()) {
                    b"row" => row.clear(),
                    b"c" => {
                        col = None;
                        typ.clear();
                        for a in e.attributes().flatten() {
                            match local(a.key.as_ref()) {
                                b"r" => col = col_index(&a.value),
                                b"t" => typ = a.value.into_owned(),
                                _ => {}
                            }
                        }
                    }
                    b"v" | b"t" => {
                        in_v = true;
                        cell.clear();
                    }
                    _ => {}
                },
                Ok(Event::Text(t)) if in_v => cell.push_str(&t.xml10_content()),
                Ok(Event::GeneralRef(r)) if in_v => {
                    if let Some(s) = ref_text(&r) {
                        cell.push_str(&s);
                    }
                }
                Ok(Event::End(e)) => match local(e.name().as_ref()) {
                    b"v" | b"t" => {
                        in_v = false;
                        if let Some(c) = col.filter(|&c| c < MAX_COLS) {
                            let v = if typ == "s" {
                                cell.parse::<usize>()
                                    .ok()
                                    .and_then(|i| shared.get(i).cloned())
                                    .unwrap_or_else(|| cell.clone())
                            } else {
                                cell.clone()
                            };
                            row.insert(c, v);
                        }
                    }
                    b"row" => {
                        if let Some(&w) = row.keys().max() {
                            rows.push(
                                (0..=w)
                                    .map(|i| row.get(&i).cloned().unwrap_or_default())
                                    .collect(),
                            );
                        }
                        if rows.len() >= MAX_SHEET_ROWS {
                            break;
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        sheets.push((
            names
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("Sheet{}", idx + 1)),
            rows,
        ));
    }
    sheet_units(sheets)
}

fn csv(path: &Path, delim: char) -> Option<DocUnits> {
    let raw = read_text_file(path)?;
    let rows: Vec<Vec<String>> = raw
        .lines()
        .take(MAX_SHEET_ROWS)
        .map(|l| {
            l.split(delim)
                .map(|c| c.trim_matches('"').to_string())
                .collect()
        })
        .collect();
    sheet_units(vec![(
        path.file_name()?.to_string_lossy().into_owned(),
        rows,
    )])
}

fn sheet_units(sheets: Vec<(String, Vec<Vec<String>>)>) -> Option<DocUnits> {
    let (mut units, mut labels, mut sheet_of) = (Vec::new(), Vec::new(), Vec::new());
    let mut header_of = HashMap::new();
    for (name, rows) in sheets {
        for (i, row) in rows.into_iter().enumerate() {
            let cells: Vec<String> = row
                .into_iter()
                .take(MAX_COLS)
                .map(|c| c.trim().to_string())
                .collect();
            if cells.iter().all(String::is_empty) {
                continue;
            }
            let line = cells.join(" | ");
            header_of
                .entry(name.clone())
                .or_insert_with(|| line.clone());
            units.push(line);
            sheet_of.push(name.clone());
            labels.push(format!("{name}!R{}", i + 1));
        }
    }
    if units.is_empty() {
        return None;
    }
    let mut d = DocUnits::new(Kind::Sheet, units, labels, "Row");
    d.sheet_of = sheet_of;
    d.header_of = header_of;
    Some(d)
}

fn html_text(raw: &str) -> String {
    static SCRIPT: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?is)<(script|style|head)\b.*?</(script|style|head)>").unwrap());
    static BREAK: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)<br\s*/?>|</(p|div|li|h[1-6]|tr|blockquote|section)>").unwrap()
    });
    static TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<[^>]+>").unwrap());
    let t = SCRIPT.replace_all(raw, " ");
    let t = BREAK.replace_all(&t, "\n");
    let t = TAG.replace_all(&t, " ");
    let t = t
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    Regex::new(r"[ \t]+")
        .unwrap()
        .replace_all(&t, " ")
        .trim()
        .to_string()
}

fn epub(path: &Path) -> Option<DocUnits> {
    let names = zip_names(path);
    let mut order: Vec<String> = Vec::new();
    if let Some(container) = zip_text(path, "META-INF/container.xml") {
        if let Some(opf_path) = Regex::new(r#"full-path="([^"]+)""#)
            .unwrap()
            .captures(&container)
            .map(|c| c[1].to_string())
        {
            if let Some(opf) = zip_text(path, &opf_path) {
                let base = Path::new(&opf_path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let item = Regex::new(r#"<item\b[^>]*>"#).unwrap();
                let id_re = Regex::new(r#"\bid="([^"]+)""#).unwrap();
                let href_re = Regex::new(r#"\bhref="([^"]+)""#).unwrap();
                let manifest: HashMap<String, String> = item
                    .find_iter(&opf)
                    .filter_map(|m| {
                        Some((
                            id_re.captures(m.as_str())?[1].to_string(),
                            href_re.captures(m.as_str())?[1].to_string(),
                        ))
                    })
                    .collect();
                for c in Regex::new(r#"<itemref\b[^>]*\bidref="([^"]+)""#)
                    .unwrap()
                    .captures_iter(&opf)
                {
                    if let Some(h) = manifest.get(&c[1]) {
                        order.push(if base.is_empty() {
                            h.clone()
                        } else {
                            format!("{base}/{h}")
                        });
                    }
                }
            }
        }
    }
    if order.is_empty() {
        order = names
            .iter()
            .filter(|n| n.ends_with(".xhtml") || n.ends_with(".html"))
            .cloned()
            .collect();
        order.sort();
    }
    let title_re = Regex::new(r"(?is)<(h1|h2|title)\b[^>]*>(.*?)</(h1|h2|title)>").unwrap();
    let (mut units, mut labels) = (Vec::new(), Vec::new());
    for n in order {
        let Some(raw) = zip_text(path, &n) else {
            continue;
        };
        let t = html_text(&raw);
        if t.len() < 40 {
            continue;
        }
        let title = title_re
            .captures(&raw)
            .map(|c| html_text(&c[2]).chars().take(80).collect::<String>())
            .unwrap_or_default();
        units.push(t);
        labels.push(format!(
            "Chapter {}{}",
            units.len(),
            if title.is_empty() {
                String::new()
            } else {
                format!(": {title}")
            }
        ));
    }
    if units.is_empty() {
        return None;
    }
    Some(DocUnits::new(Kind::Paged, units, labels, "Chapter"))
}

fn text(path: &Path, ext: &str) -> Option<DocUnits> {
    let raw = read_text_file(path)?;
    if CODE_EXTS.contains(&ext) {
        let lines: Vec<String> = raw.lines().map(str::to_string).collect();
        let labels = (1..=lines.len()).map(|i| format!("L{i}")).collect();
        return Some(DocUnits::new(Kind::Code, lines, labels, "Line"));
    }
    let md_heading = Regex::new(r"^(#{1,6})\s+").unwrap();
    let mut units = Vec::new();
    let mut headings = HashMap::new();
    for block in Regex::new(r"\n\s*\n").unwrap().split(&raw) {
        let b = block.trim();
        if b.is_empty() {
            continue;
        }
        if !b.contains('\n') {
            if let Some(c) = md_heading.captures(b) {
                headings.insert(units.len(), c[1].len() as u8);
            }
        }
        units.push(b.to_string());
    }
    if units.is_empty() {
        return None;
    }
    let labels = (1..=units.len()).map(|i| format!("¶{i}")).collect();
    let mut d = DocUnits::new(Kind::Prose, units, labels, "Paragraph");
    d.headings = headings;
    Some(d)
}

// ----------------------------------------------------------------------
// Locating
// ----------------------------------------------------------------------

/// Unit where `selected` starts, or None. `hint` breaks ties (e.g. the viewer's page).
pub fn locate_selection(doc: &DocUnits, selected: &str, hint: Option<usize>) -> Option<usize> {
    let sel = norm(selected);
    if sel.is_empty() || doc.units.is_empty() {
        return None;
    }
    let mut probes = vec![sel.chars().take(160).collect::<String>()];
    let mut by_len: Vec<&str> = selected.lines().collect();
    by_len.sort_by_key(|l| std::cmp::Reverse(l.len()));
    for l in by_len.into_iter().take(2) {
        let p: String = norm(l).chars().take(160).collect();
        if p.len() >= 6 && !probes.contains(&p) {
            probes.push(p);
        }
    }
    for p in &probes {
        let hits: Vec<usize> = doc
            .norm
            .iter()
            .enumerate()
            .filter(|(_, u)| u.contains(p.as_str()))
            .map(|(i, _)| i)
            .collect();
        if !hits.is_empty() {
            return Some(match hint {
                Some(h) => *hits.iter().min_by_key(|&&i| i.abs_diff(h)).unwrap(),
                None => hits[0],
            });
        }
    }
    let head: String = sel.chars().take(80).collect();
    if head.len() >= 12 {
        for i in 0..doc.norm.len().saturating_sub(1) {
            if format!("{} {}", doc.norm[i], doc.norm[i + 1]).contains(&head) {
                return Some(i);
            }
        }
    }
    best_overlap(doc, &words(&sel), 0.6, hint)
}

/// Unit matching the text currently on screen (accessibility text of the viewer).
pub fn locate_visible(doc: &DocUnits, visible: &str, hint: Option<usize>) -> Option<usize> {
    let w = words(&norm(visible));
    if w.len() < 6 {
        return None;
    }
    best_overlap(doc, &w, 0.45, hint)
}

fn best_overlap(
    doc: &DocUnits,
    target: &HashSet<String>,
    min: f64,
    hint: Option<usize>,
) -> Option<usize> {
    if target.len() < 2 {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (i, u) in doc.norm.iter().enumerate() {
        let uw = words(u);
        if uw.is_empty() {
            continue;
        }
        let score = target.intersection(&uw).count() as f64 / target.len() as f64;
        let better = match best {
            None => true,
            Some((bi, bs)) => {
                score > bs + 1e-6
                    || ((score - bs).abs() <= 1e-6
                        && hint.is_some_and(|h| i.abs_diff(h) < bi.abs_diff(h)))
            }
        };
        if better {
            best = Some((i, score));
        }
    }
    best.filter(|(_, s)| *s >= min).map(|(i, _)| i)
}

// ----------------------------------------------------------------------
// Windowing
// ----------------------------------------------------------------------

fn full_text(doc: &DocUnits) -> String {
    match doc.kind {
        Kind::Paged => doc
            .labels
            .iter()
            .zip(&doc.units)
            .map(|(l, u)| format!("[{l}]\n{u}"))
            .collect::<Vec<_>>()
            .join("\n\n"),
        Kind::Sheet => {
            let mut out = Vec::new();
            let mut cur = "";
            for (name, u) in doc.sheet_of.iter().zip(&doc.units) {
                if name != cur {
                    out.push(format!("[Sheet: {name}]"));
                    cur = name;
                }
                out.push(u.clone());
            }
            out.join("\n")
        }
        Kind::Code => doc.units.join("\n"),
        Kind::Prose => doc.units.join("\n\n"),
    }
}

fn heading_path(doc: &DocUnits, idx: usize) -> String {
    let mut chain = Vec::new();
    let mut cur = u8::MAX;
    for i in (0..=idx.min(doc.units.len() - 1)).rev() {
        if let Some(&lvl) = doc.headings.get(&i) {
            if lvl < cur {
                chain.push(
                    doc.units[i]
                        .trim_start_matches(['#', ' '])
                        .chars()
                        .take(120)
                        .collect::<String>(),
                );
                cur = lvl;
                if lvl == 1 {
                    break;
                }
            }
        }
    }
    chain.reverse();
    chain.join(" > ")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Window {
    pub text: String,
    pub scope: String,
    pub location: String,
}

/// Bounded context around unit `idx` (None = position unknown).
pub fn build_window(doc: &DocUnits, idx: Option<usize>) -> Window {
    let n = doc.units.len();
    let unit = doc.unit_name.to_lowercase();
    let total = if doc.total_chars() <= FULL_DOC_TOKENS * CHARS_PER_TOKEN * 2 {
        est_tokens(&full_text(doc))
    } else {
        usize::MAX
    };
    let mut location = idx.map(|i| doc.labels[i].clone()).unwrap_or_default();
    if doc.kind == Kind::Paged {
        if let Some(i) = idx {
            location = format!("{unit} {} of {n}", i + 1);
        }
    }
    if total <= FULL_DOC_TOKENS && (doc.kind != Kind::Paged || n <= PAGED_FULL_MAX) {
        return Window {
            text: full_text(doc),
            scope: format!("entire file, {n} {unit}(s)"),
            location,
        };
    }
    let Some(idx) = idx else {
        if doc.kind == Kind::Paged {
            let parts: Vec<String> = (0..n.min(2))
                .map(|i| format!("[{}]\n{}", doc.labels[i], cap(&doc.units[i], PAGE_TOKENS)))
                .collect();
            return Window {
                text: parts.join("\n\n"),
                scope: format!("first pages of {n} (selection not located)"),
                location,
            };
        }
        return Window {
            text: cap(&full_text(doc), FULL_DOC_TOKENS),
            scope: "start of file (selection not located)".into(),
            location,
        };
    };
    match doc.kind {
        Kind::Paged => {
            let (lo, hi) = (idx.saturating_sub(1), (idx + 1).min(n - 1));
            let mut parts = Vec::new();
            if lo > 0 {
                parts.push(format!(
                    "[{} / title, excerpt]\n{}",
                    doc.labels[0],
                    cap(&doc.units[0], 150)
                ));
            }
            for i in lo..=hi {
                let tag = if i == idx {
                    format!(" (selection is on this {unit})")
                } else {
                    String::new()
                };
                parts.push(format!(
                    "[{}{tag}]\n{}",
                    doc.labels[i],
                    cap(&doc.units[i], PAGE_TOKENS)
                ));
            }
            Window {
                text: parts.join("\n\n"),
                scope: format!("{unit}s {}-{} of {n}", lo + 1, hi + 1),
                location,
            }
        }
        Kind::Code => {
            let head_end = CODE_HEAD_LINES.min(n);
            let (lo, hi) = (
                idx.saturating_sub(CODE_SIDE_LINES),
                (idx + CODE_SIDE_LINES + 1).min(n),
            );
            let fmt = |r: std::ops::Range<usize>| {
                r.map(|i| format!("{}: {}", i + 1, doc.units[i]))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let (text, scope) = if lo > head_end {
                (
                    format!("{}\n…\n{}", fmt(0..head_end), fmt(lo..hi)),
                    format!("lines {}-{hi} of {n} (plus file header)", lo + 1),
                )
            } else {
                (fmt(0..hi), format!("lines 1-{hi} of {n}"))
            };
            Window {
                text,
                scope,
                location: format!("line {}", idx + 1),
            }
        }
        Kind::Sheet => {
            let sheet = &doc.sheet_of[idx];
            let same: Vec<usize> = (0..n).filter(|&i| &doc.sheet_of[i] == sheet).collect();
            let pos = same.iter().position(|&i| i == idx).unwrap_or(0);
            let window = &same[pos.saturating_sub(ROW_SIDE)..(pos + ROW_SIDE + 1).min(same.len())];
            let header = doc.header_of.get(sheet).cloned().unwrap_or_default();
            let mut names: Vec<&String> = Vec::new();
            for s in &doc.sheet_of {
                if !names.contains(&s) {
                    names.push(s);
                }
            }
            let mut parts = vec![
                format!(
                    "Workbook sheets: {}",
                    names
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                format!("[Sheet: {sheet}] header: {header}"),
            ];
            parts.extend(
                window
                    .iter()
                    .filter(|&&i| i != same[0])
                    .map(|&i| doc.units[i].clone()),
            );
            Window {
                text: parts.join("\n"),
                scope: format!(
                    "{} rows around the selection in sheet '{sheet}'",
                    window.len()
                ),
                location: doc.labels[idx].clone(),
            }
        }
        Kind::Prose => {
            let budget = PROSE_SIDE_TOKENS * CHARS_PER_TOKEN;
            let (mut lo, mut used) = (idx, 0);
            while lo > 0 && used + doc.units[lo - 1].len() <= budget {
                lo -= 1;
                used += doc.units[lo].len();
            }
            let (mut hi, mut used) = (idx, 0);
            while hi + 1 < n && used + doc.units[hi + 1].len() <= budget {
                hi += 1;
                used += doc.units[hi].len();
            }
            let body = (lo..=hi)
                .map(|i| cap(&doc.units[i], SELECTION_TOKENS))
                .collect::<Vec<_>>()
                .join("\n\n");
            let path = heading_path(doc, idx);
            let text = if path.is_empty() {
                body
            } else {
                format!("Section: {path}\n\n{body}")
            };
            let loc = format!(
                "paragraph {}{}",
                idx + 1,
                if path.is_empty() {
                    String::new()
                } else {
                    format!(" in \"{path}\"")
                }
            );
            Window {
                text,
                scope: format!("paragraphs {}-{} of {n}", lo + 1, hi + 1),
                location: loc,
            }
        }
    }
}

pub fn cap_selection(s: &str) -> String {
    cap(s.trim(), SELECTION_TOKENS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn small_text_sent_whole_and_located() {
        let d = tempfile::tempdir().unwrap();
        let p = write(
            d.path(),
            "todo.txt",
            "Buy milk\n\nFinish the essay about entropy\n\nCall mom\n",
        );
        let doc = load(&p).unwrap();
        let i = locate_selection(&doc, "entropy", None);
        assert_eq!(i, Some(1));
        let w = build_window(&doc, i);
        assert!(w.scope.contains("entire file") && w.text.contains("Call mom"));
    }

    #[test]
    fn code_window_header_and_neighbors() {
        let d = tempfile::tempdir().unwrap();
        let mut lines = vec!["import os".to_string(), "import sys".to_string()];
        lines.extend(
            (0..1000).map(|i| format!("x_{i} = {i}  # filler line with some padding text")),
        );
        lines[700] = "def target_function(arg):".into();
        let p = write(d.path(), "big.py", &lines.join("\n"));
        let doc = load(&p).unwrap();
        let i = locate_selection(&doc, "def target_function(arg):", None);
        assert_eq!(i, Some(700));
        let w = build_window(&doc, i);
        assert!(
            w.text.contains("1: import os")
                && w.text.contains("701: def target_function")
                && w.text.contains("621: ")
                && !w.text.contains("600: ")
        );
        assert_eq!(w.location, "line 701");
    }

    #[test]
    fn docx_heading_path_and_budget() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("notes.docx");
        let mut body = String::new();
        let para = |style: &str, t: &str| {
            let ppr = if style.is_empty() {
                String::new()
            } else {
                format!("<w:pPr><w:pStyle w:val=\"{style}\"/></w:pPr>")
            };
            format!("<w:p>{ppr}<w:r><w:t>{t}</w:t></w:r></w:p>")
        };
        body += &para("Heading1", "Biology");
        body += &para("Heading2", "Cells");
        for i in 0..60 {
            body += &para("", &format!("Filler paragraph {i} {}", "word ".repeat(120)));
        }
        body += &para("Heading2", "Energy");
        body += &para("", "ATP synthase spins like a turbine to make ATP.");
        for i in 0..60 {
            body += &para("", &format!("Tail paragraph {i} {}", "word ".repeat(120)));
        }
        let f = std::fs::File::create(&p).unwrap();
        let mut z = zip::ZipWriter::new(f);
        z.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        write!(z, "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}</w:body></w:document>").unwrap();
        z.finish().unwrap();
        let doc = load(&p).unwrap();
        let i = locate_selection(&doc, "spins like a turbine", None);
        let w = build_window(&doc, i);
        assert!(
            w.text.starts_with("Section: Biology > Energy"),
            "{}",
            &w.text[..60]
        );
        assert!(w.text.contains("ATP synthase") && !w.text.contains("Filler paragraph 0 "));
    }

    #[test]
    fn visible_text_finds_page_over_stale_hint() {
        let pages: Vec<String> = (1..=30)
            .map(|i| {
                format!(
                    "Chapter {i} heading{i} general commentary about statistics history number{i}"
                )
            })
            .collect();
        let mut doc = DocUnits::new(
            Kind::Paged,
            pages.clone(),
            (1..=30).map(|i| format!("Page {i}")).collect(),
            "Page",
        );
        doc.units[16] = "Gauss derived the normal distribution from the arithmetic mean using least squares reasoning".into();
        doc.norm = doc.units.iter().map(|u| norm(u)).collect();
        let i = locate_visible(&doc, "Gauss derived the normal distribution from the arithmetic mean using least squares reasoning", Some(2));
        assert_eq!(i, Some(16));
    }

    #[test]
    fn zip_bomb_entry_is_not_read_into_memory() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bomb.docx");
        let f = std::fs::File::create(&p).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        z.start_file("word/document.xml", opts).unwrap();
        // 40 MB of zeros compresses to about 40 KB.
        let chunk = vec![b'0'; 1024 * 1024];
        for _ in 0..40 {
            z.write_all(&chunk).unwrap();
        }
        z.finish().unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() < 1024 * 1024);
        assert!(zip_text(&p, "word/document.xml").is_none());
    }

    #[test]
    fn huge_text_file_is_capped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big.txt");
        std::fs::write(&p, vec![b'a'; (MAX_TEXT_FILE_BYTES + 4096) as usize]).unwrap();
        assert_eq!(
            read_text_file(&p).unwrap().len() as u64,
            MAX_TEXT_FILE_BYTES
        );
    }

    #[test]
    fn column_letters_cannot_overflow() {
        assert_eq!(col_index("A1"), Some(0));
        assert_eq!(col_index("XFD1"), Some(16383));
        assert_eq!(col_index(&"Z".repeat(40)), None);
    }

    #[test]
    fn xml_entities_and_char_refs_kept() {
        let xml = "<w:body><w:p><w:r><w:t>R&amp;D caf&#233; &lt;x&gt;</w:t></w:r></w:p></w:body>";
        let paras = xml_paragraphs(xml, b"p", b"t");
        assert_eq!(paras.len(), 1);
        assert_eq!(paras[0].0, "R&D café <x>");
    }

    #[test]
    fn hyphenation_normalized() {
        assert_eq!(
            norm("the photo-\nsynthesis reaction"),
            "the photosynthesis reaction"
        );
    }
}
