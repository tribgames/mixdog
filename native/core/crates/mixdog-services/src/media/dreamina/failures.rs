//! What a job is told when a Dreamina run ends without its result: where a charged run's result stays, why a
//! picture kept its background, and the failures a cancel, a restart or Dreamina's retention leave.

use super::{
    BatchItem, CutoutSubmission, DreaminaSubmission, MAX_ERROR_CHARS, MEDIA_ALREADY_SUBMITTED, MEDIA_PRICE_TIMEOUT, MEDIA_REFUSED, MEDIA_TIMEOUT,
    RUN_RETENTION, bound_message, redact_cli_text,
};
use crate::media::jobs::MediaFailure;

/// What came of nothing in a batch, each by its source or language and why.
pub(super) fn failed_items(items: &[BatchItem]) -> String {
    items.iter().filter_map(|item| Some(format!("{} ({})", item.label(), item.failed.as_deref()?.trim_end_matches('.')))).collect::<Vec<_>>().join("; ")
}

pub(super) fn canceled() -> MediaFailure {
    MediaFailure::new("canceled", "MEDIA_CANCELED")
}

pub(super) fn price_timeout() -> MediaFailure {
    MediaFailure::new("Dreamina took too long to check the price.", MEDIA_PRICE_TIMEOUT)
}

pub(in crate::media) fn already_submitted() -> MediaFailure {
    MediaFailure::new(
        "Dreamina already started and charged this generation, so canceling stopped only Mixdog's waiting in this session, not the run. The next start of Mixdog collects the result; until then it stays on your Dreamina canvas.",
        MEDIA_ALREADY_SUBMITTED,
    )
}

pub(super) fn submission_location(sub: &DreaminaSubmission) -> String {
    let node = sub.output_node_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(sub.node_id.as_str());
    let made: Vec<&str> = sub.items.iter().filter_map(|item| item.output_node_id.as_deref().filter(|id| !id.is_empty())).collect();
    let mut detail = if !made.is_empty() {
        format!("project {}, nodes {}", sub.project_id, made.join(", "))
    } else if !node.is_empty() {
        format!("project {}, node {node}", sub.project_id)
    } else {
        format!("project {}, submission {}", sub.project_id, sub.submit_id)
    };
    if let Some(cutout_node) = sub
        .cutouts
        .last()
        .and_then(|cutout| cutout.output_node_id.as_deref().filter(|id| !id.is_empty()).or((!cutout.node_id.is_empty()).then_some(cutout.node_id.as_str())))
        && cutout_node != node
    {
        detail.push_str(&format!(", cutout node {cutout_node}"));
    }
    if sub.canvas_url.is_empty() {
        format!("your Dreamina canvas ({detail})")
    } else {
        format!("your Dreamina canvas ({}, {detail})", redact_cli_text(&sub.canvas_url))
    }
}

pub(in crate::media) fn append_submission_location(sub: &DreaminaSubmission, message: String) -> String {
    located(sub, message, "The result is kept on")
}

/// `message` and then `lead` with where the run is.
fn located(sub: &DreaminaSubmission, message: String, lead: &str) -> String {
    let location = submission_location(sub);
    let suffix = format!(". {lead} {location}.");
    if message.contains(&location) {
        if message.encode_utf16().count() <= MAX_ERROR_CHARS {
            return message;
        }
        return cut_before(message.trim(), &suffix);
    }
    let trimmed = message.trim().trim_end_matches('.');
    let combined = format!("{trimmed}{suffix}");
    if combined.encode_utf16().count() <= MAX_ERROR_CHARS {
        return combined;
    }
    cut_before(trimmed, &suffix)
}

/// `text` cut short and then `suffix`, within [`MAX_ERROR_CHARS`]: the suffix alone when it fills them.
fn cut_before(text: &str, suffix: &str) -> String {
    let suffix_len = suffix.encode_utf16().count();
    if suffix_len >= MAX_ERROR_CHARS {
        return mixdog_js::slice_utf16(suffix, MAX_ERROR_CHARS);
    }
    let prefix_budget = MAX_ERROR_CHARS.saturating_sub(suffix_len + 3);
    let sliced = mixdog_js::slice_utf16(text, prefix_budget);
    format!("{}...{suffix}", sliced.trim_end())
}

