//! How a command reaches the child: PowerShell gets a UTF-8
//! console preamble and the `mixdog-skill-node` function (so Korean output and skill scripts work),
//! a recognised filter pipeline gets a tee that keeps the unfiltered producer output for a
//! rescue, and a POSIX bash/zsh command is delivered through the environment behind a snapshot of
//! the user's shell state. The text builders here are pure; the files and the snapshot shell are
//! run by `snapshot.rs` and `spill.rs`.

use std::sync::LazyLock;

use mixdog_js::JsRegex;
use sha2::Digest;
use sha2::Sha256;

use super::benign::split_pipeline_segments;
use super::benign::split_segments;
use super::benign::strip_probe_wrappers;
use super::benign::tokenize;

macro_rules! lazy_re {
    ($pattern:expr, $flags:expr) => {{
        static RE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static($pattern, $flags));
        &*RE
    }};
}

/// What every PowerShell run executes as its `-Command`; the script itself
/// arrives on stdin, framed by [`frame_powershell_script`] or [`frame_powershell_with_setup`].
/// Input and output (including `$OutputEncoding`) are UTF-8 before the script compiles, optional
/// setup code runs before compiling the user script (keeping line numbers 1-based), formatted
/// output flushes through `Out-Default` before any `exit`, and native `$LASTEXITCODE` is
/// preserved instead of being squashed to 1.
/// An input that ends before the length its first line declares runs nothing and exits 1: the end
/// of a part of the script is never taken for the end of all of it.
pub const POWERSHELL_BOOTSTRAP: &str = r#"$null = . ([scriptblock]::Create('$null')); [Console]::InputEncoding=[System.Text.UTF8Encoding]::new($false); [Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); $OutputEncoding=[System.Text.UTF8Encoding]::new($false); $__mixdogIn = [Console]::In.ReadToEnd(); $__mixdogAt = $__mixdogIn.IndexOf("`n"); if ($__mixdogAt -lt 1) { [Console]::Error.WriteLine('the command arrived incomplete and was not run'); exit 1 }; $__mixdogHdr = $__mixdogIn.Substring(0, $__mixdogAt).Split(' '); $__mixdogLen = 0; $__mixdogSetupLen = 0; if ($__mixdogHdr.Length -gt 2 -or -not [int]::TryParse($__mixdogHdr[0], [ref]$__mixdogLen) -or ($__mixdogIn.Length - $__mixdogAt - 1) -ne $__mixdogLen -or ($__mixdogHdr.Length -gt 1 -and (-not [int]::TryParse($__mixdogHdr[1], [ref]$__mixdogSetupLen) -or $__mixdogSetupLen -lt 0 -or $__mixdogSetupLen -gt $__mixdogLen))) { [Console]::Error.WriteLine('the command arrived incomplete and was not run'); exit 1 }; $__mixdogRest = $__mixdogIn.Substring($__mixdogAt + 1); $__mixdogIn = $null; if ($__mixdogSetupLen -gt 0) { . ([scriptblock]::Create($__mixdogRest.Substring(0, $__mixdogSetupLen))) }; $__mixdogBody = $__mixdogRest.Substring($__mixdogSetupLen); $__mixdogRest = $null; try { $__mixdogScript = [scriptblock]::Create($__mixdogBody + "`n`$__mixdogOk = `$?") } catch { [Console]::Error.WriteLine('ParserError: ' + $_.Exception.GetBaseException().Message); exit 1 }; $__mixdogBody = $null; $__mixdogOk = $null; $global:LASTEXITCODE = $null; . $__mixdogScript | Out-Default; $__mixdogEc = $global:LASTEXITCODE; if ($__mixdogOk -eq $false) { if ($null -ne $__mixdogEc -and $__mixdogEc -ne 0) { exit $__mixdogEc } else { exit 1 } } elseif ($null -eq $__mixdogOk -and $null -ne $__mixdogEc -and $__mixdogEc -ne 0) { exit $__mixdogEc } elseif ($__mixdogOk -eq $true -and $null -ne $__mixdogEc -and $__mixdogEc -ne 0) { [Console]::Error.WriteLine("[note: final `$LASTEXITCODE=$__mixdogEc]") }"#;

