//! Embedding snippets in Markdown documents by id: `![alt](id)`, and rendering
//! the equations written in them: `$f$`, `$$f$$`.
//!
//! Each embedded snippet is rendered on its own and its finished HTML placed
//! as a block, so nothing in it can change the formatting around it. Its title
//! holds options for how it is shown there, separated by commas:
//! `![alt](id "boxed")` has a border, and `![alt](id "sidebar")` shows only its alt
//! text until that is clicked. A reference that cannot be shown (no such id, two files with one id, a
//! circular reference, a render error) becomes a visible placeholder saying
//! why, and the rest of the document still renders.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use chartographer_corpus::{Corpus, Kind, is_id};
use chartographer_render::{MathStyle, Owner, Renderer, TEXT_SIZE, graphic, markdown};
use markdown::{Embed, Insert, escape};

pub struct Composer<'a> {
    renderer: &'a Renderer,
    corpus: &'a Corpus,
    /// The math prelude, or why it could not be read.
    prelude: &'a Result<String, String>,
    /// File names by id (more than one is an error to show).
    by_id: HashMap<String, Vec<(String, Kind)>>,
    /// Ids being rendered, outermost first, to catch circular references.
    stack: Vec<String>,
    /// Whose render this is, for the cache.
    owner: Owner,
    /// Unsaved text of snippets, by id, shown instead of what is saved.
    unsaved: HashMap<String, String>,
    /// The equations found so far.
    equations: HashSet<String>,
    /// What is wrong with formulas that could be drawn, each once.
    warnings: RefCell<Vec<String>>,
}

impl<'a> Composer<'a> {
    /// `top` is the id of the document being rendered, if it has one.
    pub fn new(
        renderer: &'a Renderer,
        corpus: &'a Corpus,
        prelude: &'a Result<String, String>,
        top: Option<String>,
        owner: Owner,
        unsaved: HashMap<String, String>,
    ) -> Result<Self, String> {
        let mut by_id: HashMap<String, Vec<(String, Kind)>> = HashMap::new();
        for entry in corpus.list().map_err(|e| e.to_string())? {
            if let Some(parsed) = entry.parsed {
                by_id.entry(parsed.id).or_default().push((entry.name, entry.kind));
            }
        }
        Ok(Self { renderer, corpus, prelude, by_id, stack: top.into_iter().collect(), owner, unsaved, equations: HashSet::new(), warnings: RefCell::default() })
    }

    /// What is wrong with formulas that were rendered, starting with the snippet's id.
    pub fn into_warnings(self) -> Vec<String> {
        self.warnings.into_inner()
    }

    /// A snippet's text.
    fn read(&self, id: &str, name: &str) -> Result<String, String> {
        match self.unsaved.get(id) {
            Some(text) => Ok(text.clone()),
            None => self.corpus.read(name).map_err(|e| e.to_string()),
        }
    }

    /// Render the top document, with its headings at the levels they have where it
    /// is embedded. The renderer then forgets the equations that it no longer has.
    pub fn render(&mut self, text: &str) -> String {
        let under = self.stack.first().map_or(0, |id| self.level_of(id));
        let html = self.document(text, under);
        self.renderer.retain(|owner| match owner {
            Owner::Equation(document, text) => **document != self.owner || self.equations.contains(text),
            _ => true,
        });
        html
    }

    /// Render the top document by itself: its headings have the levels they are
    /// written with.
    pub fn render_alone(&mut self, text: &str) -> String {
        self.document(text, 0)
    }

    /// The level of the heading that a document is under where it is embedded, all
    /// the way up: the highest, if it is in several places, and 0 if in none.
    fn level_of(&self, id: &str) -> usize {
        // Files that cannot be read are left out: their own renders say so.
        let texts: Vec<(&str, String)> = self
            .by_id
            .iter()
            .flat_map(|(id, files)| files.iter().map(move |(name, kind)| (id, name, kind)))
            .filter(|(_, _, kind)| matches!(kind, Kind::Document))
            .filter_map(|(id, name, _)| Some((id.as_str(), self.read(id, name).ok()?)))
            .collect();
        highest(id, &texts, &mut vec![]).unwrap_or(0)
    }

