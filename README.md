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
- **Safe with untrusted Markdown.** HTML is shown as text and never run, and only `http`, `https` and `mailto` links leave the app. Images load only from the document's folder, the open folder and your home folder, never from the network. Documents built to freeze the preview are detected.
- **Careful with your files.** Line endings and permissions survive a save, and you are asked before anything is lost. Saves and moves never follow a symlink that was swapped in behind your back.

That's the whole list, on purpose.

## Install

### Download

For Macs with Apple silicon.

1. Download `SublimeMD-macos-arm64.zip` from the [latest release](https://github.com/Ko-kn3t/SublimeMD/releases/latest) and unzip it.
2. Move `SublimeMD.app` to Applications and open it. macOS blocks it the first time, because the app isn't notarized by Apple.
3. Go to **System Settings → Privacy & Security**, scroll down and click **Open Anyway**. You only do this once.

If you'd rather not run a binary from someone else, build it yourself.

### Build from source

This takes about a minute.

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
- Very large Markdown files (around 1 MB) pause for about a second after each burst of typing. Above 5 MB there is no preview.
- Text files over 256 MB don't open.
- A symlinked folder is listed as a file. Clicking it opens the real folder in the sidebar.
- Images reached through a symlink are not shown.
- The preview has no footnotes or maths.
- The app is signed ad hoc, not with an Apple Developer ID, so macOS warns about downloaded copies.

## Code

| File | What it does |
|:--|:--|
| [`src/main.rs`](src/main.rs) | App, window, menus, open and save |
| [`src/markdown.rs`](src/markdown.rs) | Markdown to native styled text |
| [`src/sidebar.rs`](src/sidebar.rs) | Folder tree |
| [`src/dragdrop.rs`](src/dragdrop.rs) | Dropping files on the window |
| [`src/file.rs`](src/file.rs) | Reading and writing files |

Run the tests with `cargo test`. [JOURNEY.md](JOURNEY.md) has the design decisions, the bugs found along the way and the lessons learned.

## License

[MIT](LICENSE). Use it, change it and share it, as long as you keep the copyright notice.

Built with [objc2](https://github.com/madsmtm/objc2) and [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark). Their licenses are in [THIRD-PARTY-LICENSES.txt](assets/THIRD-PARTY-LICENSES.txt). Not affiliated with Sublime Text.
