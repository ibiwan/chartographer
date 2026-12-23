//! Markdown documents.
//!
//! Plain CommonMark (plus tables, strikethrough and definition lists) to an
//! HTML fragment. There is no math syntax: `$` is ordinary text.
//!
//! Raw HTML in the Markdown is shown as text, never interpreted.
//!
//! Embeds use image syntax, `![alt](target)`. The caller decides which targets
//! are embeds and supplies their finished HTML; each is rendered on its own,
//! so nothing in it can change the formatting around it. What else is on an
//! embed's source line decides where it goes:
//!
//! - nothing: a block, splitting the paragraph if there is text on other lines;
//! - only other embeds: side by side with them, in a `div.embed-row`;
//! - words: in the sentence, like a character, as a `span.inline`. Embeds that
//!   cannot be inline (prose) are blocks here too, and split the paragraph.
//!
//! In a table cell, embeds are always placed as if among words.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

const OPTIONS: Options =
    Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_DEFINITION_LIST);

/// Render a Markdown document to an HTML fragment, with no embeds.
pub fn to_html(src: &str) -> String {
    to_html_with(src, &mut |_, _| None)
}

/// A snippet to put in a document.
pub struct Embed {
    /// Its element's attributes, but for the class: `data-id="…" title="…"`.
    pub attributes: String,
    /// Its element's classes, e.g. `embed formula`.
    pub class: String,
    pub body: String,
    /// The body to use in a sentence, if it can go in one. It must have no
    /// block elements, which cannot be inside a paragraph.
    pub inline_body: Option<String>,
    /// CSS for its element in a sentence, if it needs any.
    pub inline_style: String,
}

impl Embed {
    fn block(self) -> String {
        let Embed { attributes, class, body, .. } = self;
        format!("<div class=\"{class}\" {attributes}>{body}</div>")
    }

    fn inline(self, body: &str) -> String {
        let Embed { attributes, class, inline_style, .. } = self;
        let style = match inline_style.as_str() {
            "" => String::new(),
            css => format!(" style=\"{css}\""),
        };
        format!("<span class=\"{class} inline\" {attributes}{style}>{body}</span>")
    }
}

/// Part of a run of inline content.
enum Piece<'a> {
    Event(Event<'a>),
    Embed(Embed),
}

/// Render a Markdown document to an HTML fragment. `embed` is called with each
/// image's target and alt text; returning an embed puts that in its place, and
/// `None` leaves an ordinary image.
pub fn to_html_with(src: &str, embed: &mut dyn FnMut(&str, &str) -> Option<Embed>) -> String {
    let mut events = Parser::new_ext(src, OPTIONS).map(|event| match event {
        // Never pass raw HTML through: show it as text.
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        other => other,
    });

    let mut out: Vec<Event> = Vec::new();
    // The inline content being read: a paragraph's, or that of a heading, tight
    // list item or table cell. Laid out when the next block event ends it.
    let mut run: Vec<Piece> = Vec::new();
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::Paragraph) => lay_out(&mut out, std::mem::take(&mut run), Within::Other),
            Event::End(TagEnd::Paragraph) => lay_out(&mut out, std::mem::take(&mut run), Within::Paragraph),
            Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
                // The image's own events, through its end, in case it stays.
                let mut image = vec![];
                let mut alt = String::new();
                let mut depth = 1;
                for e in events.by_ref() {
                    match &e {
                        Event::Start(Tag::Image { .. }) => depth += 1,
                        Event::End(TagEnd::Image) => depth -= 1,
                        Event::Text(t) | Event::Code(t) => alt.push_str(t),
                        _ => {}
                    }
                    image.push(e);
                    if depth == 0 {
                        break;
                    }
                }
                match embed(&dest_url, &alt) {
                    Some(embed) => run.push(Piece::Embed(embed)),
                    None => {
                        let start = Event::Start(Tag::Image { link_type, dest_url, title, id });
                        run.push(Piece::Event(start));
                        run.extend(image.into_iter().map(Piece::Event));
                    }
                }
            }
            e if is_inline(&e) => run.push(Piece::Event(e)),
            block => {
                let within = match block {
                    Event::End(TagEnd::TableCell) => Within::Cell,
                    _ => Within::Other,
                };
                lay_out(&mut out, std::mem::take(&mut run), within);
                out.push(block);
            }
        }
    }
    lay_out(&mut out, run, Within::Other);
    let mut html_out = String::new();
    html::push_html(&mut html_out, out.into_iter());
    html_out
}

