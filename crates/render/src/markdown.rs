//! Markdown documents.
//!
//! Plain CommonMark (plus tables and strikethrough) to an HTML fragment. There
//! is no math syntax: `$` is ordinary text.
//!
//! Raw HTML in the Markdown is shown as text, never interpreted.
//!
//! Embeds use image syntax, `![alt](target)`. The caller decides which targets
//! are embeds and supplies their finished HTML; each is rendered on its own,
//! so nothing in it can change the formatting around it. Embeds are blocks: one
//! inside a paragraph splits it, with the text before and after it as
//! paragraphs of their own. Embeds on one line, with only spaces between them,
//! go side by side in a `div.embed-row`; a line break between them stacks them.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

/// Render a Markdown document to an HTML fragment, with no embeds.
pub fn to_html(src: &str) -> String {
    to_html_with(src, &mut |_, _| None)
}

/// Render a Markdown document to an HTML fragment. `embed` is called with each
/// image's target and alt text; returning HTML puts that in its place as a
/// block, and `None` leaves an ordinary image.
pub fn to_html_with(src: &str, embed: &mut dyn FnMut(&str, &str) -> Option<String>) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut events = Parser::new_ext(src, options).map(|event| match event {
        // Never pass raw HTML through: show it as text.
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        other => other,
    });

    let mut out: Vec<Event> = Vec::new();
    // Where the embeds are in `out`.
    let mut embeds: Vec<usize> = Vec::new();
    // Inline events of the paragraph being read, not yet written out.
    let mut para: Option<Vec<Event>> = None;
    // Whether the current paragraph was split by an embed.
    let mut split = false;
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::Paragraph) => {
                para = Some(Vec::new());
                split = false;
            }
            Event::End(TagEnd::Paragraph) => {
                let inline = para.take().unwrap_or_default();
                // A paragraph with no embed stays as written, even if empty.
                if !split || has_content(&inline) {
                    push_paragraph(&mut out, inline);
                } else {
                    // Keeps an embed ending this paragraph apart from one
                    // starting the next.
                    out.push(Event::Html("".into()));
                }
            }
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
                    Some(block) => {
                        // Outside a paragraph (a heading, a tight list item, a
                        // table cell) the embed just goes in place.
                        if let Some(inline) = para.as_mut() {
                            let before = std::mem::take(inline);
                            if has_content(&before) {
                                push_paragraph(&mut out, before);
                            } else if before.iter().any(is_break) {
                                out.push(Event::SoftBreak);
                            }
                            split = true;
                        }
                        embeds.push(out.len());
                        out.push(Event::Html(CowStr::from(block)));
                    }
                    None => {
                        let start = Event::Start(Tag::Image { link_type, dest_url, title, id });
                        let target = para.as_mut().unwrap_or(&mut out);
                        target.push(start);
                        target.extend(image);
                    }
                }
            }
            other => match para.as_mut() {
                Some(inline) => inline.push(other),
                None => out.push(other),
            },
        }
    }
    let mut html_out = String::new();
    html::push_html(&mut html_out, join_rows(out, &embeds).into_iter());
    html_out
}

/// Every image target in a Markdown document, in order (embeds among them),
/// as the renderer reads them: references in code are not targets.
pub fn image_targets(src: &str) -> Vec<String> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    Parser::new_ext(src, options)
        .filter_map(|event| match event {
            Event::Start(Tag::Image { dest_url, .. }) => Some(dest_url.trim().to_owned()),
            _ => None,
        })
        .collect()
}

/// Wrap each run of embeds that share a line in a row.
fn join_rows<'a>(events: Vec<Event<'a>>, embeds: &[usize]) -> Vec<Event<'a>> {
    let blank = |e: &Event| matches!(e, Event::Text(t) if t.trim().is_empty());
    let mut opens = vec![];
    let mut closes = vec![];
    for run in embeds.chunk_by(|a, b| events[a + 1..*b].iter().all(blank)) {
        if let [first, .., last] = run {
            opens.push(*first);
            closes.push(*last);
        }
    }
    let mut out = Vec::with_capacity(events.len() + 2 * opens.len());
    for (i, event) in events.into_iter().enumerate() {
        if opens.contains(&i) {
            out.push(Event::Html("<div class=\"embed-row\">".into()));
        }
        out.push(event);
        if closes.contains(&i) {
            out.push(Event::Html("</div>".into()));
        }
    }
    out
}

