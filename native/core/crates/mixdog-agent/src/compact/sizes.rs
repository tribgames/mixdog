//! How much a compaction keeps of each part: the one place its sizes are set.

/// The restored parts of a compacted conversation, in the provider's tokens; the rest of it is sized by [`Shares`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactSizes {
    /// The files edited last, as they are on disk: each an equal share.
    pub files: u64,
    /// The text of the skills loaded last.
    pub skills: u64,
}

impl CompactSizes {
    pub const MAIN: Self = Self { files: 3_000, skills: 10_000 };
    pub const AGENT: Self = Self { files: 3_000, skills: 5_000 };

    pub fn of(agent_owner: bool) -> Self {
        if agent_owner { Self::AGENT } else { Self::MAIN }
    }
}

impl Default for CompactSizes {
    fn default() -> Self {
        Self::MAIN
    }
}

/// The parts of the work itself, in estimated tokens. The request in progress and the rules in force stand outside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shares {
    /// The most the recaps take before the oldest are merged into the running summary in the background.
    pub recaps: u64,
    /// What they and the history may take above their shares in a compaction someone waits for, before it merges itself.
    pub spare: u64,
    /// What the running summary is asked to take.
    pub history: u64,
    /// What it is asked to take where there is room for every part.
    pub full_history: u64,
    /// The newest turns word for word.
    pub verbatim: u64,
}

/// [`Shares::spare`] where the window has room for it.
const SPARE_TOKENS: u64 = 8_000;
/// The work note, and the recent tool results with their calls: they have this size in every window.
const FIXED_TOKENS: u64 = 6_000;
/// What the parts together take at the least before a compaction reaches past its own ceiling for them.
const LEAST_TOKENS: u64 = 12_000;
/// The least a running summary is asked to be.
const LEAST_HISTORY_TOKENS: u64 = 1_000;
/// How far the running summary may pass its share before it is rewritten for that alone.
const HISTORY_OVERSHOOT: f64 = 1.25;

impl Shares {
    pub const FULL: Self = Self { recaps: 20_000, spare: SPARE_TOKENS, history: 4_000, full_history: 4_000, verbatim: 10_000 };

    /// The shares in `room`, the note and the tool results among them: where it is too little, first the recaps give way, then the
    /// history, then the newest turns.
    pub fn within(room: u64, token_calibration: f64) -> Self {
        let full = Self {
            recaps: estimated(Self::FULL.recaps, token_calibration),
            spare: estimated(Self::FULL.spare, token_calibration),
            history: estimated(Self::FULL.history, token_calibration),
            full_history: estimated(Self::FULL.history, token_calibration),
            verbatim: estimated(Self::FULL.verbatim, token_calibration),
        };
        let fixed = estimated(FIXED_TOKENS, token_calibration);
        let needed = full.recaps + full.history + full.verbatim + fixed;
        let mut over = needed.saturating_sub(room);
        let mut give = |share: u64, least: u64| {
            let given = over.min(share.saturating_sub(least));
            over -= given;
            share - given
        };
        Self {
            spare: room.saturating_sub(needed).min(full.spare),
            recaps: give(full.recaps, 0),
            history: give(full.history, estimated(LEAST_HISTORY_TOKENS, token_calibration)),
            verbatim: give(full.verbatim, 0),
            ..full
        }
    }

    /// The room for the parts beside `mandatory` tokens: below `ceiling`, so that the next compaction stays away, and up to
    /// `widest` where that is too little for them.
    pub fn room(mandatory: u64, ceiling: u64, widest: u64) -> u64 {
        ceiling.saturating_sub(mandatory).max(LEAST_TOKENS.min(widest.saturating_sub(mandatory)))
    }

    /// These for what no one waits for: nothing stands above its share.
    pub fn unwaited(self) -> Self {
        Self { spare: 0, ..self }
    }

    /// What the oldest recaps are merged down to once they are too many.
    pub fn recaps_left(&self) -> u64 {
        self.recaps * 4 / 5
    }

    fn history_above(&self, history: u64) -> u64 {
        history.saturating_sub((self.history as f64 * HISTORY_OVERSHOOT) as u64)
    }

    /// The most the recaps take beside a running summary of `history` tokens.
    pub fn recaps_most(&self, history: u64) -> u64 {
        self.recaps + self.spare.saturating_sub(self.history_above(history))
    }

    /// Whether a running summary of `tokens` is written anew for its size alone.
    pub fn history_over(&self, tokens: u64) -> bool {
        self.history_above(tokens) > self.spare
    }
}

/// How many turns are kept word for word.
pub const VERBATIM_TURNS: usize = 5;
/// The recent tool results kept, with their calls: while a turn is running, and after an answer.
pub const RESULTS_IN_TURN: usize = 10;
pub const RESULTS_AFTER_ANSWER: usize = 4;

/// The index of what is left out. It has this size in every window: it alone leads back to the files not restored.
pub const INDEX_MAX_TOKENS: u64 = 350;
/// What the tool history takes where nothing is written for the rest.
pub const WITHOUT_SUMMARY_MAX_TOKENS: u64 = 15_000;
/// A quoted result, and the arguments of a quoted call: whole up to this, else its start and end (UTF-16 units).
pub const QUOTE_MAX_CHARS: usize = 1_250;
pub const QUOTE_HEAD_CHARS: usize = 750;
pub const QUOTE_TAIL_CHARS: usize = 430;

/// The window from which on every restored part has its full size; a smaller one takes its share of it.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recaps_give_way_first_then_the_history_then_the_newest_turns() {
        let of = |room| {
            let Shares { recaps, history, verbatim, .. } = Shares::within(room, 1.0);
            (recaps, history, verbatim)
        };
        assert_eq!([40_000, 43_000, 60_000].map(|room| Shares::within(room, 1.0).recaps_most(4_000)), [20_000, 23_000, 28_000]);
        assert_eq!(of(40_000), (20_000, 4_000, 10_000));
        assert_eq!(of(25_000), (5_000, 4_000, 10_000));
        assert_eq!(of(18_000), (0, 2_000, 10_000));
        assert_eq!(of(10_000), (0, 1_000, 3_000));
        assert_eq!(of(0), (0, 1_000, 0));
        assert_eq!((Shares::room(5_000, 50_000, 90_000), Shares::room(45_000, 50_000, 90_000), Shares::room(45_000, 50_000, 48_000)), (45_000, 12_000, 5_000));
    }
}
