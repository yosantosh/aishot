"""Instant, personalized starter suggestions for the quick-ask popup (Ctrl+Alt+I / top-bar icon).

Rule-based on purpose (runs in ~1 ms): chips are built from what is actually in the window the
popup was opened on, in this order:
  1. a selection made in THAT window (never a selection left over from another app)
  2. the concrete subject on screen: section heading, email subject, page/tab title, song, file
  3. the most distinctive term in the visible/surrounding text ("What is <term>?")
  4. an app-type action (summarize page, draft reply, find bugs, spot trends, ...)
  5. a "Continue" chip only for a question asked earlier in the same app/file
Every chip is specific to the window; generic fallbacks name the window/app they refer to.
"""

from __future__ import annotations

import re
from collections import Counter
from pathlib import Path
from typing import Any

MAX_CHIPS = 4
LABEL_MAX = 30

_CODE_EXTS = {
    ".py", ".js", ".jsx", ".ts", ".tsx", ".go", ".rs", ".c", ".cpp", ".h", ".hpp", ".java", ".kt",
    ".sh", ".sql", ".html", ".css", ".json", ".yaml", ".yml", ".toml", ".ipynb",
}
_SHEET_EXTS = {".xlsx", ".xlsm", ".ods", ".csv", ".tsv"}
_SLIDE_EXTS = {".pptx", ".odp"}
_DOC_EXTS = {".pdf", ".docx", ".odt", ".txt", ".md", ".markdown", ".rst", ".tex", ".epub", ".rtf", ".djvu"}
_BROWSERS = ("chrome", "chromium", "brave", "edge", "vivaldi", "opera", "firefox")
_MAIL = ("mailspring", "thunderbird", "betterbird", "evolution", "geary")
_CODE_APPS = ("code", "codium", "antigravity", "cursor", "zed", "jetbrains", "pycharm", "idea", "gnome-builder",
              "sublime", "kate", "gedit", "org.gnome.texteditor", "vim", "emacs")
_CHAT_APPS = ("slack", "discord", "telegram", "whatsapp", "signal", "teams", "element", "fractal", "zoom")
_TERMINALS = ("terminal", "console", "kgx", "ptyxis", "kitty", "alacritty", "wezterm", "tilix", "foot",
              "xterm", "konsole", "ghostty", "terminator")
_FILES_APPS = ("nautilus", "org.gnome.nautilus", "files", "dolphin", "thunar", "nemo")

_STOP = set(
    """a an the and or but if then than so of to in on at by for with from into onto over under about as is are was
    were be been being it its this that these those there here which who whom whose what when where why how not no
    yes can could should would will shall may might must do does did done have has had having i you he she we they
    me him her us them my your his our their mine yours page pages chapter section figure table see also new one two
    using use used via per eg ie etc more most less least very just only also much many such each other any some all
    google chrome mozilla firefox mailspring papers inbox untitled document file view edit help home menu search
    sign login log account settings tab tabs window windows open close save share next previous back reply forward
    loading click here read more""".split()
)


_GENERIC_HEADINGS = {
    "stage", "step", "part", "chapter", "section", "figure", "fig", "table", "page", "lesson", "unit",
    "module", "week", "appendix", "example", "exercise", "problem", "question", "answer", "solution",
    "note", "summary", "introduction", "conclusion", "abstract", "references", "contents", "today",
    "yesterday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday",
    "january", "february", "march", "april", "may", "june", "july", "august", "september", "october",
    "november", "december", "hey", "hi", "hello", "dear", "thanks", "regards", "best",
}


def clip(text: str, n: int, *, strip_quotes: bool = True) -> str:
    text = re.sub(r"\s+", " ", text or "").strip()
    if strip_quotes:
        text = text.strip("“”\"'")
    return text if len(text) <= n else text[: n - 1].rstrip() + "…"


def _app_hay(win: dict[str, Any] | None) -> str:
    return f"{(win or {}).get('wm_class', '')} {(win or {}).get('gtk_app_id', '')}".lower()


