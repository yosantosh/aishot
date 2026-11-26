"""Incremental GTK4 Markdown, Pygments code block, table, and inline image/SVG renderer."""

from __future__ import annotations

import base64
import html
import os
import re
import threading
import urllib.request
from typing import Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Pango", "1.0")
try:
    gi.require_version("Rsvg", "2.0")
    from gi.repository import Rsvg

    _HAS_RSVG = True
except Exception:  # pragma: no cover
    Rsvg = None
    _HAS_RSVG = False

from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango

try:
    from pygments import lexers
    from pygments.token import Token

    _HAS_PYGMENTS = True
except Exception:  # pragma: no cover
    _HAS_PYGMENTS = False


_TOKEN_COLORS = {
    Token.Keyword: "#ff7b72",
    Token.Keyword.Constant: "#79c0ff",
    Token.Name.Function: "#d2a8ff",
    Token.Name.Class: "#ffa657",
    Token.Name.Builtin: "#79c0ff",
    Token.String: "#a5d6ff",
    Token.Number: "#79c0ff",
    Token.Comment: "#8b949e",
    Token.Operator: "#ff7b72",
} if _HAS_PYGMENTS else {}


def _copy_text_to_clipboard(text: str) -> None:
    display = Gdk.Display.get_default()
    if display:
        display.get_clipboard().set(text)


def _inline_to_pango(text: str) -> str:
    """Convert inline markdown (links, bold, italic, code, strike) to safe Pango markup."""
    # Protect inline code spans first
    code_spans: list[str] = []

    def _stash_code(m: re.Match[str]) -> str:
        idx = len(code_spans)
        code_spans.append(f"<tt><b>{html.escape(m.group(1))}</b></tt>")
        return f"\x00CODE{idx}\x00"

    text = re.sub(r"`([^`\n]+)`", _stash_code, text)

    # Protect markdown links [label](url)
    links: list[str] = []

    def _stash_link(m: re.Match[str]) -> str:
        idx = len(links)
        label = html.escape(m.group(1))
        url = html.escape(m.group(2), quote=True)
        links.append(f'<a href="{url}">{label}</a>')
        return f"\x00LINK{idx}\x00"

    text = re.sub(r"\[([^\]]+)\]\((https?://[^)\s]+)\)", _stash_link, text)

    # Escape remaining HTML chars
    escaped = html.escape(text)

    # Bold + italic
    escaped = re.sub(r"\*\*\*(.+?)\*\*\*", r"<b><i>\1</i></b>", escaped)
    escaped = re.sub(r"\*\*(.+?)\*\*", r"<b>\1</b>", escaped)
    escaped = re.sub(r"__(.+?)__", r"<b>\1</b>", escaped)
    escaped = re.sub(r"(?<!\w)\*(?!\s)(.+?)(?<!\s)\*(?!\w)", r"<i>\1</i>", escaped)
    escaped = re.sub(r"~~(.+?)~~", r"<s>\1</s>", escaped)

    # Restore stashed spans
    for idx, val in enumerate(links):
        escaped = escaped.replace(f"\x00LINK{idx}\x00", val)
    for idx, val in enumerate(code_spans):
        escaped = escaped.replace(f"\x00CODE{idx}\x00", val)

    return escaped


