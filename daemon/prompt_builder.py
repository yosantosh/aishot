"""Dual-image context preparation, click reticle annotation, and prompt construction."""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw


PRESET_PROMPTS: dict[str, str] = {
    "auto": "",
    "explain": "Explain clearly what is in the selected region in the context of the full screen. Add a diagram if a visual explanation helps.",
    "define": "Give a concise contextual definition, usage, and pronunciation/example for the selected term.",
    "solve": "Solve the problem, equation, or question shown in the selection. State the final answer prominently first, then clear step-by-step reasoning.",
    "translate": "Translate the selected text naturally into English (or explain nuances if already English).",
    "fix_code": "Diagnose the code, command, or error shown in the selection using the full screen context, and provide the exact fix in a code block.",
    "summarize": "Summarize the selected section concisely as key points.",
}

RENDER_FORMATS = ("auto", "html", "markdown")

# The popup is a WebKit view with a built-in dark stylesheet; these are the classes it styles.
_HTML_TOOLKIT = """HTML toolkit (the popup already styles these; dark canvas #1b1d24, text #eef1f7, accent #6ea8fe, card #242733):
- Write an HTML FRAGMENT only: no <html>/<head>/<body>, no <script>, no Markdown, no ``` fences. The very first character must be "<".
- Building blocks: <h3>, <p>, <ul>/<ol>, <table>, <pre><code class="language-...">, <blockquote>,
  <div class="answer"> (highlighted key answer), <div class="card"> (grouped content), <div class="callout"> (note/warning),
  <div class="grid"> (side-by-side cards for comparisons), <span class="badge"> (short tags).
- Diagrams: inline <svg viewBox="0 0 640 320" style="width:100%;height:auto;background:#13151b;border-radius:10px">
  with high-contrast colors (#6ea8fe, #57e389, #f9f06b, #ff7b72, #eef1f7) and labels >= 12px. Never put SVG/HTML inside code blocks unless the user asks for source code.
- Small inline style="" tweaks are fine; keep the page compact (popup is ~520px wide)."""

_MARKDOWN_TOOLKIT = """Markdown toolkit: short paragraphs, bullets, **bold** key terms, tables only when comparing, fenced code blocks for code."""

_FORMAT_RULES = {
    "auto": f"""Output format: choose the ONE format that renders this particular answer best.
- Use MARKDOWN for plain answers: definitions, translations, short explanations, a few bullets, code fixes.
- Use HTML when layout or visuals genuinely help understanding: diagrams/geometry/graphs/flows (inline SVG),
  side-by-side comparisons, styled multi-column tables, step-by-step solutions with a highlighted final answer,
  timelines, formula breakdowns, or when the user asks to visualize/draw/plot.
- Never mix them. If you pick HTML, follow the HTML toolkit exactly (first character "<"); otherwise start with plain text.

{_MARKDOWN_TOOLKIT}

{_HTML_TOOLKIT}""",
    "html": f"""Output format (MANDATORY): respond in HTML only, for every answer including short ones and follow-ups.
Do not use Markdown syntax (#, **, -, ```, |tables|) anywhere; a one-line answer is still <div class="answer"><p>…</p></div>.
Use an inline SVG diagram whenever a visual, geometry, graph, flow, or comparison improves understanding.

{_HTML_TOOLKIT}""",
    "markdown": f"""Output format: Markdown only (no HTML tags). Only draw an inline <svg> diagram if the user explicitly asks to visualize, draw, or plot.

{_MARKDOWN_TOOLKIT}""",
}

_LENGTH_RULES = {
    "fast": """Answer rules:
- Put the direct answer first. Stay under ~120 words of prose unless the task genuinely needs more (multi-step solution, code fix); diagrams do not count toward this.
- No preamble, no restating the question, no closing summary, no clarifying questions.""",
    "rich": """Answer rules:
- Put the direct answer first, then give a thorough, well-structured explanation with the supporting detail a student needs.
- No preamble, no filler, no clarifying questions.""",
}


# Full-screen context is sent smaller than the crop: it only needs to show
# which app/document is open, while the crop carries the readable detail.
FULL_MAX_SIDE = 1280
CROP_MAX_SIDE = 1600
JPEG_QUALITY = 82