/// Where [`POWERSHELL_INTERACTIVE_BOOTSTRAP`] finds the framed script: its standard input is the terminal's.
pub const INTERACTIVE_SCRIPT_ENV: &str = "MIXDOG_SHELL_SCRIPT_FILE";

/// [`POWERSHELL_BOOTSTRAP`] for a run in a pseudo-terminal: the framed script comes from a file, and progress bars, which redraw
/// the top of the screen, are off.
pub static POWERSHELL_INTERACTIVE_BOOTSTRAP: LazyLock<String> = LazyLock::new(|| {
    let read = format!(
        "[System.IO.File]::ReadAllText($env:{INTERACTIVE_SCRIPT_ENV}); $env:{INTERACTIVE_SCRIPT_ENV} = $null; $ProgressPreference = 'SilentlyContinue'"
    );
    POWERSHELL_BOOTSTRAP.replacen("[Console]::In.ReadToEnd()", &read, 1)
});

pub const POWERSHELL_LAST_EXIT_MARKER_PREFIX: &str = "[note: final $LASTEXITCODE=";

/// Extracts and strips the trailing `[note: final $LASTEXITCODE=<N>]` marker line emitted by
/// [`POWERSHELL_BOOTSTRAP`] when a script exited 0 after an earlier native command failed.
pub fn extract_powershell_last_exit_code(stderr: &str) -> (String, Option<i32>) {
    let trimmed = stderr.trim_end_matches(['\r', '\n']);
    let (prefix, last_line) = match trimmed.rfind('\n') {
        Some(pos) => (&trimmed[..=pos], &trimmed[pos + 1..]),
        None => ("", trimmed),
    };
    let line = last_line.strip_suffix('\r').unwrap_or(last_line);
    if let Some(rest) = line.strip_prefix(POWERSHELL_LAST_EXIT_MARKER_PREFIX)
        && let Some(num) = rest.strip_suffix(']')
        && let Ok(code) = num.parse::<i32>()
        && code != 0
    {
        return (prefix.to_owned(), Some(code));
    }
    (stderr.to_owned(), None)
}

/// `script` as [`POWERSHELL_BOOTSTRAP`] takes it: its length in UTF-16 code units (what .NET counts
/// once it has decoded the input, and JavaScript's `length`) on a line of its own, then the script.
pub fn frame_powershell_script(script: &str) -> String {
    let mut framed = format!("{}\n", script.encode_utf16().count());
    framed.push_str(script);
    framed
}

/// `setup` + `script` as [`POWERSHELL_BOOTSTRAP`] takes them: `setup` runs in its own scriptblock
/// before `script` compiles, so `script` error line numbers stay 1-based.
pub fn frame_powershell_with_setup(setup: &str, script: &str) -> String {
    if setup.is_empty() {
        return frame_powershell_script(script);
    }
    let setup_len = setup.encode_utf16().count();
    let total_len = setup_len + script.encode_utf16().count();
    let mut framed = format!("{total_len} {setup_len}\n");
    framed.push_str(setup);
    framed.push_str(script);
    framed
}

pub const SKILL_LAUNCHER_COMMAND: &str = "mixdog-skill-node";
const SKILL_ARGV_ENV: &str = "MIXDOG_SKILL_ARGV";
const SKILL_ARGV_TAG: &str = "mixdog1";

/// The runtime a skill script is handed to: this daemon's executable on the skill entry.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkillRuntime {
    /// Node's `process.platform` of the host (`win32`, `linux`, `darwin`).
    pub platform: String,
    pub interpreter: String,
    pub entry: String,
    /// Electron's node mode (`ELECTRON_RUN_AS_NODE`) is set for the one child.
    pub electron: bool,
}

pub(super) use mixdog_core_api::domain::command::ps_quote;
use mixdog_core_api::domain::command::{batch_quote, posix_quote};

