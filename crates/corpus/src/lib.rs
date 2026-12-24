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
//! random and tool-generated, and the tags are in plain string order with no
//! duplicates. Tags use `a-z 0-9`, space, `.`, `-` and `_`, plus at most one
//! `=` between a key and a value.
//!
//! Files whose names do not parse are moved to the [`INCOMING`] folder when
//! found, and everything in that folder is imported
//! ([`Corpus::import_strays`]): renamed into the corpus with a fresh id plus a
//! tag holding the old name. Until that succeeds a stray is still listed, just
//! without an id. Both routes in pass through the folder, so they share one
//! import step.

pub mod git;

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

/// The file whose presence makes a directory a corpus.
pub const MARKER: &str = "chartographer.toml";

/// What a new corpus's marker file says.
const MARKER_TEXT: &str = "\
# Marks this directory as a Chartographer corpus.

# Typst definitions available to every math snippet, e.g.
# [math]
# prelude = '''
# #let up = $smile #h(-.75em) arrow.t$
# '''

# Outside apps for files the tool does not edit itself, e.g.
# [editors]
# svg = \"Affinity\"
";

/// Corpus settings, from the marker file.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub math: MathConfig,
    pub editors: EditorsConfig,
}

/// Outside apps that open kinds of file the tool does not edit itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct EditorsConfig {
    /// The app that opens `.svg` files, e.g. "Affinity". The system's
    /// default app for SVG when not set.
    pub svg: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct MathConfig {
    /// Typst markup placed before every math snippet when it is rendered:
    /// `#let` definitions, `#show` and `#set` rules.
    pub prelude: String,
}

/// The folder, inside the corpus, that files wait in to be imported.
pub const INCOMING: &str = "incoming";

/// Longest filename most filesystems allow, in bytes.
pub const MAX_NAME: usize = 255;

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
    /// A drawing, `.svg`, edited in an outside app.
    Graphic,
    /// The marker file, [`MARKER`]: corpus settings.
    Settings,
    /// Anything else.
    Other,
}

impl Kind {
    pub fn from_ext(ext: &str) -> Self {
        match ext {
            "typ" => Kind::Formula,
            "md" => Kind::Document,
            "txt" => Kind::Text,
            "svg" => Kind::Graphic,
            _ => Kind::Other,
        }
    }

