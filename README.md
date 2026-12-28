<p align="center"><img src="docs/icon.png" width="128" alt="SublimeMD icon"></p>

<h1 align="center">SublimeMD</h1>

<p align="center">A small, native macOS text editor with a live Markdown preview.<br>Written in Rust. No Electron, no web view, under 1 MB.</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/dark.png">
  <img src="docs/light.png" alt="SublimeMD with a folder in the sidebar, Markdown source in the middle and the rendered preview on the right">
</picture>

## Features

- **Files and folders.** Open files are listed at the top of the sidebar, with your folder tree below.
- **Drag and drop.** Drop files or a folder on the window to open them. Drag items in the folder tree to move them.
- **Live Markdown preview.** Headings, lists, task lists, tables, code blocks, quotes, links and local images, updated as you type. Click the eye to read the rendered document at full width, and the pencil to go back. Markdown files you open next start in the mode you last chose.
- **Looks like macOS.** Real system controls that follow your light or dark setting.
- **Safe with untrusted Markdown.** HTML is shown as text and never run, remote images are not fetched, and only `http`, `https` and `mailto` links leave the app.
- **Careful with your files.** Line endings, permissions and symlinks survive a save, and you are asked before anything is lost.

That's the whole list, on purpose.

## Install

There is no download yet, so build it from source. It takes about a minute.

1. Install Apple's Command Line Tools, if you don't have them:

   ```sh
   xcode-select --install
   ```

2. Install Rust from [rustup.rs](https://rustup.rs), if you don't have it.

3. Build the app and copy it to Applications:

   ```sh
   git clone https://github.com/Ko-kn3t/SublimeMD.git
   cd SublimeMD
   ./build.sh
   cp -R dist/SublimeMD.app /Applications/
   ```

To try it, open the `examples` folder:

```sh
open -a SublimeMD examples examples/demo.md
```

> Developed and tested on macOS 27 with Apple silicon. The build targets macOS 12 and later, but older versions and Intel Macs are untested.

## Shortcuts

| Action | Shortcut |
|:--|:--|
| New file | ⌘N |
| Open files | ⌘O |
| Open folder | ⇧⌘O |
| Save | ⌘S |
| Save As | ⇧⌘S |
| Close file | ⌘W |
| Toggle full preview (the eye) | ⌥⌘P |
| Toggle side preview | ⇧⌘P |
| Toggle sidebar | ⌃⌘S |

## Good to know

- Only UTF-8 text files open. Anything else is refused rather than risk damaging it.
- Files changed by another program reload when you return to the app. If you also have unsaved edits, saving asks before replacing.
- Moving an item never overwrites: if the name is taken, nothing moves. Open files follow the move, unsaved edits included. There is no undo for a move, so drag it back instead.
- Files dropped from other apps are only opened, never moved. Dragging out of the sidebar gives the other app a copy.
- One folder is open at a time. `.git` and `.DS_Store` are hidden.
- Very large Markdown files (around 1 MB) pause for about a second after each burst of typing.
- The preview has no footnotes or maths.
- The build is signed for the Mac that made it. Build it on each Mac rather than passing the app around, because macOS blocks downloaded apps that aren't notarized.

## Code

| File | What it does |
|:--|:--|
| [`src/main.rs`](src/main.rs) | App, window, menus, open and save |
| [`src/markdown.rs`](src/markdown.rs) | Markdown to native styled text |
| [`src/sidebar.rs`](src/sidebar.rs) | Folder tree |
| [`src/dragdrop.rs`](src/dragdrop.rs) | Dropping files on the window |
| [`src/file.rs`](src/file.rs) | Reading and writing files |

Run the tests with `cargo test`. [JOURNEY.md](JOURNEY.md) has the design decisions, the bugs found along the way and the lessons learned.

Built with [objc2](https://github.com/madsmtm/objc2) and [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark). Not affiliated with Sublime Text.
