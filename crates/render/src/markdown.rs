//! Markdown documents.
//!
//! Plain CommonMark (plus tables, strikethrough and definition lists) to an
//! HTML fragment, with equations.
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
//!
//! Heading levels are relative: those of an embedded document start one below
//! the heading it is under. HTML has no level past 6, so deeper ones are 6.
//!
//! Equations are bare Typst math, also rendered by the caller. `$f$` is always
//! in the sentence, and counts as words; `$$f$$` is placed like an embed.

use std::borrow::Cow;

use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd, html};

const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_DEFINITION_LIST)
    .union(Options::ENABLE_MATH);

/// The source with prices kept from being read as math. The parser wants no
/// space just inside the dollars; as in Pandoc, no digit may follow them either,
/// or `$5 (was $6)` would be an equation. The dollar opening one is escaped.
fn without_prices(src: &str) -> Cow<'_, str> {
    let mut src = Cow::Borrowed(src);
    loop {
        let price = Parser::new_ext(&src, OPTIONS).into_offset_iter().find_map(|(event, at)| {
            let digit = src[at.end..].starts_with(|c: char| c.is_ascii_digit());
            (matches!(event, Event::InlineMath(_)) && digit).then_some(at.start)
        });
        match price {
            Some(at) => src.to_mut().insert(at, '\\'),
            None => return src,
        }
    }
}

