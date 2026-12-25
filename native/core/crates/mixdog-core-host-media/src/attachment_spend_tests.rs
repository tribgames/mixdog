//! What a conversation of captures costs, in input tokens at the full price: the rule for taking old images out against the
//! one before it, which kept images within a quarter of the window and took them down to an eighth when they passed it.
//! Past a hundred images the conversation was compacted, its text with them.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::boundary::model_window_trigger_cap;
use mixdog_agent::compact::estimate::{IMAGE_TOKEN_ALLOWANCE, MediaMeter, MessageMeter, PartMeter};
use mixdog_agent::compact::fresh::AttachmentSeam;
use mixdog_agent::compact::triggers::{ToolMediaMeter, should_compact_for_request_media};
use mixdog_agent::message::{AgentMessage, ToolKind};
use mixdog_core_api::domain::provider::{Content, ContentPart, ImageSource};
use mixdog_protocol::ProviderId;

use super::attachment_reference::{AttachmentFiles, InvalidReference, OriginalFile, ReferencedMedia, StoredFile};
use super::media::{AttachmentFacts, StoredFacts};

const READ: f64 = 0.1;
/// A cache of five minutes, and one of an hour.
const WRITE: f64 = 1.25;
const WRITE_1H: f64 = 2.0;
/// The system prompt and tools ahead of every conversation, and what a compaction's summary is billed for its output.
const SURFACE: u64 = 15_000;
const SUMMARY: f64 = 4_000.0 * 5.0;

struct Store;
#[async_trait]
impl AttachmentFiles for Store {
    async fn store_inline(&self, _: &str, _: &str, _: &str) -> Option<StoredFile> {
        Some(StoredFile { reference: "ab".repeat(32), size_bytes: 150_000 })
    }
    async fn named_file(&self, reference: &str, _: &str, _: &str, _: Option<&OriginalFile>) -> Result<String, ()> {
        Ok(format!("C:/Users/someone/.mixdog/data/attachments/named/{reference}/image.png"))
    }
    fn blob_path(&self, reference: &str) -> Result<String, InvalidReference> {
        Ok(reference.to_owned())
    }
}
#[async_trait]
impl AttachmentFacts for Store {
    async fn facts(&self, _: &str) -> Option<StoredFacts> {
        None
    }
}

/// A link stands for a text of as many tokens as it says: its price needs no words.
struct Prices;
impl MediaMeter for Prices {
    fn part(&self, part: &ContentPart) -> PartMeter {
        match part {
            ContentPart::Text(text, _) => PartMeter { text: text.clone(), tokens: 0 },
            ContentPart::Image(ImageSource::Url(tokens)) => PartMeter { text: String::new(), tokens: tokens.parse().expect("a count") },
            _ => PartMeter { text: String::new(), tokens: IMAGE_TOKEN_ALLOWANCE },
        }
    }
}
impl ToolMediaMeter for Prices {
    fn bytes(&self, content: &Content, native_pdf: bool) -> u64 {
        self.count(content, native_pdf) * 200_000
    }
    fn count(&self, content: &Content, _: bool) -> u64 {
        let Content::Parts(parts) = content else { return 0 };
        parts.iter().filter(|part| matches!(part, ContentPart::Image(ImageSource::Base64 { .. }))).count() as u64
    }
}

fn text(tokens: u64) -> ContentPart {
    ContentPart::Image(ImageSource::Url(tokens.to_string()))
}

fn capture() -> ContentPart {
    ContentPart::Image(ImageSource::Base64 { data: "QUJD".into(), mime_type: "image/png".into(), width: None, height: None })
}

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    Old,
    /// The old rule, had its compaction of a hundred images left the text alone.
    OldForImages,
    New,
}

/// A conversation of captures: `turns` prompts, each followed by `captures` captures one after another, over `tokens` of
/// text: `first` tenths of it at the start, the rest evenly.
#[derive(Clone, Copy, Debug)]
struct Case {
    window: u64,
    tokens: u64,
    first: u64,
    turns: u64,
    captures: u64,
    /// The person is away past the cache's lifetime once in this many turns.
    gap: Option<u64>,
    write: f64,
}

const CASE: Case = Case { window: 200_000, tokens: 20_000, first: 0, turns: 30, captures: 3, gap: None, write: WRITE };

