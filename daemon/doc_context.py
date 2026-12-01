"""Blaze-fast open-window file resolution and Two-Tier (Immediate Slice + FTS5 Full-Doc) extractor."""

from __future__ import annotations

import csv
import glob
import io
import os
import re
import subprocess
import threading
import time
import xml.etree.ElementTree as ET
import zipfile
from collections import OrderedDict
from pathlib import Path
from typing import Any

from db import Database
from selection_context import (
    DocUnits,
    build_window,
    count_occurrences,
    load_doc_units,
    locate_by_hint,
    locate_selection,
    locate_visible,
    pdf_page_range_units,
)


READABLE_EXTS = {
    ".pdf",
    ".epub",
    ".rtf",
    ".ipynb",
    ".djvu",
    ".xlsx",
    ".xlsm",
    ".ods",
    ".csv",
    ".tsv",
    ".docx",
    ".odt",
    ".pptx",
    ".md",
    ".markdown",
    ".txt",
    ".rst",
    ".tex",
    ".py",
    ".js",
    ".jsx",
    ".ts",
    ".tsx",
    ".go",
    ".rs",
    ".c",
    ".cpp",
    ".h",
    ".hpp",
    ".java",
    ".kt",
    ".sh",
    ".json",
    ".yaml",
    ".yml",
    ".toml",
    ".xml",
    ".html",
    ".css",
    ".sql",
}

_IGNORE_PATH_PARTS = (
    "/.cache/",
    "/.local/share/Trash/",
    "/.local/share/gvfs-metadata/",
    "/.local/share/aishot/",
    "/.config/google-chrome/",
    "/.mozilla/",
    "/node_modules/",
    "/__pycache__/",
    "/.git/",
    "/usr/share/",
    "/usr/lib/",
)


def _is_readable_user_file(path_str: str) -> bool:
    if not path_str or not path_str.startswith("/"):
        return False
    if any(part in path_str for part in _IGNORE_PATH_PARTS):
        return False
    ext = Path(path_str).suffix.lower()
    if ext not in READABLE_EXTS:
        return False
    try:
        st = os.stat(path_str)
        # Skip huge (>80 MB) binaries/data files
        return os.path.isfile(path_str) and 0 < st.st_size <= 80 * 1024 * 1024
    except OSError:
        return False


def _child_pids(pid: int) -> list[int]:
    children: list[int] = []
    try:
        for ch_file in glob.glob(f"/proc/{pid}/task/*/children"):
            try:
                raw = Path(ch_file).read_text(encoding="utf-8", errors="ignore")
                for tok in raw.split():
                    if tok.isdigit():
                        children.append(int(tok))
            except OSError:
                pass
    except Exception:
        pass
    return children[:12]