    pub fn ext(self) -> Option<&'static str> {
        match self {
            Kind::Formula => Some("typ"),
            Kind::Document => Some("md"),
            Kind::Text => Some("txt"),
            Kind::Graphic => Some("svg"),
            Kind::Settings | Kind::Other => None,
        }
    }

    /// What a new file of this kind starts with: an empty canvas for a
    /// drawing (an empty file is not an SVG), nothing otherwise.
    pub fn template(self) -> &'static str {
        match self {
            Kind::Graphic => {
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"400\" height=\"300\" viewBox=\"0 0 400 300\"></svg>\n"
            }
            _ => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tag {
    pub key: String,
    pub value: Option<String>,
}

impl fmt::Display for Tag {
    /// The tag as written between the brackets: `key` or `key=value`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.value {
            Some(v) => write!(f, "{}={v}", self.key),
            None => f.write_str(&self.key),
        }
    }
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
    /// The file's name has no id, so it has no tags to edit.
    NoId(String),
    /// Not a valid tag.
    BadTag(String),
    /// A rename would replace this existing file.
    Exists(String),
    /// The resulting filename would be longer than filesystems allow.
    TooLong(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotACorpus(p) => write!(f, "{} has no {MARKER}", p.display()),
            Error::BadName(n) => write!(f, "not a file in this corpus: {n}"),
            Error::NoId(n) => write!(f, "{n} has no id yet (it has not been imported)"),
            Error::BadTag(t) => write!(f, "not a valid tag: {t:?}"),
            Error::Exists(n) => write!(f, "{n} already exists"),
            Error::TooLong(n) => write!(f, "filename too long ({} bytes, at most {MAX_NAME}): {n}", n.len()),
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
            fs::write(&marker, MARKER_TEXT)?;
        }
        Self::open(dir)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The corpus settings in the marker file, read fresh each call so edits
    /// apply at once.
    pub fn config(&self) -> std::result::Result<Config, String> {
        let text = fs::read_to_string(self.root.join(MARKER)).map_err(|e| format!("{MARKER}: {e}"))?;
        toml::from_str(&text).map_err(|e| format!("{MARKER}: {e}"))
    }

    /// The marker file as an entry, so it can be shown, opened and saved like
    /// a snippet. [`Corpus::list`] leaves it out.
    pub fn marker_entry(&self) -> Entry {
        Entry { name: MARKER.to_owned(), kind: Kind::Settings, parsed: None }
    }

    /// A file's entry from its name alone.
    pub fn entry(&self, name: &str) -> Entry {
        if name == MARKER { self.marker_entry() } else { entry_for(name.to_owned()) }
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

    /// Create a new file of `kind` with a fresh id and no tags, holding `text`
    /// or else what a new file of its kind starts with.
    pub fn create(&self, kind: Kind, text: Option<&str>) -> Result<Entry> {
        loop {
            match self.create_with_id(&self.unused_id()?, kind, text) {
                Err(Error::Exists(_)) => continue,
                result => return result,
            }
        }
    }

    /// As [`Corpus::create`], with an id from [`Corpus::unused_id`].
    pub fn create_with_id(&self, id: &str, kind: Kind, text: Option<&str>) -> Result<Entry> {
        let ext = kind.ext().ok_or_else(|| Error::BadName("no extension for kind".into()))?;
        let name = format!("{id}.{ext}");
        if !is_id(id) {
            return Err(Error::BadName(name));
        }
        if self.taken_ids()?.iter().any(|taken| taken == id) {
            return Err(Error::Exists(name));
        }
        match fs::OpenOptions::new().write(true).create_new(true).open(self.root.join(&name)) {
            Ok(mut f) => {
                f.write_all(text.unwrap_or(kind.template()).as_bytes())?;
                Ok(entry_for(name))
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(Error::Exists(name)),
            Err(e) => Err(e.into()),
        }
    }

    /// An id that no file has.
    pub fn unused_id(&self) -> Result<String> {
        Ok(fresh_id(&self.taken_ids()?))
    }

    fn taken_ids(&self) -> Result<Vec<String>> {
        Ok(self.list()?.into_iter().filter_map(|e| e.parsed.map(|p| p.id)).collect())
    }

    /// Replace a file's tags, renaming it. The id and extension stay; the tags
    /// are put in canonical order with duplicates folded. Returns the entry
    /// under its new name (the same name when nothing changed). Does not commit.
    pub fn retag(&self, name: &str, tags: &[String]) -> Result<Entry> {
        let path = self.path_of(name)?;
        let (stem, ext) = split_ext(name);
        let parsed = parse_stem(stem).ok_or_else(|| Error::NoId(name.to_owned()))?;
        let tags = tags
            .iter()
            .map(|t| parse_tag(t).ok_or_else(|| Error::BadTag(t.clone())))
            .collect::<Result<Vec<_>>>()?;
        let new = build_name(&parsed.id, &tags, ext);
        if new == name {
            return Ok(entry_for(new));
        }
        self.rename(&path, &new)?;
        Ok(entry_for(new))
    }

    /// Rename `from` (a path in the corpus) to the plain name `to`, refusing to
    /// replace an existing file or to make a name longer than [`MAX_NAME`].
    fn rename(&self, from: &Path, to: &str) -> Result<()> {
        if to.len() > MAX_NAME {
            return Err(Error::TooLong(to.to_owned()));
        }
        let target = self.root.join(to);
        // On case-insensitive filesystems a case-only rename "exists" already.
        let same_file = target.canonicalize().ok() == from.canonicalize().ok();
        if target.exists() && !same_file {
            return Err(Error::Exists(to.to_owned()));
        }
        fs::rename(from, target)?;
        Ok(())
    }

    /// Move every file whose name does not parse into [`INCOMING`], then
    /// import everything in that folder, committing each step. Returns the
    /// steps in order. On import, a name that is already `<id> [tags]` but
    /// with characters tags may not hold keeps its id and gets cleaned tags;
    /// any other name gets a fresh id and one tag made from the old name.
    pub fn import_strays(&self) -> Result<Vec<Import>> {
        let mut steps = Vec::new();
        for entry in self.list()? {
            if entry.parsed.is_none() {
                steps.push(self.move_to_incoming(&entry.name));
            }
        }
        let mut taken = self.taken_ids()?;
        for name in self.incoming()? {
            let from = format!("{INCOMING}/{name}");
            let to = import_name(&name, || fresh_id(&taken));
            let mut step = Import::new(ImportStep::Imported, &from);
            match self.rename(&self.root.join(&from), &to) {
                Ok(()) => {
                    let id = Self::label(&to);
                    taken.push(id.clone());
                    step.commit_error = self
                        .commit_rename(&from, &to, &git::import_message(&id, &name))
                        .err()
                        .map(|e| e.to_string());
                    step.to = Some(to);
                }
                Err(e) => step.error = Some(format!("could not import {from}: {e}")),
            }
            steps.push(step);
        }
        Ok(steps)
    }

    fn move_to_incoming(&self, name: &str) -> Import {
        let mut step = Import::new(ImportStep::Moved, name);
        let Ok(path) = self.path_of(name) else {
            // Not addressable (a name that is not UTF-8): leave it listed.
            step.error = Some(format!("{name}: name is not valid UTF-8, so it cannot be moved to {INCOMING}"));
            return step;
        };
        let to = format!("{INCOMING}/{name}");
        let moved = fs::create_dir_all(self.root.join(INCOMING))
            .map_err(Error::from)
            .and_then(|()| self.rename(&path, &to));
        match moved {
            Ok(()) => {
                step.commit_error = self
                    .commit_rename(name, &to, &git::move_message(name, INCOMING))
                    .err()
                    .map(|e| e.to_string());
                step.to = Some(to);
            }
            Err(e) => step.error = Some(format!("could not move {name} to {INCOMING}: {e}")),
        }
        step
    }

    /// Plain, non-hidden files waiting in [`INCOMING`] (none if it is missing).
    fn incoming(&self) -> Result<Vec<String>> {
        let dir = self.root.join(INCOMING);
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for item in fs::read_dir(dir)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            // A name that is not UTF-8 cannot be addressed; it stays there.
            if let Ok(name) = item.file_name().into_string() {
                if !name.starts_with('.') {
                    names.push(name);
                }
            }
        }
        names.sort();
        Ok(names)
    }

    /// Commit a rename as one change (the old name's removal and the new
    /// name's addition, nothing else).
    pub fn commit_rename(&self, from: &str, to: &str, message: &str) -> std::result::Result<bool, git::GitError> {
        git::commit_paths(&self.root, &[from, to], message)
    }

    /// The id in a filename, if it follows the corpus format.
    pub fn parse_id(name: &str) -> Option<String> {
        parse_stem(split_ext(name).0).map(|p| p.id)
    }

    /// The id of a file, or its whole name when the name does not parse: what
    /// commit messages call it.
    pub fn label(name: &str) -> String {
        parse_stem(split_ext(name).0).map(|p| p.id).unwrap_or_else(|| name.to_owned())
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
        git::commit_file(&self.root, name, &git::message(change, &Self::label(name)))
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

    /// Delete a file from the corpus folder. Committing that is up to the
    /// caller ([`Corpus::commit`] with [`git::Change::Deleted`]).
    pub fn remove(&self, name: &str) -> Result<()> {
        Ok(fs::remove_file(self.path_of(name)?)?)
    }

    /// The full path of a file in the corpus.
    pub fn path(&self, name: &str) -> Result<PathBuf> {
        self.path_of(name)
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
    /// existing file directly in the corpus directory. The marker counts.
    fn path_of(&self, name: &str) -> Result<PathBuf> {
        let plain = !name.is_empty() && !name.contains(['/', '\\']) && name != "." && name != "..";
        let path = self.root.join(name);
        if plain && path.is_file() {
            Ok(path)
        } else {
            Err(Error::BadName(name.to_owned()))
        }
    }
}

/// Which import step a file went through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ImportStep {
    /// A stray in the corpus moved into [`INCOMING`].
    Moved,
    /// A file in [`INCOMING`] renamed into the corpus.
    Imported,
}

/// The outcome of one import step for one file. Paths are relative to the
/// corpus root (`incoming/<name>` for the folder).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Import {
    pub step: ImportStep,
    pub from: String,
    /// The new name, if the file was renamed.
    pub to: Option<String>,
    /// Why the file could not be renamed.
    pub error: Option<String>,
    /// Renamed, but the commit failed.
    pub commit_error: Option<String>,
}