struct Spend {
    rule: Rule,
    window: u64,
    write: f64,
    seam: ReferencedMedia,
    messages: Vec<AgentMessage>,
    /// The messages the provider holds of the last request; `None` when it holds nothing.
    cached: Option<usize>,
    cost: f64,
    rebuilds: usize,
    compactions: usize,
    /// Those of them a hundred images made.
    for_images: usize,
}

impl Spend {
    fn new(rule: Rule, window: u64, write: f64) -> Self {
        Self { rule, window, write, seam: Self::seam(), messages: Vec::new(), cached: None, cost: 0.0, rebuilds: 0, compactions: 0, for_images: 0 }
    }

    fn seam() -> ReferencedMedia {
        ReferencedMedia::new(Arc::new(Store), Arc::new(Store), Arc::new(Prices))
    }

    fn tokens(messages: &[AgentMessage]) -> u64 {
        MessageMeter { media: &Prices, replay_owner: &ProviderId::from("") }.messages(messages)
    }

    fn images(messages: &[AgentMessage]) -> u64 {
        messages.iter().map(|m| Prices.count(&m.message.content, true)).sum()
    }

    async fn taken_out(&self) -> Vec<AgentMessage> {
        if self.rule == Rule::New {
            return self.seam.preflight(&self.messages, self.window, true).await.map_or_else(|| self.messages.clone(), |preflight| preflight.messages);
        }
        let mut next = self.messages.clone();
        let budget = self.window / 4;
        let carriers: Vec<usize> = (0..next.len()).filter(|index| self.seam.has_referencable_media(&next[*index])).collect();
        let mut inline = carriers.len() as u64 * IMAGE_TOKEN_ALLOWANCE;
        if inline > budget {
            for index in &carriers[..carriers.len() - 1] {
                if inline <= budget / 2 {
                    break;
                }
                next[*index] = self.seam.reference_media(&next[*index]).await;
                inline -= IMAGE_TOKEN_ALLOWANCE;
            }
        }
        next
    }

    fn charge(&mut self) {
        let (read, written) = match self.cached {
            Some(cached) => (SURFACE + Self::tokens(&self.messages[..cached]), Self::tokens(&self.messages[cached..])),
            None => (0, SURFACE + Self::tokens(&self.messages)),
        };
        self.cost += read as f64 * READ + written as f64 * self.write;
    }

    /// One model request over the conversation so far, compacted first when it is full, and its reply.
    async fn request(&mut self) {
        let next = self.taken_out().await;
        if let Some(cached) = &mut self.cached {
            let same = next.iter().zip(&self.messages[..*cached]).take_while(|(after, before)| after == before).count();
            self.rebuilds += usize::from(same < *cached);
            *cached = same;
        }
        self.messages = next;
        let tokens = Self::tokens(&self.messages);
        let full = SURFACE + tokens >= model_window_trigger_cap(self.window);
        let for_images = should_compact_for_request_media(&self.messages, true, &Prices);
        if full || for_images {
            self.charge();
            self.cost += SUMMARY;
            self.compactions += 1;
            self.for_images += usize::from(for_images);
            // The summary beside what is kept of the text, within the target.
            let text_left = tokens - Self::images(&self.messages) * IMAGE_TOKEN_ALLOWANCE + 4_000;
            let target = (self.window * 15 / 100).saturating_sub(SURFACE);
            let left = if self.rule == Rule::OldForImages && !full { text_left } else { text_left.min(target) };
            self.messages = vec![AgentMessage::user_content(Content::Parts(vec![text(left)]))];
            self.cached = Some(0);
        }
        self.charge();
        self.cached = Some(self.messages.len());
        self.messages.push(AgentMessage::assistant("", Vec::new()));
    }

    /// The person was away until the provider let the cache run out, which the next turn knows.
    fn gap(&mut self) {
        self.cached = None;
        self.seam = Self::seam().with_lapsed_cache(true);
    }

    fn prompt(&mut self, tokens: u64) {
        self.messages.push(AgentMessage::user_content(Content::Parts(vec![text(tokens)])));
    }

    fn result(&mut self, tokens: u64) {
        self.messages.push(AgentMessage::tool_result("c", Content::Parts(vec![text(tokens), capture()]), ToolKind::Normal));
    }
}

