//! SublimeMD: a small native macOS text editor with a Markdown preview.

mod dragdrop;
mod file;
mod markdown;
mod sidebar;

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject, Sel};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use sidebar::{Kind, Node};

const PREVIEW_ITEM: &str = "preview";
const PREVIEW_DELAY: f64 = 0.15;
/// Setting: open Markdown files rendered, as the last one was left.
const OPEN_RENDERED: &str = "openRendered";

/// An open file, or a new one that has no path yet.
pub struct Doc {
    path: RefCell<Option<PathBuf>>,
    node: OnceCell<Retained<Node>>,
    scroll: Retained<NSScrollView>,
    text: Retained<NSTextView>,
    undo: Retained<NSUndoManager>,
    /// Text as last loaded or saved, to tell whether there are unsaved edits.
    saved: RefCell<Retained<NSString>>,
    /// The file on disk as last loaded or saved.
    stamp: Cell<Option<file::Stamp>>,
    crlf: Cell<bool>,
    dirty: Cell<bool>,
    /// Preview beside the editor.
    preview: Cell<bool>,
    /// Preview instead of the editor.
    reading: Cell<bool>,
}

impl Doc {
    fn path(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }

    fn name(&self) -> String {
        self.path().map_or_else(|| "Untitled".into(), |p| file_name(&p))
    }

    fn is_blank(&self) -> bool {
        self.path.borrow().is_none() && self.text.string().length() == 0
    }

    fn node(&self) -> &Node {
        self.node.get().expect("set when the document is created")
    }

    /// Replaces the contents with what is on disk.
    fn load(&self, path: &Path) -> std::io::Result<()> {
        let (loaded, stamp) = file::load(path)?;
        self.text.setString(&NSString::from_str(&loaded.text));
        self.undo.removeAllActions();
        *self.saved.borrow_mut() = self.text.string().copy();
        self.stamp.set(Some(stamp));
        self.crlf.set(loaded.crlf);
        self.dirty.set(false);
        Ok(())
    }
}

struct Ui {
    window: Retained<NSWindow>,
    split: Retained<NSSplitViewController>,
    outline: Retained<NSOutlineView>,
    editor: Retained<NSView>,
    editor_item: Retained<NSSplitViewItem>,
    preview_item: Retained<NSSplitViewItem>,
    preview: Retained<NSTextView>,
}

#[derive(Default)]
struct Ivars {
    ui: OnceCell<Ui>,
    docs: RefCell<Vec<Rc<Doc>>>,
    active: RefCell<Option<Rc<Doc>>>,
    open_files: OnceCell<Retained<Node>>,
    root: RefCell<Option<Retained<Node>>>,
    preview_width: Cell<f64>,
    preview_text: RefCell<Option<Retained<NSTextStorage>>>,
}

/// What letting go of a drag over the sidebar would do.
enum Drop {
    Open(Retained<NSArray<NSURL>>),
    Move { from: PathBuf, target: Retained<Node> },
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SMDApp"]
    #[ivars = Ivars]
    struct App;

    unsafe impl NSObjectProtocol for App {}

    unsafe impl NSApplicationDelegate for App {
        // Files to open can arrive before "did finish", so the window is built here.
        #[unsafe(method(applicationWillFinishLaunching:))]
        fn will_finish_launching(&self, _: &NSNotification) {
            self.build_menu();
            self.build_window();
            self.new_doc();
        }

        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            self.ui().window.makeKeyAndOrderFront(None);
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _: &NSApplication, urls: &NSArray<NSURL>) {
            for path in urls.iter().filter_map(|u| u.path()) {
                self.open_path(Path::new(&path.to_string()));
            }
        }

        #[unsafe(method(applicationDidBecomeActive:))]
        fn did_become_active(&self, _: &NSNotification) {
            self.sync_with_disk();
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            for doc in self.docs() {
                if !self.confirm_discard(&doc) {
                    return NSApplicationTerminateReply::TerminateCancel;
                }
            }
            NSApplicationTerminateReply::TerminateNow
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn secure_state(&self, _: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSWindowDelegate for App {
        // One window: closing it quits, after asking about unsaved files.
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _: &NSWindow) -> bool {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
            false
        }
    }

    unsafe impl NSTextDelegate for App {
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, n: &NSNotification) {
            let Some(object) = n.object() else { return };
            let Some(doc) = self.docs().into_iter().find(|d| std::ptr::addr_eq(&*d.text, &*object)) else {
                return;
            };
            let dirty = !doc.text.string().isEqualToString(&doc.saved.borrow());
            self.set_dirty(&doc, dirty);
            self.schedule_preview();
        }
    }

    unsafe impl NSTextViewDelegate for App {
        #[unsafe(method_id(undoManagerForTextView:))]
        fn undo_manager(&self, view: &NSTextView) -> Option<Retained<NSUndoManager>> {
            self.docs().into_iter().find(|d| std::ptr::eq(&*d.text, view)).map(|d| d.undo.clone())
        }

        #[unsafe(method(textView:clickedOnLink:atIndex:))]
        fn clicked_link(&self, _: &NSTextView, link: &AnyObject, _: NSUInteger) -> bool {
            if let Some(link) = link.downcast_ref::<NSString>() {
                self.follow_link(&link.to_string());
            }
            true
        }
    }

    unsafe impl NSOutlineViewDataSource for App {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn child_count(&self, _: &NSOutlineView, item: Option<&AnyObject>) -> NSInteger {
            self.children(item).len() as NSInteger
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn child(&self, _: &NSOutlineView, index: NSInteger, item: Option<&AnyObject>) -> Retained<AnyObject> {
            self.children(item)[index as usize].clone().into_super().into()
        }