    /// Render a Markdown document, with its embeds. `under` is the level of the
    /// heading it is under.
    fn document(&mut self, text: &str, under: usize) -> String {
        markdown::to_html_with(text, under, &mut |insert| match insert {
            Insert::Image { target, alt, title, under } => self.embed(target, alt, title, under),
            Insert::Math { text, display } => Some(self.equation(text, display)),
        })
    }

    /// An equation written in a document. It has no id, so it is not an `embed`
    /// to the windows, which can be picked and opened.
    fn equation(&mut self, text: &str, display: bool) -> Embed {
        self.equations.insert(text.to_owned());
        let owner = || Owner::Equation(Box::new(self.owner.clone()), text.to_owned());
        let source = text.trim();
        let render = || {
            let (inline, css) = self.formula(owner(), text, source, MathStyle::Inline)?;
            let block = if display { self.formula(owner(), text, source, MathStyle::Display)?.0 } else { String::new() };
            Ok::<_, String>((block, inline, css))
        };
        match render() {
            Ok((body, inline, inline_style)) => Embed {
                attributes: format!("title=\"{}\"", escape(source)),
                class: "math formula".into(),
                body,
                inline_body: Some(inline),
                inline_style,
            },
            Err(why) => {
                let body = format!("⚠ {}: {}", escape(source), escape(&why));
                Embed {
                    attributes: format!("title=\"{}\"", escape(&why)),
                    class: "math embed-error".into(),
                    inline_body: Some(body.clone()),
                    inline_style: String::new(),
                    body,
                }
            }
        }
    }

    /// The snippet for one `![alt](target "options")`, or `None` if the target is not an id
    /// (an ordinary image).
    fn embed(&mut self, target: &str, alt: &str, options: &str, under: usize) -> Option<Embed> {
        let id = target.trim();
        if !is_id(id) {
            return None;
        }
        let embed = self.snippet(id, alt, under).unwrap_or_else(|why| placeholder(id, alt, &why));
        Some(with_options(embed, if alt.is_empty() { id } else { alt }, options))
    }

    /// A formula's picture, and CSS to put its baseline on that of the text
    /// around it.
    fn formula(&self, owner: Owner, text: &str, alt: &str, style: MathStyle) -> Result<(String, String), String> {
        let prelude = self.prelude.as_ref().map_err(|e| format!("math prelude: {e}"))?;
        let id = match &owner {
            Owner::File(id) | Owner::Unsaved(_, id) => Some(id.clone()),
            _ => None,
        };
        let r = self.renderer.render_math(owner, prelude, text, style).map_err(|diags| {
            diags.first().map_or("could not render".into(), |d| d.message.clone())
        })?;
        for warning in r.warnings {
            let warning = id.as_ref().map_or(warning.clone(), |id| format!("{id}: {warning}"));
            let mut all = self.warnings.borrow_mut();
            if !all.contains(&warning) {
                all.push(warning);
            }
        }
        let width = match style {
            MathStyle::Display => None,
            MathStyle::Inline => svg_width(&r.light).map(to_ems),
        };
        let css = r.baseline.map_or(String::new(), |b| format!("vertical-align:{:.3}em", -to_ems(b)));
        Ok((picture(&r.light, &r.dark, alt, width), css))
    }

