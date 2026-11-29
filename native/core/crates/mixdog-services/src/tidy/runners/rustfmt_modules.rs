//! Which of the requested files `cargo fmt --all` formats and what it would change, asked of cargo
//! and rustfmt themselves. cargo fmt runs rustfmt over every target root `cargo metadata` lists for
//! the workspace and for the path dependencies it goes on to, one run per edition, and rustfmt
//! walks the module tree from each root, leaving out what a skip attribute or its configuration
//! says. Here the roots come from the same `cargo metadata` and rustfmt runs over them the same
//! way, in check mode with `-l -v`: it names every file it formats, every file it would change and
//! every file whose only change is its line endings, and writes none. No module rule is
//! re-derived, and rustfmt finds each file's configuration and newline style as cargo fmt has it.
//!
//! The roots of the packages that hold a requested file run first; a workspace's other roots run
//! only for a requested file none of those reached, since another target can still declare it. A
//! file of a package cargo can load that rustfmt does not name is not formatted; a file outside any
//! such package is checked alone, as `rustfmt --check <file>` checks it.
#![allow(clippy::disallowed_methods, reason = "the file work runs as durability-lane jobs")]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::shared::*;
use super::stdin::configured;
use crate::lane::on_lane;
use crate::tidy::process::map_limit;

/// What `cargo fmt` does with a requested file.
pub enum Verdict {
    /// It formats the file: whether that would change it, and whether only its line endings.
    Checked { changed: bool, line_endings: bool },
    /// The file lies in no package cargo can load: tidy checks it alone.
    Alone,
    /// It does not format the file: a skip leaves it out or no target reaches it.
    NotFormatted,
    /// rustfmt could not walk a tree the file may belong to, so whether it is formatted is not known.
    Unknown(String),
}

pub struct Selection {
    /// One for each requested file, in order.
    pub verdicts: Vec<Verdict>,
    pub notes: Vec<String>,
}

fn lane_lost() -> String {
    "rustfmt could not run: its lane did not read the module tree".to_owned()
}

/// A requested file that lies in a package: its own path and its package's manifest, both canonical.
struct Located {
    file: PathBuf,
    manifest: PathBuf,
}

/// Whether a manifest is a package's: a virtual workspace's is not. One tidy cannot read is left
/// to cargo, which says why.
fn declares_package(manifest: &Path) -> bool {
    std::fs::read_to_string(manifest).ok().and_then(|text| text.parse::<toml::Table>().ok()).is_none_or(|table| table.contains_key("package"))
}

/// The requested files that lie in a package, and the canonical `cwd` they are shown relative to.
fn locate(cwd: &Path, files: &[String]) -> (PathBuf, Vec<Option<Located>>) {
    let mut packages: HashMap<PathBuf, bool> = HashMap::new();
    let mut one = |file: &String| {
        let file = std::fs::canonicalize(cwd.join(file)).ok()?;
        let manifest = file
            .ancestors()
            .skip(1)
            .map(|dir| dir.join("Cargo.toml"))
            .find(|manifest| *packages.entry(manifest.clone()).or_insert_with(|| manifest.is_file() && declares_package(manifest)))?;
        Some(Located { file, manifest })
    };
    let located = files.iter().map(&mut one).collect();
    (std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned()), located)
}

/// A target root: its file, the edition of the first target that names it (as cargo fmt keeps
/// it), and the manifest of the package it belongs to.
struct Root {
    path: PathBuf,
    edition: String,
    manifest: PathBuf,
}

/// The target roots cargo fmt formats from one manifest, and the manifests of the workspace it
/// runs from (not of the path dependencies it goes on to).
#[derive(Default)]
struct Workspace {
    manifests: HashSet<PathBuf>,
    /// Each root once.
    roots: Vec<Root>,
}

struct Package {
    manifest: PathBuf,
    roots: Vec<(PathBuf, String)>,
    /// Path dependencies outside this metadata, by name: cargo fmt goes on to each once.
    path_deps: Vec<(String, PathBuf)>,
}

