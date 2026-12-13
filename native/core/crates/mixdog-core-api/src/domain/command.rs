//! Finding a program on `PATH` and encoding Windows batch scripts (`.cmd`/`.bat`) for `cmd.exe`.
//! A bare name resolves through `PATH`/`PATHEXT`, and on Windows the process launcher runs
//! `.cmd`/`.bat` targets through `cmd.exe` with batch-safe command-line quoting rather than
//! MSVCRT argv quoting.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

/// `cmd.exe` switches for running a `.cmd`/`.bat` file: command extensions on (required for
/// `%cd:~,%` percent neutralization), delayed expansion off (keeps `!` literal), no AutoRun,
/// and deterministic outer-quote stripping (`/S /C`).
pub const WINDOWS_BATCH_SWITCHES: [&str; 5] = ["/E:ON", "/V:OFF", "/D", "/S", "/C"];

/// Maximum command-line length `cmd.exe` accepts (UTF-16 code units, excluding trailing NUL).
pub const WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16: usize = 8191;

/// Whether `program` resolves to a Windows batch script (`.cmd`/`.bat`), including trailing
/// ASCII spaces or dots that Windows strips before dispatch.
pub fn is_windows_batch_script(program: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let trimmed = program.trim_end_matches([' ', '.']);
    Path::new(trimmed).extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn contains_forbidden_batch_char(value: &str) -> bool {
    value.contains(['\0', '\r', '\n'])
}

fn push_percent_neutralized(out: &mut String, ch: char) {
    if ch == '%' {
        // `%cd:~,%` expands to empty under `/E:ON`, preventing `%VAR%` expansion even inside quotes.
        out.push_str("%%cd:~,%");
    } else {
        out.push(ch);
    }
}

fn needs_batch_quotes(arg: &str) -> bool {
    const SAFE_ASCII: &[u8] = b"#$*+-./:?@\\_";
    arg.is_empty()
        || arg.ends_with('\\')
        || arg.chars().any(|c| if c.is_ascii() { !(c.is_ascii_alphanumeric() || SAFE_ASCII.contains(&(c as u8))) } else { c.is_whitespace() || c.is_control() })
}

/// Encodes the command tail passed after `cmd.exe /E:ON /V:OFF /D /S /C` for a `.cmd`/`.bat`
/// script and its argument vector. Refuses values containing NUL, CR, LF, or an unquotable
/// script path (`""`, containing `"`, or ending with `\`).
pub fn encode_windows_batch_command(script: &str, args: &[String]) -> Result<String, String> {
    if script.is_empty() {
        return Err("Windows batch script path is empty".to_owned());
    }
    if contains_forbidden_batch_char(script) {
        return Err("Windows batch script path cannot contain NUL or newline characters".to_owned());
    }
    if script.contains('"') || script.ends_with(['\\', '/']) {
        return Err("Windows batch script path cannot contain quotes or end with a path separator".to_owned());
    }
    let mut tail = String::from("\"\"");
    for ch in script.chars() {
        push_percent_neutralized(&mut tail, ch);
    }
    tail.push('"');
    for arg in args {
        if contains_forbidden_batch_char(arg) {
            return Err("Windows batch argument cannot contain NUL or newline characters".to_owned());
        }
        tail.push(' ');
        let quote = needs_batch_quotes(arg);
        if quote {
            tail.push('"');
        }
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => {
                    backslashes += 1;
                    tail.push('\\');
                }
                '"' => {
                    // Double preceding backslashes for MSVCRT and double the quote so `cmd.exe`
                    // closes and immediately reopens quoting without exposing following chars.
                    tail.extend(std::iter::repeat_n('\\', backslashes));
                    tail.push_str("\"\"");
                    backslashes = 0;
                }
                other => {
                    backslashes = 0;
                    push_percent_neutralized(&mut tail, other);
                }
            }
        }
        if quote {
            tail.extend(std::iter::repeat_n('\\', backslashes));
            tail.push('"');
        }
    }
    tail.push('"');
    if tail.encode_utf16().count() > WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16 {
        return Err(format!("Windows batch command line exceeds cmd.exe's {WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16}-character limit"));
    }
    Ok(tail)
}

/// The program and arguments to hand to the process manager. On Windows, `.cmd`/`.bat` targets
/// stay unwrapped so the process launcher builds a batch-safe `cmd.exe` command line.
pub fn spawn_form(program: &str, args: &[String]) -> (String, Vec<String>) {
    (program.to_owned(), args.to_vec())
}

