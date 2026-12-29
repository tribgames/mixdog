//! What the disk holds of a graph and who answers from it: small changes are written as such, folders and worktrees of one
//! repository share what they have in common, and long lists come in pages.
#![allow(clippy::disallowed_methods, reason = "the test builds a tree on disk with blocking filesystem calls")]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::args::Args;
use super::dispatch::{self, Env};
use super::federation::TrustSnapshot;
use super::graph::{FULL_WALKS, Graph, PARSED};
use super::{GraphCache, output};

const FILES: usize = 120;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// `FILES` modules under `dir`, each calling and importing `src/lib.mjs` there.
fn modules(root: &Path, dir: &str) {
    write(root, &format!("{dir}package.json"), "{}");
    write(root, &format!("{dir}src/lib.mjs"), "export function shared() {\n  return 1;\n}\n");
    for n in 0..FILES {
        write(
            root,
            &format!("{dir}src/m{n:03}.mjs"),
            &format!("import {{ shared }} from './lib.mjs';\nexport function user{n}() {{\n  return shared();\n}}\n"),
        );
    }
}

struct Place {
    tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        Self { tmp, root }
    }

    /// A cache over the place's data folder, as a graph worker starting now has it.
    fn cache(&self) -> GraphCache {
        GraphCache::new(self.data()).with_freshness_window(Duration::ZERO)
    }

    fn data(&self) -> PathBuf {
        self.tmp.path().join("data")
    }

    fn folder(&self) -> PathBuf {
        self.data().join("v12")
    }

    fn paths(&self, ext: &str) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.folder()) else { return Vec::new() };
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == ext)).collect();
        files.sort();
        files
    }

    fn payload(&self, ext: &str) -> PathBuf {
        self.paths(ext).remove(0)
    }

    /// The bytes of each payload with extension `ext`.
    fn payloads(&self, ext: &str) -> Vec<Vec<u8>> {
        self.paths(ext).iter().map(|path| fs::read(path).unwrap()).collect()
    }
}

/// What a graph answers, per file.
fn answers(graph: &Graph) -> Vec<(String, Vec<String>, Vec<String>, Vec<String>)> {
    graph
        .nodes
        .iter()
        .map(|node| (node.rel.clone(), node.symbols.iter().map(|s| s.name.to_owned()).collect(), graph.imports(&node.rel), graph.dependents(&node.rel)))
        .collect()
}

fn from_nothing(root: &Path) -> Vec<(String, Vec<String>, Vec<String>, Vec<String>)> {
    let place = Place::new();
    answers(&place.cache().graph(root, &[]).unwrap().graph)
}

/// How many files `work` parsed on this thread, few enough or read from a cache; the whole builds parse beside it.
fn parsed_in<T>(work: impl FnOnce() -> T) -> (usize, T) {
    let before = PARSED.with(std::cell::Cell::get);
    let _ = super::cache::take_timings();
    let made = work();
    (super::cache::take_timings().parsed.max(PARSED.with(std::cell::Cell::get) - before), made)
}

fn ask(cache: &GraphCache, cwd: &Path, input: Value) -> dispatch::Answer {
    let trust = TrustSnapshot::default();
    dispatch::run(&Args::parse(&input), cwd, &Env { trust: &trust, cache, session_cwd: cwd, cancel: None }).unwrap()
}

#[test]
fn a_change_found_at_a_restart_is_appended_with_the_links_it_moved() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    write(&root, "src/early.mjs", "import { late } from './late.mjs';\nexport const early = late;\n");
    let cache = place.cache();
    cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();
    let written = place.payloads("cgidx");

    write(&root, "src/m003.mjs", "export function changed() {}\n");
    write(&root, "src/late.mjs", "export const late = 1;\n");
    let restarted = place.cache();
    let (parsed, graph) = parsed_in(|| restarted.graph(&root, &[]).unwrap());
    assert_eq!(parsed, 2);
    restarted.flush().unwrap();
    assert_eq!(place.payloads("cgidx"), written, "the snapshot is not written again");
    let log = place.payloads("cglog").remove(0);
    assert!(log.len() < written[0].len() / 4, "{} bytes appended to {}", log.len(), written[0].len());

    let (parsed, again) = parsed_in(|| place.cache().graph(&root, &[]).unwrap());
    assert_eq!(parsed, 0);
    assert_eq!(again.imports("src/early.mjs"), ["src/late.mjs"], "the edge of a file that did not change itself");
    assert_eq!((answers(&graph), answers(&again)), (from_nothing(&root), from_nothing(&root)));
    assert!(again.unchanged);
}

