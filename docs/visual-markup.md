# AIShot visual markup

The contract between the model and AIShot's renderer (Phase 15). The model writes Markdown plus the tags below; AIShot draws them natively (no HTML, no web view). The prompt teaches this markup with short examples (`GPUI_VISUAL_TOOLKIT` in `crates/aishot-core/src/prompt.rs`). The parser is `crates/aishot-desktop/src/visual_parser.rs`, the renderer `visual_renderer.rs`, math `math_render.rs`. To see every block, run `aishot-desktop --gallery`.

## Layout hint

The answer starts with a hint so the window can size itself before content arrives:

```
<layout size="s|m|l|xl" shape="compact|wide|tall"/>
```

| Answer | Hint |
|---|---|
| One-line definition | `s compact` |
| Table or comparison | `l wide` |
| Steps or a long explanation | `m tall` |
| Diagram | `l wide` |

A missing or invalid hint means `m wide`.

## Math

Always LaTeX: `$…$` inline, `$$…$$` display on its own lines. `\(…\)` and `\[…\]` are accepted and rewritten. Math is typeset with real math glyphs (STIX Two Math). Never in code blocks or backticks. Prices stay plain ("$5").

If a formula can't be typeset (an unsupported command, or the formula is still streaming), it is shown as Unicode math: `\sqrt{2gh}` as `√(2gh)`, `x^2` as `x²`, `\alpha` as `α`.

## Blocks

Each block has one meaning and one color. Use a block only when it makes the answer clearer; a one-line answer is just `<answer>`.

| Tag | Meaning | Color |
|---|---|---|
| `<answer>…</answer>` | The direct answer, first | blue banner |
| `<definition term="…">…</definition>` | A term and what it means | blue |
| `<formula title="…"><tex>…</tex> where …</formula>` | A named formula and its symbols | purple, display math |
| `<steps>1. …\n2. …</steps>` | A sequence; the last step is the result | numbered, last green |
| `<example title="…">…</example>` | A worked example or analogy | teal |
| `<keypoints>- …\n- …</keypoints>` | Takeaways | amber |
| `<mistake>…</mistake>` | A common mistake and its fix | red |
| `<callout type="tip\|warn\|info\|success\|danger" title="…">…</callout>` | A tip or caveat | by type |
| `<compare><card title tone>…</card>…</compare>` | Side by side | each card's tone |
| `<card title="…" tone="blue\|green\|amber\|red\|purple\|teal">…</card>` | Grouped facts | its tone |
| `<quiz><q>…</q><a>…</a></quiz>` | A self-check for study questions | green |
| `<svg viewBox="…">…</svg>` | A diagram | dark panel |

`<formula>` also accepts `$$…$$` or bare LaTeX on its first line instead of `<tex>`.

Inline: `<badge>O(n)</badge>` (a pill), `<hl>phrase</hl>` (highlight one phrase).

## Rules the parser follows

- Streaming: an unclosed tag at the end renders what it has; once its closing tag arrives, the block never changes.
- Tags inside code fences and `code spans` are shown as written.
- Unknown or stray tags are dropped; malformed markup falls back to text. The parser never panics (fuzzed).
- SVG is untrusted: size and element caps, no `<image>`, `<foreignObject>`, `<script>`, or external links (`svg_render.rs`).
