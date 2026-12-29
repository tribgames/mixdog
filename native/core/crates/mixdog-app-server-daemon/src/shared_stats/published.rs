//! The published files: `{ v, signed, sig }`, where `sig` is over the bytes of the text `signed`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mixdog_ledger::share::LATE_DAYS;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct File {
    v: u32,
    signed: String,
    sig: String,
}

/// Which of the published files: that of the days up to today, or of one day that is over. The name is that of the file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Page {
    Period(&'static str),
    /// `YYYY-MM-DD`
    Day(String),
}

impl Page {
    /// None for a period there is no file of.
    pub fn of_period(days: u32) -> Option<Self> {
        [(1, "1"), (7, "7"), (30, "30")].into_iter().find(|(known, _)| *known == days).map(|(_, name)| Self::Period(name))
    }

    /// None for what is no day.
    pub fn day(day: &str) -> Option<Self> {
        let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
        (date.format("%Y-%m-%d").to_string() == day).then(|| Self::Day(day.to_owned()))
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Period(name) => name,
            Self::Day(day) => day,
        }
    }

    /// Whether its file, or that there is none, stays so for good when it is `at` by the server's clock: the server makes the file of
    /// a day anew no more once it takes no report for it.
    pub fn is_settled(&self, at: i64) -> bool {
        let Self::Day(day) = self else { return false };
        let day = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok();
        let today = chrono::DateTime::from_timestamp_millis(at).map(|at| at.date_naive());
        today.zip(day).is_some_and(|(today, day)| (today - day).num_days() > LATE_DAYS)
    }

    fn is_of(&self, figures: &Value) -> bool {
        let period = figures["period"].as_u64().map(|days| days.to_string());
        match self {
            Self::Period(name) => period.as_deref() == Some(name),
            Self::Day(day) => period.as_deref() == Some("1") && figures["to"].as_str() == Some(day.as_str()),
        }
    }
}

/// The figures of `file`, once its signature by one of `keys` is checked and they are those of `page`.
pub fn open(file: &str, keys: &[String], page: &Page) -> Option<Value> {
    let File { v: 1, signed, sig } = serde_json::from_str(file).ok()? else { return None };
    let sig = STANDARD.decode(sig).ok()?;
    let signs = |key: Vec<u8>| ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(signed.as_bytes(), &sig).is_ok();
    if !keys.iter().any(|key| URL_SAFE_NO_PAD.decode(key).is_ok_and(signs)) {
        return None;
    }
    let figures: Value = serde_json::from_str(&signed).ok()?;
    (figures["kind"].as_str() == Some("mixdog-stats") && page.is_of(&figures)).then_some(figures)
}

/// The public models the server came to know lately.
pub fn new_models(figures: &Value) -> impl Iterator<Item = &str> {
    figures["newModels"].as_array().into_iter().flatten().filter_map(|row| row["model"].as_str())
}