impl Import {
    fn new(step: ImportStep, from: &str) -> Self {
        Self { step, from: from.to_owned(), to: None, error: None, commit_error: None }
    }
}

/// The corpus-format name for a file whose name does not parse.
fn import_name(from: &str, fresh: impl FnOnce() -> String) -> String {
    let (stem, ext) = split_ext(from);
    if let Some((id, tags)) = loose_parse(stem) {
        let tags: Vec<Tag> = tags.iter().filter_map(|t| parse_tag(&clean_tag(t, true))).collect();
        return build_name(id, &tags, ext);
    }
    let id = fresh();
    let mut tag = clean_tag(stem, false);
    let bare = build_name(&id, &[], ext);
    // Leave room for " []" and keep the whole name within MAX_NAME.
    let room = MAX_NAME.saturating_sub(bare.len() + 3);
    if tag.len() > room {
        tag.truncate(room); // ASCII only, so any cut is a character boundary
        tag = tag.trim_end().to_owned();
    }
    let tags: Vec<Tag> = parse_tag(&tag).into_iter().collect();
    build_name(&id, &tags, ext)
}

/// `<id>` followed by bracketed groups, with any contents: a name meant to be
/// in the corpus format whose tags need cleaning.
fn loose_parse(stem: &str) -> Option<(&str, Vec<&str>)> {
    let (id, mut rest) = stem.split_once(' ').unwrap_or((stem, ""));
    if !is_id(id) {
        return None;
    }
    let mut tags = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some((id, tags));
        }
        rest = rest.strip_prefix('[')?;
        let end = rest.find(']')?;
        tags.push(&rest[..end]);
        rest = &rest[end + 1..];
    }
}

