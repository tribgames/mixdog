//! Builds a bounded per-request Whisper `initial_prompt` vocabulary hint from
//! session context (project folder, session title, active files, recent messages).

use std::collections::HashSet;

/// Whisper retains up to `n_text_ctx / 2` = 224 tokens for `initial_prompt`.
/// Because Whisper uses byte-level BPE, UTF-8 byte length is a hard upper bound
/// on token count even for Hangul-heavy titles (each Hangul syllable is 3 UTF-8
/// bytes and often 2-3 BPE tokens). Bounding UTF-8 bytes to 220 guarantees the
/// hint stays below 224 tokens in any script.
const MAX_PROMPT_TERMS: usize = 30;
const MAX_PROMPT_BYTES: usize = 220;
const MAX_RECENT_MESSAGES: usize = 10;
const MAX_MESSAGE_SCAN_CHARS: usize = 2_000;

const GENERIC_FILE_STEMS: &[&str] = &[
    "index",
    "mod",
    "lib",
    "main",
    "app",
    "src",
    "test",
    "tests",
    "spec",
    "utils",
    "util",
    "types",
    "helpers",
    "common",
    "constants",
    "config",
    "readme",
    "package",
    "cargo",
];

const GENERIC_FOLDER_NAMES: &[&str] = &["src", "app", "home", "users", "user", "desktop", "documents", "tmp", "temp", "unclassified"];

const ENGLISH_STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "have", "has", "had", "not", "are", "was", "were", "but", "you", "your", "can", "could", "all",
    "will", "would", "should", "just", "into", "also", "then", "than", "when", "what", "which", "where", "who", "how", "why", "use", "used", "using", "need",
    "needs", "want", "make", "made", "get", "set", "run", "let", "see", "try", "add", "new", "old", "now", "out", "one", "two", "its", "our", "their", "they",
    "them", "she", "him", "her", "his", "here", "there", "some", "any", "each", "only", "more", "most", "very", "still", "even", "back", "after", "before",
    "over", "under", "about", "like", "same", "other", "first", "last", "next", "good", "well", "done", "true", "false", "null", "none", "file", "files",
    "line", "lines", "code", "text", "data", "item", "items", "name", "type", "value", "error", "check", "change", "changes", "update", "please", "thanks",
    "yes", "okay",
];

/// Session facts already known to the daemon when a dictation arrives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContext {
    pub project_path: Option<String>,
    pub session_title: Option<String>,
    /// File paths recently touched or mentioned in tool calls, newest first.
    pub recent_files: Vec<String>,
    /// Recent user/assistant message texts, newest first.
    pub recent_texts: Vec<String>,
}

struct TermCollector {
    terms: Vec<String>,
    seen: HashSet<String>,
    bytes: usize,
}

impl TermCollector {
    fn new() -> Self {
        Self { terms: Vec::with_capacity(MAX_PROMPT_TERMS), seen: HashSet::new(), bytes: 0 }
    }

    fn is_full(&self) -> bool {
        self.terms.len() >= MAX_PROMPT_TERMS || self.bytes >= MAX_PROMPT_BYTES
    }

    /// Account for `", "` between terms and trailing `"."`.
    fn cost(&self, term: &str) -> usize {
        if self.terms.is_empty() { term.len() + 1 } else { term.len() + 2 }
    }

    fn take(&mut self, term: &str, key: String) {
        self.bytes += self.cost(term);
        self.seen.insert(key);
        self.terms.push(term.to_owned());
    }

    /// Takes the vocabulary's terms whole, top line first, until one does not fit; that term and every
    /// line under it are returned as dropped. Blank lines and repeats (any case) are skipped.
    fn take_vocabulary(&mut self, lines: &[String]) -> Vec<String> {
        let mut dropped = Vec::new();
        let mut dropped_keys = HashSet::new();
        for line in lines {
            let term = line.trim();
            if term.is_empty() {
                continue;
            }
            let key = term.to_lowercase();
            if self.seen.contains(&key) || dropped_keys.contains(&key) {
                continue;
            }
            if dropped.is_empty() && self.terms.len() < MAX_PROMPT_TERMS && self.bytes + self.cost(term) <= MAX_PROMPT_BYTES {
                self.take(term, key);
            } else {
                dropped_keys.insert(key);
                dropped.push(term.to_owned());
            }
        }
        dropped
    }

