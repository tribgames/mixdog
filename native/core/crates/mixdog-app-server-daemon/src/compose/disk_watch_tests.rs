#![allow(clippy::disallowed_methods, reason = "test setup under a tempdir, on the test thread")]
use std::time::Duration;

use mixdog_core_api::state::SectionChange;
use mixdog_fsio::space::GIB;
use mixdog_fsio::space::Space;
use mixdog_fsio::space::testing::set_space;
use mixdog_protocol::SectionName;
use mixdog_protocol::config::ConfigWriteMode;
use mixdog_protocol::config::keys::DESKTOP_DISK_NOTICE_DISMISSED_AT;

use super::*;

async fn eventually(what: &str, holds: impl Fn() -> bool) {
    mixdog_rt::time::timeout(Duration::from_secs(30), async {
        while !holds() {
            mixdog_rt::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// The composed core watches its data directory's drive from the start: the notice stands in the section every client is
/// handed, the reserve is made, and a dismissal written by any client takes the notice away.
#[test]
fn a_composed_core_tells_a_low_disk_and_takes_its_dismissal() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        set_space(dir.path(), Some(Space { free: 10 * GIB, total: 1000 * GIB }));
        let stop = mixdog_rt::CancellationToken::new();
        let log = crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone());
        let config = tests::config_without_postgres(&data, dir.path(), log, stop, "the disk watch test must not install PostgreSQL");
        let core = mixdog_rt::time::timeout(Duration::from_secs(60), compose(&tokens, config)).await.expect("composed in time").unwrap();
        // The check asks the sweeper the serving core makes before it tells.
        core.temp_sweeper(&data, std::sync::Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), std::sync::Arc::default());

        let volume = mixdog_fsio::space::volume_of(&mixdog_fsio::Unlaned, &data).expect("the tempdir has a volume");
        let key = format!("disk-low:{}", volume.id);
        let stands = || matches!(core.sections().current(SectionName::Notice, Some(&key)), Some((_, SectionChange::Set(_))));
        eventually("the notice", stands).await;
        eventually("the reserve", || {
            data.join(mixdog_store::reserve::RESERVE_FILE).metadata().is_ok_and(|file| file.len() == mixdog_store::reserve::RESERVE_BYTES)
        })
        .await;

        let now = mixdog_rt::utc_now!().timestamp_millis();
        core.real
            .config
            .write(DESKTOP_DISK_NOTICE_DISMISSED_AT, serde_json::json!({ "volume": volume.id, "at": now }), ConfigWriteMode::Replace)
            .await
            .unwrap();
        eventually("the notice to go", || !stands()).await;
        mixdog_rt::time::timeout(Duration::from_secs(30), core.stop("disk watch test")).await.expect("the core stopped in time");
        core.close_data_files();
    });
}
