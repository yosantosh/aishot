"""Find the email a selection came from in the mail client's local storage (read-only).

Supported stores:
- Mailspring: SQLite `edgehill.db` (MessageBody HTML + ThreadSearch FTS5), opened read-only.
- Thunderbird: mbox files under the profile's Mail/ImapMail folders (newest messages scanned first).
- Evolution / Geary / any Maildir: one-message-per-file folders.
"""

from __future__ import annotations

import email
import email.policy
import html
import os
import re
import sqlite3
import threading
import time
from email.message import Message
from pathlib import Path
from typing import Any

MAX_BODY_CHARS = 24000
SIDE_CHARS = 6000
MBOX_TAIL_BYTES = 24 * 1024 * 1024
MAILDIR_MAX_FILES = 4000

MAIL_APPS = {
    "mailspring": ("mailspring",),
    "thunderbird": ("thunderbird", "org.mozilla.thunderbird", "betterbird", "eu.betterbird.betterbird"),
    "evolution": ("evolution", "org.gnome.evolution"),
    "geary": ("geary", "org.gnome.geary"),
}


def mail_app_for(win: dict[str, Any] | None) -> str:
    if not win:
        return ""
    hay = f"{win.get('wm_class', '')} {win.get('gtk_app_id', '')}".lower()
    for app, keys in MAIL_APPS.items():
        if any(k in hay for k in keys):
            return app
    return ""


def html_to_text(raw: str) -> str:
    raw = re.sub(r"(?is)<(script|style|head)\b.*?</\1>", " ", raw)
    raw = re.sub(r"(?i)<br\s*/?>|</(p|div|tr|li|h[1-6]|blockquote)>", "\n", raw)
    raw = re.sub(r"(?s)<[^>]+>", " ", raw)
    raw = html.unescape(raw)
    raw = re.sub(r"[ \t\u00a0]+", " ", raw)
    return re.sub(r"\n\s*\n\s*\n+", "\n\n", raw).strip()


def _norm(text: str) -> str:
    text = text.replace("\u2019", "'").replace("\u2018", "'").replace("\u201c", '"').replace("\u201d", '"')
    return re.sub(r"\s+", " ", text).strip().lower()


def _fts_query(selected: str) -> str:
    words = re.findall(r"[\w']{3,}", selected)[:12]
    return " ".join('"' + w.replace('"', "") + '"' for w in words)


def _fts_phrase(selected: str) -> str:
    words = re.findall(r"[\w']+", selected)[:16]
    return '"' + " ".join(w.replace('"', "") for w in words) + '"' if len(words) >= 2 else ""


def window_around(body: str, selected: str) -> str:
    if len(body) <= MAX_BODY_CHARS:
        return body
    idx = _norm(body).find(_norm(selected)[:80])
    if idx < 0:
        return body[:MAX_BODY_CHARS] + " …"
    start = max(0, idx - SIDE_CHARS)
    end = min(len(body), idx + len(selected) + SIDE_CHARS)
    return ("… " if start else "") + body[start:end] + (" …" if end < len(body) else "")


def _message_text(msg: Message) -> str:
    plain, rich = "", ""
    parts = msg.walk() if msg.is_multipart() else [msg]
    for part in parts:
        ctype = part.get_content_type()
        if part.get_content_disposition() == "attachment" or ctype not in ("text/plain", "text/html"):
            continue
        try:
            txt = part.get_content()
        except Exception:
            payload = part.get_payload(decode=True) or b""
            txt = payload.decode(part.get_content_charset() or "utf-8", "ignore")
        if ctype == "text/plain" and not plain:
            plain = txt
        elif ctype == "text/html" and not rich:
            rich = txt
    return (plain or html_to_text(rich)).strip()


def _headers(msg: Message) -> dict[str, str]:
    return {k: str(msg.get(k, "") or "")[:300] for k in ("subject", "from", "to", "date")}


