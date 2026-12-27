//! What callers of the text measuring crate rely on: the width of mixed text, the tables behind it, and that wrapping
//! and truncating never exceed their budget or lose the text.

use mixdog_termtext::strip_ansi;
use mixdog_termtext::width::{StringWidthOptions, string_width};
use mixdog_termtext::wrap::{WrapOptions, wrap_ansi};

fn width(text: &str) -> usize {
    string_width(text, StringWidthOptions::default())
}

#[test]
fn text_is_measured_in_terminal_cells() {
    assert_eq!(width("abc"), 3);
    assert_eq!(width("\u{d55c}\u{ae00}"), 4, "hangul syllables take two cells each");
    assert_eq!(width("\u{4e2d}a"), 3);
    assert_eq!(width("e\u{301}"), 1, "a combining mark adds nothing");
    assert_eq!(width("\u{200b}"), 0, "a zero-width space is invisible");
    assert_eq!(width("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"), 2, "a family emoji is one two-cell cluster");
    assert_eq!(width("\u{1f600}"), 2);
}

const SAMPLES: [&str; 6] = [
    "the quick brown fox jumps over the lazy dog",
    "\u{d55c}\u{ae00}\u{c744} \u{c4f4}\u{b2e4} wide \u{4e2d}\u{6587} text",
    "\x1b[31mred words that run over\x1b[39m and plain ones",
    "supercalifragilisticexpialidocious",
    "emoji \u{1f600}\u{1f600}\u{1f600} in the middle",
    "a\tb  c   d",
];

#[test]
fn hard_wrapping_never_exceeds_the_width_and_keeps_every_visible_character() {
    for columns in [1_usize, 2, 3, 10, 20] {
        for text in SAMPLES {
            let wrapped = wrap_ansi(text, columns, WrapOptions { hard: true, ..WrapOptions::default() });
            for row in wrapped.split('\n') {
                let cells = width(row);
                assert!(cells <= columns.max(2), "{cells} cells in {row:?} at {columns} columns");
            }
            let squeeze = |s: &str| strip_ansi(s).chars().filter(|c| !c.is_whitespace()).collect::<String>();
            assert_eq!(squeeze(&wrapped), squeeze(text), "text lost wrapping {text:?} at {columns}");
        }
    }
}
