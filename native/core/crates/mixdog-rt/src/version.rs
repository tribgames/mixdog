//! The shipped program's version, installed once by the binary entrypoint and read by libraries.
//!
//! Library crates pin `version = "0.0.0"` so a release version bump does not re-key and recompile
//! them. Only the shipped binaries inherit `[workspace.package] version` and hand it down here at
//! process startup; reading it before installation panics in non-test builds so no component can
//! silently run as `0.0.0`.

use std::sync::OnceLock;

static APP_VERSION: OnceLock<&'static str> = OnceLock::new();

/// Semver fallback returned by [`app_version`] in unit and integration tests when no binary
/// entrypoint installed a release version. Never compiled into release builds (`mixdog-rt/build.rs`
/// refuses `test-support` in release profiles).
#[cfg(any(test, feature = "test-support"))]
pub const TEST_APP_VERSION: &str = "2.0.0-test";

/// Installs the process's release version. Binary entrypoints call this at startup with their
/// `env!("CARGO_PKG_VERSION")`. Idempotent for the same value; panics on an empty string,
/// `"0.0.0"`, or a conflicting version.
pub fn set_app_version(version: &'static str) {
    set_in(&APP_VERSION, version);
}

/// Returns the release version installed by [`set_app_version`].
///
/// In test builds (`cfg(test)` or `feature = "test-support"`), returns [`TEST_APP_VERSION`] when
/// no entrypoint installed a version. In non-test builds, panics if [`set_app_version`] was not
/// called so a missed entrypoint hook fails fast instead of reporting `0.0.0`.
pub fn app_version() -> &'static str {
    #[cfg(any(test, feature = "test-support"))]
    {
        read_or_test_fallback(&APP_VERSION)
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        read_strict(&APP_VERSION)
    }
}

fn set_in(cell: &OnceLock<&'static str>, version: &'static str) {
    assert!(!version.is_empty() && version != "0.0.0", "app version must be a real release version, got {version:?}");
    let installed = *cell.get_or_init(|| version);
    assert_eq!(installed, version, "app version already installed as {installed:?}, cannot change to {version:?}");
}

#[cfg(any(test, not(feature = "test-support")))]
fn read_strict(cell: &OnceLock<&'static str>) -> &'static str {
    let Some(&version) = cell.get() else {
        panic!("mixdog_rt::app_version() read before mixdog_rt::set_app_version() was called by the binary entrypoint");
    };
    version
}

#[cfg(any(test, feature = "test-support"))]
fn read_or_test_fallback(cell: &OnceLock<&'static str>) -> &'static str {
    cell.get().copied().unwrap_or(TEST_APP_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_version_is_returned_and_idempotent() {
        let cell = OnceLock::new();
        set_in(&cell, "1.5.4");
        set_in(&cell, "1.5.4");
        assert_eq!(read_strict(&cell), "1.5.4");
        assert_eq!(read_or_test_fallback(&cell), "1.5.4");
    }

    #[test]
    fn test_fallback_returns_valid_semver_when_unset() {
        let cell = OnceLock::new();
        assert_eq!(read_or_test_fallback(&cell), TEST_APP_VERSION);
    }

    #[test]
    #[should_panic(expected = "read before mixdog_rt::set_app_version()")]
    fn strict_read_panics_when_unset() {
        let cell = OnceLock::new();
        let _ = read_strict(&cell);
    }

    #[test]
    #[should_panic(expected = "real release version")]
    fn refuses_placeholder_zero_version() {
        let cell = OnceLock::new();
        set_in(&cell, "0.0.0");
    }

    #[test]
    #[should_panic(expected = "real release version")]
    fn refuses_empty_version() {
        let cell = OnceLock::new();
        set_in(&cell, "");
    }

    #[test]
    #[should_panic(expected = "already installed")]
    fn refuses_conflicting_version() {
        let cell = OnceLock::new();
        set_in(&cell, "1.5.4");
        set_in(&cell, "1.5.5");
    }
}
