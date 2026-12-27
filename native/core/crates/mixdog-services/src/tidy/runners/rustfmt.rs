//! rustfmt. A check is what `cargo fmt --all -- --check` says: [`select`] runs rustfmt over the
//! target roots cargo lists, many at a time, and reads which files it formats and would change;
//! a file in no package cargo can load is checked alone, as `rustfmt --check <file>` checks it.
//! Either way rustfmt finds each file's configuration and newline style itself.
//!
//! A fix is given the files its check named and writes them one at a time through stdin: given a
//! path, rustfmt also rewrites every out-of-line module that file declares, whether or not it was
//! asked for. On stdin it formats that text alone and prints exactly what it would write there,
//! line endings included. What stdin cannot tell it is where the file is: the edition `cargo fmt`
//! reads from the file's package manifest, and the configuration rustfmt looks for from the
//! file's directory upward. Both are read here and passed along, unless the project's own
//! arguments already say them: rustfmt refuses an option given twice.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;

use super::rustfmt_modules::{Verdict, check_alone, select};
use super::shared::*;
use super::stdin::{LineEndings, configured, format_each};
use crate::lane::on_lane;

/// A manifest by directory: `None` where there is none, the reason where it cannot be used.
type Manifests = HashMap<PathBuf, Result<Option<toml::Table>, String>>;

const MANIFESTS_UNREAD: &str = "rustfmt could not run: its lane did not read the package manifests";

