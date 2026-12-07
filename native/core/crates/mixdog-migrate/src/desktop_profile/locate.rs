//! Where the Electron profile `<P>` lives (SPEC §4.11).

use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;

/// Set by the desktop launcher to the profile it names for the core it starts.
pub const USER_DATA_ENV: &str = "MIXDOG_DESKTOP_USER_DATA";

/// `desktop_profile_dir` over an explicit environment.
pub fn desktop_profile_dir_with(launcher_arg: Option<&Path>, env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(path) = launcher_arg {
        return absolute(path);
    }
    absolute(Path::new(&non_empty(env(USER_DATA_ENV))?))
}

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}

fn absolute(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    std::path::absolute(path).ok()
}

/// `<P>`: the launcher's `--desktop-profile` when given, else `MIXDOG_DESKTOP_USER_DATA` when set.
/// `None` when the launcher names none: the core never guesses a profile (D-profile-1).
pub fn desktop_profile_dir(launcher_arg: Option<&Path>) -> Option<PathBuf> {
    desktop_profile_dir_with(launcher_arg, &|name| std::env::var_os(name))
}
