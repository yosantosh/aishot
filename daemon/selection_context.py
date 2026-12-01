"""Supporting-context builder for highlighted text: locate the selection inside the open file and
cut a bounded window around it (whole file when small, neighbouring pages/paragraphs/rows when large).

Budgets (tokens are estimated as chars / 4):
- Whole file is sent when it is <= FULL_DOC_TOKENS (and, for PDF/PPTX, <= PAGED_FULL_MAX pages/slides).
- PDF / PPTX: previous + current + next page/slide (each <= PAGE_TOKENS), plus the title page head.
- DOCX / ODT / TXT / MD: the paragraph with ~PROSE_SIDE_TOKENS before and after, plus the heading path.
- Code: the first CODE_HEAD_LINES lines plus CODE_SIDE_LINES either side of the selection.
- XLSX / ODS / CSV / TSV: header row + ROW_SIDE rows either side (<= MAX_COLS columns) + sheet names.
"""

from __future__ import annotations

import csv
import io
import re
import subprocess
import xml.etree.ElementTree as ET
import zipfile
from dataclasses import dataclass, field
from pathlib import Path

CHARS_PER_TOKEN = 4
FULL_DOC_TOKENS = 6000
SELECTION_TOKENS = 2000
PAGE_TOKENS = 2000
PAGED_FULL_MAX = 10
PROSE_SIDE_TOKENS = 1500
CODE_HEAD_LINES = 30
CODE_SIDE_LINES = 80
ROW_SIDE = 25
MAX_COLS = 30
MAX_SHEET_ROWS = 5000

CODE_EXTS = {
    ".py", ".js", ".jsx", ".ts", ".tsx", ".go", ".rs", ".c", ".cpp", ".h", ".hpp", ".java",
    ".kt", ".sh", ".json", ".yaml", ".yml", ".toml", ".xml", ".html", ".css", ".sql", ".tex",
}
SHEET_EXTS = {".xlsx", ".xlsm", ".ods", ".csv", ".tsv"}
PAGED_EXTS = {".pdf", ".pptx"}


def est_tokens(text: str) -> int:
    return (len(text) + CHARS_PER_TOKEN - 1) // CHARS_PER_TOKEN


def _cap(text: str, tokens: int) -> str:
    limit = tokens * CHARS_PER_TOKEN
    return text if len(text) <= limit else text[:limit].rstrip() + " …"


def _norm(text: str) -> str:
    # Join PDF hyphenation ("con-\ncept"), collapse whitespace, unify quotes/ligatures
    text = re.sub(r"(\w)-\s*\n\s*(\w)", r"\1\2", text)
    text = text.replace("\ufb01", "fi").replace("\ufb02", "fl").replace("\u00ad", "")
    text = text.replace("\u2019", "'").replace("\u2018", "'").replace("\u201c", '"').replace("\u201d", '"')
    return re.sub(r"\s+", " ", text).strip().lower()


@dataclass
class DocUnits:
    """A document split into ordered units (pages, slides, paragraphs, lines or rows)."""

    kind: str  # "paged" | "prose" | "code" | "sheet"
    units: list[str]
    labels: list[str]
    unit_name: str = "Page"
    headings: dict[int, int] = field(default_factory=dict)  # prose: unit index -> heading level
    sheet_of: list[str] = field(default_factory=list)  # sheet: unit index -> sheet name
    header_of: dict[str, str] = field(default_factory=dict)  # sheet name -> header row
    _norm_cache: list[str] | None = None

    def total_chars(self) -> int:
        return sum(len(u) for u in self.units) + len(self.units)

    def normalized(self) -> list[str]:
        if self._norm_cache is None:
            self._norm_cache = [_norm(u) for u in self.units]
        return self._norm_cache


# ----------------------------------------------------------------------
# Extraction into units
# ----------------------------------------------------------------------


