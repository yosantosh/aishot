//! Document context: split a file into units (pages, slides, paragraphs, lines, rows), find where
//! a selection or the on-screen text is, and cut a bounded window around it.
//!
//! Budgets (tokens ≈ chars / 4), same as the Linux daemon:
//! - whole file if ≤ 6k tokens (PDF/PPTX/ODP/EPUB also ≤ 10 pages/slides/chapters)
//! - paged: two units before, the current one (≤ 2k tokens), one after (≤ 1k tokens each),
//!   the title-page excerpt, and the PDF outline path of the current page
//! - prose: the paragraph ± ~1.5k tokens + heading path
//! - code: first 30 lines + 80 lines either side
//! - sheets: sheet names + header + 25 rows either side (≤ 30 columns); without a selection,
//!   the active sheet around its saved cursor

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
/// Paged documents: units sent before and after the current one.
pub const PAGES_BEFORE: usize = 2;
pub const PAGES_AFTER: usize = 1;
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
    /// paged: PDF outline entries as (unit index, level, title), in document order
    pub outline: Vec<(usize, u8, String)>,
    /// Where to anchor when nothing is selected: the active sheet's saved cursor row.
    pub default_unit: Option<usize>,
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
            outline: Vec::new(),
            default_unit: None,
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

/// Load a file into units (uncached; see [`load_cached`]).
pub fn load(path: &Path) -> Option<DocUnits> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => pdf(path),
        "pptx" => pptx(path),
        "docx" => docx(path),
        "xlsx" | "xlsm" => xlsx(path),
        "odt" => odt(path),
        "ods" => ods(path),
        "odp" => odp(path),
        "epub" => epub(path),
        "csv" | "tsv" => csv(path, if ext == "tsv" { '\t' } else { ',' }),
        _ => text(path, &ext),
    }
}

/// Parsed documents kept in memory, keyed by path and checked against size and modified time,
/// so asking twice about the same open PDF parses it once.
type CacheEntry = (PathBuf, u64, std::time::SystemTime, Arc<DocUnits>);
static CACHE: Lazy<Mutex<Vec<CacheEntry>>> = Lazy::new(|| Mutex::new(Vec::new()));
const CACHE_ENTRIES: usize = 4;

/// [`load`] through a small cache: reparsed only when the file's size or modified time changes.
pub fn load_cached(path: &Path) -> Option<Arc<DocUnits>> {
    if let Some(doc) = cached(path) {
        return Some(doc);
    }
    let meta = std::fs::metadata(path).ok()?;
    let (len, mtime) = (meta.len(), meta.modified().ok()?);
    let doc = Arc::new(load(path)?);
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|(p, ..)| p != path);
        cache.insert(0, (path.to_path_buf(), len, mtime, Arc::clone(&doc)));
        cache.truncate(CACHE_ENTRIES);
    }
    Some(doc)
}

/// Paths being parsed by [`load_cached_within`] in the background.
static IN_FLIGHT: Lazy<Mutex<HashSet<PathBuf>>> = Lazy::new(|| Mutex::new(HashSet::new()));

/// Result of [`load_cached_within`].
pub enum Load {
    Ready(Arc<DocUnits>),
    /// Still parsing in the background (or another ask is parsing it).
    Pending,
    /// Not a readable document.
    Unreadable,
}

/// Removes a path from `IN_FLIGHT` when the parse ends, even if it panics.
struct InFlight(PathBuf);
impl Drop for InFlight {
    fn drop(&mut self) {
        if let Ok(mut f) = IN_FLIGHT.lock() {
            f.remove(&self.0);
        }
    }
}

/// [`load_cached`], waiting at most `budget`. A slow first parse (a 500-page PDF takes about
/// 5 s on a low-end PC) keeps running in the background and fills the cache, so the answer
/// isn't held up and the next ask about the same file is instant.
pub fn load_cached_within(path: &Path, budget: std::time::Duration) -> Load {
    if let Some(doc) = cached(path) {
        return Load::Ready(doc);
    }
    let owned = path.to_path_buf();
    match IN_FLIGHT.lock() {
        Ok(mut f) => {
            if !f.insert(owned.clone()) {
                return Load::Pending;
            }
        }
        Err(_) => return Load::Unreadable,
    }
    let guard = InFlight(owned.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("aishot-doc".into())
        .spawn(move || {
            let _guard = guard;
            let _ = tx.send(load_cached(&owned));
        });
    if spawned.is_err() {
        return Load::Unreadable;
    }
    match rx.recv_timeout(budget) {
        Ok(Some(doc)) => Load::Ready(doc),
        Ok(None) => Load::Unreadable,
        Err(_) => Load::Pending,
    }
}

fn cached(path: &Path) -> Option<Arc<DocUnits>> {
    let meta = std::fs::metadata(path).ok()?;
    let (len, mtime) = (meta.len(), meta.modified().ok()?);
    let cache = CACHE.lock().ok()?;
    cache
        .iter()
        .find(|(p, l, m, _)| p == path && *l == len && *m == mtime)
        .map(|(.., doc)| Arc::clone(doc))
}

/// PDF readers are stopped after this long, so a crafted PDF can't hang context gathering.
/// Pages read before the limit are kept.
const PDF_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// Largest PDF read, and most pages kept.
pub const MAX_PDF_BYTES: u64 = 80 * 1024 * 1024;
pub const MAX_PDF_PAGES: usize = 2000;

/// The argument that turns an AIShot executable into the built-in PDF reader (see
/// [`pdf_helper_main`]).
pub const PDF_HELPER_FLAG: &str = "--aishot-pdf-text";

/// Run a child process and keep the first 32 MB of its stdout, discarding the rest so it never
/// blocks on a full pipe. Stopped at `timeout`; what it printed until then is returned.
pub fn run_capped(mut cmd: std::process::Command, timeout: std::time::Duration) -> Option<String> {
    cmd.stdin(std::process::Stdio::null())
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
    let reader = std::thread::spawn(move || {
        let mut stdout = stdout;
        let text = read_capped(&mut stdout, MAX_ZIP_ENTRY_BYTES);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        text
    });
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    reader.join().ok().flatten()
}

fn clean_page(p: &str) -> String {
    static SPACES: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ \t]+").unwrap());
    static BLANKS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n\s*\n\s*\n+").unwrap());
    let t = SPACES.replace_all(p, " ");
    BLANKS.replace_all(t.trim(), "\n\n").into_owned()
}

/// PDF pages: the built-in reader (a child process, so a malformed file can't crash AIShot),
/// with `pdftotext` (Poppler) used instead when it is installed and the built-in reader found
/// no text. The outline (table of contents) gives the section of each page.
fn pdf(path: &Path) -> Option<DocUnits> {
    if std::fs::metadata(path).ok()?.len() > MAX_PDF_BYTES {
        return None;
    }
    let (mut pages, outline) = builtin_pdf(path);
    if pages.iter().all(|p| p.trim().is_empty()) {
        if let Some(p) = pdftotext_pages(path) {
            pages = p;
        }
    }
    let mut pages: Vec<String> = pages.iter().map(|p| clean_page(p)).collect();
    while pages.last().is_some_and(|p| p.is_empty()) {
        pages.pop();
    }
    // A scanned PDF has (almost) no text layer: leave it to the screenshot instead of sending
    // page numbers and stray characters as "the document".
    let text_pages = pages.iter().filter(|p| p.chars().count() >= 40).count();
    if text_pages == 0 || text_pages * 10 < pages.len() {
        return None;
    }
    let labels = (1..=pages.len()).map(|i| format!("Page {i}")).collect();
    let mut d = DocUnits::new(Kind::Paged, pages, labels, "Page");
    d.outline = outline
        .into_iter()
        .filter(|(p, _, t)| *p >= 1 && *p <= d.units.len() && !t.trim().is_empty())
        .map(|(p, l, t)| (p - 1, l, t.trim().chars().take(120).collect()))
        .collect();
    Some(d)
}