fn is_break(e: &Event) -> bool {
    matches!(e, Event::SoftBreak | Event::HardBreak)
}

fn push_paragraph<'a>(out: &mut Vec<Event<'a>>, inline: Vec<Event<'a>>) {
    out.push(Event::Start(Tag::Paragraph));
    out.extend(trim(inline));
    out.push(Event::End(TagEnd::Paragraph));
}

/// Drop line breaks and spaces left at either end by a split.
fn trim(mut inline: Vec<Event>) -> Vec<Event> {
    let blank = |e: &Event| match e {
        Event::SoftBreak | Event::HardBreak => true,
        Event::Text(t) => t.trim().is_empty(),
        _ => false,
    };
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

fn has_content(inline: &[Event]) -> bool {
    inline.iter().any(|e| match e {
        Event::SoftBreak | Event::HardBreak => false,
        Event::Text(t) => !t.trim().is_empty(),
        _ => true,
    })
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

    fn embeds(src: &str) -> String {
        to_html_with(src, &mut |dest, alt| (dest == "abc123").then(|| format!("<div>[{alt}]</div>")))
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
    fn embed_alone_replaces_its_paragraph() {
        assert_eq!(embeds("![the *rule*](abc123)\n"), "<div>[the rule]</div>");
    }

    #[test]
    fn embed_mid_sentence_splits_the_paragraph() {
        assert_eq!(
            embeds("Before *it* ![x](abc123) after.\n"),
            "<p>Before <em>it</em></p>\n<div>[x]</div>\n<p>after.</p>\n"
        );
        assert_eq!(
            embeds("First line\n![x](abc123)\n![y](abc123)\nlast\n"),
            "<p>First line</p>\n<div>[x]</div>\n<div>[y]</div>\n<p>last</p>\n"
        );
    }

    #[test]
    fn embeds_on_one_line_share_a_row() {
        let row = "<div class=\"embed-row\"><div>[x]</div> <div>[y]</div></div>";
        let bare = row.replace("> <", "><");
        assert_eq!(embeds("![x](abc123) ![y](abc123)\n"), bare);
        assert_eq!(embeds("![x](abc123)![y](abc123)\n"), bare);
        assert_eq!(embeds("- ![x](abc123) ![y](abc123)\n"), format!("<ul>\n<li>{row}</li>\n</ul>\n"));
        // Two rows, stacked, with text around them.
        assert_eq!(
            embeds("a ![x](abc123) ![y](abc123)\n![x](abc123) ![y](abc123) b\n"),
            format!("<p>a</p>\n{bare}\n{bare}\n<p>b</p>\n")
        );
        // Words, breaks and separate paragraphs keep them apart.
        for src in ["![x](abc123) and ![y](abc123)", "![x](abc123)  \n![y](abc123)", "![x](abc123)\n\n![y](abc123)", "- ![x](abc123)\n- ![y](abc123)"] {
            assert!(!embeds(src).contains("embed-row"), "{src}");
        }
    }

    #[test]
    fn other_images_stay_images() {
        assert_eq!(embeds("See ![a cat](cat.png).\n"), "<p>See <img src=\"cat.png\" alt=\"a cat\" />.</p>\n");
    }

    #[test]
    fn embeds_outside_paragraphs_stay_in_place() {
        assert_eq!(embeds("- ![x](abc123)\n- two\n"), "<ul>\n<li><div>[x]</div></li>\n<li>two</li>\n</ul>\n");
    }

    #[test]
    fn finds_image_targets_outside_code() {
        let src = "![a](abc123) and ![b]( abc123 )\n\n`![c](zzz999)`\n\n    ![d](yyy888)\n\n- ![e](cat.png)\n";
        assert_eq!(image_targets(src), ["abc123", "abc123", "cat.png"]);
    }

    #[test]
    fn escapes() {
        assert_eq!(escape(r#"<a href="x">&'"#), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;");
    }
}