def _pdf_units(path: str, timeout: float) -> DocUnits | None:
    try:
        proc = subprocess.run(
            ["pdftotext", "-layout", path, "-"], capture_output=True, text=True, timeout=timeout
        )
    except Exception:
        return None
    pages = (proc.stdout or "").split("\x0c")
    if pages and not pages[-1].strip():
        pages.pop()
    if not pages:
        return None
    pages = [re.sub(r"[ \t]+", " ", p).strip() for p in pages]
    return DocUnits("paged", pages, [f"Page {i}" for i in range(1, len(pages) + 1)], unit_name="Page")


def pdf_page_range_units(path: str, first: int, last: int, timeout: float = 0.6) -> list[str]:
    try:
        proc = subprocess.run(
            ["pdftotext", "-layout", "-f", str(first), "-l", str(last), path, "-"],
            capture_output=True, text=True, timeout=timeout,
        )
    except Exception:
        return []
    pages = (proc.stdout or "").split("\x0c")
    return [re.sub(r"[ \t]+", " ", p).strip() for p in pages[: last - first + 1]]


def _pptx_units(path: str) -> DocUnits | None:
    slides: list[str] = []
    try:
        with zipfile.ZipFile(path) as zf:
            names = [n for n in zf.namelist() if re.match(r"ppt/slides/slide\d+\.xml$", n)]
            names.sort(key=lambda n: int(re.search(r"(\d+)\.xml$", n).group(1)))
            for n in names:
                root = ET.fromstring(zf.read(n))
                paras = []
                for p in root.iter():
                    if p.tag.endswith("}p"):
                        txt = "".join(t.text or "" for t in p.iter() if t.tag.endswith("}t"))
                        if txt.strip():
                            paras.append(txt.strip())
                slides.append("\n".join(paras))
    except Exception:
        return None
    if not slides:
        return None
    return DocUnits("paged", slides, [f"Slide {i}" for i in range(1, len(slides) + 1)], unit_name="Slide")


def _docx_units(path: str) -> DocUnits | None:
    paras: list[str] = []
    headings: dict[int, int] = {}
    try:
        with zipfile.ZipFile(path) as zf:
            root = ET.fromstring(zf.read("word/document.xml"))
    except Exception:
        return None
    for p in root.iter():
        if not p.tag.endswith("}p"):
            continue
        txt = "".join(t.text or "" for t in p.iter() if t.tag.endswith("}t")).strip()
        if not txt:
            continue
        level = 0
        for el in p.iter():
            if el.tag.endswith("}pStyle"):
                val = next((v for k, v in el.attrib.items() if k.endswith("}val")), "")
                m = re.match(r"(?i)(heading|title)\s*(\d*)", val)
                if m:
                    level = int(m.group(2) or 1) if m.group(1).lower() == "heading" else 1
                break
        if level:
            headings[len(paras)] = level
        paras.append(txt)
    if not paras:
        return None
    return DocUnits("prose", paras, [f"¶{i}" for i in range(1, len(paras) + 1)], unit_name="Paragraph", headings=headings)


def _odt_units(path: str) -> DocUnits | None:
    paras: list[str] = []
    headings: dict[int, int] = {}
    try:
        with zipfile.ZipFile(path) as zf:
            root = ET.fromstring(zf.read("content.xml"))
    except Exception:
        return None
    for el in root.iter():
        is_h = el.tag.endswith("}h")
        if not (is_h or el.tag.endswith("}p")):
            continue
        txt = "".join(el.itertext()).strip()
        if not txt:
            continue
        if is_h:
            lvl = next((v for k, v in el.attrib.items() if k.endswith("}outline-level")), "1")
            headings[len(paras)] = int(lvl) if str(lvl).isdigit() else 1
        paras.append(txt)
    if not paras:
        return None
    return DocUnits("prose", paras, [f"¶{i}" for i in range(1, len(paras) + 1)], unit_name="Paragraph", headings=headings)


