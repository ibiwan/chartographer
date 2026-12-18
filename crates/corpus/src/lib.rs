//! The snippet corpus on disk.
//!
//! A corpus is a directory containing the marker file [`MARKER`]. The marker
//! currently does nothing but say "this directory is a Chartographer corpus".
//! For now the corpus is a single flat directory.
//!
//! A corpus normally has its own git repository (the corpus repo), separate
//! from Chartographer's own source repository (the tool repo).
//!
//! Filenames are `<id> [tag] [key=value] ... .<ext>`, where the id is short,
//! random and tool-generated. Files that do not parse are still listed (expose,
//! don't enforce), just without an id or tags.

pub mod git;

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

/// The file whose presence makes a directory a corpus.
pub const MARKER: &str = "chartographer.toml";

/// Length of a generated id.
pub const ID_LEN: usize = 6;
const ID_ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// Typst math, `.typ`.
    Formula,
    /// Markdown prose, `.md`.
    Document,
    /// Plain text, `.txt`. Shown as is; nothing to render.
    Text,
    /// Anything else.
    Other,
}

impl Kind {
    pub fn from_ext(ext: &str) -> Self {
        match ext {
            "typ" => Kind::Formula,
            "md" => Kind::Document,
            "txt" => Kind::Text,
            _ => Kind::Other,
        }
    }