        #[unsafe(method(outlineView:isItemExpandable:))]
        fn is_expandable(&self, _: &NSOutlineView, item: &AnyObject) -> bool {
            item.downcast_ref::<Node>().is_some_and(|n| n.is_group() || n.is_dir())
        }

        /// Files and folders in the tree can be dragged. Section headers can't.
        #[unsafe(method_id(outlineView:pasteboardWriterForItem:))]
        fn dragged_item(&self, _: &NSOutlineView, item: &AnyObject) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            item.downcast_ref::<Node>().and_then(|node| match node.kind() {
                Kind::Dir(path) | Kind::File(path) => Some(ProtocolObject::from_retained(file_url(path))),
                _ => None,
            })
        }

        #[unsafe(method(outlineView:validateDrop:proposedItem:proposedChildIndex:))]
        fn validate_drop(&self, outline: &NSOutlineView, info: &ProtocolObject<dyn NSDraggingInfo>, item: Option<&AnyObject>, _: NSInteger) -> NSDragOperation {
            let on_item = NSOutlineViewDropOnItemIndex as NSInteger;
            if dragdrop::blocked(self.mtm()) {
                return NSDragOperation::None;
            }
            match self.planned_drop(info, item) {
                Some(Drop::Open(_)) => {
                    unsafe { outline.setDropItem_dropChildIndex(None, on_item) };
                    dragdrop::open_operation(info)
                }
                Some(Drop::Move { target, .. }) => {
                    // Highlight the folder the item would land in.
                    unsafe { outline.setDropItem_dropChildIndex(Some(&target), on_item) };
                    info.draggingSourceOperationMask() & NSDragOperation::Move
                }
                None => NSDragOperation::None,
            }
        }

        #[unsafe(method(outlineView:acceptDrop:item:childIndex:))]
        fn accept_drop(&self, _: &NSOutlineView, info: &ProtocolObject<dyn NSDraggingInfo>, item: Option<&AnyObject>, _: NSInteger) -> bool {
            self.start_drop(self.planned_drop(info, item))
        }
    }

    unsafe impl NSControlTextEditingDelegate for App {}

    unsafe impl NSOutlineViewDelegate for App {
        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn cell(&self, _: &NSOutlineView, _: Option<&NSTableColumn>, item: &AnyObject) -> Option<Retained<NSView>> {
            item.downcast_ref::<Node>().map(|n| self.build_cell(n))
        }

        #[unsafe(method(outlineView:isGroupItem:))]
        fn is_group(&self, _: &NSOutlineView, item: &AnyObject) -> bool {
            item.downcast_ref::<Node>().is_some_and(Node::is_group)
        }

        #[unsafe(method(outlineView:shouldSelectItem:))]
        fn should_select(&self, _: &NSOutlineView, item: &AnyObject) -> bool {
            item.downcast_ref::<Node>().is_some_and(|n| !n.is_group())
        }
    }

    unsafe impl NSToolbarDelegate for App {
        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(&self, _: &NSToolbar) -> Retained<NSArray<NSString>> {
            toolbar_items()
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(&self, _: &NSToolbar) -> Retained<NSArray<NSString>> {
            toolbar_items()
        }

        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn toolbar_item(&self, _: &NSToolbar, id: &NSString, _: bool) -> Option<Retained<NSToolbarItem>> {
            (id.to_string() == PREVIEW_ITEM).then(|| self.preview_button(id))
        }
    }

    unsafe impl NSMenuItemValidation for App {
        /// Shortcuts must not act on documents behind an open dialog.
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, _: &NSMenuItem) -> bool {
            !dragdrop::blocked(self.mtm())
        }
    }

    impl App {
        #[unsafe(method(newDocument:))]
        fn on_new(&self, _: Option<&AnyObject>) {
            self.new_doc();
        }

        #[unsafe(method(openDocument:))]
        fn on_open(&self, _: Option<&AnyObject>) {
            self.run_open_panel(false);
        }

        #[unsafe(method(openFolder:))]
        fn on_open_folder(&self, _: Option<&AnyObject>) {
            self.run_open_panel(true);
        }

        #[unsafe(method(saveDocument:))]
        fn on_save(&self, _: Option<&AnyObject>) {
            if let Some(doc) = self.active() {
                self.save(&doc);
            }
        }

        #[unsafe(method(saveDocumentAs:))]
        fn on_save_as(&self, _: Option<&AnyObject>) {
            if let Some(doc) = self.active() {
                self.save_as(&doc);
            }
        }

        #[unsafe(method(closeDocument:))]
        fn on_close(&self, _: Option<&AnyObject>) {
            let Some(doc) = self.active() else { return };
            if self.docs().len() == 1 && doc.is_blank() {
                self.ui().window.performClose(None);
            } else if self.confirm_discard(&doc) {
                self.close(&doc);
            }
        }

        #[unsafe(method(togglePreview:))]
        fn on_toggle_preview(&self, _: Option<&AnyObject>) {
            if let Some(doc) = self.active() {
                // From the full preview, this brings the editor back beside it.
                let was_reading = doc.reading.get();
                doc.preview.set(was_reading || !doc.preview.get());
                if was_reading {
                    self.set_reading(&doc, false);
                }
                self.show_preview(&doc);
                self.focus(&doc);
            }
        }

        #[unsafe(method(toggleReading:))]
        fn on_toggle_reading(&self, _: Option<&AnyObject>) {
            if let Some(doc) = self.active() {
                self.set_reading(&doc, !doc.reading.get());
                self.show_preview(&doc);
                self.focus(&doc);
            }
        }

        #[unsafe(method(openDropped:))]
        fn on_open_dropped(&self, urls: &NSArray<NSURL>) {
            #[allow(deprecated)] // Its replacement needs macOS 14.
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
            for path in urls.iter().filter_map(|u| u.path()) {
                self.open_path(Path::new(&path.to_string()));
            }
        }