class MailContextFinder:
    """Locates the email containing a selection. All access is read-only; nothing is copied to disk."""

    def __init__(self, home: str | Path | None = None) -> None:
        self.home = Path(home or os.path.expanduser("~"))
        self._lock = threading.Lock()
        self._maildir_index: dict[str, tuple[float, list[Path]]] = {}

    # ------------------------------------------------------------------
    # Store discovery
    # ------------------------------------------------------------------

    def mailspring_dbs(self) -> list[Path]:
        cands = [
            self.home / "snap/mailspring/common/edgehill.db",
            self.home / ".config/Mailspring/edgehill.db",
            self.home / ".var/app/com.getmailspring.Mailspring/config/Mailspring/edgehill.db",
        ]
        return [p for p in cands if p.is_file()]

    def thunderbird_mboxes(self) -> list[Path]:
        roots = [
            self.home / ".thunderbird",
            self.home / "snap/thunderbird/common/.thunderbird",
            self.home / ".var/app/org.mozilla.Thunderbird/.thunderbird",
            self.home / ".var/app/net.thunderbird.Thunderbird/.thunderbird",
        ]
        boxes: list[Path] = []
        for root in roots:
            if not root.is_dir():
                continue
            for mail_dir in ("Mail", "ImapMail"):
                for p in root.glob(f"*/{mail_dir}/**/*"):
                    if p.is_file() and not p.suffix and p.stat().st_size > 0 and not p.name.startswith("."):
                        boxes.append(p)
        boxes.sort(key=lambda p: p.stat().st_mtime, reverse=True)
        return boxes[:40]

    def maildirs(self) -> list[Path]:
        roots = [
            self.home / ".local/share/evolution/mail",
            self.home / ".local/share/geary",
            self.home / ".var/app/org.gnome.Evolution/data/evolution/mail",
            self.home / "Maildir",
        ]
        dirs: list[Path] = []
        for root in roots:
            if root.is_dir():
                for cur in root.glob("**/cur"):
                    dirs.append(cur)
                for new in root.glob("**/new"):
                    dirs.append(new)
        return dirs

    def has_any_store(self) -> bool:
        return bool(self.mailspring_dbs() or self.thunderbird_mboxes() or self.maildirs())

    # ------------------------------------------------------------------
    # Lookup
    # ------------------------------------------------------------------

    def find(self, selected: str, app: str = "", deadline_s: float = 0.4) -> dict[str, Any] | None:
        """Return {subject, from, to, date, body, source} for the email containing `selected`."""
        sel = selected.strip()
        if len(sel) < 3:
            return None
        t_end = time.monotonic() + deadline_s
        order = ["mailspring", "thunderbird", "maildir"]
        if app == "thunderbird":
            order = ["thunderbird", "mailspring", "maildir"]
        elif app in ("evolution", "geary"):
            order = ["maildir", "mailspring", "thunderbird"]
        for store in order:
            if time.monotonic() > t_end:
                break
            try:
                if store == "mailspring":
                    hit = self._find_mailspring(sel)
                elif store == "thunderbird":
                    hit = self._find_mbox(sel, t_end)
                else:
                    hit = self._find_maildir(sel, t_end)
            except Exception:
                hit = None
            if hit:
                hit["body"] = window_around(hit["body"], sel)
                return hit
        return None

    def find_by_subject(self, window_title: str, app: str = "") -> dict[str, Any] | None:
        """The open email from the mail window's title (Mailspring: "Mailspring · <subject>")."""
        subject = re.sub(r"^\s*(Mailspring|Thunderbird|Geary|Evolution)\s*[·\-—:]\s*", "", window_title or "", flags=re.I)
        subject = re.sub(r"\s*[-—]\s*(Mozilla Thunderbird|Thunderbird|Geary|Evolution)\s*$", "", subject, flags=re.I).strip()
        if len(subject) < 4 or subject.lower() in ("inbox", "mailspring", "all mail", "sent", "drafts"):
            return None
        for db_path in self.mailspring_dbs():
            conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True, timeout=0.2)
            try:
                conn.execute("PRAGMA query_only = 1")
                row = conn.execute(
                    "SELECT m.subject, m.date, json_extract(m.data, '$.from[0].email'), "
                    "json_extract(m.data, '$.from[0].name'), json_extract(m.data, '$.to[0].email'), b.value "
                    "FROM Message m JOIN MessageBody b ON b.id = m.id "
                    "WHERE m.subject = ? OR m.subject LIKE ? ORDER BY m.date DESC LIMIT 1",
                    (subject, subject[:120].replace("%", "") + "%"),
                ).fetchone()
            finally:
                conn.close()
            if row:
                subj, date, from_email, from_name, to_email, body_html = row
                return {
                    "subject": subj or "",
                    "from": f"{from_name or ''} <{from_email or ''}>".strip(),
                    "to": to_email or "",
                    "date": time.strftime("%Y-%m-%d %H:%M", time.localtime(int(date or 0))),
                    "body": window_around(html_to_text(body_html or ""), ""),
                    "source": "Mailspring",
                }
        return None

    def _find_mailspring(self, sel: str) -> dict[str, Any] | None:
        query = _fts_query(sel)
        if not query:
            return None
        target = _norm(sel)[:160]
        for db_path in self.mailspring_dbs():
            uri = f"file:{db_path}?mode=ro"
            conn = sqlite3.connect(uri, uri=True, timeout=0.2)
            try:
                conn.execute("PRAGMA query_only = 1")
                # Phrase query first (exact word order), then all-words; both newest-first so that
                # repetitive mail (weekly reminders) still finds the one actually on screen.
                rows = []
                for q in (_fts_phrase(sel), query):
                    if not q:
                        continue
                    rows = conn.execute(
                        "SELECT s.content_id FROM ThreadSearch s JOIN Thread t ON t.id = s.content_id "
                        "WHERE ThreadSearch MATCH ? ORDER BY t.lastMessageTimestamp DESC LIMIT 40",
                        (q,),
                    ).fetchall()
                    if rows:
                        break
                for (thread_id,) in rows:
                    msgs = conn.execute(
                        "SELECT m.subject, m.date, json_extract(m.data, '$.from[0].email'), "
                        "json_extract(m.data, '$.from[0].name'), json_extract(m.data, '$.to[0].email'), b.value "
                        "FROM Message m JOIN MessageBody b ON b.id = m.id "
                        "WHERE m.threadId = ? ORDER BY m.date DESC LIMIT 10",
                        (thread_id,),
                    ).fetchall()
                    for subject, date, from_email, from_name, to_email, body_html in msgs:
                        body = html_to_text(body_html or "")
                        if target and (target[:80] in _norm(body) or target in _norm(subject or "")):
                            return {
                                "subject": subject or "",
                                "from": f"{from_name or ''} <{from_email or ''}>".strip(),
                                "to": to_email or "",
                                "date": time.strftime("%Y-%m-%d %H:%M", time.localtime(int(date or 0))),
                                "body": body,
                                "source": "Mailspring",
                            }
            finally:
                conn.close()
        return None

    def _find_mbox(self, sel: str, t_end: float) -> dict[str, Any] | None:
        probe = _norm(sel)[:60]
        raw_probe = re.escape(sel.strip()[:40]).replace(r"\ ", r"\s+")
        for box in self.thunderbird_mboxes():
            if time.monotonic() > t_end:
                return None
            size = box.stat().st_size
            with open(box, "rb") as fh:
                start = max(0, size - MBOX_TAIL_BYTES)
                fh.seek(start)
                data = fh.read()
            text = data.decode("utf-8", "ignore")
            m = re.search(raw_probe, text, flags=re.IGNORECASE)
            if not m:
                continue
            msg_start = text.rfind("\nFrom ", 0, m.start())
            msg_end = text.find("\nFrom ", m.end())
            chunk = text[msg_start + 1 if msg_start >= 0 else 0: msg_end if msg_end > 0 else len(text)]
            chunk = chunk.split("\n", 1)[1] if chunk.startswith("From ") else chunk
            msg = email.message_from_string(chunk, policy=email.policy.default)
            body = _message_text(msg)
            # The raw match may sit in headers or an encoded part; still return the message it belongs to
            if probe[:40] in _norm(body) or probe[:40] in _norm(str(msg.get("subject", ""))) or body:
                return {**_headers(msg), "body": body, "source": "Thunderbird"}
        return None

    def _maildir_files(self) -> list[Path]:
        now = time.monotonic()
        with self._lock:
            cached = self._maildir_index.get("all")
            if cached and now - cached[0] < 60:
                return cached[1]
        files: list[Path] = []
        for d in self.maildirs():
            try:
                files.extend(p for p in d.iterdir() if p.is_file())
            except OSError:
                pass
        files.sort(key=lambda p: p.stat().st_mtime, reverse=True)
        files = files[:MAILDIR_MAX_FILES]
        with self._lock:
            self._maildir_index["all"] = (now, files)
        return files

    def _find_maildir(self, sel: str, t_end: float) -> dict[str, Any] | None:
        needle = sel.strip()[:40].lower().encode("utf-8", "ignore")
        for path in self._maildir_files():
            if time.monotonic() > t_end:
                return None
            try:
                raw = path.read_bytes()
            except OSError:
                continue
            if needle not in raw.lower():
                # Bodies may be quoted-printable/base64; fall back to parsing only small files
                if len(raw) > 200_000:
                    continue
                msg = email.message_from_bytes(raw, policy=email.policy.default)
                body = _message_text(msg)
                if _norm(sel)[:60] not in _norm(body):
                    continue
            else:
                msg = email.message_from_bytes(raw, policy=email.policy.default)
                body = _message_text(msg)
            return {**_headers(msg), "body": body, "source": "Maildir"}
        return None


def build_mail_context(hit: dict[str, Any], win: dict[str, Any] | None) -> dict[str, Any]:
    head = [
        f"Subject: {hit.get('subject', '')}",
        f"From: {hit.get('from', '')}",
    ]
    if hit.get("to"):
        head.append(f"To: {hit['to']}")
    if hit.get("date"):
        head.append(f"Date: {hit['date']}")
    return {
        "app": (win or {}).get("wm_class", "") or hit.get("source", "mail"),
        "window_title": (win or {}).get("title", ""),
        "file_path": "",
        "file_name": "",
        "location": f"email \"{hit.get('subject', '')[:80]}\" ({hit.get('source', '')})",
        "scope_desc": "the full email the selection is from",
        "text": "\n".join(head) + "\n\n" + hit.get("body", ""),
    }
