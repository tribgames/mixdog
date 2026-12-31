//! How much a compaction keeps of each part: the one place its sizes are set.

/// The parts of a compacted conversation, in the provider's tokens. The request in progress, what nothing has read yet and
/// the newest tool step ([`NEWEST_STEP_MAX_TOKENS`]) stand outside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactSizes {
    /// The user's earlier messages, in their own words.
    pub user_words: u64,
    /// The written summary.
    pub summary: u64,
    /// Older tool steps and notices, quoted, and what the summary does not cover.
    pub recent_work: u64,
    /// The files edited last, as they are on disk: each an equal share.
    pub files: u64,
    /// The text of the skills loaded last.
    pub skills: u64,
}

impl CompactSizes {
    pub const MAIN: Self = Self { user_words: 8_000, summary: 6_000, recent_work: 9_000, files: 3_000, skills: 10_000 };
    pub const AGENT: Self = Self { user_words: 2_000, summary: 4_000, recent_work: 4_500, files: 3_000, skills: 5_000 };

    pub fn of(agent_owner: bool) -> Self {
        if agent_owner { Self::AGENT } else { Self::MAIN }
    }
}

impl Default for CompactSizes {
    fn default() -> Self {
        Self::MAIN
    }
}

/// The index of what is left out. It has this size in every window: it alone leads back to the files not restored.
pub const INDEX_MAX_TOKENS: u64 = 350;
/// The most the newest tool step takes before its largest results go to the archive.
pub const NEWEST_STEP_MAX_TOKENS: u64 = 22_500;
/// What the tool history takes where no summary stands in for the rest.
pub const WITHOUT_SUMMARY_MAX_TOKENS: u64 = 15_000;
/// A quoted result, and the arguments of a quoted call: whole up to this, else its start and end (UTF-16 units).
pub const QUOTE_MAX_CHARS: usize = 2_000;
pub const QUOTE_HEAD_CHARS: usize = 1_200;
pub const QUOTE_TAIL_CHARS: usize = 700;
/// The question kept before a terse answer; what it asks stands at its end.
pub const QUESTION_MAX_CHARS: usize = 400;
pub const QUESTION_HEAD_CHARS: usize = 100;
pub const QUESTION_TAIL_CHARS: usize = 270;

/// The window from which on every part has its full size; a smaller one takes its share of it.
const FULL_SIZE_WINDOW: f64 = 200_000.0;

/// `tokens` of the provider in a window of `context_window`, in estimated tokens.
pub fn in_window(tokens: u64, context_window: u64, token_calibration: f64) -> u64 {
    estimated((tokens as f64 * (context_window as f64 / FULL_SIZE_WINDOW).min(1.0)) as u64, token_calibration)
}

/// `tokens` of the provider in estimated tokens.
pub fn estimated(tokens: u64, token_calibration: f64) -> u64 {
    let calibration = if token_calibration > 0.0 { token_calibration } else { 1.0 };
    (tokens as f64 / calibration) as u64
}