/// One-line PowerShell definition of `mixdog-skill-node`, prepended to every PowerShell command.
pub fn render_powershell_skill_function(rt: &SkillRuntime) -> String {
    let mut names = vec![SKILL_ARGV_ENV];
    let mut values = vec!["$__mxa"];
    if rt.electron {
        names.push("ELECTRON_RUN_AS_NODE");
        values.push("'1'");
    }
    let saves = names.iter().enumerate().map(|(i, n)| format!("$__mxo{i} = $env:{n}")).collect::<Vec<_>>().join("; ");
    let sets: Vec<String> = names.iter().enumerate().map(|(i, n)| format!("$env:{n} = {};", values[i])).collect();
    let restores = names.iter().enumerate().map(|(i, n)| format!("$env:{n} = $__mxo{i}")).collect::<Vec<_>>().join("; ");
    let mut guarded = vec!["try {".to_owned()];
    guarded.extend(sets);
    guarded.push(format!("& {} {}", ps_quote(&rt.interpreter), ps_quote(&rt.entry)));
    guarded.push("} finally {".to_owned());
    guarded.push(restores);
    guarded.push("}".to_owned());
    let body = [
        format!("$__mxa = '{SKILL_ARGV_TAG}'"),
        "foreach ($__mxv in $args) { foreach ($__mxe in @($__mxv)) { if ($null -ne $__mxe) { $__mxa += ',' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes([string]$__mxe)) } } }".to_owned(),
        saves,
        guarded.join(" "),
        "if ($LASTEXITCODE) { exit $LASTEXITCODE }".to_owned(),
    ];
    format!("function {SKILL_LAUNCHER_COMMAND} {{ {} }}", body.join("; "))
}

/// The sh launcher: Electron node mode is set only inside it, for the one child it execs.
pub fn render_posix_skill_launcher(rt: &SkillRuntime) -> String {
    let mut lines = vec!["#!/bin/sh".to_owned(), "# Mixdog skill-script launcher, generated for one installation. Do not edit.".to_owned()];
    if rt.electron {
        lines.push("ELECTRON_RUN_AS_NODE=1".to_owned());
        lines.push("export ELECTRON_RUN_AS_NODE".to_owned());
    }
    lines.push(format!("exec {} {} \"$@\"", posix_quote(&rt.interpreter), posix_quote(&rt.entry)));
    format!("{}\n", lines.join("\n"))
}

/// The `.cmd` launcher, same contract as the sh launcher.
pub fn render_windows_skill_launcher(rt: &SkillRuntime) -> String {
    // cmd decodes a batch file in the console code page line by line, so a non-ASCII path needs
    // UTF-8 for the lines after chcp; the caller's code page is restored before exit.
    let unicode = !format!("{}{}", rt.interpreter, rt.entry).is_ascii();
    let mut lines = vec![
        "@echo off".to_owned(),
        "rem Mixdog skill-script launcher, generated for one installation. Do not edit.".to_owned(),
        "setlocal EnableExtensions DisableDelayedExpansion".to_owned(),
    ];
    if unicode {
        lines.push("for /f \"tokens=2 delims=:.\" %%C in ('chcp') do set \"MIXDOG_SKILL_CP=%%C\"".to_owned());
        lines.push("chcp 65001 >nul".to_owned());
    }
    if rt.electron {
        lines.push("set \"ELECTRON_RUN_AS_NODE=1\"".to_owned());
    }
    lines.push(format!("{} {} %*", batch_quote(&rt.interpreter), batch_quote(&rt.entry)));
    lines.push("set \"MIXDOG_SKILL_EXIT=%ERRORLEVEL%\"".to_owned());
    if unicode {
        lines.push("if defined MIXDOG_SKILL_CP chcp %MIXDOG_SKILL_CP% >nul".to_owned());
    }
    lines.push("exit /b %MIXDOG_SKILL_EXIT%".to_owned());
    format!("{}\r\n", lines.join("\r\n"))
}

/// The launcher files of a runtime: the sh script everywhere, plus the `.cmd` on Windows.
pub fn skill_launcher_files(rt: &SkillRuntime) -> Vec<(String, String)> {
    let mut files = vec![(SKILL_LAUNCHER_COMMAND.to_owned(), render_posix_skill_launcher(rt))];
    if rt.platform == "win32" {
        files.push((format!("{SKILL_LAUNCHER_COMMAND}.cmd"), render_windows_skill_launcher(rt)));
    }
    files
}