    fn push(&mut self, raw: &str) {
        if self.is_full() {
            return;
        }
        let term = raw.trim().trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | '"' | '\'' | '`'));
        let len = term.chars().count();
        if !(2..=40).contains(&len) {
            return;
        }
        if term.chars().all(|c| c.is_ascii_digit() || c.is_ascii_punctuation()) {
            return;
        }
        let key = term.to_lowercase();
        if self.seen.contains(&key) {
            return;
        }
        if self.bytes + self.cost(term) > MAX_PROMPT_BYTES {
            return;
        }
        self.take(term, key);
    }
}

/// The user's dictation vocabulary against the hint budget: the terms the hint carries, in entered
/// order, and the distinct terms left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VocabularyFit {
    pub used: Vec<String>,
    pub dropped: Vec<String>,
}

/// The vocabulary terms every hint carries whole, the same fit [`build_prompt_hint`] makes.
pub fn fit_vocabulary(lines: &[String]) -> VocabularyFit {
    let mut collector = TermCollector::new();
    let dropped = collector.take_vocabulary(lines);
    VocabularyFit { used: collector.terms, dropped }
}

/// Builds a plain comma-separated vocabulary hint ending with a period. The
/// user's `vocabulary` comes first, whole terms in entered order while they
/// fit; session terms fill only the room left. Terms are placed lowest
/// priority first, so the top vocabulary term ends the hint, because Whisper
/// keeps the tail of `initial_prompt` when truncating and weights recency
/// strongest. Returns `None` when there is no vocabulary and the session has
/// no grounded terms (avoids prompting on unrelated takes and eliminates
/// always-on prompt-echo risk).
pub fn build_prompt_hint(context: &PromptContext, vocabulary: &[String]) -> Option<String> {
    let mut collector = TermCollector::new();
    collector.take_vocabulary(vocabulary);

    if let Some(path) = context.project_path.as_deref() {
        collect_project_terms(path, &mut collector);
    }
    if let Some(title) = context.session_title.as_deref() {
        collect_title_terms(title, &mut collector);
    }
    for file in &context.recent_files {
        if collector.is_full() {
            break;
        }
        collect_file_terms(file, &mut collector);
    }
    for text in context.recent_texts.iter().take(MAX_RECENT_MESSAGES) {
        if collector.is_full() {
            break;
        }
        collect_conversation_terms(text, &mut collector);
    }

    if collector.terms.is_empty() {
        return None;
    }
    collector.terms.reverse();
    let mut prompt = collector.terms.join(", ");
    prompt.push('.');
    Some(prompt)
}

fn path_basename(path: &str) -> &str {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

fn is_acronym(word: &str) -> bool {
    let len = word.len();
    (2..=8).contains(&len) && word.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) && word.bytes().any(|b| b.is_ascii_uppercase())
}

fn is_hex_hash(word: &str) -> bool {
    word.len() >= 7
        && word.bytes().all(|b| b.is_ascii_hexdigit())
        && word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'))
}

fn is_stopword(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    ENGLISH_STOPWORDS.contains(&lower.as_str())
}

fn split_identifier(name: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for segment in name.split(|c: char| matches!(c, '-' | '_' | '.' | '/' | '\\' | ':') || c.is_whitespace()) {
        if segment.is_empty() {
            continue;
        }
        let chars: Vec<char> = segment.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let curr = chars[i];
            let next = chars.get(i + 1).copied();
            let camel = prev.is_ascii_lowercase() && curr.is_ascii_uppercase();
            let acronym_end = prev.is_ascii_uppercase() && curr.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase());
            if camel || acronym_end {
                parts.push(chars[start..i].iter().collect::<String>());
                start = i;
            }
        }
        parts.push(chars[start..].iter().collect::<String>());
    }
    parts
        .into_iter()
        .filter(|part| {
            let len = part.chars().count();
            (3..=24).contains(&len) || is_acronym(part)
        })
        .collect()
}

fn collect_project_terms(path: &str, collector: &mut TermCollector) {
    let base = path_basename(path);
    if base.is_empty() || base.starts_with('.') {
        return;
    }
    let lower = base.to_ascii_lowercase();
    if !GENERIC_FOLDER_NAMES.contains(&lower.as_str()) {
        collector.push(base);
    }
    for word in split_identifier(base) {
        if !is_stopword(&word) && !GENERIC_FOLDER_NAMES.contains(&word.to_ascii_lowercase().as_str()) {
            collector.push(&word);
        }
    }
}