def _parse_blocks(md_text: str) -> list[dict[str, Any]]:
    """Split markdown into logical blocks (headings, code/svg fences, images, tables, paragraphs)."""
    lines = md_text.splitlines()
    blocks: list[dict[str, Any]] = []
    i = 0
    n = len(lines)

    while i < n:
        line = lines[i]
        stripped = line.strip()

        if not stripped:
            i += 1
            continue

        # Code fence (or inline SVG fence)
        fence_m = re.match(r"^```([^\s`]*)\s*$", stripped)
        if fence_m:
            lang = fence_m.group(1).lower()
            i += 1
            code_lines: list[str] = []
            while i < n and not lines[i].strip().startswith("```"):
                code_lines.append(lines[i])
                i += 1
            if i < n:
                i += 1
            code_body = "\n".join(code_lines)
            if lang == "svg" or (not lang and code_body.lstrip().startswith("<svg")):
                blocks.append({"type": "svg", "svg": code_body})
            else:
                blocks.append({"type": "code", "lang": lang, "code": code_body})
            continue

        # Standalone raw <svg>...</svg>
        if stripped.startswith("<svg"):
            svg_lines = [line]
            while i + 1 < n and "</svg>" not in lines[i]:
                i += 1
                svg_lines.append(lines[i])
            i += 1
            blocks.append({"type": "svg", "svg": "\n".join(svg_lines)})
            continue

        # Standalone markdown image ![alt](src)
        img_m = re.match(r"^!\[([^\]]*)\]\(([^)]+)\)\s*$", stripped)
        if img_m:
            blocks.append({"type": "image", "alt": img_m.group(1), "src": img_m.group(2).strip()})
            i += 1
            continue

        # Heading
        head_m = re.match(r"^(#{1,4})\s+(.+)$", stripped)
        if head_m:
            blocks.append({"type": "heading", "level": len(head_m.group(1)), "text": head_m.group(2)})
            i += 1
            continue

        # Horizontal rule
        if re.match(r"^([-*_])\1{2,}$", stripped):
            blocks.append({"type": "hr"})
            i += 1
            continue

        # Table (| a | b |)
        if "|" in stripped and i + 1 < n and re.match(r"^\s*\|?[\s:|-]+\|[\s:|-]*$", lines[i + 1]):
            table_lines = [stripped]
            i += 2  # skip separator row
            while i < n and "|" in lines[i]:
                table_lines.append(lines[i].strip())
                i += 1
            rows = [
                [c.strip() for c in row.strip("|").split("|")]
                for row in table_lines
            ]
            blocks.append({"type": "table", "rows": rows})
            continue

        # Blockquote
        if stripped.startswith(">"):
            q_lines = []
            while i < n and lines[i].strip().startswith(">"):
                q_lines.append(lines[i].strip().lstrip(">").strip())
                i += 1
            blocks.append({"type": "quote", "text": "\n".join(q_lines)})
            continue

        # List block (bullets / numbered)
        if re.match(r"^([-*+]|\d+[.)])\s+", stripped):
            list_items = []
            while i < n:
                cur = lines[i].strip()
                m_b = re.match(r"^[-*+]\s+(.+)$", cur)
                m_n = re.match(r"^(\d+[.)])\s+(.+)$", cur)
                if m_b:
                    list_items.append(f"• {m_b.group(1)}")
                elif m_n:
                    list_items.append(f"{m_n.group(1)} {m_n.group(2)}")
                elif not cur:
                    break
                elif list_items:
                    list_items[-1] += " " + cur
                else:
                    break
                i += 1
            blocks.append({"type": "paragraph", "text": "\n".join(list_items)})
            continue

        # Paragraph
        para_lines = [line]
        i += 1
        while i < n:
            nxt = lines[i].strip()
            if (
                not nxt
                or nxt.startswith("```")
                or nxt.startswith("#")
                or nxt.startswith(">")
                or nxt.startswith("<svg")
                or re.match(r"^([-*+]|\d+[.)])\s+", nxt)
                or re.match(r"^!\[([^\]]*)\]\(([^)]+)\)\s*$", nxt)
            ):
                break
            para_lines.append(lines[i])
            i += 1
        blocks.append({"type": "paragraph", "text": "\n".join(para_lines)})

    return blocks


def _make_label(markup: str, css_classes: list[str]) -> Gtk.Label:
    lbl = Gtk.Label()
    lbl.set_wrap(True)
    lbl.set_wrap_mode(Pango.WrapMode.WORD_CHAR)
    lbl.set_xalign(0.0)
    lbl.set_selectable(True)
    lbl.set_use_markup(True)
    try:
        lbl.set_markup(markup)
    except Exception:
        lbl.set_text(re.sub(r"<[^>]+>", "", markup))
    for cls in css_classes:
        lbl.add_css_class(cls)
    return lbl


