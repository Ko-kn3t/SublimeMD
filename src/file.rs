//! Reading and writing text files without changing anything the user didn't edit.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use objc2_foundation::{NSFileManager, NSString};

/// A file as loaded: `\n` line endings in memory, with the original style remembered.
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub text: String,
    pub crlf: bool,
}

pub fn decode(bytes: Vec<u8>) -> io::Result<Loaded> {
    let text = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "This is not a UTF-8 text file."))?;
    // Normalise only when every line ending is CRLF. Mixed files are left alone so
    // that opening and saving one gives back the same bytes.
    let crlf_count = text.matches("\r\n").count();
    let crlf = crlf_count > 0
        && crlf_count == text.matches('\n').count()
        && crlf_count == text.matches('\r').count();
    let text = if crlf { text.replace("\r\n", "\n") } else { text };
    Ok(Loaded { text, crlf })
}

pub fn encode(text: &str, crlf: bool) -> Vec<u8> {
    if crlf {
        // Pasted text may already contain CRLF, so don't double the CR.
        text.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes()
    } else {
        text.as_bytes().to_vec()
    }
}

/// The largest text file that opens. Reading more could exhaust memory, and unsaved
/// work in other files with it.
const MAX_TEXT: u64 = 256 << 20;

// From <fcntl.h>. The first refuses a symlink anywhere in a path, in the same step as
// opening it, so nobody can swap one in between a check and the use. The second keeps
// a named pipe from blocking the app.
const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
const O_NONBLOCK: i32 = 0x0004;
const ELOOP: i32 = 62;

/// Which file is at a path, and which version of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: SystemTime,
}

impl Stamp {
    fn of(file: &File) -> io::Result<Self> {
        let m = file.metadata()?;
        if !m.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "This is not a regular file."));
        }
        Ok(Stamp { device: m.dev(), inode: m.ino(), size: m.len(), modified: m.modified()? })
    }
}

/// Opens a path that must hold no symlink.
fn open(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    options.custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK).open(path).map_err(|e| match e.raw_os_error() {
        Some(ELOOP) => io::Error::other("A symbolic link is now at this location."),
        _ if e.kind() == io::ErrorKind::AlreadyExists => {
            io::Error::other("Another file or a symbolic link is now at this location.")
        }
        _ => e,
    })
}

/// Reads a regular file of at most `limit` bytes. `path` must hold no symlink.
pub fn read(path: &Path, limit: u64) -> io::Result<(Vec<u8>, Stamp)> {
    let file = open(OpenOptions::new().read(true), path)?;
    let stamp = Stamp::of(&file)?;
    let mut bytes = Vec::new();
    // The file may be growing, so limit the read itself too.
    if stamp.size <= limit {
        file.take(limit + 1).read_to_end(&mut bytes)?;
    }
    if stamp.size > limit || bytes.len() as u64 > limit {
        let message = format!("This file is larger than {} MB.", limit >> 20);
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, message));
    }
    Ok((bytes, stamp))
}

pub fn load(path: &Path) -> io::Result<(Loaded, Stamp)> {
    let (bytes, stamp) = read(path, MAX_TEXT)?;
    Ok((decode(bytes)?, stamp))
}

/// Writes in place, which keeps permissions and extended attributes. `expected` is the
/// file to replace, or `None` to create one. Anything else at `path` is left alone.
pub fn save(path: &Path, text: &str, crlf: bool, expected: Option<Stamp>) -> io::Result<Stamp> {
    let mut options = OpenOptions::new();
    let mut file = open(options.write(true).create_new(expected.is_none()), path)?;
    if expected.is_some_and(|e| Stamp::of(&file).ok() != Some(e)) {
        return Err(io::Error::other("The file changed while it was being saved. Try again."));
    }
    file.set_len(0)?;
    file.write_all(&encode(text, crlf))?;
    Stamp::of(&file)
}

/// The regular file now at a path, or `None` if there is none or a symlink is in the way.
pub fn stamp(path: &Path) -> Option<Stamp> {
    Stamp::of(&open(OpenOptions::new().read(true), path).ok()?).ok()
}

/// The path with every symlink resolved. The last part need not exist yet.
pub fn resolve(path: &Path) -> PathBuf {
    path.canonicalize().ok().or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
        .unwrap_or_else(|| path.to_path_buf())
}

/// Moves a file or folder. Fails, changing nothing, if `to` already exists or if a symlink
/// has taken the place of a folder in either path, which would lead somewhere else.
pub fn move_item(from: &Path, to: &Path) -> Result<(), String> {
    let real = |p: &Path| p.parent().is_some_and(|dir| dir.canonicalize().is_ok_and(|c| c == dir));
    if !real(from) || !real(to) {
        return Err("The folder was replaced by a symbolic link, or no longer exists.".into());
    }
    let text = |p: &Path| NSString::from_str(&p.to_string_lossy());
    NSFileManager::defaultManager()
        .moveItemAtPath_toPath_error(&text(from), &text(to))
        .map_err(|e| e.localizedDescription().to_string())
}

