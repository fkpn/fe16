# Fe16 – Hex Editor

A small, fast hex editor for Windows, written in Rust on plain Win32 with Direct2D rendering.
It is a single ~0.8 MB executable with no runtime dependencies.

There is also a console version, `fe16c.exe`, with the same editing features, for
Windows Terminal and other terminals (see [Console version](#console-version)).

- Opens files of any size instantly (memory-mapped; a 32 GiB file opens in about 0.2 s).
- Hex and text panes, insert and overwrite modes, unlimited undo/redo.
- Search for text (in the current encoding, optionally ignoring case) or hex bytes with `??` wildcards.
  The search runs in the background, shows progress and can be cancelled with Esc.
- Text encodings: ASCII, ISO-8859-1, Windows-1252, CP437, EBCDIC (CP037), UTF-8, UTF-16 LE/BE.
- Follows the Windows light/dark setting (title bar, menus, dialogs, scroll bars), or can be forced to Light or Dark.
- Per-monitor DPI aware.

## Build

Requires Rust (MSVC toolchain) and the Visual Studio Build Tools with the Windows SDK (for `rc.exe`).

```
cargo build --release      # target\release\fe16.exe and target\release\fe16c.exe
cargo test                 # unit and property tests
cargo run                  # the window version
cargo run --bin fe16c -- FILE   # the console version
```

## Release

Pushing a tag `vX.Y.Z` runs the [Release workflow](.github/workflows/release.yml): it tests, builds both
executables on Windows and publishes them with their SHA-256 checksums as a GitHub release. The tag must
match `version` in `Cargo.toml`.

```
git tag v0.2.0
git push origin v0.2.0
```

## Keyboard

| Keys | Action |
|---|---|
| Ctrl+O / Ctrl+S / Ctrl+Shift+S | Open / Save / Save As |
| Ctrl+Z / Ctrl+Y | Undo / Redo |
| Ctrl+X / Ctrl+C / Ctrl+V | Cut / Copy / Paste |
| Del, Backspace | Delete (Backspace deletes only in insert mode) |
| Ins | Toggle insert / overwrite mode |
| Tab | Switch between the hex and text panes |
| Ctrl+F, F3, Shift+F3 | Find, find next, find previous |
| Esc | Cancel a running search |
| Ctrl+G | Go to offset (`1A2B`, `0x1A2B`, `+100`, `-0x10`) |
| Ctrl+A | Select all |
| Ctrl++ / Ctrl+- / Ctrl+0, Ctrl+wheel | Zoom |

Copying from the hex pane puts hex digits (`DE AD BE EF`) on the clipboard; copying from the text pane
puts decoded text. Fe16 itself always pastes the exact bytes it copied.

## Console version

`fe16c [FILE]` runs Fe16 in a terminal. It has the same document model, editing, undo, search,
encodings and view options as the window version, and the same keyboard shortcuts, plus:

| Keys | Action |
|---|---|
| F10, Alt | Open the menu bar (Alt+F, Alt+E, Alt+V, Alt+H open a menu directly) |
| F1 | Keyboard shortcuts |
| Ctrl+Q | Exit |
| Ctrl+Up / Ctrl+Down, mouse wheel | Scroll |

- Open, Save As, Find and Go To are prompts on the bottom line. Tab completes file names in Open and
  Save As, switches between hex and text in Find (Alt+C toggles match case), and between hex and
  decimal in Go To. Enter finds the next match and Shift+Enter the previous one; the Find prompt stays
  open until Esc.
- The mouse works as in the window version: click, drag or Shift+click to select, right-click for
  the context menu, and the wheel to scroll.
- The caret is the terminal cursor: a bar in insert mode, an underline in overwrite mode.
- In Windows Terminal, Ctrl+V and Shift+Ins are bound to the terminal's own paste, which types the
  clipboard text into Fe16. Fe16 treats such a burst of text as a paste (hex digits in the hex pane,
  encoded text in the text pane), and if the text is what Fe16 itself copied, it pastes the exact
  bytes. To open a file, drag it onto the Open prompt.
- Font, zoom and theme come from the terminal. "Fit to Window" fits the rows to the terminal width.
- Both versions read the same settings file. The console version saves only the settings it has
  (view options, encoding, insert mode and recent files) and leaves the others alone.

## Notes

- While a file is open, other programs can read it but not write to it. If another program already has
  the file open for writing, Fe16 works on an in-memory copy (files up to 1 GiB).
- Saving writes a temporary file next to the original and then replaces the original atomically.
  The undo history starts over after saving.
- In the text pane, characters that are wider than one cell (CJK, emoji) are shown as `.` to keep the
  columns aligned.
- Settings are stored in `%APPDATA%\fe16\settings.toml`.

## Layout

The editing core is a library crate (`src/lib.rs`) shared by both executables.

| Path | Contents |
|---|---|
| `src/doc/` | Document model: memory-mapped source, piece table, undo/redo, saving |
| `src/editor.rs` | Caret, selection, panes, insert mode and the edits made through them |
| `src/search.rs` | Chunked pattern search with wildcards and case folding, on a background thread |
| `src/encoding.rs` | Text encodings |
| `src/layout.rs` | Column layout of the hex and text panes |
| `src/settings.rs`, `src/clipboard.rs`, `src/util.rs` | Settings file, clipboard formats, formatting and parsing |
| `src/main.rs` | Entry point of the window version (`fe16.exe`), whose modules follow |
| `src/view/` | Hex view control: Direct2D rendering, input |
| `src/theme.rs` | Light/dark mode, dark menu bar and controls, colour palettes |
| `src/app.rs` | Main window, menus, commands, status bar |
| `src/dialogs/`, `src/filedlg.rs`, `src/winutil.rs` | Find, Go To and Options dialogs, file dialogs, Win32 helpers |
| `src/bin/fe16c/` | The console version (`fe16c.exe`): console input and VT output (`term.rs`, `screen.rs`), menus, prompts and the editor screen (`app.rs`) |
| `res/` | Menu, accelerators, dialogs, manifest, icon (`resource.h` also generates `src/ids.rs`) |
