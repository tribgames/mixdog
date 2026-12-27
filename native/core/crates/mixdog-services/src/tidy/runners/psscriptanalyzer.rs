//! PSScriptAnalyzer — `Invoke-ScriptAnalyzer` for diagnostics and `Invoke-Formatter` for
//! formatting, through pwsh/powershell. The script text is a fixed literal: file paths arrive as
//! JSON on stdin, never interpolated, so no path can become PowerShell code. Write mode is
//! selected by an environment flag, not by editing the script.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::Value;

use super::shared::*;
use crate::tidy::process::{ProcessResult, map_limit};

/// The paths come in, and the report goes out, as UTF-8 whatever the console's code page (a
/// Korean Windows reads and prints cp949, which turns a non-ASCII file name into another one).
/// Messages are in English whatever the OS language: the script runs under the invariant-English
/// culture before the module loads its resources. Per file: read it in the encoding its byte
/// order mark names (UTF-8 without one; bytes that are not UTF-8 fail the file, since its
/// encoding could not be kept); a file that does not parse fails with the parser's first error
/// (neither the formatter nor the analyzer can judge it); else format it, compare
/// case-sensitively (the formatter corrects letter case), write back in the encoding it was read
/// in, then analyze it under the project's settings file when the project has one.
const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$english = [System.Globalization.CultureInfo]::GetCultureInfo('en-US')
[System.Threading.Thread]::CurrentThread.CurrentUICulture = $english
[System.Threading.Thread]::CurrentThread.CurrentCulture = $english
[System.Globalization.CultureInfo]::DefaultThreadCurrentUICulture = $english
[System.Globalization.CultureInfo]::DefaultThreadCurrentCulture = $english
[Console]::InputEncoding = New-Object System.Text.UTF8Encoding($false)
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$module = $env:MIXDOG_TIDY_PSSA_MODULE
if (-not [string]::IsNullOrWhiteSpace($module)) { Import-Module -Name $module -Force -ErrorAction Stop }
$out = New-Object System.Collections.ArrayList
$write = $env:MIXDOG_TIDY_PSSA_WRITE -eq '1'
$analyze = @{}
$settings = Join-Path (Get-Location).ProviderPath 'PSScriptAnalyzerSettings.psd1'
if (Test-Path -LiteralPath $settings -PathType Leaf) { $analyze['Settings'] = $settings }
$utf8 = New-Object System.Text.UTF8Encoding($false, $true)
$paths = @([Console]::In.ReadToEnd() | ConvertFrom-Json | ForEach-Object { $_ })
foreach ($p in $paths) {
  try {
    $full = (Resolve-Path -LiteralPath $p).ProviderPath
    $reader = New-Object System.IO.StreamReader($full, $utf8, $true)
    try { $text = $reader.ReadToEnd(); $encoding = $reader.CurrentEncoding } finally { $reader.Dispose() }
    $tokens = $null
    $errors = $null
    [void][System.Management.Automation.Language.Parser]::ParseInput($text, [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) {
      $e = $errors[0]
      [void]$out.Add([pscustomobject]@{ file = $p; line = 0; col = 0; code = 'PSScriptAnalyzer'; message = "does not parse: line $($e.Extent.StartLineNumber): $($e.Message)"; severity = 'Error'; format = $false; failed = $true })
      continue
    }
    if ($text.Length -gt 0) {
      $formatted = Invoke-Formatter -ScriptDefinition $text
      if ($formatted -cne $text) {
        if ($write) { [System.IO.File]::WriteAllText($full, $formatted, $encoding) }
        else { [void]$out.Add([pscustomobject]@{ file = $p; line = 0; col = 0; code = ''; message = ''; severity = ''; format = $true; failed = $false }) }
      }
    }
    foreach ($d in @(Invoke-ScriptAnalyzer -Path ([WildcardPattern]::Escape($full)) @analyze)) {
      [void]$out.Add([pscustomobject]@{ file = $p; line = $d.Line; col = $d.Column; code = "$($d.RuleName)"; message = "$($d.Message)"; severity = "$($d.Severity)"; format = $false; failed = $false })
    }
  } catch {
    [void]$out.Add([pscustomobject]@{ file = $p; line = 0; col = 0; code = 'PSScriptAnalyzer'; message = "$($_.Exception.Message)"; severity = 'Error'; format = $false; failed = $true })
  }
}
$loaded = ''
try { $loaded = [string]((Get-Module PSScriptAnalyzer).Path) } catch {}
ConvertTo-Json -InputObject @{ diagnostics = @($out); modulePath = $loaded } -Depth 4 -Compress
"#;

fn severity_of(value: &str) -> &'static str {
    match value.to_lowercase().as_str() {
        "error" | "parseerror" => "error",
        "warning" => "warning",
        _ => "info",
    }
}