    fn snippet(&mut self, id: &str, alt: &str, under: usize) -> Result<Embed, String> {
        let (name, kind) = match self.by_id.get(id).map(Vec::as_slice) {
            None | Some([]) => return Err("no file has this id".into()),
            Some([one]) => one.clone(),
            Some(many) => {
                let names: Vec<&str> = many.iter().map(|(n, _)| n.as_str()).collect();
                return Err(format!("{} files have this id: {}", many.len(), names.join(", ")));
            }
        };
        if self.stack.iter().any(|s| s == id) {
            let mut path = self.stack.clone();
            path.push(id.to_owned());
            return Err(format!("circular reference: {}", path.join(" → ")));
        }
        let text = self.read(id, &name)?;
        let mut inline_body = None;
        let mut inline_style = String::new();
        let body = match kind {
            Kind::Formula => {
                let owner = || match self.unsaved.contains_key(id) {
                    true => Owner::Unsaved(Box::new(self.owner.clone()), id.to_owned()),
                    false => Owner::File(id.to_owned()),
                };
                let (picture, css) = self.formula(owner(), &text, alt, MathStyle::Inline)?;
                inline_body = Some(picture);
                inline_style = css;
                self.formula(owner(), &text, alt, MathStyle::Display)?.0
            }
            Kind::Document => {
                self.stack.push(id.to_owned());
                let html = self.document(&text, under);
                self.stack.pop();
                html
            }
            Kind::Text => format!("<pre>{}</pre>", escape(&text)),
            // As an image, so nothing in the SVG can run.
            Kind::Graphic => {
                let picture = picture(&text, &graphic::dark(&text), alt, None);
                inline_body = Some(picture.clone());
                picture
            }
            Kind::Settings | Kind::Other => return Err(format!("{name} cannot be embedded")),
        };
        let class = match kind {
            Kind::Formula => "formula",
            Kind::Document => "document",
            Kind::Graphic => "graphic",
            _ => "text",
        };
        Ok(Embed {
            attributes: attributes(id, if alt.is_empty() { id } else { alt }),
            class: format!("embed {class}"),
            body,
            inline_body,
            inline_style,
        })
    }
}

/// An embed shown as its options say. Those that are not known are listed after it.
fn with_options(mut embed: Embed, title: &str, options: &str) -> Embed {
    let mut unknown = vec![];
    let mut sidebar = false;
    for option in options.split(',').map(str::trim).filter(|o| !o.is_empty()) {
        match option {
            "boxed" => embed.class.push_str(" boxed"),
            "sidebar" => sidebar = true,
            other => unknown.push(other),
        }
    }
    // What cannot be shown says why, as anywhere else.
    if sidebar && !embed.class.contains("embed-error") {
        // Nor may a closed one hide what is wrong in it.
        let broken = ["class=\"embed embed-error", "class=\"math embed-error", "class=\"option-error"];
        let warning = match broken.iter().any(|class| embed.body.contains(class)) {
            true => " <span class=\"sidebar-error\" title=\"Something in it has an error\">⚠</span>",
            false => "",
        };
        embed.class.push_str(" sidebar");
        embed.body = format!("<details><summary>{}{warning}</summary><div class=\"sidebar-body\">{}</div></details>", escape(title), embed.body);
        // It opens to a block, so it is never in a sentence.
        embed.inline_body = None;
    }
    if !unknown.is_empty() {
        let note = format!("<span class=\"option-error\">⚠ unknown option: {}</span>", escape(&unknown.join(", ")));
        embed.body.push_str(&note);
        if let Some(body) = &mut embed.inline_body {
            body.push_str(&note);
        }
    }
    embed
}

/// [`Composer::level_of`] among documents given by id and text, or `None` if
/// nothing embeds it but itself. `below` holds the documents it was reached from.
fn highest(id: &str, texts: &[(&str, String)], below: &mut Vec<String>) -> Option<usize> {
    below.push(id.to_owned());
    let mut levels = vec![];
    for (caller, text) in texts {
        if below.iter().any(|b| b == caller) || !text.contains(id) {
            continue;
        }
        let mut here: Option<usize> = None;
        markdown::to_html_with(text, 0, &mut |insert| {
            if let Insert::Image { target, under, .. } = insert
                && target.trim() == id
            {
                here = Some(here.map_or(under, |h| h.min(under)));
            }
            None
        });
        if let Some(here) = here {
            levels.push(here + highest(caller, texts, below).unwrap_or(0));
        }
    }
    below.pop();
    levels.into_iter().min()
}

/// The size of a formula in a sentence, as a multiple of the text around it. A
/// little over 1, as the math font has smaller lowercase letters than the page's.
const INLINE_SIZE: f64 = 1.1;

/// A length in a formula, in points, as ems of the text around it.
fn to_ems(points: f64) -> f64 {
    points / TEXT_SIZE * INLINE_SIZE
}

/// The width of an SVG from Typst, in points.
fn svg_width(svg: &str) -> Option<f64> {
    svg.split_once(" width=\"")?.1.split_once("pt\"")?.0.parse().ok()
}