fn collect_file_terms(path: &str, collector: &mut TermCollector) {
    let base = path_basename(path);
    if base.is_empty() || base.starts_with('.') {
        return;
    }
    // Strip trailing extensions (e.g. `.rs`, `.test.mjs` -> stem).
    let stem = base.split('.').next().unwrap_or(base);
    if stem.is_empty() {
        return;
    }
    let lower = stem.to_ascii_lowercase();
    let is_generic = GENERIC_FILE_STEMS.contains(&lower.as_str());
    let has_case_mix = stem.bytes().any(|b| b.is_ascii_uppercase()) && stem.bytes().any(|b| b.is_ascii_lowercase());
    if !is_generic && (has_case_mix || (!stem.contains(['-', '_']) && stem.len() >= 3 && stem.len() <= 24)) {
        collector.push(stem);
    }
    for word in split_identifier(stem) {
        let w_lower = word.to_ascii_lowercase();
        if !GENERIC_FILE_STEMS.contains(&w_lower.as_str()) && !is_stopword(&word) {
            collector.push(&word);
        }
    }
}

fn collect_title_terms(title: &str, collector: &mut TermCollector) {
    for raw in title.split_whitespace() {
        if collector.is_full() {
            break;
        }
        if let Some(ascii) = leading_ascii_tech_token(raw) {
            push_tech_token(ascii, collector);
            continue;
        }
        let cleaned = raw.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_'));
        let len = cleaned.chars().count();
        if (2..=24).contains(&len) && !cleaned.is_ascii() {
            collector.push(cleaned);
        }
    }
}

/// Extracts an ASCII technical token even when Korean particles are suffixed
/// directly onto it (e.g. `"whisper-server에서"` -> `"whisper-server"`, `"Cargo로"` -> `"Cargo"`).
fn leading_ascii_tech_token(raw: &str) -> Option<&str> {
    let trimmed = raw.trim_start_matches(|c: char| !c.is_alphanumeric());
    let first = trimmed.chars().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut end = 0;
    for (idx, c) in trimmed.char_indices() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '#') {
            end = idx + c.len_utf8();
        } else {
            break;
        }
    }
    let candidate = trimmed[..end].trim_end_matches(['-', '_', '.']);
    (!candidate.is_empty()).then_some(candidate)
}

fn push_tech_token(token: &str, collector: &mut TermCollector) {
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("http") || lower.starts_with("www.") || is_hex_hash(token) || is_stopword(token) {
        return;
    }
    // Path-like tokens contribute their file stem instead of raw directory chains.
    if token.contains('/') || token.contains('\\') {
        collect_file_terms(token, collector);
        return;
    }
    let len = token.len();
    if !(2..=28).contains(&len) {
        return;
    }
    let has_upper = token.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = token.bytes().any(|b| b.is_ascii_lowercase());
    let has_sep = token.contains(['-', '_']);
    if is_acronym(token) || (has_upper && has_lower) || has_sep || len >= 3 {
        collector.push(token);
        if has_sep {
            for part in split_identifier(token) {
                if !is_stopword(&part) && !is_hex_hash(&part) {
                    collector.push(&part);
                }
            }
        }
    }
}

fn collect_conversation_terms(text: &str, collector: &mut TermCollector) {
    let window: String = text.chars().take(MAX_MESSAGE_SCAN_CHARS).collect();
    collect_backticked_terms(&window, collector);
    collect_prose_terms(&window, collector);
}

/// Inline backticked identifiers/terms carry the strongest code signal.
fn collect_backticked_terms(window: &str, collector: &mut TermCollector) {
    let mut rest = window;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else { break };
        let inside = after[..end].trim();
        rest = &after[end + 1..];
        if inside.is_empty() || inside.contains('\n') || inside.len() > 48 {
            continue;
        }
        if inside.contains(['/', '\\']) {
            collect_file_terms(inside, collector);
        } else {
            for word in inside.split_whitespace().take(3) {
                if let Some(token) = leading_ascii_tech_token(word) {
                    push_tech_token(token, collector);
                }
            }
        }
        if collector.is_full() {
            return;
        }
    }
}

