use std::sync::Arc;

use mixdog_core_config::config::Config;
use mixdog_core_config::config::SecretChanges;
use mixdog_core_session::session::turn_ops::ShownSender;
use mixdog_protocol::config::desktop_files;
use mixdog_protocol::config::keys;
use mixdog_rt::TaskClass;
use serde_json::json;
use tokio::sync::watch;

/// Removes the key at `path` (dotted) and reports whether there was one. A parent the removal leaves empty goes with it: the Node
/// daemon's root never had the key, so it never had the parent that only held it (Node's signature is `JSON.stringify` of the root, which
/// tells `{}` from an absent key, so a parent that was already empty stays as it was).
fn remove_path(root: &mut serde_json::Map<String, serde_json::Value>, path: &str) -> bool {
    match path.split_once('.') {
        None => root.shift_remove(path).is_some(),
        Some((head, rest)) => {
            let Some(child) = root.get_mut(head).and_then(serde_json::Value::as_object_mut) else { return false };
            let removed = remove_path(child, rest);
            if removed && child.is_empty() {
                root.shift_remove(head);
            }
            removed
        }
    }
}

/// `configChangeSnapshot(...).settings`. The `desktop` section has its own owners in Node, and so do the keys the desktop's files were
/// migrated into (`desktop_files::ALL`, the list the migration plans from): the Node daemon's stored settings never held them, so
/// writing one is no settings change there.
fn settings_signature(config: &Config, secrets: &SecretChanges) -> String {
    let mut root = (*config.full()).clone();
    remove_path(&mut root, keys::DESKTOP);
    for owned in desktop_files::ALL {
        remove_path(&mut root, owned.key);
    }
    json!([root, secrets.tokens()]).to_string()
}

pub struct SettingsChanges {
    announced: watch::Sender<u64>,
    /// The count each following thread has shown ([`SettingsChanges::feed`]), by thread; a thread that is gone has closed its own.
    shown: Followers,
    _adoption: mixdog_core_config::config::AdoptionGuard,
}

type Followers = Arc<std::sync::Mutex<Vec<(String, watch::Receiver<u64>)>>>;

#[cfg(test)]
mod tests {
    use mixdog_core_api::ThreadDirectory;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_config::config::ConfigLanes;
    use serde_json::Value;

    use super::*;

    /// A parent the removal empties goes with its key; one that was already empty, or still holds something, stays.
    #[test]
    fn removing_a_key_prunes_only_the_parent_it_empties() {
        let removed = |mut root: Value, path: &str| {
            let reported = remove_path(root.as_object_mut().expect("an object"), path);
            (root, reported)
        };
        assert_eq!(removed(serde_json::json!({ "agents": { "greeted": [] } }), "agents.greeted"), (serde_json::json!({}), true));
        assert_eq!(
            removed(serde_json::json!({ "agents": { "greeted": [], "other": 1 } }), "agents.greeted"),
            (serde_json::json!({ "agents": { "other": 1 } }), true)
        );
        assert_eq!(removed(serde_json::json!({ "agents": {} }), "agents.greeted"), (serde_json::json!({ "agents": {} }), false));
        assert_eq!(removed(serde_json::json!({ "notifications": { "migratedAt": 1 } }), "notifications"), (serde_json::json!({}), true));
    }

    /// A settings call answers only once every following thread has shown the change it wrote; a thread that is gone holds nothing.
    #[tokio::test(flavor = "current_thread")]
    async fn a_settings_call_waits_until_the_threads_have_shown_its_change() {
        let dir = tempfile::tempdir().expect("dir");
        let tokens = mixdog_rt::testing::tokens();
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) =
            Config::open(dir.path().join("mixdog-config.json"), Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.expect("config");
        let secrets = mixdog_core_config::config::secret_changes::SecretChanges::open(config.clone()).await;
        let changes = SettingsChanges::start(config.clone(), secrets);
        let (follower, gone) = (changes.feed(&ThreadId::from("open")), changes.feed(&ThreadId::from("closed")));
        drop(gone);
        config
            .update(|doc| {
                doc.insert("agent".into(), serde_json::json!({ "worktree": { "branchPrefix": "" } }));
                Ok(())
            })
            .await
            .expect("a setting");
        let shown = config.shown();
        tokio::pin!(shown);
        assert!(futures::poll!(shown.as_mut()).is_pending(), "the thread has not shown the change");
        follower.shown.send_replace(1);
        assert_eq!(shown.await, Ok(()), "a closed thread is not waited for");
    }
    /// A thread that never shows the change does not fail the call: at the deadline it answers as Node's settings write does, without
    /// the thread, and no earlier.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_settings_call_answers_at_the_deadline_without_a_thread_that_does_not_show_its_change() {
        let dir = tempfile::tempdir().expect("dir");
        let tokens = mixdog_rt::testing::tokens();
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) =
            Config::open(dir.path().join("mixdog-config.json"), Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.expect("config");
        let secrets = mixdog_core_config::config::secret_changes::SecretChanges::open(config.clone()).await;
        let changes = SettingsChanges::start(config.clone(), secrets);
        let _wedged = changes.feed(&ThreadId::from("wedged"));
        config
            .update(|doc| {
                doc.insert("agent".into(), serde_json::json!({ "worktree": { "branchPrefix": "" } }));
                Ok(())
            })
            .await
            .expect("a setting");
        let started = tokio::time::Instant::now();
        assert_eq!(config.shown().await, Ok(()), "the call answers as Node's");
        assert!(tokio::time::Instant::now() - started >= SHOWN_DEADLINE, "after the wedged thread's deadline");
    }
}