/// What the fixed script printed for one group of files.
#[derive(Debug, Default)]
pub struct Payload {
    pub findings: Findings,
    /// Files the script could not read, format or analyze, each with the error it caught.
    pub failed: Vec<(String, String)>,
    /// The module the script ran.
    pub module: Option<String>,
}

/// Parses the fixed script's JSON payload; `None` when the output is not that document (the
/// script itself failed: no module, a host that cannot run it).
pub fn parse_psscriptanalyzer_json(stdout: &str, cwd: &Path) -> Option<Payload> {
    let payload: Value = serde_json::from_str(mixdog_js::js_trim(stdout)).ok()?;
    let mut out = Payload { module: payload.get("modulePath").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned), ..Default::default() };
    for row in payload.get("diagnostics")?.as_array()? {
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
        let flag = |key: &str| row.get(key).and_then(Value::as_bool).unwrap_or(false);
        let file = to_rel(cwd, text("file"));
        if flag("failed") {
            out.failed.push((file, text("message").to_owned()));
            continue;
        }
        if flag("format") {
            out.findings.changed.push(file);
            continue;
        }
        out.findings.diagnostics.push(diagnostic(DiagnosticInit {
            file: &file,
            line: number(row.get("line")),
            col: number(row.get("col")),
            code: Some(text("code")).filter(|c| !c.is_empty()).unwrap_or("PSScriptAnalyzer"),
            message: text("message"),
            severity: severity_of(text("severity")),
            fixable: false,
        }));
    }
    Some(out)
}

async fn invoke(req: &RunRequest, write: bool) -> RunnerResult {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    env.insert("MIXDOG_TIDY_PSSA_WRITE".into(), if write { "1" } else { "0" }.into());
    env.insert("MIXDOG_TIDY_PSSA_MODULE".into(), req.module_path.clone().unwrap_or_default());
    let base: Vec<String> = req.args.iter().cloned().chain(["-NoProfile", "-NonInteractive", "-Command", SCRIPT].map(String::from)).collect();
    let plan = |files: &[String]| Invocation { args: base.clone(), env: Some(env.clone()), input: Some(serde_json::to_vec(files).expect("paths serialize")) };
    // The script settles each file itself, so a group it answers for is complete whatever its files did.
    let (failed, loaded) = (Mutex::new(Vec::new()), Mutex::new(None));
    let read = |r: &ProcessResult, _: &[String]| match parse_psscriptanalyzer_json(&r.stdout, &req.cwd) {
        Some(payload) => {
            failed.lock().expect("no panic holds it").extend(payload.failed);
            if payload.module.is_some() {
                *loaded.lock().expect("no panic holds it") = payload.module;
            }
            Batch::Done(payload.findings)
        }
        // The script prints its report last: with nothing printed it did not get through its files
        // at all (the module did not load, the host refused the script).
        None if r.code != 0 && mixdog_js::js_trim(&r.stdout).is_empty() => Batch::Refused(said(r)),
        None => Batch::Incomplete(said(r)),
    };
    let command = if write { Command::Writes } else { Command::Reads };
    // Loading the module is most of a spawn's cost: one spawn per thread, each over its share of
    // the files (stdin carries them, so no command line bounds a share).
    let at_once = std::thread::available_parallelism().map_or(1, usize::from);
    let share = req.files.len().div_ceil(at_once).max(1);
    let groups: Vec<Vec<String>> = req.files.chunks(share).map(<[String]>::to_vec).collect();
    let (plan, read) = (&plan, &read);
    let passes = map_limit(groups, at_once, |group| async move { run_groups(req, "psscriptanalyzer", command, &group, share, plan, read).await }).await;
    let mut pass = passes.into_iter().fold(Pass::default(), Pass::plus);
    let failed = failed.into_inner().expect("no panic holds it");
    pass.processed -= failed.len();
    pass.unprocessed.extend(failed);
    let note = loaded.into_inner().expect("no panic holds it").map(|module| format!("PSScriptAnalyzer module: {module}"));
    RunnerResult { note, ..pass.into_result() }
}

pub struct PsScriptAnalyzer;

#[async_trait]
impl Runner for PsScriptAnalyzer {
    fn id(&self) -> &'static str {
        "psscriptanalyzer"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        invoke(req, false).await
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        invoke(req, true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_never_enter_the_script_text() {
        assert!(!SCRIPT.contains("{0}") && SCRIPT.contains("[Console]::In.ReadToEnd()"));
    }
}