/// ASCII technical terms, identifiers, and acronyms in prose (including Korean-particle-suffixed
/// terms such as "TypeScript랑", "whisper-server에서"), outside code fences.
fn collect_prose_terms(window: &str, collector: &mut TermCollector) {
    let mut in_code_fence = false;
    for line in window.lines() {
        if line.trim_start().starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence {
            continue;
        }
        for raw in line.split_whitespace() {
            if collector.is_full() {
                return;
            }
            if raw.contains("://") {
                continue;
            }
            let Some(token) = leading_ascii_tech_token(raw) else { continue };
            let is_mixed_with_non_ascii = !raw.is_ascii();
            let is_structured = is_acronym(token)
                || (token.bytes().any(|b| b.is_ascii_uppercase()) && token.bytes().any(|b| b.is_ascii_lowercase()))
                || token.contains(['-', '_']);
            // In Korean/mixed prose, even plain lowercase ASCII words ("nextest", "ffmpeg")
            // are technical terms; in pure English prose, keep structured identifiers/acronyms
            // to avoid flooding the prompt with ordinary vocabulary.
            if is_structured || is_mixed_with_non_ascii {
                push_tech_token(token, collector);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Defect caught: Korean particles attached to English tech terms prevent vocabulary extraction.
    #[test]
    fn extracts_english_technical_terms_from_korean_particle_suffixed_conversation() {
        let prompt = build_prompt_hint(
            &PromptContext {
                project_path: Some(r"C:\dev\mixdog-core".into()),
                session_title: Some("whisper-server 정확도 개선".into()),
                recent_files: vec!["native/core/crates/mixdog-services/src/voice/whisper_server.rs".into()],
                recent_texts: vec!["TypeScript랑 Rust에서 nextest로 `VoicePipeline` 확인하고 ffmpeg도 봐줘".into()],
            },
            &[],
        )
        .expect("prompt");
        for expected in ["mixdog-core", "whisper-server", "VoicePipeline", "nextest", "ffmpeg", "TypeScript", "Rust"] {
            assert!(prompt.contains(expected), "missing {expected:?} in {prompt:?}");
        }
        assert!(prompt.ends_with('.'), "plain list must end with a period to preserve punctuation: {prompt:?}");
    }

    /// Defect caught: oversized or Korean-heavy session context exceeds Whisper's 224-token prompt ceiling or drops highest-priority terms.
    #[test]
    fn bounds_prompt_size_and_places_highest_priority_session_terms_last() {
        let many_files: Vec<String> = (0..60).map(|i| format!("src/feature_module_{i}/ComponentAlpha{i}.tsx")).collect();
        let prompt = build_prompt_hint(
            &PromptContext {
                project_path: Some("/workspace/trib-audio-engine".into()),
                session_title: Some("DictationFix".into()),
                recent_files: many_files,
                recent_texts: vec!["SomeVeryLongConversationTerm ".repeat(100)],
            },
            &[],
        )
        .expect("prompt");
        assert!(prompt.len() <= MAX_PROMPT_BYTES, "prompt exceeded UTF-8 byte bound: {}", prompt.len());
        let parts: Vec<&str> = prompt.trim_end_matches('.').split(", ").collect();
        assert!(parts.len() <= MAX_PROMPT_TERMS, "prompt exceeded term bound: {}", parts.len());
        // Highest priority (project basename) is placed at the tail so Whisper retains it if truncating.
        assert_eq!(parts.last().copied(), Some("trib-audio-engine"));

        // Korean-heavy titles use 3 UTF-8 bytes per Hangul syllable and must still stay under the 224-token byte ceiling.
        let korean_title = (0..40).map(|i| format!("음성인식정확도개선작업{i}")).collect::<Vec<_>>().join(" ");
        let ko_prompt = build_prompt_hint(&PromptContext { session_title: Some(korean_title), ..Default::default() }, &[]).expect("ko prompt");
        assert!(ko_prompt.len() <= MAX_PROMPT_BYTES, "Korean prompt exceeded UTF-8 byte bound: {}", ko_prompt.len());
    }

    /// Defect caught: generic filenames, URLs, and commit hashes pollute the finite prompt slots.
    #[test]
    fn filters_urls_hex_hashes_and_generic_file_stems() {
        let prompt = build_prompt_hint(
            &PromptContext {
                project_path: None,
                session_title: None,
                recent_files: vec!["src/index.ts".into(), "src/mod.rs".into(), "src/VoicePipeline.rs".into()],
                recent_texts: vec!["see https://example.com/foo/bar commit 9518ed619a and `VoicePipeline`".into()],
            },
            &[],
        )
        .expect("prompt");
        assert!(prompt.contains("VoicePipeline"), "{prompt}");
        assert!(!prompt.contains("https"), "{prompt}");
        assert!(!prompt.contains("9518ed619a"), "{prompt}");
        assert!(!prompt.split(", ").any(|t| t.trim_end_matches('.') == "index"), "{prompt}");
    }

    /// Defect caught: an empty session injects an always-on global prompt that risks prompt-echo hallucinations.
    #[test]
    fn empty_context_returns_none_to_avoid_unnecessary_prompt_echo() {
        assert_eq!(build_prompt_hint(&PromptContext::default(), &[]), None);
    }

    fn lines(terms: &[&str]) -> Vec<String> {
        terms.iter().map(|term| (*term).to_owned()).collect()
    }

    fn project(path: &str) -> PromptContext {
        PromptContext { project_path: Some(path.into()), ..Default::default() }
    }

    /// Defect caught: an empty (or blank-only) vocabulary changes the session hint dictation sent before vocabularies existed.
    #[test]
    fn empty_vocabulary_leaves_the_session_hint_unchanged() {
        // "/repo/mixdog-voice" yields its basename, then its words; the hint lists them lowest priority first.
        let today = "voice, mixdog, mixdog-voice.";
        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &[]).as_deref(), Some(today));
        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &lines(&["", "   "])).as_deref(), Some(today));
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["", " "])), None);
    }

    /// Defect caught: a saved vocabulary is not sent when the session has no context of its own.
    #[test]
    fn vocabulary_alone_makes_a_hint_with_the_top_term_last() {
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["Kubernetes"])).as_deref(), Some("Kubernetes."));
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["김서연", "Mixdog"])).as_deref(), Some("Mixdog, 김서연."));
    }

    /// Defect caught: an oversized vocabulary is cut mid-term, keeps lower lines over higher ones, or overruns the hint budget.
    #[test]
    fn oversized_vocabulary_keeps_top_terms_whole_and_drops_from_the_bottom() {
        // Ten bytes each: the first costs 11 (with the period), every next one 12 (with ", "), so 18 fill 215 of 220 bytes.
        let entered: Vec<String> = (0..25).map(|i| format!("vocab-{i:04}")).collect();
        let fit = fit_vocabulary(&entered);
        assert_eq!(fit.used, entered[..18].to_vec());
        assert_eq!(fit.dropped, entered[18..].to_vec());

        let hint = build_prompt_hint(&PromptContext::default(), &entered).expect("hint");
        let mut sent: Vec<&str> = hint.trim_end_matches('.').split(", ").collect();
        sent.reverse();
        assert_eq!(sent, entered[..18].iter().map(String::as_str).collect::<Vec<_>>());

        // A term too long for the room left is dropped whole, and every line below it with it.
        let long = "x".repeat(MAX_PROMPT_BYTES);
        let fit = fit_vocabulary(&lines(&["alpha", &long, "beta"]));
        assert_eq!(fit, VocabularyFit { used: lines(&["alpha"]), dropped: lines(&[&long, "beta"]) });

        // The term-count bound holds too.
        let short: Vec<String> = (0..40).map(|i| format!("t{i:02}")).collect();
        let fit = fit_vocabulary(&short);
        assert_eq!(fit.used, short[..MAX_PROMPT_TERMS].to_vec());
        assert_eq!(fit.dropped, short[MAX_PROMPT_TERMS..].to_vec());
    }

    /// Defect caught: session terms take room the vocabulary needs, or are not added where room is left.
    #[test]
    fn session_terms_fill_only_the_room_the_vocabulary_leaves() {
        // 18 ten-byte terms leave 5 bytes: no session term of "/repo/mixdog-voice" (12, 6 and 5 bytes, plus ", ") fits.
        let entered: Vec<String> = (0..18).map(|i| format!("vocab-{i:04}")).collect();
        let full = build_prompt_hint(&project("/repo/mixdog-voice"), &entered).expect("hint");
        assert_eq!(full, build_prompt_hint(&PromptContext::default(), &entered).expect("hint"));

        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &lines(&["Kubernetes"])).as_deref(), Some("voice, mixdog, mixdog-voice, Kubernetes."));
        // A session term the vocabulary already holds (any case) is not repeated.
        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &lines(&["Mixdog-Voice"])).as_deref(), Some("voice, mixdog, Mixdog-Voice."));
    }

    /// Defect caught: blank lines or repeated terms spend the hint budget or show as unused terms.
    #[test]
    fn duplicate_and_blank_vocabulary_lines_are_ignored() {
        let entered = lines(&["", "Kubernetes", "  ", "kubernetes", " Mixdog ", "Kubernetes"]);
        assert_eq!(fit_vocabulary(&entered), VocabularyFit { used: lines(&["Kubernetes", "Mixdog"]), dropped: vec![] });
        assert_eq!(build_prompt_hint(&PromptContext::default(), &entered).as_deref(), Some("Mixdog, Kubernetes."));

        let mut over: Vec<String> = (0..20).map(|i| format!("vocab-{i:04}")).collect();
        over.push("VOCAB-0019".into());
        assert_eq!(fit_vocabulary(&over).dropped, lines(&["vocab-0018", "vocab-0019"]));
    }
}