fn canonical(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// The packages of one `cargo metadata --no-deps` and the workspace manifest they share.
fn packages(json: &str) -> Result<(PathBuf, Vec<Package>), String> {
    let metadata: Value = serde_json::from_str(json).map_err(|e| format!("cargo metadata printed something other than its JSON: {e}"))?;
    let listed = metadata["packages"].as_array().map(Vec::as_slice).unwrap_or_default();
    let manifests: HashSet<PathBuf> = listed.iter().filter_map(|p| p["manifest_path"].as_str()).map(canonical).collect();
    let package = |p: &Value| {
        let roots = p["targets"].as_array().into_iter().flatten().filter_map(|t| Some((canonical(t["src_path"].as_str()?), t["edition"].as_str()?.to_owned())));
        let path_deps = p["dependencies"].as_array().into_iter().flatten().filter_map(|d| {
            let manifest = std::fs::canonicalize(Path::new(d["path"].as_str()?).join("Cargo.toml")).ok()?;
            (!manifests.contains(&manifest)).then(|| (d["name"].as_str().unwrap_or_default().to_owned(), manifest))
        });
        Package { manifest: canonical(p["manifest_path"].as_str().unwrap_or_default()), roots: roots.collect(), path_deps: path_deps.collect() }
    };
    let root = canonical(&format!("{}/Cargo.toml", metadata["workspace_root"].as_str().unwrap_or_default()));
    Ok((root, listed.iter().map(package).collect()))
}

/// The cargo beside the rustfmt that runs, so both come from one toolchain.
fn cargo(bin: &str) -> String {
    match Path::new(bin).parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => dir.join(format!("cargo{}", std::env::consts::EXE_SUFFIX)).to_string_lossy().into_owned(),
        None => "cargo".to_owned(),
    }
}

/// What cargo says about a manifest.
enum Load {
    Workspace(Workspace),
    /// cargo cannot load it: cargo fmt formats nothing from it.
    Refused(String),
    /// What cargo said could not be read whole, so what cargo fmt formats from it is not known.
    Unknown(String),
}

/// What `cargo fmt --all --manifest-path <manifest>` formats from; `Err` is why nothing could be asked.
async fn load(req: &RunRequest, manifest: &Path) -> Result<Load, String> {
    let mut workspace = Workspace::default();
    let (mut visited, mut seen) = (HashSet::new(), HashSet::new());
    let mut pending = vec![manifest.to_owned()];
    let mut own = true;
    while let Some(manifest) = pending.pop() {
        let args: Vec<String> = ["metadata", "--no-deps", "--format-version", "1", "--manifest-path"]
            .into_iter()
            .map(str::to_owned)
            .chain([manifest.to_string_lossy().into_owned()])
            .collect();
        let r = req.spawn.run(&cargo(&req.bin), &args, &req.cwd, req.timeout, req.cancel.as_ref(), None, None).await;
        if let Some(why) = stopped(req, "cargo", &r) {
            return Err(why);
        }
        if r.truncated {
            return Ok(Load::Unknown(format!("cargo metadata for {} printed more than tidy captures", manifest.display())));
        }
        if r.code != 0 {
            return Ok(Load::Refused(format!("cargo metadata {}", said(&r))));
        }
        let stdout = r.stdout;
        let (root, packages) = match on_lane(req.lane, move || packages(&stdout)).await.map_err(|_| lane_lost())? {
            Ok(read) => read,
            Err(why) => return Ok(Load::Unknown(why)),
        };
        if own {
            workspace.manifests.insert(root);
            workspace.manifests.extend(packages.iter().map(|package| package.manifest.clone()));
            own = false;
        }
        for package in packages {
            let manifest = package.manifest;
            let fresh = package.roots.into_iter().filter(|(root, _)| seen.insert(root.clone()));
            workspace.roots.extend(fresh.map(|(path, edition)| Root { path, edition, manifest: manifest.clone() }));
            pending.extend(package.path_deps.into_iter().filter(|(name, _)| visited.insert(name.clone())).map(|(_, manifest)| manifest));
        }
    }
    Ok(Load::Workspace(workspace))
}

