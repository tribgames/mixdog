//! What a spawn request means as a program, arguments and environment.

use std::ffi::OsString;
#[cfg(unix)]
use std::process::Command;

#[cfg(windows)]
use mixdog_core_api::domain::command::WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16;
#[cfg(windows)]
use mixdog_core_api::domain::command::WINDOWS_BATCH_SWITCHES;
#[cfg(windows)]
use mixdog_core_api::domain::command::encode_windows_batch_command;
#[cfg(windows)]
use mixdog_core_api::domain::command::is_windows_batch_script;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::ProcessError;

/// A resolved command line.
pub(crate) struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// Windows `cmd`: text appended to the command line as is, because `cmd /s /c` parses its own
    /// quoting. Only the Windows spawn paths read it.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub raw_tail: Option<String>,
}

fn shell_stem(shell: &str) -> String {
    let file = shell.rsplit(['\\', '/']).next().unwrap_or(shell);
    let lower = file.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

#[cfg(windows)]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
}

#[cfg(windows)]
fn windows_directory(get: unsafe extern "system" fn(*mut u16, u32) -> u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    let mut buffer = vec![0u16; 260];
    loop {
        let length = unsafe { get(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        match length {
            0 => return None,
            n if n < buffer.len() => return Some(std::path::PathBuf::from(OsString::from_wide(&buffer[..n]))),
            n => buffer.resize(n, 0),
        }
    }
}

#[cfg(windows)]
fn system_cmd_exe() -> Result<String, ProcessError> {
    let mut path = windows_directory(GetSystemDirectoryW)
        .ok_or_else(|| ProcessError::Io { os_code: std::io::Error::last_os_error().raw_os_error() })?;
    path.push("cmd.exe");
    path.into_os_string()
        .into_string()
        .map_err(|_| ProcessError::InvalidArgument { reason: "Windows system directory path is not valid UTF-8".to_owned() })
}

#[cfg(windows)]
fn child_lookup_env(env: &[(OsString, OsString)]) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::with_capacity(env.len() + 1);
    let mut has_path = false;
    for (k, v) in env {
        let key = k.to_string_lossy().into_owned();
        if key.eq_ignore_ascii_case("PATH") {
            has_path = true;
        }
        map.insert(key, v.to_string_lossy().into_owned());
    }
    if !has_path {
        // Respect a child environment that omitted or removed PATH instead of falling back to the host's.
        map.insert("PATH".to_owned(), String::new());
    }
    map
}

/// Whether `winspawn::resolve_program` would already resolve bare `program` (typically as
/// `<program>.exe`), so an earlier `.cmd`/`.bat` on `PATH` does not hijack an existing `.exe`.
#[cfg(windows)]
fn resolves_directly_via_winspawn(program: &str, env: &[(OsString, OsString)]) -> bool {
    use std::path::Path;

    if program.is_empty() {
        return false;
    }
    let file = if program.contains('.') { program.to_owned() } else { format!("{program}.exe") };
    let child_path = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v);
    let directories = child_path
        .into_iter()
        .flat_map(|paths| std::env::split_paths(paths).collect::<Vec<_>>())
        .filter(|dir| !dir.as_os_str().is_empty())
        .chain(std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)))
        .chain(windows_directory(GetSystemDirectoryW))
        .chain(windows_directory(GetWindowsDirectoryW))
        .chain(
            std::env::var_os("PATH")
                .into_iter()
                .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
                .filter(|dir| !dir.as_os_str().is_empty()),
        );
    directories
        .map(|dir| dir.join(&file))
        .any(|candidate| std::fs::symlink_metadata(&candidate).is_ok() && std::path::absolute(&candidate).is_ok())
}