/// The filename for an id, tags and extension: tags in plain string order,
/// duplicates folded.
pub fn build_name(id: &str, tags: &[Tag], ext: &str) -> String {
    let mut texts: Vec<String> = tags.iter().map(Tag::to_string).collect();
    texts.sort();
    texts.dedup();
    let mut name = id.to_owned();
    for t in texts {
        name.push_str(" [");
        name.push_str(&t);
        name.push(']');
    }
    if !ext.is_empty() {
        name.push('.');
        name.push_str(ext);
    }
    name
}

/// Characters a tag key or value may hold (besides the one `=`).
pub fn is_tag_char(c: char) -> bool {
    matches!(c, 'a'..='z' | '0'..='9' | ' ' | '.' | '-' | '_')
}

/// Make any text into a valid tag (or the empty string): lowercase it, drop
/// characters tags may not hold, keep the first `=` if `allow_eq`, and trim
/// spaces around the key and value.
pub fn clean_tag(s: &str, allow_eq: bool) -> String {
    let mut out = String::new();
    let mut eq = false;
    for c in s.chars() {
        let c = if c.is_whitespace() { ' ' } else { c.to_ascii_lowercase() };
        if is_tag_char(c) && !(c == ' ' && out.ends_with(' ')) {
            out.push(c);
        } else if c == '=' && allow_eq && !eq {
            eq = true;
            out.push('=');
        }
    }
    match out.split_once('=') {
        Some((k, v)) => match (k.trim(), v.trim()) {
            ("", v) => v.to_owned(),
            (k, "") => k.to_owned(),
            (k, v) => format!("{k}={v}"),
        },
        None => out.trim().to_owned(),
    }
}

impl Entry {
    /// For window titles: the id and all tags, or the whole filename when it
    /// does not parse.
    pub fn title(&self) -> &str {
        if self.parsed.is_some() { split_ext(&self.name).0 } else { &self.name }
    }
}