/// Where `path` ends up when `from` moves to `to`, if that affects it.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdown" | "mkd" | "mdx")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// An empty folder with a resolved path, as the app uses.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("smd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let l = decode(bytes.to_vec()).unwrap();
        encode(&l.text, l.crlf)
    }

    #[test]
    fn unedited_files_round_trip_byte_for_byte() {
        for s in ["", "a", "a\nb\n", "a\r\nb\r\n", "a\r\nb\n", "a\rb\r\n", "\u{feff}x\n", "a\0b", "ไทย\n"] {
            assert_eq!(round_trip(s.as_bytes()), s.as_bytes(), "{s:?}");
        }
    }

    #[test]
    fn crlf_is_hidden_in_memory_and_restored() {
        let l = decode(b"a\r\nb".to_vec()).unwrap();
        assert_eq!(l, Loaded { text: "a\nb".into(), crlf: true });
        assert_eq!(encode("a\nb\r\nc", true), b"a\r\nb\r\nc");
    }

    #[test]
    fn binary_is_refused() {
        assert!(decode(vec![0xff, 0xfe, 0x00]).is_err());
    }

    #[test]
    fn saving_never_follows_a_swapped_in_symlink() {
        let dir = folder("swap");
        let (doc, target) = (dir.join("doc.md"), dir.join("target"));
        fs::write(&doc, "text").unwrap();
        let opened = stamp(&doc);
        assert!(opened.is_some());
        fs::remove_file(&doc).unwrap();
        symlink(&target, &doc).unwrap();
        // The link's target doesn't exist: it must not be created.
        assert_eq!(stamp(&doc), None);
        assert!(save(&doc, "evil", false, None).is_err());
        assert!(save(&doc, "evil", false, opened).is_err());
        assert!(!target.exists());
        // It exists: it must not change, or be loaded in place of the document.
        fs::write(&target, "precious").unwrap();
        assert!(save(&doc, "evil", false, None).is_err());
        assert!(save(&doc, "evil", false, opened).is_err());
        assert!(load(&doc).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"precious");
        // The same for a link in place of the folder.
        fs::create_dir(dir.join("real")).unwrap();
        symlink(dir.join("real"), dir.join("linked")).unwrap();
        assert!(save(&dir.join("linked/new.md"), "evil", false, None).is_err());
        assert!(!dir.join("real/new.md").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saving_replaces_only_the_expected_file() {
        let dir = folder("expected");
        let doc = dir.join("doc.md");
        let first = save(&doc, "a long first version", false, None).unwrap();
        assert!(save(&doc, "x", false, None).is_err(), "must not replace an unexpected file");
        let second = save(&doc, "short", false, Some(first)).unwrap();
        assert_eq!(fs::read(&doc).unwrap(), b"short");
        assert_eq!(stamp(&doc), Some(second));
        // Another file with the same size and time is still another file.
        let other = dir.join("other");
        fs::write(&other, "other").unwrap();
        File::options().write(true).open(&other).unwrap().set_modified(second.modified).unwrap();
        fs::rename(&other, &doc).unwrap();
        assert!(save(&doc, "x", false, Some(second)).is_err());
        assert_eq!(fs::read(&doc).unwrap(), b"other");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_regular_files_of_a_sane_size_are_read() {
        let dir = folder("kinds");
        assert!(read(Path::new("/dev/zero"), 10).is_err());
        assert!(read(&dir, 10).is_err());
        let pipe = dir.join("pipe");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        assert!(read(&pipe, 10).is_err());
        assert!(save(&pipe, "x", false, None).is_err());
        let file = dir.join("file");
        fs::write(&file, "0123456789").unwrap();
        assert_eq!(read(&file, 10).unwrap().0, b"0123456789");
        assert!(read(&file, 9).is_err());
        // A sparse file claims a huge size while taking no space.
        File::create(&file).unwrap().set_len(1 << 40).unwrap();
        assert!(load(&file).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolving_handles_links_and_new_files() {
        let dir = folder("resolve");
        fs::create_dir(dir.join("real")).unwrap();
        symlink(dir.join("real"), dir.join("linked")).unwrap();
        assert_eq!(resolve(&dir.join("linked/new.md")), dir.join("real/new.md"));
        assert_eq!(resolve(&dir.join("linked")), dir.join("real"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn moving_never_goes_through_a_symlink() {
        let dir = folder("move-link");
        fs::create_dir(dir.join("outside")).unwrap();
        fs::write(dir.join("a.md"), "a").unwrap();
        symlink(dir.join("outside"), dir.join("drafts")).unwrap();
        assert!(move_item(&dir.join("a.md"), &dir.join("drafts/a.md")).is_err());
        assert!(dir.join("a.md").exists() && !dir.join("outside/a.md").exists());
        // Moving a link itself is fine, and leaves its target alone.
        fs::create_dir(dir.join("sub")).unwrap();
        move_item(&dir.join("drafts"), &dir.join("sub/drafts")).unwrap();
        assert!(dir.join("sub/drafts").is_symlink() && dir.join("outside").is_dir());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn moving_never_overwrites() {
        let dir = folder("move");
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("a.md"), "mine").unwrap();
        fs::write(dir.join("sub/a.md"), "theirs").unwrap();
        assert!(move_item(&dir.join("a.md"), &dir.join("sub/a.md")).is_err());
        assert_eq!(fs::read(dir.join("a.md")).unwrap(), b"mine");
        assert_eq!(fs::read(dir.join("sub/a.md")).unwrap(), b"theirs");
        fs::remove_file(dir.join("sub/a.md")).unwrap();
        move_item(&dir.join("a.md"), &dir.join("sub/a.md")).unwrap();
        assert!(!dir.join("a.md").exists());
        assert_eq!(fs::read(dir.join("sub/a.md")).unwrap(), b"mine");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_follow_a_move() {
        let m = |p: &str| moved(Path::new(p), Path::new("/r/a"), Path::new("/r/b/a"));
        assert_eq!(m("/r/a").unwrap().as_os_str(), "/r/b/a");
        assert_eq!(m("/r/a/x.md"), Some("/r/b/a/x.md".into()));
        assert_eq!(m("/r/abc.md"), None);
    }

    #[test]
    fn markdown_extensions() {
        assert!(is_markdown(Path::new("/a/README.MD")));
        assert!(!is_markdown(Path::new("/a/main.rs")));
        assert!(!is_markdown(Path::new("/a/md")));
    }
}