/// What rustfmt said over a set of roots, every path canonical.
#[derive(Default)]
pub struct Walked {
    /// The files it formats.
    pub reached: HashSet<PathBuf>,
    /// The files it would change.
    pub changed: HashSet<PathBuf>,
    /// The files whose only change is their line endings.
    pub line_endings: HashSet<PathBuf>,
    /// Roots it could not walk, each run alone, with what it said.
    pub failed: Vec<(PathBuf, String)>,
}

impl Walked {
    fn absorb(&mut self, other: Walked) {
        self.reached.extend(other.reached);
        self.changed.extend(other.changed);
        self.line_endings.extend(other.line_endings);
        self.failed.extend(other.failed);
    }
}

/// rustfmt's own warnings (a configuration option it does not take) are not a failed walk.
fn only_warnings(stderr: &str) -> bool {
    stderr.lines().map(str::trim).all(|line| line.is_empty() || line.get(..7).is_some_and(|word| word.eq_ignore_ascii_case("warning")))
}

/// The files `rustfmt --check -l -v` names: each it formats (`Formatting <path>`), each it would
/// change (the bare path `-l` prints after it), and each whose newline style alone is wrong.
fn read_check(stdout: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut reached, mut changed, mut line_endings) = (Vec::new(), Vec::new(), Vec::new());
    let mut named = HashSet::new();
    for line in stdout.lines() {
        if let Some(path) = line.strip_prefix("Formatting ") {
            named.insert(path);
            reached.push(path.to_owned());
        } else if let Some(path) = line.strip_prefix("Incorrect newline style in ") {
            line_endings.push(path.to_owned());
        } else if named.contains(line) {
            changed.push(line.to_owned());
        }
    }
    (reached, changed, line_endings)
}

enum Run {
    Done(Walked),
    /// rustfmt did not get through the roots; what it said.
    Incomplete(String),
}

/// One `rustfmt --check -l -v` over `roots` of one edition (`None`: the one its configuration
/// gives). `Err` is why it could not run at all.
async fn run_once(req: &RunRequest, edition: Option<&str>, roots: &[PathBuf]) -> Result<Run, String> {
    let mut args: Vec<String> = req.args.iter().cloned().chain(["--check", "-l", "-v"].map(str::to_owned)).collect();
    // rustfmt refuses an option given twice: an edition the project's arguments give stands.
    if let Some(edition) = edition.filter(|_| !configured(req, "--edition")) {
        args.extend(["--edition".to_owned(), edition.to_owned()]);
    }
    args.extend(roots.iter().map(|root| path_arg(&root.to_string_lossy())));
    let r = req.spawn.run(&req.bin, &args, &req.cwd, req.timeout, req.cancel.as_ref(), None, None).await;
    if let Some(why) = stopped(req, "rustfmt", &r) {
        return Err(why);
    }
    // `--check` exits 1 for a file it would change as well as for a tree it could not walk; any
    // other code (a crash, a signal) is no exit of rustfmt's own.
    if r.truncated || !(r.code == 0 || (r.code == 1 && only_warnings(&r.stderr))) {
        return Ok(Run::Incomplete(said(&r)));
    }
    let (reached, changed, line_endings) = read_check(&r.stdout);
    let canonical = |paths: Vec<String>| paths.into_iter().map(|p| std::fs::canonicalize(&p).unwrap_or_else(|_| PathBuf::from(p))).collect::<HashSet<_>>();
    let walked = on_lane(req.lane, move || Walked {
        reached: canonical(reached),
        changed: canonical(changed),
        line_endings: canonical(line_endings),
        failed: Vec::new(),
    })
    .await
    .map_err(|_| lane_lost())?;
    Ok(Run::Done(walked))
}

/// `roots` run together; a run that does not get through them is run again in halves, down to
/// the single roots it fails on, whose files it then says nothing about.
fn settle<'a>(
    req: &'a RunRequest,
    edition: Option<&'a str>,
    roots: Vec<PathBuf>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Walked, String>> + Send + 'a>> {
    Box::pin(async move {
        match run_once(req, edition, &roots).await? {
            Run::Done(walked) => Ok(walked),
            Run::Incomplete(said) if roots.len() == 1 => Ok(Walked { failed: vec![(roots[0].clone(), said)], ..Default::default() }),
            Run::Incomplete(_) => {
                let (left, right) = roots.split_at(roots.len() / 2);
                let mut walked = settle(req, edition, left.to_vec()).await?;
                walked.absorb(settle(req, edition, right.to_vec()).await?);
                Ok(walked)
            }
        }
    })
}