/// What a run of inline content is the content of.
#[derive(Clone, Copy, PartialEq)]
enum Within {
    Paragraph,
    Cell,
    Other,
}

/// Write out a run of inline content, placing its embeds.
fn lay_out<'a>(out: &mut Vec<Event<'a>>, run: Vec<Piece<'a>>, within: Within) {
    let paragraph = within == Within::Paragraph;
    let has_embed = run.iter().any(|p| matches!(p, Piece::Embed(_)));
    if !has_embed {
        // As written, even if empty.
        let events = run.into_iter().filter_map(|p| match p {
            Piece::Event(e) => Some(e),
            Piece::Embed(_) => None,
        });
        return push_text(out, events.collect(), paragraph);
    }

    // For each source line, whether it has words (or anything but embeds).
    let mut worded = vec![false];
    for piece in &run {
        match piece {
            Piece::Event(e) if is_break(e) => worded.push(false),
            Piece::Event(e) if is_content(e) => *worded.last_mut().unwrap() = true,
            _ => {}
        }
    }

    // Blocks on one line so far, then the text since them.
    let mut row: Vec<String> = vec![];
    let mut text: Vec<Event> = vec![];
    let mut line = 0;
    for piece in run {
        match piece {
            Piece::Event(e) => {
                line += usize::from(is_break(&e));
                text.push(e);
            }
            Piece::Embed(mut embed) => {
                if (worded[line] || within == Within::Cell) && let Some(body) = embed.inline_body.take() {
                    text.push(Event::InlineHtml(embed.inline(&body).into()));
                    continue;
                }
                if text.iter().any(|e| is_break(e) || is_content(e)) {
                    push_row(out, &mut row);
                    push_rest(out, &mut text, paragraph);
                }
                text.clear();
                row.push(embed.block());
            }
        }
    }
    push_row(out, &mut row);
    push_rest(out, &mut text, paragraph);
}

/// Blocks that share a line: alone as it is, several in a row.
fn push_row(out: &mut Vec<Event>, row: &mut Vec<String>) {
    let blocks = std::mem::take(row);
    match blocks.len() {
        0 => {}
        1 => out.push(Event::Html(blocks.concat().into())),
        _ => out.push(Event::Html(format!("<div class=\"embed-row\">{}</div>", blocks.concat()).into())),
    }
}

/// The text between blocks, unless there is nothing in it.
fn push_rest<'a>(out: &mut Vec<Event<'a>>, text: &mut Vec<Event<'a>>, paragraph: bool) {
    let text = std::mem::take(text);
    if text.iter().any(is_content) {
        push_text(out, trim(text), paragraph);
    }
}

fn push_text<'a>(out: &mut Vec<Event<'a>>, text: Vec<Event<'a>>, paragraph: bool) {
    if paragraph {
        out.push(Event::Start(Tag::Paragraph));
    }
    out.extend(text);
    if paragraph {
        out.push(Event::End(TagEnd::Paragraph));
    }
}

fn is_inline(e: &Event) -> bool {
    match e {
        Event::Start(tag) => matches!(tag, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }),
        Event::End(tag) => {
            matches!(tag, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link)
        }
        Event::Text(_) | Event::Code(_) | Event::SoftBreak | Event::HardBreak => true,
        _ => false,
    }
}