def _make_code_card(lang: str, code: str) -> Gtk.Widget:
    card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
    card.add_css_class("aishot-code-card")

    header = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
    header.add_css_class("aishot-code-header")
    lang_lbl = Gtk.Label(label=lang or "code", xalign=0.0, hexpand=True)
    copy_btn = Gtk.Button(label="Copy")
    copy_btn.add_css_class("flat")
    copy_btn.add_css_class("aishot-chip")

    def _on_copy(_btn: Gtk.Button) -> None:
        _copy_text_to_clipboard(code)
        copy_btn.set_label("Copied")
        GLib.timeout_add(1200, lambda: (copy_btn.set_label("Copy"), False)[1])

    copy_btn.connect("clicked", _on_copy)
    header.append(lang_lbl)
    header.append(copy_btn)
    card.append(header)

    tv = Gtk.TextView()
    tv.set_editable(False)
    tv.set_cursor_visible(False)
    tv.set_monospace(True)
    tv.set_wrap_mode(Gtk.WrapMode.WORD_CHAR)
    tv.add_css_class("aishot-code-view")

    buf = tv.get_buffer()
    if _HAS_PYGMENTS:
        try:
            lexer = lexers.get_lexer_by_name(lang) if lang else lexers.guess_lexer(code)
        except Exception:
            lexer = lexers.TextLexer()

        tag_cache: dict[str, Gtk.TextTag] = {}
        for tok, val in lexer.get_tokens(code):
            color = None
            cur = tok
            while cur:
                if cur in _TOKEN_COLORS:
                    color = _TOKEN_COLORS[cur]
                    break
                cur = cur.parent
            end_iter = buf.get_end_iter()
            if color:
                tag = tag_cache.get(color)
                if tag is None:
                    tag = buf.create_tag(f"c_{color}", foreground=color)
                    tag_cache[color] = tag
                buf.insert_with_tags(end_iter, val, tag)
            else:
                buf.insert(end_iter, val)
    else:
        buf.set_text(code)

    scroller = Gtk.ScrolledWindow()
    scroller.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
    scroller.set_child(tv)
    card.append(scroller)
    return card


def _make_svg_widget(svg_data: str) -> Gtk.Widget:
    if _HAS_RSVG and Rsvg is not None:
        try:
            import cairo

            handle = Rsvg.Handle.new_from_data(svg_data.encode("utf-8"))
            has_size, width, height = handle.get_intrinsic_size_in_pixels()
            if not has_size or width <= 0 or height <= 0:
                width, height = 420.0, 240.0
            iw = max(1, min(1024, int(round(width))))
            ih = max(1, min(1024, int(round(height))))
            surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, iw, ih)
            ctx = cairo.Context(surf)
            viewport = Rsvg.Rectangle()
            viewport.x = 0.0
            viewport.y = 0.0
            viewport.width = float(iw)
            viewport.height = float(ih)
            handle.render_document(ctx, viewport)
            surf.flush()
            tex = Gdk.MemoryTexture.new(
                iw,
                ih,
                Gdk.MemoryFormat.B8G8R8A8_PREMULTIPLIED,
                GLib.Bytes.new(bytes(surf.get_data())),
                surf.get_stride(),
            )
            pic = Gtk.Picture.new_for_paintable(tex)
            pic.set_content_fit(Gtk.ContentFit.CONTAIN)
            pic.set_size_request(-1, min(320, max(120, ih)))
            frame = Gtk.Frame()
            frame.add_css_class("aishot-thumb-frame")
            frame.set_child(pic)
            return frame
        except Exception:
            pass
    return _make_code_card("svg", svg_data)


