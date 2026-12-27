//! The schedule zone resolver against what `Intl.DateTimeFormat` does: every expected value below is from a Node
//! v22.20.0 run (ICU 77.1, CLDR 47, tzdata 2025b) of `new Intl.DateTimeFormat('en-US', { timeZone, timeZoneName:
//! 'longOffset' })` over the spelling at the six instants of `INSTANTS`; `None` is a spelling `Intl` refused (RangeError).

use chrono::{DateTime, TimeZone, Utc};

use super::cron::CronExpr;
use super::zone::resolve;

fn utc(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

/// A fixed offset and a `SystemV` rule zone run a cron in their own wall time.
#[test]
fn a_cron_runs_in_a_fixed_offset_and_in_a_rule_zone() {
    let daily = CronExpr::parse("0 9 * * *").unwrap();
    let plus9 = resolve("+09:00").unwrap();
    assert_eq!(daily.next_after(utc("2025-01-01T09:00:00Z"), plus9), Some(utc("2025-01-02T00:00:00Z")));
    let rule = resolve("SystemV/EST5EDT").unwrap();
    // 02:30 on 2025-04-27 does not exist (02:00 standard becomes 03:00 daylight): that day does not fire.
    let skipped = CronExpr::parse("30 2 * * *").unwrap();
    assert_eq!(skipped.next_after(utc("2025-04-26T12:00:00Z"), rule), Some(utc("2025-04-28T06:30:00Z")));
    // 01:30 on 2025-10-26 happens twice: it fires at the first, the daylight one.
    let twice = CronExpr::parse("30 1 * * *").unwrap();
    assert_eq!(twice.next_after(utc("2025-10-25T12:00:00Z"), rule), Some(utc("2025-10-26T05:30:00Z")));
}