fn pdftotext_pages(path: &Path) -> Option<Vec<String>> {
    let bin = crate::process::find_binary(&["pdftotext"], &[])?;
    let mut cmd = std::process::Command::new(bin);
    // `--` stops a file named like `-opw` from being read as an option.
    cmd.args(["-layout", "-q", "--"]).arg(path).arg("-");
    let raw = run_capped(cmd, PDF_TIMEOUT)?;
    Some(raw.split('\u{0c}').map(str::to_string).collect())
}

type Outline = Vec<(usize, u8, String)>;

/// Set by [`pdf_helper_main`]: the running executable can act as the PDF reader child.
static PDF_HELPER_READY: AtomicBool = AtomicBool::new(false);

/// Pages and outline from the built-in reader: a child process of the running executable when
/// it has the helper entry point (the AIShot apps), else a thread with the same time limit
/// (tests, other binaries).
fn builtin_pdf(path: &Path) -> (Vec<String>, Outline) {
    let raw = if PDF_HELPER_READY.load(Ordering::Relaxed) {
        let Ok(exe) = std::env::current_exe() else {
            return Default::default();
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg(PDF_HELPER_FLAG).arg(path);
        run_capped(cmd, PDF_TIMEOUT).unwrap_or_default()
    } else {
        let path = path.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("aishot-pdf".into())
            .spawn(move || {
                let mut out = Vec::new();
                let _ = pdf_stream(&path, &mut out);
                let _ = tx.send(out);
            });
        if spawned.is_err() {
            return Default::default();
        }
        rx.recv_timeout(PDF_TIMEOUT)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
            .unwrap_or_default()
    };
    parse_pdf_stream(&raw)
}

/// Lines `O[page, level, title]` and `P[page, text]` (JSON, one per line, pages in order).
/// A reader that stops partway (crash, timeout) still leaves every page it finished.
fn parse_pdf_stream(raw: &str) -> (Vec<String>, Outline) {
    let mut pages: Vec<String> = Vec::new();
    let mut outline = Vec::new();
    for line in raw.lines() {
        if let Some(j) = line.strip_prefix('P') {
            if let Ok((n, text)) = serde_json::from_str::<(usize, String)>(j) {
                if (1..=MAX_PDF_PAGES).contains(&n) {
                    if pages.len() < n {
                        pages.resize(n, String::new());
                    }
                    pages[n - 1] = text;
                }
            }
        } else if let Some(j) = line.strip_prefix('O') {
            if let Ok(e) = serde_json::from_str::<(usize, u8, String)>(j) {
                outline.push(e);
            }
        }
    }
    (pages, outline)
}

/// Write a PDF's outline and pages in the line format [`parse_pdf_stream`] reads.
fn pdf_stream(path: &Path, out: &mut dyn std::io::Write) -> std::io::Result<()> {
    use pdf_extract::{output_doc_page, Document, PlainTextOutput};
    let bytes = {
        let f = std::fs::File::open(path)?;
        let mut buf = Vec::new();
        f.take(MAX_PDF_BYTES).read_to_end(&mut buf)?;
        buf
    };
    let mut doc = Document::load_mem(&bytes).map_err(std::io::Error::other)?;
    if doc.is_encrypted() {
        // Only PDFs with an empty user password (permissions-only) can be read.
        doc.decrypt("").map_err(std::io::Error::other)?;
    }
    if let Ok(toc) = doc.get_toc() {
        for e in toc.toc.iter().take(500) {
            let level = e.level.min(9) as u8;
            writeln!(
                out,
                "O{}",
                serde_json::to_string(&(e.page, level, &e.title))?
            )?;
        }
    }
    for (&num, _) in doc.get_pages().iter().take(MAX_PDF_PAGES) {
        let mut s = String::new();
        {
            let mut output = PlainTextOutput::new(&mut s);
            if output_doc_page(&doc, &mut output, num).is_err() {
                s.clear();
            }
        }
        writeln!(out, "P{}", serde_json::to_string(&(num as usize, &s))?)?;
        out.flush()?;
    }
    Ok(())
}

/// Entry point of the PDF reader child process: when the first argument is
/// [`PDF_HELPER_FLAG`], read the PDF named by the second, print it, and exit. Both AIShot
/// executables call this before anything else.
pub fn pdf_helper_main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(PDF_HELPER_FLAG)) {
        PDF_HELPER_READY.store(true, Ordering::Relaxed);
        return;
    }
    // The parent stops waiting at `PDF_TIMEOUT` and kills this process, but if the parent
    // dies first nothing would; exit on our own shortly after.
    let _ = std::thread::Builder::new().spawn(|| {
        std::thread::sleep(PDF_TIMEOUT + std::time::Duration::from_secs(2));
        std::process::exit(3);
    });
    let code = match args.next() {
        Some(p) => {
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            i32::from(pdf_stream(Path::new(&p), &mut out).is_err())
        }
        None => 2,
    };
    std::process::exit(code);
}

/// Most characters kept from one spreadsheet cell, and from one page, slide, or chapter. A
/// crafted file can point thousands of cells at one huge shared string, or repeat one slide;
/// these caps, with `MAX_DOC_CHARS`, keep the parsed document small whatever the file says.
pub const MAX_CELL_CHARS: usize = 2_000;
pub const MAX_UNIT_CHARS: usize = 64_000;
/// Most characters kept from one document in total.
pub const MAX_DOC_CHARS: usize = 16_000_000;
/// Most bytes kept from one sheet's cells, and most sheets read.
const MAX_SHEET_CHARS: usize = 4_000_000;
const MAX_SHEETS: usize = 200;

