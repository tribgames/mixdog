//! Recaps: a conversation's rows cut into consecutive stretches, the request that has one stretch written down, and the
//! reply read back. The memory cycle and a compaction make them the same way and share them through [`RecapStore`].

use std::ops::Range;

use futures::future::BoxFuture;
use mixdog_js::token_estimate::estimate_tokens;

const MIN_TOKENS: u64 = 1200;
const MAX_TOKENS: u64 = 3000;
/// How far a stretch may grow to take in one that is under the minimum.
pub(super) const JOINED_MAX_TOKENS: u64 = 3900;
/// A stretch below this has no shorter note: its rows are their own recap.
const MIN_SOURCE_TOKENS: u64 = 30;
/// The source tokens one request holds beside its rules (16,000 for both): a longer message goes out in parts.
pub const PART_TOKENS: u64 = 13_952;
const BEFORE_CHARS: usize = 600;
/// One short sentence, as a request counts them.
const SENTENCE_TOKENS: u64 = 60;
const CATEGORIES: [&str; 8] = ["rule", "constraint", "decision", "fact", "goal", "preference", "task", "issue"];

/// A user or assistant message of a conversation; `id` is its stored item's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecapRow {
    pub id: String,
    pub user: bool,
    pub text: String,
    pub ts_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecapText {
    pub element: String,
    pub category: String,
    pub text: String,
}

/// What stands in for the consecutive rows `first` to `last` (item ids).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recap {
    pub first: String,
    pub last: String,
    pub element: String,
    pub category: String,
    pub text: String,
}

/// Where recaps are kept between compactions. `rows` are always consecutive rows of one conversation, in its order, each a
/// message memory takes (`ingest::should_exclude_ingest_message`): one it never stores keeps the recap over it unstored.
pub trait RecapStore: Send + Sync {
    /// The recaps held that cover consecutive rows of `rows` exactly, in their order.
    fn stored(&self, rows: Vec<RecapRow>) -> BoxFuture<'_, Result<Vec<Recap>, String>>;
    /// Keeps `recaps` of `rows`. One that reaches a row another recap covers already is left out.
    /// They may be stored after it returned.
    fn keep(&self, rows: Vec<RecapRow>, recaps: Vec<Recap>) -> BoxFuture<'_, Result<(), String>>;
}

pub fn tokens(rows: &[RecapRow]) -> u64 {
    rows.iter().map(|row| estimate_tokens(row.text.trim())).sum()
}

/// The stretches of `rows`, which together cover every row in order: one ends before the user's message that finds it long
/// enough, or before the message that would make it too long. A message is never split.
pub fn cut(rows: &[RecapRow]) -> Vec<Range<usize>> {
    let mut stretches: Vec<(Range<usize>, u64)> = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (at, row) in rows.iter().enumerate() {
        let own = tokens(std::slice::from_ref(row));
        if at > start && (size + own > MAX_TOKENS || (row.user && size >= MIN_TOKENS)) {
            stretches.push((start..at, size));
            (start, size) = (at, 0);
        }
        size += own;
    }
    if start < rows.len() {
        stretches.push((start..rows.len(), size));
    }
    for at in (1..stretches.len()).rev() {
        let joined = stretches[at - 1].1 + stretches[at].1;
        if stretches[at].1 < MIN_TOKENS && joined <= JOINED_MAX_TOKENS {
            let (taken, _) = stretches.remove(at);
            stretches[at - 1] = (stretches[at - 1].0.start..taken.end, joined);
        }
    }
    stretches.into_iter().map(|(range, _)| range).collect()
}

fn line(row: &RecapRow) -> String {
    format!("{}: {}", if row.user { "USER" } else { "ASSISTANT" }, row.text.trim())
}

fn lines(rows: &[RecapRow]) -> String {
    rows.iter().filter(|row| !row.text.trim().is_empty()).map(line).collect::<Vec<_>>().join("\n\n")
}