fn path_dirs(env: Option<&HashMap<String, String>>) -> Vec<PathBuf> {
    let value = env
        .and_then(|e| e.iter().find(|(k, _)| if cfg!(windows) { k.eq_ignore_ascii_case("PATH") } else { k.as_str() == "PATH" }).map(|(_, v)| v.clone()))
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    // Ignore empty and relative PATH entries so bare tool lookups never resolve inside a repo CWD.
    std::env::split_paths(&value).filter(|p| p.is_absolute()).collect()
}

fn pathext_value(env: Option<&HashMap<String, String>>) -> String {
    env.and_then(|e| e.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATHEXT")).map(|(_, v)| v.clone()))
        .or_else(|| std::env::var("PATHEXT").ok())
        .filter(|v| !mixdog_js::js_trim(v).is_empty())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
}

fn executable_candidates(name: &str, env: Option<&HashMap<String, String>>) -> Vec<String> {
    if !cfg!(windows) || Path::new(name).extension().is_some() {
        return vec![name.to_owned()];
    }
    pathext_value(env)
        .split(';')
        .map(mixdog_js::js_trim)
        .filter(|e| !e.is_empty())
        .map(|e| if e.starts_with('.') { format!("{name}{}", e.to_lowercase()) } else { format!("{name}.{}", e.to_lowercase()) })
        .collect()
}

fn name_key(value: &str) -> String {
    if cfg!(windows) { value.to_lowercase() } else { value.to_owned() }
}

/// One PATH's directory listings, read once per directory on first use, for a batch of
/// [`which`] lookups: a name on no directory costs no filesystem call at all.
pub struct PathIndex {
    pub dirs: Vec<PathBuf>,
    listings: Mutex<HashMap<PathBuf, Option<HashSet<String>>>>,
}

impl PathIndex {
    pub fn new(env: Option<&HashMap<String, String>>) -> Self {
        Self { dirs: path_dirs(env), listings: Mutex::default() }
    }

    #[allow(clippy::disallowed_methods, reason = "runs as a lane job: every caller reaches `which` from a lane body")]
    fn has(&self, dir: &Path, candidate: &str) -> bool {
        let mut listings = self.listings.lock().unwrap();
        let names = listings.entry(dir.to_owned()).or_insert_with(|| {
            // Unlistable (no list permission, gone): probe it per candidate instead.
            std::fs::read_dir(dir).ok().map(|rd| rd.filter_map(|e| e.ok()).map(|e| name_key(&e.file_name().to_string_lossy())).collect())
        });
        names.as_ref().is_none_or(|n| n.contains(&name_key(candidate)))
    }
}

/// First match for `name` on PATH (`env`'s, else the process's), or `None`. A pure
/// filesystem lookup, no spawn. Blocking: call it from a lane job.
#[allow(clippy::disallowed_methods, reason = "runs as a lane job: every caller reaches `which` from a lane body")]
pub fn which(name: &str, env: Option<&HashMap<String, String>>, index: Option<&PathIndex>) -> Option<PathBuf> {
    let bin = mixdog_js::js_trim(name);
    if bin.is_empty() {
        return None;
    }
    if Path::new(bin).is_absolute() || bin.contains('/') || bin.contains('\\') || (cfg!(windows) && bin.contains(':')) {
        return Path::new(bin).exists().then(|| PathBuf::from(bin));
    }
    let owned;
    let dirs = match index {
        Some(i) => &i.dirs,
        None => {
            owned = path_dirs(env);
            &owned
        }
    };
    let candidates = executable_candidates(bin, env);
    for dir in dirs {
        for candidate in &candidates {
            if index.is_some_and(|i| !i.has(dir, candidate)) {
                continue;
            }
            let full = dir.join(candidate);
            if std::fs::metadata(&full).is_ok_and(|m| m.is_file()) {
                return Some(full);
            }
        }
    }
    None
}

/// A POSIX shell single-quoted word yielding `value`: each `'` closes the quote, is escaped, and reopens it.
pub fn posix_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// A `cmd.exe` double-quoted word yielding `value` in a batch file: each `%` doubled.
pub fn batch_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('%', "%%"))
}