        /// Takes the item to move and the folder to put it in.
        #[unsafe(method(moveDropped:))]
        fn on_move_dropped(&self, urls: &NSArray<NSURL>) {
            let paths: Vec<_> = urls.iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
            if let [from, dir] = &paths[..] {
                self.move_item(from, dir);
            }
        }

        #[unsafe(method(sidebarClicked:))]
        fn on_sidebar_click(&self, _: Option<&AnyObject>) {
            let outline = &self.ui().outline;
            let Some(item) = outline.itemAtRow(outline.clickedRow()) else { return };
            let Some(node) = item.downcast_ref::<Node>() else { return };
            match node.kind() {
                Kind::Doc(doc) => {
                    if let Some(doc) = doc.upgrade() {
                        self.activate(&doc);
                    }
                }
                Kind::File(path) => {
                    self.open_path(path);
                    self.select(node);
                }
                Kind::Dir(_) => unsafe {
                    if outline.isItemExpanded(Some(&item)) {
                        outline.collapseItem(Some(&item));
                    } else {
                        outline.expandItem(Some(&item));
                    }
                },
                Kind::OpenFiles | Kind::Root(_) => {}
            }
        }

        /// Images and blocks are sized to the pane, so redo them when it changes.
        #[unsafe(method(panesResized:))]
        fn on_panes_resized(&self, _: &NSNotification) {
            let width = self.ui().preview.frame().size.width;
            if self.ivars().preview_width.replace(width) != width {
                self.schedule_preview();
            }
        }

        #[unsafe(method(renderPreview))]
        fn on_render_preview(&self) {
            if let Some(doc) = self.active() {
                self.render_preview(&doc);
            }
        }
    }
);

// State. Accessors hand out clones so that no `RefCell` stays borrowed while AppKit
// runs, because AppKit can call straight back into the delegate.
impl App {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        unsafe { msg_send![super(this), init] }
    }

    fn ui(&self) -> &Ui {
        self.ivars().ui.get().expect("built at launch")
    }

    fn docs(&self) -> Vec<Rc<Doc>> {
        self.ivars().docs.borrow().clone()
    }

    fn active(&self) -> Option<Rc<Doc>> {
        self.ivars().active.borrow().clone()
    }

    fn root(&self) -> Option<Retained<Node>> {
        self.ivars().root.borrow().clone()
    }

    fn root_path(&self) -> Option<PathBuf> {
        match self.root()?.kind() {
            Kind::Root(p) => Some(p.clone()),
            _ => None,
        }
    }

    fn open_files(&self) -> &Retained<Node> {
        self.ivars().open_files.get_or_init(|| Node::new(Kind::OpenFiles))
    }

    fn children(&self, item: Option<&AnyObject>) -> Vec<Retained<Node>> {
        let Some(item) = item else {
            return std::iter::once(self.open_files().clone()).chain(self.root()).collect();
        };
        let Some(node) = item.downcast_ref::<Node>() else { return Vec::new() };
        match node.kind() {
            Kind::OpenFiles => self.docs().iter().map(|d| d.node().retain()).collect(),
            _ => node.children(),
        }
    }
}

// Documents.
impl App {
    fn make_doc(&self) -> Rc<Doc> {
        let mtm = self.mtm();
        let (scroll, text) = text_pane(mtm);
        text.setRichText(false);
        text.setAllowsUndo(true);
        // Prose helpers silently rewrite what is typed, which breaks code and Markdown.
        text.setAutomaticQuoteSubstitutionEnabled(false);
        text.setAutomaticDashSubstitutionEnabled(false);
        text.setAutomaticTextReplacementEnabled(false);
        text.setAutomaticSpellingCorrectionEnabled(false);
        text.setAutomaticLinkDetectionEnabled(false);
        text.setAutomaticDataDetectionEnabled(false);
        text.setSmartInsertDeleteEnabled(false);
        let font = NSFont::monospacedSystemFontOfSize_weight(13.0, unsafe { NSFontWeightRegular });
        let style = NSMutableParagraphStyle::new();
        style.setTabStops(Some(&NSArray::new()));
        style.setDefaultTabInterval(font.maximumAdvancement().width * 4.0);
        style.setLineSpacing(2.0);
        text.setDefaultParagraphStyle(Some(&style));
        let attributes = NSMutableDictionary::<NSString, AnyObject>::new();
        unsafe {
            attributes.insert(NSFontAttributeName, &font);
            attributes.insert(NSForegroundColorAttributeName, &NSColor::textColor());
            attributes.insert(NSParagraphStyleAttributeName, &style);
            text.setTypingAttributes(&attributes);
        }
        // Lay out only what is visible, so large files open quickly.
        if let Some(layout) = unsafe { text.layoutManager() } {
            layout.setAllowsNonContiguousLayout(true);
        }
        text.setDelegate(Some(ProtocolObject::from_ref(self)));

        let doc = Rc::new(Doc {
            path: RefCell::new(None),
            node: OnceCell::new(),
            scroll,
            text,
            undo: NSUndoManager::new(mtm),
            saved: RefCell::new(NSString::new()),
            stamp: Cell::new(None),
            crlf: Cell::new(false),
            dirty: Cell::new(false),
            preview: Cell::new(false),
            reading: Cell::new(false),
        });
        let _ = doc.node.set(Node::new(Kind::Doc(Rc::downgrade(&doc))));
        doc
    }

    fn new_doc(&self) {
        let doc = self.make_doc();
        self.ivars().docs.borrow_mut().push(doc.clone());
        self.reload_sidebar();
        self.activate(&doc);
    }

