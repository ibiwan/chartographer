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
use typst::foundations::{Bytes, Datetime, Duration, Value};
use typst::introspection::{MetadataElem, Tag};
use typst::layout::{Frame, FrameItem};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::{LazyHash, hash128};
use typst::{Library, LibraryExt, World, WorldExt};
use typst_layout::PagedDocument;

/// Text colours for the two theme variants.
const LIGHT_FILL: &str = "#1b1b1f";
const DARK_FILL: &str = "#e6e6ea";

/// What a new graph snippet starts with: a formula that loads [`GRAPH`].
pub const GRAPH_TEMPLATE: &str = include_str!("graph-template.typ");

/// The one file a formula can import, as `graph.typ`: functions that draw graphs.
const GRAPH: &str = include_str!("graph.typ");

fn graph_id() -> FileId {
    let path = VirtualPath::new("graph.typ").expect("a plain file name");
    RootedPath::new(VirtualRoot::Project, path).intern()
}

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
    /// An equation written in a document: whose render the document is, and the
    /// equation's text.
    Equation(Box<Owner>, String),
    /// A snippet's unsaved text, shown in a document: whose render the document
    /// is, and the snippet's id.
    Unsaved(Box<Owner>, String),
}

impl Owner {
    /// The file or window this belongs to.
    pub fn root(&self) -> &Owner {
        match self {
            Owner::Equation(document, _) | Owner::Unsaved(document, _) => document.root(),
            owner => owner,
        }
    }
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
    /// What is wrong with it, though it could be drawn.
    pub warnings: Vec<String>,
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
    graph: Source,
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
            graph: Source::new(graph_id(), GRAPH.into()),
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
        let result = self.render_one(prelude, math, style, LIGHT_FILL).and_then(|(light, baseline, warnings)| {
            let (dark, ..) = self.render_one(prelude, math, style, DARK_FILL)?;
            Ok(Rendered { light, dark, baseline, warnings })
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

    /// One SVG, and its [`Rendered::baseline`] and [`Rendered::warnings`].
    fn render_one(
        &self,
        prelude: &str,
        math: &str,
        style: MathStyle,
        fill: &str,
    ) -> Result<(String, Option<f64>, Vec<String>), Vec<Diagnostic>> {
        // Room for ink that sticks out of its box; in a sentence it adds to the
        // spaces between words, so less at the sides.
        let margin = match style {
            MathStyle::Display => "4pt",
            MathStyle::Inline => "(x: 1pt, y: 4pt)",
        };
        let setup = format!(
            "#set page(width: auto, height: auto, margin: {margin}, fill: none)\n\
             #set text(fill: rgb(\"{fill}\"), size: {TEXT_SIZE}pt)\n{COLUMNS}"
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
                format!("\n#{{ {GRIDS} std.math.equation(block: true, {mark} + std.math.inline(chartographer-columns($ "),
                format!("\n$.body)) + {mark}) }}\n"),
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
                    // A mistake found inside graph.typ: point at what called it.
                    let own = world.range(d.span).filter(|_| d.span.id() == Some(world.main()));
                    let call = || {
                        d.trace.iter().map(|t| t.span).filter(|s| s.id() == Some(world.main())).find_map(|s| world.range(s))
                    };
                    let range = own.or_else(call);
                    // What an `assert` has to say is enough.
                    let message = d.message.strip_prefix("assertion failed: ").unwrap_or(&d.message).to_owned();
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
        let (mut marks, mut warnings) = (vec![], vec![]);
        find_marks(&page.frame, 0.0, &mut marks, &mut warnings);
        let baseline = match marks[..] {
            [first, last] if (first - last).abs() < 0.01 => Some(page.frame.height().to_pt() - first),
            _ => None,
        };
        Ok((typst_svg::svg(page, &Default::default()), baseline, warnings))
    }
}

/// Keeps spaces beside words from shifting columns.
const COLUMNS: &str = include_str!("columns.typ");

/// Rules that keep what is in a matrix, vector or cases the size it is when the
/// formula is on its own. Typst shrinks it to the size of a subscript in a
/// sentence, and pieces drawn over each other shift.
const GRIDS: &str = "show std.math.mat: std.math.display; \
                     show std.math.vec: std.math.display; \
                     show std.math.cases: std.math.display;";

/// The value of the metadata that marks a formula's baseline.
const BASELINE_MARK: &str = "chartographer-baseline";

/// How the value of the metadata that holds a warning starts (see graph.typ).
const WARNING_MARK: &str = "chartographer-warning: ";

/// The heights of the baseline marks in a frame, in points from the page's top,
/// and the warnings in it, each once.
fn find_marks(frame: &Frame, top: f64, marks: &mut Vec<f64>, warnings: &mut Vec<String>) {
    for (pos, item) in frame.items() {
        let y = top + pos.y.to_pt();
        match item {
            FrameItem::Group(group) => find_marks(&group.frame, y, marks, warnings),
            FrameItem::Tag(Tag::Start(content, _)) => {
                let Some(mark) = content.to_packed::<MetadataElem>() else { continue };
                let Value::Str(value) = &mark.value else { continue };
                if value.as_str() == BASELINE_MARK {
                    marks.push(y);
                } else if let Some(warning) = value.as_str().strip_prefix(WARNING_MARK) {
                    if !warnings.iter().any(|w| w == warning) {
                        warnings.push(warning.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
}

/// A world of two files: the formula, and `graph.typ`, which it can import. No
/// others are reachable.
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
        } else if id == self.renderer.graph.id() {
            Ok(self.renderer.graph.clone())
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
    fn spaces_beside_words_do_not_shift_columns() {
        let r = Renderer::new();
        for style in [MathStyle::Display, MathStyle::Inline] {
            let render = |math: &str| r.render_math(file("a"), "", math, style).unwrap().light;
            // How far right each 7 is: the first glyph drawn, wherever it is again.
            let sevens = |math: &str| {
                let svg = render(math);
                let glyphs: Vec<_> = svg.split("<g transform=\"matrix(1 0 0 -1 ").skip(1).collect();
                // None for a space, which has nothing to draw.
                let name = |g: &str| Some(g.split("href=\"#").nth(1)?.split('"').next()?.to_owned());
                let seven = name(glyphs[0]);
                assert!(seven.is_some());
                glyphs.iter().filter(|g| name(g) == seven).map(|g| g.split(' ').next().unwrap().to_owned()).collect::<Vec<_>>()
            };
            for and in ["&&", "&", "&&&"] {
                let found = sevens(&format!("7 {and} \"a\" \\ 7 {and} x \\ 7{and}\"a\""));
                assert_eq!(found.len(), 3);
                assert!(found.iter().all(|x| *x == found[0]), "{and}: {found:?}");
            }
            // Nothing else changes.
            assert_eq!(render("7 && x \\ 7 && y"), render("7&&x \\ 7&&y"));
            assert_eq!(render("\"a\" & = 7 \\ x & = 7"), render("\"a\"&=7 \\ x&=7"));
            assert_ne!(render("7 && \"a\""), render("7&&\"a\""));
        }
    }

    #[test]
    fn draws_graphs() {
        let r = Renderer::new();
        let render = |math: &str, style| r.render_math(file("a"), "#let dot = 1", math, style);
        for style in [MathStyle::Display, MathStyle::Inline] {
            render(GRAPH_TEMPLATE, style).unwrap();
        }
        let graph = |body: &str| render(&format!("#import \"graph.typ\": *\n#graph({body})"), MathStyle::Display);
        for body in [
            "",
            "plot(x => x * x)",
            "x: (-3, 3), y: (-4, 4), numbers: 1, plot(x => 1 / x, label: $1 / x$, at: 1), plot(x => 2)",
            "area(x => x, 1, 2, to: x => x * x), boxes(x => x, 0, 4, 4, from: \"middle\"), traps(x => x, 0, 4, 2)",
            "x: (-1, 8), y: (-3, 3), grid: 1, names: ($x$, $y$), plot(pieces((0, 2), (4, -2), parabola((4, -2), (6, 2)), (8, 2)), label: $f$, at: 0, arrows: \"both\")",
            "plot(pieces(parabola((1, 0), (0, 1), (3, 4)), (3, 1), until(4, x => 3 / x)))",
            "area(pieces((0, 1), (2, 3)), 0, 2)",
            "hline(1), hline(2, to: 3, label: $L$, dashed: true), hline(-1, from: 3, to: 1, color: blue), hline(3, from: 2)",
            "note(1, 2, $A_1$), note(2, 1, [some words], color: blue)",
            "arrowline((1, 1), (1, 3), label: $x$), arrowline((3, 2), (1, 2), side: bottom, label: $u$, arrows: \"both\"), arrowline((1, 3), (2, -1), dashed: true, color: blue)",
            "arrowline((1, 1), (1.001, 1), arrows: \"both\"), arrowline((1, 1), (3, 3), arrows: \"start\")",
            "axes: none, names: ($x$, $y$), numbers: 1, plot(x => x)",
            "mark(1, 2, label: $P$, side: right, open: true), tick(2, label: $c$), ytick(1)",
            "y: (-2, 2), vline(1), vline(2, label: $c$, side: bottom, dashed: true), vline(3, to: -1), vline(3, from: 1), vline(1, from: x => 2 * x, to: 1), vline(1, to: x => x, color: blue)",
        ] {
            assert!(graph(body).is_ok(), "{body}: {:?}", graph(body));
        }
        // A jump leaves a gap (two strokes), a steep climb does not.
        let curves = |f: &str| graph(&format!("y: (-3, 3), plot({f})")).unwrap().light.matches("#3a9a2a").count();
        assert_eq!(curves("x => if x <= 2 { 2 } else { -2 }"), 2);
        assert_eq!(curves("x => 2 * calc.tanh(40 * (x - 2.01))"), 1);
        assert_eq!(curves("pieces((1, 2), (2, 2), (2, -2), (3, -2))"), 2);
        for (body, why) in [
            ("plot(pieces((0, 0), parabola((1, -1), (3, 2))))", "it passes (0, −0.25), not (0, 0)"),
            ("plot(pieces((0, 0), parabola((1, 0), (3, 0))))", "level with the vertex"),
            ("plot(pieces(parabola((1, 0), (3, 4))))", "starts with a point"),
            ("area(pieces((0, 1), (2, 3)), 0, 3)", "undefined at x = 2.0"),
            ("vline(3, to: pieces((0, 1), (2, 3)))", "undefined at x = 3"),
            ("arrowline((1, 1), (1, 1))", "same point"),
            ("vline(3, from: pieces((0, 1), (2, 3)))", "undefined at x = 3"),
        ] {
            let e = graph(body).unwrap_err();
            assert!(e[0].message.contains(why), "{body}: {e:?}");
        }
        // The arrowheads are the only solid ink here.
        let heads = |axes: &str| graph(&format!("axes: {axes}, plot(x => x)")).unwrap().light.matches("fill=\"#1b1b1f\"").count();
        assert_eq!(["\"both\"", "\"x\"", "\"y\"", "none"].map(heads), [2, 1, 1, 0]);
        // An area has the color of its curve, and others under it have the next free ones.
        for (areas, colors) in [
            ("area(f, 0, 1)", ["#3a9a2a", "", ""]),
            ("area(g, 0, 1)", ["#4a86e0", "", ""]),
            ("area(f, 0, 1), area(f, 1, 2), area(g, 0, 1)", ["#3a9a2a", "#d9622b", "#4a86e0"]),
            ("area(f, 0, 1), area(f, 1, 2, color: rgb(\"#3a9a2a\"))", ["#d9622b", "#3a9a2a", ""]),
            ("area(x => 1, 0, 1)", ["#3a9a2a", "", ""]),
        ] {
            let all = format!("#import \"graph.typ\": *\n#let f = x => x\n#let g = x => 2 * x\n#graph({areas}, plot(f), plot(g))");
            let svg = render(&all, MathStyle::Display).unwrap().light;
            // The fills that are see-through: #rrggbbaa.
            let fills: Vec<&str> = svg.split("fill=\"").skip(1).map(|f| f.split('"').next().unwrap()).filter(|f| f.len() == 9).map(|f| &f[..7]).collect();
            assert_eq!(fills, colors.into_iter().filter(|c| !c.is_empty()).collect::<Vec<_>>(), "{areas}");
        }
        // Boxes are empty unless given a color.
        let shaded = |body: &str| graph(body).unwrap().light.matches("fill=\"#0000ff").count();
        assert_eq!(shaded("boxes(x => x, 1, 4, 3), traps(x => x, 1, 4, 3)"), 0);
        assert_eq!(shaded("boxes(x => x, 1, 4, 3, color: rgb(\"#0000ff\")), traps(x => x, 1, 4, 2, color: rgb(\"#0000ff\"))"), 5);
        // What is not a function is drawn all the same, with a warning.
        let drawn = |body: &str| {
            let r = graph(body).unwrap_or_else(|e| panic!("{body}: {e:?}"));
            (r.warnings, r.light.contains("#e5142b"))
        };
        for (f, warning) in [
            ("(0, 2), (2, 0), swing((4, 0), 180), (8, 2)", None),
            ("(0, 2), (2, 0), swing((4, 0), -180deg), (8, 2)", None),
            ("(1, 1), swing((2, 0), 90), (4, 0)", None),
            ("(2, 0), (1, 0)", None),
            ("(0, 0), (1, 0), (1, 2), (3, 2)", None),
            ("(2, 0), swing((4, 0), 270), (8, 0)", Some("graph: not a function for 4 < x < 6")),
            ("(2, 0), swing((4, 0), 720)", Some("graph: not a function for 2 < x < 6")),
            ("(0, 0), (2, 1), (1, 2), (3, 3), (6, 3), (5, 4)", Some("graph: not a function for 1 < x < 2 or 5 < x < 6")),
            ("(0, 0), (1, 1), swing((1, 1), 90), (2, 1)", Some("graph: a swing is centered where it starts, (1, 1), so it is left out")),
        ] {
            let all = format!("x: (0, 9), plot(pieces({f}), label: $f$, at: 2, arrows: \"both\"), area(pieces({f}), 2, 2)");
            let warnings: Vec<String> = warning.into_iter().map(str::to_owned).collect();
            assert_eq!(drawn(&all), (warnings, warning.is_some()), "{f}");
        }
        // x fits what is drawn, if not given.
        let same = |a: &str, b: &str| assert_eq!(graph(a).unwrap().light, graph(b).unwrap().light, "{a}");
        for (body, x) in [
            ("plot(pieces((0, -2), (3, 1), swing((4, 1), 180)))", "(0, 5.4)"),
            ("plot(pieces((-2, 1), (3, 1), swing((3, 2), -180), (0, 3)))", "(-2.48, 4.48)"),
            ("plot(through((1, 1), (6, 2)))", "(0, 6)"),
            ("plot(x => x), mark(1, 1)", "(0, 4)"),
            ("plot(x => x), area(x => x, 1, 5)", "(0, 5)"),
            ("plot(x => x), vline(5)", "(0, 5)"),
            ("plot(x => x), note(5, 1, $A$)", "(0, 5)"),
            ("plot(x => x), arrowline((5, 1), (2, 1))", "(0, 5)"),
            ("plot(x => x), hline(1, to: 5)", "(0, 5)"),
        ] {
            same(body, &format!("x: {x}, {body}"));
        }
        // An end not given is the axis, or the edge that `from` leaves.
        same("y: (-2, 4), vline(1, to: 2)", "y: (-2, 4), vline(1, from: 0, to: 2)");
        same("y: (-2, 4), vline(1, from: x => 2 * x)", "y: (-2, 4), vline(1, from: 2, to: 4)");
        same("y: (-2, 4), vline(1)", "y: (-2, 4), vline(1, from: -2, to: 4)");
        // A swing ends where it should, and what is not a function still has heights.
        let checks = "#import \"graph.typ\": *\n#let half = pieces((2, 0), swing((4, 0), 180))\n#assert.eq(half(6), 0)\n#assert.eq(half(4), 2)\n#assert.eq(half(7), none)\n\
                      #let loop = pieces((2, 0), swing((4, 0), 360))\n#assert.eq(loop(4), 2)";
        render(checks, MathStyle::Display).unwrap();
        // A curve goes through its points, with no jump in its slope or bend.
        let checks = "#import \"graph.typ\": *\n#let points = ((0, -2), (2, 1), (3, -2), (6, 3), (7, 1))\n#let f = through(..points)\n\
                      #let near(a, b) = assert(calc.abs(a - b) < 0.01, message: repr((a, b)))\n#let d = 0.0001\n\
                      #let slope(x) = (f(x + d) - f(x - d)) / (2 * d)\n#let bend(x) = (slope(x + 10 * d) - slope(x - 10 * d)) / (20 * d)\n\
                      #for (x, y) in points { near(f(x), y); near(slope(x - 3 * d), slope(x + 3 * d)); assert(calc.abs(bend(x - 0.002) - bend(x + 0.002)) < 0.1) }\n\
                      #near(bend(-1), 0)\n#near(bend(8), 0)\n#let line = through((0, 1), (2, 5))\n#near(line(1), 3)\n#near(line(3), 7)";
        render(checks, MathStyle::Display).unwrap();
        // Mistakes are shown where they are in the snippet, not in graph.typ.
        let wrong = "#import \"graph.typ\": *\n#let f = through((1, 1), (0, 0))\n#graph(plot(f))";
        let e = &render(wrong, MathStyle::Display).unwrap_err()[0];
        assert!(e.message.contains("left to right"), "{e:?}");
        assert!(wrong[e.range.clone().unwrap()].starts_with("through("), "{e:?}");
        // Nothing else can be imported.
        assert!(render("#import \"other.typ\": *", MathStyle::Display).is_err());
    }

    #[test]
    fn renders_empty_formula() {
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
