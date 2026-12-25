//! Shell integration for terminals Mixdog spawns itself: the shell is started with Mixdog's own
//! startup code (an encoded command, an init file, or a private ZDOTDIR) that first loads the
//! user's usual profile files and then prints the prompt and command markers `markers.rs` reads.
//! Nothing outside Mixdog's data directory is written. Shells and argument lists that cannot be
//! integrated are spawned unchanged and report no activity.

use std::path::Path;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Integration {
    Powershell,
    Bash,
    Zsh,
    Cmd,
}

/// A shell and its arguments, as the picker hands them over.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SpawnProfile {
    /// Profile id when resolved from the detected shell list (e.g. `pwsh`, `git-bash`, `windows-powershell`).
    pub id: Option<String>,
    pub path: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SpawnPlan {
    pub path: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub integration: Option<Integration>,
}

/// PowerShell: wraps the prompt (exit status, prompt) and PSReadLine's line reader (command
/// start). Without PSReadLine no command start is visible, so nothing is installed and the
/// terminal stays unknown. Writing the markers resets `$?`, so a failed status is re-created (a
/// silent, unrecorded error) right before the user's own prompt reads it.
const POWERSHELL_SCRIPT: &str = r##"
if (Get-Command PSConsoleHostReadLine -CommandType Function -ErrorAction SilentlyContinue) {
  $global:__mixdogMark = { param($body) [Console]::Write("$([char]27)]697;$body$([char]7)") }
  $global:__mixdogPrompt = $function:prompt
  $global:__mixdogReadLine = $function:PSConsoleHostReadLine
  function global:prompt {
    $ok = $global:?
    $code = if ($ok) { 0 } elseif ($global:LASTEXITCODE) { $global:LASTEXITCODE } else { 1 }
    & $global:__mixdogMark "D;$code"
    & $global:__mixdogMark 'P'
    if (-not $ok) { Write-Error -Message 'failed' -ErrorAction Ignore }
    & $global:__mixdogPrompt
  }
  function global:PSConsoleHostReadLine {
    $line = & $global:__mixdogReadLine
    & $global:__mixdogMark 'C'
    $line
  }
}
"##;

/// What [`Tab::sync_size`](super::tab::Tab::sync_size) types at a Windows PowerShell prompt that a new width puts elsewhere: Ctrl+Alt+Shift+F12.
pub(super) const POWERSHELL_RESIZED_KEY: &str = "\x1b[24;8~";