def resolve_pid_open_files(pid: int, window_title: str = "") -> list[str]:
    """Resolve open readable document/code files for a window PID via /proc/<pid>/fd and cmdline."""
    if not pid or pid <= 1:
        return []

    found: list[str] = []
    seen: set[str] = set()

    def _add(p: str) -> None:
        try:
            real = os.path.realpath(p)
        except OSError:
            real = p
        if real not in seen and _is_readable_user_file(real):
            seen.add(real)
            found.append(real)

    pids_to_scan = [pid] + _child_pids(pid)
    for p_id in pids_to_scan:
        # 1. Open file descriptors (fastest & works for Papers/Evince/LibreOffice/editors)
        try:
            for fd_link in glob.glob(f"/proc/{p_id}/fd/*"):
                try:
                    tgt = os.readlink(fd_link)
                except OSError:
                    continue
                if tgt.startswith("/") and not tgt.startswith(("/dev/", "/proc/", "/sys/")):
                    _add(tgt)
        except Exception:
            pass

        # 2. Command-line file args resolved against process CWD
        try:
            cwd = os.readlink(f"/proc/{p_id}/cwd")
        except OSError:
            cwd = ""
        try:
            raw_cmd = Path(f"/proc/{p_id}/cmdline").read_bytes()
            args = [a.decode("utf-8", "ignore") for a in raw_cmd.split(b"\x00") if a]
            for arg in args[1:]:
                if arg.startswith("-"):
                    continue
                cand = arg[7:] if arg.startswith("file://") else arg
                if not cand.startswith("/") and cwd:
                    cand = os.path.join(cwd, cand)
                if Path(cand).suffix.lower() in READABLE_EXTS:
                    _add(cand)
        except OSError:
            pass

        # 3. For IDEs/editors where title starts with filename (e.g. "engine.py - aishot - Antigravity")
        if not found and window_title and cwd and os.path.isdir(cwd):
            first_seg = window_title.split(" - ")[0].split(" — ")[0].strip()
            if "." in first_seg and len(first_seg) <= 120:
                direct = os.path.join(cwd, first_seg)
                if _is_readable_user_file(direct):
                    _add(direct)

    # Sort matches whose basename appears in window_title to the front
    if window_title and len(found) > 1:
        t_low = window_title.lower()
        found.sort(key=lambda p: (Path(p).name.lower() not in t_low, Path(p).stem.lower() not in t_low))
    return found[:8]


_pdf_pages_cache: dict[tuple[str, int], int] = {}


def _viewer_current_page(pdf_path: str) -> int:
    """0-based page Papers/Evince last saved in GVFS metadata, read in-process (~0.1 ms), or -1."""
    try:
        from gi.repository import Gio

        info = Gio.File.new_for_path(pdf_path).query_info(
            "metadata::papers::page,metadata::evince::page", Gio.FileQueryInfoFlags.NONE, None
        )
        for attr in ("metadata::papers::page", "metadata::evince::page"):
            val = info.get_attribute_as_string(attr)
            if val and val.strip().isdigit():
                return int(val.strip())
    except Exception:
        pass
    try:
        p = subprocess.run(
            ["gio", "info", "-a", "metadata::papers::page,metadata::evince::page", pdf_path],
            capture_output=True, text=True, timeout=0.35,
        )
        m = re.search(r"metadata::(?:papers|evince)::page:\s*(\d+)", p.stdout)
        if m:
            return int(m.group(1))
    except Exception:
        pass
    return -1


def get_pdf_info(pdf_path: str) -> tuple[int, int]:
    """Return (current_page_1based, total_pages). Page count is cached per file version."""
    cur0 = _viewer_current_page(pdf_path)
    cur_page = cur0 + 1 if cur0 >= 0 else 1

    total_pages = 0
    try:
        key = (pdf_path, os.stat(pdf_path).st_mtime_ns)
    except OSError:
        key = (pdf_path, 0)
    if key in _pdf_pages_cache:
        total_pages = _pdf_pages_cache[key]
    else:
        try:
            p2 = subprocess.run(["pdfinfo", pdf_path], capture_output=True, text=True, timeout=0.35)
            m = re.search(r"^Pages:\s*(\d+)", p2.stdout, flags=re.MULTILINE)
            if m:
                total_pages = int(m.group(1))
                _pdf_pages_cache[key] = total_pages
        except Exception:
            pass

    if total_pages > 0:
        cur_page = min(cur_page, total_pages)
    return cur_page, total_pages