async fn conversation(rule: Rule, case: Case) -> Spend {
    let mut spend = Spend::new(rule, case.window, case.write);
    let first = case.tokens * case.first / 10;
    spend.prompt(first);
    let each = (case.tokens - first) / (case.turns * (case.captures + 1));
    for turn in 0..case.turns {
        if turn > 0 && case.gap.is_some_and(|gap| turn % gap == 0) {
            spend.gap();
        }
        spend.prompt(each);
        spend.request().await;
        for _ in 0..case.captures {
            spend.result(each);
            spend.request().await;
        }
    }
    spend
}

/// An audited conversation: `images` captures and the text between them come to `behind` tokens where the old rule rewrote
/// them, and it goes on for `more` captures.
async fn audited(rule: Rule, window: u64, images: u64, behind: u64, more: u64) -> Spend {
    let mut spend = Spend::new(rule, window, WRITE);
    let each = behind / images - IMAGE_TOKEN_ALLOWANCE;
    spend.prompt(100);
    for _ in 0..images + more {
        spend.result(each);
        spend.request().await;
    }
    spend
}

/// What the new rule costs more than the old one, as a share.
fn compared(name: &str, old: &Spend, new: &Spend) -> f64 {
    let share = new.cost / old.cost - 1.0;
    println!(
        "{name}: {:.0}k -> {:.0}k ({:+.1}%), rebuilds {} -> {}, compactions {} -> {}",
        old.cost / 1000.0,
        new.cost / 1000.0,
        share * 100.0,
        old.rebuilds,
        new.rebuilds,
        old.compactions,
        new.compactions
    );
    share
}

/// The conversations where keeping every image, taking them out early, or leaving them in after a pause loses most.
#[tokio::test]
async fn a_conversation_of_captures_costs_no_more_than_under_the_old_rule() {
    let cases = [
        (Case { captures: 1, ..CASE }, 0.01),
        (CASE, -0.05),
        (Case { window: 1_000_000, ..CASE }, -0.2),
        (Case { window: 1_000_000, tokens: 300_000, ..CASE }, 0.01),
        (Case { captures: 1, gap: Some(5), ..CASE }, -0.1),
        (Case { gap: Some(5), write: WRITE_1H, ..CASE }, -0.2),
        (Case { tokens: 300_000, gap: Some(15), ..CASE }, 0.01),
    ];
    for (case, most) in cases {
        let share = compared(&format!("{case:?}"), &conversation(Rule::Old, case).await, &conversation(Rule::New, case).await);
        assert!(share < most, "{case:?}: {share}");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "the whole table, for a change of the rule: run with --run-ignored"]
async fn the_spend_table() {
    let mut cases = Vec::new();
    for (gap, write) in [(None, WRITE), (Some(5), WRITE), (Some(15), WRITE), (Some(5), WRITE_1H), (Some(15), WRITE_1H)] {
        for window in [200_000, 1_000_000] {
            for tokens in [20_000, 300_000] {
                for (first, turns) in [(0, 30), (0, 90), (9, 30), (9, 90)] {
                    cases.extend([1, 2, 3].map(|captures| Case { window, tokens, first, turns, captures, gap, write }));
                }
            }
        }
    }
    let runs: Vec<_> = cases
        .into_iter()
        .map(|case| {
            let run =
                async move { (case, conversation(Rule::Old, case).await, conversation(Rule::OldForImages, case).await, conversation(Rule::New, case).await) };
            tokio::spawn(run)
        })
        .collect();
    for run in runs {
        let (case, old, old_for_images, new) = run.await.expect("the case ran");
        let share = compared(&format!("{case:?}"), &old, &new);
        // Only where a hundred images had the text summarized does the old rule cost less: for its text, not its images.
        if share >= 0.01 {
            assert!(old.for_images > 0, "{case:?}: {share}");
            let of_images = compared("  its text kept", &old_for_images, &new);
            assert!(of_images < 0.01, "{case:?}: {of_images}");
        }
    }
}

/// 38, 37 and 16 captures became text in front of 409k, 400k and 115k cached tokens.
#[tokio::test]
async fn the_audited_conversations_are_not_rewritten() {
    for (window, images, behind) in [(480_000, 77, 409_000), (480_000, 77, 400_000), (200_000, 32, 115_000)] {
        for more in [2, images / 4] {
            let old = audited(Rule::Old, window, images, behind, more).await;
            let new = audited(Rule::New, window, images, behind, more).await;
            let share = compared(&format!("audited {behind} behind, {more} more"), &old, &new);
            assert_eq!((old.rebuilds, new.rebuilds), (1, 0));
            assert!(share < -0.1, "{share}");
        }
    }
}