/// Tells [`PromptLine`](super::prompt_line::PromptLine) of every line PSReadLine starts to read, and handles the key it asks for.
///
/// A changed edit mode drops every key binding, so the key is bound again before the line is told of; where it cannot be, or the user has
/// it for something else, nothing is told. The prompt's cells are those of its text when it ends where the cursor is; a prompt that
/// prints by other means is wrapped where the row above ends in a character.
///
/// The console wrapped the prompt anew itself and its cursor is right, so the prompt's end is found back from the cursor. PSReadLine learns
/// it from a prompt that prints nothing but moves there; the user's own prompt does not run again. PSReadLine ends a selection, a step
/// through the history or a completion with a key that did not go on with it, which it sees by a count of its own: the counts that run are
/// raised. The resize and the key reach the console by different pipes: the key waits for the width to change.
const POWERSHELL_RESIZED_SCRIPT: &str = r##"
if ($global:__mixdogReadLine) {
  $global:__mixdogUserPrompt = $global:__mixdogPrompt
  $global:__mixdogPrompt = { ($global:__mixdogPrompted = & $global:__mixdogUserPrompt) }
  $global:__mixdogUserReadLine = $global:__mixdogReadLine
  $global:__mixdogReadLine = {
    $ok = $?
    & $global:__mixdogTellLine
    if (-not $ok) { Write-Error -Message 'failed' -ErrorAction Ignore }
    & $global:__mixdogUserReadLine
  }
  $global:__mixdogTellLine = {
    if ($Host.IsRunspacePushed) { return }
    try {
      $bound = 0
      $opening = 0
      foreach ($key in [Microsoft.PowerShell.PSConsoleReadLine]::GetKeyHandlers($true, $false)) {
        if ($key.Function -eq 'MixdogResized') { $bound++; continue }
        if ($key.Key -match '^<?(Shift\+Ctrl\+Alt|Ctrl\+Alt\+Shift|Ctrl\+Shift\+Alt)\+F12>?$') { return }
        if ($key.Key -notmatch '.,' -and $key.Function -notin 'MenuComplete', 'ReverseSearchHistory', 'ForwardSearchHistory') { continue }
        if ($key.Key -match '^<?Ctrl\+([a-z])\b') { $opening = $opening -bor (1 -shl ([int][char]$Matches[1].ToLower() - 96)) }
        elseif ($key.Key -match '^<?Tab\b') { $opening = $opening -bor (1 -shl 9) }
        elseif ($key.Key -match '^<?Ctrl\+(Spacebar|@)') { $opening = $opening -bor 1 }
      }
      $vi = [int]((Get-PSReadLineOption).EditMode -eq 'Vi')
      if ($bound -lt 1 + $vi) {
        $key = @{ Chord = 'Ctrl+Alt+Shift+F12'; BriefDescription = 'MixdogResized'; ScriptBlock = $global:__mixdogResized }
        Set-PSReadLineKeyHandler @key
        if ($vi) { Set-PSReadLineKeyHandler @key -ViMode Command }
      }
      $screen = $Host.UI.RawUI
      $width = $global:__mixdogWidth = $screen.BufferSize.Width
      $x = $screen.CursorPosition.X
      $text = (-join $global:__mixdogPrompted) -replace '\x1b(\][^\x07\x1b]*(\x07|\x1b\\)|[\[(][0-?]*[ -/]*[@-~])'
      $length = $screen.LengthInBufferCells(($text -split "`n")[-1])
      if ($length -ne $x -and $length -lt $width) {
        $length = $x
        for ($y = $screen.CursorPosition.Y - 1; $y -ge 0; $y--) {
          $edge = New-Object System.Management.Automation.Host.Rectangle ($width - 1), $y, ($width - 1), $y
          if ($screen.GetBufferContents($edge)[0, 0].Character -eq ' ') { break }
          $length += $width
        }
      }
      & $global:__mixdogMark ('W;{0};{1};{2:x}' -f $width, $length, $opening)
    } catch { }
  }
  $global:__mixdogResized = {
    try {
      $reader = [Microsoft.PowerShell.PSConsoleReadLine].GetField('_singleton', 'NonPublic, Static').GetValue($null)
      foreach ($name in 'visualSelection', 'anyHistory', 'recallHistory', 'searchHistory', 'tab', 'kill', 'yank', 'yankLastArg', 'moveToLine', 'moveToEndOfLine') {
        $count = $reader.GetType().GetField("_${name}CommandCount", 'NonPublic, Instance')
        if ($count -and $count.GetValue($reader) -gt 0) { $count.SetValue($reader, $count.GetValue($reader) + 1) }
      }
    } catch { }
    if ($Host.IsRunspacePushed) { return }
    $prompt = $function:prompt
    try {
      $screen = $Host.UI.RawUI
      for ($wait = 0; $wait -lt 20 -and $screen.BufferSize.Width -eq $global:__mixdogWidth; $wait++) { Start-Sleep -Milliseconds 5 }
      $width = $global:__mixdogWidth = $screen.BufferSize.Width
      $line = $null
      $cursor = 0
      [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$cursor)
      if ($line.Substring(0, $cursor).Contains("`n")) { return }
      $x = $screen.CursorPosition.X
      $y = $screen.CursorPosition.Y
      $next = 1
      for ($i = $cursor - 1; $i -ge 0; $i--) {
        $cells = $screen.LengthInBufferCells($line[$i])
        if ($x -lt $cells) {
          $x = $width
          $y--
          # A wide character that did not fit left the last column empty.
          if ($next -eq 2 -and $y -ge 0 -and $line[$i] -ne ' ') {
            $edge = New-Object System.Management.Automation.Host.Rectangle ($width - 1), $y, ($width - 1), $y
            if ($screen.GetBufferContents($edge)[0, 0].Character -eq ' ') { $x-- }
          }
        }
        $x -= $cells
        $next = $cells
      }
      if ($y -lt 0) { return }
      $global:__mixdogColumn = $x + 1
      $function:global:prompt = { "$([char]27)[$($global:__mixdogColumn)G" }
      [Microsoft.PowerShell.PSConsoleReadLine]::InvokePrompt($null, $y)
    } catch {
    } finally {
      $function:global:prompt = $prompt
    }
  }
}
"##;

/// bash adds PROMPT_COMMAND and PS0 hooks; PS0 needs bash 4.4, so older bash gets no markers.
const BASH_SCRIPT: &str = r##"# Mixdog terminal integration (bash)
if [ -z "$__mixdog_bash" ]; then
  __mixdog_bash=1
  if [ -n "$__mixdog_bash_boot" ]; then
    export -n PROMPT_COMMAND
  else
    [ -r /etc/bash.bashrc ] && . /etc/bash.bashrc
    [ -r ~/.bashrc ] && . ~/.bashrc
  fi
  if [ "${BASH_VERSINFO[0]}" -gt 4 ] || { [ "${BASH_VERSINFO[0]}" -eq 4 ] && [ "${BASH_VERSINFO[1]}" -ge 4 ]; }; then
    __mixdog_prompt() {
      local code=$?
      printf '\033]697;D;%s\007\033]697;P\007' "$code"
      return "$code"
    }
    PROMPT_COMMAND="__mixdog_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
    PS0="${PS0}"$'\033]697;C\007'
    # Sourced from this prompt's PROMPT_COMMAND: the hook starts with the next.
    [ -n "$__mixdog_bash_boot" ] && printf '\033]697;P\007'
  fi
  unset __mixdog_bash_boot
