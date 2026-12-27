//! What a caller of the highlighter gets: HTML for a language, detection, name lookup, and the terminal colouring of the HTML.

use mixdog_highlight::{highlight, list_languages};

fn visible_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#x27;", "'").replace("&amp;", "&")
}

#[test]
fn highlighting_never_changes_the_text_in_any_carried_language() {
    let code = "x = 1 < 2 && \"a\" // note\n\tif (y) { z(); }\n";
    let languages = list_languages();
    assert!(languages.len() > 20, "{} languages", languages.len());
    for language in &languages {
        let result = highlight(code, language, true).unwrap_or_else(|error| panic!("{language}: {error}"));
        assert_eq!(visible_text(&result.value), code, "text changed by {language}");
    }
}