/// Resolves a Windows `CommandSpec::Argv` program to an absolute batch script path when it targets
/// a `.cmd`/`.bat` (directly, via an explicit relative path against the manager's current directory
/// just like `winspawn::resolve_program`, or via `PATHEXT` lookup on absolute `PATH` entries when
/// `winspawn::resolve_program` would not find an `.exe`). Never resolves bare names against the
/// working directory or relative `PATH` entries, and refuses drive-relative forms (`C:foo.cmd`).
#[cfg(windows)]
fn resolve_windows_batch_script(program: &str, env: &[(OsString, OsString)]) -> Result<Option<String>, ProcessError> {
    use std::path::Path;

    let looks_like_batch = is_windows_batch_script(program);
    let path = Path::new(program);

    if path.is_absolute() {
        if !looks_like_batch {
            return Ok(None);
        }
        // Validate forbidden characters before probing disk so unsafe paths report InvalidArgument.
        encode_windows_batch_command(program, &[]).map_err(|reason| ProcessError::InvalidArgument { reason })?;
        if std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
            return Ok(Some(program.to_owned()));
        }
        return Err(ProcessError::ProgramNotFound { program: program.to_owned() });
    }

    if program.contains(':') {
        if looks_like_batch {
            return Err(ProcessError::InvalidArgument { reason: "Windows batch script path cannot be drive-relative".to_owned() });
        }
        return Ok(None);
    }

    if program.contains(['/', '\\']) {
        if !looks_like_batch {
            return Ok(None);
        }
        encode_windows_batch_command(program, &[]).map_err(|reason| ProcessError::InvalidArgument { reason })?;
        // Resolve explicit relative paths against the manager's current directory, matching `winspawn::resolve_program`.
        let abs = std::path::absolute(path).map_err(|e| ProcessError::Io { os_code: e.raw_os_error() })?;
        let abs_str = abs
            .clone()
            .into_os_string()
            .into_string()
            .map_err(|_| ProcessError::InvalidArgument { reason: "resolved Windows batch script path is not valid UTF-8".to_owned() })?;
        encode_windows_batch_command(&abs_str, &[]).map_err(|reason| ProcessError::InvalidArgument { reason })?;
        if std::fs::metadata(&abs).is_ok_and(|m| m.is_file()) {
            return Ok(Some(abs_str));
        }
        return Err(ProcessError::ProgramNotFound { program: program.to_owned() });
    }

    if looks_like_batch {
        encode_windows_batch_command(program, &[]).map_err(|reason| ProcessError::InvalidArgument { reason })?;
    } else if resolves_directly_via_winspawn(program, env) {
        return Ok(None);
    }
    let env_map = child_lookup_env(env);
    if let Some(found) = mixdog_core_api::domain::command::which(program, Some(&env_map), None) {
        let resolved = found
            .into_os_string()
            .into_string()
            .map_err(|_| ProcessError::InvalidArgument { reason: "resolved Windows batch script path is not valid UTF-8".to_owned() })?;
        if is_windows_batch_script(&resolved) {
            return Ok(Some(resolved));
        }
        return Ok(None);
    }
    if looks_like_batch {
        return Err(ProcessError::ProgramNotFound { program: program.to_owned() });
    }
    Ok(None)
}

impl Launch {
    pub fn of(command: &CommandSpec, default_shell: &str, #[cfg_attr(not(windows), allow(unused_variables))] env: &[(OsString, OsString)]) -> Result<Self, ProcessError> {
        match command {
            CommandSpec::Argv { program, args } => {
                #[cfg(windows)]
                if let Some(script) = resolve_windows_batch_script(program, env)? {
                    let shell = system_cmd_exe()?;
                    let tail = encode_windows_batch_command(&script, args).map_err(|reason| ProcessError::InvalidArgument { reason })?;
                    let launch = Self {
                        program: shell,
                        args: WINDOWS_BATCH_SWITCHES.iter().map(|s| (*s).to_owned()).collect(),
                        raw_tail: Some(tail),
                    };
                    if launch.command_line().encode_utf16().count() > WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16 {
                        return Err(ProcessError::InvalidArgument {
                            reason: format!("Windows batch command line exceeds cmd.exe's {WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16}-character limit"),
                        });
                    }
                    return Ok(launch);
                }
                Ok(Self { program: program.clone(), args: args.clone(), raw_tail: None })
            }
            CommandSpec::Shell { script, shell } => {
                let shell = shell.as_deref().unwrap_or(default_shell);
                Ok(match shell_stem(shell).as_str() {
                    "cmd" => Self { program: shell.to_owned(), args: vec!["/d".into(), "/s".into(), "/c".into()], raw_tail: Some(format!("\"{script}\"")) },
                    "powershell" | "pwsh" => Self {
                        program: shell.to_owned(),
                        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"].iter().map(|a| (*a).to_owned()).chain([script.clone()]).collect(),
                        raw_tail: None,
                    },
                    _ => Self { program: shell.to_owned(), args: vec!["-c".into(), script.clone()], raw_tail: None },
                })
            }
        }
    }