def source_kind(win: dict[str, Any] | None, file_name: str = "", is_web: bool = False) -> str:
    ext = Path(file_name).suffix.lower() if file_name else ""
    if ext in _CODE_EXTS:
        return "code"
    if ext in _SHEET_EXTS:
        return "sheet"
    if ext in _SLIDE_EXTS:
        return "slides"
    if ext in _DOC_EXTS:
        return "doc"
    hay = _app_hay(win)
    if is_web or any(b in hay for b in _BROWSERS):
        return "web"
    if any(m in hay for m in _MAIL):
        return "mail"
    if any(t in hay for t in _TERMINALS):
        return "terminal"
    if any(c in hay for c in _CODE_APPS):
        return "code"
    if any(c in hay for c in _CHAT_APPS):
        return "chat"
    if any(f in hay for f in _FILES_APPS):
        return "files"
    return "other"


def section_from_page(text: str) -> str:
    """A short heading-like line from the top of the current page (e.g. 'Stage 3: Legendre’s Method')."""
    for line in (text or "").splitlines()[:12]:
        line = re.sub(r"\s+", " ", line).strip()
        # Running headers often start with the page/section number ("4 Stage 3: ...")
        line = re.sub(r"^\d{1,4}\s+(?=[A-Za-z])", "", line)
        if not (8 <= len(line) <= 80) or not re.search(r"[A-Za-z]{3}", line):
            continue
        if re.fullmatch(r"(page\s*)?\d+(\s*(of|/)\s*\d+)?", line, flags=re.IGNORECASE):
            continue
        if line.endswith((".", ",", ";")) and len(line) > 40:
            continue
        return line
    return ""


def clean_window_title(title: str, app: str = "") -> str:
    """Strip app names / profiles from a window title: 'X - Google Chrome - Work' -> 'X'."""
    t = (title or "").strip()
    t = re.sub(r"^\s*(Mailspring|Thunderbird|Geary|Evolution)\s*[·\-—:]\s*", "", t, flags=re.I)
    t = re.sub(r"^(RE|FW|FWD|AW)\s*:\s*", "", t, flags=re.I)
    t = re.sub(r"^\[[^\]]{1,40}\]\s*", "", t)
    parts = re.split(r"\s+[-—|·]\s+", t)
    junk = re.compile(
        r"^(google chrome|chromium|mozilla firefox|firefox|brave|microsoft edge|vivaldi|opera|visual studio code|"
        r"code|antigravity|cursor|zed|papers|document viewer|evince|libreoffice.*|text editor|files|"
        r"spotify|slack|discord|telegram|gnome.*|.*\(work\)|santosh.*|work|personal)$",
        re.I,
    )
    parts = [p.strip() for p in parts if p.strip() and not junk.match(p.strip())]
    if app:
        parts = [p for p in parts if p.lower() != app.lower()]
    out = parts[0] if parts else ""
    out = re.sub(r"^[●•*]\s*", "", out)  # unsaved-file markers
    return out.strip()


def key_terms(text: str, limit: int = 3) -> list[str]:
    """Distinctive terms from visible text: capitalized phrases and repeated content words."""
    if not text:
        return []
    sample = text[:6000]
    phrases = Counter()
    for m in re.finditer(r"\b([A-Z][a-zA-Z’'\-]{2,}(?:\s+(?:of|the|and|de|’s|'s)?\s*[A-Z][a-zA-Z’'\-]{2,}){0,3})", sample):
        p = m.group(1).strip()
        first = p.split()[0].lower()
        if first in _STOP or len(p) > 40:
            continue
        phrases[p] += 1
    words = Counter(
        w for w in re.findall(r"[a-z][a-z\-]{4,}", sample.lower()) if w not in _STOP and not w.endswith("ing")
    )
    ranked: list[str] = []
    for p, n in phrases.most_common(10):
        low = p.lower()
        if low in _GENERIC_HEADINGS or low.split()[0] in _GENERIC_HEADINGS and len(p.split()) <= 2:
            continue
        if n >= 2 or " " in p:
            ranked.append(p)
    for w, n in words.most_common(10):
        if n >= 3 and not any(w in r.lower() for r in ranked):
            ranked.append(w)
    seen: set[str] = set()
    out: list[str] = []
    for r in ranked:
        k = r.lower()
        if k in seen:
            continue
        seen.add(k)
        out.append(r)
        if len(out) >= limit:
            break
    return out


