//! What a percent was worth on each day ([`quota_values_by_day`]).

use super::*;

// A UTC midnight.
const FIRST_DAY: i64 = 1_795_564_800_000;
const DAY_MS: i64 = 24 * 3_600_000;
const ULTRAFAST: i64 = 10;

fn day(index: i64) -> (i64, i64) {
    (FIRST_DAY + index * DAY_MS, FIRST_DAY + (index + 1) * DAY_MS)
}

/// A ledger whose accounts `0` and `1` are read at 0 % as their week opens on [`FIRST_DAY`].
fn opened() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    crate::schema::create(&mut conn).unwrap();
    conn.execute("INSERT INTO usage_sessions(id,value) VALUES (1,'s')", []).unwrap();
    for account in 0..2 {
        for (speed, details) in [(0, "null"), (ULTRAFAST, r#""{\"sentSpeedTier\":\"ultrafast\"}""#)] {
            let signature = format!(r#"["prov","m","oauth","cli","subscription",{details},"live",0,"{account}"]"#);
            conn.execute("INSERT INTO usage_routes(id,signature) VALUES (?1,?2)", params![account + speed, signature]).unwrap();
        }
        read(&mut conn, account, FIRST_DAY, 0.0);
    }
    conn
}

fn read(conn: &mut Connection, account: i64, ts: i64, used_pct: f64) {
    record_quota_samples(conn, &[sample_for("prov", &account.to_string(), "7D", ts as f64, used_pct, day(7).0 as f64)]).unwrap();
}

/// A record of a minute that ends at `ts`.
fn request(conn: &Connection, route: i64, ts: i64, cost_usd: f64) {
    conn.execute("INSERT OR IGNORE INTO daily VALUES (?1,0,'prov','m','live','subscription',0,2,2,2,2,2,2,0,0)", [day_key(ts)]).unwrap();
    request_of(conn, route, ts, cost_usd);
}

/// The same, on a day that is ranked.
fn request_of(conn: &Connection, route: i64, ts: i64, cost_usd: f64) {
    let id = format!("{route} {ts}").into_bytes();
    let number = day_key(ts).replace('-', "").parse::<i64>().unwrap();
    conn.execute("INSERT INTO usage_events VALUES (?1,?2,?3,?4,1,1,1,1,0,?5,60000)", params![id, ts, number, route, cost_usd]).unwrap();
}

/// Accounts used on days, as (route, day, points, dollars a point): each point with a request of its own.
fn used(steps: &[(i64, i64, i64, f64)]) -> Connection {
    let mut conn = opened();
    let mut used_pct = [0; 2];
    for &(route, index, points, rate) in steps {
        let account = route % ULTRAFAST;
        for point in 1..=points {
            let ts = day(index).0 + point * 20 * 60_000;
            request(&conn, route, ts - 60_000, rate);
            used_pct[account as usize] += 1;
            read(&mut conn, account, ts, f64::from(used_pct[account as usize]));
        }
    }
    conn
}

fn limit(account: i64) -> Selection {
    Selection { provider: "prov".into(), account: account.to_string(), label: "7D".into() }
}

fn values(conn: &Connection, accounts: &[i64], days: std::ops::Range<i64>) -> Vec<Option<f64>> {
    values_of(conn, &accounts.iter().map(|account| Shared { limit: limit(*account), others: Vec::new() }).collect::<Vec<_>>(), days)
}

fn values_of(conn: &Connection, accounts: &[Shared], days: std::ops::Range<i64>) -> Vec<Option<f64>> {
    let days: Vec<(i64, i64)> = days.map(day).collect();
    let values = quota_values_by_day(conn, accounts, &BTreeMap::new(), &days, day(6).1).unwrap();
    assert!(values.iter().all(|value| value.fable_usd.is_none()));
    values.into_iter().map(|value| value.usd.map(|value| round_to(value, 6))).collect()
}

const CLAUDE_MODELS: [&str; 3] = ["claude-opus-5-6", "claude-fable-5-2", "claude-mythos-5-2"];
const STEP_MS: i64 = 15 * 60_000;

/// A ledger with a Claude account, whose routes are the [`CLAUDE_MODELS`].
fn claude() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    crate::schema::create(&mut conn).unwrap();
    conn.execute("INSERT INTO usage_sessions(id,value) VALUES (1,'s')", []).unwrap();
    for (route, model) in CLAUDE_MODELS.into_iter().enumerate() {
        let signature = format!(r#"["anthropic-oauth","{model}","oauth","cli","subscription",null,"live",0,"0"]"#);
        conn.execute("INSERT INTO usage_routes(id,signature) VALUES (?1,?2)", params![route as i64, signature]).unwrap();
    }
    conn
}

fn claude_ran(conn: &Connection, route: i64, ts: i64, cost_usd: f64) {
    let ranked = "INSERT OR IGNORE INTO daily VALUES (?1,0,'anthropic-oauth',?2,'live','subscription',0,2,2,2,2,2,2,0,0)";
    conn.execute(ranked, params![day_key(ts), CLAUDE_MODELS[route as usize]]).unwrap();
    request_of(conn, route, ts, cost_usd);
}

fn claude_read(conn: &mut Connection, label: &str, ts: i64, used_pct: f64, reset_at: i64) {
    record_quota_samples(conn, &[sample_for("anthropic-oauth", "0", label, ts as f64, used_pct, reset_at as f64)]).unwrap();
}

fn claude_worth(conn: &Connection, days: &[(i64, i64)]) -> Vec<Worth> {
    let limit = Selection { provider: "anthropic-oauth".into(), account: "0".into(), label: "7D".into() };
    quota_values_by_day(conn, &[Shared { limit, others: Vec::new() }], &BTreeMap::new(), days, days[days.len() - 1].1).unwrap()
}

/// The worth on two days, on each of which Opus ran for `opus` dollars and Fable, or Mythos, for `fable` in every of 45 steps, read by
/// `used`: of the day and the step how far the shared limit and Fable's own are used up, where they are read.
fn claude_days((opus, fable): (f64, f64), used: impl Fn(i64, f64) -> [Option<f64>; 2]) -> Vec<Worth> {
    let mut conn = claude();
    for index in 0..2 {
        for step in 0..=45 {
            let ts = day(index).0 + step * STEP_MS;
            if step > 0 {
                claude_ran(&conn, 0, ts - 120_000, opus);
                claude_ran(&conn, 1 + step % 2, ts - 60_000, fable);
            }
            for (label, used_pct) in ["7D", "7D Fable"].into_iter().zip(used(index, step as f64)) {
                if let Some(used_pct) = used_pct {
                    claude_read(&mut conn, label, ts, used_pct.floor(), day(7).0);
                }
            }
        }
    }
    claude_worth(&conn, &[day(0), day(1)])
}

fn near(worth: Option<f64>, usd: f64) {
    assert!(worth.is_some_and(|worth| (worth / usd - 1.0).abs() < 0.05), "{worth:?} {usd}");
}

#[test]
fn claude_s_fable_has_a_worth_of_its_own_and_is_in_no_other() {
    // Opus at $30 a percent and Fable at $13: more by the one, then by the other. The next day moves nothing.
    for (opus, fable) in [(20.0, 6.5), (12.0, 9.75)] {
        let still = |index: i64, step: f64| if index == 0 { step } else { 45.0 };
        let worth = claude_days((opus, fable), |index, step| {
            let step = still(index, step);
            [Some(step * (opus / 30.0 + fable / 13.0)), Some(step * 2.0 * fable / 13.0)]
        });
        near(worth[0].usd, 30.0);
        near(worth[0].fable_usd, 13.0);
        assert_eq!(worth[1], Worth { fable_usd: None, ..worth[0] });
    }
    // Paid by credits, it moves no limit.
    let worth = claude_days((15.0, 13.0), |index, step| [Some((45.0 * index as f64 + step) * 0.5), None]);
    near(worth[0].usd, 30.0);
    assert_eq!(worth[0].fable_usd, None);
}

#[test]
fn fable_s_part_is_taken_out_after_a_drop_within_the_week_and_never_its_dollars_alone() {
    // As the second day begins, both limits double: what was used of them halves, and so does what a step takes. Fable's own falls by
    // much, and then by too little to be told from the meter's own movement.
    for (opus, fable) in [(20.0, 6.5), (20.0, 1.3)] {
        let shares = [opus / 30.0 + fable / 13.0, 2.0 * fable / 13.0];
        let worth = claude_days((opus, fable), |index, step| shares.map(|share| Some(if index == 0 { step * share } else { (45.0 + step) * share / 2.0 })));
        near(worth[1].usd, 60.0);
        assert!(worth[1].fable_usd.is_some());
        if fable > 2.0 {
            near(worth[1].fable_usd, 26.0);
        }
    }
    // Fable's own is not read on the second day, on which Opus is dearer: the day tells nothing.
    let worth = claude_days((20.0, 6.5), |index, step| {
        let steps = 45.0 * index as f64 + step;
        [Some(steps * (20.0 / 30.0 + 0.4)), (index == 0).then_some(step * 0.8)]
    });
    assert_eq!(worth[1], Worth { fable_usd: None, ..worth[0] });
}

#[test]
fn a_day_without_fable_reads_no_more_for_what_it_used_long_ago() {
    let windows_read = |old_fable: bool| {
        let mut conn = claude();
        let weeks = 20;
        for week in 0..weeks {
            let (opened, reset) = (day(7 * week).0, day(7 * week + 7).0);
            let fable = old_fable && week == 0;
            for step in 0..=60 {
                let ts = opened + step * STEP_MS;
                if step > 0 {
                    claude_ran(&conn, i64::from(fable), ts - 60_000, 30.0);
                }
                claude_read(&mut conn, "7D", ts, step as f64, reset);
                claude_read(&mut conn, "7D Fable", ts, if fable { (step / 10) as f64 } else { 0.0 }, reset);
            }
        }
        let worth = claude_worth(&conn, &[day(7 * (weeks - 1))]);
        near(worth[0].usd, 30.0);
        conn.prepare_cached(&quota_events_sql()).unwrap().get_status(rusqlite::StatementStatus::Run)
    };
    assert_eq!([true, false].map(windows_read), [3, 3], "the week of the day and the two before it");
}

#[test]
fn a_day_of_enough_use_stands_on_its_own_whatever_days_are_asked_with_it() {
    let conn = used(&[(0, 0, 20, 1.0), (0, 1, 25, 2.0), (0, 2, 22, 3.0)]);

    assert_eq!(values(&conn, &[0], 0..3), [Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(values(&conn, &[0], 1..2), [Some(2.0)]);
}

#[test]
fn a_light_day_is_filled_from_the_days_before_it_and_never_from_later_ones() {
    let conn = used(&[(0, 0, 4, 1.0), (0, 1, 12, 5.0), (0, 2, 4, 3.0), (0, 3, 30, 9.0)]);

    // The first day has too few records to tell anything; the third weighs 4 points against the 12 and 4 before it.
    assert_eq!(values(&conn, &[0], 0..4), [None, Some(5.0), Some(5.0), Some(9.0)]);
}

#[test]
fn an_earlier_day_weighs_no_more_than_is_missing() {
    let conn = used(&[(0, 0, 60, 1.0), (0, 1, 11, 3.0)]);

    assert_eq!(values(&conn, &[0], 1..2), [Some(3.0)], "11 points against the 9 that are missing");
}

#[test]
fn accounts_weigh_by_what_they_were_used_on_the_day() {
    let conn = used(&[(1, 0, 40, 8.0), (0, 1, 20, 2.0), (0, 2, 30, 3.0), (1, 2, 10, 5.0)]);

    assert_eq!(values(&conn, &[0, 1], 1..3), [Some(2.0), Some(3.5)], "one unused, then both together");
}

#[test]
fn what_an_account_used_under_another_sign_in_is_in_its_worth() {
    let mut conn = opened();
    for point in 1..=20 {
        let ts = day(0).0 + point * 20 * 60_000;
        request(&conn, 0, ts - 120_000, 1.0);
        request(&conn, 1, ts - 60_000, 2.0);
        read(&mut conn, 0, ts, point as f64);
    }

    let worth = |others: Vec<Selection>| values_of(&conn, &[Shared { limit: limit(0), others }], 0..1);
    assert_eq!([worth(Vec::new()), worth(vec![limit(1)])], [[Some(1.0)], [Some(3.0)]]);
}

#[test]
fn the_readings_of_every_sign_in_of_an_account_are_of_its_one_limit() {
    let mut conn = opened();
    for point in 1..=40 {
        let sign_in = (point - 1) / 20;
        let ts = day(sign_in).0 + ((point - 1) % 20 + 1) * 20 * 60_000;
        request(&conn, sign_in, ts - 60_000, (sign_in + 1) as f64);
        read(&mut conn, sign_in, ts, point as f64);
    }
    // One tells the reset a minute later than the other.
    conn.execute("UPDATE quota_samples SET reset_at=reset_at+60000 WHERE account='1'", []).unwrap();

    let worth = |others: Vec<Selection>| values_of(&conn, &[Shared { limit: limit(1), others }], 0..2);
    assert_eq!(worth(vec![limit(0)]), [Some(1.0), Some(2.0)]);
}

#[test]
fn outside_use_on_a_light_day_does_not_pull_the_value_down() {
    let conn = used(&[(0, 0, 8, 46.0), (0, 1, 3, 28.0), (0, 2, 2, 5.0), (0, 3, 3, 33.0), (0, 4, 4, 46.0), (0, 5, 3, 52.0)]);

    assert_eq!(values(&conn, &[0], 5..6), [Some(46.0)]);
}

#[test]
fn days_at_a_paid_speed_or_without_use_carry_the_last_known_value_on() {
    let conn = used(&[(0, 0, 20, 3.0), (ULTRAFAST, 1, 25, 0.5)]);

    assert_eq!(values(&conn, &[0], 0..4), [Some(3.0); 4]);
}

#[test]
fn the_way_back_up_from_a_dip_is_not_counted_again() {
    let mut conn = opened();
    // Up to 25 % by a point at a time, and after each half a point down and back.
    for step in 0..75 {
        let ts = day(0).0 + (step + 1) * 10 * 60_000;
        request(&conn, 0, ts - 60_000, 1.0);
        let highest = (step / 3 + 1) as f64;
        read(&mut conn, 0, ts, if step % 3 == 1 { highest - 0.5 } else { highest });
    }

    // The two requests after the last point moved nothing yet.
    assert_eq!(values(&conn, &[0], 0..1), [Some(round_to(73.0 / 25.0, 6))]);
}

#[test]
fn use_from_before_an_account_was_first_read_tells_nothing() {
    let mut conn = opened();
    conn.execute("DELETE FROM quota_samples", []).unwrap();
    for point in 0..=20 {
        let ts = day(3).0 + (point + 1) * 20 * 60_000;
        request(&conn, 0, ts - 60_000, 2.0);
        read(&mut conn, 0, ts, 40.0 + point as f64);
    }

    assert_eq!(values(&conn, &[0], 3..4), [Some(2.0)]);
}
