//! In-process Typst math rendering.
//!
//! A formula is rendered on its own: fixed page and text setup, then the
//! corpus prelude (the caller's `#let` definitions and rules), then the math.
//! The `$ ... $` delimiters are added here; the caller passes only the math.

pub mod graphic;
pub mod markdown;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Mutex;

use typst::diag::{FileError, FileResult, Severity};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, Source};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World, WorldExt};
use typst_layout::PagedDocument;

/// Text colours for the two theme variants.
const LIGHT_FILL: &str = "#1b1b1f";
const DARK_FILL: &str = "#e6e6ea";

/// Light and dark SVG renderings of one formula.
#[derive(Debug, Clone)]
pub struct Rendered {
    pub light: String,
    pub dark: String,
}

/// A compile error, with its byte range in the caller's math text when the
/// error points there.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub message: String,
    pub range: Option<Range<usize>>,
}

/// Holds the expensive, reusable parts of a Typst world (standard library and
/// fonts). Create once and reuse for every render.
pub struct Renderer {
    library: LazyHash<Library>,
    book: LazyHash<FontBook>,
    fonts: Vec<Font>,
    /// Successful renders keyed by prelude and formula text. Cleared wholesale when it
    /// grows large; a placeholder until the content-hash cache exists.
    cache: Mutex<HashMap<String, Rendered>>,
}

const CACHE_LIMIT: usize = 2000;

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    pub fn new() -> Self {
        let fonts: Vec<Font> = typst_assets::fonts()
            .flat_map(|data| Font::iter(Bytes::new(data)))
            .collect();
        Self {
            library: LazyHash::new(Library::default()),
            book: LazyHash::new(FontBook::from_fonts(&fonts)),
            fonts,
            cache: Mutex::default(),
        }
    }

    /// Render display math to light and dark SVGs. `math` is the bare formula
    /// body, without `$` delimiters; `prelude` is Typst markup placed before
    /// it (definitions shared by every formula), possibly empty.
    pub fn render_math(&self, prelude: &str, math: &str) -> Result<Rendered, Vec<Diagnostic>> {
        let key = format!("{prelude}\0{math}");
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return Ok(hit.clone());
        }
        let rendered = Rendered {
            light: self.render_one(prelude, math, LIGHT_FILL)?,
            dark: self.render_one(prelude, math, DARK_FILL)?,
        };
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, rendered.clone());
        Ok(rendered)
    }

    fn render_one(&self, prelude: &str, math: &str, fill: &str) -> Result<String, Vec<Diagnostic>> {
        let setup = format!(
            "#set page(width: auto, height: auto, margin: 4pt, fill: none)\n\
             #set text(fill: rgb(\"{fill}\"), size: 16pt)\n"
        );
        let prelude_at = setup.len();
        let offset = prelude_at + prelude.len() + "\n$ ".len();
        let text = format!("{setup}{prelude}\n$ {math} $\n");
        let world = MathWorld { renderer: self, source: Source::detached(text) };

        let doc = typst::compile::<PagedDocument>(&world).output.map_err(|errors| {
            errors
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .map(|d| {
                    let range = world.range(d.span);
                    let message = d.message.to_string();
                    match range {
                        // In the math: point at it.
                        Some(r) if r.start >= offset && r.end <= offset + math.len() => {
                            Diagnostic { message, range: Some(r.start - offset..r.end - offset) }
                        }
                        // In the prelude: say so, with its line.
                        Some(r) if r.start >= prelude_at && r.start < prelude_at + prelude.len() => {
                            let line = prelude[..r.start - prelude_at].matches('\n').count() + 1;
                            Diagnostic { message: format!("math prelude, line {line}: {message}"), range: None }
                        }
                        _ => Diagnostic { message, range: None },
                    }
                })
                .collect::<Vec<_>>()
        })?;

        let page = doc.pages().first().ok_or_else(|| {
            vec![Diagnostic { message: "no output page".into(), range: None }]
        })?;
        Ok(typst_svg::svg(page, &Default::default()))
    }
}

/// A single-file world: the formula is the only source, and no other files are
/// reachable.
struct MathWorld<'a> {
    renderer: &'a Renderer,
    source: Source,
}

impl World for MathWorld<'_> {
    fn library(&self) -> &LazyHash<Library> {
        &self.renderer.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        &self.renderer.book
    }

    fn main(&self) -> FileId {
        self.source.id()
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.source.id() {
            Ok(self.source.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.source.id() {
            Ok(Bytes::from_string(self.source.clone()))
        } else {
            Err(FileError::AccessDenied)
        }
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.renderer.fonts.get(index).cloned()
    }

    fn today(&self, _offset: Option<Duration>) -> Option<Datetime> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_simple_formula() {
        let r = Renderer::new().render_math("", "x^2 + 1").unwrap();
        assert!(r.light.starts_with("<svg"));
        assert!(r.dark.starts_with("<svg"));
        assert_ne!(r.light, r.dark);
    }

    #[test]
    fn renders_empty_formula() {
        assert!(Renderer::new().render_math("", "").is_ok());
    }

    #[test]
    fn prelude_definitions_apply() {
        let renderer = Renderer::new();
        let prelude = "#let up = $smile #h(-.75em) arrow.t$\n";
        assert!(renderer.render_math(prelude, "x up y").is_ok());
        // Without the prelude, `up` is unknown.
        assert!(renderer.render_math("", "x up y").is_err());
    }

    #[test]
    fn prelude_errors_name_their_line() {
        let errs = Renderer::new().render_math("#let a = 1\n#nope", "x").unwrap_err();
        assert!(errs[0].message.starts_with("math prelude, line 2:"), "{}", errs[0].message);
        assert!(errs[0].range.is_none());
    }

    #[test]
    fn error_range_points_into_math() {
        let math = "x + #nope";
        let errs = Renderer::new().render_math("#let a = 1", math).unwrap_err();
        assert!(!errs.is_empty());
        let r = errs[0].range.clone().expect("range in user text");
        assert!(math[r].contains("nope"));
    }
}