fi
"##;

fn zsh_forward(file: &str) -> String {
    format!(
        r##"# Mixdog terminal integration (zsh)
MIXDOG_ZDOTDIR=$ZDOTDIR
ZDOTDIR=${{MIXDOG_USER_ZDOTDIR:-$HOME}}
[[ -r $ZDOTDIR/{file} ]] && source $ZDOTDIR/{file}
if [[ $ZDOTDIR != ${{MIXDOG_USER_ZDOTDIR:-$HOME}} ]]; then unset MIXDOG_ZDOTDIR_UNSET; fi
MIXDOG_USER_ZDOTDIR=$ZDOTDIR
ZDOTDIR=$MIXDOG_ZDOTDIR
"##
    )
}

const ZSH_RC: &str = r##"# Mixdog terminal integration (zsh)
ZDOTDIR=${MIXDOG_USER_ZDOTDIR:-$HOME}
[[ -r $ZDOTDIR/.zshrc ]] && source $ZDOTDIR/.zshrc
if [[ -n $MIXDOG_ZDOTDIR_UNSET && $ZDOTDIR == ${MIXDOG_USER_ZDOTDIR:-$HOME} ]]; then unset ZDOTDIR; fi
unset MIXDOG_ZDOTDIR MIXDOG_USER_ZDOTDIR MIXDOG_ZDOTDIR_UNSET
__mixdog_precmd() {
  local code=$?
  print -rn -- $'\e]697;D;'"$code"$'\a\e]697;P\a'
  return $code
}
__mixdog_preexec() { print -rn -- $'\e]697;C\a'; }
precmd_functions=(__mixdog_precmd $precmd_functions)
preexec_functions=(__mixdog_preexec $preexec_functions)
"##;

/// The startup files, keyed by their path under the integration directory.
fn shell_files() -> Vec<(&'static str, String)> {
    vec![
        ("bash/mixdog.bash", BASH_SCRIPT.to_owned()),
        ("zsh/.zshenv", zsh_forward(".zshenv")),
        ("zsh/.zprofile", zsh_forward(".zprofile")),
        ("zsh/.zshrc", ZSH_RC.to_owned()),
    ]
}

/// Version of the file set, so a changed script gets a new directory (FNV-1a, 12 hex digits).
fn version(files: &[(&str, String)]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, content) in files {
        for byte in name.bytes().chain([0]).chain(content.bytes()).chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{hash:016x}")[..12].to_owned()
}

/// Writes the startup files under `root` (a versioned subdirectory, rewritten only when missing
/// or changed). `None` when they cannot be written: those shells then run without integration.
fn write_shell_files(root: &Path) -> Option<PathBuf> {
    let files = shell_files();
    let dir = root.join(version(&files));
    for (name, content) in &files {
        let file = dir.join(name);
        if std::fs::read_to_string(&file).is_ok_and(|existing| existing == *content) {
            continue;
        }
        std::fs::create_dir_all(file.parent()?).ok()?;
        std::fs::write(&file, content).ok()?;
    }
    Some(dir)
}

/// POSIX-style path for a bash that may be an MSYS/Cygwin build on Windows.
fn shell_path(file: &Path) -> String {
    file.to_string_lossy().replace('\\', "/")
}

/// The PROMPT_COMMAND a login bash inherits: sources the script once.
fn bash_boot(script: &str) -> String {
    format!("[ -n \"$__mixdog_bash\" ] || {{ __mixdog_bash_boot=1; . '{}'; }}", script.replace('\'', "'\\''"))
}

/// `key` as the shell will see it: the profile's own value, else the inherited one; an empty value is unset.
fn env_value(spawn: &SpawnProfile, base_env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    let own = spawn.env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    own.filter(|v| !v.is_empty()).or_else(|| base_env(key).filter(|v| !v.is_empty()))
}

fn with_env(mut env: Vec<(String, String)>, key: &str, value: String) -> Vec<(String, String)> {
    env.retain(|(k, _)| k != key);
    env.push((key.to_owned(), value));
    env
}

fn is_subset(args: &[String], allowed: &[&str]) -> bool {
    args.iter().all(|arg| allowed.contains(&arg.as_str()))
}

fn unchanged(spawn: &SpawnProfile) -> SpawnPlan {
    SpawnPlan { path: spawn.path.clone(), args: spawn.args.clone(), env: spawn.env.clone(), integration: None }
}

