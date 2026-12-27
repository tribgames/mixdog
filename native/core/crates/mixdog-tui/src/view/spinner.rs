//! The spinner row of the prompt cluster (`app-view.jsx`'s `promptSpinner`): what the live spinner of the session state and the
//! rest of the view context become as the props of the spinner widget.

use mixdog_tui_style::spinner_meta::Quiet;
use mixdog_tui_widgets::spinner::SpinnerProps;

/// The spinner state of the session (`state.spinner`, or the command status that stands in for it).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveSpinner {
    /// The text of a `reconnecting` turn; the widget's own default when none.
    pub verb: Option<String>,
    pub started_at: f64,
    pub output_tokens: Option<f64>,
    pub tokens: Option<f64>,
    pub thinking: bool,
    pub thinking_segment_started_at: f64,
    pub quiet: Option<Quiet>,
    /// Empty for none: `responding`.
    pub mode: String,
}

/// What the props depend on besides the spinner state.
#[derive(Clone, Copy, Debug)]
pub struct SpinnerContext<'a> {
    pub live: &'a LiveSpinner,
    /// `state.thinking`.
    pub thinking: bool,
    /// A web search is running (`activeTools.web_search.count`).
    pub web_search_active: bool,
    /// A tool approval is waiting: the spinner is paused.
    pub approval_pending: bool,
    /// `state.busy`.
    pub busy: bool,
    /// `state.spinner.active`: the turn spinner, not a command status.
    pub spinner_active: bool,
    /// The cells the spinner row has (`promptSpinnerColumns`).
    pub columns: usize,
}

/// The props of the spinner widget for the prompt meta row (no blank row above it: the row is one line).
pub fn spinner_props(context: &SpinnerContext<'_>) -> SpinnerProps {
    let live = context.live;
    let defaults = SpinnerProps::default();
    SpinnerProps {
        verb: live.verb.clone().unwrap_or(defaults.verb),
        started_at: live.started_at,
        // `outputTokens ?? tokens ?? 0`.
        output_tokens: live.output_tokens.or(live.tokens).unwrap_or(0.0),
        tokens: defaults.tokens,
        thinking: context.thinking || live.thinking,
        thinking_active_since: live.thinking_segment_started_at,
        quiet: live.quiet.clone(),
        has_active_tools: context.web_search_active,
        paused: context.approval_pending,
        interruptible: context.busy && context.spinner_active,
        mode: if live.mode.is_empty() { defaults.mode } else { live.mode.clone() },
        columns: context.columns as f64,
        margin_top: 0,
    }
}