def _sel_chips(sel: str) -> list[tuple[str, str]]:
    words = len(sel.split())
    short = clip(sel, 20)
    if words <= 3:
        return [(f"Define “{short}”", f"Define “{sel}” as it is used here, in one or two sentences."),
                (f"Example of “{short}”", f"Give one clear example of “{sel}” in this context.")]
    if words <= 40:
        return [(f"Explain “{short}”", f"Explain what this means here: “{sel}”"),
                ("Simplify the selection", "Rewrite the selected text in simpler words.")]
    return [("Summarize the selection", "Summarize the selected text in 3 bullet points."),
            ("Key points of selection", "List and briefly explain the key points in the selected text.")]


def build_suggestions(facts: dict[str, Any]) -> list[dict[str, str]]:
    """Up to MAX_CHIPS {label, prompt} pairs specific to the window the popup was opened on."""
    out: list[tuple[str, str]] = []
    sel = (facts.get("selection") or "").strip()
    kind = facts.get("kind") or "other"
    loc = facts.get("location") or ""
    section = facts.get("section") or ""
    file_name = facts.get("file_name") or ""
    subject = facts.get("subject") or ""
    terms = facts.get("terms") or []
    app_label = facts.get("app_label") or ""

    if sel:
        out.extend(_sel_chips(sel))

    if kind in ("doc", "slides"):
        where = loc or ("this slide" if kind == "slides" else "this page")
        if section:
            out.append((f"Explain “{clip(section, 22)}”", f"Explain the section “{section}” simply, with the key idea first."))
        out.append((clip(f"Summarize {where}", LABEL_MAX), f"Summarize {where} in 3-5 bullet points."))
        for t in terms[:1]:
            out.append((f"What is “{clip(t, 18)}”?", f"What does “{t}” mean in this document? Explain briefly."))
        out.append(("Quiz me on this", f"Ask me 3 short questions to test my understanding of {where}. Wait for my answers before revealing them."))
    elif kind == "sheet":
        name = clip(file_name, 16) or "this sheet"
        out.append((f"Summarize {name}", "Summarize what this spreadsheet shows: columns, totals, and anything notable."))
        out.append(("Spot trends & outliers", "Point out trends, outliers, or errors in this spreadsheet data."))
        out.append(("Suggest a formula", "Suggest a useful formula or chart for this data and explain it."))
    elif kind == "code":
        name = clip(file_name or subject, 18) or "this code"
        out.append((f"Explain {name}", f"Explain what {file_name or subject or 'this code'} does, at a high level first."))
        out.append(("Find bugs here", f"Review {file_name or 'this code'} for bugs or risky code and suggest fixes."))
        for t in terms[:1]:
            out.append((f"What does {clip(t, 16)} do?", f"Explain what `{t}` does in this code."))
    elif kind == "web":
        heading = facts.get("heading") or subject
        if heading:
            out.append((f"Explain “{clip(heading, 22)}”", f"Explain “{heading}” from this page simply."))
        out.append(("Summarize this page", "Summarize this page in 3-5 bullet points."))
        for t in terms[:1]:
            out.append((f"What is “{clip(t, 18)}”?", f"What is “{t}”, as mentioned on this page?"))
        out.append(("Key takeaways", "What are the key takeaways from this page?"))
    elif kind == "mail":
        if subject:
            out.append((f"Summarize “{clip(subject, 18)}”", f"Summarize the email “{subject}” in 2-3 bullet points, including any deadline or action for me."))
        else:
            out.append(("Summarize this email", "Summarize this email in 2-3 bullet points, including any deadline or action for me."))
        out.append(("Draft a reply", "Draft a short, polite reply to this email."))
        out.append(("What do they want?", "What exactly is the sender asking me to do, and by when?"))
    elif kind == "media":
        media = facts.get("media") or {}
        song = clip(media.get("title", ""), 18)
        out.append((f"About “{song}”" if song else "About this track", "Tell me about this track: what it is about, its background, and the artist."))
        if media.get("artist"):
            out.append((f"More like {clip(media['artist'], 14)}", f"Suggest 5 songs similar to this one by {media['artist']} or similar artists."))
        out.append(("Meaning of the lyrics", "Explain the meaning and themes of this song's lyrics (summarize, do not reproduce them)."))
    elif kind == "visual":
        out.append(("What's on my screen?", "Describe what is shown in this window and anything notable."))
        out.append(("Explain this", "Explain what I'm looking at in this window."))
    elif kind == "terminal":
        out.append(("Explain a command", "I'll paste a terminal command or error; explain it and how to fix it."))
        out.append(("Fix an error", "I'll paste a terminal error; tell me the cause and the exact fix."))
        path = re.search(r"(~|/)[\w./\-]*", subject or "")
        if path:
            out.append((f"Help in {clip(path.group(0), 18)}", f"I'm working in a terminal at {path.group(0)}. Help me with the project there."))
    elif kind == "chat":
        out.append(("Summarize this chat", "Summarize the visible conversation and any open questions for me."))
        out.append(("Draft a reply", "Draft a short, friendly reply to the latest message."))
    elif kind == "files":
        out.append(("Organize these files", "Suggest a clean folder structure for the files shown here."))

    # Anything: name the concrete subject on screen, then its key terms
    if kind in ("other", "files", "chat") and subject:
        out.append((f"Explain “{clip(subject, 22)}”", f"Explain “{subject}” (what I have open in {app_label or 'this app'})."))
    if kind in ("other", "chat", "files", "mail"):
        for t in terms[:2]:
            out.append((f"What is “{clip(t, 18)}”?", f"What is “{t}”? Explain briefly in this context."))
    if kind == "other" and (subject or terms):
        out.append(("Summarize what's open", f"Summarize what is open in {app_label or 'this window'}."))

    recent_q = (facts.get("recent_question") or "").strip()
    if recent_q:
        # Reserve a slot: continuing the user's own thread in this app/file is the most personal chip
        cont = (f"Continue: {clip(recent_q, 18)}", f"Continuing from my earlier question “{recent_q}”: go one step deeper.")
        out.insert(min(len(out), MAX_CHIPS - 1), cont)

    # Robust fallback so every app gets something relevant to it
    if len(out) < 2:
        name = app_label or "this app"
        out.append((clip(f"How do I use {name}?", LABEL_MAX), f"Give me 3 quick tips for getting things done in {name}."))
        out.append(("Help with what I'm doing", f"I'm in {name}. Ask me one short question about what I'm trying to do, then help."))

    seen: set[str] = set()
    chips: list[dict[str, str]] = []
    for label, prompt in out:
        key = label.lower()
        if key in seen:
            continue
        seen.add(key)
        chips.append({"label": clip(label, LABEL_MAX + 4, strip_quotes=False), "prompt": prompt})
        if len(chips) >= MAX_CHIPS:
            break
    return chips


def recent_question_from_memory(summary: str) -> str:
    """Short-term memory summaries look like: Asked 'what is entropy?' -> ..."""
    m = re.match(r"Asked '(.{3,160}?)' ->", summary or "")
    if not m:
        return ""
    q = m.group(1)
    if q.lower().startswith("selected text:"):
        return ""
    return q


def app_label_for(win: dict[str, Any] | None) -> str:
    """Human-readable app name from wm_class/gtk id: 'org.gnome.Nautilus' -> 'Nautilus'."""
    raw = ((win or {}).get("wm_class") or (win or {}).get("gtk_app_id") or "").strip()
    if not raw:
        return ""
    last = raw.split(".")[-1] if "." in raw else raw
    last = last.replace("-", " ").replace("_", " ")
    return last[:1].upper() + last[1:]
