//! The published vocabulary of a model: text counted with it is the model's own count of that text, made without a request.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use mixdog_rt::CancellationToken;
use mixdog_rt::CpuBulk;
use mixdog_rt::LaneToken;
use sha2::Digest;
use sha2::Sha256;

use crate::input_count::Coming;
use crate::input_count::CountWatch;
use crate::input_count::Kept;
use crate::input_count::Queue;

/// The vocabulary OpenAI publishes for the GPT-4o, GPT-4.1, GPT-4.5, GPT-5 and o-series models.
const O200K: &str = "o200k_base";
/// Texts whose counts are kept, oldest dropped first: several long conversations of messages.
const KEPT_TEXTS: usize = 8192;

/// The published vocabulary `model` reads text with on `provider`: OpenAI's own routes alone (a compatible gateway may
/// serve another model under the name), and the model families OpenAI names a vocabulary for. None for any other model:
/// its text stays an estimate.
pub fn vocabulary(provider: &str, model: &str) -> Option<&'static str> {
    if !matches!(provider, "openai" | "openai-oauth") {
        return None;
    }
    let model = model.to_ascii_lowercase();
    // The family's name, then the end or a separator: `o10` is not an `o1`.
    let of = |family: &str| model.strip_prefix(family).is_some_and(|rest| !rest.starts_with(|next: char| next.is_alphanumeric()));
    ["gpt-4o", "chatgpt-4o", "gpt-4.1", "gpt-4.5", "gpt-5", "o1", "o3", "o4"].into_iter().any(of).then_some(O200K)
}

/// The tokens of `text` in `vocabulary` (one [`vocabulary`] returned). Text alone: no message framing, no rendering of a
/// tool definition, no image.
pub fn count(vocabulary: &str, text: &str) -> u64 {
    tiktoken::get_encoding(vocabulary).map_or(0, |encoding| encoding.count(text) as u64)
}

type Key = [u8; 32];

fn key(vocabulary: &str, text: &str) -> Key {
    let mut hash = Sha256::new();
    hash.update(vocabulary.as_bytes());
    hash.update([0]);
    hash.update(text.as_bytes());
    hash.finalize().into()
}

struct Counted {
    counts: Kept<Key, u64>,
    /// A job is counting, and takes the queued batches after its own.
    counting: bool,
    queue: Queue<Batch>,
}

/// The texts one read found uncounted.
struct Batch {
    vocabulary: &'static str,
    missing: Vec<(Key, String)>,
    _coming: Coming,
}

/// The counts of texts, kept by content and made on the bulk CPU lane: a reader gets what is known and never counts, and what
/// it misses shows at a later read.
pub struct TextCounts {
    lane: CpuBulk,
    watch: Arc<CountWatch>,
    state: Mutex<Counted>,
}

impl TextCounts {
    pub fn new(lane: CpuBulk, watch: Arc<CountWatch>) -> Arc<Self> {
        Arc::new(Self { lane, watch, state: Mutex::new(Counted { counts: Kept::new(KEPT_TEXTS), counting: false, queue: Queue::default() }) })
    }

    fn state(&self) -> MutexGuard<'_, Counted> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One reading of texts in `vocabulary` (one [`vocabulary`] returned).
    pub fn read(self: &Arc<Self>, vocabulary: &'static str) -> TextRead {
        TextRead { counts: Arc::clone(self), vocabulary, missing: Mutex::default() }
    }
}

/// The texts one reader asks for: [`Self::count_missing`] has the unknown ones counted behind it.
pub struct TextRead {
    counts: Arc<TextCounts>,
    vocabulary: &'static str,
    missing: Mutex<Vec<(Key, String)>>,
}

impl TextRead {
    /// The tokens of `text`, `None` while they are not known.
    pub fn count(&self, text: &str) -> Option<u64> {
        let key = key(self.vocabulary, text);
        let known = self.counts.state().counts.get(&key).copied();
        if known.is_none() {
            self.missing.lock().unwrap_or_else(PoisonError::into_inner).push((key, text.to_owned()));
        }
        known
    }

