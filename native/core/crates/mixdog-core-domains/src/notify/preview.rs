//! Banner text: Markdown parsed first (so a clipped delimiter cannot leak into the banner), then
//! clipped at the last whole sentence that fits.

use mixdog_js::{is_js_space, js_words};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

const LIMIT: usize = 160;
/// A cut at a sentence end must still carry a real summary.
const MIN_SENTENCE: usize = 60;

/// Blocks whose text is code or grid, not prose.
fn skipped(tag: &Tag<'_>) -> bool {
    matches!(tag, Tag::CodeBlock(_) | Tag::Table(_) | Tag::HtmlBlock | Tag::MetadataBlock(_) | Tag::DefinitionList)
}

fn plain_text(markdown: &str) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut out = String::new();
    // A delimiter the parser could not pair is syntax, not text; adjacent text events are one node.
    let mut text = String::new();
    let mut skip_depth = 0usize;
    let flush = |text: &mut String, out: &mut String| {
        out.push_str(&text.replace("**", ""));
        text.clear();
    };
    for event in Parser::new_ext(markdown, options) {
        if skip_depth > 0 {
            match event {
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => skip_depth -= 1,
                _ => {}
            }
            continue;
        }
        match event {
            Event::Text(value) => text.push_str(&value),
            other => {
                flush(&mut text, &mut out);
                match other {
                    Event::Start(tag) if skipped(&tag) => skip_depth = 1,
                    // Blocks are separated by a space; whitespace is collapsed afterwards.
                    Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::BlockQuote(_) | Tag::List(_) | Tag::Item)
                    | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item)
                    | Event::SoftBreak
                    | Event::HardBreak => out.push(' '),
                    Event::Code(value) => out.push_str(&value),
                    _ => {}
                }
            }
        }
    }
    flush(&mut text, &mut out);
    out
}

/// Native banners display text, not Markdown.
pub fn notification_preview(markdown: &str) -> String {
    let text = js_words(&plain_text(markdown)).collect::<Vec<_>>().join(" ");
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= LIMIT {
        return text;
    }
    // One character past the limit, so a period that ends exactly at it still sees the space after.
    let probe = &characters[..=LIMIT];
    let sentence_end = (0..probe.len().saturating_sub(1)).rev().find(|&i| "。！？.!?".contains(probe[i]) && is_js_space(probe[i + 1]));
    if let Some(index) = sentence_end
        && index + 1 >= MIN_SENTENCE
    {
        return probe[..=index].iter().collect();
    }
    let mut clipped: String = characters[..LIMIT - 1].iter().collect();
    clipped.push('…');
    clipped
}