fn entry_for(name: String) -> Entry {
    let (stem, ext) = split_ext(&name);
    Entry { kind: Kind::from_ext(ext), parsed: parse_stem(stem), name }
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        // A dot inside the last tag is not an extension: "<id> [v1.2]".
        Some(i) if i > 0 && !name[i + 1..].contains(']') => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// A random id not in `taken`.
fn fresh_id(taken: &[String]) -> String {
    loop {
        let id = new_id();
        if !taken.contains(&id) {
            return id;
        }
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

/// A tag as written between brackets. Keys and values are non-empty, use only
/// [`is_tag_char`] characters, and do not start or end with a space.
pub fn parse_tag(s: &str) -> Option<Tag> {
    let part = |p: &str| {
        !p.is_empty() && !p.starts_with(' ') && !p.ends_with(' ') && p.chars().all(is_tag_char)
    };
    match s.split_once('=') {
        Some((k, v)) if part(k) && part(v) => Some(Tag { key: k.to_owned(), value: Some(v.to_owned()) }),
        Some(_) => None,
        None if part(s) => Some(Tag { key: s.to_owned(), value: None }),
        None => None,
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

        for bad in [
            "", "notes", "10R28H", "10r28", "10r28h [", "10r28h [a=b=c]", "10r28h  [x]",
            "10r28h [x]y", "10r28h [Caps]", "10r28h [=x]", "10r28h [x=]", "10r28h [ x]", "10r28h [a/b]",
        ] {
            assert_eq!(parse_stem(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn cleans_tags() {
        assert_eq!(clean_tag("Notes  From\tElsewhere!", false), "notes from elsewhere");
        assert_eq!(clean_tag(" Chapter = 2 = b ", true), "chapter=2 b");
        assert_eq!(clean_tag("=x", true), "x");
        assert_eq!(clean_tag("a=b", false), "ab");
        assert_eq!(clean_tag("ünï©ode", false), "node");
        assert_eq!(clean_tag("!!!", true), "");
    }

    #[test]
    fn builds_canonical_names() {
        let t = |s: &str| parse_tag(s).unwrap();
        let tags = [t("draft"), t("chapter=2"), t("draft"), t("chapter=10")];
        assert_eq!(build_name("10r28h", &tags, "typ"), "10r28h [chapter=10] [chapter=2] [draft].typ");
        assert_eq!(build_name("10r28h", &[], ""), "10r28h");
        assert_eq!(split_ext("10r28h [v1.2]"), ("10r28h [v1.2]", ""));
        assert_eq!(split_ext("10r28h [v1.2].md"), ("10r28h [v1.2]", "md"));
    }

    #[test]
    fn import_names() {
        let id = || "aaaaaa".to_owned();
        assert_eq!(import_name("Notes from Elsewhere.txt", id), "aaaaaa [notes from elsewhere].txt");
        assert_eq!(import_name("blob", id), "aaaaaa [blob]");
        assert_eq!(import_name("!!!.svg", id), "aaaaaa.svg");
        // Meant to be in the format: keep the id, clean the tags.
        assert_eq!(import_name("10r28h [Draft] [Chapter = 2].typ", id), "10r28h [chapter=2] [draft].typ");
        let long = format!("{}.md", "x".repeat(300));
        let name = import_name(&long, id);
        assert!(name.len() <= MAX_NAME && parse_stem(split_ext(&name).0).is_some(), "{name}");
    }

    #[test]
    fn retags_and_imports() {
        let dir = tempfile::tempdir().unwrap();
        let p = Corpus::init(dir.path()).unwrap();
        let f = p.create(Kind::Formula, None).unwrap();
        let id = f.parsed.unwrap().id;

        let e = p.retag(&f.name, &["draft".into(), "chapter=2".into(), "draft".into()]).unwrap();
        assert_eq!(e.name, format!("{id} [chapter=2] [draft].typ"));
        assert!(!dir.path().join(&f.name).exists());
        // Nothing changes: same name back.
        assert_eq!(p.retag(&e.name, &["draft".into(), "chapter=2".into()]).unwrap().name, e.name);
        assert!(matches!(p.retag(&e.name, &["Bad".into()]), Err(Error::BadTag(_))));
        assert!(matches!(p.retag(&e.name, &["x".repeat(300)]), Err(Error::TooLong(_))));
        fs::write(dir.path().join(format!("{id} [x].typ")), "").unwrap();
        assert!(matches!(p.retag(&e.name, &["x".into()]), Err(Error::Exists(_))));
        fs::remove_file(dir.path().join(format!("{id} [x].typ"))).unwrap();

        fs::write(dir.path().join("Stray Notes.txt"), "hi").unwrap();
        assert!(matches!(p.retag("Stray Notes.txt", &[]), Err(Error::NoId(_))));
        // Dropped straight into the incoming folder: imported the same way.
        fs::create_dir(dir.path().join(INCOMING)).unwrap();
        fs::write(dir.path().join(INCOMING).join("dropped.md"), "d").unwrap();
        fs::write(dir.path().join(INCOMING).join(".hidden"), "").unwrap();

        let steps = p.import_strays().unwrap();
        let summary: Vec<_> = steps.iter().map(|s| (s.step, s.from.as_str(), s.error.is_none())).collect();
        assert_eq!(
            summary,
            [
                (ImportStep::Moved, "Stray Notes.txt", true),
                (ImportStep::Imported, "incoming/Stray Notes.txt", true),
                (ImportStep::Imported, "incoming/dropped.md", true),
            ]
        );
        assert_eq!(steps[0].to.as_deref(), Some("incoming/Stray Notes.txt"));
        let to = steps[1].to.as_deref().unwrap();
        assert!(to.ends_with(" [stray notes].txt"), "{to}");
        assert_eq!(p.read(to).unwrap(), "hi");
        assert!(steps[2].to.as_deref().unwrap().ends_with(" [dropped].md"));
        assert!(p.list().unwrap().iter().all(|e| e.parsed.is_some()));
        assert!(p.import_strays().unwrap().is_empty());
        assert!(dir.path().join(INCOMING).join(".hidden").exists());
    }

    #[test]
    fn reads_config() {
        let dir = tempfile::tempdir().unwrap();
        let p = Corpus::init(dir.path()).unwrap();
        // The commented example in a new marker defines nothing.
        assert_eq!(p.config().unwrap(), Config::default());
        fs::write(dir.path().join(MARKER), "[math]\nprelude = '''\n#let up = $arrow.t$\n'''\n").unwrap();
        assert_eq!(p.config().unwrap().math.prelude, "#let up = $arrow.t$\n");
        fs::write(dir.path().join(MARKER), "[math\n").unwrap();
        assert!(p.config().unwrap_err().starts_with(MARKER));
    }

    #[test]
    fn corpus_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(Corpus::open(dir.path()), Err(Error::NotACorpus(_))));
        let p = Corpus::init(dir.path()).unwrap();
        assert!(p.list().unwrap().is_empty());

        let id = p.unused_id().unwrap();
        assert_eq!(p.create_with_id(&id, Kind::Text, None).unwrap().name, format!("{id}.txt"));
        assert!(matches!(p.create_with_id(&id, Kind::Formula, None), Err(Error::Exists(_))));
        assert!(matches!(p.create_with_id("../abc", Kind::Text, None), Err(Error::BadName(_))));
        p.remove(&format!("{id}.txt")).unwrap();
        let filled = p.create(Kind::Formula, Some("x^2")).unwrap();
        assert_eq!(p.read(&filled.name).unwrap(), "x^2");
        fs::remove_file(dir.path().join(&filled.name)).unwrap();
        let f = p.create(Kind::Formula, None).unwrap();
        let d = p.create(Kind::Document, None).unwrap();
        assert!(f.name.ends_with(".typ") && d.name.ends_with(".md"));
        fs::write(dir.path().join("stray notes.txt"), "").unwrap();

        let list = p.list().unwrap();
        assert_eq!(list.len(), 3); // listing alone never imports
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
        // The marker can be read and saved like a snippet.
        assert!(p.read(MARKER).unwrap().starts_with("# Marks"));
        assert_eq!(p.marker_entry().kind, Kind::Settings);
        assert_eq!(p.entry(MARKER).title(), MARKER);
        assert_eq!(p.entry("10r28h [chapter=2] [v1.2].typ").title(), "10r28h [chapter=2] [v1.2]");
        assert!(p.read("missing.typ").is_err());
    }
}
