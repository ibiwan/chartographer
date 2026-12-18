//! In-process Typst math rendering.
//!
//! A formula is rendered in isolation: it gets a fixed prelude (page and text
//! setup) and nothing else — no inherited macros, definitions or scope.
//! The `$ ... $` delimiters are added here; the caller passes only the math.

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
    /// Successful renders keyed by formula text. Cleared wholesale when it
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
    /// body, without `$` delimiters.
    pub fn render_math(&self, math: &str) -> Result<Rendered, Vec<Diagnostic>> {
        if let Some(hit) = self.cache.lock().unwrap().get(math) {
            return Ok(hit.clone());
        }
        let rendered = Rendered {
            light: self.render_one(math, LIGHT_FILL)?,
            dark: self.render_one(math, DARK_FILL)?,
        };
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(math.to_owned(), rendered.clone());
        Ok(rendered)
    }

    fn render_one(&self, math: &str, fill: &str) -> Result<String, Vec<Diagnostic>> {
        let prelude = format!(
            "#set page(width: auto, height: auto, margin: 4pt, fill: none)\n\
             #set text(fill: rgb(\"{fill}\"), size: 16pt)\n\
             $ "
        );
        let offset = prelude.len();
        let text = format!("{prelude}{math} $\n");
        let world = MathWorld { renderer: self, source: Source::detached(text) };

        let doc = typst::compile::<PagedDocument>(&world).output.map_err(|errors| {
            errors
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .map(|d| Diagnostic {
                    message: d.message.to_string(),
                    range: world
                        .range(d.span)
                        .filter(|r| r.start >= offset && r.end <= offset + math.len())
                        .map(|r| r.start - offset..r.end - offset),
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
        let r = Renderer::new().render_math("x^2 + 1").unwrap();
        assert!(r.light.starts_with("<svg"));
        assert!(r.dark.starts_with("<svg"));
        assert_ne!(r.light, r.dark);
    }

    #[test]
    fn renders_empty_formula() {
        assert!(Renderer::new().render_math("").is_ok());
    }

    #[test]
    fn error_range_points_into_math() {
        let math = "x + #nope";
        let errs = Renderer::new().render_math(math).unwrap_err();
        assert!(!errs.is_empty());
        let r = errs[0].range.clone().expect("range in user text");
        assert!(math[r].contains("nope"));
    }
}