fn is_break(e: &Event) -> bool {
    matches!(e, Event::SoftBreak | Event::HardBreak)
}

/// Anything but breaks and blank text.
fn is_content(e: &Event) -> bool {
    match e {
        Event::Text(t) => !t.trim().is_empty(),
        e => !is_break(e),
    }
}

/// The target and alt text of every image in a Markdown document, in order
/// (embeds among them), as the renderer reads them: not those in code.
pub fn images(src: &str) -> Vec<(String, String)> {
    let mut images: Vec<(String, String)> = vec![];
    // Images being read, outermost first, as an alt text can hold an image.
    let mut open: Vec<usize> = vec![];
    for event in Parser::new_ext(src, OPTIONS) {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                open.push(images.len());
                images.push((dest_url.trim().to_owned(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                open.pop();
            }
            Event::Text(t) | Event::Code(t) => {
                for &i in &open {
                    images[i].1.push_str(&t);
                }
            }
            _ => {}
        }
    }
    images
}

/// Drop line breaks and spaces left at either end by a split.
fn trim(mut inline: Vec<Event>) -> Vec<Event> {
    let blank = |e: &Event| !is_content(e);
    while inline.first().is_some_and(blank) {
        inline.remove(0);
    }
    while inline.last().is_some_and(blank) {
        inline.pop();
    }
    if let Some(Event::Text(t)) = inline.first_mut() {
        *t = CowStr::from(t.trim_start().to_owned());
    }
    if let Some(Event::Text(t)) = inline.last_mut() {
        *t = CowStr::from(t.trim_end().to_owned());
    }
    inline
}

/// Escape text for HTML content or a double-quoted attribute.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows an embed as `[alt]`, `<alt>` in a sentence; `prose1` cannot be inline.
    fn embeds(src: &str) -> String {
        let html = to_html_with(src, &mut |dest, alt| {
            ["abc123", "prose1"].contains(&dest).then(|| Embed {
                attributes: "id".into(),
                class: "embed".into(),
                body: alt.to_owned(),
                inline_body: (dest == "abc123").then(|| alt.to_owned()),
                inline_style: String::new(),
            })
        });
        html.replace("<div class=\"embed\" id>", "[")
            .replace("<div class=\"embed-row\">", "{")
            .replace("</div></div>", "]}")
            .replace("</div>", "]")
            .replace("<span class=\"embed inline\" id>", "<")
            .replace("</span>", ">")
    }

    #[test]
    fn dollars_are_plain_text() {
        let html = to_html("cost $5 and $x^2$\n\n$$\ny\n$$\n");
        assert!(html.contains("cost $5 and $x^2$"));
        assert!(html.contains("$$\ny\n$$"));
    }

    #[test]
    fn raw_html_is_text() {
        assert!(!to_html("<script>alert(1)</script>\n").contains("<script>"));
    }

    #[test]
    fn embed_alone_on_its_line_is_a_block() {
        assert_eq!(embeds("![the *rule*](abc123)\n"), "[the rule]");
        assert_eq!(embeds("one\n![x](abc123)\n![y](abc123)\ntwo\n"), "<p>one</p>\n[x][y]\n<p>two</p>\n");
        assert_eq!(embeds("![x](abc123)  \n![y](abc123)\n"), "[x][y]");
        assert_eq!(embeds("![x](abc123)\n\n![y](abc123)\n"), "[x][y]");
    }

    #[test]
    fn embeds_alone_together_share_a_row() {
        assert_eq!(embeds("![x](abc123) ![y](prose1)\n"), "{[x][y]}");
        assert_eq!(embeds("a\n![x](abc123)![y](abc123)\nb\n"), "<p>a</p>\n{[x][y]}\n<p>b</p>\n");
        assert_eq!(embeds("- ![x](abc123) ![y](abc123)\n"), "<ul>\n<li>{[x][y]}</li>\n</ul>\n");
    }

    #[test]
    fn embeds_among_words_stay_in_the_sentence() {
        assert_eq!(embeds("Since *it* ![x](abc123) is, ![y](abc123).\n"), "<p>Since <em>it</em> <x> is, <y>.</p>\n");
        // Only its own line counts.
        assert_eq!(embeds("so ![x](abc123)\n![y](abc123)\nend\n"), "<p>so <x></p>\n[y]\n<p>end</p>\n");
        // Outside paragraphs too.
        assert_eq!(embeds("- so ![x](abc123)\n- b\n"), "<ul>\n<li>so <x></li>\n<li>b</li>\n</ul>\n");
        assert_eq!(embeds("# On ![x](abc123)\n"), "<h1>On <x></h1>\n");
        assert_eq!(embeds("**![x](abc123)**\n"), "<p><strong><x></strong></p>\n");
    }

    #[test]
    fn prose_among_words_splits_the_paragraph() {
        assert_eq!(embeds("Before ![x](prose1) after.\n"), "<p>Before</p>\n[x]\n<p>after.</p>\n");
        assert_eq!(embeds("a ![x](prose1) ![y](prose1)\n"), "<p>a</p>\n{[x][y]}");
        assert_eq!(embeds("- a ![x](prose1)\n"), "<ul>\n<li>a[x]</li>\n</ul>\n");
    }

    #[test]
    fn other_images_stay_images() {
        assert_eq!(embeds("See ![a cat](cat.png).\n"), "<p>See <img src=\"cat.png\" alt=\"a cat\" />.</p>\n");
    }

    #[test]
    fn code_and_tables_survive() {
        let src = "```\n![x](abc123)\n```\n\n| a |\n|---|\n| ![x](abc123) |\n";
        let html = embeds(src);
        assert!(html.contains("<pre><code>![x](abc123)\n</code></pre>"), "{html}");
        assert!(html.contains("<td><x></td>"), "{html}");
    }

    #[test]
    fn embeds_in_table_cells_are_inline() {
        let html = embeds("| ![h](abc123) | b |\n|---|---|\n| ![x](abc123) ![y](abc123) | ![p](prose1) |\n");
        assert!(html.contains("<th><h></th>"), "{html}");
        assert!(html.contains("<td><x> <y></td><td>[p]</td>"), "{html}");
        // Not the text after the table.
        assert!(embeds("| a |\n|---|\n| b |\n\n![x](abc123)\n").ends_with("[x]"));
    }

    #[test]
    fn definition_lists() {
        let html = |src| embeds(src).replace('\n', "");
        assert_eq!(
            html("a\n: one\n: two\n\nb\n: three\n"),
            "<dl><dt>a</dt><dd>one</dd><dd>two</dd><dt>b</dt><dd>three</dd></dl>"
        );
        // Embeds are placed as they are elsewhere, in terms and definitions.
        assert_eq!(html("a\n: ![x](abc123)\n"), "<dl><dt>a</dt><dd>[x]</dd></dl>");
        assert_eq!(html("a\n: so ![x](abc123)\n"), "<dl><dt>a</dt><dd>so <x></dd></dl>");
        assert_eq!(html("![x](abc123)\n: one\n"), "<dl><dt>[x]</dt><dd>one</dd></dl>");
        assert_eq!(images("a\n: ![x](abc123)\n"), [("abc123".to_owned(), "x".to_owned())]);
    }

    #[test]
    fn finds_images_outside_code() {
        let src = "![a *b*](abc123) and ![b]( abc123 )\n\n`![c](zzz999)`\n\n    ![d](yyy888)\n\n- ![e](cat.png)\n";
        let want = [("abc123", "a b"), ("abc123", "b"), ("cat.png", "e")];
        assert_eq!(images(src), want.map(|(target, alt)| (target.to_owned(), alt.to_owned())));
    }

    #[test]
    fn escapes() {
        assert_eq!(escape(r#"<a href="x">&'"#), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;");
    }
}