/// What rustfmt says over the roots of each job (a group index, an edition, roots), gathered by
/// group: `count` groups. Runs of one edition take many roots, as cargo fmt's do; rustfmt formats
/// on one thread, so a job's roots are shared out over as many runs at once as the machine has
/// threads, each within the command-line bound.
async fn walk(req: &RunRequest, jobs: Vec<(usize, Option<String>, Vec<PathBuf>)>, count: usize) -> Result<Vec<Walked>, String> {
    let at_once = std::thread::available_parallelism().map_or(1, usize::from);
    let batches: Vec<(usize, Option<String>, Vec<PathBuf>)> = jobs
        .into_iter()
        .flat_map(|(index, edition, roots)| {
            let share = roots.len().div_ceil(at_once).clamp(1, FILES_PER_SPAWN);
            roots.chunks(share).map(|chunk| (index, edition.clone(), chunk.to_vec())).collect::<Vec<_>>()
        })
        .collect();
    let runs = map_limit(batches, at_once, |(index, edition, roots)| async move { (index, settle(req, edition.as_deref(), roots).await) }).await;
    let mut walked: Vec<Walked> = (0..count).map(|_| Walked::default()).collect();
    for (index, run) in runs {
        walked[index].absorb(run?);
    }
    Ok(walked)
}

/// One job per edition among `roots`.
fn by_edition<'a>(index: usize, roots: impl Iterator<Item = &'a Root>) -> Vec<(usize, Option<String>, Vec<PathBuf>)> {
    let mut jobs: Vec<(usize, Option<String>, Vec<PathBuf>)> = Vec::new();
    for root in roots {
        match jobs.iter_mut().find(|(_, edition, _)| edition.as_deref() == Some(root.edition.as_str())) {
            Some((_, _, paths)) => paths.push(root.path.clone()),
            None => jobs.push((index, Some(root.edition.clone()), vec![root.path.clone()])),
        }
    }
    jobs
}

/// Files checked alone (`(file, edition)`; `None` leaves the edition to rustfmt's configuration),
/// by what rustfmt said over them: canonical paths, one group per edition.
pub async fn check_alone(req: &RunRequest, files: &[(String, Option<String>)]) -> Result<(Vec<PathBuf>, Walked), String> {
    let (cwd, names) = (req.cwd.clone(), files.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>());
    let paths: Vec<PathBuf> = on_lane(req.lane, move || names.iter().map(|f| std::fs::canonicalize(cwd.join(f)).unwrap_or_else(|_| cwd.join(f))).collect())
        .await
        .map_err(|_| lane_lost())?;
    let mut jobs: Vec<(usize, Option<String>, Vec<PathBuf>)> = Vec::new();
    for (path, (_, edition)) in paths.iter().zip(files) {
        match jobs.iter_mut().find(|(_, e, _)| e == edition) {
            Some((_, _, roots)) => roots.push(path.clone()),
            None => jobs.push((0, edition.clone(), vec![path.clone()])),
        }
    }
    let walked = walk(req, jobs, 1).await?.pop().unwrap_or_default();
    Ok((paths, walked))
}

