//! The default model shell, resolved as Node's `shell-runtime.mjs` does (`resolveShell`), except
//! that on Windows a real PowerShell 7 install is preferred over the Store execution alias under
//! `\Microsoft\WindowsApps\`: non-WindowsApps `pwsh.exe` on the working directory / `PATH` → known
//! PowerShell 7 roots → WindowsApps `pwsh.exe` alias (`PATH` or `%LOCALAPPDATA%`) → bundled
//! Windows PowerShell 5.1 → `powershell.exe` on `PATH`. On other hosts a real `bash`, `/bin/sh`
//! only when none exists. The program's file name tells PowerShell 7 (has `&&`) from 5.1 (has none).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::path::PathBuf;

use mixdog_rt::LaneToken;
use tokio_util::sync::CancellationToken;

const PWSH: &str = "pwsh.exe";
const WINDOWS_POWERSHELL: &str = "powershell.exe";
const WINDOWS_FIXED_PWSH_ROOTS: [&str; 2] = ["C:\\Program Files", "C:\\Program Files (x86)"];
const POSIX_BASH_PATHS: [&str; 4] = ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash", "/opt/homebrew/bin/bash"];

/// True when `path` is under a `\Microsoft\WindowsApps\` Store execution alias directory.
fn is_windows_apps_path(path: &Path) -> bool {
    let mut prev_microsoft = false;
    for component in path.components() {
        if let std::path::Component::Normal(part) = component {
            let part = part.to_string_lossy();
            if prev_microsoft && part.eq_ignore_ascii_case("WindowsApps") {
                return true;
            }
            prev_microsoft = part.eq_ignore_ascii_case("Microsoft");
        } else {
            prev_microsoft = false;
        }
    }
    false
}

/// Candidate paths of `command` in the working directory first, then each `PATH` entry (trimmed,
/// surrounding quotes removed, duplicates dropped; case-insensitive on Windows). Lazy so callers
/// never touch later `PATH` entries (such as disconnected network shares) once a match wins.
fn candidates_on_path(command: &str, windows: bool, cwd: Option<&Path>, path: Option<&OsStr>) -> impl Iterator<Item = PathBuf> {
    let raw = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let delimiter = if windows { ';' } else { ':' };
    let command = command.to_owned();
    let mut seen = HashSet::new();
    let entries: Vec<String> = cwd
        .map(|dir| dir.to_string_lossy().into_owned())
        .into_iter()
        .chain(raw.split(delimiter).map(str::to_owned))
        .map(|entry| {
            let entry = entry.trim();
            entry.strip_prefix('"').and_then(|e| e.strip_suffix('"')).unwrap_or(entry).to_owned()
        })
        .filter(|entry| !entry.is_empty())
        .collect();
    entries.into_iter().map(move |entry| Path::new(&entry).join(&command)).filter(move |candidate| {
        let key = candidate.to_string_lossy();
        seen.insert(if windows { key.to_lowercase() } else { key.into_owned() })
    })
}

/// `firstExistingPathFromPath`: the first existing match in `cwd` / `PATH`.
#[allow(clippy::disallowed_methods, reason = "runs only inside the lane job of `resolve_program_current_on`")]
fn first_on_path(command: &str, windows: bool, cwd: Option<&Path>, path: Option<&OsStr>) -> Option<PathBuf> {
    candidates_on_path(command, windows, cwd, path).find(|candidate| candidate.exists())
}

/// Known unpackaged PowerShell 7 install roots (`ProgramW6432`, `ProgramFiles`, `ProgramFiles(x86)`,
/// and `fixed_roots`). The Store alias is tried separately after these so a real install wins.
fn known_root_pwsh(env: &dyn Fn(&str) -> Option<String>, fixed_roots: &[&str], exists: &mut dyn FnMut(&Path) -> bool) -> Option<PathBuf> {
    let bases =
        [env("ProgramW6432"), env("ProgramFiles"), env("ProgramFiles(x86)")].into_iter().flatten().chain(fixed_roots.iter().map(|root| (*root).to_owned()));
    bases
        .filter(|base| !base.is_empty())
        .map(|base| PathBuf::from(base).join("PowerShell"))
        .flat_map(|base| ["7", "7-preview", "8", "9"].map(|version| base.join(version).join(PWSH)))
        .find(|candidate| exists(candidate))
}

fn store_alias_pwsh(env: &dyn Fn(&str) -> Option<String>, exists: &mut dyn FnMut(&Path) -> bool) -> Option<PathBuf> {
    env("LOCALAPPDATA")
        .filter(|local| !local.is_empty())
        .map(|local| Path::new(&local).join("Microsoft").join("WindowsApps").join(PWSH))
        .filter(|alias| exists(alias))
}