#[test]
fn a_reported_write_of_a_file_no_graph_holds_costs_no_walk_and_no_write_but_an_ignore_file_is_heeded() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let cache = place.cache();
    let first = cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();
    let walks = FULL_WALKS.with(std::cell::Cell::get);
    write(&root, "notes.md", "# notes\n");
    cache.note_changed(&[root.join("notes.md").to_string_lossy().into_owned()]);
    let after = cache.graph(&root, &[]).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first.graph, &after.graph) && !cache.has_pending());
    assert_eq!(FULL_WALKS.with(std::cell::Cell::get), walks);

    write(&root, ".gitignore", "src/m000.mjs\n");
    cache.note_changed(&[root.join(".gitignore").to_string_lossy().into_owned()]);
    assert!(cache.graph(&root, &[]).unwrap().node("src/m000.mjs").is_none(), "ignored, in a folder that is no repository");
    let walks = FULL_WALKS.with(std::cell::Cell::get);
    cache.graph(&root, &[]).unwrap();
    assert_eq!(FULL_WALKS.with(std::cell::Cell::get), walks, "the notice is looked at once");
}

#[test]
fn an_index_of_the_version_before_is_read_and_left_to_its_cores() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let cache = place.cache();
    cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();
    let idx = place.payload("cgidx");
    let plain = place.data().join(idx.file_name().unwrap());
    super::store::write_as_plain(&idx, &plain);
    fs::write(place.data().join("manifest.json"), "{}").unwrap();
    fs::remove_dir_all(place.folder()).unwrap();
    let restarted = place.cache();
    let (parsed, graph) = parsed_in(|| restarted.graph(&root, &[]).unwrap());
    assert_eq!((parsed, answers(&graph)), (0, from_nothing(&root)));

    let before = fs::read(&plain).unwrap();
    write(&root, "src/m003.mjs", "export function changed() {}\n");
    restarted.graph(&root, &[]).unwrap();
    restarted.flush().unwrap();
    assert_eq!(fs::read(&plain).unwrap(), before);
    let (parsed, graph) = parsed_in(|| place.cache().graph(&root, &[]).unwrap());
    assert_eq!((parsed, answers(&graph)), (0, from_nothing(&root)));
    restarted.forget(&root);
    assert!(!plain.exists() && place.payloads("cgidx").is_empty());
}

#[test]
fn a_damaged_snapshot_is_built_anew() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let cache = place.cache();
    cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();
    let idx = place.payload("cgidx");
    let whole = fs::read(&idx).unwrap();
    for at in [30, whole.len() / 4, whole.len() / 2, whole.len() - 60] {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x55;
        fs::write(&idx, bytes).unwrap();
        let (parsed, graph) = parsed_in(|| place.cache().graph(&root, &[]).unwrap());
        assert_eq!((parsed, answers(&graph)), (FILES + 1, from_nothing(&root)), "byte {at}");
    }
}

