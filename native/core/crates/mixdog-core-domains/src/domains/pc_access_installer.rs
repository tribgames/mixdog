//! The production [`PcAccessInstaller`]: the one secure-desktop installer of `mixdog-tools`
//! (`PcAccessHelper`, the bundled bridge run as a child process) behind the trait the `pcAccess` domain drives.
//! Off Windows there is no helper: every state reads `unavailable` and an install or enroll answers `unavailable`.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

use super::pc_access::HelperState;
use super::pc_access::KeyChange;
use super::pc_access::KeyOptions;
use super::pc_access::PcAccessInstaller;

#[cfg(not(windows))]
pub fn production_installer(_exe: PathBuf) -> Arc<dyn PcAccessInstaller> {
    Arc::new(Unavailable)
}

#[cfg(not(windows))]
struct Unavailable;

#[cfg(not(windows))]
fn unavailable() -> KeyChange {
    KeyChange { outcome: super::pc_access::KeyOutcome::Unavailable, detail: None, exit_code: None }
}

#[cfg(not(windows))]
#[async_trait]
impl PcAccessInstaller for Unavailable {
    async fn state(&self, _key: Option<&str>) -> HelperState {
        HelperState::Unavailable
    }

    async fn install(&self, _keys: &[String], _options: &KeyOptions) -> KeyChange {
        unavailable()
    }

    async fn enroll(&self, _keys: &[String], _options: &KeyOptions) -> KeyChange {
        unavailable()
    }

    async fn enroll_delegated(&self, _keys: &[String]) -> KeyChange {
        unavailable()
    }

    async fn revoke_delegated(&self, _key: &str) -> KeyChange {
        unavailable()
    }
}

#[cfg(windows)]
mod windows {
    use mixdog_tools::desktop::pc_access_helper::Credential;
    use mixdog_tools::desktop::pc_access_helper::InstallState;
    use mixdog_tools::desktop::pc_access_helper::KeyChangeOptions;
    use mixdog_tools::desktop::pc_access_helper::KeyChangeOutcome;
    use mixdog_tools::desktop::pc_access_helper::KeyChangeResult;
    use mixdog_tools::desktop::pc_access_helper::PcAccessHelper;

    use super::super::pc_access::KeyOutcome;
    use super::*;

    pub(super) struct BridgeInstaller {
        pub(super) helper: Arc<PcAccessHelper>,
    }

    pub(super) fn helper_state(state: InstallState) -> HelperState {
        match state {
            InstallState::Installed => HelperState::Installed,
            InstallState::Outdated => HelperState::Outdated,
            InstallState::NotInstalled => HelperState::NotInstalled,
            InstallState::NotEnrolled => HelperState::NotEnrolled,
            InstallState::OtherUser => HelperState::OtherUser,
            InstallState::Unavailable => HelperState::Unavailable,
        }
    }

    /// The installer's outcome as the domain names it.
    pub(super) fn key_outcome(outcome: KeyChangeOutcome) -> KeyOutcome {
        match outcome {
            KeyChangeOutcome::Installed => KeyOutcome::Installed,
            KeyChangeOutcome::Updated => KeyOutcome::Updated,
            KeyChangeOutcome::Enrolled => KeyOutcome::Enrolled,
            KeyChangeOutcome::Declined => KeyOutcome::Declined,
            KeyChangeOutcome::Failed => KeyOutcome::Failed,
            KeyChangeOutcome::InProgress => KeyOutcome::InProgress,
            KeyChangeOutcome::OtherUser => KeyOutcome::OtherUser,
            KeyChangeOutcome::Unavailable => KeyOutcome::Unavailable,
            KeyChangeOutcome::Revoked => KeyOutcome::Revoked,
            KeyChangeOutcome::BadCredentials => KeyOutcome::BadCredentials,
            KeyChangeOutcome::NotAdmin => KeyOutcome::NotAdmin,
            KeyChangeOutcome::LogonTypeDenied => KeyOutcome::LogonTypeDenied,
            KeyChangeOutcome::AccountLocked => KeyOutcome::AccountLocked,
            KeyChangeOutcome::AccountDisabled => KeyOutcome::AccountDisabled,
            KeyChangeOutcome::PolicyBlocked => KeyOutcome::PolicyBlocked,
            KeyChangeOutcome::DelegationDisabled => KeyOutcome::DelegationDisabled,
            KeyChangeOutcome::DelegationDenied => KeyOutcome::DelegationDenied,
            KeyChangeOutcome::ServiceUnreachable => KeyOutcome::ServiceUnreachable,
        }
    }

