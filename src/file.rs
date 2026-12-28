//! Reading and writing text files without changing anything the user didn't edit.

use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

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

pub fn load(path: &Path) -> io::Result<Loaded> {
    decode(fs::read(path)?)
}

/// Writes in place, which keeps permissions, symlinks and extended attributes.
pub fn save(path: &Path, text: &str, crlf: bool) -> io::Result<()> {
    fs::write(path, encode(text, crlf))
}

pub fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdown" | "mkd" | "mdx")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn markdown_extensions() {
        assert!(is_markdown(Path::new("/a/README.MD")));
        assert!(!is_markdown(Path::new("/a/main.rs")));
        assert!(!is_markdown(Path::new("/a/md")));
    }
}