/// The end of the message before `stretch`, where that begins with the user's: a short reply says nothing without it.
fn before(rows: &[RecapRow], stretch: &Range<usize>) -> Option<String> {
    let says = |row: &&RecapRow| !row.text.trim().is_empty();
    if !rows[stretch.clone()].iter().find(says)?.user {
        return None;
    }
    let previous = rows[..stretch.start].iter().rev().find(says)?;
    let text = previous.text.trim();
    match text.char_indices().rev().nth(BEFORE_CHARS - 1) {
        Some((at, _)) if at > 0 => Some(line(&RecapRow { text: format!("… {}", &text[at..]), ..previous.clone() })),
        _ => Some(line(previous)),
    }
}

/// The note's limit: 55% of the source's tokens, in characters. A mixed text counts as the script most of its tokens are in:
/// its note keeps the names and the prose around them alike.
fn limit(rows: &[RecapRow]) -> (u64, u64) {
    let source = rows.iter().map(|row| row.text.trim()).collect::<Vec<_>>().join("\n");
    let (ascii, wide): (String, String) = source.chars().partition(char::is_ascii);
    let weight = |text: &str| {
        let (tokens, chars) = (estimate_tokens(text) as f64, text.chars().count() as f64);
        (tokens, if chars > 0.0 { tokens * tokens / chars } else { 0.0 })
    };
    let ((ascii_tokens, ascii_weight), (wide_tokens, wide_weight)) = (weight(&ascii), weight(&wide));
    let tokens = ascii_tokens + wide_tokens;
    let chars = 0.55 * tokens * tokens / (ascii_weight + wide_weight).max(f64::MIN_POSITIVE);
    ((((chars / 10.0).round() * 10.0) as u64).max(40), ((tokens * 0.55 / SENTENCE_TOKENS as f64).round() as u64).max(1))
}

/// What the recap's writer is sent for `stretch` of `rows`, next to its rules.
pub fn request(rows: &[RecapRow], stretch: &Range<usize>) -> String {
    let own = &rows[stretch.clone()];
    let before = before(rows, stretch).map(|text| format!("Before this stretch (context only, not part of the note):\n{text}\n\n")).unwrap_or_default();
    let (chars, sentences) = limit(own);
    let plural = if sentences == 1 { "" } else { "s" };
    format!(
        "{before}Messages:\n\n{}\n\n(End of the messages. The note takes at most {chars} characters, about {sentences} short sentence{plural}. A list of decisions is written out item by item; a count or a range does not record it.)",
        lines(own)
    )
}

/// One request, and the rows its reply is read against ([`told`]).
pub struct Ask {
    pub request: String,
    pub rows: Vec<RecapRow>,
}

/// The requests that have `stretch` of `rows` written down, their notes put together by [`joined`]: one, but for a message
/// that no request holds, which is told part by part.
pub fn asks(rows: &[RecapRow], stretch: &Range<usize>) -> Vec<Ask> {
    let own = &rows[stretch.clone()];
    let long = own.iter().find(|row| tokens(std::slice::from_ref(row)) > PART_TOKENS);
    let Some(long) = long else { return vec![Ask { request: request(rows, stretch), rows: own.to_vec() }] };
    let mut before = rows[..stretch.start].to_vec();
    parts(&long.text)
        .into_iter()
        .map(|text| {
            let part = RecapRow { text: text.to_owned(), ..long.clone() };
            let mut shown = std::mem::take(&mut before);
            shown.push(part.clone());
            Ask { request: request(&shown, &(shown.len() - 1..shown.len())), rows: vec![part] }
        })
        .collect()
}