#[test]
fn a_log_that_ends_in_what_no_reader_takes_hides_no_later_change() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let mut others: Vec<u8> = Vec::new();
    // The rest of an append that was cut short, a frame gone bad, and the log of the snapshot before this one.
    for (round, damage) in ["cut", "bad", "others"].into_iter().enumerate() {
        let cache = place.cache();
        for step in 0..3 {
            write(&root, "src/m003.mjs", &format!("export function at{round}{step}() {{}}\n"));
            cache.graph(&root, &[]).unwrap();
            cache.flush().unwrap();
        }
        let log = place.payload("cglog");
        let mut bytes = fs::read(&log).unwrap();
        match damage {
            "cut" => {
                others = bytes.clone();
                bytes.extend_from_slice(&others[..20]);
            }
            "bad" => {
                let at = bytes.len() - 30;
                bytes[at] ^= 0x55;
            }
            _ => bytes = others.clone(),
        }
        fs::write(&log, bytes).unwrap();
        let restarted = place.cache();
        assert_eq!(answers(&restarted.graph(&root, &[]).unwrap().graph), from_nothing(&root), "{damage}");
        write(&root, "src/m004.mjs", &format!("export function after{round}() {{}}\n"));
        restarted.graph(&root, &[]).unwrap();
        restarted.flush().unwrap();
        let (parsed, graph) = parsed_in(|| place.cache().graph(&root, &[]).unwrap());
        assert_eq!((parsed, answers(&graph)), (0, from_nothing(&root)), "{damage}");
    }
}

/// The helper of a core that ended badly may still write when the next one does.
#[test]
fn two_helpers_on_one_folder_leave_an_index_of_what_the_last_one_saw() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let first = place.cache();
    first.graph(&root, &[]).unwrap();
    first.flush().unwrap();
    let second = place.cache();
    second.graph(&root, &[]).unwrap();
    for (step, cache) in [&first, &second, &first, &first, &second].into_iter().enumerate() {
        write(&root, &format!("src/m00{step}.mjs"), "export function changed() {}\n");
        cache.graph(&root, &[]).unwrap();
        cache.flush().unwrap();
        let (parsed, graph) = parsed_in(|| place.cache().graph(&root, &[]).unwrap());
        assert_eq!((parsed, answers(&graph)), (0, from_nothing(&root)), "step {step}");
    }
}

#[test]
fn an_import_of_a_removed_file_is_none_of_a_file_that_takes_its_name() {
    for restart in [false, true] {
        let place = Place::new();
        let root = place.root.join("proj");
        modules(&root, "");
        write(&root, "src/B.java", "package x;\npublic class B {}\n");
        write(&root, "src/A.java", "package y;\nimport x.B;\npublic class A { B b; }\n");
        let mut cache = place.cache();
        assert_eq!(cache.graph(&root, &[]).unwrap().imports("src/A.java"), ["src/B.java"]);
        cache.flush().unwrap();
        fs::remove_file(root.join("src/B.java")).unwrap();
        if restart {
            cache = place.cache();
        }
        cache.graph(&root, &[]).unwrap();
        cache.flush().unwrap();
        write(&root, "src/B.java", "package z;\npublic class C {}\n");
        cache.graph(&root, &[]).unwrap();
        cache.flush().unwrap();
        let (parsed, graph) = parsed_in(|| place.cache().graph(&root, &[]).unwrap());
        assert_eq!((parsed, graph.imports("src/A.java")), (0, Vec::new()), "restart {restart}");
    }
}

/// A repository's main folder and a worktree of it, with the same files.
fn repository(place: &Place) -> (PathBuf, PathBuf) {
    let (main, tree) = (place.root.join("main"), place.root.join("tree"));
    write(&main, ".git/HEAD", "ref: refs/heads/main\n");
    write(&main, ".git/worktrees/tree/commondir", "../..\n");
    write(&tree, ".git", &format!("gitdir: {}\n", main.join(".git/worktrees/tree").display()));
    modules(&main, "");
    modules(&tree, "");
    (main, tree)
}

#[test]
fn a_worktree_takes_its_main_folders_records_and_its_copy_is_the_first_to_go() {
    let place = Place::new();
    let (main, tree) = repository(&place);
    let other = place.root.join("other");
    modules(&other, "");
    let cache = place.cache();
    for root in [&other, &main] {
        cache.graph(root, &[]).unwrap();
        cache.flush().unwrap();
    }
    write(&tree, "src/m003.mjs", "export function changed() {}\n");
    let (parsed, graph) = parsed_in(|| cache.graph(&tree, &[]).unwrap());
    assert_eq!((parsed, answers(&graph)), (1, from_nothing(&tree)));
    cache.flush().unwrap();

    let held: u64 = place.payloads("cgidx").iter().map(|bytes| bytes.len() as u64).sum();
    let tight = place.cache().with_disk_budget(held - 1);
    std::thread::sleep(Duration::from_millis(5));
    tight.graph(&main, &[]).unwrap();
    tight.flush().unwrap();
    let mut kept = tight.roots();
    kept.sort();
    assert_eq!(kept, [main, other], "the older of two unrelated graphs stays before a copy of a kept one");
}