/// `s` cut to `max` characters.
fn clip(mut s: String, max: usize) -> String {
    if let Some((i, _)) = s.char_indices().nth(max) {
        s.truncate(i);
    }
    s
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

/// An attribute's text with entity and character references resolved (kept raw if malformed).
fn attr_value(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(|v| v.into_owned())
        .unwrap_or_else(|_| raw.to_string())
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

/// Slide files in presentation order: `presentation.xml` lists slide relationship ids, and
/// `presentation.xml.rels` maps each id to its file (files are not always numbered in order).
fn pptx_slide_order(path: &Path) -> Vec<String> {
    let rels = zip_text(path, "ppt/_rels/presentation.xml.rels").unwrap_or_default();
    let pres = zip_text(path, "ppt/presentation.xml").unwrap_or_default();
    let mut target_of: HashMap<String, String> = HashMap::new();
    for e in xml_empty_or_start(&rels, b"Relationship") {
        if let (Some(id), Some(t)) = (e.get("Id"), e.get("Target")) {
            if t.contains("slides/slide") {
                let file = t.trim_start_matches("../").trim_start_matches('/');
                let file = file.strip_prefix("ppt/").unwrap_or(file);
                target_of.insert(id.clone(), format!("ppt/{file}"));
            }
        }
    }
    xml_empty_or_start(&pres, b"sldId")
        .into_iter()
        .filter_map(|e| e.get("id_r").and_then(|r| target_of.get(r)).cloned())
        .collect()
}

/// Attributes (local names, `r:id` as `id_r`) of every `tag` element in `xml`.
fn xml_empty_or_start(xml: &str, tag: &[u8]) -> Vec<HashMap<String, String>> {
    let mut r = Reader::from_str(xml);
    let mut out = Vec::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if local(e.name().as_ref()) == tag => {
                let mut m = HashMap::new();
                for a in e.attributes().flatten() {
                    let full = a.key.as_ref();
                    let mut key = String::from_utf8_lossy(local(full)).into_owned();
                    if full.starts_with("r:") {
                        key.push_str("_r");
                    }
                    let val = attr_value(&a.value);
                    m.insert(key, val);
                }
                out.push(m);
                if out.len() >= 10_000 {
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn pptx(path: &Path) -> Option<DocUnits> {
    let mut slides = pptx_slide_order(path);
    if slides.is_empty() {
        let num = Regex::new(r"^ppt/slides/slide(\d+)\.xml$").unwrap();
        let mut numbered: Vec<(u32, String)> = zip_names(path)
            .into_iter()
            .filter_map(|n| {
                num.captures(&n)
                    .map(|c| (c[1].parse().unwrap_or(0), n.clone()))
            })
            .collect();
        numbered.sort();
        slides = numbered.into_iter().map(|(_, n)| n).collect();
    }
    // A slide file listed twice is read once.
    let mut seen = HashSet::new();
    slides.retain(|s| seen.insert(s.clone()));
    let mut total = 0usize;
    let units: Vec<String> = slides
        .iter()
        .take(MAX_PDF_PAGES)
        .map_while(|n| {
            (total < MAX_DOC_CHARS).then_some(())?;
            let text = slide_text(path, n);
            total += text.len();
            Some(text)
        })
        .collect();
    // Slides that are only pictures: the screenshot says more than empty slide labels.
    if units.iter().all(|u| u.trim().is_empty()) {
        return None;
    }
    let labels = (1..=units.len()).map(|i| format!("Slide {i}")).collect();
    Some(DocUnits::new(Kind::Paged, units, labels, "Slide"))
}

/// One slide's text plus its speaker notes, capped at `MAX_UNIT_CHARS`.
fn slide_text(path: &Path, n: &str) -> String {
    let mut text = xml_paragraphs(&zip_text(path, n).unwrap_or_default(), b"p", b"t")
        .into_iter()
        .map(|(t, _)| t)
        .collect::<Vec<_>>()
        .join("\n");
    // Speaker notes often explain the slide.
    let notes_rel = n.replace("slides/", "slides/_rels/") + ".rels";
    if let Some(notes) = zip_text(path, &notes_rel).and_then(|rels| {
        xml_empty_or_start(&rels, b"Relationship")
            .into_iter()
            .find_map(|e| {
                e.get("Target")
                    .filter(|t| t.contains("notesSlide"))
                    .cloned()
            })
    }) {
        let file = format!("ppt/{}", notes.trim_start_matches("../"));
        let lines: Vec<String> =
            xml_paragraphs(&zip_text(path, &file).unwrap_or_default(), b"p", b"t")
                .into_iter()
                .map(|(t, _)| t)
                // The notes page repeats the slide number as a lone paragraph.
                .filter(|t| t.parse::<u32>().is_err())
                .collect();
        if !lines.is_empty() {
            text.push_str("\nSpeaker notes: ");
            text.push_str(&lines.join(" "));
        }
    }
    clip(text, MAX_UNIT_CHARS)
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

/// Row number from a cell reference like `AB12`.
fn row_number(r: &str) -> Option<usize> {
    r.trim_start_matches(|c: char| c.is_ascii_alphabetic())
        .parse()
        .ok()
}

/// One sheet: its name, rows as (row number, cells), and the saved cursor row.
struct Sheet {
    name: String,
    rows: Vec<(usize, Vec<String>)>,
    cursor_row: Option<usize>,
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
    // Sheets in tab order: workbook.xml lists (name, relationship id); the workbook's rels map
    // each id to its worksheet file.
    let wb = zip_text(path, "xl/workbook.xml").unwrap_or_default();
    let rels = zip_text(path, "xl/_rels/workbook.xml.rels").unwrap_or_default();
    let target_of: HashMap<String, String> = xml_empty_or_start(&rels, b"Relationship")
        .into_iter()
        .filter_map(|e| {
            let t = e.get("Target")?;
            let t = t.trim_start_matches('/');
            let t = t.strip_prefix("xl/").unwrap_or(t);
            Some((e.get("Id")?.clone(), format!("xl/{t}")))
        })
        .collect();
    let mut files: Vec<(String, String)> = xml_empty_or_start(&wb, b"sheet")
        .into_iter()
        .take(MAX_SHEETS)
        // A sheet without a file (chart sheet, broken rel) stays, empty, so `activeTab`
        // still points at the right sheet.
        .map(|e| {
            let file = e
                .get("id_r")
                .and_then(|r| target_of.get(r))
                .cloned()
                .unwrap_or_default();
            (e.get("name").cloned().unwrap_or_default(), file)
        })
        .collect();
    if files.iter().all(|(_, f)| f.is_empty()) {
        let num = Regex::new(r"^xl/worksheets/sheet(\d+)\.xml$").unwrap();
        let mut numbered: Vec<(u32, String)> = zip_names(path)
            .into_iter()
            .filter_map(|n| {
                num.captures(&n)
                    .map(|c| (c[1].parse().unwrap_or(0), n.clone()))
            })
            .collect();
        numbered.sort();
        files = numbered
            .into_iter()
            .enumerate()
            .map(|(i, (_, f))| (format!("Sheet{}", i + 1), f))
            .collect();
    }
    // The tab that was open when the file was saved.
    let active_tab = xml_empty_or_start(&wb, b"workbookView")
        .first()
        .and_then(|e| e.get("activeTab"))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut sheets = Vec::new();
    let mut seen_files = HashSet::new();
    let mut total = 0usize;
    for (idx, (name, f)) in files.iter().enumerate() {
        // The same worksheet file listed twice is read once; past the workbook cap, sheets
        // stay as names only.
        let xml = if !f.is_empty() && seen_files.insert(f.clone()) && total < MAX_DOC_CHARS {
            zip_text(path, f).unwrap_or_default()
        } else {
            String::new()
        };
        let mut sheet = xlsx_sheet(&xml, &shared);
        total += sheet
            .rows
            .iter()
            .flat_map(|(_, r)| r.iter().map(String::len))
            .sum::<usize>();
        sheet.name = if name.is_empty() {
            format!("Sheet{}", idx + 1)
        } else {
            name.clone()
        };
        if idx != active_tab {
            sheet.cursor_row = None;
        }
        sheets.push(sheet);
    }
    let mut d = sheet_units(sheets)?;
    if d.default_unit.is_none() {
        // No saved cursor: start of the active sheet.
        let active = files.get(active_tab).map(|(n, _)| n.as_str());
        d.default_unit = d.sheet_of.iter().position(|s| Some(s.as_str()) == active);
    }
    Some(d)
}

/// Rows of one worksheet. Each cell is its value, plus `=formula` when it has one, so the model
/// sees how numbers were computed.
fn xlsx_sheet(xml: &str, shared: &[String]) -> Sheet {
    let mut total = 0usize;
    let mut r = Reader::from_str(xml);
    let mut rows: Vec<(usize, Vec<String>)> = Vec::new();
    let mut row: HashMap<usize, String> = HashMap::new();
    let mut row_num = 0usize;
    let mut cursor_row = None;
    let (mut col, mut typ) = (None::<usize>, String::new());
    let (mut in_v, mut in_f) = (false, false);
    let (mut value, mut formula) = (String::new(), String::new());
    loop {
        match r.read_event() {
            Ok(Event::Empty(e)) if local(e.name().as_ref()) == b"selection" => {
                for a in e.attributes().flatten() {
                    if local(a.key.as_ref()) == b"activeCell" {
                        cursor_row = row_number(&a.value);
                    }
                }
            }
            Ok(Event::Start(e)) => match local(e.name().as_ref()) {
                b"row" => {
                    row.clear();
                    row_num += 1;
                    for a in e.attributes().flatten() {
                        if local(a.key.as_ref()) == b"r" {
                            if let Ok(n) = a.value.parse() {
                                row_num = n;
                            }
                        }
                    }
                }
                b"c" => {
                    col = None;
                    typ.clear();
                    value.clear();
                    formula.clear();
                    for a in e.attributes().flatten() {
                        match local(a.key.as_ref()) {
                            b"r" => col = col_index(&a.value),
                            b"t" => typ = a.value.to_string(),
                            _ => {}
                        }
                    }
                }
                b"v" | b"t" => in_v = true,
                b"f" => in_f = true,
                _ => {}
            },
            Ok(Event::Text(t)) if in_v => value.push_str(&t.xml10_content()),
            Ok(Event::Text(t)) if in_f => formula.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(g)) if in_v || in_f => {
                if let Some(s) = ref_text(&g) {
                    if in_v {
                        value.push_str(&s);
                    } else {
                        formula.push_str(&s);
                    }
                }
            }
            Ok(Event::End(e)) => match local(e.name().as_ref()) {
                b"v" | b"t" => in_v = false,
                b"f" => in_f = false,
                b"c" => {
                    if let Some(c) = col.filter(|&c| c < MAX_COLS) {
                        let mut v = if typ == "s" {
                            value
                                .trim()
                                .parse::<usize>()
                                .ok()
                                .and_then(|i| shared.get(i).cloned())
                                .unwrap_or_else(|| value.clone())
                        } else {
                            value.clone()
                        };
                        if !formula.trim().is_empty() {
                            v = format!("{v} (={})", formula.trim());
                        }
                        let v = clip(v, MAX_CELL_CHARS);
                        if !v.trim().is_empty() {
                            total += v.len();
                            row.insert(c, v);
                        }
                    }
                }
                b"row" => {
                    if let Some(&w) = row.keys().max() {
                        rows.push((
                            row_num,
                            (0..=w)
                                .map(|i| row.get(&i).cloned().unwrap_or_default())
                                .collect(),
                        ));
                    }
                    if rows.len() >= MAX_SHEET_ROWS || total >= MAX_SHEET_CHARS {
                        break;
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    Sheet {
        name: String::new(),
        rows,
        cursor_row,
    }
}

/// CSV rows with quoted fields (commas and doubled quotes inside quotes).
fn csv(path: &Path, delim: char) -> Option<DocUnits> {
    let raw = read_text_file(path)?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut rows = Vec::new();
    let (mut row, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            // A quote opens quoting only at the start of a field (`5" screen` is plain text).
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            c if c == delim && !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push((rows.len() + 1, std::mem::take(&mut row)));
                if rows.len() >= MAX_SHEET_ROWS {
                    break;
                }
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push((rows.len() + 1, row));
    }
    sheet_units(vec![Sheet {
        name: path.file_name()?.to_string_lossy().into_owned(),
        rows,
        cursor_row: None,
    }])
}

fn sheet_units(sheets: Vec<Sheet>) -> Option<DocUnits> {
    let (mut units, mut labels, mut sheet_of) = (Vec::new(), Vec::new(), Vec::new());
    let mut header_of = HashMap::new();
    let mut default_unit = None;
    for sheet in sheets {
        let name = sheet.name;
        let mut first_of_sheet = true;
        for (num, row) in sheet.rows {
            let cells: Vec<String> = row
                .into_iter()
                .take(MAX_COLS)
                .map(|c| c.trim().replace('\n', " "))
                .collect();
            if cells.iter().all(String::is_empty) {
                continue;
            }
            let line = cells.join(" | ");
            // The saved cursor: the last non-empty row at or above it, else the sheet's first.
            if let Some(c) = sheet.cursor_row {
                if num <= c || first_of_sheet {
                    default_unit = Some(units.len());
                }
            }
            first_of_sheet = false;
            header_of
                .entry(name.clone())
                .or_insert_with(|| line.clone());
            units.push(line);
            sheet_of.push(name.clone());
            labels.push(format!("{name}!R{num}"));
        }
    }
    if units.is_empty() {
        return None;
    }
    let mut d = DocUnits::new(Kind::Sheet, units, labels, "Row");
    d.sheet_of = sheet_of;
    d.header_of = header_of;
    d.default_unit = default_unit;
    Some(d)
}

// ----------------------------------------------------------------------
// OpenDocument (LibreOffice): .odt, .ods, .odp
// ----------------------------------------------------------------------

/// Text of ODF paragraph-like elements in `xml` under each `group` element (`None` = one
/// group for the whole body). `text:s` (spaces), `text:tab` and `text:line-break` are kept as
/// whitespace; headings (`text:h`) report their outline level.
fn odf_blocks(xml: &str, group: Option<&[u8]>) -> Vec<(String, Vec<(String, u8)>)> {
    let mut r = Reader::from_str(xml);
    let mut groups: Vec<(String, Vec<(String, u8)>)> = Vec::new();
    if group.is_none() {
        groups.push((String::new(), Vec::new()));
    }
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut level = 0u8;
    // Skip annotations, change-tracking, and notes bodies' duplicates inside paragraphs.
    let mut skip = 0usize;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let n = local(e.name().as_ref()).to_vec();
                if Some(n.as_slice()) == group {
                    let name = e
                        .attributes()
                        .flatten()
                        .find(|a| local(a.key.as_ref()) == b"name")
                        .map(|a| a.value.to_string())
                        .unwrap_or_default();
                    groups.push((name, Vec::new()));
                } else if matches!(n.as_slice(), b"annotation" | b"tracked-changes") {
                    skip += 1;
                } else if skip == 0 && matches!(n.as_slice(), b"p" | b"h") {
                    depth += 1;
                    if depth == 1 {
                        cur.clear();
                        level = 0;
                        if n == b"h" {
                            level = e
                                .attributes()
                                .flatten()
                                .find(|a| local(a.key.as_ref()) == b"outline-level")
                                .and_then(|a| a.value.parse().ok())
                                .unwrap_or(1);
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) if depth > 0 && skip == 0 => match local(e.name().as_ref()) {
                b"s" => cur.push(' '),
                b"tab" => cur.push('\t'),
                b"line-break" => cur.push('\n'),
                _ => {}
            },
            Ok(Event::Text(t)) if depth > 0 && skip == 0 => cur.push_str(&t.xml10_content()),
            Ok(Event::GeneralRef(g)) if depth > 0 && skip == 0 => {
                if let Some(s) = ref_text(&g) {
                    cur.push_str(&s);
                }
            }
            Ok(Event::End(e)) => {
                let n = local(e.name().as_ref()).to_vec();
                if matches!(n.as_slice(), b"annotation" | b"tracked-changes") {
                    skip = skip.saturating_sub(1);
                } else if skip == 0 && matches!(n.as_slice(), b"p" | b"h") && depth > 0 {
                    depth -= 1;
                    if depth == 0 && !cur.trim().is_empty() {
                        if let Some(g) = groups.last_mut() {
                            g.1.push((cur.trim().to_string(), level));
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    groups
}

fn odt(path: &Path) -> Option<DocUnits> {
    let xml = zip_text(path, "content.xml")?;
    let blocks = odf_blocks(&xml, None).pop()?.1;
    if blocks.is_empty() {
        return None;
    }
    let mut headings = HashMap::new();
    let mut units = Vec::new();
    for (i, (t, level)) in blocks.into_iter().enumerate() {
        if level > 0 {
            headings.insert(i, level);
        }
        units.push(t);
    }
    let labels = (1..=units.len()).map(|i| format!("¶{i}")).collect();
    let mut d = DocUnits::new(Kind::Prose, units, labels, "Paragraph");
    d.headings = headings;
    Some(d)
}

fn odp(path: &Path) -> Option<DocUnits> {
    let xml = zip_text(path, "content.xml")?;
    let units: Vec<String> = odf_blocks(&xml, Some(b"page"))
        .into_iter()
        .take(MAX_PDF_PAGES)
        .map(|(_, paras)| {
            paras
                .into_iter()
                .map(|(t, _)| t)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    if units.iter().all(|u| u.trim().is_empty()) {
        return None;
    }
    let labels = (1..=units.len()).map(|i| format!("Slide {i}")).collect();
    Some(DocUnits::new(Kind::Paged, units, labels, "Slide"))
}

/// Calc sheets. Repeated rows and cells (`number-rows-repeated`, `number-columns-repeated`)
/// are expanded only while they hold text, so a sheet "repeated" to row 1,048,576 stays small.
fn ods(path: &Path) -> Option<DocUnits> {
    let xml = zip_text(path, "content.xml")?;
    let mut r = Reader::from_str(&xml);
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut row_num = 0usize;
    let mut row_repeat = 1usize;
    let mut cell = String::new();
    let mut cell_repeat = 1usize;
    let mut formula = String::new();
    let mut in_cell = false;
    let mut para_depth = 0usize;
    let mut skip = 0usize;
    let attr = |e: &quick_xml::events::BytesStart<'_>, name: &[u8]| -> Option<String> {
        e.attributes()
            .flatten()
            .find(|a| local(a.key.as_ref()) == name)
            .map(|a| attr_value(&a.value))
    };
    let mut total = 0usize;
    let push_cell = |row: &mut Vec<String>, cell: &str, formula: &str, repeat: usize| {
        let mut v = clip(cell.trim().to_string(), MAX_CELL_CHARS);
        if !formula.is_empty() {
            v = format!(
                "{v} ({})",
                clip(formula.trim_start_matches("of:").into(), MAX_CELL_CHARS)
            );
        }
        // Empty repeats run to the sheet's last column; trailing ones are dropped per row.
        for _ in 0..repeat.min(MAX_COLS) {
            if row.len() < MAX_COLS {
                row.push(v.clone());
            }
        }
    };
    loop {
        let ev = r.read_event();
        let (is_start, e) = match &ev {
            Ok(Event::Start(e)) => (true, Some(e.clone())),
            Ok(Event::Empty(e)) => (false, Some(e.clone())),
            _ => (false, None),
        };
        if let Some(e) = e {
            match local(e.name().as_ref()) {
                b"table" if is_start => {
                    sheets.push(Sheet {
                        name: attr(&e, b"name").unwrap_or_default(),
                        rows: Vec::new(),
                        cursor_row: None,
                    });
                    row_num = 0;
                }
                b"table-row" => {
                    row.clear();
                    row_repeat = attr(&e, b"number-rows-repeated")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1);
                    if !is_start {
                        row_num = row_num.saturating_add(row_repeat);
                    }
                }
                b"table-cell" | b"covered-table-cell" => {
                    cell.clear();
                    cell_repeat = attr(&e, b"number-columns-repeated")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(1);
                    formula = attr(&e, b"formula").unwrap_or_default();
                    if is_start {
                        in_cell = true;
                    } else {
                        push_cell(&mut row, "", "", cell_repeat);
                    }
                }
                b"annotation" if is_start => skip += 1,
                b"p" if is_start && in_cell && skip == 0 => {
                    para_depth += 1;
                    if !cell.is_empty() {
                        cell.push(' ');
                    }
                }
                b"s" if para_depth > 0 && skip == 0 => cell.push(' '),
                _ => {}
            }
            continue;
        }
        match ev {
            Ok(Event::Text(t))
                if para_depth > 0 && skip == 0 && cell.len() < MAX_CELL_CHARS * 4 =>
            {
                cell.push_str(&t.xml10_content())
            }
            Ok(Event::GeneralRef(g)) if para_depth > 0 && skip == 0 => {
                if let Some(s) = ref_text(&g) {
                    cell.push_str(&s);
                }
            }
            Ok(Event::End(e)) => match local(e.name().as_ref()) {
                b"annotation" => skip = skip.saturating_sub(1),
                b"p" if para_depth > 0 => para_depth -= 1,
                b"table-cell" | b"covered-table-cell" => {
                    in_cell = false;
                    push_cell(&mut row, &cell, &formula, cell_repeat);
                }
                b"table-row" => {
                    while row.last().is_some_and(|c| c.is_empty()) {
                        row.pop();
                    }
                    let Some(sheet) = sheets.last_mut() else {
                        continue;
                    };
                    if row.is_empty() {
                        row_num = row_num.saturating_add(row_repeat);
                        continue;
                    }
                    let row_chars: usize = row.iter().map(String::len).sum();
                    for _ in 0..row_repeat.min(MAX_SHEET_ROWS) {
                        row_num = row_num.saturating_add(1);
                        if sheet.rows.len() >= MAX_SHEET_ROWS || total >= MAX_DOC_CHARS {
                            break;
                        }
                        total += row_chars;
                        sheet.rows.push((row_num, row.clone()));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    // The active sheet and its cursor row are in settings.xml (ActiveTable, CursorPositionY,
    // 0-based).
    let mut active = None;
    if let Some(settings) = zip_text(path, "settings.xml") {
        let active_name = Regex::new(r#"config:name="ActiveTable"[^>]*>([^<]+)<"#)
            .unwrap()
            .captures(&settings)
            .map(|c| c[1].to_string());
        if let Some(name) = active_name {
            let block = Regex::new(&format!(
                r#"(?s)config:name="{}"[^>]*>.*?config:name="CursorPositionY"[^>]*>(\d+)<"#,
                regex::escape(&name)
            ))
            .ok()
            .and_then(|re| re.captures(&settings).map(|c| c[1].to_string()));
            let y = block.and_then(|v| v.parse::<usize>().ok());
            if let Some(s) = sheets.iter_mut().find(|s| s.name == name) {
                s.cursor_row = y.map(|y| y + 1);
            }
            active = Some(name);
        }
    }
    let mut d = sheet_units(sheets)?;
    if d.default_unit.is_none() {
        d.default_unit = active.and_then(|a| d.sheet_of.iter().position(|s| *s == a));
    }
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
    // A part listed twice in the spine is read once; the whole book is capped.
    let mut seen = HashSet::new();
    let mut total = 0usize;
    for n in order.into_iter().take(MAX_PDF_PAGES) {
        if !seen.insert(n.clone()) || total >= MAX_DOC_CHARS {
            continue;
        }
        let Some(raw) = zip_text(path, &n) else {
            continue;
        };
        let t = clip(html_text(&raw), MAX_UNIT_CHARS * 3);
        if t.len() < 40 {
            continue;
        }
        total += t.len();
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

/// PDF outline (bookmarks) chain for unit `idx`: the last entry at or before it per level,
/// e.g. "Chapter 3 > 3.2 Light reactions".
fn outline_path(doc: &DocUnits, idx: usize) -> String {
    let mut chain: Vec<(u8, &str)> = Vec::new();
    for (page, level, title) in &doc.outline {
        if *page > idx {
            continue;
        }
        chain.retain(|(l, _)| l < level);
        chain.push((*level, title));
    }
    chain
        .iter()
        .map(|(_, t)| *t)
        .collect::<Vec<_>>()
        .join(" > ")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Window {
    pub text: String,
    pub scope: String,
    pub location: String,
}

/// The document is small enough to send whole, so where the selection is doesn't matter.
pub fn sent_whole(doc: &DocUnits) -> bool {
    let total = if doc.total_chars() <= FULL_DOC_TOKENS * CHARS_PER_TOKEN * 2 {
        est_tokens(&full_text(doc))
    } else {
        usize::MAX
    };
    total <= FULL_DOC_TOKENS && (doc.kind != Kind::Paged || doc.units.len() <= PAGED_FULL_MAX)
}

/// Bounded context around unit `idx` (None = position unknown: the document's saved cursor if
/// it has one, else its start).
pub fn build_window(doc: &DocUnits, idx: Option<usize>) -> Window {
    let idx = idx.or(doc.default_unit).filter(|&i| i < doc.units.len());
    let n = doc.units.len();
    let unit = doc.unit_name.to_lowercase();
    let mut location = idx.map(|i| doc.labels[i].clone()).unwrap_or_default();
    if doc.kind == Kind::Paged {
        if let Some(i) = idx {
            location = format!("{unit} {} of {n}", i + 1);
        }
    }
    if sent_whole(doc) {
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
            let (lo, hi) = (
                idx.saturating_sub(PAGES_BEFORE),
                (idx + PAGES_AFTER).min(n - 1),
            );
            let mut parts = Vec::new();
            let section = outline_path(doc, idx);
            if !section.is_empty() {
                parts.push(format!("Section: {section}"));
                location = format!("{location}, in \"{section}\"");
            }
            if lo > 0 {
                parts.push(format!(
                    "[{} / title, excerpt]\n{}",
                    doc.labels[0],
                    cap(&doc.units[0], 150)
                ));
            }
            for i in lo..=hi {
                let (tag, budget) = if i == idx {
                    (format!(" (current {unit})"), PAGE_TOKENS)
                } else {
                    (String::new(), PAGE_TOKENS / 2)
                };
                parts.push(format!(
                    "[{}{tag}]\n{}",
                    doc.labels[i],
                    cap(&doc.units[i], budget)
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
                    "{} rows around {} in sheet '{sheet}'",
                    window.len(),
                    doc.labels[idx]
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

    fn zip_file(path: &Path, entries: &[(&str, &str)]) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        for (name, body) in entries {
            z.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    /// A real PDF with one text line per page and a two-level outline.
    fn write_pdf(path: &Path, pages: &[String], outline: &[(&str, usize, &str)]) {
        use pdf_extract::content::{Content, Operation};
        use pdf_extract::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let resources_id =
            doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
        let mut kids = Vec::new();
        for text in pages {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Td", vec![72.into(), 720.into()]),
                    Operation::new("Tj", vec![Object::string_literal(text.as_str())]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
            });
            kids.push(page_id);
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids.iter().map(|&k| Object::Reference(k)).collect::<Vec<_>>(),
                "Count" => kids.len() as i64,
                "Resources" => resources_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            }),
        );
        // Outline: top-level items; a "child" entry (parent title given) nests under it.
        let outlines_id = doc.new_object_id();
        let ids: Vec<_> = outline.iter().map(|_| doc.new_object_id()).collect();
        let mut top = Vec::new();
        for (i, (title, page, parent)) in outline.iter().enumerate() {
            let parent_id = outline
                .iter()
                .position(|(t, ..)| t == parent)
                .map(|p| ids[p])
                .unwrap_or(outlines_id);
            if parent_id == outlines_id {
                top.push(i);
            }
            let children: Vec<usize> = outline
                .iter()
                .enumerate()
                .filter(|(_, (_, _, p))| p == title)
                .map(|(j, _)| j)
                .collect();
            let siblings: Vec<usize> = outline
                .iter()
                .enumerate()
                .filter(|(_, (_, _, p))| p == parent)
                .map(|(j, _)| j)
                .collect();
            let pos = siblings.iter().position(|&j| j == i).unwrap();
            let mut d = dictionary! {
                "Title" => Object::string_literal(*title),
                "Parent" => parent_id,
                "Dest" => vec![Object::Reference(kids[*page]), "Fit".into()],
            };
            if pos + 1 < siblings.len() {
                d.set("Next", ids[siblings[pos + 1]]);
            }
            if pos > 0 {
                d.set("Prev", ids[siblings[pos - 1]]);
            }
            if let (Some(&f), Some(&l)) = (children.first(), children.last()) {
                d.set("First", ids[f]);
                d.set("Last", ids[l]);
                d.set("Count", children.len() as i64);
            }
            doc.objects.insert(ids[i], Object::Dictionary(d));
        }
        doc.objects.insert(
            outlines_id,
            Object::Dictionary(dictionary! {
                "Type" => "Outlines",
                "First" => ids[top[0]],
                "Last" => ids[*top.last().unwrap()],
                "Count" => top.len() as i64,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages_id, "Outlines" => outlines_id,
        });
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
    }

    #[test]
    fn pdf_pages_outline_and_selection_page() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("lecture.pdf");
        let mut pages: Vec<String> = (1..=14)
            .map(|i| format!("Page {i} talks about general plant biology topic number {i}"))
            .collect();
        pages[8] = "The Calvin cycle fixes carbon dioxide into sugar".into();
        write_pdf(
            &p,
            &pages,
            &[
                ("Introduction", 0, ""),
                ("Photosynthesis", 6, ""),
                ("Light-independent reactions", 8, "Photosynthesis"),
                ("Respiration", 11, ""),
            ],
        );
        let doc = load(&p).expect("built-in PDF reader");
        assert_eq!(doc.units.len(), 14);
        assert!(doc.units[8].contains("Calvin cycle"), "{:?}", doc.units[8]);
        let i = locate_selection(&doc, "fixes carbon dioxide", None);
        assert_eq!(i, Some(8));
        let w = build_window(&doc, i);
        // current-2 .. current+1, the title page excerpt, and the section from the outline.
        assert_eq!(w.scope, "pages 7-10 of 14");
        assert!(w
            .text
            .starts_with("Section: Photosynthesis > Light-independent reactions"));
        assert!(w.text.contains("[Page 9 (current page)]"));
        assert!(w.text.contains("[Page 1 / title, excerpt]"));
        assert!(w.text.contains("topic number 7") && w.text.contains("topic number 10"));
        assert!(!w.text.contains("topic number 6 ") && !w.text.contains("topic number 11"));
        assert!(w
            .location
            .starts_with("page 9 of 14, in \"Photosynthesis > Light"));
    }

    #[test]
    fn broken_pdf_gives_nothing_instead_of_failing() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "broken.pdf", "%PDF-1.7\nnot really a pdf");
        assert!(load(&p).is_none());
    }

    #[test]
    fn scanned_pdf_without_text_is_left_to_the_screenshot() {
        // Only page numbers in the text layer, as in a scanned book.
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("scan.pdf");
        let pages: Vec<String> = (1..=30).map(|i| i.to_string()).collect();
        write_pdf(&p, &pages, &[("Scan", 0, "")]);
        assert!(load(&p).is_none());
    }

    #[test]
    fn slow_first_parse_finishes_in_the_background() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "slow.txt", "one\n\ntwo");
        // A zero budget can't wait for the parse, but the parse still fills the cache.
        let first = load_cached_within(&p, std::time::Duration::ZERO);
        let mut cached_later = matches!(first, Load::Ready(_));
        for _ in 0..100 {
            if cached_later {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            cached_later = cached(&p).is_some();
        }
        assert!(cached_later);
        assert!(matches!(
            load_cached_within(&p, std::time::Duration::ZERO),
            Load::Ready(_)
        ));
    }

    #[test]
    fn pptx_slides_in_presentation_order_with_notes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("deck.pptx");
        let slide = |t: &str| {
            format!(
                "<p:sld xmlns:a=\"a\" xmlns:p=\"p\"><a:p><a:r><a:t>{t}</a:t></a:r></a:p></p:sld>"
            )
        };
        // slide2.xml is shown first.
        zip_file(
            &p,
            &[
                ("ppt/presentation.xml", r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#),
                ("ppt/_rels/presentation.xml.rels", r#"<Relationships><Relationship Id="rId2" Target="slides/slide1.xml"/><Relationship Id="rId3" Target="slides/slide2.xml"/></Relationships>"#),
                ("ppt/slides/slide1.xml", &slide("Second slide: results")),
                ("ppt/slides/slide2.xml", &slide("First slide: agenda")),
                ("ppt/slides/_rels/slide1.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="../notesSlides/notesSlide1.xml"/></Relationships>"#),
                ("ppt/notesSlides/notesSlide1.xml", "<p:notes xmlns:a=\"a\" xmlns:p=\"p\"><a:p><a:r><a:t>Mention the 12% growth</a:t></a:r></a:p><a:p><a:r><a:t>2</a:t></a:r></a:p></p:notes>"),
            ],
        );
        let doc = load(&p).unwrap();
        assert_eq!(doc.units.len(), 2);
        assert!(doc.units[0].starts_with("First slide"));
        assert_eq!(
            doc.units[1],
            "Second slide: results\nSpeaker notes: Mention the 12% growth"
        );
    }

    #[test]
    fn xlsx_tab_order_row_numbers_formulas_and_cursor() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("budget.xlsx");
        let mut rows = String::from(
            r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>"#,
        );
        for r in 3..=80 {
            rows += &format!(
                r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>Item {r}</t></is></c><c r="B{r}"><v>{r}0</v></c><c r="C{r}" t="inlineStr"><is><t>{}</t></is></c></row>"#,
                "note ".repeat(80)
            );
        }
        rows += r#"<row r="81"><c r="A81" t="inlineStr"><is><t>Total</t></is></c><c r="B81"><f>SUM(B3:B80)</f><v>31980</v></c></row>"#;
        let sheet = format!(
            r#"<worksheet><sheetViews><sheetView><selection activeCell="B60" sqref="B60"/></sheetView></sheetViews><sheetData>{rows}</sheetData></worksheet>"#
        );
        zip_file(
            &p,
            &[
                (
                    "xl/workbook.xml",
                    r#"<workbook xmlns:r="r"><bookViews><workbookView activeTab="1"/></bookViews><sheets><sheet name="Notes" sheetId="1" r:id="rId2"/><sheet name="Costs" sheetId="2" r:id="rId1"/></sheets></workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="/xl/worksheets/sheet2.xml"/></Relationships>"#,
                ),
                (
                    "xl/sharedStrings.xml",
                    "<sst><si><t>Item</t></si><si><t>Cost</t></si></sst>",
                ),
                ("xl/worksheets/sheet1.xml", &sheet),
                (
                    "xl/worksheets/sheet2.xml",
                    r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Read me first</t></is></c></row></sheetData></worksheet>"#,
                ),
            ],
        );
        let doc = load(&p).unwrap();
        assert_eq!(doc.sheet_of[0], "Notes", "tab order from workbook.xml");
        assert!(doc.labels.contains(&"Costs!R81".to_string()));
        assert!(doc
            .units
            .iter()
            .any(|u| u == "Total | 31980 (=SUM(B3:B80))"));
        // No selection: the window opens at the saved cursor (B60) on the active tab.
        let w = build_window(&doc, None);
        assert_eq!(w.location, "Costs!R60");
        assert!(w.text.contains("Item 60 | 600") && w.text.contains("header: Item | Cost"));
        assert!(!w.text.contains("Item 10 |"));
        // A selection still wins.
        let i = locate_selection(&doc, "Item 12", None);
        assert_eq!(doc.labels[i.unwrap()], "Costs!R12");
    }

    #[test]
    fn odt_paragraphs_headings_and_spaces() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("essay.odt");
        let mut body = String::from(
            r#"<text:h text:outline-level="1">Ecology</text:h><text:h text:outline-level="2">Food webs</text:h>"#,
        );
        for i in 0..120 {
            body += &format!("<text:p>Filler {i} {}</text:p>", "word ".repeat(60));
        }
        body += r#"<text:p>Decomposers<text:s/>return nutrients<text:tab/>to soil.<office:annotation><text:p>reviewer note</text:p></office:annotation></text:p>"#;
        zip_file(
            &p,
            &[(
                "content.xml",
                &format!(
                    r#"<office:document-content xmlns:office="o" xmlns:text="t"><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
                ),
            )],
        );
        let doc = load(&p).unwrap();
        assert_eq!(doc.kind, Kind::Prose);
        assert_eq!(
            doc.units.last().unwrap(),
            "Decomposers return nutrients\tto soil."
        );
        let w = build_window(&doc, locate_selection(&doc, "return nutrients", None));
        assert!(
            w.text.starts_with("Section: Ecology > Food webs"),
            "{}",
            &w.text[..80]
        );
        assert!(!w.text.contains("reviewer note"));
    }

    #[test]
    fn ods_repeats_formulas_and_active_sheet_cursor() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("grades.ods");
        let mut rows = String::from(
            r#"<table:table-row><table:table-cell><text:p>Student</text:p></table:table-cell><table:table-cell><text:p>Score</text:p></table:table-cell></table:table-row>"#,
        );
        for i in 1..=70 {
            rows += &format!(
                r#"<table:table-row><table:table-cell office:value-type="string"><text:p>Student {i}</text:p></table:table-cell><table:table-cell office:value-type="float"><text:p>{i}</text:p></table:table-cell><table:table-cell><text:p>{}</text:p></table:table-cell><table:table-cell table:number-columns-repeated="16380"/></table:table-row>"#,
                "comment ".repeat(60)
            );
        }
        rows += r#"<table:table-row><table:table-cell><text:p>Mean</text:p></table:table-cell><table:table-cell table:formula="of:=AVERAGE([.B2:.B71])"><text:p>35.5</text:p></table:table-cell></table:table-row>"#;
        // A huge repeated empty tail, as Calc writes it.
        rows += r#"<table:table-row table:number-rows-repeated="1048000"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>"#;
        let content = format!(
            r#"<office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:spreadsheet><table:table table:name="Info"><table:table-row><table:table-cell><text:p>Term 1</text:p></table:table-cell></table:table-row></table:table><table:table table:name="Marks">{rows}</table:table></office:spreadsheet></office:body></office:document-content>"#
        );
        let settings = r#"<office:document-settings xmlns:office="o" xmlns:config="c"><config:config-item-map-indexed><config:config-item-map-entry><config:config-item config:name="ActiveTable" config:type="string">Marks</config:config-item><config:config-item-map-named config:name="Tables"><config:config-item-map-entry config:name="Info"><config:config-item config:name="CursorPositionY" config:type="int">0</config:config-item></config:config-item-map-entry><config:config-item-map-entry config:name="Marks"><config:config-item config:name="CursorPositionX" config:type="int">1</config:config-item><config:config-item config:name="CursorPositionY" config:type="int">49</config:config-item></config:config-item-map-entry></config:config-item-map-named></config:config-item-map-entry></config:config-item-map-indexed></office:document-settings>"#;
        zip_file(&p, &[("content.xml", &content), ("settings.xml", settings)]);
        let doc = load(&p).unwrap();
        assert_eq!(
            doc.units.len(),
            1 + 72,
            "repeated empty rows and cells are not expanded"
        );
        assert!(doc
            .units
            .iter()
            .any(|u| u == "Mean | 35.5 (=AVERAGE([.B2:.B71]))"));
        let w = build_window(&doc, None);
        assert_eq!(w.location, "Marks!R50");
        assert!(w.text.contains("Student 49 | 49"));
    }

    #[test]
    fn odp_slides() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("talk.odp");
        let pages: String = (1..=12)
            .map(|i| format!(r#"<draw:page draw:name="page{i}"><draw:frame><draw:text-box><text:p>Slide {i} heading</text:p><text:p>Point about topic {i}</text:p></draw:text-box></draw:frame></draw:page>"#))
            .collect();
        zip_file(
            &p,
            &[(
                "content.xml",
                &format!(
                    r#"<office:document-content xmlns:office="o" xmlns:draw="d" xmlns:text="t"><office:body><office:presentation>{pages}</office:presentation></office:body></office:document-content>"#
                ),
            )],
        );
        let doc = load(&p).unwrap();
        assert_eq!(doc.units.len(), 12);
        assert_eq!(doc.units[4], "Slide 5 heading\nPoint about topic 5");
        let w = build_window(&doc, locate_selection(&doc, "topic 9", None));
        assert_eq!(w.scope, "slides 7-10 of 12");
    }

    #[test]
    fn csv_quoted_fields() {
        let d = tempfile::tempdir().unwrap();
        let p = write(
            d.path(),
            "people.csv",
            "\u{feff}name,note\n\"Lee, A.\",\"said \"\"hi\"\"\"\nKim,\"two\nlines\"\nTV,5\" screen\nLast,row\n",
        );
        let doc = load(&p).unwrap();
        assert_eq!(doc.units[1], "Lee, A. | said \"hi\"");
        assert_eq!(doc.units[2], "Kim | two lines");
        assert_eq!(doc.labels[2], "people.csv!R3");
        assert_eq!(doc.units[3], "TV | 5\" screen");
        assert_eq!(doc.units[4], "Last | row");
    }

    #[test]
    fn repeated_content_cannot_blow_up_memory() {
        let d = tempfile::tempdir().unwrap();
        // One 1 MB shared string referenced by every cell of 5,000 rows x 30 columns.
        let p = d.path().join("bomb.xlsx");
        let mut cells = String::new();
        for c in 0..30 {
            cells += &format!(
                r#"<c r="{}1" t="s"><v>0</v></c>"#,
                (b'A' + (c % 26) as u8) as char
            );
        }
        let rows: String = (1..=5000)
            .map(|r| {
                format!(
                    r#"<row r="{r}">{}</row>"#,
                    cells.replace("1\"", &format!("{r}\""))
                )
            })
            .collect();
        zip_file(
            &p,
            &[
                (
                    "xl/sharedStrings.xml",
                    &format!("<sst><si><t>{}</t></si></sst>", "x".repeat(1_000_000)),
                ),
                (
                    "xl/worksheets/sheet1.xml",
                    &format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"),
                ),
            ],
        );
        let doc = load(&p).unwrap();
        let total: usize = doc.units.iter().map(String::len).sum();
        assert!(
            total <= MAX_SHEET_CHARS + MAX_COLS * (MAX_CELL_CHARS + 3) * 2,
            "{total}"
        );
        // One slide listed 2,000 times is read once.
        let p = d.path().join("bomb.pptx");
        let ids: String = (0..2000)
            .map(|i| format!(r#"<p:sldId id="{i}" r:id="rId1"/>"#))
            .collect();
        zip_file(
            &p,
            &[
                ("ppt/presentation.xml", &format!(r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst>{ids}</p:sldIdLst></p:presentation>"#)),
                ("ppt/_rels/presentation.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/></Relationships>"#),
                ("ppt/slides/slide1.xml", "<p:sld xmlns:a=\"a\" xmlns:p=\"p\"><a:p><a:r><a:t>Only slide</a:t></a:r></a:p></p:sld>"),
            ],
        );
        assert_eq!(load(&p).unwrap().units.len(), 1);
    }

    #[test]
    fn cache_reparses_only_after_a_change() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "c.txt", "alpha paragraph\n\nbeta paragraph");
        let a = load_cached(&p).unwrap();
        let b = load_cached(&p).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        std::fs::write(&p, "alpha paragraph\n\nbeta paragraph\n\ngamma").unwrap();
        let c = load_cached(&p).unwrap();
        assert_eq!(c.units.len(), 3);
    }

    #[test]
    fn hyphenation_normalized() {
        assert_eq!(
            norm("the photo-\nsynthesis reaction"),
            "the photosynthesis reaction"
        );
    }
}