def _text_units(path: str, ext: str) -> DocUnits | None:
    try:
        raw = Path(path).read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return None
    if ext in CODE_EXTS:
        lines = raw.splitlines()
        return DocUnits("code", lines, [f"L{i}" for i in range(1, len(lines) + 1)], unit_name="Line")
    # Prose: split on blank lines; Markdown "#" lines become headings
    paras: list[str] = []
    headings: dict[int, int] = {}
    for block in re.split(r"\n\s*\n", raw):
        block = block.strip()
        if not block:
            continue
        m = re.match(r"^(#{1,6})\s+(.*)", block)
        if m and "\n" not in block:
            headings[len(paras)] = len(m.group(1))
        paras.append(block)
    if not paras:
        return None
    return DocUnits("prose", paras, [f"¶{i}" for i in range(1, len(paras) + 1)], unit_name="Paragraph", headings=headings)


def _sheet_units_from_rows(sheets: list[tuple[str, list[list[str]]]]) -> DocUnits | None:
    units: list[str] = []
    sheet_of: list[str] = []
    header_of: dict[str, str] = {}
    labels: list[str] = []
    for name, rows in sheets:
        for ridx, row in enumerate(rows[:MAX_SHEET_ROWS], start=1):
            cells = [c.strip() for c in row[:MAX_COLS]]
            if not any(cells):
                continue
            line = " | ".join(cells)
            if name not in header_of:
                header_of[name] = line
            units.append(line)
            sheet_of.append(name)
            labels.append(f"{name}!R{ridx}")
    if not units:
        return None
    return DocUnits("sheet", units, labels, unit_name="Row", sheet_of=sheet_of, header_of=header_of)


def _col_index(ref: str) -> int:
    letters = re.match(r"[A-Z]+", ref or "")
    if not letters:
        return -1
    n = 0
    for ch in letters.group(0):
        n = n * 26 + (ord(ch) - 64)
    return n - 1


def _xlsx_units(path: str) -> DocUnits | None:
    try:
        with zipfile.ZipFile(path) as zf:
            names = zf.namelist()
            shared: list[str] = []
            if "xl/sharedStrings.xml" in names:
                for si in ET.fromstring(zf.read("xl/sharedStrings.xml")):
                    shared.append("".join(t.text or "" for t in si.iter() if t.tag.endswith("}t")))
            sheet_names: list[str] = []
            if "xl/workbook.xml" in names:
                for el in ET.fromstring(zf.read("xl/workbook.xml")).iter():
                    if el.tag.endswith("}sheet"):
                        sheet_names.append(el.attrib.get("name", f"Sheet{len(sheet_names) + 1}"))
            files = [n for n in names if re.match(r"xl/worksheets/sheet\d+\.xml$", n)]
            files.sort(key=lambda n: int(re.search(r"(\d+)\.xml$", n).group(1)))
            sheets: list[tuple[str, list[list[str]]]] = []
            for idx, sf in enumerate(files):
                rows: list[list[str]] = []
                for row_el in ET.fromstring(zf.read(sf)).iter():
                    if not row_el.tag.endswith("}row"):
                        continue
                    vals: dict[int, str] = {}
                    for c in row_el:
                        col = _col_index(c.attrib.get("r", ""))
                        if col < 0 or col >= MAX_COLS:
                            continue
                        t = c.attrib.get("t", "")
                        v = ""
                        for ch in c:
                            if ch.tag.endswith("}v"):
                                v = ch.text or ""
                                if t == "s" and v.isdigit() and int(v) < len(shared):
                                    v = shared[int(v)]
                            elif ch.tag.endswith("}is"):
                                v = "".join(x.text or "" for x in ch.iter() if x.tag.endswith("}t"))
                        if v:
                            vals[col] = v
                    if vals:
                        width = max(vals) + 1
                        rows.append([vals.get(i, "") for i in range(width)])
                    if len(rows) >= MAX_SHEET_ROWS:
                        break
                sheets.append((sheet_names[idx] if idx < len(sheet_names) else f"Sheet{idx + 1}", rows))
    except Exception:
        return None
    return _sheet_units_from_rows(sheets)


