//! The items shown in the sidebar outline.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Weak;

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};

use crate::Doc;

pub enum Kind {
    OpenFiles,
    /// The opened folder, shown as a section header.
    Root(PathBuf),
    Dir(PathBuf),
    File(PathBuf),
    Doc(Weak<Doc>),
}

pub struct NodeIvars {
    pub kind: Kind,
    /// Folder contents, read the first time they are needed.
    children: RefCell<Option<Vec<Retained<Node>>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SMDNode"]
    #[ivars = NodeIvars]
    pub struct Node;
);

impl Node {
    pub fn new(kind: Kind) -> Retained<Self> {
        let this = Self::alloc().set_ivars(NodeIvars { kind, children: RefCell::new(None) });
        unsafe { msg_send![super(this), init] }
    }

    pub fn kind(&self) -> &Kind {
        &self.ivars().kind
    }

    pub fn is_group(&self) -> bool {
        matches!(self.kind(), Kind::OpenFiles | Kind::Root(_))
    }

    fn dir(&self) -> Option<&Path> {
        match self.kind() {
            Kind::Root(p) | Kind::Dir(p) => Some(p),
            _ => None,
        }
    }

    /// Where a file or folder in the tree is on disk.
    pub fn path(&self) -> Option<&Path> {
        match self.kind() {
            Kind::File(p) => Some(p),
            _ => self.dir(),
        }
    }

    pub fn is_dir(&self) -> bool {
        self.dir().is_some()
    }

    pub fn children(&self) -> Vec<Retained<Node>> {
        let Some(dir) = self.dir() else { return Vec::new() };
        self.ivars()
            .children
            .borrow_mut()
            .get_or_insert_with(|| list(dir).into_iter().map(Node::new).collect())
            .clone()
    }

    /// Re-reads every folder already loaded. Unchanged entries keep their node, so
    /// the outline keeps them expanded. Replaced nodes go to `old`, which the caller
    /// must keep alive until the outline has reloaded.
    pub fn rescan(&self, old: &mut Vec<Retained<Node>>) {
        let Some(dir) = self.dir() else { return };
        let Some(before) = self.ivars().children.borrow_mut().take() else { return };
        let after = list(dir)
            .into_iter()
            .map(|kind| {
                before.iter().find(|n| same(n.kind(), &kind)).cloned().unwrap_or_else(|| Node::new(kind))
            })
            .collect::<Vec<_>>();
        for node in &after {
            node.rescan(old);
        }
        old.extend(before);
        *self.ivars().children.borrow_mut() = Some(after);
    }
}

fn same(a: &Kind, b: &Kind) -> bool {
    match (a, b) {
        (Kind::Dir(a), Kind::Dir(b)) | (Kind::File(a), Kind::File(b)) => a == b,
        _ => false,
    }
}

/// Folder contents: folders first, then files, each alphabetical. A symlink counts as a
/// file and is only followed when clicked: just looking at its target could make macOS
/// connect to a server that whoever made the folder chose.
fn list(dir: &Path) -> Vec<Kind> {
    let mut entries: Vec<(bool, String, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name() != ".git" && e.file_name() != ".DS_Store")
        .map(|e| {
            let path = e.path();
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            (!is_dir, e.file_name().to_string_lossy().to_lowercase(), path)
        })
        .collect();
    entries.sort();
    entries
        .into_iter()
        .map(|(is_file, _, path)| if is_file { Kind::File(path) } else { Kind::Dir(path) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &Node) -> Vec<String> {
        n.children()
            .iter()
            .map(|c| match c.kind() {
                Kind::Dir(p) => format!("{}/", p.file_name().unwrap().to_string_lossy()),
                Kind::File(p) => p.file_name().unwrap().to_string_lossy().into_owned(),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn lists_sorted_and_rescans_keeping_nodes() {
        let dir = std::env::temp_dir().join(format!("smd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("zsub/inner")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("b.md"), "").unwrap();
        fs::write(dir.join("A.txt"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("zsub"), dir.join("link")).unwrap();

        let root = Node::new(Kind::Root(dir.clone()));
        assert_eq!(names(&root), ["zsub/", "A.txt", "b.md", "link"]);
        let sub = root.children()[0].clone();
        assert_eq!(names(&sub), ["inner/"]);

        fs::write(dir.join("zsub/new.md"), "").unwrap();
        fs::remove_file(dir.join("A.txt")).unwrap();
        let mut old = Vec::new();
        root.rescan(&mut old);
        assert_eq!(names(&root), ["zsub/", "b.md", "link"]);
        assert!(std::ptr::eq(&*root.children()[0], &*sub), "folder node must be reused");
        assert_eq!(names(&sub), ["inner/", "new.md"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
