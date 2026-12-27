//! The format-only engines whose check output names the files they would rewrite: air,
//! clang-format, `dart format`, dprint, StyLua and taplo. Each keeps its output parsing in a pure
//! function and says, from the engine's own exit codes, whether a run completed.

use std::path::Path;
use std::sync::OnceLock;

use async_trait::async_trait;
use mixdog_js::{JsRegex, js_trim};

use super::shared::*;
use crate::tidy::process::ProcessResult;

fn re(cell: &'static OnceLock<JsRegex>, pattern: &str) -> &'static JsRegex {
    cell.get_or_init(|| JsRegex::new_static(pattern, ""))
}

/// Exit 1 is "would reformat" for these engines; a failure has a code of its own.
fn clean_or_unformatted(r: &ProcessResult) -> bool {
    r.code == 0 || r.code == 1
}

/// The findings are the engine's stderr or stdout; its tail is worth showing only without them.
fn quiet_when_found(mut result: RunnerResult) -> RunnerResult {
    if !result.changed_files.is_empty() {
        result.stderr_tail.clear();
    }
    result
}

// ---- air (posit-dev/air): `air format --check` lists "Would reformat: <path>" on stderr; 255 is a failure.

pub fn parse_air_check(stderr: &str, cwd: &Path) -> Findings {
    static R: OnceLock<JsRegex> = OnceLock::new();
    parse_reformat_report(stderr, re(&R, r"^Would reformat:\s*(.+?)\s*$"), cwd)
}

pub struct Air;

#[async_trait]
impl Runner for Air {
    fn id(&self) -> &'static str {
        "air"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| {
            if clean_or_unformatted(r) { Batch::Done(parse_air_check(&r.stderr, &req.cwd)) } else { Batch::Incomplete(said(r)) }
        };
        quiet_when_found(
            run_batches(req, "air", &req.files, req.files_per_spawn, &|files| Invocation::over(req, &["format", "--check"], files), &read).await.into_result(),
        )
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        run_writes(req, "air", &["format"], &exited_zero).await.into_result()
    }
}

// ---- clang-format: `--dry-run -Werror` reports each violation on stderr with its position and
// exits 1, the code it also gives a configuration it cannot read.

const VIOLATION: &str = "[-Wclang-format-violations]";

/// The files of a dry run's violations; `Err` with the first positioned message that is not one,
/// and the file it is positioned in (a configuration error is reported at a position too, in the
/// configuration file).
pub fn parse_clang_format_dry_run(stderr: &str, cwd: &Path) -> Result<Findings, (String, String)> {
    static R: OnceLock<JsRegex> = OnceLock::new();
    let positioned = re(&R, r"^(.*?):(\d+):(\d+):\s*(warning|error):\s*(.*)$");
    let mut changed = Vec::new();
    for line in stderr.lines() {
        let Some(m) = positioned.captures(js_trim(line)) else { continue };
        let group = |n: usize| m.get(n).unwrap_or("");
        if !group(5).contains(VIOLATION) {
            return Err((to_rel(cwd, group(1)), js_trim(line).to_owned()));
        }
        changed.push(to_rel(cwd, group(1)));
    }
    Ok(Findings { changed: unique_paths(changed), ..Default::default() })
}

pub struct ClangFormat;

#[async_trait]
impl Runner for ClangFormat {
    fn id(&self) -> &'static str {
        "clang-format"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, files: &[String]| match parse_clang_format_dry_run(&r.stderr, &req.cwd) {
            // Exit 1 with no violation to show for it is clang-format refusing something.
            Ok(found) if r.code == 0 || (r.code == 1 && !found.changed.is_empty()) => Batch::Done(found),
            Ok(_) => Batch::Incomplete(said(r)),
            Err((file, message)) if files.iter().any(|given| to_rel(&req.cwd, given) == file) => Batch::Incomplete(message),
            // An error positioned in a file it was not given is in what it read on its own: its configuration.
            Err((_, message)) => Batch::Refused(message),
        };
        quiet_when_found(
            run_batches(req, "clang-format", &req.files, req.files_per_spawn, &|files| Invocation::over(req, &["--dry-run", "-Werror"], files), &read)
                .await
                .into_result(),
        )
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        run_writes(req, "clang-format", &["-i"], &exited_zero).await.into_result()
    }
}

// ---- dprint: `check` prints a diff block per file and exits 20 when any file is unformatted;
// `fmt` writes. It formats only the files its configured plugins match, and exits 14 when that is
// none of those it was given.

pub fn parse_dprint_check(output: &str, cwd: &Path) -> Findings {
    static R: OnceLock<JsRegex> = OnceLock::new();
    parse_reformat_report(output, re(&R, r"^(?:from\s+(.+?):|---\s*(.+?)\s*---)$"), cwd)
}

fn dprint_listed(r: &ProcessResult) -> bool {
    r.code == 0 || r.code == 14
}

pub struct Dprint;