def _ods_units(path: str) -> DocUnits | None:
    try:
        with zipfile.ZipFile(path) as zf:
            root = ET.fromstring(zf.read("content.xml"))
    except Exception:
        return None
    sheets: list[tuple[str, list[list[str]]]] = []
    for table in root.iter():
        if not table.tag.endswith("}table"):
            continue
        name = next((v for k, v in table.attrib.items() if k.endswith("}name")), f"Sheet{len(sheets) + 1}")
        rows: list[list[str]] = []
        for row in table.iter():
            if not row.tag.endswith("}table-row"):
                continue
            cells = ["".join(c.itertext()).strip() for c in row if c.tag.endswith("}table-cell")]
            if any(cells):
                rows.append(cells)
            if len(rows) >= MAX_SHEET_ROWS:
                break
        sheets.append((name, rows))
    return _sheet_units_from_rows(sheets)


def _csv_units(path: str, ext: str) -> DocUnits | None:
    try:
        raw = Path(path).read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return None
    rows: list[list[str]] = []
    try:
        for r in csv.reader(io.StringIO(raw), delimiter="\t" if ext == ".tsv" else ","):
            rows.append(r)
            if len(rows) >= MAX_SHEET_ROWS:
                break
    except Exception:
        return None
    return _sheet_units_from_rows([(Path(path).name, rows)])


def _html_text(raw: str) -> str:
    raw = re.sub(r"(?is)<(script|style|head)\b.*?</\1>", " ", raw)
    raw = re.sub(r"(?i)<br\s*/?>|</(p|div|li|h[1-6]|tr|blockquote|section)>", "\n", raw)
    raw = re.sub(r"(?s)<[^>]+>", " ", raw)
    import html as _html

    raw = _html.unescape(raw)
    raw = re.sub(r"[ \t\u00a0]+", " ", raw)
    return re.sub(r"\n\s*\n+", "\n\n", raw).strip()


def _epub_units(path: str) -> DocUnits | None:
    """EPUB = zip of XHTML chapters; read them in spine order (one unit per chapter)."""
    try:
        with zipfile.ZipFile(path) as zf:
            names = zf.namelist()
            opf_path = ""
            if "META-INF/container.xml" in names:
                m = re.search(rb'full-path="([^"]+)"', zf.read("META-INF/container.xml"))
                opf_path = m.group(1).decode() if m else ""
            order: list[str] = []
            titles: dict[str, str] = {}
            if opf_path and opf_path in names:
                opf = zf.read(opf_path).decode("utf-8", "ignore")
                base = str(Path(opf_path).parent)
                manifest = dict(re.findall(r'<item\b[^>]*\bid="([^"]+)"[^>]*\bhref="([^"]+)"', opf))
                manifest.update({k: v for v, k in re.findall(r'<item\b[^>]*\bhref="([^"]+)"[^>]*\bid="([^"]+)"', opf)})
                for idref in re.findall(r'<itemref\b[^>]*\bidref="([^"]+)"', opf):
                    href = manifest.get(idref)
                    if href:
                        full = str(Path(base) / href) if base not in ("", ".") else href
                        order.append(full.replace("\\", "/"))
            if not order:
                order = sorted(n for n in names if n.lower().endswith((".xhtml", ".html", ".htm")))
            chapters: list[str] = []
            labels: list[str] = []
            for n in order:
                if n not in names:
                    continue
                raw = zf.read(n).decode("utf-8", "ignore")
                text = _html_text(raw)
                if len(text) < 40:
                    continue
                tm = re.search(r"(?is)<(h1|h2|title)\b[^>]*>(.*?)</\1>", raw)
                title = _html_text(tm.group(2))[:80] if tm else ""
                chapters.append(text)
                labels.append(f"Chapter {len(chapters)}" + (f": {title}" if title else ""))
                titles[n] = title
    except Exception:
        return None
    if not chapters:
        return None
    return DocUnits("paged", chapters, labels, unit_name="Chapter")


