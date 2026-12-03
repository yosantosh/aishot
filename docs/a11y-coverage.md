# Accessibility (L1) coverage

What AIShot's accessibility reader gets from each app, measured with `aishot a11y-dump`
(structure and sizes only; content never leaves the PC). Dev PC: Windows 11, AMD R4, 7 GB RAM,
which is low-end, so typical PCs are faster.

How it reads, per OS (see `crates/aishot-context/src/a11y*.rs`):

| OS | API | Apps it covers | Notes |
|---|---|---|---|
| Windows | UI Automation | Microsoft Office (Word, Excel, PowerPoint, Outlook), browsers, Notepad, Explorer, WinUI/WPF/WinForms, Electron | Selection fast path: the focused element's TextPattern gives the selection and 6,000 chars on each side in 2-3 calls. Otherwise one cached request per element batch. |
| Windows | MSAA (IAccessible) | LibreOffice, older Win32 and Java apps | LibreOffice has no native UI Automation (UIA sees only its frame). Its Writer document is MSAA role `document`, one child per paragraph with the text as the value. Needs COM initialized on the reading thread. |
| macOS | AX (`AXUIElement`) | AppKit, SwiftUI, Safari/WebKit, Chromium, Electron, Microsoft Office for Mac, LibreOffice, Pages, Numbers, Keynote, Apple Mail | Needs the Accessibility permission. Reads `AXSelectedText` from the focused element first. Not yet measured on a real Mac. |
| Linux | AT-SPI2 (D-Bus) | GTK, Qt, LibreOffice (gtk3), Firefox, Chromium, Thunderbird, Evolution, Electron | Reuses the `atspi` crate GPUI already builds. Approach ported from the shipped Python daemon. Not yet measured on a Linux desktop in this build. |

Office suites by platform:

| Suite | Windows | macOS | Linux |
|---|---|---|---|
| Microsoft 365 (Word, Excel, PowerPoint) | Desktop apps: UI Automation | Desktop apps: AX | No desktop app (Microsoft, May 2026). Office on the web in a browser: browser reader. |
| LibreOffice (Writer, Calc, Impress) | MSAA | AX (NSAccessibility) | AT-SPI2 |

## Measured on Windows (2026-12-03)

| App | Reader | Selection fast path | Full window read | Context | Result |
|---|---|---|---|---|---|
| Notepad (Windows 11) | UIA | 93 ms | 280-460 ms | Whole document text (7,063 chars with a selection; capped window around it) | Works |
| Brave (web page) | UIA | 103 ms | 160-330 ms | Page text around the selection | Works |
| Brave, password field | UIA | - | - | Never read (password flag, unknown = password) | Works (no chip, no text) |
| Edge PDF viewer | UIA | - | - | Selection read by the copy fallback; context needs Phase 10 (PDF file) | Partial |
| LibreOffice Writer 25.x | MSAA | - | 160-230 ms | All paragraphs (unsaved documents too) | Works |
| LibreOffice Calc 25.x | MSAA | - | 390 ms | Cells are not exposed over MSAA (table has no children unless a screen reader is registered) | No cell context: Phase 10 reads the file, screenshot covers unsaved sheets |
| File Explorer | UIA | - | 770 ms (one subtree request) | File names as list items | Slow on this PC; partial within the 700 ms budget |
| Thunderbird | Mail reader (D19/D20) | - | - | Full email + thread from its own index | Works (mail path, not L1) |
| Gmail in Brave | Mail window reader | - | 161 ms | Open message | Works |

Not installed on the dev PC, so not measured yet: Microsoft Word, Excel, PowerPoint, Outlook,
Chrome, VS Code, Acrobat. Microsoft documents that its Office apps are full UI Automation
providers (Word's document has a TextPattern, Excel cells are DataItems named by cell), which
is the path the reader takes.

## Limits

- Reads stop at 2,500 nodes, depth 45, or the 700 ms budget, whichever comes first. The
  selection fast path usually answers well under 150 ms, so the full walk runs only when it
  can't.
- Password fields, and any field whose type can't be read, are never read, nor anything below
  them.
- Window chrome (menus, toolbars, buttons, tabs, status bars) is skipped.
- Minimized windows aren't read (they have no visible content).