/// The private per-installation launcher directory under the data dir.
pub fn skill_launcher_dir(rt: &SkillRuntime, data_dir: &str) -> String {
    let key = serde_json::json!([rt.platform, rt.interpreter, rt.entry, rt.electron]).to_string();
    let hex: String = Sha256::digest(key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let sep = if rt.platform == "win32" { '\\' } else { '/' };
    let base = data_dir.trim_end_matches(['/', '\\']);
    format!("{base}{sep}skill-launchers{sep}{hex}")
}

// ---- filter-swallow rescue (shell-analysis.mjs buildPowerShellFilterTeePlan) ----

const PURE_FILTER_HEADS: [&str; 9] = ["select-string", "sls", "select-object", "select", "where-object", "where", "foreach-object", "%", "findstr"];

fn tee_stage_head(tokens: &[String]) -> String {
    let lower = tokens.first().map_or(String::new(), |t| t.to_lowercase());
    let base = lower.rsplit(['\\', '/']).next().unwrap_or("");
    base.strip_suffix(".exe").unwrap_or(base).to_owned()
}

/// The splitters are not grouping-aware, so a `;` or `|` inside (), {} or [] would be cut
/// mid-group and the rewrite would break the parse.
fn grouping_balanced(text: &str) -> bool {
    let mut stack: Vec<char> = Vec::new();
    let (mut quote, mut escaped) = (None::<char>, false);
    for ch in text.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' | '{' | '[' => stack.push(ch),
            ')' | '}' | ']' => {
                let open = match ch {
                    ')' => '(',
                    '}' => '{',
                    _ => '[',
                };
                if stack.pop() != Some(open) {
                    return false;
                }
            }
            _ => {}
        }
    }
    stack.is_empty() && quote.is_none()
}

fn stage_redirects_to_file(tokens: &[String]) -> bool {
    tokens.iter().enumerate().any(|(i, t)| (t == ">" || t == ">>") && !tokens.get(i + 1).map_or("", String::as_str).starts_with('&'))
}

/// A recognised filter pipeline rewritten to spill its unfiltered producer stream.
#[derive(Debug, PartialEq, Eq)]
pub struct TeePlan {
    pub command: String,
    pub tee_path: String,
}

/// Applies only to the exactly-recognised shape (single line, no
/// backticks / `$(…)` / here-strings, ≥ 2 stages, stage 0 not a filter, the rest all pure
/// filters, no file redirects); any ambiguity returns `None` and the command runs untouched.
/// `token` is 8 hex characters; the spill file is `<tmp_dir><sep>mixdog-tee-<token>.log`.
pub fn build_powershell_filter_tee_plan(command: &str, token: &str, tmp_dir: &str, sep: char) -> Option<TeePlan> {
    let (head, stages) = recognise_filter_pipeline(command)?;
    let tee_path = format!("{tmp_dir}{sep}mixdog-tee-{token}.log");
    if tee_path.contains('\'') {
        return None;
    }
    let exit_ref = format!("$__mixdogProducerExit{token}");
    let producer = format!("& {{ $global:LASTEXITCODE = 0; {}; {exit_ref}.Value = $global:LASTEXITCODE }}", stages[0]);
    let rewritten = format!(
        "{head}{exit_ref} = [ref]0; {producer} | Tee-Object -FilePath '{tee_path}' | {}; if ({exit_ref}.Value -ne 0) {{ $global:LASTEXITCODE = {exit_ref}.Value; return }}",
        stages[1..].join(" | ")
    );
    Some(TeePlan { command: rewritten, tee_path })
}

/// The text before the last statement and the stages of its pipeline, when it is a producer piped through pure filters.
fn recognise_filter_pipeline(command: &str) -> Option<(&str, Vec<String>)> {
    if mixdog_js::js_trim(command).is_empty()
        || command.contains(['\r', '\n'])
        || lazy_re!(r"tee-object", "i").is_match(command)
        || lazy_re!(r#"[`]|\$\(|\$\{|@['"]|<\(|>\("#, "").is_match(command)
    {
        return None;
    }
    let segments = split_segments(command);
    let last = segments.last()?;
    let trimmed = mixdog_js::js_trim_end(command);
    if !trimmed.ends_with(last.as_str()) {
        return None;
    }
    let head = &trimmed[..trimmed.len() - last.len()];
    if !grouping_balanced(last) || !grouping_balanced(head) {
        return None;
    }
    // Behind `&&` / `||` the rewrite's leading assignment is not a pipeline.
    if lazy_re!(r"(?:&&|\|\|)\s*$", "").is_match(head) {
        return None;
    }
    let stages = split_pipeline_segments(last);
    if stages.len() < 2 {
        return None;
    }
    let mut tokenized = Vec::new();
    for stage in &stages {
        if !grouping_balanced(stage) {
            return None;
        }
        let tokens = tokenize(stage)?;
        if tokens.is_empty() || stage_redirects_to_file(&tokens) {
            return None;
        }
        let stripped = strip_probe_wrappers(tokens);
        if stripped.is_empty() {
            return None;
        }
        tokenized.push(stripped);
    }
    if PURE_FILTER_HEADS.contains(&tee_stage_head(&tokenized[0]).as_str()) {
        return None;
    }
    if tokenized[1..].iter().any(|t| !PURE_FILTER_HEADS.contains(&tee_stage_head(t).as_str())) {
        return None;
    }
    Some((head, stages))
}

/// The tail of a tee spill (BOM-sniffed: Windows PowerShell 5.1 writes UTF-16LE, pwsh 7 UTF-8),
/// `None` when empty.
pub fn decode_tee_capture(bytes: &[u8], utf16: bool) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let text = if utf16 {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    let text = text.strip_prefix('\u{feff}').map_or(text.clone(), str::to_owned);
    (!mixdog_js::js_trim(&text).is_empty()).then_some(text)
}

/// The note appended when a failed run's trailing filters matched nothing.
pub fn filter_rescue_note(tail: &str) -> String {
    format!(
        "\n\n[filter-swallowed output rescue] the command failed but its trailing filter(s) matched nothing, so the visible output was empty. Unfiltered pipeline output (tail):\n{tail}"
    )
}

// ---- POSIX snapshot (shell-snapshot.mjs) ----

/// The rc file a shell's state is captured from.
pub fn config_file(shell_path: &str, home: &str) -> String {
    let lower = shell_path.to_lowercase();
    let name = if lower.contains("zsh") {
        ".zshrc"
    } else if lower.contains("bash") {
        ".bashrc"
    } else {
        ".profile"
    };
    format!("{home}{}{name}", if cfg!(windows) { '\\' } else { '/' })
}

/// The one-shot login-shell script that dumps functions, options and aliases to
/// `snapshot_file`. `config`: the rc file to source, when it exists.
pub fn snapshot_script(shell_path: &str, snapshot_file: &str, config: Option<&str>, launcher_dir: &str) -> String {
    let is_zsh = shell_path.to_lowercase().contains("zsh");
    let source_cfg = match config {
        Some(file) => format!("source {} < /dev/null 2>/dev/null || true", posix_quote(file)),
        None => "# no user config file".to_owned(),
    };
    let fn_dump = if is_zsh {
        "\n      typeset -f > /dev/null 2>&1\n      typeset +f 2>/dev/null | grep -vE '^_[^_]' | while read func; do\n        typeset -f \"$func\" >> \"$SNAPSHOT_FILE\" 2>/dev/null\n      done\n    "
    } else {
        "\n      declare -f > /dev/null 2>&1\n      declare -F 2>/dev/null | cut -d' ' -f3 | grep -vE '^_[^_]' | while read func; do\n        declare -f \"$func\" >> \"$SNAPSHOT_FILE\" 2>/dev/null\n      done\n    "
    };
    // Options are matched on their state column: a name containing "on" (monitor, onecmd) must
    // not turn an OFF option on. Job control (monitor) is never restored.
    let opt_dump = if is_zsh {
        "setopt 2>/dev/null | grep -vxE '(no)?monitor' | sed 's/^/setopt /' | head -n 1000 >> \"$SNAPSHOT_FILE\""
    } else {
        "\n      shopt -p 2>/dev/null | head -n 1000 >> \"$SNAPSHOT_FILE\"\n      set -o 2>/dev/null | awk '$2 == \"on\" && $1 != \"monitor\" {print \"set -o \" $1}' | head -n 1000 >> \"$SNAPSHOT_FILE\"\n      echo \"shopt -s expand_aliases\" >> \"$SNAPSHOT_FILE\"\n    "
    };
    let alias_dump = "\n      alias 2>/dev/null | sed 's/^alias //g' | sed 's/^/alias -- /' | head -n 1000 >> \"$SNAPSHOT_FILE\"\n  ";
    format!(
        "SNAPSHOT_FILE={snap}\n{source_cfg}\necho \"# Snapshot\" >| \"$SNAPSHOT_FILE\"\necho \"# Unset all aliases first to avoid frozen-alias issues inside functions\" >> \"$SNAPSHOT_FILE\"\necho \"unalias -a 2>/dev/null || true\" >> \"$SNAPSHOT_FILE\"\necho \"# Functions\" >> \"$SNAPSHOT_FILE\"\n{fn_dump}\necho \"# Shell options\" >> \"$SNAPSHOT_FILE\"\n{opt_dump}\necho \"# Aliases\" >> \"$SNAPSHOT_FILE\"\n{alias_dump}\n# The sourced PATH replaces the model shell's own, so it carries the\n# skill-launcher entry buildShellSpawnEnv prepends (mixdog-skill-node).\nPATH={launcher}:\"$PATH\"\n# PATH may contain $, backticks, or quotes that would re-expand if we\n# emitted it inside double quotes. Emit a shell-safe single-quoted PATH\n# export line via printf %q-style escaping inside the dump shell.\nprintf 'export PATH=' >> \"$SNAPSHOT_FILE\"\n_q=$(printf %s \"$PATH\" | sed \"s/'/'\\\\''/g\")\nprintf \"'%s'\n\" \"$_q\" >> \"$SNAPSHOT_FILE\"\nexit 0\n",
        snap = posix_quote(snapshot_file),
        launcher = posix_quote(launcher_dir),
    )
}

/// A snapshot with nothing captured (header and PATH boilerplate only) is rejected.
pub fn snapshot_has_payload(content: &str) -> bool {
    lazy_re!(r"^\s*alias\s+--\s", "m").is_match(content)
        || lazy_re!(r"^\s*[A-Za-z_][\w-]*\s*\(\s*\)\s*\{", "m").is_match(content)
        || lazy_re!(r"^\s*function\s+[A-Za-z_]", "m").is_match(content)
        || lazy_re!(r"^\s*setopt\b", "m").is_match(content)
        || lazy_re!(r"^\s*shopt\s+-s", "m").is_match(content)
        || lazy_re!(r"^\s*set\s+-o\s", "m").is_match(content)
}

/// The command with the snapshot sourced in on its own line (so the just-loaded aliases are
/// visible to it).
pub fn wrap_with_snapshot(snapshot: &str, command: &str) -> String {
    format!("source {} 2>/dev/null\n{command}", posix_quote(snapshot))
}

/// The script the shell runs: the command is delivered through the environment, not argv, so a
/// `-f` process matcher built from the command text cannot match the wrapper running it.
pub const EVAL_SCRIPT: &str = "eval \"${MIXDOG_SHELL_SCRIPT?mixdog: shell script was not delivered to the child}\"";

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(v: &serde_json::Value) -> SkillRuntime {
        SkillRuntime {
            platform: v["platform"].as_str().unwrap().to_owned(),
            interpreter: v["interpreter"].as_str().unwrap().to_owned(),
            entry: v["entry"].as_str().unwrap().to_owned(),
            electron: v["electron"].as_bool().unwrap(),
        }
    }

    #[test]
    fn a_snapshot_is_sourced_on_its_own_line() {
        assert_eq!(wrap_with_snapshot("/d/it's.sh", "ls"), "source '/d/it'\\''s.sh' 2>/dev/null\nls");
        assert_eq!(config_file("/usr/bin/zsh", "/h").ends_with(".zshrc"), true);
    }

    #[test]
    fn a_tee_capture_is_read_in_either_encoding() {
        assert_eq!(decode_tee_capture(b"", false), None);
        assert_eq!(decode_tee_capture("\u{feff}out\n".as_bytes(), false).as_deref(), Some("out\n"));
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend("hi\n".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_tee_capture(&utf16, true).as_deref(), Some("hi\n"));
        assert_eq!(decode_tee_capture(b"  \n", false), None);
        assert!(filter_rescue_note("x").ends_with("(tail):\nx"));
    }

    fn darwin_electron() -> serde_json::Value {
        serde_json::json!({ "platform": "darwin", "interpreter": "/Applications/M.app/Contents/MacOS/M", "entry": "/a b/entry.mjs", "electron": true })
    }

    #[test]
    fn a_skill_script_launcher_runs_the_entry_with_the_argument_vector_it_was_given() {
        let rt = runtime(&darwin_electron());
        assert_eq!(
            render_posix_skill_launcher(&rt),
            "#!/bin/sh\n# Mixdog skill-script launcher, generated for one installation. Do not edit.\nELECTRON_RUN_AS_NODE=1\nexport ELECTRON_RUN_AS_NODE\nexec '/Applications/M.app/Contents/MacOS/M' '/a b/entry.mjs' \"$@\"\n"
        );
        assert_eq!(
            render_windows_skill_launcher(&rt),
            "@echo off\r\nrem Mixdog skill-script launcher, generated for one installation. Do not edit.\r\nsetlocal EnableExtensions DisableDelayedExpansion\r\nset \"ELECTRON_RUN_AS_NODE=1\"\r\n\"/Applications/M.app/Contents/MacOS/M\" \"/a b/entry.mjs\" %*\r\nset \"MIXDOG_SKILL_EXIT=%ERRORLEVEL%\"\r\nexit /b %MIXDOG_SKILL_EXIT%\r\n"
        );
        assert_eq!(
            render_powershell_skill_function(&rt),
            "function mixdog-skill-node { $__mxa = 'mixdog1'; foreach ($__mxv in $args) { foreach ($__mxe in @($__mxv)) { if ($null -ne $__mxe) { $__mxa += ',' + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes([string]$__mxe)) } } }; $__mxo0 = $env:MIXDOG_SKILL_ARGV; $__mxo1 = $env:ELECTRON_RUN_AS_NODE; try { $env:MIXDOG_SKILL_ARGV = $__mxa; $env:ELECTRON_RUN_AS_NODE = '1'; & '/Applications/M.app/Contents/MacOS/M' '/a b/entry.mjs' } finally { $env:MIXDOG_SKILL_ARGV = $__mxo0; $env:ELECTRON_RUN_AS_NODE = $__mxo1 }; if ($LASTEXITCODE) { exit $LASTEXITCODE } }"
        );
        assert_eq!(skill_launcher_dir(&rt, "/data"), "/data/skill-launchers/a6d478befa15a891");
    }

    #[test]
    fn the_launcher_of_a_plain_node_runtime_does_not_ask_for_electron_mode() {
        let rt = runtime(
            &serde_json::json!({ "platform": "linux", "interpreter": "/usr/bin/node", "entry": "/opt/m/src/skill-script-entry.mjs", "electron": false }),
        );
        let posix = render_posix_skill_launcher(&rt);
        assert!(posix.contains("exec '/usr/bin/node' '/opt/m/src/skill-script-entry.mjs' \"$@\""), "{posix}");
        assert!(!posix.contains("ELECTRON_RUN_AS_NODE"), "{posix}");
        assert!(!render_powershell_skill_function(&rt).contains("ELECTRON_RUN_AS_NODE = '1'"));
        // A quote in the entry path is doubled inside the single-quoted PowerShell string.
        let quoted = runtime(
            &serde_json::json!({ "platform": "win32", "interpreter": "C:\\node\\node.exe", "entry": "C:\\it's\\skill-script-entry.mjs", "electron": false }),
        );
        assert!(render_powershell_skill_function(&quoted).contains("'C:\\it''s\\skill-script-entry.mjs'"));
    }

    #[test]
    fn a_snapshot_counts_only_when_it_captured_something() {
        for content in ["alias -- ll=ls", "foo() {\n}", "function foo", "setopt x", "shopt -s extglob", "set -o errexit", "  alias   -- a"] {
            assert!(snapshot_has_payload(content), "{content:?}");
        }
        for content in ["", "# Snapshot\nexport PATH=/x"] {
            assert!(!snapshot_has_payload(content), "{content:?}");
        }
    }

    #[test]
    fn a_pipeline_into_a_filter_keeps_the_producers_exit_status_and_a_copy_of_its_output() {
        let tee = |command: &str| build_powershell_filter_tee_plan(command, "0a1b2c3d", "TMPDIR", '\\').map(|p| p.command.replace("0a1b2c3d", "TOKEN"));
        let wrapped = |producer: &str, filters: &str| {
            format!(
                "$__mixdogProducerExitTOKEN = [ref]0; & {{ $global:LASTEXITCODE = 0; {producer}; $__mixdogProducerExitTOKEN.Value = $global:LASTEXITCODE }} | Tee-Object -FilePath 'TMPDIR\\mixdog-tee-TOKEN.log' | {filters}; if ($__mixdogProducerExitTOKEN.Value -ne 0) {{ $global:LASTEXITCODE = $__mixdogProducerExitTOKEN.Value; return }}"
            )
        };
        assert_eq!(tee("npm test 2>&1 | Select-String FAIL"), Some(wrapped("npm test 2>&1", "Select-String FAIL")));
        assert_eq!(tee("npm test 2>&1 | findstr FAIL"), Some(wrapped("npm test 2>&1", "findstr FAIL")));
        assert_eq!(tee("npm test 2>&1 | % { $_ }"), Some(wrapped("npm test 2>&1", "% { $_ }")));
        assert_eq!(tee("Get-Process | Select-String x"), Some(wrapped("Get-Process", "Select-String x")));
        // Text before the pipeline, joined by `;`, stays in front of the wrapper.
        assert_eq!(tee("cd x; npm test 2>&1 | sls FAIL | select -First 1"), Some(format!("cd x; {}", wrapped("npm test 2>&1", "sls FAIL | select -First 1"))));
    }

    #[test]
    fn a_pipeline_that_is_not_a_plain_producer_into_filters_is_not_wrapped() {
        for command in [
            "cd x && npm test 2>&1 | sls FAIL",
            "a | b",
            "npm test | Select-Object -First 5 | Out-File f",
            "npm test > out.txt | sls x",
            "npm test 2>&1 | Tee-Object x | sls y",
            "npm $(x) 2>&1 | sls y",
            "npm test\n| sls y",
            "(npm test | sls x) -join \",\"",
            "try { npm test | sls x } catch {}",
            "x 2>&1 | grep y",
            "npm test 2>&1 | sls x ; ",
            "",
        ] {
            assert_eq!(build_powershell_filter_tee_plan(command, "0a1b2c3d", "TMPDIR", '\\').map(|p| p.command), None, "{command:?}");
        }
    }

    #[test]
    fn powershell_framing_separates_setup_and_extracts_last_exit_marker() {
        assert_eq!(frame_powershell_with_setup("", "echo hi"), "7\necho hi");
        assert_eq!(frame_powershell_with_setup("function f {}", "echo hi"), "20 13\nfunction f {}echo hi");
        assert_eq!(extract_powershell_last_exit_code("warn\n[note: final $LASTEXITCODE=5]\n"), ("warn\n".to_owned(), Some(5)));
        assert_eq!(extract_powershell_last_exit_code("[note: final $LASTEXITCODE=4]\r\n"), (String::new(), Some(4)));
        assert_eq!(extract_powershell_last_exit_code("plain stderr\n"), ("plain stderr\n".to_owned(), None));
    }
    #[test]
    fn the_snapshot_script_dumps_functions_options_and_aliases_and_ends_with_the_sourced_path() {
        let bash = snapshot_script("/bin/bash", "/data/shell-snapshots/snapshot-x.sh", Some("/home/u/.bashrc"), "/data/skill-launchers/ab");
        assert!(bash.starts_with("SNAPSHOT_FILE='/data/shell-snapshots/snapshot-x.sh'\nsource '/home/u/.bashrc' < /dev/null 2>/dev/null || true\necho \"# Snapshot\" >| \"$SNAPSHOT_FILE\"\n"), "{bash}");
        assert!(bash.contains("declare -F 2>/dev/null") && bash.contains("shopt -p 2>/dev/null | head -n 1000"), "{bash}");
        let zsh = snapshot_script("/usr/bin/zsh", "/data/shell-snapshots/snapshot-x.sh", None, "/data/skill-launchers/ab");
        assert!(zsh.starts_with("SNAPSHOT_FILE='/data/shell-snapshots/snapshot-x.sh'\n# no user config file\n"), "{zsh}");
        assert!(
            zsh.contains("typeset +f 2>/dev/null") && zsh.contains("setopt 2>/dev/null | grep -vxE '(no)?monitor' | sed 's/^/setopt /' | head -n 1000"),
            "{zsh}"
        );
        // The sourced PATH keeps the skill launcher first and is written back single-quoted.
        for script in [&bash, &zsh] {
            assert!(script.contains("\nPATH='/data/skill-launchers/ab':\"$PATH\"\n"), "{script}");
            assert!(script.contains("printf 'export PATH=' >> \"$SNAPSHOT_FILE\""), "{script}");
            assert!(script.ends_with("exit 0\n"), "{script}");
        }
    }
}