def _rtf_units(path: str) -> DocUnits | None:
    try:
        raw = Path(path).read_text(encoding="latin-1", errors="ignore")
    except OSError:
        return None
    raw = re.sub(r"\\'([0-9a-fA-F]{2})", lambda m: bytes.fromhex(m.group(1)).decode("cp1252", "ignore"), raw)
    raw = re.sub(r"\\(par|line)\b ?", "\n", raw)
    raw = re.sub(r"\{\\\*[^{}]*\}", "", raw)
    raw = re.sub(r"\\[a-zA-Z]+-?\d* ?", "", raw)
    raw = raw.replace("{", "").replace("}", "")
    paras = [p.strip() for p in re.split(r"\n\s*\n|\n", raw) if p.strip()]
    if not paras:
        return None
    return DocUnits("prose", paras, [f"¶{i}" for i in range(1, len(paras) + 1)], unit_name="Paragraph")


def _ipynb_units(path: str) -> DocUnits | None:
    import json as _json

    try:
        nb = _json.loads(Path(path).read_text(encoding="utf-8", errors="ignore"))
    except Exception:
        return None
    cells: list[str] = []
    labels: list[str] = []
    for i, c in enumerate(nb.get("cells") or [], start=1):
        src = c.get("source") or ""
        src = "".join(src) if isinstance(src, list) else str(src)
        if not src.strip():
            continue
        kind = c.get("cell_type", "code")
        cells.append(src.strip() if kind == "markdown" else f"```python\n{src.strip()}\n```")
        labels.append(f"Cell {i} ({kind})")
    if not cells:
        return None
    return DocUnits("prose", cells, labels, unit_name="Cell")


def _djvu_units(path: str, timeout: float) -> DocUnits | None:
    try:
        proc = subprocess.run(["djvutxt", path], capture_output=True, text=True, timeout=timeout)
    except Exception:
        return None
    pages = [p.strip() for p in (proc.stdout or "").split("\x0c")]
    while pages and not pages[-1]:
        pages.pop()
    if not pages:
        return None
    return DocUnits("paged", pages, [f"Page {i}" for i in range(1, len(pages) + 1)], unit_name="Page")


def load_doc_units(path: str, *, pdf_timeout: float = 8.0) -> DocUnits | None:
    ext = Path(path).suffix.lower()
    if ext == ".pdf":
        return _pdf_units(path, pdf_timeout)
    if ext == ".epub":
        return _epub_units(path)
    if ext == ".rtf":
        return _rtf_units(path)
    if ext == ".ipynb":
        return _ipynb_units(path)
    if ext == ".djvu":
        return _djvu_units(path, pdf_timeout)
    if ext == ".pptx":
        return _pptx_units(path)
    if ext == ".docx":
        return _docx_units(path)
    if ext == ".odt":
        return _odt_units(path)
    if ext in (".xlsx", ".xlsm"):
        return _xlsx_units(path)
    if ext == ".ods":
        return _ods_units(path)
    if ext in (".csv", ".tsv"):
        return _csv_units(path, ext)
    return _text_units(path, ext)


# ----------------------------------------------------------------------
# Locating the selection
# ----------------------------------------------------------------------

_WORD_RE = re.compile(r"[\w']{4,}")


def locate_selection(doc: DocUnits, selected_text: str, hint_index: int = -1) -> int:
    """Return the unit index where the selection starts, or -1 when it cannot be placed."""
    norm_units = doc.normalized()
    sel = _norm(selected_text)
    if not sel or not norm_units:
        return -1

    probes = [sel[:160]]
    for line in sorted(selected_text.splitlines(), key=len, reverse=True)[:2]:
        p = _norm(line)[:160]
        if len(p) >= 6 and p not in probes:
            probes.append(p)

    for probe in probes:
        hits = [i for i, u in enumerate(norm_units) if probe in u]
        if hits:
            if hint_index >= 0:
                return min(hits, key=lambda i: abs(i - hint_index))
            return hits[0]

    # Selection spanning a unit boundary: try matching across adjacent unit pairs
    head = sel[:80]
    if len(head) >= 12:
        for i in range(len(norm_units) - 1):
            if head in norm_units[i] + " " + norm_units[i + 1]:
                return i

    # Fallback: word overlap
    words = set(_WORD_RE.findall(sel))
    if len(words) < 2:
        return -1
    best, best_score = -1, 0.0
    for i, u in enumerate(norm_units):
        if not u:
            continue
        score = len(words & set(_WORD_RE.findall(u))) / len(words)
        if score > best_score:
            best, best_score = i, score
    return best if best_score >= 0.6 else -1


