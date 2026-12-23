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
use typst::foundations::{Bytes, Datetime, Duration, IntoValue};
use typst::introspection::{MetadataElem, Tag};
use typst::layout::{Frame, FrameItem};
use typst::syntax::{FileId, Source};
use typst::text::{Font, FontBook};
use typst::utils::{LazyHash, hash128};
use typst::{Library, LibraryExt, World, WorldExt};
use typst_layout::PagedDocument;

/// Text colours for the two theme variants.
const LIGHT_FILL: &str = "#1b1b1f";
const DARK_FILL: &str = "#e6e6ea";

/// The size formulas are set at, in points.
pub const TEXT_SIZE: f64 = 16.0;

/// How a formula is set, as Typst names the styles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MathStyle {
    /// On its own: full-size fractions, limits above and below.
    Display,
    /// In a sentence: compact fractions, limits beside.
    Inline,
}

/// Whose formula a render is. Each owner keeps only its latest render in each
/// style, so a changed formula replaces its old render.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Owner {
    /// A snippet as saved: its id, or its file name if it has none.
    File(String),
    /// The text being edited in a window, by label. Kept apart from the saved
    /// file, which other documents go on showing meanwhile.
    Window(String),
}

/// A render, and a hash of everything it was made from.
struct Cached {
    from: u128,
    rendered: Rendered,
}

/// Light and dark SVG renderings of one formula.
#[derive(Debug, Clone)]
pub struct Rendered {
    pub light: String,
    pub dark: String,
    /// How far the baseline is above the bottom edge, in points. Only for a
    /// formula in a sentence, and only if it is one line.
    pub baseline: Option<f64>,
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
    /// The latest successful render of each formula in each style. As big as
    /// what is in use, so long as [`Renderer::retain`] is told who is left.
    cache: Mutex<HashMap<(Owner, MathStyle), Cached>>,
}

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

    /// Render math to light and dark SVGs. `math` is the bare formula
    /// body, without `$` delimiters; `prelude` is Typst markup placed before
    /// it (definitions shared by every formula), possibly empty. The last
    /// render for `owner` is reused if nothing it was made from has changed.
    pub fn render_math(
        &self,
        owner: Owner,
        prelude: &str,
        math: &str,
        style: MathStyle,
    ) -> Result<Rendered, Vec<Diagnostic>> {
        let key = (owner, style);
        let from = hash128(&(prelude, math));
        if let Some(hit) = self.cache.lock().unwrap().get(&key).filter(|c| c.from == from) {
            return Ok(hit.rendered.clone());
        }
        let result = self.render_one(prelude, math, style, LIGHT_FILL).and_then(|(light, baseline)| {
            let (dark, _) = self.render_one(prelude, math, style, DARK_FILL)?;
            Ok(Rendered { light, dark, baseline })
        });
        let mut cache = self.cache.lock().unwrap();
        match &result {
            Ok(rendered) => cache.insert(key, Cached { from, rendered: rendered.clone() }),
            // The old render is of text that is gone.
            Err(_) => cache.remove(&key),
        };
        result
    }

    /// Forget the renders of owners that are gone: `live` says which are left.
    pub fn retain(&self, live: impl Fn(&Owner) -> bool) {
        self.cache.lock().unwrap().retain(|(owner, _), _| live(owner));
    }

    /// One SVG, and its [`Rendered::baseline`].
    fn render_one(
        &self,
        prelude: &str,
        math: &str,
        style: MathStyle,
        fill: &str,
    ) -> Result<(String, Option<f64>), Vec<Diagnostic>> {
        // Room for ink that sticks out of its box; in a sentence it adds to the
        // spaces between words, so less at the sides.
        let margin = match style {
            MathStyle::Display => "4pt",
            MathStyle::Inline => "(x: 1pt, y: 4pt)",
        };
        let setup = format!(
            "#set page(width: auto, height: auto, margin: {margin}, fill: none)\n\
             #set text(fill: rgb(\"{fill}\"), size: {TEXT_SIZE}pt)\n"
        );
        let prelude_at = setup.len();
        // Inline style inside a block equation, not a `$…$` one: Typst cuts
        // those to the height of a text line, which would clip tall formulas.
        // The math ends with a line break, or a `//` comment on its last line
        // would take in what closes it.
        // The markers around it have no size, and sit on the baselines of its
        // first and last lines. They are outside its own `$…$` so that it still
        // reads the same, mistakes included.
        let mark = format!("std.metadata(\"{BASELINE_MARK}\")");
        let (open, close) = match style {
            MathStyle::Display => ("\n$ ".to_owned(), "\n$\n".to_owned()),
            MathStyle::Inline => (
                format!("\n#{{ {GRIDS} std.math.equation(block: true, {mark} + std.math.inline($ "),
                format!("\n$.body) + {mark}) }}\n"),
            ),
        };
        let offset = prelude_at + prelude.len() + open.len();
        let text = format!("{setup}{prelude}{open}{math}{close}");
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
        let mut marks = vec![];
        find_marks(&page.frame, 0.0, &mut marks);
        let baseline = match marks[..] {
            [first, last] if (first - last).abs() < 0.01 => Some(page.frame.height().to_pt() - first),
            _ => None,
        };
        Ok((typst_svg::svg(page, &Default::default()), baseline))
    }
}