def output_rules(style: str, render_format: str = "auto") -> str:
    fmt = render_format if render_format in RENDER_FORMATS else "auto"
    return _LENGTH_RULES.get(style, _LENGTH_RULES["fast"]) + "\n\n" + _FORMAT_RULES[fmt]


def _save_llm_jpeg(img: Image.Image, max_side: int, out_path: Path) -> str:
    """Downscale (if needed) and save as JPEG: ~50 ms vs ~1 s for optimized PNG, and 3-5x fewer bytes to upload."""
    longest = max(img.width, img.height)
    if longest > max_side:
        ratio = max_side / float(longest)
        img = img.resize(
            (max(1, int(img.width * ratio)), max(1, int(img.height * ratio))),
            Image.Resampling.BILINEAR,
        )
    img.convert("RGB").save(out_path, format="JPEG", quality=JPEG_QUALITY)
    return str(out_path)


def prepare_llm_images(
    full_path: str,
    crop_path: str,
    selection: dict[str, Any],
    work_dir: str | Path,
) -> tuple[str, str, str]:
    """Prepare optimized images for LLM input and return (llm_full, llm_crop, annotated_path)."""
    work = Path(work_dir)
    work.mkdir(parents=True, exist_ok=True)

    llm_full = full_path
    llm_crop = crop_path
    annotated_path = ""

    if full_path and os.path.exists(full_path):
        try:
            with Image.open(full_path) as img:
                llm_full = _save_llm_jpeg(img, FULL_MAX_SIDE, work / "llm_full.jpg")
        except Exception:
            pass

    if crop_path and os.path.exists(crop_path) and not selection.get("is_single_click"):
        try:
            with Image.open(crop_path) as img:
                llm_crop = _save_llm_jpeg(img, CROP_MAX_SIDE, work / "llm_crop.jpg")
        except Exception:
            pass

    is_single_click = bool(selection.get("is_single_click"))
    if crop_path and os.path.exists(crop_path) and is_single_click:
        try:
            with Image.open(crop_path).convert("RGBA") as crop_img:
                cw, ch = crop_img.size
                crop_x = float(selection.get("crop_x", selection.get("x", 0)))
                crop_y = float(selection.get("crop_y", selection.get("y", 0)))
                crop_w = max(1.0, float(selection.get("crop_w", selection.get("w", cw))))
                crop_h = max(1.0, float(selection.get("crop_h", selection.get("h", ch))))
                click_x = float(selection.get("click_x", crop_x + crop_w / 2.0))
                click_y = float(selection.get("click_y", crop_y + crop_h / 2.0))

                px = int(round(((click_x - crop_x) / crop_w) * cw))
                py = int(round(((click_y - crop_y) / crop_h) * ch))
                px = max(6, min(cw - 7, px))
                py = max(6, min(ch - 7, py))

                overlay = Image.new("RGBA", (cw, ch), (0, 0, 0, 0))
                draw = ImageDraw.Draw(overlay)

                r = max(12, min(22, int(min(cw, ch) * 0.14)))
                draw.ellipse(
                    (px - r, py - r, px + r, py + r),
                    outline=(255, 68, 58, 220),
                    width=2,
                )
                tick = 6
                draw.line((px - r - tick, py, px - r + 2, py), fill=(255, 68, 58, 230), width=2)
                draw.line((px + r - 2, py, px + r + tick, py), fill=(255, 68, 58, 230), width=2)
                draw.line((px, py - r - tick, px, py - r + 2), fill=(255, 68, 58, 230), width=2)
                draw.line((px, py + r - 2, px, py + r + tick), fill=(255, 68, 58, 230), width=2)

                combined = Image.alpha_composite(crop_img, overlay).convert("RGB")
                annotated_path = str(work / "annotated_crop.png")
                combined.save(annotated_path, format="PNG", compress_level=1)
                llm_crop = _save_llm_jpeg(combined, CROP_MAX_SIDE, work / "llm_crop.jpg")
        except Exception:
            pass

    return llm_full, llm_crop, annotated_path


