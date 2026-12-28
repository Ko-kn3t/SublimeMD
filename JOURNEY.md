# Journey

Built 28 December 2026 on macOS 27.2 (Apple silicon), Rust 1.101.

## Decisions

- **AppKit through `objc2`, not Tauri or egui.** "Lightweight" and "macOS theme" both point to real system controls: the sidebar, colours, dark mode, text editing and dialogs come from macOS.
- **Markdown as native text, not HTML in a web view.** Saves a browser process, and a hostile document has no script engine or network to reach.
- **An "Open Files" list, not tabs.** This is Sublime's own sidebar layout, and needs no custom drawing.
- **Writes go in place, not through a temporary file.** This keeps permissions, symlinks and extended attributes. The cost: a crash or full disk in the middle of a save can leave a partial file.
- **Drops from other apps open; only drags inside the tree move.** A Finder drop that moved files would be an easy way to lose track of them.

## Bugs found by running it

| Symptom | Cause | Fix |
|:--|:--|:--|
| Code blocks one character wide | Laid out before the pane had a width | Blocks take 100% width; re-render when panes resize |
| Preview started partly scrolled | The top position is negative under a toolbar | Scroll by exact clip position |
| Code background too tall at the bottom | AppKit paints a text block's bottom margin | A small spacer line instead of a margin |
| About 4 s of CPU per edit on a 1 MB file | Copying styled text into a live `NSTextStorage` is quadratic | Swap in a new storage; now about 1.2 s |
| Shortcuts still worked behind an open dialog | Menu items stayed enabled | They are disabled while a dialog is up |
| The eye button showed only raw code | It toggled a preview that was already open | It now switches to a full-width rendered view |
| Preview lost its top margin after a resize | AppKit keeps the first line, not the margin, in place | A position inside the margin counts as the top |

## Testing lessons

- Menu states read through System Events go stale, which made Redo look broken. Real key events sent to the app's process ID gave the true answer.
- A window on another Space is missing from both screen capture and System Events. Check the Space before blaming the app.
- macOS 27 ignores a per-app `AppleInterfaceStyle` preference. To test dark mode, set `NSApplication.appearance` in a throwaway build.
- Drag and drop can be tested without a mouse: a fake `NSDraggingInfo` object drives the real drop code, so nothing can land in another window.

## Known limits

- Preview updates run on the main thread. Normal documents are quick, but a 1 MB Markdown file pauses noticeably after each burst of typing.
- No footnotes or maths in the preview.