/// The value of the metadata that marks a formula's baseline.
const BASELINE_MARK: &str = "chartographer-baseline";

/// The heights of the baseline marks in a frame, in points from the page's top.
fn find_marks(frame: &Frame, top: f64, marks: &mut Vec<f64>) {
    for (pos, item) in frame.items() {
        let y = top + pos.y.to_pt();
        match item {
            FrameItem::Group(group) => find_marks(&group.frame, y, marks),
            FrameItem::Tag(Tag::Start(content, _)) => {
                let value = content.to_packed::<MetadataElem>().map(|m| &m.value);
                if value == Some(&BASELINE_MARK.into_value()) {
                    marks.push(y);
                }
            }
            _ => {}
        }
    }
}
/// Rules that keep what is in a matrix, vector or cases the size it is when the
/// formula is on its own. Typst shrinks it to the size of a subscript in a
/// sentence, and pieces drawn over each other shift.
const GRIDS: &str = "show std.math.mat: std.math.display; \
                     show std.math.vec: std.math.display; \
                     show std.math.cases: std.math.display;";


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

    fn file(id: &str) -> Owner {
        Owner::File(id.into())
    }

    #[test]
    fn each_owner_keeps_its_latest_render() {
        let r = Renderer::new();
        let from = |owner: Owner| r.cache.lock().unwrap().get(&(owner, MathStyle::Display)).map(|c| c.from);
        let len = || r.cache.lock().unwrap().len();
        let window = || Owner::Window("doc-1".into());
        let x = r.render_math(file("a"), "", "x", MathStyle::Display).unwrap();
        let first = from(file("a"));

        // Editing in a window leaves the saved file's render alone.
        for text in ["x^2", "x^3"] {
            r.render_math(window(), "", text, MathStyle::Display).unwrap();
        }
        assert_eq!((len(), from(file("a"))), (2, first));

        // A changed formula or prelude replaces the old render; a style adds one.
        let y = r.render_math(file("a"), "", "y", MathStyle::Display).unwrap();
        assert_ne!(x.light, y.light);
        let second = from(file("a"));
        r.render_math(file("a"), "#let a = 1", "y", MathStyle::Display).unwrap();
        assert!(first != second && second != from(file("a")));
        assert_eq!(len(), 2);
        r.render_math(file("a"), "", "y", MathStyle::Inline).unwrap();
        assert_eq!(len(), 3);

        // An error drops the render it replaces; owners that are gone go too.
        assert!(r.render_math(window(), "", "#nope", MathStyle::Display).is_err());
        assert_eq!((len(), from(window())), (2, None));
        r.render_math(file("b"), "", "z", MathStyle::Display).unwrap();
        r.retain(|owner| *owner == file("b"));
        assert_eq!((len(), from(file("a"))), (1, None));
    }

    #[test]
    fn renders_simple_formula() {
        let r = Renderer::new().render_math(file("a"), "", "x^2 + 1", MathStyle::Display).unwrap();
        assert!(r.light.starts_with("<svg"));
        assert!(r.dark.starts_with("<svg"));
        assert_ne!(r.light, r.dark);
    }

    #[test]
    fn formula_can_end_in_a_comment() {
        let r = Renderer::new();
        for style in [MathStyle::Display, MathStyle::Inline] {
            let render = |math| r.render_math(file("a"), "", math, style).unwrap().light;
            assert_eq!(render("x^2 // the square"), render("x^2"));
        }
    }

    #[test]
    fn finds_the_baseline_of_one_line() {
        let r = Renderer::new();
        let baseline = |math| r.render_math(file("a"), "", math, MathStyle::Inline).unwrap().baseline;
        // Nothing below it but the margin.
        assert!((baseline("k = 1").unwrap() - 4.0).abs() < 0.5, "{:?}", baseline("k = 1"));
        assert!(baseline("y").unwrap() > baseline("x").unwrap() + 2.0);
        assert!(baseline("a / b").unwrap() > baseline("y").unwrap());
        assert!(baseline("a & b").is_some());
        // Several lines have no one baseline.
        assert_eq!(baseline("a \\ b"), None);
        assert_eq!(baseline("a &= b \\ &= c"), None);
        assert_eq!(r.render_math(file("a"), "", "x", MathStyle::Display).unwrap().baseline, None);
        // Mistakes at the edges are still mistakes.
        for math in ["^2", "x_"] {
            assert!(r.render_math(file("a"), "", math, MathStyle::Inline).is_err(), "{math}");
        }
    }

    #[test]
    fn renders_empty_formula() {
    #[test]
    fn grids_are_one_size_in_both_styles() {
        let r = Renderer::new();
        let size = |math, style| -> [f64; 2] {
            let svg = r.render_math(file("a"), "", math, style).unwrap().light;
            let get = |name| svg.split_once(name).unwrap().1.split_once("pt").unwrap().0.parse().unwrap();
            [get(" width=\""), get(" height=\"")]
        };
        for math in ["mat(delim: #none, a > 0, f'; c, d)", "vec(a, b)", "cases(a, b)"] {
            let [display, inline] = [MathStyle::Display, MathStyle::Inline].map(|style| size(math, style));
            // Only the side margins differ.
            assert!((display[0] - inline[0] - 6.0).abs() < 0.01, "{math}: {display:?} {inline:?}");
            assert!((display[1] - inline[1]).abs() < 0.01, "{math}: {display:?} {inline:?}");
        }
    }

        assert!(Renderer::new().render_math(file("a"), "", "", MathStyle::Display).is_ok());
        assert!(Renderer::new().render_math(file("a"), "", "", MathStyle::Inline).is_ok());
    }

    #[test]
    fn inline_style_is_more_compact() {
        let renderer = Renderer::new();
        let height = |math, style| -> f64 {
            let svg = renderer.render_math(file("a"), "", math, style).unwrap().light;
            let at = svg.find("height=\"").unwrap() + 8;
            svg[at..].split(|c: char| !c.is_ascii_digit() && c != '.').next().unwrap().parse().unwrap()
        };
        for math in ["a / b", "sum_(n=1)^oo 1/n^2", "a, b; c \\ &= integral_0^1 x dif x"] {
            assert!(height(math, MathStyle::Inline) < height(math, MathStyle::Display), "{math}");
        }
        // Not cut to a text line: a tall formula keeps its height.
        assert!(height("a \\ b \\ c", MathStyle::Inline) > 50.0);
    }

    #[test]
    fn prelude_definitions_apply() {
        let renderer = Renderer::new();
        let prelude = "#let up = $smile #h(-.75em) arrow.t$\n";
        assert!(renderer.render_math(file("a"), prelude, "x up y", MathStyle::Display).is_ok());
        // Without the prelude, `up` is unknown.
        assert!(renderer.render_math(file("a"), "", "x up y", MathStyle::Display).is_err());
    }

    #[test]
    fn prelude_errors_name_their_line() {
        let errs = Renderer::new().render_math(file("a"), "#let a = 1\n#nope", "x", MathStyle::Display).unwrap_err();
        assert!(errs[0].message.starts_with("math prelude, line 2:"), "{}", errs[0].message);
        assert!(errs[0].range.is_none());
    }

    #[test]
    fn error_range_points_into_math() {
        let math = "x + #nope";
        for style in [MathStyle::Display, MathStyle::Inline] {
            let errs = Renderer::new().render_math(file("a"), "#let a = 1", math, style).unwrap_err();
            assert!(!errs.is_empty());
            let r = errs[0].range.clone().expect("range in user text");
            assert!(math[r].contains("nope"));
        }
    }
}
