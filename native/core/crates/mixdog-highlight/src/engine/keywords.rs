//! Keyword tables: `compileKeywords`, `scoreForKeyword` and `commonKeyword` of core.js.

use std::collections::HashMap;

use crate::languages::{Raw, RawObject};

/// `keyword -> (class name, relevance score)` of one mode.
pub(crate) type KeywordTable = HashMap<String, (String, f64)>;

/// Keywords that carry no default relevance.
const COMMON_KEYWORDS: [&str; 11] = ["of", "and", "for", "in", "not", "or", "if", "then", "parent", "list", "value"];

/// The class a bare list of keywords gets.
pub(crate) const DEFAULT_KEYWORD_CLASSNAME: &str = "keyword";

fn common_keyword(keyword: &str) -> bool {
    let lower = mixdog_js::js_to_lowercase(keyword);
    COMMON_KEYWORDS.contains(&lower.as_str())
}

/// A manual score always wins over the common-keyword rule.
fn score_for_keyword(keyword: &str, provided: Option<&str>) -> f64 {
    match provided {
        Some(text) if !text.is_empty() => mixdog_js::string_to_number(text),
        _ if common_keyword(keyword) => 0.0,
        _ => 1.0,
    }
}

fn compile_list<'a>(class_name: &str, list: impl Iterator<Item = &'a str>, case_insensitive: bool, table: &mut KeywordTable) {
    for keyword in list {
        let keyword = if case_insensitive { mixdog_js::js_to_lowercase(keyword) } else { keyword.to_string() };
        let mut pair = keyword.split('|');
        let word = pair.next().unwrap_or("");
        let score = score_for_keyword(word, pair.next());
        // `compiledKeywords["__proto__"] = [...]` sets the prototype of the table and adds no key.
        if word != "__proto__" {
            table.insert(word.to_string(), (class_name.to_string(), score));
        }
    }
}

/// `compileKeywords(raw, caseInsensitive, className)`: `raw` is a string of words, a list, or an object whose
/// keys are class names (the keys are walked in order, later ones overriding earlier ones).
pub(crate) fn compile_keywords(raw: &Raw, nodes: &[RawObject], case_insensitive: bool, class_name: &str, table: &mut KeywordTable) {
    match raw {
        Raw::Str(text) => compile_list(class_name, text.split(' '), case_insensitive, table),
        Raw::Arr(items) => {
            let words = items.iter().filter_map(|item| match item {
                Raw::Str(s) => Some(s.as_str()),
                _ => None,
            });
            compile_list(class_name, words, case_insensitive, table);
        }
        Raw::Obj(id) => {
            for (class, value) in &nodes[*id].fields {
                compile_keywords(value, nodes, case_insensitive, class, table);
            }
        }
        Raw::Null | Raw::Bool(_) | Raw::Num(_) | Raw::Re(_) | Raw::Cb(_) => {}
    }
}