// Why a cutout did not happen.
pub(super) const CUTOUT_UNKNOWN: &str = "Dreamina holds no record of its removal";
pub(super) const CUTOUT_UNFINISHED: &str = "Dreamina had not finished its removal when last asked";
pub(super) const CUTOUT_STOPPED_HERE: &str = "the job was canceled while its removal was under way";
pub(super) const CUTOUT_CANCELED_BEFORE: &str = "the job was canceled before its removal started";
pub(super) const CUTOUT_CANCELED_THERE: &str = "Dreamina reports its removal canceled";
pub(super) const CUTOUT_EMPTY: &str = "Dreamina handed over no cutout";
pub(super) const CUTOUT_LIMIT_USED: &str = "the credit limit per generation was used up before its removal";

/// One sentence naming each of `total` pictures asked for without their background that comes with it, and why
/// Dreamina did not remove it: each reason once, with the pictures it applies to, so none is taken for a transparent result.
pub(super) fn kept_background(kept: &[(usize, String)], total: usize) -> String {
    let named = |numbers: &[usize], of_total: bool| {
        let of = if of_total { format!(" of {total}") } else { String::new() };
        match numbers.split_last() {
            Some((_, [])) if total == 1 => "the picture".to_owned(),
            Some((only, [])) => format!("picture {only}{of}"),
            Some((last, rest)) => format!("pictures {} and {last}{of}", rest.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")),
            None => String::new(),
        }
    };
    let mut reasons: Vec<(&str, Vec<usize>)> = Vec::new();
    for (number, why) in kept {
        let why = why.trim().trim_end_matches('.');
        match reasons.iter_mut().find(|(said, _)| *said == why) {
            Some((_, numbers)) => numbers.push(*number),
            None => reasons.push((why, vec![*number])),
        }
    }
    let numbers: Vec<usize> = kept.iter().map(|(number, _)| *number).collect();
    let they = if numbers.len() == 1 { "it comes with its" } else { "they come with their" };
    let because = match reasons.as_slice() {
        [(why, _)] => (*why).to_owned(),
        _ => reasons.iter().map(|(why, numbers)| format!("{why} ({})", named(numbers, false))).collect::<Vec<_>>().join("; "),
    };
    format!("Dreamina did not remove the background of {}, so {they} background, not transparent: {because}.", named(&numbers, true))
}

/// Where cutouts Dreamina may still finish stay, once the job has handed their pictures over with the background.
pub(super) fn left_on_canvas(sub: &DreaminaSubmission, left: &[CutoutSubmission]) -> String {
    let nodes: Vec<String> = left
        .iter()
        .map(|cutout| {
            let node = cutout.output_node_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(&cutout.node_id);
            format!("project {}, node {node}", cutout.project_id)
        })
        .collect();
    let canvas = if sub.canvas_url.is_empty() { String::new() } else { format!("{}; ", redact_cli_text(&sub.canvas_url)) };
    format!("A removal Dreamina may still finish stays on your Dreamina canvas ({canvas}{}); Mixdog does not collect it.", nodes.join("; "))
}

/// `said` and then `notice`, within [`MAX_ERROR_CHARS`] by cutting only `said`: the notice is never the part cut.
pub(super) fn ending_with(said: String, notice: &str) -> String {
    if notice.is_empty() {
        return bound_message(said);
    }
    let room = MAX_ERROR_CHARS.saturating_sub(notice.encode_utf16().count() + 1);
    let said = if said.encode_utf16().count() <= room { said } else { format!("{}...", mixdog_js::slice_utf16(&said, room.saturating_sub(3)).trim_end()) };
    format!("{said} {notice}")
}

/// A transparent picture whose cutout was not collected: the job saves nothing of it yet, and says so.
pub(super) fn uncut(sub: &DreaminaSubmission, failure: &MediaFailure) -> MediaFailure {
    let message = format!("Dreamina made the picture, but Mixdog has not collected its cutout, so nothing of it is saved yet: {}", failure.message);
    let code = match failure.code.as_deref() {
        Some(code @ (MEDIA_TIMEOUT | "MEDIA_LANE_UNAUTHENTICATED")) => code,
        _ => MEDIA_ALREADY_SUBMITTED,
    };
    MediaFailure { definite: failure.definite, ..MediaFailure::new(append_submission_location(sub, message), code) }
}

pub(in crate::media) fn post_submit_failure(sub: &DreaminaSubmission, failure: MediaFailure) -> MediaFailure {
    let lead = if failure.code.as_deref() == Some(MEDIA_TIMEOUT) { "The run is on" } else { "The result is kept on" };
    MediaFailure { message: located(sub, failure.message, lead), ..failure }
}

pub(in crate::media) fn already_submitted_at(sub: &DreaminaSubmission) -> MediaFailure {
    let message = format!(
        "Dreamina already started and charged this generation, so canceling stopped only Mixdog's waiting in this session, not the run. The next start of Mixdog collects the result; until then find it on {}.",
        submission_location(sub)
    );
    MediaFailure::new(mixdog_js::slice_utf16(&message, MAX_ERROR_CHARS), MEDIA_ALREADY_SUBMITTED)
}

pub(super) fn lost_submission_failure(sub: &DreaminaSubmission) -> MediaFailure {
    let message = format!(
        "This generation was already charged on Dreamina before the restart, and Dreamina could no longer resume it here. Find the result on {}.",
        submission_location(sub)
    );
    MediaFailure::new(mixdog_js::slice_utf16(&message, MAX_ERROR_CHARS), MEDIA_ALREADY_SUBMITTED)
}

/// A charged run not known to have finished when it was asked about for the last time, [`RUN_RETENTION`] after its job
/// started (`unanswered`: why the last question went unanswered): its records stay, so each later start asks once more.
pub(super) fn unfinished_in_retention(unanswered: Option<String>) -> MediaFailure {
    let days = RUN_RETENTION.as_secs() / 86_400;
    let message = match unanswered {
        None => format!(
            "Dreamina charged this generation and had not finished it after {days} days, as long as it keeps a run to collect, so Mixdog stopped following it. Each later start of Mixdog asks Dreamina about it once and collects it if it is done."
        ),
        Some(why) => format!(
            "Dreamina charged this generation and did not answer the last question about it after {days} days, as long as it keeps a run to collect ({why}), so Mixdog stopped following it. Each later start of Mixdog asks Dreamina about it once and collects it if it is done."
        ),
    };
    MediaFailure::new(bound_message(message), MEDIA_ALREADY_SUBMITTED)
}

/// A run without a result in the time its job gave it: the job ends, and the run is asked about late.
pub(in crate::media) fn timed_out() -> MediaFailure {
    MediaFailure::new(
        "The generation timed out: Dreamina gave no result in time. Mixdog still asks Dreamina about it from time to time and saves the result in Studio if it comes.",
        MEDIA_TIMEOUT,
    )
}

/// A submission Dreamina refused, with the reason it gave (`said`): nothing was made.
pub(super) fn refused_by_dreamina(said: Option<&str>) -> MediaFailure {
    let reason = mixdog_js::slice_utf16(said.unwrap_or_default(), MAX_SAID_CHARS);
    MediaFailure::new(
        format!(
            "Dreamina refused this generation: {}. Nothing was made. Mixdog does not work around the refusal or send it again by itself: wait a while, then start it again.",
            reason.trim_end_matches('.')
        ),
        MEDIA_REFUSED,
    )
}

/// A run Dreamina holds no record of and says could be submitted again: its recovery guide leaves that to the user, so
/// it is not sent again and its records stay. `said`: the error its submission was answered with, named first, since the
/// end of the message is what gives way to where the run is.
pub(super) fn unknown_to_dreamina(said: Option<&str>) -> MediaFailure {
    let message = match said {
        None => "Dreamina holds no record of this generation and says it could be submitted again: the request may never have reached it, or its record expired. Mixdog does not send it again; check your Dreamina canvas and credits to see whether it ran and was charged. Each later start of Mixdog asks Dreamina about it once more.".to_owned(),
        Some(said) => format!(
            "Dreamina answered this generation with an error ({}), holds no record of it and says it could be submitted again. Mixdog does not send it again; check your Dreamina canvas and credits to see whether it ran and was charged. Each later start of Mixdog asks about it once more.",
            mixdog_js::slice_utf16(said, MAX_SAID_CHARS).trim_end_matches('.')
        ),
    };
    MediaFailure::new(message, MEDIA_ALREADY_SUBMITTED).definite()
}

/// The most of a submission's error quoted beside what to do about it, within [`MAX_ERROR_CHARS`].
const MAX_SAID_CHARS: usize = 160;