    /// Opens a file, or shows a folder in the sidebar.
    fn open_path(&self, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if path.is_dir() {
            self.open_folder(path);
            return;
        }
        if let Some(doc) = self.doc_at(&path) {
            self.activate(&doc);
            return;
        }
        let doc = self.make_doc();
        if let Err(e) = doc.load(&path) {
            self.warn(&format!("Couldn’t open “{}”.", file_name(&path)), &e.to_string());
            return;
        }
        let markdown = file::is_markdown(&path);
        doc.preview.set(markdown);
        doc.reading.set(
            markdown && NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(OPEN_RENDERED)),
        );
        *doc.path.borrow_mut() = Some(path);

        // Take the place of an untouched new file. It is dropped after the reload.
        let blank = self.active().filter(|d| d.is_blank());
        {
            let mut docs = self.ivars().docs.borrow_mut();
            if let Some(blank) = &blank {
                docs.retain(|d| !Rc::ptr_eq(d, blank));
            }
            docs.push(doc.clone());
        }
        self.reload_sidebar();
        self.activate(&doc);
    }

    fn open_folder(&self, path: PathBuf) {
        let root = Node::new(Kind::Root(path));
        let _old = self.ivars().root.replace(Some(root.clone()));
        self.reload_sidebar();
        unsafe { self.ui().outline.expandItem(Some(&root)) };
        self.select_active();
    }

    /// Items dragged within the tree move. Anything from outside opens, and so does a
    /// tree item dropped on the list of open files.
    fn planned_drop(&self, info: &ProtocolObject<dyn NSDraggingInfo>, item: Option<&AnyObject>) -> Option<Drop> {
        let outline = &self.ui().outline;
        let urls = dragdrop::files(info)?;
        let internal = info.draggingSource().is_some_and(|s| std::ptr::addr_eq(&*s, &**outline));
        if !internal {
            return Some(Drop::Open(urls));
        }
        let target = match item.and_then(|i| i.downcast_ref::<Node>()) {
            None => self.root()?,
            Some(node) => match node.kind() {
                Kind::OpenFiles | Kind::Doc(_) => return Some(Drop::Open(urls)),
                Kind::Root(_) | Kind::Dir(_) => node.retain(),
                Kind::File(_) => unsafe { outline.parentForItem(item) }?.downcast().ok()?,
            },
        };
        let from = PathBuf::from(urls.firstObject()?.path()?.to_string());
        let dir = target.path()?;
        // Not where it already is, and not a folder into itself.
        let useful = from.parent() != Some(dir) && !dir.starts_with(&from);
        useful.then_some(Drop::Move { from, target })
    }

    fn start_drop(&self, drop: Option<Drop>) -> bool {
        let (action, urls) = match drop {
            Some(Drop::Open(urls)) => (sel!(openDropped:), urls),
            Some(Drop::Move { from, target }) => {
                let Some(dir) = target.path() else { return false };
                (sel!(moveDropped:), NSArray::from_retained_slice(&[file_url(&from), file_url(dir)]))
            }
            None => return false,
        };
        // Later, so that an alert can't hold up the drag.
        let _: () = unsafe { msg_send![self, performSelector: action, withObject: &*urls, afterDelay: 0.0f64] };
        true
    }

    /// Moves a file or folder on disk. Open documents follow, unsaved edits included.
    fn move_item(&self, from: &Path, dir: &Path) {
        let Some(name) = from.file_name() else { return };
        // Documents hold resolved paths, so compare with those. A symlink that moves
        // leaves its target, and any document open on it, where they were.
        let resolve = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let old = from.parent().map(resolve).unwrap_or_default().join(name);
        let to = dir.join(name);
        if let Err(e) = file::move_item(from, &to) {
            self.warn(&format!("Couldn’t move “{}”.", file_name(from)), &e);
            return;
        }
        let new = resolve(dir).join(name);
        for doc in self.docs() {
            if let Some(path) = doc.path().and_then(|p| file::moved(&p, &old, &new)) {
                *doc.path.borrow_mut() = Some(path);
            }
        }
        if let Some(doc) = self.active() {
            self.update_title(&doc);
            self.render_preview(&doc); // Relative images may resolve differently.
        }
        self.refresh_folder();
        self.reveal(&to);
    }

    /// Expands the tree down to a path and selects it.
    fn reveal(&self, path: &Path) {
        let mut node = self.root();
        while let Some(current) = node {
            if current.path() == Some(path) {
                self.select(&current);
                return;
            }
            unsafe { self.ui().outline.expandItem(Some(&current)) };
            node = current.children().into_iter().find(|c| c.path().is_some_and(|p| path.starts_with(p)));
        }
    }

    fn doc_at(&self, path: &Path) -> Option<Rc<Doc>> {
        self.docs().into_iter().find(|d| d.path.borrow().as_deref() == Some(path))
    }

    /// Returns whether the file was written.
    fn save(&self, doc: &Rc<Doc>) -> bool {
        let Some(path) = doc.path() else { return self.save_as(doc) };
        let now = file::stamp(&path);
        if now.is_some()
            && now != doc.stamp.get()
            && !self.ask(
                &format!("“{}” was changed by another application.", file_name(&path)),
                "Saving will replace those changes with yours.",
                "Replace",
            )
        {
            return false;
        }
        self.write(doc, &path, now)
    }

    fn save_as(&self, doc: &Rc<Doc>) -> bool {
        let panel = NSSavePanel::savePanel(self.mtm());
        let current = doc.path();
        let name = current.as_deref().map_or_else(|| "Untitled.md".into(), file_name);
        panel.setNameFieldStringValue(&NSString::from_str(&name));
        let dir = current.as_deref().and_then(Path::parent).map(Path::to_path_buf).or_else(|| self.root_path());
        if let Some(dir) = dir {
            panel.setDirectoryURL(Some(&file_url(&dir)));
        }
        if panel.runModal() != NSModalResponseOK {
            return false;
        }
        let Some(path) = panel.URL().and_then(|u| u.path()) else { return false };
        let chosen = PathBuf::from(path.to_string());
        let path = file::resolve(&chosen);
        // The panel asked about the link's name, not about the file it leads to. A link that
        // leads nowhere is still a link after resolving, and `write` refuses it.
        if chosen.is_symlink()
            && !path.is_symlink()
            && !self.ask(
                &format!("“{}” is a link to another file.", file_name(&chosen)),
                &format!("Saving will replace this file:\n{}", path.display()),
                "Replace",
            )
        {
            return false;
        }
        if self.doc_at(&path).is_some_and(|other| !Rc::ptr_eq(&other, doc)) {
            self.warn(
                &format!("“{}” is already open.", file_name(&path)),
                "Close it first, or save under another name.",
            );
            return false;
        }
        // The panel has already asked about replacing an existing file.
        self.write(doc, &path, file::stamp(&path))
    }

    /// Writes to a resolved path, replacing only the `expected` file.
    fn write(&self, doc: &Rc<Doc>, path: &Path, expected: Option<file::Stamp>) -> bool {
        let contents = doc.text.string().copy();
        let text = contents.to_string();
        let result = if text.is_empty() && contents.length() > 0 {
            // Not representable as UTF-8. Never replace a file with nothing.
            Err(std::io::Error::other("The text could not be converted to UTF-8."))
        } else {
            file::save(path, &text, doc.crlf.get(), expected)
        };
        let stamp = match result {
            Ok(stamp) => stamp,
            Err(e) => {
                let detail = format!("{e}\n\nYour text is still here. You can use Save As to keep it somewhere else.");
                self.warn(&format!("Couldn’t save “{}”.", file_name(path)), &detail);
                return false;
            }
        };
        doc.text.breakUndoCoalescing();
        *doc.saved.borrow_mut() = contents;
        doc.stamp.set(Some(stamp));
        let was_markdown = doc.path().is_some_and(|p| file::is_markdown(&p));
        if !was_markdown && file::is_markdown(path) {
            doc.preview.set(true);
        }
        *doc.path.borrow_mut() = Some(path.to_path_buf());
        doc.dirty.set(false);
        self.refresh_folder();
        if self.active().is_some_and(|a| Rc::ptr_eq(&a, doc)) {
            self.update_title(doc);
            self.show_preview(doc);
        }
        true
    }

    /// Offers to save unsaved edits. Returns false if the user cancelled.
    fn confirm_discard(&self, doc: &Rc<Doc>) -> bool {
        if !doc.dirty.get() {
            return true;
        }
        self.activate(doc);
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(&NSString::from_str(&format!(
            "Do you want to save the changes you made to “{}”?",
            doc.name()
        )));
        alert.setInformativeText(&NSString::from_str("Your changes will be lost if you don’t save them."));
        alert.addButtonWithTitle(&NSString::from_str("Save"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.addButtonWithTitle(&NSString::from_str("Don’t Save")).setHasDestructiveAction(true);
        let choice = alert.runModal();
        if choice == NSAlertFirstButtonReturn {
            self.save(doc)
        } else {
            choice == NSAlertThirdButtonReturn
        }
    }

    fn close(&self, doc: &Rc<Doc>) {
        let docs = self.docs();
        let Some(index) = docs.iter().position(|d| Rc::ptr_eq(d, doc)) else { return };
        self.ivars().docs.borrow_mut().remove(index);
        let docs = self.docs();
        self.reload_sidebar();
        match docs.get(index).or(docs.last()) {
            Some(next) => self.activate(next),
            None => self.new_doc(),
        }
    }

    fn set_dirty(&self, doc: &Doc, dirty: bool) {
        if doc.dirty.replace(dirty) != dirty {
            self.ui().window.setDocumentEdited(dirty);
            unsafe { self.ui().outline.reloadItem(Some(doc.node())) };
        }
    }

    /// Picks up changes made by other programs. Unsaved edits are never touched.
    fn sync_with_disk(&self) {
        for doc in self.docs() {
            let Some(path) = doc.path() else { continue };
            let now = file::stamp(&path);
            if now.is_none() || now == doc.stamp.get() || doc.dirty.get() {
                continue;
            }
            let selection = NSText::selectedRange(&doc.text);
            if doc.load(&path).is_ok() {
                let length = doc.text.string().length();
                doc.text.setSelectedRange(NSRange::new(selection.location.min(length), 0));
                if self.active().is_some_and(|a| Rc::ptr_eq(&a, &doc)) {
                    self.render_preview(&doc);
                }
            }
        }
        self.refresh_folder();
    }

    fn follow_link(&self, link: &str) {
        if markdown::is_web_link(link) {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(link)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
            return;
        }
        let base = self.active().and_then(|d| d.path()).and_then(|p| p.parent().map(Path::to_path_buf));
        if let Some(path) = markdown::local_path(link, base.as_deref()).filter(|p| p.is_file()) {
            self.open_path(&path);
        }
    }
}

// Views.
impl App {
    fn activate(&self, doc: &Rc<Doc>) {
        let ui = self.ui();
        let previous = self.ivars().active.replace(Some(doc.clone()));
        if !previous.is_some_and(|p| Rc::ptr_eq(&p, doc)) {
            for view in ui.editor.subviews().iter() {
                view.removeFromSuperview();
            }
            doc.scroll.setFrame(ui.editor.bounds());
            ui.editor.addSubview(&doc.scroll);
            self.show_preview(doc);
            if let Some(scroll) = ui.preview.enclosingScrollView() {
                scroll_to(&scroll, NSPoint::new(0.0, -scroll.contentInsets().top));
            }
        }
        self.update_title(doc);
        self.select_active();
        self.focus(doc);
    }

    /// Gives the keyboard to the visible pane, so typing never edits hidden text.
    fn focus(&self, doc: &Doc) {
        let ui = self.ui();
        ui.window.makeFirstResponder(Some(if doc.reading.get() { &ui.preview } else { &doc.text }));
    }

    fn update_title(&self, doc: &Doc) {
        let window = &self.ui().window;
        let path = doc.path();
        window.setTitle(&NSString::from_str(&doc.name()));
        let folder = path.as_deref().and_then(Path::parent).map(|p| {
            NSString::from_str(&p.to_string_lossy()).stringByAbbreviatingWithTildeInPath()
        });
        window.setSubtitle(&folder.unwrap_or_default());
        window.setRepresentedURL(path.as_deref().map(file_url).as_deref());
        window.setDocumentEdited(doc.dirty.get());
    }

    fn show_preview(&self, doc: &Doc) {
        let ui = self.ui();
        let reading = doc.reading.get();
        let show = reading || doc.preview.get();
        let was_split = !ui.editor_item.isCollapsed() && !ui.preview_item.isCollapsed();
        // Reveal before hiding, so that one of the two is always there.
        for hide in [false, true] {
            for (item, hidden) in [(&ui.editor_item, reading), (&ui.preview_item, !show)] {
                if hidden == hide && item.isCollapsed() != hide {
                    item.setCollapsed(hide);
                }
            }
        }
        let split = ui.split.splitView();
        split.layoutSubtreeIfNeeded();
        if show && !reading && !was_split {
            // Share the space evenly between the editor and the preview.
            let left = ui.editor.convertRect_toView(ui.editor.bounds(), Some(&split)).origin.x;
            split.setPosition_ofDividerAtIndex(left + (split.bounds().size.width - left) / 2.0, 1);
        }
        self.update_preview_button(reading);
        self.render_preview(doc);
    }

    fn schedule_preview(&self) {
        unsafe {
            let none: Option<&AnyObject> = None;
            let action: Sel = sel!(renderPreview);
            let _: () = msg_send![
                NSObject::class(),
                cancelPreviousPerformRequestsWithTarget: self,
                selector: action,
                object: none
            ];
            let _: () = msg_send![self, performSelector: action, withObject: none, afterDelay: PREVIEW_DELAY];
        }
    }

    fn render_preview(&self, doc: &Doc) {
        if !doc.preview.get() && !doc.reading.get() {
            return;
        }
        let view = &self.ui().preview;
        let path = doc.path();
        let inset = view.textContainerInset().width + 5.0;
        let width = (view.bounds().size.width - inset * 2.0).max(100.0);
        // Images load by themselves, so only from places that are the user's own.
        let folders: Vec<_> = self.root_path().into_iter().chain(std::env::home_dir()).collect();
        let base = path.as_deref().and_then(Path::parent);
        let rendered = markdown::render(&doc.text.string().to_string(), base, &folders, width);
        let Some(scroll) = view.enclosingScrollView() else { return };
        let mut position = scroll.contentView().bounds().origin;
        // Resizing keeps the first line at the top but scrolls the margin above it away.
        let top = -scroll.contentInsets().top;
        if position.y <= top + view.textContainerInset().height {
            position.y = top;
        }
        // Swap the storage rather than copying into the old one, which takes quadratic
        // time. Then lay out as far as the visible part, so it can stay in place.
        unsafe {
            if let (Some(layout), Some(container)) = (view.layoutManager(), view.textContainer()) {
                layout.replaceTextStorage(&rendered);
                let visible = NSRect::new(NSPoint::ZERO, NSSize::new(
                    container.size().width,
                    position.y.max(0.0) + scroll.bounds().size.height,
                ));
                layout.ensureLayoutForBoundingRect_inTextContainer(visible, &container);
            }
        }
        // Layout managers don't retain their storage.
        self.ivars().preview_text.replace(Some(rendered));
        scroll_to(&scroll, position);
    }

    fn reload_sidebar(&self) {
        self.ui().outline.reloadData();
        unsafe { self.ui().outline.expandItem(Some(self.open_files())) };
    }

    fn refresh_folder(&self) {
        let selected = self.selected();
        let mut old = Vec::new();
        if let Some(root) = self.root() {
            root.rescan(&mut old);
        }
        self.reload_sidebar();
        match selected {
            Some(node) if self.ui().outline_row(&node) >= 0 => self.select(&node),
            _ => self.select_active(),
        }
    }

    fn selected(&self) -> Option<Retained<Node>> {
        let outline = &self.ui().outline;
        outline.itemAtRow(outline.selectedRow())?.downcast().ok()
    }

    fn select_active(&self) {
        if let Some(doc) = self.active() {
            self.select(doc.node());
        }
    }

    fn select(&self, node: &Node) {
        let row = self.ui().outline_row(node);
        if row >= 0 {
            let rows = NSIndexSet::indexSetWithIndex(row as NSUInteger);
            self.ui().outline.selectRowIndexes_byExtendingSelection(&rows, false);
        }
    }

    fn run_open_panel(&self, folder: bool) {
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setCanChooseFiles(!folder);
        panel.setCanChooseDirectories(folder);
        panel.setAllowsMultipleSelection(!folder);
        if panel.runModal() == NSModalResponseOK {
            for path in panel.URLs().iter().filter_map(|u| u.path()) {
                self.open_path(Path::new(&path.to_string()));
            }
        }
    }

    fn warn(&self, message: &str, detail: &str) {
        let alert = NSAlert::new(self.mtm());
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(message));
        alert.setInformativeText(&NSString::from_str(detail));
        alert.runModal();
    }

    fn ask(&self, message: &str, detail: &str, action: &str) -> bool {
        let alert = NSAlert::new(self.mtm());
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(message));
        alert.setInformativeText(&NSString::from_str(detail));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.addButtonWithTitle(&NSString::from_str(action)).setHasDestructiveAction(true);
        alert.runModal() == NSAlertSecondButtonReturn
    }

    fn build_cell(&self, node: &Node) -> Retained<NSView> {
        let mtm = self.mtm();
        let (title, icon) = match node.kind() {
            Kind::OpenFiles => ("Open Files".to_string(), None),
            Kind::Root(p) => (file_name(p), None),
            Kind::Dir(p) => (file_name(p), Some("folder")),
            Kind::File(p) => (file_name(p), Some(file_icon(p))),
            Kind::Doc(doc) => match doc.upgrade() {
                Some(d) => {
                    let icon = d.path().map_or("doc", |p| file_icon(&p));
                    (d.name(), Some(if d.dirty.get() { "circle.fill" } else { icon }))
                }
                None => (String::new(), None),
            },
        };
        let cell = NSTableCellView::new(mtm);
        let label = NSTextField::labelWithString(&NSString::from_str(&title), mtm);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        label.setTranslatesAutoresizingMaskIntoConstraints(false);
        label.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        cell.addSubview(&label);
        unsafe { cell.setTextField(Some(&label)) };
        let mut constraints = vec![
            label.centerYAnchor().constraintEqualToAnchor(&cell.centerYAnchor()),
            label.trailingAnchor().constraintLessThanOrEqualToAnchor_constant(&cell.trailingAnchor(), -4.0),
        ];
        if let Some(image) = icon.and_then(|name| symbol(name, name)) {
            let view = NSImageView::imageViewWithImage(&image, mtm);
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
            cell.addSubview(&view);
            unsafe { cell.setImageView(Some(&view)) };
            constraints.extend([
                view.leadingAnchor().constraintEqualToAnchor_constant(&cell.leadingAnchor(), 2.0),
                view.widthAnchor().constraintEqualToConstant(18.0),
                view.centerYAnchor().constraintEqualToAnchor(&cell.centerYAnchor()),
                label.leadingAnchor().constraintEqualToAnchor_constant(&view.trailingAnchor(), 5.0),
            ]);
        } else {
            constraints.push(label.leadingAnchor().constraintEqualToAnchor_constant(&cell.leadingAnchor(), 2.0));
        }
        NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&constraints));
        cell.into_super()
    }

    fn preview_button(&self, id: &NSString) -> Retained<NSToolbarItem> {
        let item = NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(self.mtm()), id);
        item.setLabel(&NSString::from_str("Preview"));
        style_preview_button(&item, false);
        item.setBordered(true);
        unsafe {
            item.setTarget(Some(self));
            item.setAction(Some(sel!(toggleReading:)));
        }
        item
    }

    /// Changes one document, and how Markdown files opened from now on will start.
    fn set_reading(&self, doc: &Doc, reading: bool) {
        doc.reading.set(reading);
        NSUserDefaults::standardUserDefaults().setBool_forKey(reading, &NSString::from_str(OPEN_RENDERED));
    }

    fn update_preview_button(&self, reading: bool) {
        let Some(toolbar) = self.ui().window.toolbar() else { return };
        for item in toolbar.items().iter().filter(|i| i.itemIdentifier().to_string() == PREVIEW_ITEM) {
            style_preview_button(&item, reading);
        }
    }

    fn build_window(&self) {
        let mtm = self.mtm();

        let outline = NSOutlineView::new(mtm);
        let column =
            NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str("name"));
        outline.addTableColumn(&column);
        unsafe { outline.setOutlineTableColumn(Some(&column)) };
        outline.setHeaderView(None);
        outline.setStyle(NSTableViewStyle::SourceList);
        outline.setFloatsGroupRows(false);
        unsafe {
            outline.setDataSource(Some(ProtocolObject::from_ref(self)));
            outline.setDelegate(Some(ProtocolObject::from_ref(self)));
            outline.setTarget(Some(self));
            outline.setAction(Some(sel!(sidebarClicked:)));
            outline.registerForDraggedTypes(&NSArray::from_slice(&[NSPasteboardTypeFileURL]));
        }
        outline.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move | NSDragOperation::Generic, true);
        // Other apps get a copy, so dragging out never removes the original.
        outline.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy, false);
        let outline_scroll = NSScrollView::new(mtm);
        outline_scroll.setDocumentView(Some(&outline));
        outline_scroll.setHasVerticalScroller(true);
        outline_scroll.setDrawsBackground(false);

        let editor = NSView::new(mtm);
        editor.setAutoresizesSubviews(true);

        let (preview_scroll, preview) = text_pane(mtm);
        preview.setEditable(false);
        preview.setTextContainerInset(NSSize::new(20.0, 16.0));
        preview.setDelegate(Some(ProtocolObject::from_ref(self)));

        let split = NSSplitViewController::new(mtm);
        let sidebar_item = NSSplitViewItem::sidebarWithViewController(&controller(&outline_scroll, mtm));
        sidebar_item.setMinimumThickness(170.0);
        sidebar_item.setMaximumThickness(400.0);
        let editor_item = NSSplitViewItem::splitViewItemWithViewController(&controller(&editor, mtm));
        editor_item.setMinimumThickness(260.0);
        let preview_item = NSSplitViewItem::splitViewItemWithViewController(&controller(&preview_scroll, mtm));
        preview_item.setMinimumThickness(260.0);
        // Only the commands hide panes. A pane dragged shut would leave them out of step.
        preview_item.setCanCollapse(false);
        preview_item.setCollapsed(true);
        for item in [&sidebar_item, &editor_item, &preview_item] {
            split.addSplitViewItem(item);
        }

        let size = NSSize::new(1100.0, 720.0);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, size),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTabbingMode(NSWindowTabbingMode::Disallowed);
        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("main"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(self)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        window.setContentViewController(Some(&split));
        window.setToolbar(Some(&toolbar));
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setContentSize(size);
        window.setContentMinSize(NSSize::new(480.0, 300.0));
        window.center();
        window.setFrameAutosaveName(&NSString::from_str("main"));
        window.setDelegate(Some(ProtocolObject::from_ref(self)));

        let split_view = split.splitView();
        let ui = Ui { window, split, outline, editor, editor_item, preview_item, preview };
        assert!(self.ivars().ui.set(ui).is_ok(), "the window is built once");
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                sel!(panesResized:),
                Some(NSSplitViewDidResizeSubviewsNotification),
                Some(&split_view),
            );
        }
    }

    fn build_menu(&self) {
        let mtm = self.mtm();
        let shift = NSEventModifierFlags::Command | NSEventModifierFlags::Shift;
        let command = NSEventModifierFlags::Command;
        let main = NSMenu::new(mtm);
        let add = |title: &str, items: &[Option<(&str, Sel, &str, NSEventModifierFlags)>]| {
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
            for item in items {
                match item {
                    None => menu.addItem(&NSMenuItem::separatorItem(mtm)),
                    Some((title, action, key, modifiers)) => {
                        let item = unsafe {
                            menu.addItemWithTitle_action_keyEquivalent(
                                &NSString::from_str(title),
                                Some(*action),
                                &NSString::from_str(key),
                            )
                        };
                        item.setKeyEquivalentModifierMask(*modifiers);
                    }
                }
            }
            let holder = NSMenuItem::new(mtm);
            holder.setSubmenu(Some(&menu));
            main.addItem(&holder);
        };
        add(
            "SublimeMD",
            &[
                Some(("About SublimeMD", sel!(orderFrontStandardAboutPanel:), "", command)),
                None,
                Some(("Hide SublimeMD", sel!(hide:), "h", command)),
                None,
                Some(("Quit SublimeMD", sel!(terminate:), "q", command)),
            ],
        );
        add(
            "File",
            &[
                Some(("New", sel!(newDocument:), "n", command)),
                Some(("Open…", sel!(openDocument:), "o", command)),
                Some(("Open Folder…", sel!(openFolder:), "o", shift)),
                None,
                Some(("Close", sel!(closeDocument:), "w", command)),
                Some(("Save", sel!(saveDocument:), "s", command)),
                Some(("Save As…", sel!(saveDocumentAs:), "s", shift)),
            ],
        );
        add(
            "Edit",
            &[
                Some(("Undo", sel!(undo:), "z", command)),
                Some(("Redo", sel!(redo:), "z", shift)),
                None,
                Some(("Cut", sel!(cut:), "x", command)),
                Some(("Copy", sel!(copy:), "c", command)),
                Some(("Paste", sel!(paste:), "v", command)),
                Some(("Select All", sel!(selectAll:), "a", command)),
            ],
        );
        add(
            "View",
            &[
                Some(("Toggle Sidebar", sel!(toggleSidebar:), "s", command | NSEventModifierFlags::Control)),
                Some(("Toggle Side Preview", sel!(togglePreview:), "p", shift)),
                Some(("Toggle Full Preview", sel!(toggleReading:), "p", command | NSEventModifierFlags::Option)),
            ],
        );
        add(
            "Window",
            &[
                Some(("Minimize", sel!(performMiniaturize:), "m", command)),
                Some(("Zoom", sel!(performZoom:), "", command)),
            ],
        );
        NSApplication::sharedApplication(mtm).setMainMenu(Some(&main));
    }
}