def _extract_pdf_pages(pdf_path: str, start_page: int, end_page: int, timeout: float = 0.8) -> str:
    try:
        proc = subprocess.run(
            ["pdftotext", "-f", str(start_page), "-l", str(end_page), pdf_path, "-"],
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return proc.stdout or ""
    except Exception:
        return ""


def _extract_pdf_all_pages(pdf_path: str) -> list[tuple[str, str]]:
    """Extract all pages split by form-feed for Tier-2 FTS5 indexing."""
    try:
        proc = subprocess.run(
            ["pdftotext", pdf_path, "-"],
            capture_output=True,
            text=True,
            timeout=12.0,
        )
        raw_pages = (proc.stdout or "").split("\x0c")
        chunks: list[tuple[str, str]] = []
        for idx, body in enumerate(raw_pages, start=1):
            cleaned = re.sub(r"\s+", " ", body).strip()
            if cleaned:
                chunks.append((f"Page {idx}", body.strip()))
        return chunks
    except Exception:
        return []


def _extract_xlsx_sheets(xlsx_path: str, max_rows_per_sheet: int = 80) -> list[tuple[str, str]]:
    """Fast zero-dependency .xlsx/.xlsm extractor via zipfile + ElementTree."""
    chunks: list[tuple[str, str]] = []
    try:
        with zipfile.ZipFile(xlsx_path, "r") as zf:
            shared: list[str] = []
            if "xl/sharedStrings.xml" in zf.namelist():
                root = ET.fromstring(zf.read("xl/sharedStrings.xml"))
                for si in root.iter():
                    if si.tag.endswith("}si") or si.tag == "si":
                        txt = "".join(t.text or "" for t in si.iter() if t.tag.endswith("}t") or t.tag == "t")
                        shared.append(txt)

            sheet_names: list[str] = []
            if "xl/workbook.xml" in zf.namelist():
                wb = ET.fromstring(zf.read("xl/workbook.xml"))
                for elem in wb.iter():
                    if elem.tag.endswith("}sheet") or elem.tag == "sheet":
                        sheet_names.append(elem.attrib.get("name", f"Sheet {len(sheet_names) + 1}"))

            sheet_files = sorted(
                n for n in zf.namelist() if re.match(r"xl/worksheets/sheet\d+\.xml$", n)
            )
            for idx, sfile in enumerate(sheet_files):
                sname = sheet_names[idx] if idx < len(sheet_names) else Path(sfile).stem
                sroot = ET.fromstring(zf.read(sfile))
                lines: list[str] = []
                for row_elem in sroot.iter():
                    if not (row_elem.tag.endswith("}row") or row_elem.tag == "row"):
                        continue
                    row_vals: list[str] = []
                    for cell in row_elem:
                        ctype = cell.attrib.get("t", "")
                        val = ""
                        for child in cell:
                            if child.tag.endswith("}v") or child.tag == "v":
                                raw_v = child.text or ""
                                if ctype == "s" and raw_v.isdigit():
                                    si_idx = int(raw_v)
                                    val = shared[si_idx] if 0 <= si_idx < len(shared) else raw_v
                                else:
                                    val = raw_v
                            elif child.tag.endswith("}is") or child.tag == "is":
                                val = "".join(t.text or "" for t in child.iter() if t.tag.endswith("}t") or t.tag == "t")
                        if val:
                            row_vals.append(val.strip())
                    if row_vals:
                        lines.append(" | ".join(row_vals))
                    if len(lines) >= max_rows_per_sheet:
                        break
                if lines:
                    chunks.append((f"Sheet: {sname}", "\n".join(lines)))
    except Exception:
        pass
    return chunks


def _extract_docx_or_odt(doc_path: str) -> list[tuple[str, str]]:
    """Fast zero-dependency .docx / .odt / .pptx text extractor."""
    ext = Path(doc_path).suffix.lower()
    chunks: list[tuple[str, str]] = []
    try:
        with zipfile.ZipFile(doc_path, "r") as zf:
            if ext == ".docx" and "word/document.xml" in zf.namelist():
                root = ET.fromstring(zf.read("word/document.xml"))
                paras = []
                for p in root.iter():
                    if p.tag.endswith("}p") or p.tag == "p":
                        txt = "".join(t.text or "" for t in p.iter() if t.tag.endswith("}t") or t.tag == "t")
                        if txt.strip():
                            paras.append(txt.strip())
                for i in range(0, len(paras), 25):
                    chunks.append((f"Section {i // 25 + 1}", "\n".join(paras[i : i + 25])))
            elif ext in (".odt", ".ods") and "content.xml" in zf.namelist():
                root = ET.fromstring(zf.read("content.xml"))
                paras = []
                for elem in root.iter():
                    if elem.tag.endswith("}p") or elem.tag.endswith("}h"):
                        txt = "".join(elem.itertext()).strip()
                        if txt:
                            paras.append(txt)
                for i in range(0, len(paras), 25):
                    chunks.append((f"Section {i // 25 + 1}", "\n".join(paras[i : i + 25])))
            elif ext == ".pptx":
                slides = sorted(n for n in zf.namelist() if re.match(r"ppt/slides/slide\d+\.xml$", n))
                for idx, sf in enumerate(slides, start=1):
                    root = ET.fromstring(zf.read(sf))
                    txt = " ".join(t.text.strip() for t in root.iter() if (t.tag.endswith("}t") or t.tag == "t") and t.text)
                    if txt.strip():
                        chunks.append((f"Slide {idx}", txt.strip()))
    except Exception:
        pass
    return chunks


def _extract_text_file_chunks(file_path: str) -> list[tuple[str, str]]:
    ext = Path(file_path).suffix.lower()
    try:
        raw = Path(file_path).read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return []
    if ext in (".csv", ".tsv"):
        delim = "\t" if ext == ".tsv" else ","
        rows = []
        try:
            for r in csv.reader(io.StringIO(raw[:200_000]), delimiter=delim):
                if r:
                    rows.append(" | ".join(r))
                if len(rows) >= 200:
                    break
            return [("Rows 1-" + str(len(rows)), "\n".join(rows))] if rows else []
        except Exception:
            pass

    lines = raw.splitlines()
    chunks: list[tuple[str, str]] = []
    step = 80
    for i in range(0, min(len(lines), 4000), step):
        block = "\n".join(lines[i : i + step]).strip()
        if block:
            chunks.append((f"Lines {i + 1}-{min(len(lines), i + step)}", block))
    return chunks


def extract_full_document_chunks(file_path: str) -> list[tuple[str, str]]:
    ext = Path(file_path).suffix.lower()
    if ext == ".pdf":
        return _extract_pdf_all_pages(file_path)
    if ext in (".epub", ".rtf", ".ipynb", ".djvu"):
        units = load_doc_units(file_path)
        if units is None:
            return []
        # Index in ~2 KB pieces so whole-book retrieval returns focused passages
        chunks: list[tuple[str, str]] = []
        for label, body in zip(units.labels, units.units):
            for k in range(0, len(body), 2000):
                chunks.append((label if k == 0 else f"{label} (cont.)", body[k:k + 2000]))
        return chunks
    if ext in (".xlsx", ".xlsm"):
        return _extract_xlsx_sheets(file_path, max_rows_per_sheet=250)
    if ext in (".docx", ".odt", ".ods", ".pptx"):
        return _extract_docx_or_odt(file_path)
    return _extract_text_file_chunks(file_path)


class DocumentContextManager:
    """Coordinates <100ms pre-warmed surrounding doc slices + async FTS5 deep indexing."""

    def __init__(self, db: Database) -> None:
        self.db = db
        self._lock = threading.Lock()
        self._slice_cache: OrderedDict[tuple[str, int, int], dict[str, Any]] = OrderedDict()
        self._pid_files_cache: dict[int, tuple[float, list[str]]] = {}
        self._indexing_inflight: set[str] = set()
        self._last_windows: list[dict[str, Any]] = []
        self._units_cache: OrderedDict[tuple[str, int], DocUnits] = OrderedDict()
        self._units_inflight: set[str] = set()

    def _get_files_for_window(self, win: dict[str, Any]) -> list[str]:
        pid = int(win.get("pid") or 0)
        title = win.get("title") or ""
        now = time.monotonic()
        with self._lock:
            cached = self._pid_files_cache.get(pid)
            if cached and (now - cached[0]) < 8.0:
                return cached[1]
        files = resolve_pid_open_files(pid, title)
        with self._lock:
            self._pid_files_cache[pid] = (now, files)
        return files

    def prewarm_from_windows(self, windows: list[dict[str, Any]]) -> None:
        """Called asynchronously the instant PrtScr opens ScreenshotUI."""
        with self._lock:
            self._last_windows = windows

        def _worker() -> None:
            try:
                # Resolve focused window first, then other visible windows
                ordered = sorted(windows, key=lambda w: (not w.get("focused"), w.get("minimized", False)))
                for w in ordered[:6]:
                    files = self._get_files_for_window(w)
                    if w.get("focused") and files:
                        self._extract_tier1_slice(files[0], window_title=w.get("title", ""), budget_s=0.6)
            except Exception:
                pass

        threading.Thread(target=_worker, daemon=True).start()

    def _extract_tier1_slice(
        self, file_path: str, *, window_title: str = "", budget_s: float = 0.09
    ) -> dict[str, Any] | None:
        if not file_path or not os.path.exists(file_path):
            return None
        try:
            mtime_ns = os.stat(file_path).st_mtime_ns
        except OSError:
            return None

        ext = Path(file_path).suffix.lower()
        cur_page = 1
        total_pages = 0
        if ext == ".pdf":
            cur_page, total_pages = get_pdf_info(file_path)

        cache_key = (file_path, mtime_ns, cur_page)
        with self._lock:
            cached = self._slice_cache.get(cache_key)
            if cached is not None:
                self._slice_cache.move_to_end(cache_key)
                return cached

        slice_text = ""
        unit_desc = ""

        if ext == ".pdf":
            start_p = max(1, cur_page - 2)
            end_p = min(total_pages, cur_page + 2) if total_pages > 0 else cur_page + 2
            raw = _extract_pdf_pages(file_path, start_p, end_p, timeout=max(0.15, budget_s))
            if raw.strip():
                pages = [re.sub(r"\s+", " ", p).strip() for p in raw.split("\x0c") if p.strip()]
                parts = []
                for offset, txt in enumerate(pages):
                    pno = start_p + offset
                    tag = " (CURRENT)" if pno == cur_page else ""
                    parts.append(f"[Page {pno}{tag}]: {txt[:2200]}")
                if start_p > 1:
                    p1 = _extract_pdf_pages(file_path, 1, 1, timeout=0.15)
                    if p1.strip():
                        parts.insert(0, f"[Page 1 / Title]: {re.sub(r'\\s+', ' ', p1).strip()[:900]}")
                slice_text = "\n\n".join(parts)[:7500]
                unit_desc = f"p.{cur_page}" + (f"/{total_pages}" if total_pages else "") + f" (±2p)"
        elif ext in (".xlsx", ".xlsm"):
            sheets = _extract_xlsx_sheets(file_path, max_rows_per_sheet=60)
            if sheets:
                slice_text = "\n\n".join(f"[{lbl}]\n{body[:2500]}" for lbl, body in sheets[:3])[:6500]
                unit_desc = f"{len(sheets)} sheet(s)"
        elif ext in (".docx", ".odt", ".ods", ".pptx"):
            secs = _extract_docx_or_odt(file_path)
            if secs:
                slice_text = "\n\n".join(f"[{lbl}]\n{body[:2000]}" for lbl, body in secs[:3])[:6500]
                unit_desc = f"{len(secs)} section(s)"
        else:
            chunks = _extract_text_file_chunks(file_path)
            if chunks:
                slice_text = "\n\n".join(f"[{lbl}]\n{body}" for lbl, body in chunks[:2])[:6500]
                unit_desc = chunks[0][0]

        result = {
            "file_path": file_path,
            "file_name": Path(file_path).name,
            "ext": ext,
            "cur_page": cur_page,
            "total_pages": total_pages,
            "unit_desc": unit_desc,
            "slice_text": slice_text,
        }
        with self._lock:
            self._slice_cache[cache_key] = result
            while len(self._slice_cache) > 24:
                self._slice_cache.popitem(last=False)
        return result

    def index_files_async(self, file_paths: list[str]) -> None:
        """Tier-2: Background full-file extraction into SQLite FTS5 for deep cross-questions."""
        def _worker() -> None:
            for fp in file_paths:
                if not fp or not os.path.exists(fp):
                    continue
                try:
                    mtime_ns = os.stat(fp).st_mtime_ns
                except OSError:
                    continue
                if self.db.is_doc_indexed(fp, mtime_ns):
                    continue
                with self._lock:
                    if fp in self._indexing_inflight:
                        continue
                    self._indexing_inflight.add(fp)
                try:
                    chunks = extract_full_document_chunks(fp)
                    if chunks:
                        self.db.replace_doc_chunks(fp, mtime_ns, chunks)
                except Exception:
                    pass
                finally:
                    with self._lock:
                        self._indexing_inflight.discard(fp)

        threading.Thread(target=_worker, daemon=True).start()

    def build_capture_context(
        self, selection: dict[str, Any], deadline_ms: int = 100
    ) -> dict[str, Any]:
        """Gather open windows/tabs + Tier-1 surrounding doc slice strictly within deadline."""
        t0 = time.monotonic()
        windows = selection.get("windows") or self._last_windows or []
        click_x = int(selection.get("click_x", selection.get("x", 0)))
        click_y = int(selection.get("click_y", selection.get("y", 0)))
        target_pid = int(selection.get("target_pid") or 0)

        target_win: dict[str, Any] | None = None
        if target_pid:
            target_win = next((w for w in windows if int(w.get("pid") or 0) == target_pid), None)
        if target_win is None:
            # Find topmost non-minimized window containing click point
            for w in windows:
                if w.get("minimized"):
                    continue
                r = w.get("rect") or {}
                if r and r.get("x", 0) <= click_x <= r.get("x", 0) + r.get("w", 0) and r.get("y", 0) <= click_y <= r.get("y", 0) + r.get("h", 0):
                    target_win = w
                    break
        if target_win is None:
            target_win = next((w for w in windows if w.get("focused")), windows[0] if windows else None)

        open_files_all: list[str] = []
        windows_summary: list[dict[str, Any]] = []
        for w in windows[:15]:
            files = self._get_files_for_window(w)
            for fp in files:
                if fp not in open_files_all:
                    open_files_all.append(fp)
            windows_summary.append(
                {
                    "title": w.get("title", ""),
                    "app": w.get("wm_class") or w.get("gtk_app_id") or "",
                    "focused": bool(w.get("focused")),
                    "is_target": bool(target_win and w.get("id") == target_win.get("id")),
                    "files": files[:3],
                }
            )

        primary_doc: dict[str, Any] | None = None
        if target_win:
            t_files = self._get_files_for_window(target_win)
            if t_files:
                rem = max(0.03, (deadline_ms / 1000.0) - (time.monotonic() - t0))
                primary_doc = self._extract_tier1_slice(
                    t_files[0], window_title=target_win.get("title", ""), budget_s=rem
                )

        # Schedule Tier-2 full-document indexing across ALL open files for deep cross-questions
        if open_files_all:
            self.index_files_async(open_files_all[:10])

        return {
            "active_app": (target_win.get("wm_class") or target_win.get("title") or "") if target_win else "",
            "active_window_title": target_win.get("title", "") if target_win else "",
            "windows": windows_summary,
            "open_files": open_files_all,
            "primary_doc": primary_doc,
        }

    # ------------------------------------------------------------------
    # Highlighted-text support: cached unit splits + bounded windowing
    # ------------------------------------------------------------------

    def _units_cached(self, file_path: str) -> DocUnits | None:
        try:
            mtime_ns = os.stat(file_path).st_mtime_ns
        except OSError:
            return None
        with self._lock:
            hit = self._units_cache.get((file_path, mtime_ns))
            if hit is not None:
                self._units_cache.move_to_end((file_path, mtime_ns))
            return hit

    def _load_units(self, file_path: str) -> DocUnits | None:
        cached = self._units_cached(file_path)
        if cached is not None:
            return cached
        try:
            mtime_ns = os.stat(file_path).st_mtime_ns
        except OSError:
            return None
        units = load_doc_units(file_path)
        if units is not None:
            with self._lock:
                self._units_cache[(file_path, mtime_ns)] = units
                while len(self._units_cache) > 8:
                    self._units_cache.popitem(last=False)
        return units

    def prewarm_units_async(self, file_path: str) -> None:
        """Extract and split the focused window's file ahead of time so selection lookups take milliseconds."""
        if not file_path or self._units_cached(file_path) is not None:
            return
        with self._lock:
            if file_path in self._units_inflight:
                return
            self._units_inflight.add(file_path)

        def _worker() -> None:
            try:
                self._load_units(file_path)
            except Exception:
                pass
            finally:
                with self._lock:
                    self._units_inflight.discard(file_path)

        threading.Thread(target=_worker, daemon=True).start()

    def prewarm_for_window(self, win: dict[str, Any]) -> None:
        files = self._get_files_for_window(win)
        if files:
            self.prewarm_units_async(files[0])
            # Also cache the current-page slice so quick-ask suggestions are instant
            path, title = files[0], win.get("title", "")
            threading.Thread(
                target=lambda: self._extract_tier1_slice(path, window_title=title, budget_s=0.6),
                daemon=True,
            ).start()

    def build_selection_context(
        self,
        selected_text: str,
        win: dict[str, Any] | None,
        *,
        deadline_ms: int = 350,
        hint_text: Any = None,
    ) -> dict[str, Any]:
        """Find the open file behind the selection's window and cut a bounded context window around it."""
        t0 = time.monotonic()
        win = win or {}
        out: dict[str, Any] = {
            "app": win.get("wm_class") or win.get("gtk_app_id") or "",
            "window_title": win.get("title", ""),
            "file_path": "",
            "file_name": "",
            "location": "",
            "scope_desc": "",
            "text": "",
        }
        files = self._get_files_for_window(win) if win.get("pid") else []
        if not files:
            return out
        path = files[0]
        out["file_path"] = path
        out["file_name"] = Path(path).name

        units = self._units_cached(path)
        is_pdf = Path(path).suffix.lower() == ".pdf"
        if units is None and not is_pdf:
            # Not prewarmed: give full extraction a short budget (office/text files parse in <100 ms)
            box: dict[str, Any] = {}
            th = threading.Thread(target=lambda: box.setdefault("u", self._load_units(path)), daemon=True)
            th.start()
            th.join(timeout=max(0.05, deadline_ms / 1000.0 - (time.monotonic() - t0)))
            units = box.get("u")

        if units is not None:
            idx = locate_selection(units, selected_text)
            # Short selections often repeat (e.g. a term in the table of contents and the body).
            # The app's on-screen text around the selection pins down which occurrence it was.
            if idx >= 0 and hint_text is not None and count_occurrences(units, selected_text) > 1:
                hint = hint_text()
                if hint:
                    hinted = locate_by_hint(units, selected_text, hint)
                    if hinted >= 0:
                        idx = hinted
            text, scope, location = build_window(units, idx, out["file_name"])
            out.update(text=text, scope_desc=scope, location=location)
            return out

        if is_pdf:
            # Not prewarmed yet: read just the viewer's current page ±1 now (~150 ms; a full
            # pdftotext of a big PDF takes 1+ s), and extract the whole file afterwards so the
            # next selection in this file is located exactly.
            cur, total = get_pdf_info(path)
            lo = max(1, cur - 1)
            hi = min(total, cur + 1) if total else cur + 1
            pages = pdf_page_range_units(path, lo, hi, timeout=0.4)
            self.prewarm_units_async(path)
            if pages:
                part = DocUnits("paged", pages, [f"Page {lo + i}" for i in range(len(pages))], unit_name="Page")
                idx = locate_selection(part, selected_text, hint_index=cur - lo)
                parts = []
                for i, body in enumerate(pages):
                    tag = " (selection is on this page)" if i == idx else ""
                    parts.append(f"[Page {lo + i}{tag}]\n{body[:8000]}")
                out.update(
                    text="\n\n".join(parts),
                    scope_desc=f"pages {lo}-{lo + len(pages) - 1}" + (f" of {total}" if total else ""),
                    location=f"page {lo + idx} of {total}" if idx >= 0 and total else "",
                )
        return out

    def build_quick_context(
        self,
        win: dict[str, Any],
        *,
        visible_text: Any = None,
        deadline_ms: int = 250,
    ) -> dict[str, Any]:
        """Where the user is in the focused window's file right now, for quick-ask.

        Position comes from the on-screen text (accessibility) matched against the cached file,
        falling back to the viewer's saved page. Small files are sent whole, large ones as the
        current page/slide/section ±1. Also schedules full-text indexing for whole-file questions.
        """
        t0 = time.monotonic()
        out: dict[str, Any] = {"file_path": "", "file_name": "", "location": "", "scope_desc": "", "text": "", "section": ""}
        files = self._get_files_for_window(win) if win.get("pid") else []
        if not files:
            return out
        path = files[0]
        out.update(file_path=path, file_name=Path(path).name)
        self.index_files_async([path])

        units = self._units_cached(path)
        if units is None:
            fut_box: dict[str, Any] = {}
            th = threading.Thread(target=lambda: fut_box.setdefault("u", self._load_units(path)), daemon=True)
            th.start()
            th.join(timeout=max(0.02, deadline_ms / 1000.0 - (time.monotonic() - t0)))
            units = fut_box.get("u")

        is_pdf = Path(path).suffix.lower() == ".pdf"
        hint = -1
        if is_pdf:
            cur, _total = get_pdf_info(path)
            hint = cur - 1

        if units is not None:
            vis = visible_text() if callable(visible_text) else (visible_text or "")
            idx = locate_visible(units, vis, hint_index=hint) if vis else -1
            source = "on-screen text"
            if idx < 0 and hint >= 0 and units.kind == "paged":
                idx, source = min(hint, len(units.units) - 1), "viewer's saved page"
            text, scope, location = build_window(units, idx, out["file_name"])
            out.update(text=text, scope_desc=scope, location=location, position_source=source if idx >= 0 else "")
            if idx >= 0 and units.kind == "paged":
                out["section"] = units.units[idx][:300]
            return out

        # Cold big PDF: page-range read now; whole-file units finish in the background
        if is_pdf:
            sl = self._extract_tier1_slice(path, window_title=win.get("title", ""), budget_s=0.4)
            if sl:
                cur, total = sl.get("cur_page") or 1, sl.get("total_pages") or 0
                out.update(
                    text=sl.get("slice_text", ""),
                    scope_desc=sl.get("unit_desc", ""),
                    location=f"page {cur}" + (f" of {total}" if total else ""),
                    position_source="viewer's saved page",
                )
                m = re.search(r"\[Page %d \(CURRENT\)\]: (.*)" % cur, sl.get("slice_text", ""))
                out["section"] = m.group(1)[:300] if m else ""
            self.prewarm_units_async(path)
        return out

    def query_deep_context(
        self, query_text: str, open_files: list[str] | None = None, limit: int = 5
    ) -> list[dict[str, str]]:
        """Query Tier-2 FTS5 index across open documents for deep cross-questioning (<3ms)."""
        if not query_text.strip():
            return []
        return self.db.search_doc_chunks(query_text, file_paths=open_files or None, limit=limit)