/// `text` in parts a request holds, each ending with a line where one ends in its second half.
fn parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    loop {
        let whole = estimate_tokens(rest);
        if whole <= PART_TOKENS {
            parts.push(rest);
            return parts;
        }
        let mut end = rest.floor_char_boundary((rest.len() as u64 * PART_TOKENS / whole) as usize);
        // The scripts of a text do not lie evenly in it.
        while estimate_tokens(&rest[..end]) > PART_TOKENS {
            end = rest.floor_char_boundary(end / 10 * 9);
        }
        let end = rest[..end].rfind('\n').filter(|line| *line > end / 2).unwrap_or(end);
        parts.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
}

/// The one recap the notes of a stretch's parts make, in their order.
pub fn joined(notes: Vec<RecapText>) -> Option<RecapText> {
    notes.into_iter().reduce(|whole, part| RecapText { text: format!("{}\n{}", whole.text, part.text), ..whole })
}

/// The key a recap without its own is found by: the first line of its text.
fn key_of<'a>(mut lines: impl Iterator<Item = &'a str>) -> String {
    let first = lines.find_map(|line| Some(line.trim()).filter(|line| !line.is_empty())).unwrap_or_default();
    first.replace('|', " ").chars().take(80).collect()
}

/// The reply to a request of `source` tokens read: `element|category`, then the note. A model may put that line second or leave
/// it out; without it a note is one from a fifth of its source or a sentence on, as a refusal would stand for what was said.
/// `None` when there is no note.
fn parse(reply: &str, source: u64) -> Option<RecapText> {
    let mut told: Vec<&str> = reply
        .lines()
        .map(str::trim)
        .map(|line| ["- ", "* ", "• "].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line).trim_start())
        .filter(|line| !line.is_empty() && !line.starts_with("```"))
        .collect();
    let known = |category: &str| CATEGORIES.contains(&category.to_lowercase().as_str());
    let second = |line: &&str| line.split_once('|').is_some_and(|(element, category)| !element.trim().is_empty() && known(category.trim()));
    let head = if told.first()?.contains('|') { Some(told.remove(0)) } else { told.get(1).is_some_and(second).then(|| told.remove(1)) };
    let mut parts = head.unwrap_or_default().splitn(3, '|').map(str::trim);
    let (element, category) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    // A note begun on the first line is still the note.
    let text = parts.next().filter(|text| !text.is_empty()).into_iter().chain(told).collect::<Vec<_>>().join("\n");
    let unread = if head.is_some() { element.is_empty() } else { estimate_tokens(&text) * 5 < source.min(SENTENCE_TOKENS * 5) };
    if unread || text.is_empty() {
        return None;
    }
    // The request's own word for the key, copied, is none.
    let element = if head.is_none() || element.eq_ignore_ascii_case("element") { key_of(text.lines()) } else { element.to_owned() };
    let category = if known(category) { category.to_lowercase() } else { "fact".to_owned() };
    Some(RecapText { element, category, text })
}

/// `rows` as their own recap, for a stretch too short to be told shorter.
pub fn verbatim(rows: &[RecapRow]) -> RecapText {
    RecapText { element: key_of(rows.iter().flat_map(|row| row.text.lines())), category: "fact".to_owned(), text: lines(rows) }
}

/// Nothing shorter can be written of `rows`: no request is made for them.
pub fn too_short(rows: &[RecapRow]) -> bool {
    tokens(rows) < MIN_SOURCE_TOKENS
}