/// What `cargo fmt --all`, run from each file's package, does with each of `req.files`. `Err` is
/// why cargo or rustfmt could not be asked at all.
pub async fn select(req: &RunRequest) -> Result<Selection, String> {
    let (cwd, files) = (req.cwd.clone(), req.files.clone());
    let (cwd, located) = on_lane(req.lane, move || locate(&cwd, &files)).await.map_err(|_| lane_lost())?;
    let shown =
        |path: &Path| path.strip_prefix(&cwd).map_or_else(|_| to_rel(&req.cwd, &path.to_string_lossy()), |rel| rel.to_string_lossy().replace('\\', "/"));
    let mut notes = Vec::new();
    let (workspaces, owners) = load_owners(req, &located, &shown, &mut notes).await?;
    let held: Vec<(usize, &Located)> = located.iter().zip(&owners).filter_map(|(found, owner)| Some(((*owner)?, found.as_ref()?))).collect();
    let roots = |index: usize| match &workspaces[index] {
        Load::Workspace(w) => w.roots.as_slice(),
        _ => &[],
    };
    // The roots of the packages that hold a requested file.
    let owns = |index: usize, root: &Root| held.iter().any(|(at, found)| *at == index && found.manifest == root.manifest);
    let used: Vec<usize> = (0..workspaces.len()).filter(|index| held.iter().any(|(at, _)| at == index)).collect();
    let first = used.iter().flat_map(|&index| by_edition(index, roots(index).iter().filter(|root| owns(index, root)))).collect();
    let mut walked = walk(req, first, workspaces.len()).await?;
    // The workspace's other roots, for a requested file the first walk did not reach.
    let unreached = |index: usize, walked: &[Walked]| {
        walked[index].failed.is_empty() && held.iter().any(|(at, found)| *at == index && !walked[index].reached.contains(&found.file))
    };
    let rest: Vec<_> = used
        .iter()
        .filter(|&&index| unreached(index, &walked))
        .flat_map(|&index| by_edition(index, roots(index).iter().filter(|root| !owns(index, root))))
        .collect();
    if !rest.is_empty() {
        for (at, more) in walk(req, rest, workspaces.len()).await?.into_iter().enumerate() {
            walked[at].absorb(more);
        }
    }
    let verdict = |found: &Located, index: usize| match &workspaces[index] {
        Load::Refused(_) => Verdict::Alone,
        Load::Unknown(why) => Verdict::Unknown(why.clone()),
        Load::Workspace(_) if walked[index].reached.contains(&found.file) => {
            Verdict::Checked { changed: walked[index].changed.contains(&found.file), line_endings: walked[index].line_endings.contains(&found.file) }
        }
        Load::Workspace(_) => match walked[index].failed.first() {
            Some((root, said)) => Verdict::Unknown(format!("rustfmt did not walk the modules of {}: {said}", shown(root))),
            None => Verdict::NotFormatted,
        },
    };
    let verdicts: Vec<Verdict> = located
        .iter()
        .zip(&owners)
        .map(|(found, owner)| match (found, owner) {
            (Some(found), Some(index)) => verdict(found, *index),
            _ => Verdict::Alone,
        })
        .collect();
    if verdicts.iter().any(|verdict| matches!(verdict, Verdict::NotFormatted)) {
        notes.push("cargo fmt does not format these files: a skip attribute leaves them out or no target reaches them".to_owned());
    }
    Ok(Selection { verdicts, notes })
}

/// One workspace load per manifest cargo fmt runs from, and for each located file the index of
/// the load that decides it; a file's verdict comes only from its own.
async fn load_owners(
    req: &RunRequest,
    located: &[Option<Located>],
    shown: &impl Fn(&Path) -> String,
    notes: &mut Vec<String>,
) -> Result<(Vec<Load>, Vec<Option<usize>>), String> {
    let mut workspaces: Vec<Load> = Vec::new();
    let mut by_manifest: HashMap<PathBuf, usize> = HashMap::new();
    let mut owners = Vec::with_capacity(located.len());
    for found in located {
        let Some(found) = found else {
            owners.push(None);
            continue;
        };
        let known = by_manifest
            .get(&found.manifest)
            .copied()
            .or_else(|| workspaces.iter().position(|w| matches!(w, Load::Workspace(w) if w.manifests.contains(&found.manifest))));
        let index = match known {
            Some(index) => index,
            None => {
                let loaded = load(req, &found.manifest).await?;
                if let Load::Refused(why) = &loaded {
                    notes.push(format!("cargo cannot load {}, so its files are formatted alone: {why}", shown(&found.manifest)));
                }
                workspaces.push(loaded);
                workspaces.len() - 1
            }
        };
        by_manifest.insert(found.manifest.clone(), index);
        owners.push(Some(index));
    }
    Ok((workspaces, owners))
}