fn resolve_windows_program_with(
    cwd: Option<&Path>,
    path: Option<&OsStr>,
    env: &dyn Fn(&str) -> Option<String>,
    fixed_roots: &[&str],
    mut exists: impl FnMut(&Path) -> bool,
) -> String {
    let text = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut path_alias = None;
    for candidate in candidates_on_path(PWSH, true, cwd, path) {
        if !exists(&candidate) {
            continue;
        }
        if !is_windows_apps_path(&candidate) {
            return text(candidate);
        }
        if path_alias.is_none() {
            path_alias = Some(candidate);
        }
    }
    if let Some(installed) = known_root_pwsh(env, fixed_roots, &mut exists) {
        return text(installed);
    }
    if let Some(alias) = path_alias.or_else(|| store_alias_pwsh(env, &mut exists)) {
        return text(alias);
    }
    let system_root = env("SystemRoot").filter(|v| !v.is_empty()).or_else(|| env("WINDIR").filter(|v| !v.is_empty()));
    let bundled =
        PathBuf::from(system_root.unwrap_or_else(|| "C:\\Windows".to_owned())).join("System32").join("WindowsPowerShell").join("v1.0").join(WINDOWS_POWERSHELL);
    if exists(&bundled) {
        return text(bundled);
    }
    candidates_on_path(WINDOWS_POWERSHELL, true, cwd, path).find(|candidate| exists(candidate)).map_or_else(|| WINDOWS_POWERSHELL.to_owned(), text)
}

#[allow(clippy::disallowed_methods, reason = "runs only inside the lane job of `resolve_program_current_on`")]
fn resolve_windows_program(cwd: Option<&Path>, path: Option<&OsStr>, env: &dyn Fn(&str) -> Option<String>, fixed_roots: &[&str]) -> String {
    resolve_windows_program_with(cwd, path, env, fixed_roots, Path::exists)
}

/// The shell's program: the path `resolveShell` returns. `cwd` and `path` are the working
/// directory and `PATH` searched; `env` reads one environment variable. Probes the file system:
/// it runs in the lane job of [`resolve_program_current_on`].
#[allow(clippy::disallowed_methods, reason = "runs only inside the lane job of `resolve_program_current_on`")]
pub fn resolve_program(windows: bool, cwd: Option<&Path>, path: Option<&OsStr>, env: &dyn Fn(&str) -> Option<String>) -> String {
    let text = |p: PathBuf| p.to_string_lossy().into_owned();
    if !windows {
        return POSIX_BASH_PATHS
            .iter()
            .map(PathBuf::from)
            .find(|candidate| candidate.exists())
            .or_else(|| first_on_path("bash", false, cwd, path))
            .map_or_else(|| "/bin/sh".to_owned(), text);
    }
    resolve_windows_program(cwd, path, env, &WINDOWS_FIXED_PWSH_ROOTS)
}

/// The program's file name (`pwsh.exe`, `powershell.exe`, `bash`).
pub fn name_of(program: &str) -> String {
    Path::new(program).file_name().map_or_else(|| program.to_owned(), |name| name.to_string_lossy().into_owned())
}

/// The program for this process, probed as a job of `lane`.
pub async fn resolve_program_current_on(lane: impl LaneToken) -> std::io::Result<String> {
    let job = lane
        .submit(&CancellationToken::new(), |_lane| {
            resolve_program(cfg!(windows), std::env::current_dir().ok().as_deref(), std::env::var_os("PATH").as_deref(), &|name| std::env::var(name).ok())
        })
        .map_err(|_| std::io::Error::other("the lane is full"))?;
    job.await.map_err(std::io::Error::other)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "tests write their fixture files on the test thread")]
mod tests {
    use super::*;

