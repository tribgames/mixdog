use super::*;

fn html(code: &str, language: &str) -> String {
    Engine::new().highlight(code, language, true).expect("highlights").value
}

#[test]
fn every_carried_language_compiles_and_every_matcher_builds() {
    let engine = Engine::new();
    assert!(engine.list_languages().len() >= 37);
    for name in engine.list_languages() {
        let slot = engine.get_language(&name).expect("registered");
        let compiled = engine.compiled(slot).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (index, mode) in compiled.modes.iter().enumerate() {
            assert!(mode.matcher.every_alternation_compiles(), "{name}: mode {index} has a pattern regress rejects");
            assert!(mode.keyword_pattern.get().is_some(), "{name}: mode {index} keyword pattern");
            if let Some(end) = mode.end_re.borrow().as_ref() {
                assert!(end.get().is_some(), "{name}: mode {index} end pattern");
            }
        }
    }
}

#[test]
fn text_with_no_match_is_escaped_whole() {
    assert_eq!(html("a < b && c > d", "json"), "a &lt; b &amp;&amp; c &gt; d");
}