#[test]
fn a_folder_of_an_indexed_project_is_answered_from_the_projects_graph_as_from_its_own() {
    let place = Place::new();
    let root = place.root.join("proj");
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    write(&root, ".gitignore", "vendor/\n");
    modules(&root, "");
    modules(&root, "pkg/");
    modules(&root, "vendor/dep/");
    write(&root, "pkg/src/out.mjs", "import { shared } from '../../src/lib.mjs';\nexport const out = shared();\n");
    let folder = root.join("pkg");
    let cache = place.cache();
    cache.graph(&root, &[]).unwrap();
    let (parsed, view) = parsed_in(|| cache.graph(&folder, &[]).unwrap());
    assert_eq!((parsed, answers(&view)), (0, from_nothing(&folder)));
    assert_eq!(cache.held_roots().len(), 1);
    let same = cache.graph(&folder, &[]).unwrap();
    assert!(std::sync::Arc::ptr_eq(&view.graph, &same.graph));

    // An edit seen by the walk, one only the read of the anchored file can tell, and a file gone.
    write(&root, "pkg/src/m001.mjs", "import { user2 } from './m002.mjs';\nexport function changed() {\n  return user2();\n}\n");
    let (parsed, view) = parsed_in(|| cache.graph(&folder, &[]).unwrap());
    assert_eq!((parsed, answers(&view)), (1, from_nothing(&folder)));
    let quiet = folder.join("src/lib.mjs");
    let stamp = fs::metadata(&quiet).unwrap().modified().unwrap();
    fs::write(&quiet, "export function sharee() {\n  return 1;\n}\n").unwrap();
    fs::OpenOptions::new().write(true).open(&quiet).unwrap().set_modified(stamp).unwrap();
    let anchored = ask(&cache, &folder, json!({ "mode": "impact", "files": ["src/lib.mjs"], "cwd": folder.to_string_lossy() }));
    assert!(anchored.text.contains("importers\t"), "{}", anchored.text);
    assert_eq!(answers(&cache.graph(&folder, &[]).unwrap().graph), from_nothing(&folder));
    fs::remove_file(folder.join("src/m004.mjs")).unwrap();
    assert_eq!(answers(&cache.graph(&folder, &[]).unwrap().graph), from_nothing(&folder));
    cache.flush().unwrap();
    assert_eq!(cache.roots(), [root.clone()]);

    let dep = root.join("vendor/dep");
    assert_eq!(answers(&cache.graph(&dep, &[]).unwrap().graph), from_nothing(&dep));
    assert_eq!(cache.held_roots().len(), 2, "the project does not index what it ignores");

    let sub = root.join("sub");
    write(&sub, ".git/HEAD", "ref: refs/heads/main\n");
    write(&sub, ".git/info/exclude", "src/m000.mjs\n");
    modules(&sub, "");
    cache.graph(&root, &[]).unwrap();
    let own = cache.graph(&sub, &[]).unwrap();
    assert!(own.node("src/m000.mjs").is_none() && own.node("src/m001.mjs").is_some(), "a checkout in the project has excludes of its own");
}

/// The rows of every page of `mode`, `limit` a page, and what the first page says last.
fn all_pages(cache: &GraphCache, root: &Path, args: &Value, limit: usize, is_row: impl Fn(&str) -> bool) -> (Vec<String>, String) {
    let (mut rows, mut first) = (Vec::new(), String::new());
    for page in 1.. {
        let mut input = args.clone();
        input["limit"] = json!(limit);
        input["page"] = json!(page);
        let answer = ask(cache, root, input);
        if answer.text.contains("is past the end") {
            break;
        }
        rows.extend(answer.text.lines().filter(|line| is_row(line)).map(str::to_owned));
        if page == 1 {
            first = answer.text;
        }
    }
    (rows, first)
}