def _format_workspace_block(workspace_ctx: dict[str, Any] | None) -> str:
    if not workspace_ctx:
        return ""
    parts: list[str] = []
    windows = workspace_ctx.get("windows") or []
    if windows:
        win_lines = []
        for w in windows[:12]:
            markers = []
            if w.get("is_target"):
                markers.append("TARGET/CLICKED")
            elif w.get("focused"):
                markers.append("ACTIVE")
            tag = f" [{' | '.join(markers)}]" if markers else ""
            files_str = f" | files: {', '.join(w['files'])}" if w.get("files") else ""
            win_lines.append(f"- {w.get('app') or 'app'}: \"{w.get('title', '')}\"{tag}{files_str}")
        parts.append("<open_windows_and_tabs>\n" + "\n".join(win_lines) + "\n</open_windows_and_tabs>")

    pdoc = workspace_ctx.get("primary_doc")
    if pdoc and pdoc.get("slice_text"):
        parts.append(
            f"<open_document_context file=\"{pdoc.get('file_path', '')}\" slice=\"{pdoc.get('unit_desc', '')}\">\n"
            f"{pdoc['slice_text']}\n"
            f"</open_document_context>"
        )
    elif workspace_ctx.get("open_files"):
        parts.append(
            "<accessible_open_files>\n"
            + "\n".join(f"- {fp}" for fp in workspace_ctx["open_files"][:8])
            + "\n</accessible_open_files>"
        )
    return "\n\n".join(parts)


def build_initial_prompt(
    selection: dict[str, Any],
    *,
    preset: str = "auto",
    custom_instruction: str = "",
    workspace_ctx: dict[str, Any] | None = None,
    memory_text: str = "",
    style: str = "fast",
    render_format: str = "auto",
) -> str:
    """Build a prompt combining full/crop images, open doc slices, and user memory."""
    mode = selection.get("mode", "area")
    is_click = bool(selection.get("is_single_click"))
    stage_w = max(1, int(selection.get("stage_w", 1920)))
    stage_h = max(1, int(selection.get("stage_h", 1080)))
    x = int(selection.get("x", 0))
    y = int(selection.get("y", 0))
    w = int(selection.get("w", 0))
    h = int(selection.get("h", 0))

    nx = round(x / stage_w, 3)
    ny = round(y / stage_h, 3)
    nw = round(w / stage_w, 3)
    nh = round(h / stage_h, 3)

    if is_click:
        focus_desc = (
            "The user performed a SINGLE CLICK on a specific word, symbol, or UI item "
            "(marked with a red target ring in Image 2, the zoomed crop around the click)."
        )
    elif mode == "screen":
        focus_desc = "The user captured the ENTIRE SCREEN."
    elif mode == "window":
        focus_desc = "The user selected a specific APPLICATION WINDOW."
    else:
        focus_desc = (
            f"The user selected a specific rectangular region "
            f"(normalized screen box x={nx}, y={ny}, w={nw}, h={nh}), shown zoomed-in as Image 2."
        )

    preset_text = PRESET_PROMPTS.get(preset, "")
    extra = custom_instruction.strip()

    lines = [
        "You are AIShot, an ultra-fast on-screen visual AI assistant.",
        "You are given two screenshots:",
        "- Image 1: The FULL SCREEN so you understand what application, PDF/article, code, problem, or workflow the user is looking at.",
        "- Image 2: The ZOOMED SELECTION the user picked.",
        focus_desc,
    ]

    ws_block = _format_workspace_block(workspace_ctx)
    if ws_block:
        lines.extend(["", "Live Desktop & Open Document Context (use Image 1 + Image 2 as primary visual focus, and this surrounding document text for deeper accuracy):", ws_block])

    if memory_text.strip():
        lines.extend(["", f"<user_memory>\n{memory_text.strip()}\n</user_memory>"])

    lines.extend(["", "Task:"])

    if extra:
        lines.append(extra)
    elif preset_text:
        lines.append(preset_text)
    else:
        lines.extend(
            [
                "Infer immediately what the user wants to know about Image 2 given the full context in Image 1 and any surrounding document pages:",
                "- Single word / technical term / foreign phrase: give a crisp contextual definition (and translation if non-English).",
                "- Question, MCQ, formula, or math/science concept: state the direct answer/intuition clearly, with concise steps and an inline SVG diagram if geometric/visual.",
                "- Code, terminal output, or error message: diagnose root cause and provide the exact fix.",
                "- Chart, diagram, or UI element: explain clearly what it shows or what to do.",
                "Do NOT ask clarifying questions.",
            ]
        )

    lines.extend(["", output_rules(style, render_format)])
    return "\n".join(lines)


