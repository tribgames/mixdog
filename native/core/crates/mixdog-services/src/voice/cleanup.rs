//! Post-transcription cleanup: collapses Whisper repetition loops, and classifies silence-hallucinated phantom
//! phrases and echoed vocabulary hints for segment-score gating.

use std::collections::HashSet;

/// Whole-utterance phrases Whisper commonly emits on silence or background noise
/// (matched case-insensitively after stripping surrounding punctuation and collapsing spaces).
/// Dropped only when Whisper segment scores provide non-speech evidence, never by text alone.
const PHANTOM_PHRASES: &[&str] = &[
    // English
    "thank you",
    "thanks",
    "thank you very much",
    "thanks for watching",
    "thank you for watching",
    "subscribe to my channel",
    "like and subscribe",
    "please subscribe",
    "please like and subscribe",
    "you",
    "bye",
    "bye bye",
    "the end",
    "amara.org",
    "www.mooji.org",
    // Korean YouTube, subtitle, and broadcast silence hallucinations
    "감사합니다",
    "시청해주셔서 감사합니다",
    "시청해 주셔서 감사합니다",
    "영상 시청해주셔서 감사합니다",
    "영상 시청해 주셔서 감사합니다",
    "오늘도 시청해주셔서 감사합니다",
    "지금까지 시청해주셔서 감사합니다",
    "구독과 좋아요",
    "구독과 좋아요 부탁드립니다",
    "구독과 좋아요 눌러주세요",
    "구독 좋아요 알림설정",
    "구독과 좋아요 알림설정 부탁드립니다",
    "좋아요와 구독",
    "다음 영상에서 만나요",
    "다음 영상에서 뵙겠습니다",
    "자막 제공",
    "자막 제공 배달의민족",
    "자막 제작",
    "한글 자막",
    "한글자막",
    "mbc 뉴스",
    "mbc 뉴스 이덕영입니다",
    "kbs 뉴스",
    "sbs 뉴스",
    // Other common multilingual subtitle hallucinations
    "ご視聴ありがとうございました",
    "チャンネル登録よろしくお願いします",
    "продолжение следует",
    "субтитры создавал dimatorzok",
    "субтитры сделал dimatorzok",
    "редактор субтитров а.синецкая корректор а.егорова",
    "sous-titres",
    "sous-titres réalisés par la communauté d'amara.org",
    "sottotitoli creati dalla comunità amara.org",
    "untertitel von stephanie geiges",
];

/// Trims whitespace, collapses repeated Whisper decoder loops, and drops outputs that consist solely of non-speech
/// tags. Nothing is dropped for what it says: a phantom phrase or an echoed hint reads like speech, and is judged where
/// the segment scores are (`whisper_server::is_hallucinated_segment`).
pub fn clean_transcript(text: &str) -> String {
    let trimmed = mixdog_js::js_trim(text);
    if trimmed.is_empty() || is_only_non_speech(trimmed) {
        return String::new();
    }
    let collapsed = collapse_loops(trimmed);
    let collapsed = mixdog_js::js_trim(&collapsed);
    if is_only_non_speech(collapsed) {
        return String::new();
    }
    collapsed.to_owned()
}

/// Whether `text` is a known silence phantom phrase or nothing but the words of `prompt`. Speech can read the same,
/// so the caller drops a segment on this only when its scores say it was not speech.
pub(crate) fn is_phantom_or_prompt_echo(text: &str, prompt: Option<&str>) -> bool {
    let collapsed = collapse_loops(mixdog_js::js_trim(text));
    is_phantom_phrase(&collapsed) || prompt.is_some_and(|hint| PromptVocab::from_prompt(hint).is_echo(&collapsed))
}

fn collapse_loops(text: &str) -> String {
    collapse_word_loops(&collapse_sentence_loops(text))
}

fn is_edge_punct(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | ',' | ';' | ':' | '~' | '…' | '。' | '！' | '？' | '、' | '"' | '\'' | '「' | '」' | '『' | '』' | '“' | '”' | '‘' | '’')
}