#[test]
fn callers_importers_and_impact_come_in_pages_that_tell_the_total() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let exports: String = (0..70).map(|n| format!("export const name{n:02} = {n};\n")).collect();
    write(&root, "src/many.mjs", &exports);
    let names: Vec<String> = (0..70).map(|n| format!("name{n:02}")).collect();
    write(&root, "src/takes.mjs", &format!("import {{ {} }} from './many.mjs';\n", names.join(", ")));
    let cache = place.cache();
    let row = |line: &str| line.starts_with("src/m");
    let (rows, first) = all_pages(&cache, &root, &json!({ "mode": "callers", "symbols": ["shared"] }), 50, row);
    assert_eq!(rows.len(), FILES, "{first}");
    assert!(rows.is_sorted() && first.ends_with("... +70 more of 120 call sites (pass page:2 to continue)"), "{first}");
    let (rows, first) = all_pages(&cache, &root, &json!({ "mode": "importers", "files": ["src/lib.mjs"] }), 50, row);
    assert_eq!(rows.len(), FILES, "{first}");
    assert!(rows.is_sorted() && first.ends_with("... +70 more of 120 importers (pass page:2 to continue)"), "{first}");
    let (rows, first) = all_pages(&cache, &root, &json!({ "mode": "impact", "files": ["src/many.mjs"] }), 50, |line| line.starts_with("name"));
    assert_eq!(rows.len(), 70, "{first}");
    assert!(first.contains("\n... +20 more of 70 symbols (pass page:2 to continue)\n"), "{first}");
}

#[test]
fn an_answer_cut_at_the_budget_names_the_page_that_goes_on_from_it() {
    let place = Place::new();
    let root = place.root.join("proj");
    modules(&root, "");
    let cache = place.cache();
    let mut input = json!({ "mode": "callers", "symbols": ["shared"] });
    let mut rows: Vec<String> = Vec::new();
    for _ in 0..FILES {
        let args = Args::parse(&input);
        let answer = ask(&cache, &root, input.clone());
        let (text, whole) = output::wrap_with_status(answer.text, &answer.warnings, &args, 2_000, &mut Vec::new(), answer.listing);
        rows.extend(text.lines().filter(|line| line.starts_with("src/m")).map(str::to_owned));
        let last = text.lines().last().unwrap();
        let Some((limit, page)) = last.split_once("pass limit:").and_then(|(_, rest)| rest.split_once(" page:")) else {
            if whole && !last.contains("pass page:") {
                break;
            }
            input["page"] = json!(input["page"].as_u64().unwrap_or(1) + 1);
            continue;
        };
        input["limit"] = json!(limit.parse::<u64>().unwrap());
        input["page"] = json!(page.split(' ').next().unwrap().parse::<u64>().unwrap());
    }
    assert_eq!(rows.len(), FILES, "{rows:?}");
    assert!(rows.windows(2).all(|two| two[0] < two[1]), "each row once, in order: {rows:?}");
}

#[test]
fn a_folder_of_many_projects_says_which_it_left_out() {
    let place = Place::new();
    super::roots::LAYOUT.with(|l| *l.borrow_mut() = Some(super::roots::Layout { root: place.root.clone(), boundaries: None }));
    let many = place.root.join("many");
    for n in 1..=10 {
        write(&many, &format!("p{n:02}/package.json"), "{}");
        write(&many, &format!("p{n:02}/x.mjs"), "export function f() {}\n");
    }
    let answer = ask(&place.cache(), &many, json!({ "mode": "definition", "symbols": ["f"] }));
    assert!(!answer.complete);
    let told = answer.warnings.prefix(answer.text);
    assert!(told.starts_with("[warning] answered from 8 project(s); 2 more in this folder left out: p09, p10. Ask for one with cwd, e.g. cwd:"), "{told}");
}