#[async_trait]
impl Runner for Dprint {
    fn id(&self) -> &'static str {
        "dprint"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let (selected, ignored) = match selected_files(req, "dprint", &["output-file-paths"], dprint_listed).await {
            Ok(split) => split,
            Err(why) => return engine_stopped(why),
        };
        let read = |r: &ProcessResult, _: &[String]| {
            if r.code == 0 || r.code == 20 {
                Batch::Done(parse_dprint_check(&format!("{}\n{}", r.stdout, r.stderr), &req.cwd))
            } else {
                Batch::Incomplete(said(r))
            }
        };
        let pass = run_batches(req, "dprint", &selected, req.files_per_spawn, &|files| Invocation::over(req, &["check"], files), &read).await;
        RunnerResult { ignored, ..quiet_when_found(pass.into_result()) }
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        run_writes(req, "dprint", &["fmt"], &exited_zero).await.into_result()
    }
}

// ---- StyLua: `--check` prints a diff per unformatted file; the bare command formats in place; 2
// is a failure. Handed a path, StyLua formats it even when `.styluaignore` lists it, unless told
// to respect its ignores, and it does not say which files it then skipped. It ends lines as its
// configuration says; told the ending a file has, it says whether that was the file's only change.

const STYLUA_LINE_ENDINGS: LineEndingFlags = LineEndingFlags { lf: &["--line-endings", "Unix"], crlf: &["--line-endings", "Windows"] };

pub fn parse_stylua_check(output: &str, cwd: &Path) -> Findings {
    static R: OnceLock<JsRegex> = OnceLock::new();
    parse_reformat_report(output, re(&R, r"^Diff in (.+?):?\s*$"), cwd)
}

pub struct Stylua;

#[async_trait]
impl Runner for Stylua {
    fn id(&self) -> &'static str {
        "stylua"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| {
            if clean_or_unformatted(r) { Batch::Done(parse_stylua_check(&format!("{}\n{}", r.stdout, r.stderr), &req.cwd)) } else { Batch::Incomplete(said(r)) }
        };
        let call = |line_ending: &[&str], files: &[String]| Invocation::over(req, &[&["--check", "--respect-ignores"][..], line_ending].concat(), files);
        quiet_when_found(run_with_line_endings(req, "stylua", Command::Reads, &STYLUA_LINE_ENDINGS, &call, &read).await.into_result())
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        run_writes(req, "stylua", &["--respect-ignores"], &exited_zero).await.into_result()
    }
}

// ---- dart format: `--output=none` names each file it would rewrite as "Changed <path>" and
// exits 0; 65 is a file it could not parse. Nothing in its configuration excludes a file.

pub fn parse_dart_check(stdout: &str, cwd: &Path) -> Findings {
    static R: OnceLock<JsRegex> = OnceLock::new();
    parse_reformat_report(stdout, re(&R, r"^Changed (.+)$"), cwd)
}

pub struct Dart;

#[async_trait]
impl Runner for Dart {
    fn id(&self) -> &'static str {
        "dart"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| if r.code == 0 { Batch::Done(parse_dart_check(&r.stdout, &req.cwd)) } else { Batch::Incomplete(said(r)) };
        run_batches(req, "dart", &req.files, req.files_per_spawn, &|files| Invocation::over(req, &["--output=none"], files), &read).await.into_result()
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        run_writes(req, "dart", &[], &exited_zero).await.into_result()
    }
}

// ---- taplo: `fmt --check` logs each file it would rewrite and exits 1, the code it also gives a
// file that is not TOML; `fmt` writes. It takes its files by path because only then does it leave
// out the ones its configuration excludes; it does so without a word, so they count as checked.
// Its arguments are glob patterns. A configuration it cannot read it replaces with its defaults
// after a warning. It ends lines as its configuration says; told the ending a file has, it says
// whether that was the file's only change.

const TAPLO_LINE_ENDINGS: LineEndingFlags = LineEndingFlags { lf: &["-o", "crlf=false"], crlf: &["-o", "crlf=true"] };