/// True when `text` contains only bracketed/parenthesized non-speech markers
/// (such as `[음악]`, `(박수)`, `[BLANK_AUDIO]`), musical notes, punctuation, and whitespace.
fn is_only_non_speech(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    let mut saw_marker = false;
    while let Some(c) = chars.next() {
        if c.is_whitespace() || is_edge_punct(c) {
            continue;
        }
        if matches!(c, '♪' | '♫' | '♬' | '🎵' | '🎶') {
            saw_marker = true;
            continue;
        }
        if let Some(close) = match c {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        } {
            let mut inner_len = 0usize;
            let mut closed = false;
            for next in chars.by_ref() {
                if next == close {
                    closed = true;
                    break;
                }
                inner_len += 1;
            }
            if closed && inner_len > 0 {
                saw_marker = true;
                continue;
            }
            return false;
        }
        return false;
    }
    saw_marker
}

fn normalize_phrase(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for c in text.trim_matches(|ch: char| ch.is_whitespace() || is_edge_punct(ch)).chars() {
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lower in c.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        }
    }
    out.trim_matches(|ch: char| ch.is_whitespace() || is_edge_punct(ch)).to_owned()
}

fn is_phantom_phrase(text: &str) -> bool {
    let normalized = normalize_phrase(text);
    normalized.is_empty() || PHANTOM_PHRASES.contains(&normalized.as_str())
}

fn is_closing_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | ')' | ']' | '」' | '』' | '”' | '’')
}

/// ASCII `.`, `!`, `?` end a sentence only at end-of-string or before whitespace
/// (allowing optional closing quotes), never inside IPs, decimals, versions, URLs,
/// or dotted filenames.
fn is_sentence_boundary(text: &str, idx: usize, ch: char) -> bool {
    match ch {
        '\n' | '。' | '！' | '？' => true,
        '.' | '!' | '?' => {
            let after = &text[idx + ch.len_utf8()..];
            for next in after.chars() {
                if is_closing_quote(next) {
                    continue;
                }
                return next.is_whitespace();
            }
            true
        }
        _ => false,
    }
}