impl Ui {
    /// Row of a sidebar item, or -1 if it isn't visible.
    fn outline_row(&self, node: &Node) -> NSInteger {
        unsafe { self.outline.rowForItem(Some(node)) }
    }
}

/// Scrolls to an exact clip position, which is negative under the toolbar.
fn scroll_to(scroll: &NSScrollView, position: NSPoint) {
    let clip = scroll.contentView();
    clip.scrollToPoint(position);
    scroll.reflectScrolledClipView(&clip);
}

/// A vertically scrolling text view that wraps at the pane's width.
fn text_pane(mtm: MainThreadMarker) -> (Retained<NSScrollView>, Retained<NSTextView>) {
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    let text = dragdrop::TextView::new(mtm).into_super();
    text.setMinSize(NSSize::ZERO);
    text.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
    text.setVerticallyResizable(true);
    text.setHorizontallyResizable(false);
    text.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    text.setTextContainerInset(NSSize::new(10.0, 12.0));
    text.setBackgroundColor(&NSColor::textBackgroundColor());
    unsafe {
        if let Some(container) = text.textContainer() {
            container.setWidthTracksTextView(true);
        }
    }
    scroll.setDocumentView(Some(&text));
    (scroll, text)
}

fn controller(view: &NSView, mtm: MainThreadMarker) -> Retained<NSViewController> {
    let c = NSViewController::new(mtm);
    c.setView(view);
    c
}

fn toolbar_items() -> Retained<NSArray<NSString>> {
    unsafe {
        NSArray::from_slice(&[
            NSToolbarToggleSidebarItemIdentifier,
            NSToolbarSidebarTrackingSeparatorItemIdentifier,
            NSToolbarFlexibleSpaceItemIdentifier,
            &NSString::from_str(PREVIEW_ITEM),
        ])
    }
}

fn symbol(name: &str, description: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(description)),
    )
}

/// An eye to read the document, or a pencil to go back to editing it.
fn style_preview_button(item: &NSToolbarItem, reading: bool) {
    let (icon, tip) = if reading { ("pencil", "Back to editing") } else { ("eye", "Show the rendered document") };
    item.setImage(symbol(icon, tip).as_deref());
    item.setToolTip(Some(&NSString::from_str(tip)));
}

fn file_icon(path: &Path) -> &'static str {
    if file::is_markdown(path) { "doc.richtext" } else { "doc.text" }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

fn main() {
    let mtm = MainThreadMarker::new().expect("main runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = App::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}
