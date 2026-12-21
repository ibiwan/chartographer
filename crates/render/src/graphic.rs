//! Showing drawings (`.svg` files) on a dark background.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::DARK_FILL;

/// Pure black as a fill or stroke, as an attribute or in CSS. The first group
/// is what comes before the color.
static BLACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)((?:^|[\s;"'{])(?:fill|stroke)\s*(?::|=\s*["'])\s*)(?:#000000\b|#000\b|black\b|rgb\(\s*0%?\s*,\s*0%?\s*,\s*0%?\s*\))"#,
    )
    .unwrap()
});
/// The opening tag of the drawing.
static ROOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<svg\b(?:[^>"']|"[^"]*"|'[^']*')*>"#).unwrap());
static MASK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<mask\b.*?</mask>").unwrap());
static MASK_OPEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<mask\b(?:[^>"']|"[^"]*"|'[^']*')*>"#).unwrap());
static HAS_FILL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\s;"']fill\s*[:=]"#).unwrap());

/// The drawing with pure black ink in the light text color, for dark mode.
/// Other colors, gradients and images are left as drawn. Masks are too: black
/// in a mask is not ink, it hides what the mask covers.
pub fn dark(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len() + 64);
    let mut at = 0;
    for mask in MASK.find_iter(svg) {
        out.push_str(&lighten(&svg[at..mask.start()]));
        // Shapes with no fill are black; keep that true in here.
        out.push_str(&default_fill(mask.as_str(), &MASK_OPEN, "mask", "#000000"));
        at = mask.end();
    }
    out.push_str(&lighten(&svg[at..]));
    // Outside masks, shapes with no fill inherit the light color instead.
    default_fill(&out, &ROOT, "svg", DARK_FILL)
}

fn lighten(svg: &str) -> String {
    BLACK.replace_all(svg, |c: &Captures| format!("{}{DARK_FILL}", &c[1])).into_owned()
}

/// Give the first `tag` a fill for its contents to inherit, if it has none.
fn default_fill(svg: &str, open: &Regex, tag: &str, color: &str) -> String {
    match open.find(svg) {
        Some(m) if !HAS_FILL.is_match(m.as_str()) => {
            let at = m.start() + 1 + tag.len();
            format!("{} fill=\"{color}\"{}", &svg[..at], &svg[at..])
        }
        _ => svg.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: &str = DARK_FILL;

    #[test]
    fn swaps_black_in_attributes_and_css() {
        let svg = r##"<svg fill="none"><path style="fill:#ff9090;stroke:#000000;stroke-width:1"/><path fill="black" stroke='#000'/><path style="fill:#000;stroke:rgb(0, 0, 0)"/></svg>"##;
        let want = format!(
            r##"<svg fill="none"><path style="fill:#ff9090;stroke:{L};stroke-width:1"/><path fill="{L}" stroke='{L}'/><path style="fill:{L};stroke:{L}"/></svg>"##
        );
        assert_eq!(dark(svg), want);
    }

    #[test]
    fn leaves_other_colors() {
        let svg = r##"<svg fill="none"><a fill="#000080" stroke="#0001" style="fill-opacity:0;fill:blackish2"/><stop stop-color="#000000"/></svg>"##;
        assert_eq!(dark(svg), svg);
    }

    #[test]
    fn unfilled_shapes_become_light() {
        let svg = r#"<?xml version="1.0"?><svg id="a>b" width="4"><path d="M0 0"/></svg>"#;
        let want = format!(r#"<?xml version="1.0"?><svg fill="{L}" id="a>b" width="4"><path d="M0 0"/></svg>"#);
        assert_eq!(dark(svg), want);
        // The fill set on the drawing itself wins.
        assert_eq!(dark(r#"<svg style="fill:red"/>"#), r#"<svg style="fill:red"/>"#);
    }

    #[test]
    fn masks_keep_black() {
        let svg = r#"<svg fill="none"><mask id="m"><path fill="black"/><path/></mask><path fill="black"/></svg>"#;
        let want = format!(
            r##"<svg fill="none"><mask fill="#000000" id="m"><path fill="black"/><path/></mask><path fill="{L}"/></svg>"##
        );
        assert_eq!(dark(svg), want);
    }
}
