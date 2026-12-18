//! Markdown documents.
//!
//! Plain CommonMark (plus tables and strikethrough) to an HTML fragment. There
//! is no math syntax: `$` is ordinary text. How documents compose with formula
//! files is still to be designed.
//!
//! Raw HTML in the Markdown is shown as text, never interpreted.

use pulldown_cmark::{Event, Options, Parser, html};

/// Render a Markdown document to an HTML fragment.
pub fn to_html(src: &str) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let events = Parser::new_ext(src, options).map(|event| match event {
        // Never pass raw HTML through: show it as text.
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        other => other,
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