    #[test]
    fn windows_prefers_pwsh_on_path_and_returns_its_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PWSH), b"").unwrap();
        let none = |_: &str| None;
        let program = resolve_program(true, None, Some(dir.path().as_os_str()), &none);
        assert_eq!(PathBuf::from(&program), dir.path().join(PWSH));
        assert_eq!(name_of(&program), PWSH);
    }

    #[test]
    fn windows_finds_pwsh_in_a_known_root() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("PowerShell").join("7");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join(PWSH), b"").unwrap();
        let program_files = root.path().to_string_lossy().into_owned();
        let env = |name: &str| (name == "ProgramFiles").then(|| program_files.clone());
        assert_eq!(PathBuf::from(resolve_program(true, None, None, &env)), install.join(PWSH));
    }

    #[test]
    fn windows_takes_the_bundled_5_1_before_a_powershell_on_path() {
        let root = tempfile::tempdir().unwrap();
        let bundled = root.path().join("System32").join("WindowsPowerShell").join("v1.0");
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::write(bundled.join(WINDOWS_POWERSHELL), b"").unwrap();
        let system_root = root.path().to_string_lossy().into_owned();
        let env = |name: &str| (name == "SystemRoot").then(|| system_root.clone());
        let program = resolve_program(true, None, None, &env);
        // A PowerShell 7 install on the machine running the test wins over the bundled one.
        if !program.to_lowercase().ends_with("pwsh.exe") {
            assert_eq!(PathBuf::from(program), bundled.join(WINDOWS_POWERSHELL));
        }
    }

    #[test]
    fn windows_skips_windows_apps_alias_on_path_for_real_pwsh_on_path() {
        let root = tempfile::tempdir().unwrap();
        let alias_dir = root.path().join("Microsoft").join("WindowsApps");
        let real_dir = root.path().join("PowerShell");
        std::fs::create_dir_all(&alias_dir).unwrap();
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::write(alias_dir.join(PWSH), b"").unwrap();
        std::fs::write(real_dir.join(PWSH), b"").unwrap();
        let path = format!("{};{}", alias_dir.display(), real_dir.display());
        let none = |_: &str| None;
        let program = resolve_program(true, None, Some(OsStr::new(&path)), &none);
        assert_eq!(PathBuf::from(program), real_dir.join(PWSH));
    }

    #[test]
    fn windows_skips_windows_apps_alias_on_path_for_known_root_pwsh() {
        let root = tempfile::tempdir().unwrap();
        let alias_dir = root.path().join("Microsoft").join("WindowsApps");
        let install = root.path().join("pf").join("PowerShell").join("7");
        std::fs::create_dir_all(&alias_dir).unwrap();
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(alias_dir.join(PWSH), b"").unwrap();
        std::fs::write(install.join(PWSH), b"").unwrap();
        let program_files = root.path().join("pf").to_string_lossy().into_owned();
        let env = |name: &str| (name == "ProgramW6432").then(|| program_files.clone());
        let program = resolve_program(true, None, Some(alias_dir.as_os_str()), &env);
        assert_eq!(PathBuf::from(program), install.join(PWSH));
    }

    #[test]
    fn windows_store_only_still_resolves_windows_apps_alias() {
        let root = tempfile::tempdir().unwrap();
        let local_app = root.path().join("local");
        let alias_dir = local_app.join("Microsoft").join("WindowsApps");
        let bundled = root.path().join("win").join("System32").join("WindowsPowerShell").join("v1.0");
        std::fs::create_dir_all(&alias_dir).unwrap();
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::write(alias_dir.join(PWSH), b"").unwrap();
        std::fs::write(bundled.join(WINDOWS_POWERSHELL), b"").unwrap();
        let sys_root = root.path().join("win").to_string_lossy().into_owned();
        let local_str = local_app.to_string_lossy().into_owned();

        // Store alias on PATH, no unpackaged PowerShell 7 installed.
        let env_no_local = |name: &str| (name == "SystemRoot").then(|| sys_root.clone());
        let from_path = resolve_windows_program(None, Some(alias_dir.as_os_str()), &env_no_local, &[]);
        assert_eq!(PathBuf::from(from_path), alias_dir.join(PWSH));

        // Store alias under %LOCALAPPDATA%, not on PATH.
        let env_with_local = |name: &str| match name {
            "SystemRoot" => Some(sys_root.clone()),
            "LOCALAPPDATA" => Some(local_str.clone()),
            _ => None,
        };
        let from_local = resolve_windows_program(None, None, &env_with_local, &[]);
        assert_eq!(PathBuf::from(from_local), alias_dir.join(PWSH));
    }

    #[test]
    fn windows_stops_probing_path_once_real_pwsh_is_found() {
        let root = tempfile::tempdir().unwrap();
        let alias_dir = root.path().join("Microsoft").join("WindowsApps");
        let real_dir = root.path().join("PowerShell");
        let later_share = PathBuf::from(r"\\disconnected-share\bin");
        let path = format!("{};{};{}", alias_dir.display(), real_dir.display(), later_share.display());
        let alias_exe = alias_dir.join(PWSH);
        let real_exe = real_dir.join(PWSH);
        let none = |_: &str| None;
        let mut probed = Vec::new();
        let program = resolve_windows_program_with(None, Some(OsStr::new(&path)), &none, &[], |candidate| {
            assert!(!candidate.starts_with(&later_share), "later PATH entry must not be probed: {}", candidate.display());
            probed.push(candidate.to_path_buf());
            candidate == alias_exe || candidate == real_exe
        });
        assert_eq!(PathBuf::from(program), real_exe);
        assert_eq!(probed, vec![alias_exe, real_exe]);
    }

    #[test]
    fn posix_hosts_resolve_a_bash_or_sh() {
        let program = resolve_program(false, None, None, &|_| None);
        assert!(matches!(name_of(&program).as_str(), "bash" | "sh"));
    }
}