def build_selection_prompt(
    selected_text: str,
    *,
    context: dict[str, Any] | None = None,
    custom_instruction: str = "",
    memory_text: str = "",
    style: str = "fast",
    render_format: str = "auto",
) -> str:
    """Text-only prompt for a highlighted word/line/paragraph plus its surrounding document context."""
    ctx = context or {}
    words = len(selected_text.split())
    if words <= 3:
        kind = "a word or short term"
        default_task = (
            "Give a crisp contextual definition of the selected term as used in this document "
            "(translate it if non-English). Add one short example only if it helps."
        )
    elif words <= 40:
        kind = "a phrase or line"
        default_task = (
            "Explain what the selected line means in this document's context. If it is a question, formula, "
            "or problem, answer/solve it directly. If it is code or an error, diagnose it and give the fix."
        )
    else:
        kind = "a passage"
        default_task = (
            "Explain the selected passage clearly in context: the key point first, then the important details "
            "or terms a student would need. If it contains a question or problem, answer it."
        )

    source_bits = []
    if ctx.get("file_name"):
        source_bits.append(f"file \"{ctx['file_name']}\"")
    if ctx.get("location"):
        source_bits.append(ctx["location"])
    if ctx.get("app"):
        source_bits.append(f"app {ctx['app']}")
    if ctx.get("window_title"):
        source_bits.append(f"window \"{ctx['window_title']}\"")
    if ctx.get("url"):
        source_bits.append(f"URL {ctx['url'][:200]}")
    source = ", ".join(source_bits) or "an application on screen"

    lines = [
        "You are AIShot, an instant study assistant. The user highlighted text and wants an immediate explanation.",
        f"They selected {kind} from {source}.",
        "",
        f"<selected_text>\n{selected_text}\n</selected_text>",
    ]
    if ctx.get("has_window_image"):
        lines.extend(
            [
                "",
                "The attached image is a snapshot of the window the text was selected in (the selection is "
                "highlighted). Use it to read the surrounding message/content around the selection.",
            ]
        )
    if ctx.get("text"):
        scope = ctx.get("scope_desc") or "surrounding document text"
        lines.extend(
            [
                "",
                f"Supporting context ({scope}); use it to resolve meaning, notation, and references, but answer about the selection:",
                f"<document_context>\n{ctx['text']}\n</document_context>",
            ]
        )
    if memory_text.strip():
        lines.extend(["", f"<user_memory>\n{memory_text.strip()}\n</user_memory>"])

    lines.extend(["", "Task:", custom_instruction.strip() or default_task, "", output_rules(style, render_format)])
    return "\n".join(lines)


def build_followup_prompt(
    user_prompt: str,
    *,
    deep_chunks: list[dict[str, str]] | None = None,
    open_files: list[str] | None = None,
    memory_text: str = "",
    style: str = "fast",
    render_format: str = "auto",
) -> str:
    """Wrap a user follow-up prompt with deep FTS5 retrieved document chunks and memory."""
    sections: list[str] = [f"User follow-up request: {user_prompt.strip()}"]
    if deep_chunks:
        chunk_lines = []
        for ch in deep_chunks[:5]:
            fname = Path(ch.get("file_path", "")).name
            chunk_lines.append(f"[{fname} — {ch.get('unit_label', '')}]\n{ch.get('content', '')[:2200]}")
        sections.append("<retrieved_document_sections>\n" + "\n\n".join(chunk_lines) + "\n</retrieved_document_sections>")
    elif open_files:
        sections.append("<accessible_open_files>\n" + "\n".join(f"- {fp}" for fp in open_files[:6]) + "\n</accessible_open_files>")
    if memory_text.strip():
        sections.append(f"<user_memory>\n{memory_text.strip()}\n</user_memory>")
    sections.append(output_rules(style, render_format))
    return "\n\n".join(sections)