/// The recap of `rows` a reply gives: its note, or the rows themselves where those are short and the note is no shorter.
/// `None` for a reply that cannot be read, or is no shorter than a whole stretch.
pub fn told(rows: &[RecapRow], reply: &str) -> Option<RecapText> {
    let source = tokens(rows);
    let read = parse(reply, source)?;
    if estimate_tokens(&read.text) < source { Some(read) } else { (source < MIN_TOKENS).then(|| verbatim(rows)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(user: bool, text: impl Into<String>) -> RecapRow {
        RecapRow { id: String::new(), user, text: text.into(), ts_ms: 0 }
    }

    /// `tokens` tokens of English.
    fn words(tokens: usize) -> String {
        "two one ".repeat(tokens / 2)
    }

    #[test]
    fn stretches_cover_every_row_and_end_at_the_users_messages() {
        let rows: Vec<RecapRow> = (0..40).map(|at| row(at % 2 == 0, words(200))).collect();
        let stretches = cut(&rows);
        assert_eq!(stretches.iter().cloned().flatten().collect::<Vec<_>>(), (0..40).collect::<Vec<_>>());
        assert!(stretches.iter().all(|stretch| rows[stretch.start].user && (MIN_TOKENS..=JOINED_MAX_TOKENS).contains(&tokens(&rows[stretch.clone()]))));
        assert!(cut(&[]).is_empty());
    }

    #[test]
    fn short_messages_make_one_stretch_and_a_short_rest_joins_the_one_before() {
        let short: Vec<RecapRow> = (0..60).map(|at| row(at % 2 == 0, "네, 그렇게 해줘")).collect();
        assert_eq!(cut(&short), [0..60]);
        let rows = [row(true, words(100)), row(false, words(1500)), row(true, words(20)), row(false, words(100))];
        assert_eq!(cut(&rows), [0..4]);
    }

    #[test]
    fn a_huge_message_stands_alone_and_keeps_its_question_before_it() {
        let rows = [row(true, words(700)), row(false, words(700)), row(true, words(50)), row(false, words(50_000)), row(true, words(1300))];
        // The question before the huge answer is short: it joins the stretch before it, which so ends in the user's message.
        assert_eq!(cut(&rows), [0..3, 3..4, 4..5]);
        assert!(!request(&rows, &(3..4)).contains("Before this stretch"));
        assert!(request(&rows, &(4..5)).starts_with("Before this stretch (context only, not part of the note):\nASSISTANT: … "));
    }

    #[test]
    fn a_message_no_request_holds_is_asked_for_in_parts_and_told_once() {
        for text in [words(50_000), "가나 다라\n".repeat(20_000), format!("{}{}", words(20_000), "가".repeat(30_000))] {
            let rows = [row(false, "May I?"), row(true, text.clone())];
            let asks = asks(&rows, &(1..2));
            assert!(asks.len() > 1 && asks.iter().all(|ask| tokens(&ask.rows) <= PART_TOKENS && estimate_tokens(&ask.request) <= PART_TOKENS + 200));
            let flat = |text: &str| text.split_whitespace().collect::<String>();
            assert_eq!(asks.iter().map(|ask| flat(&ask.rows[0].text)).collect::<String>(), flat(&text));
            assert_eq!(asks.iter().filter(|ask| ask.request.starts_with("Before this stretch")).count(), 1);
        }
        let note = |element: &str, text: &str| RecapText { element: element.into(), category: "task".into(), text: text.into() };
        assert_eq!(joined(vec![note("a", "one."), note("b", "two.")]), Some(note("a", "one.\ntwo.")));
        assert_eq!(asks(&[row(true, words(3000))], &(0..1)).len(), 1);
    }

    #[test]
    fn a_request_shows_what_a_reply_answers_and_its_own_messages_only() {
        let rows = [row(false, "푸시할까요?"), row(false, " "), row(true, "응"), row(false, "푸시했습니다.")];
        assert_eq!(
            request(&rows, &(2..4)),
            "Before this stretch (context only, not part of the note):\nASSISTANT: 푸시할까요?\n\nMessages:\n\nUSER: 응\n\nASSISTANT: 푸시했습니다.\n\n(End of the messages. The note takes at most 40 characters, about 1 short sentence. A list of decisions is written out item by item; a count or a range does not record it.)"
        );
        assert!(request(&rows, &(0..4)).starts_with("Messages:\n\nASSISTANT: 푸시할까요?"));
    }

    #[test]
    fn the_limit_is_the_same_share_of_a_korean_and_an_english_source() {
        assert_eq!(limit(&[row(true, "가".repeat(1000))]), (550, 14));
        assert_eq!(limit(&[row(true, words(1000))]).0, 2200);
    }

    #[test]
    fn a_reply_is_read_and_one_without_a_note_is_not() {
        let read = parse("```\nrelease 1.5.11|Decision\n- 사용자가 배포를 허락했다.\nA|B stays.\n```", 1000).unwrap();
        assert_eq!(
            (read.element.as_str(), read.category.as_str(), read.text.as_str()),
            ("release 1.5.11", "decision", "사용자가 배포를 허락했다.\nA|B stays.")
        );
        assert_eq!(parse("a key|task|the note", 1000).unwrap().text, "the note");
        assert_eq!(parse("a key|chore\nthe note", 1000).unwrap().category, "fact");
        assert_eq!(parse("element|task\nthe note", 1000).unwrap(), RecapText { element: "the note".into(), category: "task".into(), text: "the note".into() });
        for unread in ["", "key|task", "|task\nnote", "I cannot help with that.\nSorry."] {
            assert_eq!(parse(unread, 1000), None, "{unread:?}");
        }
    }

    #[test]
    fn a_note_without_its_first_line_is_read_when_it_is_long_enough_for_its_source() {
        let shared = "작업 19-1 공유를 읽고 도구 없이 두 문장 이내로 답해 달라고 했어.";
        let many = (3..60).map(|at| format!("실사 모드 테스트 {at}개 간헐 실패, 표 주임이 재현 절차를 적기로 했어.")).collect::<Vec<_>>().join("\n");
        let prose = "컷오버 예정일은 11월 14일이며 피킹 API 타임아웃은 4500ms로 정했어.\n현장 메모의 사용자 영향은 확인하지 못했어.";
        let lists = "문서 구버전 재작성 의견(담당:쪽): 대시보드 집계 윤 대리 31, 국 팀장 58; 반품 처리 윤 대리 47·36.\n로그의 재시도 흔적(회수, 사용자 영향 미확인): PDA 동기화 50·3·40.";
        let counts =
            "재시도 로그는 출고 검증 51·3, 재고 조정 이력 4회였고, 모두 사용자 영향은 확인하지 못했어.\n간헐적 테스트 실패: 실사 모드 14·15개(표 주임).";
        for note in [prose.to_owned(), format!("{shared}\n{many}"), format!("{shared}\n{lists}"), format!("{shared}\n{counts}")] {
            // However long the source: repetitive messages have a short note.
            let read = parse(&note, 3_900).unwrap();
            assert_eq!((read.category.as_str(), &read.text), ("fact", &note));
            assert!(note.starts_with(&read.element) && !read.element.is_empty());
        }
        let size = estimate_tokens(shared);
        assert!(size < SENTENCE_TOKENS);
        assert!(parse(shared, size * 5).is_some() && parse(shared, size * 5 + 1).is_none());
        let of = |element: &str| RecapText { element: element.into(), category: "task".into(), text: format!("{shared}\n{many}") };
        assert_eq!(parse(&format!("{shared}\nelement|task\n{many}"), 1000), Some(of(shared)));
        assert_eq!(parse(&format!("{shared}\nPDA 예산|Task\n{many}"), 1000), Some(of("PDA 예산")));
        let rows = [row(true, words(1000))];
        assert_eq!(told(&rows, "I'm sorry, but I cannot help with summarizing this conversation."), None);
    }

    #[test]
    fn rows_a_note_does_not_shorten_are_their_own_recap() {
        let rows = [row(true, "Shall we?"), row(false, "Yes.")];
        assert!(too_short(&rows));
        let told = told(&rows, &format!("key|task\n{}", words(50))).unwrap();
        assert_eq!((told.element.as_str(), told.text.as_str()), ("Shall we?", "USER: Shall we?\n\nASSISTANT: Yes."));
        let stretch = [row(true, words(2_000))];
        assert_eq!(super::told(&stretch, &format!("key|task\n{}", words(2_000))), None, "a stretch is told shorter or not at all");
    }
}
