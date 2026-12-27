//! Converting another tool's transcript into turns: the verdict, the limits and the warnings.

use mixdog_services::import::convert::Converter;
use mixdog_services::import::{Conversion, Limits, Source};

const CODEX_META: &str = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"c1\",\"cwd\":\"/w\"}}\n";
const CODEX_USER: &str =
    "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Fix the build\"}]}}\n";
const CODEX_REPLY: &str =
    "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Done\"}]}}\n";

fn convert_with(source: Source, text: &str, limits: Limits) -> Conversion {
    let mut converter = Converter::new(source, limits);
    for line in text.split('\n') {
        if !converter.push_line(line, false) {
            break;
        }
    }
    converter.result()
}

fn convert(source: Source, text: &str) -> Conversion {
    convert_with(source, text, Limits::default())
}

#[test]
fn a_transcript_with_nothing_in_it_is_empty_and_one_of_only_junk_is_malformed() {
    for source in [Source::Codex, Source::Claude, Source::Cowork] {
        assert_eq!(convert(source, "").error_code.as_deref(), Some("empty"), "{source:?}");
        assert_eq!(convert(source, "\n \n").error_code.as_deref(), Some("empty"));
        let junk = convert(source, "not json\n[1,2]\n");
        assert_eq!(junk.error_code.as_deref(), Some("malformed"), "{source:?}");
    }
}

#[test]
fn a_bad_line_among_good_ones_is_skipped_and_reported_once() {
    let text = format!("{CODEX_META}oops\nalso oops\n{CODEX_USER}{CODEX_REPLY}");
    let c = convert(Source::Codex, &text);
    assert_eq!((c.error_code, c.message_count, c.warnings), (None, 2, vec!["malformed".to_owned()]));
}