/// The files a check would rewrite; `Err` with the first error that is not about formatting.
pub fn parse_taplo_check(stderr: &str, cwd: &Path) -> Result<Findings, String> {
    static R: OnceLock<JsRegex> = OnceLock::new();
    let unformatted = re(&R, r#"^ERROR .*the file is not properly formatted path="(.+)"$"#);
    let text = strip_ansi(stderr);
    let mut changed = Vec::new();
    for line in text.lines().map(js_trim) {
        if let Some(m) = unformatted.captures(line) {
            changed.push(to_rel(cwd, m.get(1).unwrap_or("")));
        } else if (line.starts_with("ERROR") || line.starts_with("error")) && !line.contains("some files were not properly formatted") {
            return Err(line.to_owned());
        }
    }
    Ok(Findings { changed: unique_paths(changed), ..Default::default() })
}

/// What taplo said apart from its progress log, which names every file of the run.
fn taplo_said(r: &ProcessResult) -> String {
    let errors: Vec<&str> = r.stderr.lines().filter(|line| !js_trim(line).starts_with("INFO ")).collect();
    said(&ProcessResult { code: r.code, stderr: errors.join("\n"), ..Default::default() })
}

fn taplo_refused_configuration(r: &ProcessResult) -> Option<String> {
    strip_ansi(&r.stderr).lines().map(js_trim).find(|line| line.contains("invalid configuration file")).map(str::to_owned)
}

/// A path as a glob pattern that matches only it.
fn glob_literal(file: &str) -> String {
    let mut pattern = String::with_capacity(file.len());
    for c in file.chars() {
        if matches!(c, '[' | ']' | '*' | '?') {
            pattern.extend(['[', c, ']']);
        } else {
            pattern.push(c);
        }
    }
    pattern
}

async fn taplo(req: &RunRequest, command: Command, mode: &[&str], read: &(dyn Fn(&ProcessResult, &[String]) -> Batch + Sync)) -> RunnerResult {
    let call = |line_ending: &[&str], files: &[String]| {
        Invocation::over(req, &[mode, line_ending].concat(), &files.iter().map(|f| glob_literal(f)).collect::<Vec<_>>())
    };
    let pass = run_with_line_endings(req, "taplo", command, &TAPLO_LINE_ENDINGS, &call, read).await;
    // Its stderr is its log; what that says about the files is in the findings.
    RunnerResult { stderr_tail: String::new(), ..pass.into_result() }
}

pub struct Taplo;

#[async_trait]
impl Runner for Taplo {
    fn id(&self) -> &'static str {
        "taplo"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| match (taplo_refused_configuration(r), parse_taplo_check(&r.stderr, &req.cwd)) {
            (Some(why), _) => Batch::Refused(why),
            // Exit 1 with no file to show for it is taplo failing at something else.
            (None, Ok(found)) if r.code == 0 || !found.changed.is_empty() => Batch::Done(found),
            _ => Batch::Incomplete(taplo_said(r)),
        };
        taplo(req, Command::Reads, &["fmt", "--check"], &read).await
    }
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        let read = |r: &ProcessResult, _: &[String]| match taplo_refused_configuration(r) {
            Some(why) => Batch::Refused(why),
            None if r.code == 0 => Batch::Done(Findings::default()),
            None => Batch::Incomplete(taplo_said(r)),
        };
        taplo(req, Command::Writes, &["fmt"], &read).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use tokio_util::sync::CancellationToken;

    use super::*;

    struct Fake(Box<dyn Fn(&[String]) -> ProcessResult + Send + Sync>);

    #[async_trait]
    impl Spawn for Fake {
        async fn run(
            &self,
            _: &str,
            args: &[String],
            _: &Path,
            _: std::time::Duration,
            _: Option<&CancellationToken>,
            _: Option<&HashMap<String, String>>,
            _: Option<Vec<u8>>,
        ) -> ProcessResult {
            (self.0)(args)
        }
    }

    /// A request over files that exist, each one line that ends with LF, for the engines that
    /// are told how a file ends its lines: tidy reads that from the file.
    fn on_disk(files: &[&str], reply: impl Fn(&[String]) -> ProcessResult + Send + Sync + 'static) -> (tempfile::TempDir, RunRequest) {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x\n").unwrap();
        }
        let req = RunRequest::new(
            dir.path(),
            "engine",
            files.iter().map(|f| (*f).to_owned()).collect(),
            Arc::new(Fake(Box::new(reply))),
            mixdog_rt::testing::tokens().durability_io,
        );
        (dir, req)
    }

    fn names(unprocessed: &[(String, String)]) -> Vec<&str> {
        unprocessed.iter().map(|(file, _)| file.as_str()).collect()
    }

    #[tokio::test]
    async fn a_writing_command_that_fails_is_not_run_again_over_the_files_it_may_have_written() {
        let calls = Arc::new(std::sync::Mutex::new(0));
        let seen = calls.clone();
        let (_dir, req) = on_disk(&["a.lua", "b.lua", "c.lua"], move |_| {
            *seen.lock().unwrap() += 1;
            ProcessResult { code: 2, stderr: "error: could not format file c.lua".into(), ..Default::default() }
        });
        let out = Stylua.fix(&req).await;
        assert_eq!((*calls.lock().unwrap(), out.files_checked, out.error.clone()), (1, Some(0), None));
        assert_eq!(names(&out.unprocessed), ["a.lua", "b.lua", "c.lua"]);
        assert!(
            out.unprocessed[0].1.contains("failed over the 3 files it was given") && out.unprocessed[0].1.contains("could not format file c.lua"),
            "{:?}",
            out.unprocessed
        );
        // What a writing command printed is not its result: a cut log does not undo a completed write.
        let (_dir, req) = on_disk(&["a.lua", "b.lua"], |_| ProcessResult { truncated: true, ..Default::default() });
        let out = Stylua.fix(&req).await;
        assert_eq!((out.files_checked, out.unprocessed.len(), out.error), (Some(2), 0, None));
    }

    #[tokio::test]
    async fn a_path_that_begins_with_a_dash_is_passed_as_a_path() {
        let (_dir, req) = on_disk(&["-x.lua", "dir/-y.lua"], |args| {
            assert_eq!(args, ["--respect-ignores", "./-x.lua", "dir/-y.lua"]);
            ProcessResult::default()
        });
        let out = Stylua.fix(&req).await;
        assert_eq!((out.files_checked, out.error), (Some(2), None));
    }
}
