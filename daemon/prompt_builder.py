"""Dual-image context preparation, click reticle annotation, and HTML-first prompt construction."""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw


PRESET_PROMPTS: dict[str, str] = {
    "auto": "",
    "explain": "Explain clearly what is in the selected region in the context of the full screen. Use structured HTML cards and an inline SVG diagram if a visual explanation helps.",
    "define": "Give a concise contextual definition, usage, and pronunciation/example for the selected term formatted in clean HTML.",
    "solve": "Solve the problem, equation, or question shown in the selection. Put the final answer prominently in a highlight card first, then clear step-by-step reasoning in HTML.",
    "translate": "Translate the selected text naturally into English (or explain nuances if already English) using clean HTML layout.",
    "fix_code": "Diagnose the code, command, or error shown in the selection using the full screen context, and provide the exact fix inside a <pre><code> block.",
    "summarize": "Summarize the selected section concisely using structured HTML bullet cards.",
}

_HTML_OUTPUT_RULES = """Output Formatting Rules (STRICT):
- Output ONLY clean, self-contained HTML (no Markdown fences like ```html, no preamble).
- Render directly for a dark canvas (#1b1d24 background, #eef1f7 text, #6ea8fe accent, #252834 card surface).
- Use semantic HTML: headings (<h3>), concise paragraphs (<p>), styled cards (<div class="card">), clean tables (<table>), <pre><code class="language-..."> for code, and crisp <span class="badge"> tags.
- WHENEVER a visual, geometry, graph, architecture, chart, comparison, or step flow improves understanding (or whenever the user asks to visualize/draw/plot), draw a clear, well-labeled inline <svg viewBox="0 0 640 320" style="width:100%;height:auto;border-radius:10px;background:#13151b;"> diagram with high-contrast colors (#6ea8fe, #57e389, #f9f06b, #ff7b72, #eef1f7) and legible text (>=12px). Never output raw SVG/HTML inside code blocks unless the user explicitly asks for source code.
- Keep it concise, accurate, and directly helpful without filler."""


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
                max_side = max(img.width, img.height)
                if max_side > 2048:
                    ratio = 2048.0 / max_side
                    resized = img.resize(
                        (max(1, int(img.width * ratio)), max(1, int(img.height * ratio))),
                        Image.Resampling.LANCZOS,
                    )
                    fast_full = str(work / "llm_full.png")
                    resized.save(fast_full, format="PNG", optimize=True)
                    llm_full = fast_full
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
                combined.save(annotated_path, format="PNG")
                llm_crop = annotated_path
        except Exception:
            pass

    return llm_full, llm_crop, annotated_path


def build_initial_prompt(
    selection: dict[str, Any],
    *,
    preset: str = "auto",
    custom_instruction: str = "",
) -> str:
    """Build a crisp, HTML-first prompt referencing both full-screen and cropped images."""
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
        "",
        "Task:",
    ]

    if extra:
        lines.append(extra)
    elif preset_text:
        lines.append(preset_text)
    else:
        lines.extend(
            [
                "Infer immediately what the user wants to know about Image 2 given the full context in Image 1:",
                "- Single word / technical term / foreign phrase: give a crisp contextual definition (and translation if non-English).",
                "- Question, MCQ, formula, or math/science concept: state the direct answer/intuition clearly, with concise steps and an inline SVG diagram if geometric/visual.",
                "- Code, terminal output, or error message: diagnose root cause and provide the exact fix.",
                "- Chart, diagram, or UI element: explain clearly what it shows or what to do.",
                "Do NOT ask clarifying questions.",
            ]
        )

    lines.extend(["", _HTML_OUTPUT_RULES])
    return "\n".join(lines)


def build_followup_prompt(user_prompt: str) -> str:
    """Wrap a user follow-up prompt so the model keeps producing clean HTML/SVG output."""
    return (
        f"User follow-up request: {user_prompt.strip()}\n\n"
        f"{_HTML_OUTPUT_RULES}"
    )
