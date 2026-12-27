#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (lanes::run_fallible); the service never calls them on an async thread"
)]
//! User-facing workspace text search and replace. Patterns run on `regress`, an ECMAScript-syntax engine, and columns count
//! UTF-16 code units, as JavaScript string indexes do.

use std::fs;
use std::path::Path;

use regex::Regex;
use serde::Serialize;

use crate::error::WsError;
use crate::error::WsResult;
use crate::glob::glob_list;
use crate::glob::normalize_path;
use crate::pathguard::project_entry_path;
use crate::text;
use crate::walk::text_files;

const MAX_FILE_BYTES: u64 = 2_097_152;
pub const MAX_REPLACE_FILES: usize = 100;
const PREVIEW_UNITS: usize = 1_000;

#[derive(Clone, Debug, Default)]
pub struct TextQuery {
    pub query: String,
    /// The query held an unpaired surrogate escape on the wire, read as U+FFFD ([`Pattern::compile`]).
    pub lone: bool,
    pub regex: bool,
    pub match_case: bool,
    pub whole_word: bool,
    pub include: String,
    pub exclude: String,
    pub max_results: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMatch {
    pub line: usize,
    pub column: usize,
    pub end_column: usize,
    pub preview: String,
    pub match_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMatches {
    pub rel_path: String,
    pub matches: Vec<TextMatch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOutcome {
    pub files: Vec<FileMatches>,
    pub match_count: usize,
    pub limit_hit: bool,
}

/// One compiled pattern with JavaScript semantics.
pub struct Pattern(regress::Regex);

fn escape_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Pattern {
    /// A plain-text query that held a lone surrogate matches nothing; a regex query keeps U+FFFD.
    pub fn compile(query: &TextQuery) -> WsResult<Self> {
        if query.lone && !query.regex {
            return Ok(Self(regress::Regex::with_flags("[]", "u").expect("the empty class compiles")));
        }
        let source = if query.regex { query.query.clone() } else { escape_literal(&query.query) };
        let shown = if query.match_case { "gu" } else { "giu" };
        if let Some(message) = mixdog_js::js_regex_error(&source, shown) {
            return Err(WsError::invalid(format!("Invalid search pattern: {message}")));
        }
        let flags = if query.match_case { "u" } else { "iu" };
        regress::Regex::with_flags(&source, flags)
            .map(Self)
            .map_err(|_| WsError::invalid(format!("Invalid search pattern: Invalid regular expression: /{source}/{shown}: Regular expression too large")))
    }
}
fn word_character() -> Regex {
    Regex::new(r"^[\p{L}\p{N}_]$").expect("static pattern")
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn is_whole_word(content: &str, start: usize, end: usize, word: &Regex) -> bool {
    let before = content[..start].chars().next_back();
    let after = content[end..].chars().next();
    let is_word = |c: Option<char>| c.is_some_and(|c| word.is_match(c.encode_utf8(&mut [0; 4])));
    !is_word(before) && !is_word(after)
}

fn line_matches(line: &str, number: usize, pattern: &Pattern, whole_word: bool, word: &Regex, remaining: usize) -> Vec<TextMatch> {
    let mut out = Vec::new();
    for found in pattern.0.find_iter(line) {
        if out.len() >= remaining {
            break;
        }
        let (start, end) = (found.start(), found.end());
        if whole_word && !is_whole_word(line, start, end, word) {
            continue;
        }
        let column = units(&line[..start]) + 1;
        let text_units = units(&line[start..end]);
        out.push(TextMatch { line: number, column, end_column: column + text_units, preview: preview(line), match_text: line[start..end].to_owned() });
    }
    out
}

fn preview(line: &str) -> String {
    if units(line) <= PREVIEW_UNITS {
        return line.to_owned();
    }
    let mut count = 0;
    let mut out = String::new();
    for c in line.chars() {
        count += c.len_utf16();
        if count > PREVIEW_UNITS {
            break;
        }
        out.push(c);
    }
    out
}

/// A candidate's text; `None` when it is no searchable text file.
pub fn readable_text(root: &Path, rel: &str) -> Option<String> {
    let path = project_entry_path(root, rel).ok()?;
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let decoded = text::decode(&fs::read(&path).ok()?);
    (!decoded.binary).then_some(decoded.content)
}

pub fn clamp_max(query: &TextQuery) -> usize {
    query.max_results.unwrap_or(2_000).clamp(1, 5_000)
}

fn accepts(path: &str, include: &[Regex], exclude: &[Regex]) -> bool {
    !exclude.iter().any(|p| p.is_match(path)) && (include.is_empty() || include.iter().any(|p| p.is_match(path)))
}

pub fn search(root: &Path, query: &TextQuery, stop: &dyn Fn() -> bool) -> WsResult<SearchOutcome> {
    let maximum = clamp_max(query);
    let pattern = Pattern::compile(query)?;
    let word = word_character();
    let (include, exclude) = (glob_list(&query.include), glob_list(&query.exclude));
    let mut files = Vec::new();
    let mut count = 0;
    for rel in text_files(root, stop) {
        if count >= maximum || stop() {
            break;
        }
        if !accepts(&rel, &include, &exclude) {
            continue;
        }
        let Some(content) = readable_text(root, &rel) else { continue };
        let mut matches = Vec::new();
        for (index, line) in content.split('\n').enumerate() {
            if count >= maximum {
                break;
            }
            let line = line.strip_suffix('\r').unwrap_or(line);
            let found = line_matches(line, index + 1, &pattern, query.whole_word, &word, maximum - count);
            count += found.len();
            matches.extend(found);
        }
        if !matches.is_empty() {
            files.push(FileMatches { rel_path: rel, matches });
        }
    }
    Ok(SearchOutcome { files, match_count: count, limit_hit: count >= maximum })
}

fn replacement_text(template: &str, found: &regress::Match, input: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' || i + 1 >= chars.len() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let key = chars[i + 1];
        match key {
            '$' => {
                out.push('$');
                i += 2;
            }
            '&' => {
                out.push_str(&input[found.range()]);
                i += 2;
            }
            '`' => {
                out.push_str(&input[..found.start()]);
                i += 2;
            }
            '\'' => {
                out.push_str(&input[found.end()..]);
                i += 2;
            }
            d if d.is_ascii_digit() => {
                let two = chars.get(i + 2).filter(|c| c.is_ascii_digit());
                let digits: String = std::iter::once(d).chain(two.copied()).collect();
                let index: usize = digits.parse().expect("ascii digits");
                if index > 0 && index <= found.captures.len() {
                    if let Some(range) = found.group(index) {
                        out.push_str(&input[range]);
                    }
                    i += 2 + digits.len() - 1;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

fn replace_content(content: &str, query: &TextQuery, pattern: &Pattern, word: &Regex, replacement: &str) -> (String, usize) {
    let mut parts = String::new();
    let (mut cursor, mut replacements) = (0usize, 0usize);
    for found in pattern.0.find_iter(content) {
        let (start, end) = (found.start(), found.end());
        if query.whole_word && !is_whole_word(content, start, end, word) {
            continue;
        }
        parts.push_str(&content[cursor..start]);
        if query.regex {
            parts.push_str(&replacement_text(replacement, &found, content));
        } else {
            parts.push_str(replacement);
        }
        cursor = end;
        replacements += 1;
    }
    if replacements == 0 {
        return (content.to_owned(), 0);
    }
    parts.push_str(&content[cursor..]);
    (parts, replacements)
}

#[derive(Clone, Debug)]
pub struct PlannedWrite {
    pub rel_path: String,
    pub content: String,
    pub expected_content: String,
}

pub struct ReplacePlan {
    pub writes: Vec<PlannedWrite>,
    pub replacements: usize,
}

pub fn plan_replace(root: &Path, query: &TextQuery, replacement: &str, rel_paths: Option<&[String]>, stop: &dyn Fn() -> bool) -> WsResult<ReplacePlan> {
    let found = search(root, query, stop)?;
    if found.limit_hit {
        return Err(WsError::invalid("Search result limit reached. Narrow the search before replacing."));
    }
    let requested: Option<Vec<String>> = rel_paths.filter(|p| !p.is_empty()).map(|p| p.iter().map(|s| normalize_path(s)).collect());
    let pattern = Pattern::compile(query)?;
    let word = word_character();
    let mut writes = Vec::new();
    let mut replacements = 0;
    for file in found.files {
        if requested.as_ref().is_some_and(|r| !r.contains(&file.rel_path)) {
            continue;
        }
        let Some(expected) = readable_text(root, &file.rel_path) else { continue };
        let (content, count) = replace_content(&expected, query, &pattern, &word, replacement);
        if count == 0 || content == expected {
            continue;
        }
        writes.push(PlannedWrite { rel_path: file.rel_path, content, expected_content: expected });
        replacements += count;
    }
    if writes.len() > MAX_REPLACE_FILES {
        return Err(WsError::invalid(format!("Replace affects {} files. Narrow the search to {MAX_REPLACE_FILES} files or fewer.", writes.len())));
    }
    Ok(ReplacePlan { writes, replacements })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(query: &str) -> TextQuery {
        TextQuery { query: query.into(), ..Default::default() }
    }

    /// Search: case, whole words, include and exclude globs, line and column of each hit (columns count UTF-16 units from 1), CRLF lines.
    #[test]
    fn search_respects_case_words_globs_and_reports_utf16_columns() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("one.txt"), "😀 Needle\r\nneedles\r\nNEEDLE\n").unwrap();
        fs::create_dir(dir.path().join("docs")).unwrap();
        fs::write(dir.path().join("docs/two.md"), "a needle\n").unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let find = |query: TextQuery| search(&root, &query, &|| false).unwrap();
        let hits = find(q("needle"));
        assert_eq!(hits.match_count, 4);
        let one = hits.files.iter().find(|f| f.rel_path == "one.txt").unwrap();
        assert_eq!((one.matches[0].line, one.matches[0].column, one.matches[0].end_column, one.matches[0].match_text.as_str()), (1, 4, 10, "Needle"));
        assert_eq!(one.matches[0].preview, "😀 Needle", "the carriage return is not part of the line");
        assert_eq!(find(TextQuery { match_case: true, ..q("needle") }).match_count, 2);
        assert_eq!(find(TextQuery { whole_word: true, ..q("needle") }).match_count, 3);
        let md = find(TextQuery { include: "**/*.md".into(), ..q("needle") });
        assert_eq!(md.files.iter().map(|f| f.rel_path.as_str()).collect::<Vec<_>>(), ["docs/two.md"]);
        let not_md = find(TextQuery { exclude: "*.md".into(), ..q("needle") });
        assert_eq!(not_md.files.iter().map(|f| f.rel_path.as_str()).collect::<Vec<_>>(), ["one.txt"]);
    }

    /// Replace: plain text replaces literally (a `$1` stays), a regular expression expands `$1`, `$&` and `$$`; only the files asked for
    /// are planned; a replace that would pass the result cap is refused.
    #[test]
    fn replace_expands_groups_only_for_regular_expressions_and_limits_its_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "key=1\nkey=2\n").unwrap();
        fs::write(dir.path().join("b.txt"), "key=3\n").unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let regex = TextQuery { regex: true, match_case: true, ..q("key=(\\d)") };
        let plan = plan_replace(&root, &regex, "v$1[$&]$$", None, &|| false).unwrap();
        assert_eq!((plan.replacements, plan.writes.len()), (3, 2));
        let a = plan.writes.iter().find(|w| w.rel_path == "a.txt").unwrap();
        assert_eq!((a.content.as_str(), a.expected_content.as_str()), ("v1[key=1]$\nv2[key=2]$\n", "key=1\nkey=2\n"));
        let only_b = plan_replace(&root, &regex, "x", Some(&["b.txt".to_owned()]), &|| false).unwrap();
        assert_eq!(only_b.writes.iter().map(|w| w.rel_path.as_str()).collect::<Vec<_>>(), ["b.txt"]);
        let plain = plan_replace(&root, &TextQuery { match_case: true, ..q("key") }, "$1", None, &|| false).unwrap();
        assert_eq!(plain.writes.iter().find(|w| w.rel_path == "b.txt").unwrap().content, "$1=3\n");
        let capped = plan_replace(&root, &TextQuery { max_results: Some(1), ..q("key") }, "x", None, &|| false).err().expect("the cap refuses the replace");
        assert_eq!(capped.message, "Search result limit reached. Narrow the search before replacing.");
    }
}