def locate_visible(doc: DocUnits, visible_text: str, hint_index: int = -1) -> int:
    """Unit (page/slide/paragraph/row) that best matches the text currently on screen, or -1.

    Word-set overlap is robust to the layout differences between the viewer's text and the
    extracted file text (line breaks, hyphenation, math glyphs). Ties prefer `hint_index`.
    """
    vis_words = set(_WORD_RE.findall(_norm(visible_text)))
    if len(vis_words) < 6:
        return -1
    best, best_score = -1, 0.0
    for i, u in enumerate(doc.normalized()):
        if not u:
            continue
        words = set(_WORD_RE.findall(u))
        if not words:
            continue
        score = len(vis_words & words) / len(vis_words)
        if score > best_score + 1e-6 or (abs(score - best_score) <= 1e-6 and hint_index >= 0 and abs(i - hint_index) < abs(best - hint_index)):
            best, best_score = i, score
    return best if best_score >= 0.45 else -1


def count_occurrences(doc: DocUnits, selected_text: str) -> int:
    probe = _norm(selected_text)[:160]
    if not probe:
        return 0
    return sum(1 for u in doc.normalized() if probe in u)


def locate_by_hint(doc: DocUnits, selected_text: str, hint: str) -> int:
    """Among units containing the selection, pick the one sharing the most words with `hint`
    (the text the app shows around the selection)."""
    probe = _norm(selected_text)[:160]
    hint_words = set(_WORD_RE.findall(_norm(hint)))
    if not probe or len(hint_words) < 5:
        return -1
    best, best_score = -1, 0.0
    for i, u in enumerate(doc.normalized()):
        if probe not in u:
            continue
        words = set(_WORD_RE.findall(u))
        score = len(hint_words & words) / len(hint_words)
        if score > best_score:
            best, best_score = i, score
    return best if best_score >= 0.3 else -1


# ----------------------------------------------------------------------
# Windowing
# ----------------------------------------------------------------------


def _heading_path(doc: DocUnits, idx: int) -> str:
    chain: list[tuple[int, str]] = []
    cur_level = 99
    for i in range(min(idx, len(doc.units) - 1), -1, -1):
        lvl = doc.headings.get(i)
        if lvl and lvl < cur_level:
            chain.append((lvl, doc.units[i].lstrip("# ").strip()[:120]))
            cur_level = lvl
            if lvl == 1:
                break
    return " > ".join(t for _, t in reversed(chain))


def _full_doc_text(doc: DocUnits) -> str:
    if doc.kind == "paged":
        return "\n\n".join(f"[{lbl}]\n{u}" for lbl, u in zip(doc.labels, doc.units))
    if doc.kind == "sheet":
        out: list[str] = []
        cur = None
        for name, u in zip(doc.sheet_of, doc.units):
            if name != cur:
                out.append(f"[Sheet: {name}]")
                cur = name
            out.append(u)
        return "\n".join(out)
    sep = "\n" if doc.kind == "code" else "\n\n"
    return sep.join(doc.units)