fn manifest(cache: &mut Manifests, dir: &Path) -> Result<Option<toml::Table>, String> {
    cache.entry(dir.to_owned()).or_insert_with(|| read_manifest(&dir.join("Cargo.toml"))).clone()
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_manifest(path: &Path) -> Result<Option<toml::Table>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => text.parse().map(Some).map_err(|e: toml::de::Error| format!("{} does not parse: {}", path.display(), e.message())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// The edition `cargo fmt` would give `file`: that of its nearest package manifest, read through
/// the workspace manifest when the package inherits it. `None` leaves it to rustfmt's own
/// configuration; a manifest that cannot be read is an error, never a reason to guess.
fn package_edition(cache: &mut Manifests, file: &Path) -> Result<Option<String>, String> {
    for dir in file.ancestors().skip(1) {
        let Some(table) = manifest(cache, dir)? else { continue };
        let Some(package) = table.get("package").and_then(toml::Value::as_table) else { continue };
        let Some(edition) = package.get("edition") else { return Ok(None) };
        if let Some(edition) = edition.as_str() {
            return Ok(Some(edition.to_owned()));
        }
        if edition.get("workspace").and_then(toml::Value::as_bool) != Some(true) {
            return Ok(None);
        }
        return workspace_edition(cache, dir, package.get("workspace").and_then(toml::Value::as_str));
    }
    Ok(None)
}

/// `workspace.package.edition` of the workspace a member belongs to: the one its `package.workspace`
/// names, else the nearest manifest at or above it that has a `[workspace]` table.
fn workspace_edition(cache: &mut Manifests, member: &Path, named: Option<&str>) -> Result<Option<String>, String> {
    let roots: Vec<PathBuf> = match named {
        Some(root) => vec![member.join(root)],
        None => member.ancestors().map(Path::to_owned).collect(),
    };
    for root in roots {
        let Some(table) = manifest(cache, &root)? else { continue };
        if let Some(workspace) = table.get("workspace").and_then(toml::Value::as_table) {
            return Ok(workspace.get("package").and_then(|p| p.get("edition")).and_then(toml::Value::as_str).map(str::to_owned));
        }
    }
    Err(format!("{} inherits its edition from a workspace, and no workspace manifest was found for it", member.join("Cargo.toml").display()))
}

const CONFIG_NAMES: [&str; 2] = ["rustfmt.toml", ".rustfmt.toml"];

/// The directory of the configuration rustfmt would find from `file` and does not find from
/// `cwd`, where it runs: the nearest one below `cwd`, at or above the file, that has one.
/// Named as a directory, rustfmt picks the configuration file in it as it would on its own.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn config_dir(cwd: &Path, file: &Path) -> Option<String> {
    let dir =
        file.ancestors().skip(1).take_while(|dir| *dir != cwd && dir.starts_with(cwd)).find(|dir| CONFIG_NAMES.iter().any(|name| dir.join(name).is_file()))?;
    Some(to_rel(cwd, &dir.to_string_lossy()))
}

/// What rustfmt must be told about a file whose text it reads from stdin.
#[derive(Clone)]
struct Place {
    edition: Option<String>,
    config_dir: Option<String>,
}

/// What is not already said by the project's arguments (`given`: the edition, the configuration).
fn places_of(cwd: &Path, files: &[String], given: (bool, bool)) -> Vec<Result<Place, String>> {
    let mut cache = Manifests::new();
    let place = |file: &String| {
        let path = cwd.join(file);
        let edition = if given.0 { None } else { package_edition(&mut cache, &path)? };
        Ok(Place { edition, config_dir: if given.1 { None } else { config_dir(cwd, &path) } })
    };
    files.iter().map(place).collect()
}

fn record(result: &mut RunnerResult, file: &str, changed: bool, line_endings: bool) {
    if changed {
        result.changed_files.push(file.to_owned());
    } else if line_endings {
        result.line_endings.push(file.to_owned());
    }
}

/// What `cargo fmt` would change in the requested files; the files of its packages it does not
/// format are the engine's ignored.
async fn check(req: &RunRequest) -> RunnerResult {
    let selection = match select(req).await {
        Ok(selection) => selection,
        Err(why) => return engine_stopped(why),
    };
    let (mut result, mut alone, mut checked) = (RunnerResult::default(), Vec::new(), 0);
    for (file, verdict) in req.files.iter().zip(selection.verdicts) {
        match verdict {
            Verdict::Checked { changed, line_endings } => {
                checked += 1;
                record(&mut result, file, changed, line_endings);
            }
            Verdict::Alone => alone.push(file.clone()),
            Verdict::NotFormatted => result.ignored.push(file.clone()),
            Verdict::Unknown(why) => result.unprocessed.push((file.clone(), why)),
        }
    }
    if !alone.is_empty() {
        let (cwd, files, given) = (req.cwd.clone(), alone.clone(), configured(req, "--edition"));
        let Ok(places) = on_lane(req.lane, move || places_of(&cwd, &files, (given, true))).await else {
            return engine_stopped(MANIFESTS_UNREAD.to_owned());
        };
        let mut runnable = Vec::new();
        for (file, place) in alone.into_iter().zip(places) {
            match place {
                Ok(place) => runnable.push((file, place.edition)),
                Err(why) => result.unprocessed.push((file, why)),
            }
        }
        let (paths, walked) = match check_alone(req, &runnable).await {
            Ok(found) => found,
            Err(why) => return engine_stopped(why),
        };
        for ((file, _), path) in runnable.iter().zip(&paths) {
            if walked.reached.contains(path) {
                checked += 1;
                record(&mut result, file, walked.changed.contains(path), walked.line_endings.contains(path));
            } else if let Some((_, said)) = walked.failed.iter().find(|(root, _)| root == path) {
                result.unprocessed.push((file.clone(), format!("rustfmt could not check it: {said}")));
            } else {
                // rustfmt was given the file and formatted nothing of it: its configuration leaves it out.
                result.ignored.push(file.clone());
            }
        }
    }
    result.files_checked = Some(checked);
    if !selection.notes.is_empty() {
        result.note = Some(selection.notes.join("; "));
    }
    result
}

/// Writes rustfmt's text for each file, as it would write the file itself.
async fn format_files(req: &RunRequest, write: bool) -> RunnerResult {
    let (cwd, files) = (req.cwd.clone(), req.files.clone());
    let given = (configured(req, "--edition"), configured(req, "--config-path"));
    let Ok(places) = on_lane(req.lane, move || places_of(&cwd, &files, given)).await else {
        return engine_stopped(MANIFESTS_UNREAD.to_owned());
    };
    let plan = |index: usize| -> Result<Vec<String>, String> {
        let place = places[index].clone()?;
        let mut args = Vec::new();
        if let Some(edition) = place.edition {
            args.extend(["--edition".to_owned(), edition]);
        }
        if let Some(dir) = place.config_dir {
            args.extend(["--config-path".to_owned(), dir]);
        }
        args.extend(["--emit".to_owned(), "stdout".to_owned()]);
        Ok(args)
    };
    // What rustfmt prints on stdout is what it writes to the file, its newline style applied.
    format_each(req, "rustfmt", write, LineEndings::Engine, &plan).await
}

pub struct Rustfmt;

#[async_trait]
impl Runner for Rustfmt {
    fn id(&self) -> &'static str {
        "rustfmt"
    }
    async fn check(&self, req: &RunRequest) -> RunnerResult {
        check(req).await
    }
    /// Given the files its check named: `cargo fmt` formats them, so none is selected again.
    async fn fix(&self, req: &RunRequest) -> RunnerResult {
        format_files(req, true).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    use tokio_util::sync::CancellationToken;

    use super::super::stdin::tests::Spawned;
    use super::*;
    use crate::tidy::process::{ProcessResult, Processes};

    /// What a real run of a program answered, as the test lets it reach the runner.
    type Answer = fn(&str, ProcessResult) -> ProcessResult;

    /// The real cargo and rustfmt, their answers passed through the test's [`Answer`], for
    /// everything but a text to format, which is recorded and answered as already formatted.
    struct Toolchain(Mutex<Vec<Spawned>>, Answer);

    #[async_trait]
    impl Spawn for Toolchain {
        async fn run(
            &self,
            bin: &str,
            args: &[String],
            cwd: &Path,
            timeout: std::time::Duration,
            cancel: Option<&CancellationToken>,
            env: Option<&HashMap<String, String>>,
            input: Option<Vec<u8>>,
        ) -> ProcessResult {
            let Some(input) = input else {
                return (self.1)(bin, SystemSpawn(Processes::for_tests()).run(bin, args, cwd, timeout, cancel, env, None).await);
            };
            let source = String::from_utf8(input).unwrap();
            self.0.lock().unwrap().push((args.to_vec(), cwd.to_owned(), source.clone()));
            ProcessResult { stdout: source, ..Default::default() }
        }
    }

    /// A tree of `files` (path, text) and rustfmt asked about `sources` in it.
    fn project(files: &[(&str, &str)], sources: &[&str]) -> (tempfile::TempDir, Arc<Toolchain>, RunRequest) {
        answered(files, sources, |_, r| r)
    }

    /// [`project`], with cargo's and rustfmt's own answers passed through `answer`.
    fn answered(files: &[(&str, &str)], sources: &[&str], answer: Answer) -> (tempfile::TempDir, Arc<Toolchain>, RunRequest) {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let full = dir.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        let spawn = Arc::new(Toolchain(Mutex::default(), answer));
        let files = sources.iter().map(|f| (*f).to_owned()).collect();
        let req = RunRequest::new(dir.path(), "rustfmt", files, spawn.clone(), mixdog_rt::testing::tokens().durability_io);
        (dir, spawn, req)
    }

    const PACKAGE: &str = "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";

    /// The files `cargo fmt --all -- --check` formats from the manifest in `dir`, as it names them.
    async fn cargo_fmt_formats(dir: &Path) -> HashSet<PathBuf> {
        let manifest = dir.join("Cargo.toml").to_string_lossy().into_owned();
        let args = ["fmt", "--all", "--manifest-path", &manifest, "--", "--check", "-l", "-v"].map(str::to_owned);
        let r = SystemSpawn(Processes::for_tests()).run("cargo", &args, dir, DEFAULT_ENGINE_TIMEOUT, None, None, None).await;
        assert!(r.stderr.trim().is_empty(), "cargo fmt did not complete: {}", r.stderr);
        r.stdout.lines().filter_map(|line| line.strip_prefix("Formatting ")).map(|path| std::fs::canonicalize(path).unwrap()).collect()
    }

    /// What a check does with `sources` in `tree`: the texts of the files it checks and the files
    /// it leaves out. A file is left out exactly when `cargo fmt` run from `package` does not
    /// format it, and nothing goes through stdin.
    async fn decided(tree: &[(&str, &str)], sources: &[&str], package: &str) -> (Vec<String>, Vec<String>) {
        let (dir, spawn, req) = project(tree, sources);
        let out = Rustfmt.check(&req).await;
        assert_eq!((out.error.as_deref(), out.unprocessed.as_slice()), (None, &[][..]));
        let why = "cargo fmt does not format these files: a skip attribute leaves them out or no target reaches them";
        assert_eq!(out.note.as_deref(), (!out.ignored.is_empty()).then_some(why));
        let by_cargo = cargo_fmt_formats(&dir.path().join(package)).await;
        for source in sources {
            let formatted_by_cargo = by_cargo.contains(&std::fs::canonicalize(dir.path().join(source)).unwrap());
            assert_eq!(formatted_by_cargo, !out.ignored.iter().any(|f| f == source), "{source}");
        }
        assert!(spawn.0.lock().unwrap().is_empty(), "a check walks the targets as cargo fmt does");
        assert_eq!(out.files_checked, Some(sources.len() - out.ignored.len()));
        let text = |source: &&str| tree.iter().find(|(path, _)| path == source).map(|(_, text)| (*text).to_owned()).unwrap();
        let mut formatted: Vec<String> = sources.iter().filter(|s| !out.ignored.iter().any(|f| f == *s)).map(text).collect();
        formatted.sort();
        let mut ignored = out.ignored;
        ignored.sort();
        (formatted, ignored)
    }

    #[tokio::test]
    async fn a_file_is_formatted_exactly_when_cargo_fmt_formats_it() {
        let lib = concat!(
            "fn body() {\n    #![rustfmt::skip]\n}\nmod child;\n",
            "#[rustfmt::skip]\n// why\npub mod table;\n#[doc = \"rustfmt::skip\"]\nmod visible;\n#[rustfmt::skip]\nmod group;\n",
            "#[cfg_attr(rustfmt, rustfmt::skip)]\nmod attr;\n#[rustfmt::skip]\n#[path = r\"elsewhere/raw.rs\"]\nmod raw;\n",
            "#[path = \"relocated\"]\nmod inline {\n    #[rustfmt::skip]\n    mod leaf;\n    mod kept;\n}\n",
            "#[rustfmt::skip]\nmod shared;\nmod quiet;\n#[rustfmt::skip]\nmod rustfmt_tables;\n",
        );
        let tree = [
            ("Cargo.toml", PACKAGE),
            ("src/lib.rs", lib),
            ("src/main.rs", "mod shared;\n"),
            ("src/child.rs", "// child\n"),
            ("src/table.rs", "// table\n"),
            ("src/visible.rs", "// visible\n"),
            ("src/group/mod.rs", "mod leaf;\n"),
            ("src/group/leaf.rs", "// group leaf\n"),
            ("src/attr.rs", "// attr\n"),
            ("src/elsewhere/raw.rs", "// raw\n"),
            ("src/relocated/leaf.rs", "// relocated leaf\n"),
            ("src/relocated/kept.rs", "// relocated kept\n"),
            ("src/shared.rs", "// shared\n"),
            ("src/quiet.rs", "#![rustfmt::skip]\nmod inner;\n"),
            ("src/quiet/inner.rs", "// quiet inner\n"),
            ("src/rustfmt_tables.rs", "// tables\n"),
            ("src/stray.rs", "// stray\n"),
            ("tests/fixtures/sample.rs", "// fixture\n"),
        ];
        let sources: Vec<&str> =
            tree.iter().map(|(path, _)| *path).filter(|path| path.ends_with(".rs") && !path.starts_with("src/lib") && !path.starts_with("src/main")).collect();
        let (formatted, ignored) = decided(&tree, &sources, ".").await;
        // A skip inside a function is not the file's; one on a `mod` line covers the file and all below it.
        // A file no target reaches is not formatted either.
        assert_eq!(formatted, ["// child\n", "// relocated kept\n", "// shared\n", "// visible\n"]);
        assert_eq!(
            ignored,
            [
                "src/attr.rs",
                "src/elsewhere/raw.rs",
                "src/group/leaf.rs",
                "src/group/mod.rs",
                "src/quiet.rs",
                "src/quiet/inner.rs",
                "src/relocated/leaf.rs",
                "src/rustfmt_tables.rs",
                "src/stray.rs",
                "src/table.rs",
                "tests/fixtures/sample.rs"
            ]
        );
    }
}