/// Something in a document that the caller may render.
pub enum Insert<'a> {
    /// `![alt](target "title")`. `under` is the level of the heading it is under,
    /// 0 if none.
    Image { target: &'a str, alt: &'a str, title: &'a str, under: usize },
    /// An equation, without its dollars. `display` if it had two on each side.
    Math { text: &'a str, display: bool },
}

/// A snippet or an equation to put in a document.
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
/// image and equation; returning an embed puts that in its place, and `None`
/// leaves an ordinary image, or an equation's source. `under` is the level of the
/// heading that the document itself is under, 0 if it is on its own.
pub fn to_html_with(src: &str, under: usize, embed: &mut dyn FnMut(Insert) -> Option<Embed>) -> String {
    let src = without_prices(src);
    let mut events = Parser::new_ext(&src, OPTIONS).map(|event| match event {
        // Never pass raw HTML through: show it as text.
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        other => other,
    });

    let mut out: Vec<Event> = Vec::new();
    // The inline content being read: a paragraph's, or that of a heading, tight
    // list item or table cell. Laid out when the next block event ends it.
    let mut run: Vec<Piece> = Vec::new();
    // The level of the last heading.
    let mut heading = under;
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
                        e => push_alt(&mut alt, e),
                    }
                    image.push(e);
                    if depth == 0 {
                        break;
                    }
                }
                match embed(Insert::Image { target: &dest_url, alt: &alt, title: &title, under: heading }) {
                    Some(embed) => run.push(Piece::Embed(embed)),
                    None => {
                        let start = Event::Start(Tag::Image { link_type, dest_url, title, id });
                        run.push(Piece::Event(start));
                        run.extend(image.into_iter().map(Piece::Event));
                    }
                }
            }
            Event::InlineMath(text) => run.push(Piece::Event(match embed(Insert::Math { text: &text, display: false }) {
                Some(mut math) => {
                    let body = math.inline_body.take().unwrap_or_default();
                    Event::InlineHtml(math.inline(&body).into())
                }
                None => Event::Text(format!("${text}$").into()),
            })),
            Event::DisplayMath(text) => run.push(match embed(Insert::Math { text: &text, display: true }) {
                Some(math) => Piece::Embed(math),
                None => Piece::Event(Event::Text(format!("$${text}$$").into())),
            }),
            e if is_inline(&e) => run.push(Piece::Event(e)),
            block => {
                let block = match block {
                    Event::Start(Tag::Heading { level, id, classes, attrs }) => {
                        Event::Start(Tag::Heading { level: lower(level, under), id, classes, attrs })
                    }
                    Event::End(TagEnd::Heading(level)) => {
                        // Nothing is under an empty one, which only makes space.
                        if run.iter().any(|p| !matches!(p, Piece::Event(e) if !is_content(e))) {
                            heading = under + level as usize;
                        }
                        Event::End(TagEnd::Heading(lower(level, under)))
                    }
                    other => other,
                };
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

/// A heading's level in a document that is under one of level `under`.
fn lower(level: HeadingLevel, under: usize) -> HeadingLevel {
    HeadingLevel::try_from(level as usize + under).unwrap_or(HeadingLevel::H6)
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
    out.extend(glue(text));
    if paragraph {
        out.push(Event::End(TagEnd::Paragraph));
    }
}

/// Keep what touches an embed or equation in a sentence, such as a comma, on its
/// line: browsers would break there, as at any picture.
fn glue(text: Vec<Event>) -> Vec<Event> {
    // The parser splits text at some punctuation: join it first.
    let mut joined: Vec<Event> = vec![];
    for event in text {
        match (joined.last_mut(), event) {
            (Some(Event::Text(last)), Event::Text(t)) => *last = format!("{last}{t}").into(),
            (_, e) => joined.push(e),
        }
    }
    let mut out: Vec<Event> = vec![];
    let mut events = joined.into_iter().peekable();
    while let Some(event) = events.next() {
        // The only HTML in a run is what was put in it.
        let Event::InlineHtml(html) = event else {
            out.push(event);
            continue;
        };
        let (mut before, mut after) = (String::new(), String::new());
        if let Some(Event::Text(t)) = out.last_mut() {
            let kept = t.trim_end_matches(|c: char| !c.is_whitespace()).len();
            before = escape(&t[kept..]);
            *t = t[..kept].to_owned().into();
        }
        if let Some(Event::Text(t)) = events.peek_mut() {
            let end = t.find(char::is_whitespace).unwrap_or(t.len());
            after = escape(&t[..end]);
            *t = t[end..].to_owned().into();
        }
        out.push(Event::InlineHtml(match before.is_empty() && after.is_empty() {
            true => html,
            false => format!("<nobr>{before}{html}{after}</nobr>").into(),
        }));
    }
    out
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

/// Add what an event inside an image is to its alt text, equations as written.
fn push_alt(alt: &mut String, e: &Event) {
    match e {
        Event::Text(t) | Event::Code(t) => alt.push_str(t),
        Event::InlineMath(t) => alt.push_str(&format!("${t}$")),
        Event::DisplayMath(t) => alt.push_str(&format!("$${t}$$")),
        _ => {}
    }
}

/// The target and alt text of every image in a Markdown document, in order
/// (embeds among them), as the renderer reads them: not those in code.
pub fn images(src: &str) -> Vec<(String, String)> {
    let mut images: Vec<(String, String)> = vec![];
    // Images being read, outermost first, as an alt text can hold an image.
    let mut open: Vec<usize> = vec![];
    for event in Parser::new_ext(&without_prices(src), OPTIONS) {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                open.push(images.len());
                images.push((dest_url.trim().to_owned(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                open.pop();
            }
            e => {
                for &i in &open {
                    push_alt(&mut images[i].1, &e);
                }
            }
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

    /// Shows an embed or equation as `[alt]`, `<alt>` in a sentence; `prose1`
    /// cannot be inline.
    fn embeds(src: &str) -> String {
        let html = to_html_with(src, 0, &mut |insert| {
            let (dest, alt) = match insert {
                Insert::Image { target, alt, .. } => (target, alt),
                Insert::Math { text, .. } => ("abc123", text),
            };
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
            .replace("<nobr>", "")
            .replace("</nobr>", "")
    }

    #[test]
    fn punctuation_stays_with_equations() {
        let html = |src| {
            let html = to_html_with(src, 0, &mut |insert| match insert {
                Insert::Math { text, .. } => Some(Embed {
                    attributes: String::new(),
                    class: String::new(),
                    body: String::new(),
                    inline_body: Some(text.to_owned()),
                    inline_style: String::new(),
                }),
                _ => None,
            });
            html.replace("<span class=\" inline\" >", "{").replace("</span>", "}")
        };
        assert_eq!(html("a [($f$)], \"$g$\" b\n"), "<p>a <nobr>[({f})],</nobr> <nobr>&quot;{g}&quot;</nobr> b</p>\n");
        assert_eq!(html("a $f$ b *c*$g$\n"), "<p>a {f} b <em>c</em>{g}</p>\n");
        assert_eq!(html("$f$/$g$.\n"), "<p><nobr>{f}/</nobr><nobr>{g}.</nobr></p>\n");
    }

    #[test]
    fn equations() {
        // One dollar: always in the sentence, even alone on its line.
        assert_eq!(embeds("so $f$, *or $a_1 * b_1$*\n"), "<p>so <f>, <em>or <a_1 * b_1></em></p>\n");
        assert_eq!(embeds("$f$\n"), "<p><f></p>\n");
        assert_eq!(embeds("# On $f$\n"), "<h1>On <f></h1>\n");
        assert_eq!(embeds("- $f$\n"), "<ul>\n<li><f></li>\n</ul>\n");
        assert!(embeds("| $f$ | $$g$$ |\n|---|---|\n").contains("<th><f></th><th><g></th>"));
        // It counts as words for an embed on its line.
        assert_eq!(embeds("$f$ ![x](abc123)\n"), "<p><f> <x></p>\n");
        // Two: like an embed.
        assert_eq!(embeds("one\n$$f$$\ntwo\n"), "<p>one</p>\n[f]\n<p>two</p>\n");
        assert_eq!(embeds("$$\nf\n$$\n"), "[\nf\n]");
        assert_eq!(embeds("so $$f$$\n"), "<p>so <f></p>\n");
        assert_eq!(embeds("$$f$$ ![x](abc123)\n"), "{[f][x]}");
        // Code is code, and the source is left if nothing renders it.
        assert_eq!(embeds("`$f$`\n"), "<p><code>$f$</code></p>\n");
        assert_eq!(to_html_with("$a<b$\n", 0, &mut |_| None), "<p>$a&lt;b$</p>\n");
    }

    #[test]
    fn prices_are_not_equations() {
        for src in ["$5", "$5 and $6", "$5-$6", "$5 (was $6, or $7)", "$ f $", "a $"] {
            assert_eq!(embeds(src), format!("<p>{src}</p>\n"));
        }
        assert_eq!(embeds("\\$f\\$\n"), "<p>$f$</p>\n");
        assert_eq!(embeds("$5 *was* ($6), so $f$\n"), "<p>$5 <em>was</em> ($6), so <f></p>\n");
        // What is between two prices is still read, by both readers.
        let src = "$5 ![x](abc123) ($6)\n";
        assert_eq!(embeds(src), "<p>$5 <x> ($6)</p>\n");
        assert_eq!(images(src).len(), 1);
        assert_eq!(images("![a $f$](abc123)\n"), [("abc123".to_owned(), "a $f$".to_owned())]);
    }

    #[test]
    fn heading_levels_are_relative() {
        let mut seen = vec![];
        let src = "![a](x)\n\n# One\n![b](x)\n### *Three*\n![c](x)\n#\n![d](x)\n";
        let html = to_html_with(src, 4, &mut |insert| {
            if let Insert::Image { alt, under, .. } = insert {
                seen.push(format!("{alt}{under}"));
            }
            None
        });
        assert!(html.contains("<h5>One</h5>") && html.contains("<h6><em>Three</em></h6>"), "{html}");
        // An empty heading has nothing under it.
        assert_eq!(seen, ["a4", "b5", "c7", "d7"]);
    }

    #[test]
    fn raw_html_is_text() {
        assert!(!to_html_with("<script>alert(1)</script>\n", 0, &mut |_| None).contains("<script>"));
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