    /// Has what this read of `session` missed counted, after what is counted now. False when it missed nothing.
    pub fn count_missing(self, session: &str) -> bool {
        let missing = self.missing.into_inner().unwrap_or_else(PoisonError::into_inner);
        if missing.is_empty() {
            return false;
        }
        let batch = Batch { vocabulary: self.vocabulary, missing, _coming: self.counts.watch.begin(session) };
        {
            let mut state = self.counts.state();
            state.queue.put(session, batch);
            if std::mem::replace(&mut state.counting, true) {
                return true;
            }
        }
        let mut run = Run { counts: self.counts.clone(), over: false };
        let job = self.counts.lane.submit(&CancellationToken::new(), move |_| {
            while let Some(batch) = run.next() {
                for (key, text) in batch.missing {
                    let known = run.counts.state().counts.get(&key).is_some();
                    if !known {
                        let tokens = count(batch.vocabulary, &text);
                        run.counts.state().counts.keep(key, tokens);
                    }
                }
            }
        });
        drop(job);
        true
    }
}

/// The one run of the queued batches.
struct Run {
    counts: Arc<TextCounts>,
    over: bool,
}

impl Run {
    /// The next batch. Without one the run is over, and the next read that misses a text starts another.
    fn next(&mut self) -> Option<Batch> {
        let mut state = self.counts.state();
        let next = state.queue.next(|_| true);
        if next.is_none() {
            state.counting = false;
            self.over = true;
        }
        next
    }
}

impl Drop for Run {
    /// A lane that refused or dropped the job, or a job that failed, gives up what waits: a later read asks again.
    fn drop(&mut self) {
        if !self.over {
            let mut state = self.counts.state();
            state.counting = false;
            state.queue = Queue::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpt_model_on_an_openai_route_counts_with_the_published_vocabulary_and_no_other_model_does() {
        for model in ["gpt-5.2-codex", "gpt-5", "GPT-4o-mini", "gpt-4.1", "o3", "o4-mini"] {
            assert_eq!(vocabulary("openai-oauth", model), Some("o200k_base"), "{model}");
            assert_eq!(vocabulary("openai", model), Some("o200k_base"), "{model}");
        }
        // a vocabulary nobody published, another vendor's model, and a GPT name served by another origin
        assert_eq!(vocabulary("openai", "gpt-6"), None);
        assert_eq!(vocabulary("openai", "gpt-50"), None);
        assert_eq!(vocabulary("openai", "o10"), None);
        assert_eq!(vocabulary("anthropic", "claude-haiku-5-5"), None);
        assert_eq!(vocabulary("openrouter", "gpt-5"), None);
        // OpenAI's tokenizer page: "hello world" is two tokens, and the count is not a length
        assert_eq!(count("o200k_base", "hello world"), 2);
        assert_eq!(count("o200k_base", ""), 0);
    }

    #[tokio::test]
    async fn a_text_is_counted_behind_its_first_reader_and_only_once() {
        let counts = TextCounts::new(mixdog_rt::testing::tokens().cpu_bulk, CountWatch::new());
        let read = counts.read(O200K);
        assert_eq!(read.count("hello world"), None);
        assert!(read.count_missing("s"));
        while counts.state().counting {
            tokio::task::yield_now().await;
        }
        let read = counts.read(O200K);
        assert_eq!((read.count("hello world"), read.count("hello")), (Some(2), None));
        let missing: Vec<String> = read.missing.lock().unwrap().iter().map(|(_, text)| text.clone()).collect();
        assert_eq!(missing, ["hello"], "only the text not seen before is counted");
    }

    /// What a session misses while another one's texts are counted waits for them, the newest read of each session.
    #[tokio::test]
    async fn a_session_read_behind_anothers_run_is_counted_after_it() {
        let watch = CountWatch::new();
        let counts = TextCounts::new(mixdog_rt::testing::tokens().cpu_bulk, watch.clone());
        let missed = |session: &str, text: &str| {
            let read = counts.read(O200K);
            read.count(text);
            read.count_missing(session)
        };
        counts.state().counting = true;
        assert!(missed("a", "replaced") && missed("a", "hello world") && missed("b", "hello"));
        assert!(watch.counting("a") && watch.counting("b"), "neither is dropped");
        // The run under way takes them.
        let mut run = Run { counts: counts.clone(), over: false };
        let taken: Vec<String> = std::iter::from_fn(|| run.next()).map(|batch| batch.missing[0].1.clone()).collect();
        assert_eq!(taken, ["hello world", "hello"]);
        watch.settled("a").await;
        assert!(!watch.counting("b") && !counts.state().counting);

        assert!(missed("a", "hello world"));
        watch.settled("a").await;
        assert_eq!(counts.read(O200K).count("hello world"), Some(2));
        assert!(!missed("a", "hello world"), "nothing is left to come");
    }
}