fn split_sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0usize;
    let mut iter = text.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if is_sentence_boundary(text, idx, ch) {
            let mut end = idx + ch.len_utf8();
            while let Some(&(next_idx, next_ch)) = iter.peek() {
                if is_closing_quote(next_ch) {
                    end = next_idx + next_ch.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            while let Some(&(next_idx, next_ch)) = iter.peek() {
                if next_ch == ' ' || next_ch == '\t' {
                    end = next_idx + next_ch.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
            sentences.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        sentences.push(&text[start..]);
    }
    sentences
}

/// The loop starting at `i` that consumes the most items: `(pattern length, items consumed)`,
/// `(0, 0)` when there is none. `is_loop(pattern length, repeats)` says what counts as one.
fn best_loop(normalized: &[String], i: usize, is_loop: impl Fn(usize, usize) -> bool) -> (usize, usize) {
    let (mut best_len, mut best_consumed) = (0, 0);
    for pat_len in 1..=(normalized.len() - i) / 2 {
        let pattern = &normalized[i..i + pat_len];
        if pattern.iter().all(String::is_empty) {
            continue;
        }
        let mut repeats = 1;
        let mut pos = i + pat_len;
        while pos + pat_len <= normalized.len() && *pattern == normalized[pos..pos + pat_len] {
            repeats += 1;
            pos += pat_len;
        }
        let consumed = pat_len * repeats;
        if is_loop(pat_len, repeats) && consumed > best_consumed {
            (best_len, best_consumed) = (pat_len, consumed);
        }
    }
    (best_len, best_consumed)
}

/// Collapses adjacent duplicated sentence patterns using the same threshold as
/// word loops: 3+ consecutive repeats of any length (preserving natural 2x
/// replies like "네. 네."), or 2+ repeats of patterns spanning 4 or more words.
fn collapse_sentence_loops(text: &str) -> String {
    let sentences = split_sentences(text);
    if sentences.len() <= 1 {
        return text.to_owned();
    }
    let normalized: Vec<String> = sentences.iter().map(|s| normalize_phrase(s)).collect();
    let word_counts: Vec<usize> = sentences.iter().map(|s| s.split_whitespace().count()).collect();
    let mut out: Vec<&str> = Vec::with_capacity(sentences.len());
    let mut i = 0;
    while i < sentences.len() {
        let (best_len, best_consumed) =
            best_loop(&normalized, i, |pat_len, repeats| repeats >= 3 || (repeats >= 2 && word_counts[i..i + pat_len].iter().sum::<usize>() >= 4));
        if best_consumed > 0 {
            out.extend_from_slice(&sentences[i..i + best_len]);
            i += best_consumed;
        } else {
            out.push(sentences[i]);
            i += 1;
        }
    }
    out.concat().trim_end().to_owned()
}

fn normalize_word(word: &str) -> String {
    word.trim_matches(is_edge_punct).to_lowercase()
}

/// Collapses adjacent repeated word n-grams within unpunctuated or comma-joined runs:
/// 3+ consecutive repeats of any length (avoids touching natural 2x emphasis like "아주 아주"),
/// or 2+ consecutive repeats of phrases with 4 or more words.
fn collapse_word_loops(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() < 3 {
        return text.to_owned();
    }
    let normalized: Vec<String> = words.iter().map(|w| normalize_word(w)).collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut i = 0;
    let mut changed = false;
    while i < words.len() {
        let (best_len, best_consumed) = best_loop(&normalized, i, |pat_len, repeats| repeats >= 3 || (repeats >= 2 && pat_len >= 4));
        if best_consumed == 0 {
            out.push(words[i].to_owned());
            i += 1;
            continue;
        }
        changed = true;
        let last_word = words[i + best_consumed - 1];
        out.extend(words[i..i + best_len].iter().map(|word| (*word).to_owned()));
        if let Some(kept) = out.last_mut().filter(|word| word.ends_with(',') && !last_word.ends_with(',')) {
            // Carry the final repeat's closing punctuation instead of a dangling comma.
            let ending = last_word.chars().last().filter(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'));
            kept.truncate(kept.trim_end_matches(',').len());
            kept.extend(ending);
        }
        i += best_consumed;
    }
    if changed { out.join(" ") } else { text.to_owned() }
}

/// The words of a vocabulary hint, to tell a segment that only repeats it.
struct PromptVocab {
    terms: HashSet<String>,
    words: HashSet<String>,
    /// The lead sentence read back: whole, or its part after the opening reply word ("네," / "Okay,"), which alone is
    /// an ordinary answer and stays.
    lead: Vec<Vec<String>>,
}

fn words_of(text: &str) -> Vec<String> {
    text.split_whitespace().map(normalize_word).filter(|word| !word.is_empty()).collect()
}

impl PromptVocab {
    fn from_prompt(prompt: &str) -> Self {
        let mut terms = HashSet::new();
        let mut words = HashSet::new();
        let (lead_sentence, rest) = super::prompt::split_lead_sentence(prompt);
        let lead = lead_sentence
            .map(|sentence| {
                let tail = sentence.split_once([',', '，', '、']).map(|(_, tail)| words_of(tail));
                [Some(words_of(sentence)), tail].into_iter().flatten().filter(|seq| !seq.is_empty()).collect()
            })
            .unwrap_or_default();
        for part in rest.split([',', ';', '、', '\n']) {
            let term = normalize_phrase(part);
            if term.is_empty() {
                continue;
            }
            words.extend(term.split_whitespace().map(normalize_word).filter(|word| !word.is_empty()));
            terms.insert(term);
        }
        Self { terms, words, lead }
    }

    /// Whether `clause` holds nothing but the hint's terms (a list of them, or a run of their words) or reads back the
    /// lead sentence.
    fn is_echo(&self, clause: &str) -> bool {
        let spoken = words_of(clause);
        if self.lead.contains(&spoken) {
            return true;
        }
        let items: Vec<String> = clause.split([',', ';', '、']).map(normalize_phrase).filter(|item| !item.is_empty()).collect();
        if !items.is_empty() && items.iter().all(|item| self.terms.contains(item)) {
            return true;
        }
        let mut tokens = clause.split_whitespace().map(normalize_word).filter(|word| !word.is_empty()).peekable();
        tokens.peek().is_some() && tokens.all(|word| self.words.contains(&word))
    }
}

#[cfg(test)]
mod tests {
    use super::{clean_transcript, is_phantom_or_prompt_echo};

    /// Defect caught: dotted numbers, IP addresses, and filenames split at `.` and lose repeated segments ("127.0.0.1" -> "127.0.1").
    #[test]
    fn preserves_dotted_numbers_ip_addresses_and_filenames() {
        assert_eq!(clean_transcript("127.0.0.1 포트로 띄워줘"), "127.0.0.1 포트로 띄워줘");
        assert_eq!(clean_transcript("10.0.0.1"), "10.0.0.1");
        assert_eq!(clean_transcript("v1.0.0에서 foo.bar.bar.rs 확인해줘."), "v1.0.0에서 foo.bar.bar.rs 확인해줘.");
    }

    /// Defect caught: real short utterances ("감사합니다", "Thanks", "Bye", "You") are deleted by text alone without non-speech evidence.
    #[test]
    fn preserves_real_short_takes_without_non_speech_evidence() {
        for utterance in ["감사합니다", "감사합니다.", "Thanks", "Thank you.", "Bye", "You"] {
            assert_eq!(clean_transcript(utterance), utterance, "real short take dropped: {utterance:?}");
        }
    }

    /// Defect caught: known English/Korean silence phantoms fail to match when gated by non-speech segment scores.
    #[test]
    fn classifies_known_english_and_korean_silence_phantom_phrases_for_score_gating() {
        for phantom in [
            "Thank you.",
            "  thanks for watching! ",
            "You",
            "감사합니다.",
            "시청해주셔서 감사합니다.",
            "시청해 주셔서 감사합니다!",
            "구독과 좋아요 부탁드립니다.",
            "MBC 뉴스 이덕영입니다.",
            "자막 제공 배달의민족",
            "ご視聴ありがとうございました。",
            "Субтитры создавал DimaTorzok",
            "Thank you. Thank you. Thank you.",
            "감사합니다. 감사합니다. 감사합니다.",
        ] {
            assert!(is_phantom_or_prompt_echo(phantom, None), "expected phantom classification: {phantom:?}");
        }
        assert!(!is_phantom_or_prompt_echo("감사합니다, 이제 빌드 돌려줘.", None));
        assert!(!is_phantom_or_prompt_echo("Thank you, now run cargo check.", None));
    }

    /// Defect caught: non-speech bracketed annotations or music notes leak into the composer as text.
    #[test]
    fn drops_outputs_consisting_solely_of_non_speech_tags() {
        for tag in ["[음악]", "(박수)", "[BLANK_AUDIO]", "[Music] (applause)", "♪ ♪"] {
            assert_eq!(clean_transcript(tag), "", "expected non-speech tag to be dropped: {tag:?}");
        }
        assert_eq!(clean_transcript("배열 [0]을 확인해줘"), "배열 [0]을 확인해줘");
    }

    /// Defect caught: sentence collapse deletes natural 2x short replies ("네. 네.") or fails to collapse 3x+ / long loops.
    #[test]
    fn collapses_sentence_loops_at_same_threshold_as_words_and_keeps_short_doubles() {
        assert_eq!(clean_transcript("네. 네."), "네. 네.");
        assert_eq!(clean_transcript("빌드 돌려줘. 빌드 돌려줘."), "빌드 돌려줘. 빌드 돌려줘.");
        assert_eq!(clean_transcript("Check the diff. Check the diff."), "Check the diff. Check the diff.");

        assert_eq!(clean_transcript("네. 네. 네."), "네.");
        assert_eq!(clean_transcript("빌드 돌려줘. 빌드 돌려줘. 빌드 돌려줘."), "빌드 돌려줘.");
        assert_eq!(clean_transcript("A를 고치고. B를 확인해. A를 고치고. B를 확인해."), "A를 고치고. B를 확인해.");
    }

    /// Defect caught: unpunctuated Korean/English word loops survive sentence-only deduplication.
    #[test]
    fn collapses_unpunctuated_word_and_phrase_loops_while_keeping_natural_doubling() {
        assert_eq!(clean_transcript("확인 확인 확인 확인"), "확인");
        assert_eq!(clean_transcript("이거 봐줘 이거 봐줘 이거 봐줘"), "이거 봐줘");
        assert_eq!(clean_transcript("build the voice server build the voice server"), "build the voice server");
        assert_eq!(clean_transcript("빌드 해줘, 빌드 해줘, 빌드 해줘."), "빌드 해줘.");
        assert_eq!(clean_transcript("아주 아주 중요한 변경이야"), "아주 아주 중요한 변경이야");
        assert_eq!(clean_transcript("네 네 알겠어요"), "네 네 알겠어요");
    }

    /// Defect caught: a take made only of the hint's words (a session titled "Whisper 정확도 개선", the user saying
    /// "정확도 개선") was deleted for its text alone.
    #[test]
    fn a_take_of_hint_words_is_kept_and_only_classified_for_the_score_gate() {
        let prompt = Some("개선, 정확도, VoicePipeline, whisper-server, mixdog-voice.");
        for spoken in ["정확도 개선", "정확도 개선. 이거 다시 해봐.", "VoicePipeline whisper-server", "whisper-server, mixdog-voice."] {
            assert_eq!(clean_transcript(spoken), spoken);
        }
        for echo in ["개선, 정확도, VoicePipeline, whisper-server, mixdog-voice.", "whisper-server, mixdog-voice.", "정확도 개선", "mixdog-voice."] {
            assert!(is_phantom_or_prompt_echo(echo, prompt), "{echo:?}");
        }
        assert!(!is_phantom_or_prompt_echo("VoicePipeline 확인해줘", prompt));
        assert!(!is_phantom_or_prompt_echo("정확도 개선. 이거 다시 해봐.", prompt));
    }

    /// Defect caught: the lead sentence's words became echo vocabulary, so a spoken "네." or "Okay." on a take
    /// with some background noise was dropped as a prompt echo.
    #[test]
    fn the_lead_sentence_is_never_echo_vocabulary() {
        let ko = Some("네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요. 김서연, Kubernetes.");
        for spoken in ["네.", "네", "작업을 진행할게요.", "PR 2개"] {
            assert!(!is_phantom_or_prompt_echo(spoken, ko), "{spoken:?}");
        }
        assert!(is_phantom_or_prompt_echo("김서연, Kubernetes.", ko));
        let en = Some("Okay, I'll review 2 PRs by 3 PM and continue with today's work. Kubernetes.");
        assert!(!is_phantom_or_prompt_echo("Okay.", en));
        assert!(is_phantom_or_prompt_echo("Kubernetes.", en));
    }

    /// Defect caught: with the lead sentence kept out of the vocabulary, Whisper reading the whole sentence back on a
    /// near-silent take (a cough past the speech gate) was typed into the composer.
    #[test]
    fn a_read_back_of_the_lead_sentence_is_an_echo() {
        let ko = Some("네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요. 김서연, Kubernetes.");
        for echo in [
            "네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요.",
            "네 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요",
            "오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요.",
        ] {
            assert!(is_phantom_or_prompt_echo(echo, ko), "{echo:?}");
        }
        assert!(!is_phantom_or_prompt_echo("네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요. 빌드도 돌려줘.", ko));
        let en = Some("Okay, I'll review 2 PRs by 3 PM and continue with today's work. Kubernetes.");
        assert!(is_phantom_or_prompt_echo("Okay, I'll review 2 PRs by 3 PM and continue with today's work.", en));
        assert!(!is_phantom_or_prompt_echo("Okay, I'll review it.", en));
        assert!(!is_phantom_or_prompt_echo("네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요.", None));
    }
}