def build_window(doc: DocUnits, idx: int, file_name: str = "") -> tuple[str, str, str]:
    """Return (context_text, scope_desc, location) around unit `idx` (-1 = unknown position)."""
    n = len(doc.units)
    total_tokens = est_tokens(_full_doc_text(doc)) if doc.total_chars() <= FULL_DOC_TOKENS * CHARS_PER_TOKEN * 2 else 10**9
    location = doc.labels[idx] if 0 <= idx < n else ""
    if doc.kind == "paged" and 0 <= idx < n:
        location = f"{doc.unit_name.lower()} {idx + 1} of {n}"

    fits_whole = total_tokens <= FULL_DOC_TOKENS and (doc.kind != "paged" or n <= PAGED_FULL_MAX)
    if fits_whole:
        return _full_doc_text(doc), f"entire file, {n} {doc.unit_name.lower()}(s)", location

    if idx < 0:
        # Unknown position: send the beginning, bounded
        if doc.kind == "paged":
            parts = [f"[{doc.labels[i]}]\n{_cap(doc.units[i], PAGE_TOKENS)}" for i in range(min(2, n))]
            return "\n\n".join(parts), f"first pages of {n} (selection not located)", ""
        return _cap(_full_doc_text(doc), FULL_DOC_TOKENS), "start of file (selection not located)", ""

    if doc.kind == "paged":
        lo, hi = max(0, idx - 1), min(n - 1, idx + 1)
        parts: list[str] = []
        if lo > 0:
            parts.append(f"[{doc.labels[0]} / title, excerpt]\n{_cap(doc.units[0], 150)}")
        for i in range(lo, hi + 1):
            tag = " (selection is on this " + doc.unit_name.lower() + ")" if i == idx else ""
            parts.append(f"[{doc.labels[i]}{tag}]\n{_cap(doc.units[i], PAGE_TOKENS)}")
        scope = f"{doc.unit_name.lower()}s {lo + 1}-{hi + 1} of {n}"
        return "\n\n".join(parts), scope, location

    if doc.kind == "code":
        head_end = min(CODE_HEAD_LINES, n)
        lo, hi = max(0, idx - CODE_SIDE_LINES), min(n, idx + CODE_SIDE_LINES + 1)
        parts = []
        if lo > head_end:
            parts.append("\n".join(f"{i + 1}: {doc.units[i]}" for i in range(head_end)))
            parts.append("…")
            start = lo
        else:
            start = 0
        parts.append("\n".join(f"{i + 1}: {doc.units[i]}" for i in range(start, hi)))
        return "\n".join(parts), f"lines {start + 1}-{hi} of {n} (plus file header)" if start else f"lines 1-{hi} of {n}", f"line {idx + 1}"

    if doc.kind == "sheet":
        sheet = doc.sheet_of[idx]
        same = [i for i in range(n) if doc.sheet_of[i] == sheet]
        pos = same.index(idx)
        window = same[max(0, pos - ROW_SIDE): pos + ROW_SIDE + 1]
        header = doc.header_of.get(sheet, "")
        rows = [doc.units[i] for i in window if doc.units[i] != header or i != same[0]]
        sheets = list(dict.fromkeys(doc.sheet_of))
        parts = [f"Workbook sheets: {', '.join(sheets)}", f"[Sheet: {sheet}] header: {header}"]
        parts.extend(rows)
        return "\n".join(parts), f"{len(window)} rows around the selection in sheet '{sheet}'", f"{doc.labels[idx]}"

    # Prose: grow outward from the paragraph until each side's budget is used
    budget = PROSE_SIDE_TOKENS * CHARS_PER_TOKEN
    lo, used = idx, 0
    while lo > 0 and used + len(doc.units[lo - 1]) <= budget:
        lo -= 1
        used += len(doc.units[lo])
    hi, used = idx, 0
    while hi < n - 1 and used + len(doc.units[hi + 1]) <= budget:
        hi += 1
        used += len(doc.units[hi])
    body = "\n\n".join(_cap(doc.units[i], SELECTION_TOKENS) for i in range(lo, hi + 1))
    path = _heading_path(doc, idx)
    text = (f"Section: {path}\n\n" if path else "") + body
    return text, f"paragraphs {lo + 1}-{hi + 1} of {n}", f"paragraph {idx + 1}" + (f" in \"{path}\"" if path else "")


def cap_selection(text: str) -> str:
    return _cap(text.strip(), SELECTION_TOKENS)