def _make_image_widget(src: str, alt: str) -> Gtk.Widget:
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    pic = Gtk.Picture()
    pic.set_content_fit(Gtk.ContentFit.CONTAIN)
    pic.set_size_request(-1, 220)
    frame = Gtk.Frame()
    frame.add_css_class("aishot-thumb-frame")
    frame.set_child(pic)
    box.append(frame)

    if alt:
        cap = Gtk.Label(label=alt, xalign=0.0, wrap=True)
        cap.add_css_class("dim-label")
        box.append(cap)

    if src.startswith("data:image/") and ";base64," in src:
        try:
            b64 = src.split(";base64,", 1)[1]
            raw = base64.b64decode(b64)
            loader = GdkPixbuf.PixbufLoader()
            loader.write(raw)
            loader.close()
            pb = loader.get_pixbuf()
            if pb:
                pic.set_paintable(Gdk.Texture.new_for_pixbuf(pb))
                return box
        except Exception:
            pass
    elif os.path.exists(src):
        try:
            pic.set_filename(src)
            return box
        except Exception:
            pass
    elif src.startswith("http://") or src.startswith("https://"):
        def _fetch() -> None:
            try:
                req = urllib.request.Request(src, headers={"User-Agent": "AIShot/1.0"})
                with urllib.request.urlopen(req, timeout=8.0) as r:
                    raw = r.read(6 * 1024 * 1024)
                loader = GdkPixbuf.PixbufLoader()
                loader.write(raw)
                loader.close()
                pb = loader.get_pixbuf()
                if pb:
                    tex = Gdk.Texture.new_for_pixbuf(pb)
                    GLib.idle_add(lambda: (pic.set_paintable(tex), False)[1])
            except Exception:
                pass

        threading.Thread(target=_fetch, daemon=True).start()
        return box

    return _make_label(_inline_to_pango(f"[{alt or 'Image'}]({src})"), ["aishot-body"])


def _make_table_widget(rows: list[list[str]]) -> Gtk.Widget:
    grid = Gtk.Grid()
    grid.add_css_class("aishot-table")
    grid.set_column_homogeneous(False)
    for r_idx, row in enumerate(rows):
        for c_idx, cell in enumerate(row):
            lbl = _make_label(
                _inline_to_pango(cell),
                ["aishot-table-head"] if r_idx == 0 else ["aishot-table-cell"],
            )
            lbl.set_hexpand(True)
            grid.attach(lbl, c_idx, r_idx, 1, 1)
    scroller = Gtk.ScrolledWindow()
    scroller.set_policy(Gtk.PolicyType.AUTOMATIC, Gtk.PolicyType.NEVER)
    scroller.set_child(grid)
    return scroller


class MarkdownBox(Gtk.Box):
    """Reusable GTK4 container rendering rich Markdown + SVG/images cleanly."""

    def __init__(self) -> None:
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self._last_rendered = ""

    def set_markdown(self, md_text: str) -> None:
        if md_text == self._last_rendered:
            return
        self._last_rendered = md_text

        child = self.get_first_child()
        while child is not None:
            nxt = child.get_next_sibling()
            self.remove(child)
            child = nxt

        if not md_text.strip():
            return

        for blk in _parse_blocks(md_text):
            btype = blk["type"]
            if btype == "heading":
                lvl = min(3, blk["level"])
                self.append(_make_label(_inline_to_pango(blk["text"]), [f"aishot-h{lvl}"]))
            elif btype == "code":
                self.append(_make_code_card(blk["lang"], blk["code"]))
            elif btype == "svg":
                self.append(_make_svg_widget(blk["svg"]))
            elif btype == "image":
                self.append(_make_image_widget(blk["src"], blk["alt"]))
            elif btype == "table":
                self.append(_make_table_widget(blk["rows"]))
            elif btype == "quote":
                self.append(_make_label(_inline_to_pango(blk["text"]), ["aishot-body", "aishot-quote"]))
            elif btype == "hr":
                self.append(Gtk.Separator(orientation=Gtk.Orientation.HORIZONTAL))
            else:
                self.append(_make_label(_inline_to_pango(blk["text"]), ["aishot-body"]))
