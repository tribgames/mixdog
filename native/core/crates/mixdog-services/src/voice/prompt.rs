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
        .filter(|sentence| collector.bytes + sentence.len() < MAX_PROMPT_BYTES);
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