/// `CONFIG_CHANGE_DEBOUNCE_MS` (config.mjs:652).
const CONFIG_CHANGE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(100);
/// How long a settings call waits for the threads to show its change. A thread shows it from its mailbox, also mid-turn, so only a
/// wedged thread reaches this.
const SHOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
async fn all_shown(announced: watch::Receiver<u64>, shown: &std::sync::Mutex<Vec<(String, watch::Receiver<u64>)>>) -> Result<(), String> {
    let target = *announced.borrow();
    let followers = {
        let mut followers = shown.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        followers.retain(|(_, follower)| follower.has_changed().is_ok());
        followers.clone()
    };
    let deadline = tokio::time::Instant::now() + SHOWN_DEADLINE;
    for (thread, mut follower) in followers {
        if mixdog_rt::time::timeout_at(deadline, follower.wait_for(|count| *count >= target)).await.is_err() {
            tracing::warn!("thread {thread} did not show settings change {target} within {}s; the settings call answers without it", SHOWN_DEADLINE.as_secs());
        }
    }
    Ok(())
}
impl SettingsChanges {
    /// Starts following `config`: the configuration as it is now is the applied baseline.
    pub fn start(config: Config, secrets: Arc<SecretChanges>) -> Arc<Self> {
        let (announced, _) = watch::channel(0_u64);
        let applied = Arc::new(std::sync::Mutex::new(settings_signature(&config, &secrets)));
        let check = {
            let (config, sender) = (config.clone(), announced.clone());
            move || {
                let next = settings_signature(&config, &secrets);
                let mut applied = applied.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if next != *applied {
                    *applied = next;
                    sender.send_modify(|count| *count += 1);
                }
            }
        };
        // A written document is counted inside its adoption, before the write is acknowledged: a read sent after a write's answer
        // sees it (Node's announcement reached the session before its next read). The ticks still follow a secret change, which
        // adopts no document.
        let adoption = config.on_adoption(check.clone());
        let mut ticks = config.changes();
        drop(mixdog_rt::spawn("settings-changes", TaskClass::Work, async move {
            while ticks.changed().await.is_ok() {
                // config.mjs notifyConfigChanged: a trailing debounce, the pass reads after the last change of a burst.
                loop {
                    match mixdog_rt::time::timeout(CONFIG_CHANGE_DEBOUNCE, ticks.changed()).await {
                        Ok(Ok(())) => continue,
                        Ok(Err(_)) => return,
                        Err(_) => break,
                    }
                }
                check();
            }
        }));
        let shown: Followers = Arc::default();
        config.shown_by({
            let (announced, shown) = (announced.subscribe(), shown.clone());
            Arc::new(move || {
                let (announced, shown) = (announced.clone(), shown.clone());
                Box::pin(async move { all_shown(announced, &shown).await })
            })
        });
        Arc::new(Self { announced, shown, _adoption: adoption })
    }

    /// A following thread's feed: the counter, and where the thread reports what it has shown, which a settings call waits for.
    pub fn feed(&self, thread: &mixdog_core_api::ids::ThreadId) -> mixdog_core_session::session::turn_ops::SettingsFeed {
        let changes = self.announced.subscribe();
        let (shown, follower) = watch::channel(*changes.borrow());
        self.shown.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((thread.as_str().to_owned(), follower.clone()));
        let (followers, mine) = (self.shown.clone(), follower);
        let shown = ShownSender::new(shown, move || {
            followers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(_, other)| !other.same_channel(&mine));
        });
        mixdog_core_session::session::turn_ops::SettingsFeed { changes, shown }
    }

    /// The count of settings changes announced so far; it moves once per announcement.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.announced.subscribe()
    }
}