    /// The program to report when it cannot be started.
    pub fn program(&self) -> &str {
        &self.program
    }

    #[cfg(unix)]
    pub fn command(&self, cwd: &std::path::Path, env: &[(OsString, OsString)]) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args);
        cmd.current_dir(cwd);
        cmd.env_clear();
        cmd.envs(env.iter().map(|(k, v)| (k, v)));
        cmd
    }

    /// The Windows command line `CreateProcessW` takes (MSVCRT quoting rules).
    #[cfg(windows)]
    pub fn command_line(&self) -> String {
        use crate::winspawn::quote_windows_arg;
        let mut line = quote_windows_arg(&self.program);
        for arg in &self.args {
            line.push(' ');
            line.push_str(&quote_windows_arg(arg));
        }
        if let Some(tail) = &self.raw_tail {
            line.push(' ');
            line.push_str(tail);
        }
        line
    }
}

/// The launching process's OS-proxy decision (`HANDOFF_VAR` of `system-proxy.mjs`). Node consumes
/// and deletes it (`beginAdoption`) so no descendant sees a decision that was meant for this
/// process alone; a child that is meant to get one is given it in `set`.
const SYSTEM_PROXY_HANDOFF: &str = "MIXDOG_SYSTEM_PROXY_HANDOFF";

/// The child's environment: the core's own when `inherit` (without the system-proxy handoff),
/// minus `remove`, plus `set`.
pub(crate) fn environment(spec: &EnvSpec) -> Vec<(OsString, OsString)> {
    environment_of(spec, std::env::vars_os())
}

fn environment_of(spec: &EnvSpec, own: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let same = |a: &OsString, b: &str| {
        if cfg!(windows) { a.to_string_lossy().eq_ignore_ascii_case(b) } else { a == b }
    };
    let mut env: Vec<(OsString, OsString)> = if spec.inherit { own.into_iter().filter(|(k, _)| !same(k, SYSTEM_PROXY_HANDOFF)).collect() } else { Vec::new() };
    env.retain(|(k, _)| !spec.remove.iter().any(|r| same(k, r)));
    for (key, value) in &spec.set {
        env.retain(|(k, _)| !same(k, key));
        env.push((key.into(), value.into()));
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(key: &str, value: &str) -> (OsString, OsString) {
        (key.into(), value.into())
    }

    fn spec(inherit: bool, set: &[(&str, &str)]) -> EnvSpec {
        EnvSpec { inherit, set: set.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), remove: Vec::new() }
    }

    #[test]
    fn a_child_does_not_inherit_the_launchers_system_proxy_decision_unless_it_is_given_one() {
        let own = || [pair("PATH", "/bin"), pair(SYSTEM_PROXY_HANDOFF, r#"{"proxy":null}"#)];
        let inherited = environment_of(&spec(true, &[]), own());
        assert_eq!(inherited, vec![pair("PATH", "/bin")]);
        let given = environment_of(&spec(true, &[(SYSTEM_PROXY_HANDOFF, r#"{"proxy":{"https":"http://p:1"}}"#)]), own());
        assert_eq!(given, vec![pair("PATH", "/bin"), pair(SYSTEM_PROXY_HANDOFF, r#"{"proxy":{"https":"http://p:1"}}"#)]);
    }
}
