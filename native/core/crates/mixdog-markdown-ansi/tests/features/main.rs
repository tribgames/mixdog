//! What a reader of the rendered markdown sees: the blocks as text at a width, the tables, and the plain REPL rendering.

use mixdog_markdown_ansi::measure::{measure_markdown_rendered_rows, wrapped_line_rows};
use mixdog_markdown_ansi::render::render_markdown_ansi;
use mixdog_termtext::strip_ansi;

fn plain_rows(text: &str, columns: usize) -> Vec<String> {
    render_markdown_ansi(text, columns).iter().flat_map(|block| strip_ansi(block).split('\n').map(str::to_owned).collect::<Vec<_>>()).collect()
}

const DOCUMENT: &str = "# Title\n\nA paragraph with **strong**, *emphasis*, `code` and a [link](https://example.com) that runs long enough to wrap.\n\n- first item\n- second item with more words to wrap around the edge\n  - nested\n\n1. one\n2. two\n\n> quoted text\n\n```js\nconst x = 1;\n```\n\n| name | value |\n| --- | ---: |\n| a | 1 |\n| longer name | 22 |\n\n---\n";

#[test]
fn headings_lists_quotes_and_code_keep_their_words_in_order() {
    let text = plain_rows(DOCUMENT, 60).join("\n");
    let mut at = 0;
    for word in ["Title", "A paragraph with strong", "first item", "second item", "nested", "one", "two", "quoted text", "const x = 1;"] {
        let found = text[at..].find(word).unwrap_or_else(|| panic!("{word:?} missing or out of order in:\n{text}"));
        at += found + word.len();
    }
    assert!(!text.contains("**"), "emphasis markers are consumed");
    assert!(!text.contains("```"), "the fence markers are not shown");
}

#[test]
fn the_rows_measured_are_the_rows_painted() {
    for columns in [20_usize, 33, 40, 80, 120] {
        let painted: usize =
            render_markdown_ansi(DOCUMENT, columns).iter().map(|block| block.split('\n').map(|line| wrapped_line_rows(line, columns)).sum::<usize>()).sum();
        let measured = measure_markdown_rendered_rows(DOCUMENT, columns, false);
        let blocks = DOCUMENT.matches("\n\n").count();
        assert!(measured >= painted && measured <= painted + blocks + 1, "{measured} measured vs {painted} painted at {columns}");
    }
}