/// An image with a light and a dark version, at its own size or `width` ems
/// wide. As an image, so nothing in the SVG can run.
fn picture(light: &str, dark: &str, alt: &str, width: Option<f64>) -> String {
    let style = width.map_or(String::new(), |w| format!(" style=\"width:{w:.3}em\""));
    format!(
        "<picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"{}\">\
         <img alt=\"{}\"{style} src=\"{}\"></picture>",
        svg_url(dark),
        escape(alt),
        svg_url(light),
    )
}

fn placeholder(id: &str, alt: &str, why: &str) -> Embed {
    let label = if alt.is_empty() { id.to_owned() } else { format!("{alt} ({id})") };
    let body = format!("⚠ {}: {}", escape(&label), escape(why));
    Embed {
        attributes: attributes(id, why),
        class: "embed embed-error".into(),
        inline_body: Some(body.clone()),
        inline_style: String::new(),
        body,
    }
}

fn attributes(id: &str, title: &str) -> String {
    format!("data-id=\"{id}\" title=\"{}\"", escape(title))
}

/// A data URL for an SVG, safe inside a double-quoted attribute and a srcset.
fn svg_url(svg: &str) -> String {
    let mut out = String::from("data:image/svg+xml;charset=utf-8,");
    for b in svg.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/:=;".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn warnings_name_the_snippet() {
        let dir = std::env::temp_dir().join(format!("chartographer-warnings-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let loops = "#import \"graph.typ\": *\n#graph(x: (0, 9), plot(pieces((2, 0), swing((4, 0), 270))))";
        for (name, text) in [(chartographer_corpus::MARKER, ""), ("aaaaa1.typ", loops), ("bbbbb2.md", "![](aaaaa1)")] {
            fs::write(dir.join(name), text).unwrap();
        }
        let (renderer, corpus) = (Renderer::new(), Corpus::open(&dir).unwrap());
        let prelude = Ok(String::new());
        let render = |unsaved| {
            let owner = Owner::Window("doc-1".into());
            let mut composer = Composer::new(&renderer, &corpus, &prelude, None, owner, unsaved).unwrap();
            composer.render("![](bbbbb2) and ![](aaaaa1)\n\n![](aaaaa1)");
            composer.into_warnings()
        };
        // Once, though it is there three times; and again when it comes from the cache.
        for _ in 0..2 {
            assert_eq!(render(HashMap::new()), ["aaaaa1: graph: not a function for 4 < x < 6"]);
        }
        assert!(render(HashMap::from([("aaaaa1".into(), "x".into())])).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    fn render(files: &[(&str, &str)], top: Option<&str>, text: &str) -> String {
        render_unsaved(files, &[], top, text)
    }

    fn render_unsaved(files: &[(&str, &str)], unsaved: &[(&str, &str)], top: Option<&str>, text: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let corpus = Corpus::init(dir.path()).unwrap();
        for (name, body) in files {
            fs::write(dir.path().join(name), body).unwrap();
        }
        let renderer = Renderer::new();
        let prelude = Ok("#let zed = $z$".to_owned());
        let owner = Owner::Window("doc-1".into());
        let unsaved = unsaved.iter().map(|(id, text)| (id.to_string(), text.to_string())).collect();
        Composer::new(&renderer, &corpus, &prelude, top.map(str::to_owned), owner, unsaved).unwrap().render(text)
    }

    #[test]
    fn equations_are_rendered_where_they_are() {
        let files = [("bbbbb2.md", "inner $b$")];
        let html = render(&files, None, "so $zed$ and $nope$\n\n$$zed^2$$\n\n![](bbbbb2)\n");
        assert!(html.contains("so <span class=\"math formula inline\" title=\"zed\" style=\"vertical-align:-0."), "{html}");
        assert!(html.contains("<span class=\"math embed-error inline\" title=\"unknown variable: nope\">⚠ nope: "), "{html}");
        assert!(html.contains("<div class=\"math formula\" title=\"zed^2\"><picture>"), "{html}");
        assert!(html.contains("<p>inner <span class=\"math formula inline\" title=\"b\""), "{html}");
    }

    #[test]
    fn unsaved_text_is_shown_instead_of_the_file() {
        let files = [("aaaaa1.typ", "a"), ("bbbbb2.md", "old ![](aaaaa1)")];
        let text = "![](bbbbb2)\n\n![eq](aaaaa1)\n";
        let saved = render(&files, None, text);
        let html = render_unsaved(&files, &[("bbbbb2", "new ![](aaaaa1)")], None, text);
        assert_eq!(html, saved.replace("old", "new"));
        let html = render_unsaved(&files, &[("aaaaa1", "nope")], None, text);
        assert_eq!(html.matches("unknown variable: nope").count(), 4, "{html}"); // a title and a body each
    }

    #[test]
    fn options_in_the_title() {
        let files = [("aaaaa1.typ", "a"), ("bbbbb2.md", "b")];
        let html = render(&files, None, "![x](aaaaa1 \"boxed\")\n\nso ![x](aaaaa1 'boxed,') is\n\n![](bbbbb2 \"boxed\")\n");
        assert!(html.contains("<div class=\"embed formula boxed\" data-id=\"aaaaa1\" title=\"x\">"), "{html}");
        assert!(html.contains("<span class=\"embed formula boxed inline\""), "{html}");
        assert!(html.contains("<div class=\"embed document boxed\""), "{html}");
        assert!(!html.contains("option-error"), "{html}");
        let html = render(&files, None, "![](bbbbb2 \"boxd, boxed , <i>\")\n");
        assert!(html.contains("<div class=\"embed document boxed\""), "{html}");
        assert!(html.contains("⚠ unknown option: boxd, &lt;i&gt;</span></div>"), "{html}");
    }

    #[test]
    fn exported_documents_keep_their_own_levels() {
        let dir = tempfile::tempdir().unwrap();
        let corpus = Corpus::init(dir.path()).unwrap();
        for (name, text) in [("aaaaa1.md", "# A\n\n![](bbbbb2)"), ("bbbbb2.md", "# B\n\n![](ccccc3)"), ("ccccc3.md", "# C")] {
            fs::write(dir.path().join(name), text).unwrap();
        }
        let (renderer, prelude) = (Renderer::new(), Ok(String::new()));
        let owner = Owner::Window("export-0".into());
        let mut composer = Composer::new(&renderer, &corpus, &prelude, Some("bbbbb2".into()), owner, HashMap::new()).unwrap();
        let html = composer.render_alone("# B\n\n![](ccccc3)");
        assert!(html.contains("<h1>B</h1>") && html.contains("<h2>C</h2>"), "{html}");
    }

    #[test]
    fn sidebars() {
        let files = [("aaaaa1.typ", "a"), ("bbbbb2.md", "# Why\n\nb"), ("ccccc3.md", "$nope$")];
        let html = render(&files, None, "# A\n\n![a < b](bbbbb2 \"sidebar\")\n\n![](aaaaa1 \"boxed, sidebar\")\n");
        assert!(html.contains("<div class=\"embed document sidebar\" data-id=\"bbbbb2\" title=\"a &lt; b\"><details><summary>a &lt; b</summary><div class=\"sidebar-body\"><h2>Why</h2>"), "{html}");
        assert!(html.contains("<div class=\"embed formula boxed sidebar\" data-id=\"aaaaa1\" title=\"aaaaa1\"><details><summary>aaaaa1</summary><div class=\"sidebar-body\"><picture>"), "{html}");
        // In a sentence it is still a block.
        let html = render(&files, None, "see ![x](aaaaa1 \"sidebar\") there\n");
        assert!(html.contains("<p>see</p>\n<div class=\"embed formula sidebar\""), "{html}");
        // Errors show while it is closed.
        let html = render(&files, None, "![x](ccccc3 \"sidebar\")\n\n![y](zzzzz9 \"sidebar\")\n\n![z](bbbbb2 \"sidebar, wide\")\n");
        assert!(html.contains("<summary>x <span class=\"sidebar-error\""), "{html}");
        assert!(html.contains("⚠ y (zzzzz9): no file has this id</div>"), "{html}");
        assert!(html.contains("<summary>z</summary>") && html.contains("</details><span class=\"option-error\">"), "{html}");
    }

    #[test]
    fn embeds_each_kind() {
        let html = render(
            &[
                ("aaaaa1 [x].typ", "zed^2"),
                ("bbbbb2.md", "inner *em*"),
                ("ccccc3.txt", "a < b"),
                ("ddddd4 [chart].svg", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            ],
            None,
            "![square](aaaaa1)\n\n![](bbbbb2)\n\n![](ccccc3)\n\n![cat](cat.png)\n\n![chart](ddddd4)\n",
        );
        assert!(html.contains(r#"<div class="embed graphic" data-id="ddddd4" title="chart"><picture><source media="(prefers-color-scheme: dark)" srcset="data:image/svg+xml"#), "{html}");
        assert!(html.contains(r#"<div class="embed formula" data-id="aaaaa1" title="square"><picture>"#), "{html}");
        assert!(html.contains("data:image/svg+xml;charset=utf-8,%3Csvg"));
        assert!(html.contains(r#"<div class="embed document" data-id="bbbbb2" title="bbbbb2"><p>inner <em>em</em></p>"#));
        assert!(html.contains("<pre>a &lt; b</pre>"));
        assert!(html.contains(r#"<img src="cat.png" alt="cat" />"#));
    }

    #[test]
    fn formulas_in_a_sentence_scale_with_its_text() {
        let files = [("aaaaa1.typ", "k = 0")];
        let html = render(&files, None, "from ![k](aaaaa1) on\n");
        assert!(html.contains("<img alt=\"k\" style=\"width:"), "{html}");
        assert!(html.contains("title=\"k\" style=\"vertical-align:-0."), "{html}");
        let html = render(&files, None, "![k](aaaaa1)\n");
        assert!(html.contains("<img alt=\"k\" src="), "{html}");
        assert_eq!(svg_width("<svg viewBox=\"0 0 3 1\" width=\"32.5pt\" height=\"9pt\">"), Some(32.5));
    }

    #[test]
    fn headings_nest_through_embeds() {
        let files = [("aaaaa1.md", "# Problem\n\n![](bbbbb2)"), ("bbbbb2.md", "# Part")];
        let html = render(&files, None, "![](bbbbb2)\n\n# Unit\n\n## Section\n\n![](aaaaa1)\n");
        for part in ["<h1>Part</h1>", "<h2>Section</h2>", "<h3>Problem</h3>", "<h4>Part</h4>"] {
            assert!(html.contains(part), "{part}: {html}");
        }
    }

    #[test]
    fn a_document_alone_has_the_levels_it_has_where_it_is_embedded() {
        let mut files = vec![
            ("aaaaa1.md", "# Book\n\n## Unit\n\n![](bbbbb2)"),
            ("bbbbb2.md", "# Problem\n\n![](ccccc3)"),
            ("ccccc3.md", "# Part"),
        ];
        let part = |files: &[(&str, &str)]| render(files, Some("ccccc3"), "# Part");
        assert_eq!(part(&files), "<h4>Part</h4>\n");
        assert_eq!(render(&files, Some("aaaaa1"), "# Book"), "<h1>Book</h1>\n");
        // In two places: the higher. A mention in code is not a place.
        files.push(("ddddd4.md", "`![](ccccc3)`\n\n# Sheet\n\n![](ccccc3)"));
        assert_eq!(part(&files), "<h2>Part</h2>\n");
        // Circular references end.
        assert_eq!(render(&[("aaaaa1.md", "# A\n![](bbbbb2)"), ("bbbbb2.md", "# B\n![](aaaaa1)")], Some("bbbbb2"), "# B"), "<h2>B</h2>\n");
    }

    #[test]
    fn problems_become_placeholders() {
        let html = render(
            &[
                ("aaaaa1.md", "![](bbbbb2)"),
                ("bbbbb2.md", "![](aaaaa1)"),
                ("ddddd4 [one].md", ""),
                ("ddddd4 [two].md", ""),
                ("eeeee5.typ", "undefinedname"),
            ],
            Some("aaaaa1"),
            "![](bbbbb2)\n\n![missing](zzzzz9)\n\n![](ddddd4)\n\n![](eeeee5)\n\nstill here\n",
        );
        assert!(html.contains("circular reference: aaaaa1 → bbbbb2 → aaaaa1"), "{html}");
        assert!(html.contains("⚠ missing (zzzzz9): no file has this id"));
        assert!(html.contains("2 files have this id: ddddd4 [one].md, ddddd4 [two].md"));
        assert!(html.contains("unknown variable: undefinedname"));
        assert!(html.contains("<p>still here</p>"));
    }
}