fn plan_powershell(spawn: &SpawnProfile, windows: bool) -> SpawnPlan {
    if !spawn.args.is_empty() {
        return unchanged(spawn);
    }
    use base64::Engine;
    // An encoded command is not subject to the script execution policy, and the user's profile still loads before it.
    let resized = if windows { POWERSHELL_RESIZED_SCRIPT } else { "" };
    let utf16: Vec<u8> = POWERSHELL_SCRIPT.encode_utf16().chain(resized.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    SpawnPlan {
        path: spawn.path.clone(),
        args: vec!["-NoExit".into(), "-EncodedCommand".into(), base64::engine::general_purpose::STANDARD.encode(utf16)],
        env: spawn.env.clone(),
        integration: Some(Integration::Powershell),
    }
}

fn plan_cmd(spawn: &SpawnProfile, base_env: &dyn Fn(&str) -> Option<String>) -> SpawnPlan {
    if !spawn.args.is_empty() {
        return unchanged(spawn);
    }
    let prompt = env_value(spawn, base_env, "PROMPT").unwrap_or_else(|| "$P$G".to_owned());
    SpawnPlan {
        path: spawn.path.clone(),
        args: spawn.args.clone(),
        env: with_env(spawn.env.clone(), "PROMPT", format!("$e]697;P$e\\{prompt}")),
        integration: Some(Integration::Cmd),
    }
}

fn plan_bash(spawn: &SpawnProfile, root: &Path, base_env: &dyn Fn(&str) -> Option<String>, windows: bool) -> SpawnPlan {
    let args = &spawn.args;
    // System32\bash.exe is the WSL launcher: its bash cannot read a Windows path.
    if windows && spawn.path.to_lowercase().replace('/', "\\").contains("\\system32\\") {
        return unchanged(spawn);
    }
    if !is_subset(args, &["--login", "-l", "-i"]) {
        return unchanged(spawn);
    }
    let Some(dir) = write_shell_files(root) else {
        return unchanged(spawn);
    };
    let script = shell_path(&dir.join("bash").join("mixdog.bash"));
    if args.iter().any(|a| a == "--login" || a == "-l") {
        let inherited = env_value(spawn, base_env, "PROMPT_COMMAND").unwrap_or_default();
        let boot = bash_boot(&script);
        let value = if inherited.is_empty() { boot } else { format!("{boot}; {inherited}") };
        return SpawnPlan {
            path: spawn.path.clone(),
            args: args.clone(),
            env: with_env(spawn.env.clone(), "PROMPT_COMMAND", value),
            integration: Some(Integration::Bash),
        };
    }
    SpawnPlan { path: spawn.path.clone(), args: vec!["--init-file".into(), script, "-i".into()], env: spawn.env.clone(), integration: Some(Integration::Bash) }
}

fn plan_zsh(spawn: &SpawnProfile, root: &Path, base_env: &dyn Fn(&str) -> Option<String>) -> SpawnPlan {
    if !is_subset(&spawn.args, &["--login", "-l", "-i"]) {
        return unchanged(spawn);
    }
    let Some(dir) = write_shell_files(root) else {
        return unchanged(spawn);
    };
    let user_dir = env_value(spawn, base_env, "ZDOTDIR").unwrap_or_default();
    let user = if user_dir.is_empty() { base_env("HOME").unwrap_or_default() } else { user_dir.clone() };
    let mut env = with_env(spawn.env.clone(), "ZDOTDIR", dir.join("zsh").to_string_lossy().into_owned());
    env = with_env(env, "MIXDOG_USER_ZDOTDIR", user);
    if user_dir.is_empty() {
        env = with_env(env, "MIXDOG_ZDOTDIR_UNSET", "1".to_owned());
    }
    SpawnPlan { path: spawn.path.clone(), args: spawn.args.clone(), env, integration: Some(Integration::Zsh) }
}

/// How to spawn `spawn` so it reports activity. `root` is Mixdog's own directory for startup
/// files (`None`: only file-less integrations apply). `base_env` reads the environment the shell
/// will inherit.
pub fn plan_shell_integration(spawn: &SpawnProfile, root: Option<&Path>, base_env: &dyn Fn(&str) -> Option<String>, windows: bool) -> SpawnPlan {
    let normalized = spawn.path.replace('\\', "/");
    let name = normalized.rsplit('/').next().unwrap_or("").to_lowercase().trim_end_matches(".exe").to_owned();
    match (name.as_str(), root) {
        ("pwsh" | "powershell", _) => plan_powershell(spawn, windows),
        ("cmd", _) if windows => plan_cmd(spawn, base_env),
        (_, None) => unchanged(spawn),
        ("bash", Some(root)) => plan_bash(spawn, root, base_env, windows),
        ("zsh", Some(root)) if !windows => plan_zsh(spawn, root, base_env),
        _ => unchanged(spawn),
    }
}