/// A PowerShell single-quoted literal yielding `value`: each `'` doubled, and each typographic single quote, which
/// PowerShell also reads as a quote character.
pub fn ps_quote(value: &str) -> String {
    let mut out = String::from("'");
    for c in value.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods, reason = "test setup: builds a real PATH directory on the test thread")]
    fn which_finds_files_on_a_supplied_path_through_the_index() {
        let dir = std::env::temp_dir().join(format!("mixdog-which-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = if cfg!(windows) { "tool.exe" } else { "tool" };
        std::fs::write(dir.join(name), b"x").unwrap();
        if cfg!(windows) {
            std::fs::write(dir.join("tool"), b"#!/bin/sh\n").unwrap();
            std::fs::write(dir.join("posix-only"), b"#!/bin/sh\n").unwrap();
        }
        let env = HashMap::from([("PATH".to_owned(), dir.to_string_lossy().into_owned())]);
        let index = PathIndex::new(Some(&env));
        assert_eq!(which("tool", Some(&env), Some(&index)), Some(dir.join(name)));
        if cfg!(windows) {
            assert!(which("posix-only", Some(&env), Some(&index)).is_none());
            assert!(which("posix-only", Some(&env), None).is_none());
        }
        assert!(which("nothing-here", Some(&env), Some(&index)).is_none());
        assert!(which("", Some(&env), None).is_none());

        // Relative PATH entries must not resolve files from the current working directory.
        let cwd = std::env::current_dir().unwrap();
        let cwd_file = std::fs::read_dir(&cwd)
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.metadata().is_ok_and(|m| m.is_file()))
            .expect("current directory has at least one regular file")
            .file_name()
            .to_string_lossy()
            .into_owned();
        let abs_cwd_env = HashMap::from([("PATH".to_owned(), cwd.to_string_lossy().into_owned())]);
        assert_eq!(which(&cwd_file, Some(&abs_cwd_env), None), Some(cwd.join(&cwd_file)));
        let rel_env = HashMap::from([("PATH".to_owned(), format!(".{}", if cfg!(windows) { ";relative\\bin" } else { ":relative/bin" }))]);
        let rel_index = PathIndex::new(Some(&rel_env));
        assert_eq!(which(&cwd_file, Some(&rel_env), None), None);
        assert_eq!(which(&cwd_file, Some(&rel_env), Some(&rel_index)), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn batch_command_encoding_refuses_unpassable_values_and_overlong_lines() {
        let args = vec!["--version".to_owned(), "a&calc".to_owned(), "%COMSPEC%".to_owned(), "\"&whoami".to_owned(), "".to_owned()];
        assert!(encode_windows_batch_command("C:\\Program Files\\nodejs\\npm.cmd", &args).is_ok());
        assert!(encode_windows_batch_command("", &[]).is_err());
        assert!(encode_windows_batch_command("C:\\x\\a.cmd", &["a\nb".to_owned()]).is_err());
        assert!(encode_windows_batch_command("C:\\x\\a.cmd", &["a\rb".to_owned()]).is_err());
        assert!(encode_windows_batch_command("C:\\x\\a.cmd", &["a\0b".to_owned()]).is_err());
        assert!(encode_windows_batch_command("C:\\x\\bad\".cmd", &[]).is_err());
        assert!(encode_windows_batch_command("C:\\x\\dir\\", &[]).is_err());
        assert!(encode_windows_batch_command("C:/x/dir/", &[]).is_err());
        assert!(encode_windows_batch_command("C:\\x\\a.cmd", &["x".repeat(WINDOWS_BATCH_MAX_COMMAND_LINE_UTF16)]).is_err());
        assert_eq!(spawn_form("C:/x/yarn.cmd", &args), ("C:/x/yarn.cmd".to_owned(), args));
    }
}

#[cfg(test)]
mod quote_tests {
    use super::{batch_quote, posix_quote, ps_quote};

    #[test]
    fn each_shell_reads_its_quoted_word_back_as_the_value() {
        let cases = [
            ("", "''", "\"\"", "''"),
            (" ", "' '", "\" \"", "' '"),
            ("plain", "'plain'", "\"plain\"", "'plain'"),
            ("it's", "'it'\\''s'", "\"it's\"", "'it''s'"),
            ("''", "''\\'''\\'''", "\"''\"", "''''''"),
            ("100% \"x\"", "'100% \"x\"'", "\"100%% \"x\"\"", "'100% \"x\"'"),
            ("$HOME `id` \\n", "'$HOME `id` \\n'", "\"$HOME `id` \\n\"", "'$HOME `id` \\n'"),
            (
                "\u{2018}a\u{2019}\u{201a}\u{201b}",
                "'\u{2018}a\u{2019}\u{201a}\u{201b}'",
                "\"\u{2018}a\u{2019}\u{201a}\u{201b}\"",
                "'\u{2018}\u{2018}a\u{2019}\u{2019}\u{201a}\u{201a}\u{201b}\u{201b}'",
            ),
            ("é\n", "'é\n'", "\"é\n\"", "'é\n'"),
        ];
        for (value, posix, batch, powershell) in cases {
            assert_eq!(posix_quote(value), posix, "{value:?}");
            assert_eq!(batch_quote(value), batch, "{value:?}");
            assert_eq!(ps_quote(value), powershell, "{value:?}");
        }
    }
}
