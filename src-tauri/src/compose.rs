//! Embedding snippets in Markdown documents by id: `![alt](id)`.
//!
//! Each embedded snippet is rendered on its own and its finished HTML placed
//! as a block, so nothing in it can change the formatting around it. A
//! reference that cannot be shown (no such id, two files with one id, a
//! circular reference, a render error) becomes a visible placeholder saying
//! why, and the rest of the document still renders.

use std::collections::HashMap;

use chartographer_corpus::{Corpus, Kind, is_id};
use chartographer_render::{MathStyle, Owner, Renderer, TEXT_SIZE, graphic, markdown};
use markdown::{Embed, escape};

pub struct Composer<'a> {
    renderer: &'a Renderer,
    corpus: &'a Corpus,
    /// The math prelude, or why it could not be read.
    prelude: &'a Result<String, String>,
    /// File names by id (more than one is an error to show).
    by_id: HashMap<String, Vec<(String, Kind)>>,
    /// Ids being rendered, outermost first, to catch circular references.
    stack: Vec<String>,
}

impl<'a> Composer<'a> {
    /// `top` is the id of the document being rendered, if it has one.
    pub fn new(
        renderer: &'a Renderer,
        corpus: &'a Corpus,
        prelude: &'a Result<String, String>,
        top: Option<String>,
    ) -> Result<Self, String> {
        let mut by_id: HashMap<String, Vec<(String, Kind)>> = HashMap::new();
        for entry in corpus.list().map_err(|e| e.to_string())? {
            if let Some(parsed) = entry.parsed {
                by_id.entry(parsed.id).or_default().push((entry.name, entry.kind));
            }
        }
        Ok(Self { renderer, corpus, prelude, by_id, stack: top.into_iter().collect() })
    }

    /// Render a Markdown document, with its embeds.
    pub fn document(&mut self, text: &str) -> String {
        markdown::to_html_with(text, &mut |target, alt| self.embed(target, alt))
    }

    /// The snippet for one `![alt](target)`, or `None` if the target is not an id
    /// (an ordinary image).
    fn embed(&mut self, target: &str, alt: &str) -> Option<Embed> {
        let id = target.trim();
        if !is_id(id) {
            return None;
        }
        Some(self.snippet(id, alt).unwrap_or_else(|why| placeholder(id, alt, &why)))
    }

    /// A formula's picture, and CSS to put its baseline on that of the text
    /// around it.
    fn formula(&self, id: &str, text: &str, alt: &str, style: MathStyle) -> Result<(String, String), String> {
        let prelude = self.prelude.as_ref().map_err(|e| format!("math prelude: {e}"))?;
        let r = self.renderer.render_math(Owner::File(id.to_owned()), prelude, text, style).map_err(|diags| {
            diags.first().map_or("could not render".into(), |d| d.message.clone())
        })?;
        let width = match style {
            MathStyle::Display => None,
            MathStyle::Inline => svg_width(&r.light).map(to_ems),
        };
        let css = r.baseline.map_or(String::new(), |b| format!("vertical-align:{:.3}em", -to_ems(b)));
        Ok((picture(&r.light, &r.dark, alt, width), css))
    }

    fn snippet(&mut self, id: &str, alt: &str) -> Result<Embed, String> {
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
        let text = self.corpus.read(&name).map_err(|e| e.to_string())?;
        let mut inline_body = None;
        let mut inline_style = String::new();
        let body = match kind {
            Kind::Formula => {
                let (picture, css) = self.formula(id, &text, alt, MathStyle::Inline)?;
                inline_body = Some(picture);
                inline_style = css;
                self.formula(id, &text, alt, MathStyle::Display)?.0
            }
            Kind::Document => {
                self.stack.push(id.to_owned());
                let html = self.document(&text);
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

    fn render(files: &[(&str, &str)], top: Option<&str>, text: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let corpus = Corpus::init(dir.path()).unwrap();
        for (name, body) in files {
            fs::write(dir.path().join(name), body).unwrap();
        }
        let renderer = Renderer::new();
        let prelude = Ok("#let zed = $z$".to_owned());
        Composer::new(&renderer, &corpus, &prelude, top.map(str::to_owned)).unwrap().document(text)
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
