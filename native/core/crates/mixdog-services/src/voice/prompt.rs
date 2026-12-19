//! Builds a bounded per-request Whisper `initial_prompt` from the user's vocabulary and session context
//! (project folder, session title, recent messages), led by a sentence in the take's language.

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

/// A plain spoken sentence per Whisper language code. Whisper continues the prompt's language and
/// punctuation, so a list of English identifiers alone pulls a Korean take toward English spelling.
/// Each sentence writes a number in digits and a Latin-script term as such, so the take's numbers and
/// English terms are written that way rather than spelled out or transliterated.
const LEAD_SENTENCES: &[(&str, &str)] = &[
    ("ko", "네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요."),
    ("en", "Okay, I'll review 2 PRs by 3 PM and continue with today's work."),
    ("ja", "はい、午後3時までにPRを2件レビューして作業を続けます。"),
    ("zh", "好的，下午3点前我会审查2个PR，然后继续今天的工作。"),
    ("de", "Okay, ich prüfe bis 15 Uhr 2 PRs und arbeite dann weiter."),
    ("fr", "D'accord, je relis 2 PR avant 15 h et je continue le travail."),
    ("es", "Bien, reviso 2 PR antes de las 3 y sigo con el trabajo de hoy."),
    ("it", "Bene, rivedo 2 PR entro le 15 e continuo con il lavoro di oggi."),
    ("pt", "Certo, vou revisar 2 PRs até as 15h e continuar o trabalho de hoje."),
    ("ru", "Хорошо, до 15:00 проверю 2 PR и продолжу работу."),
];