    pub fn ext(self) -> Option<&'static str> {
        match self {
            Kind::Formula => Some("typ"),
            Kind::Document => Some("md"),
            Kind::Text => Some("txt"),
            Kind::Other => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tag {
    pub key: String,
    pub value: Option<String>,
}

/// The parts of a conforming filename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedName {
    pub id: String,
    pub tags: Vec<Tag>,
}

/// The start of a file.
#[derive(Debug, Clone, Serialize)]
pub struct Peek {
    /// `None` when the file is not text (not valid UTF-8).
    pub text: Option<String>,
    /// Whole file size in bytes.
    pub size: u64,
    /// Whether `text` stops before the end of the file.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    /// The filename, which is also how the UI addresses the file.
    pub name: String,
    pub kind: Kind,
    /// `None` when the filename does not follow the corpus format.
    pub parsed: Option<ParsedName>,
}

#[derive(Debug)]
pub enum Error {
    /// The directory has no marker file.
    NotACorpus(PathBuf),
    /// The name is not a plain file in the corpus directory.
    BadName(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotACorpus(p) => write!(f, "{} has no {MARKER}", p.display()),
            Error::BadName(n) => write!(f, "not a file in this corpus: {n}"),
            Error::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct Corpus {
    root: PathBuf,
}

impl Corpus {
    /// Open an existing corpus directory.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let root = dir.as_ref().canonicalize()?;
        if root.join(MARKER).is_file() {
            Ok(Self { root })
        } else {
            Err(Error::NotACorpus(root))
        }
    }

    /// Make `dir` a corpus by writing the marker file (if missing), then open it.
    pub fn init(dir: impl AsRef<Path>) -> Result<Self> {
        let marker = dir.as_ref().join(MARKER);
        if !marker.exists() {
            fs::write(&marker, "# Marks this directory as a Chartographer corpus.\n")?;
        }
        Self::open(dir)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Display name: the directory's own name.
    pub fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    /// All regular, non-hidden files except the marker, sorted by name.
    pub fn list(&self) -> Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            match item.file_name().into_string() {
                Ok(name) if name == MARKER || name.starts_with('.') => {}
                Ok(name) => entries.push(entry_for(name)),
                // Not valid UTF-8: list it so it is visible, but it cannot be
                // addressed by name, so it is never openable.
                Err(raw) => entries.push(Entry {
                    name: raw.to_string_lossy().into_owned(),
                    kind: Kind::Other,
                    parsed: None,
                }),
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// Create a new empty file of `kind` with a fresh id and no tags.
    pub fn create(&self, kind: Kind) -> Result<Entry> {
        let ext = kind.ext().ok_or_else(|| Error::BadName("no extension for kind".into()))?;
        let taken: Vec<String> =
            self.list()?.into_iter().filter_map(|e| e.parsed.map(|p| p.id)).collect();
        loop {
            let id = new_id();
            if taken.contains(&id) {
                continue;
            }
            let name = format!("{id}.{ext}");
            match fs::OpenOptions::new().write(true).create_new(true).open(self.root.join(&name)) {
                Ok(_) => return Ok(entry_for(name)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Names of files whose contents are not in the last commit (`None`: the
    /// corpus has no repo yet).
    pub fn uncommitted(&self) -> std::result::Result<Option<std::collections::HashSet<String>>, git::GitError> {
        git::uncommitted(&self.root)
    }

    /// Commit the marker file as the corpus repo's first commit, creating the
    /// repo if needed. Call right after [`Corpus::init`] creates a corpus.
    pub fn commit_marker(&self) -> std::result::Result<bool, git::GitError> {
        git::commit_file(&self.root, MARKER, "created corpus")
    }

    /// Stage and commit one file in the corpus repo (creating the repo if
    /// needed). Returns `Ok(false)` when there was nothing to commit.
    pub fn commit(&self, name: &str, change: git::Change) -> std::result::Result<bool, git::GitError> {
        let label = parse_stem(split_ext(name).0).map(|p| p.id).unwrap_or_else(|| name.to_owned());
        git::commit_file(&self.root, name, &git::message(change, &label))
    }

    /// The start of a file, for previews: at most `limit` bytes, decoded as
    /// UTF-8 when possible.
    pub fn peek(&self, name: &str, limit: usize) -> Result<Peek> {
        use std::io::Read;
        let path = self.path_of(name)?;
        let size = fs::metadata(&path)?.len();
        let mut bytes = Vec::new();
        fs::File::open(&path)?.take(limit as u64).read_to_end(&mut bytes)?;
        let truncated = (bytes.len() as u64) < size;
        // A cut can split a multi-byte character; only the very end may be bad.
        let text = match std::str::from_utf8(&bytes) {
            Ok(s) => Some(s.to_owned()),
            Err(e) if truncated && e.error_len().is_none() => {
                Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned())
            }
            Err(_) => None,
        };
        Ok(Peek { text, size, truncated })
    }

    pub fn read(&self, name: &str) -> Result<String> {
        Ok(fs::read_to_string(self.path_of(name)?)?)
    }

    /// Replace a file's contents (write to a temporary file, then rename).
    pub fn write(&self, name: &str, text: &str) -> Result<()> {
        let path = self.path_of(name)?;
        let tmp = self.root.join(format!(".{name}.tmp"));
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Resolve a filename to a path, refusing anything that is not a plain,
    /// existing file directly in the corpus directory.
    fn path_of(&self, name: &str) -> Result<PathBuf> {
        let plain = !name.is_empty()
            && !name.contains(['/', '\\'])
            && name != "."
            && name != ".."
            && name != MARKER;
        let path = self.root.join(name);
        if plain && path.is_file() {
            Ok(path)
        } else {
            Err(Error::BadName(name.to_owned()))
        }
    }
}

fn entry_for(name: String) -> Entry {
    let (stem, ext) = split_ext(&name);
    Entry { kind: Kind::from_ext(ext), parsed: parse_stem(stem), name }
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// Generate a random id: [`ID_LEN`] characters of `[0-9a-z]`.
pub fn new_id() -> String {
    let mut id = String::with_capacity(ID_LEN);
    let mut buf = [0u8; 16];
    while id.len() < ID_LEN {
        getrandom::fill(&mut buf).expect("system random source");
        // 252 = 7 * 36: reject the top bytes so every character is equally likely.
        for &b in buf.iter().filter(|&&b| b < 252) {
            if id.len() == ID_LEN {
                break;
            }
            id.push(ID_ALPHABET[(b % 36) as usize] as char);
        }
    }
    id
}

pub fn is_id(s: &str) -> bool {
    s.len() == ID_LEN && s.bytes().all(|b| ID_ALPHABET.contains(&b))
}

/// Parse a filename without its extension: `<id>` then zero or more ` [tag]`.
pub fn parse_stem(stem: &str) -> Option<ParsedName> {
    let (id, mut rest) = match stem.find(' ') {
        Some(i) => (&stem[..i], &stem[i..]),
        None => (stem, ""),
    };
    if !is_id(id) {
        return None;
    }
    let mut tags = Vec::new();
    while !rest.is_empty() {
        rest = rest.strip_prefix(" [")?;
        let end = rest.find(']')?;
        tags.push(parse_tag(&rest[..end])?);
        rest = &rest[end + 1..];
    }
    Some(ParsedName { id: id.to_owned(), tags })
}

fn parse_tag(s: &str) -> Option<Tag> {
    if s.is_empty() || s.contains('[') {
        return None;
    }
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() && !v.contains('=') => {
            Some(Tag { key: k.to_owned(), value: Some(v.to_owned()) })
        }
        Some(_) => None,
        None => Some(Tag { key: s.to_owned(), value: None }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_well_formed() {
        for _ in 0..100 {
            assert!(is_id(&new_id()));
        }
    }

    #[test]
    fn parses_names() {
        assert_eq!(parse_stem("10r28h"), Some(ParsedName { id: "10r28h".into(), tags: vec![] }));
        let p = parse_stem("10r28h [draft] [chapter=2] [chapter=3]").unwrap();
        assert_eq!(p.tags.len(), 3);
        assert_eq!(p.tags[1], Tag { key: "chapter".into(), value: Some("2".into()) });
        assert_eq!(parse_stem("10r28h [two words]").unwrap().tags[0].key, "two words");

        for bad in ["", "notes", "10R28H", "10r28", "10r28h [", "10r28h [a=b=c]", "10r28h  [x]", "10r28h [x]y"] {
            assert_eq!(parse_stem(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn corpus_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(Corpus::open(dir.path()), Err(Error::NotACorpus(_))));
        let p = Corpus::init(dir.path()).unwrap();
        assert!(p.list().unwrap().is_empty());

        let f = p.create(Kind::Formula).unwrap();
        let d = p.create(Kind::Document).unwrap();
        assert!(f.name.ends_with(".typ") && d.name.ends_with(".md"));
        fs::write(dir.path().join("stray notes.txt"), "").unwrap();

        let list = p.list().unwrap();
        assert_eq!(list.len(), 3);
        assert!(list.iter().any(|e| e.name == "stray notes.txt"
            && e.kind == Kind::Text
            && e.parsed.is_none()));

        p.write(&f.name, "x^2").unwrap();
        assert_eq!(p.read(&f.name).unwrap(), "x^2");

        let peek = p.peek(&f.name, 2).unwrap();
        assert_eq!((peek.text.as_deref(), peek.size, peek.truncated), (Some("x^"), 3, true));
        fs::write(dir.path().join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(p.peek("bin.dat", 100).unwrap().text, None);
        fs::write(dir.path().join("cut.txt"), "aé").unwrap(); // é is 2 bytes
        assert_eq!(p.peek("cut.txt", 2).unwrap().text.as_deref(), Some("a"));
        assert!(p.read("../etc/passwd").is_err());
        assert!(p.read(MARKER).is_err());
        assert!(p.read("missing.typ").is_err());
    }
}