    pub(super) fn key_change(result: KeyChangeResult) -> KeyChange {
        KeyChange { outcome: key_outcome(result.outcome), detail: result.detail, exit_code: result.exit_code }
    }

    fn change_options(options: &KeyOptions) -> KeyChangeOptions {
        KeyChangeOptions {
            revoke: options.revoke.clone(),
            credential: options.credential.as_ref().map(|credential| Credential { user: credential.user.clone(), password: credential.password.clone() }),
            delegated: None,
        }
    }

    fn delegated() -> KeyChangeOptions {
        KeyChangeOptions { delegated: Some(true), ..KeyChangeOptions::default() }
    }

    #[async_trait]
    impl PcAccessInstaller for BridgeInstaller {
        async fn state(&self, key: Option<&str>) -> HelperState {
            helper_state(self.helper.state(key.map(str::to_string)).await)
        }

        async fn install(&self, keys: &[String], options: &KeyOptions) -> KeyChange {
            key_change(self.helper.install(keys.to_vec(), change_options(options)).await)
        }

        async fn enroll(&self, keys: &[String], options: &KeyOptions) -> KeyChange {
            key_change(self.helper.enroll(keys.to_vec(), change_options(options)).await)
        }

        async fn enroll_delegated(&self, keys: &[String]) -> KeyChange {
            key_change(self.helper.enroll(keys.to_vec(), delegated()).await)
        }

        async fn revoke_delegated(&self, key: &str) -> KeyChange {
            key_change(self.helper.revoke(key.to_string(), delegated()).await)
        }
    }

    #[cfg(test)]
    mod tests {
        use crate::domains::pc_access::PcCredential;

        use super::*;

        #[test]
        fn the_phones_password_rides_the_options_and_the_delegated_path_carries_none() {
            let options =
                KeyOptions { revoke: vec!["old".to_string()], credential: Some(PcCredential { user: Some("me".to_string()), password: "pw".to_string() }) };
            let mapped = change_options(&options);
            assert_eq!(mapped.revoke, vec!["old".to_string()]);
            assert_eq!(mapped.credential, Some(Credential { user: Some("me".to_string()), password: "pw".to_string() }));
            assert_eq!(mapped.delegated, None);
            let delegated = delegated();
            assert_eq!((delegated.delegated, delegated.credential, delegated.revoke), (Some(true), None, Vec::new()));
        }
    }
}

/// The installer over the bridge executable at `exe` (`native-tools/mixdog-secure-desktop.exe` of the package,
/// else the crate's `target/release` in development). Made inside the runtime; one per core, so its single
/// in-flight latch covers every caller.
#[cfg(windows)]
pub fn production_installer(exe: PathBuf) -> Arc<dyn PcAccessInstaller> {
    production_installer_with_helper(exe).0
}
/// The installer and the one helper it drives, so the phone's screen control installs through the same instance (one admin action
/// at a time across the phone's install request and PC access).
#[cfg(windows)]
pub fn production_installer_with_helper(exe: PathBuf) -> (Arc<dyn PcAccessInstaller>, Arc<mixdog_tools::desktop::pc_access_helper::PcAccessHelper>) {
    let helper = Arc::new(mixdog_tools::desktop::pc_access_helper::PcAccessHelper::new(exe));
    (Arc::new(windows::BridgeInstaller { helper: helper.clone() }), helper)
}