/// The prompt's lead sentence, when it opens with one, and its terms after it. The sentence only guides decoding and is
/// never vocabulary.
pub(crate) fn split_lead_sentence(prompt: &str) -> (Option<&'static str>, &str) {
    let prompt = prompt.trim_start();
    LEAD_SENTENCES.iter().find_map(|(_, sentence)| prompt.strip_prefix(sentence).map(|terms| (Some(*sentence), terms))).unwrap_or((None, prompt))
}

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
/// fit; then, when `language` is a Whisper code with a lead sentence, that
/// sentence opens the hint if it fits; session terms fill only the room left.
/// Terms are placed lowest priority first, so the top vocabulary term ends the
/// hint, because Whisper keeps the tail of `initial_prompt` when truncating and
/// weights recency strongest. Returns `None` when there is no vocabulary and
/// the session has no grounded terms (avoids prompting on unrelated takes and
/// eliminates always-on prompt-echo risk).
pub fn build_prompt_hint(context: &PromptContext, vocabulary: &[String], language: Option<&str>) -> Option<String> {
    let mut collector = TermCollector::new();
    collector.take_vocabulary(vocabulary);
    let lead = LEAD_SENTENCES
        .iter()
        .find(|(code, _)| Some(*code) == language)
        .map(|(_, sentence)| *sentence)
        .filter(|sentence| collector.bytes + sentence.len() + 1 <= MAX_PROMPT_BYTES);
    if let Some(sentence) = lead {
        collector.bytes += sentence.len() + 1;
    }

    if let Some(path) = context.project_path.as_deref() {
        collect_project_terms(path, &mut collector);
    }
    if let Some(title) = context.session_title.as_deref() {
        collect_title_terms(title, &mut collector);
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
    Some(match lead {
        Some(sentence) => format!("{sentence} {prompt}"),
        None => prompt,
    })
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

/// Extensions of files people read rather than say. `js` and `io` are left out: they end product names
/// (`next.js`, `socket.io`) as often as file names.
const FILE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "jsx", "mjs", "cjs", "json", "toml", "yaml", "yml", "md", "txt", "py", "go", "java", "kt", "c", "h", "cpp", "hpp", "cs", "rb", "sh",
    "ps1", "lock", "html", "css", "scss", "sql", "xml", "log", "csv", "ini", "cfg", "bat", "exe", "dll", "wav", "png", "jpg", "svg",
];

/// A file name (`whisper_server.rs`, `package.json`): spoken as words, if at all, never as the name.
fn is_file_name(token: &str) -> bool {
    token.rsplit_once('.').is_some_and(|(stem, extension)| !stem.is_empty() && FILE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

/// A file path or URL (`src/voice/prompt.rs`, `C:\dev`, `./run`), as opposed to a spoken pairing such as `CI/CD`.
fn is_path(raw: &str) -> bool {
    let raw = raw.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '/' | '\\' | '.' | '~'));
    raw.contains('\\')
        || raw.contains("://")
        || raw.starts_with(['/', '.', '~'])
        || raw.matches('/').count() >= 2
        || (raw.contains('/') && raw.split('/').any(|segment| is_file_name(segment.trim_end_matches(|c: char| !c.is_ascii_alphanumeric()))))
}

fn collect_project_terms(path: &str, collector: &mut TermCollector) {
    let base = path_basename(path);
    if base.is_empty() || base.starts_with('.') {
        return;
    }
    if !GENERIC_FOLDER_NAMES.contains(&base.to_ascii_lowercase().as_str()) {
        collector.push(base);
    }
}

fn collect_title_terms(title: &str, collector: &mut TermCollector) {
    for word in title.split_whitespace() {
        if collector.is_full() {
            break;
        }
        if is_path(word) {
            continue;
        }
        for raw in word.split('/') {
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
    if lower.starts_with("http") || lower.starts_with("www.") || is_hex_hash(token) || is_stopword(token) || is_file_name(token) {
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
        // Paths are read, not said.
        if !is_path(inside) {
            for word in inside.split(|c: char| c.is_whitespace() || c == '/').filter(|w| !w.is_empty()).take(3) {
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
        for word in line.split_whitespace() {
            if collector.is_full() {
                return;
            }
            if is_path(word) {
                continue;
            }
            for raw in word.split('/') {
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
                recent_texts: vec!["TypeScript랑 Rust에서 nextest로 `VoicePipeline` 확인하고 ffmpeg도 봐줘".into()],
            },
            &[],
            None,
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
        let prompt = build_prompt_hint(
            &PromptContext {
                project_path: Some("/workspace/trib-audio-engine".into()),
                session_title: Some("DictationFix".into()),
                recent_texts: vec![(0..80).map(|i| format!("ComponentAlpha{i}")).collect::<Vec<_>>().join(" ")],
            },
            &[],
            None,
        )
        .expect("prompt");
        assert!(prompt.len() <= MAX_PROMPT_BYTES, "prompt exceeded UTF-8 byte bound: {}", prompt.len());
        let parts: Vec<&str> = prompt.trim_end_matches('.').split(", ").collect();
        assert!(parts.len() <= MAX_PROMPT_TERMS, "prompt exceeded term bound: {}", parts.len());
        // Highest priority (project basename) is placed at the tail so Whisper retains it if truncating.
        assert_eq!(parts.last().copied(), Some("trib-audio-engine"));

        // Korean-heavy titles use 3 UTF-8 bytes per Hangul syllable and must still stay under the 224-token byte ceiling.
        let korean_title = (0..40).map(|i| format!("음성인식정확도개선작업{i}")).collect::<Vec<_>>().join(" ");
        let ko_prompt = build_prompt_hint(&PromptContext { session_title: Some(korean_title), ..Default::default() }, &[], Some("ko")).expect("ko prompt");
        assert!(ko_prompt.len() <= MAX_PROMPT_BYTES, "Korean prompt exceeded UTF-8 byte bound: {}", ko_prompt.len());
    }

    /// Defect caught: URLs, commit hashes, file paths and file names fill the finite prompt slots with text nobody says.
    #[test]
    fn filters_urls_hex_hashes_paths_and_file_names() {
        let prompt = build_prompt_hint(
            &PromptContext {
                project_path: None,
                session_title: Some("native/core/voice/whisper_server.rs 고치기".into()),
                recent_texts: vec![
                    "see https://example.com/foo/bar commit 9518ed619a and `VoicePipeline` in `src/voice/prompt.rs`, then package.json 확인".into(),
                ],
            },
            &[],
            None,
        )
        .expect("prompt");
        assert!(prompt.contains("VoicePipeline"), "{prompt}");
        for absent in ["https", "9518ed619a", "native", "whisper_server", "prompt", "package"] {
            assert!(!prompt.contains(absent), "{absent} in {prompt}");
        }
    }

    /// Defect caught: spoken product names (`next.js`, `socket.io`) were dropped as file names, and a title word
    /// with a slash (`CI/CD`) was skipped as a path.
    #[test]
    fn keeps_dotted_product_names_and_slash_pairs_but_not_paths() {
        let prompt = build_prompt_hint(
            &PromptContext { session_title: Some("next.js랑 socket.io CI/CD 정리, src/main.rs 수정".into()), ..Default::default() },
            &[],
            None,
        )
        .expect("prompt");
        let terms: Vec<&str> = prompt.trim_end_matches('.').split(", ").collect();
        for kept in ["next.js", "socket.io", "CI", "CD"] {
            assert!(terms.contains(&kept), "{kept} missing from {prompt}");
        }
        for dropped in ["src", "main", "main.rs"] {
            assert!(!terms.contains(&dropped), "{dropped} in {prompt}");
        }
    }

    /// Defect caught: an empty session injects an always-on global prompt that risks prompt-echo hallucinations.
    #[test]
    fn empty_context_returns_none_to_avoid_unnecessary_prompt_echo() {
        assert_eq!(build_prompt_hint(&PromptContext::default(), &[], None), None);
        assert_eq!(build_prompt_hint(&PromptContext::default(), &[], Some("ko")), None);
    }

    /// Defect caught: a Korean take was prompted with a bare list of English identifiers, pulling the decoder toward
    /// English; or the lead sentence took room from the user's vocabulary.
    #[test]
    fn a_known_language_leads_the_hint_with_a_sentence_in_that_language() {
        let ko = build_prompt_hint(&PromptContext::default(), &lines(&["김서연", "Mixdog"]), Some("ko")).expect("hint");
        assert_eq!(ko, "네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요. Mixdog, 김서연.");
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["Kubernetes"]), Some("auto")).as_deref(), Some("Kubernetes."));
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["Kubernetes"]), Some("sv")).as_deref(), Some("Kubernetes."));

        // A vocabulary that fills the budget keeps every term it fits and goes without the sentence.
        let entered: Vec<String> = (0..18).map(|i| format!("vocab-{i:04}")).collect();
        let full = build_prompt_hint(&PromptContext::default(), &entered, Some("ko")).expect("hint");
        assert_eq!(full, build_prompt_hint(&PromptContext::default(), &entered, None).expect("hint"));

        // The sentence counts against the budget session terms fill.
        let busy = PromptContext { recent_texts: vec![(0..80).map(|i| format!("ComponentAlpha{i}")).collect::<Vec<_>>().join(" ")], ..Default::default() };
        let hint = build_prompt_hint(&busy, &[], Some("ko")).expect("hint");
        assert!(hint.starts_with("네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요. ") && hint.len() <= MAX_PROMPT_BYTES, "{hint}");
    }

    /// Defect caught: with a lead sentence of words alone, English terms in Korean takes came out in Hangul or
    /// translated; each sentence must show a number in digits and a Latin-script term.
    #[test]
    fn every_lead_sentence_writes_a_digit_and_a_latin_term() {
        for (code, sentence) in LEAD_SENTENCES {
            assert!(sentence.chars().any(|c| c.is_ascii_digit()), "{code}: {sentence}");
            assert!(sentence.contains("PR"), "{code}: {sentence}");
        }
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
        let today = "mixdog-voice.";
        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &[], None).as_deref(), Some(today));
        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &lines(&["", "   "]), None).as_deref(), Some(today));
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["", " "]), None), None);
    }

    /// Defect caught: a saved vocabulary is not sent when the session has no context of its own.
    #[test]
    fn vocabulary_alone_makes_a_hint_with_the_top_term_last() {
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["Kubernetes"]), None).as_deref(), Some("Kubernetes."));
        assert_eq!(build_prompt_hint(&PromptContext::default(), &lines(&["김서연", "Mixdog"]), None).as_deref(), Some("Mixdog, 김서연."));
    }

    /// Defect caught: an oversized vocabulary is cut mid-term, keeps lower lines over higher ones, or overruns the hint budget.
    #[test]
    fn oversized_vocabulary_keeps_top_terms_whole_and_drops_from_the_bottom() {
        // Ten bytes each: the first costs 11 (with the period), every next one 12 (with ", "), so 18 fill 215 of 220 bytes.
        let entered: Vec<String> = (0..25).map(|i| format!("vocab-{i:04}")).collect();
        let fit = fit_vocabulary(&entered);
        assert_eq!(fit.used, entered[..18].to_vec());
        assert_eq!(fit.dropped, entered[18..].to_vec());

        let hint = build_prompt_hint(&PromptContext::default(), &entered, None).expect("hint");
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
        // 18 ten-byte terms leave 5 bytes: the 12-byte "mixdog-voice" (plus ", ") does not fit.
        let entered: Vec<String> = (0..18).map(|i| format!("vocab-{i:04}")).collect();
        let full = build_prompt_hint(&project("/repo/mixdog-voice"), &entered, None).expect("hint");
        assert_eq!(full, build_prompt_hint(&PromptContext::default(), &entered, None).expect("hint"));

        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &lines(&["Kubernetes"]), None).as_deref(), Some("mixdog-voice, Kubernetes."));
        // A session term the vocabulary already holds (any case) is not repeated.
        assert_eq!(build_prompt_hint(&project("/repo/mixdog-voice"), &lines(&["Mixdog-Voice"]), None).as_deref(), Some("Mixdog-Voice."));
    }

    /// Defect caught: blank lines or repeated terms spend the hint budget or show as unused terms.
    #[test]
    fn duplicate_and_blank_vocabulary_lines_are_ignored() {
        let entered = lines(&["", "Kubernetes", "  ", "kubernetes", " Mixdog ", "Kubernetes"]);
        assert_eq!(fit_vocabulary(&entered), VocabularyFit { used: lines(&["Kubernetes", "Mixdog"]), dropped: vec![] });
        assert_eq!(build_prompt_hint(&PromptContext::default(), &entered, None).as_deref(), Some("Mixdog, Kubernetes."));

        let mut over: Vec<String> = (0..20).map(|i| format!("vocab-{i:04}")).collect();
        over.push("VOCAB-0019".into());
        assert_eq!(fit_vocabulary(&over).dropped, lines(&["vocab-0018", "vocab-0019"]));
    }
}
