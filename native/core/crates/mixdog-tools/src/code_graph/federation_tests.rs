//! Where a `code_graph` call looks: a folder that is a project answers from itself; a folder that only holds projects
//! answers per project; a folder with neither is refused or read plain; an anchor that names the working folder means
//! "search here".
#![allow(clippy::disallowed_methods, reason = "the test builds a tree on disk with blocking filesystem calls")]

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::args::Args;
use super::dispatch::{self, Answer, Env};
use super::federation::TrustSnapshot;

const SENTINEL: &str = "{\"name\":\"p\"}\n";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A tree where the walk up from a folder ends at the tree: no sentinel of the machine above it is ever found.
fn tree() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    super::roots::LAYOUT.with(|l| *l.borrow_mut() = Some(super::roots::Layout { root: root.clone(), boundaries: None }));
    for (name, text) in [("alpha", "src/a.mjs"), ("beta", "lib/b.mjs")] {
        write(&root, &format!("multi/{name}/package.json"), SENTINEL);
        write(&root, &format!("multi/{name}/{text}"), "export function shared() {\n  return 1;\n}\n");
    }
    write(&root, "multi/beta/lib/b.mjs", "export function shared() {\n  return 2;\n}\n\nexport function onlyBeta() {\n  return 3;\n}\n");
    write(&root, "multi/plain/c.mjs", "export function plainFn() {\n  return 1;\n}\n");
    write(&root, "one/solo/package.json", SENTINEL);
    write(&root, "one/solo/s.mjs", "export function soloFn() {\n  return 1;\n}\n");
    write(&root, "proj/package.json", SENTINEL);
    write(&root, "proj/src/a.mjs", "export function alpha() {\n  return 1;\n}\n");
    for n in 1..=10 {
        write(&root, &format!("many/p{n:02}/package.json"), SENTINEL);
        write(&root, &format!("many/p{n:02}/x.mjs"), "export function f() {\n  return 1;\n}\n");
    }
    (tmp, root)
}

fn ask(cwd: &Path, input: Value) -> Result<Answer, String> {
    let cache_dir = tempfile::tempdir().unwrap();
    let cache = super::GraphCache::new(cache_dir.path().join("cache"));
    let trust = TrustSnapshot::default();
    let env = Env { trust: &trust, cache: &cache, session_cwd: cwd, cancel: None };
    dispatch::run(&Args::parse(&input), cwd, &env)
}

fn sorted(roots: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    let mut roots = roots.unwrap_or_default();
    roots.sort();
    roots
}

#[test]
fn a_folder_that_holds_several_projects_answers_one_section_per_project() {
    let (_tmp, root) = tree();
    let multi = root.join("multi");
    let answer = ask(&multi, json!({ "mode": "overview" })).unwrap();
    let sections: Vec<&str> = answer.text.lines().filter(|l| l.starts_with("# project ")).collect();
    assert_eq!(sections.len(), 2, "{}", answer.text);
    assert!(sections[0].starts_with("# project alpha [") && sections[1].starts_with("# project beta ["), "{}", answer.text);
    assert_eq!(sorted(answer.dependency_roots), vec![multi.clone(), multi.join("alpha"), multi.join("beta")]);
    assert!(answer.complete);
}

#[test]
fn a_definition_over_several_projects_says_which_project_has_no_match() {
    let (_tmp, root) = tree();
    let answer = ask(&root.join("multi"), json!({ "mode": "definition", "symbol": "onlyBeta" })).unwrap();
    let text = answer.text;
    let (alpha, beta) = text.split_once("# project beta [").expect("a section for beta");
    assert!(alpha.starts_with("# project alpha [") && alpha.contains("(no symbol matches in cwd="), "{text}");
    assert!(beta.contains("lib/b.mjs:5-7") && beta.contains("export function onlyBeta() {"), "{text}");
    let [body] = answer.sources.as_slice() else { panic!("{:?}", answer.sources) };
    assert_eq!(body.path, root.join("multi/beta/lib/b.mjs"));
    assert_eq!(text.lines().collect::<Vec<_>>()[body.rows.clone()], ["5\texport function onlyBeta() {", "6\t  return 3;", "7\t}"]);
}

#[test]
fn a_mode_that_needs_one_project_is_refused_where_the_folder_holds_two() {
    let (_tmp, root) = tree();
    let refusal = ask(&root.join("multi"), json!({ "mode": "imports" })).err().expect("the call is refused");
    assert!(refusal.starts_with("code_graph: cwd '"), "{refusal}");
    assert!(refusal.contains("is not inside a project") && refusal.contains("holds 2 separate project roots (\"alpha\", \"beta\")"), "{refusal}");
    assert!(
        refusal.ends_with(
            "Refusing to index an arbitrary tree. Switch Project with the session tool (set-project), or pass an explicit 'cwd' (repo root) or a 'files' anchor."
        ),
        "{refusal}"
    );
}

#[test]
fn a_nearest_sentinel_above_the_temp_boundary_is_named_but_never_adopted() {
    let tmp = tempfile::tempdir().unwrap();
    let above = tmp.path().canonicalize().unwrap().join("above");
    let temp = above.join("temp");
    let multi = temp.join("ws/multi");
    write(&above, "package.json", SENTINEL);
    for name in ["alpha", "beta"] {
        write(&multi, &format!("{name}/package.json"), SENTINEL);
        write(&multi, &format!("{name}/x.mjs"), "export function x() {}\n");
    }
    super::roots::LAYOUT.with(|l| {
        *l.borrow_mut() = Some(super::roots::Layout { root: tmp.path().canonicalize().unwrap(), boundaries: Some(vec![temp.clone()]) });
    });
    let refusal = ask(&multi, json!({ "mode": "imports" })).err().expect("the call is refused");
    assert!(refusal.contains("The nearest sentinel is at '") && refusal.contains("(home/temp), which is never auto-adopted."), "{refusal}");
}

#[test]
fn a_folder_over_the_child_cap_federates_only_the_first_eight_projects() {
    let (_tmp, root) = tree();
    let many = root.join("many");
    let answer = ask(&many, json!({ "mode": "overview" })).unwrap();
    let sections = answer.text.lines().filter(|l| l.starts_with("# project ")).count();
    assert_eq!(sections, 8, "{}", answer.text);
    assert!(answer.text.contains("# project p08 [") && !answer.text.contains("# project p09 ["), "{}", answer.text);
}

#[test]
fn a_folder_holding_one_project_is_answered_as_that_project() {
    let (_tmp, root) = tree();
    let one = root.join("one");
    let answer = ask(&one, json!({ "mode": "overview" })).unwrap();
    assert!(answer.text.starts_with("# project solo ["), "{}", answer.text);
    assert_eq!(sorted(answer.dependency_roots), vec![one.clone(), one.join("solo")]);
}

#[test]
fn a_loose_folder_with_no_project_below_is_read_as_it_is() {
    let (_tmp, root) = tree();
    let plain = root.join("multi/plain");
    let answer = ask(&plain, json!({ "mode": "overview" })).unwrap();
    assert_eq!(answer.text, "files\t1\nedges\t0\njavascript\t1");
    assert_eq!(answer.dependency_roots, Some(vec![plain]));
}

#[test]
fn a_file_anchor_routes_the_call_to_the_project_that_owns_it() {
    let (_tmp, root) = tree();
    let multi = root.join("multi");
    let answer = ask(&multi, json!({ "mode": "overview", "file": "alpha/src/a.mjs" })).unwrap();
    assert!(answer.text.starts_with("file: alpha/src/a.mjs\nlanguage: javascript"), "{}", answer.text);
    assert_eq!(sorted(answer.dependency_roots), vec![multi.clone(), multi.join("alpha/src/a.mjs")]);
}

#[test]
fn file_anchors_in_two_projects_are_refused_with_the_projects_to_choose_from() {
    let (_tmp, root) = tree();
    let refusal = ask(&root.join("multi"), json!({ "mode": "overview", "files": ["alpha/src/a.mjs", "beta/lib/b.mjs"] })).err().expect("the call is refused");
    assert!(refusal.starts_with("code_graph: cwd '") && refusal.contains("is not inside a project, and the files share no one project root ('"), "{refusal}");
    assert!(refusal.contains("); pass `cwd` set to the root folder of the repository that holds them, one call per repository."), "{refusal}");
    assert!(refusal.ends_with("Project roots under this cwd: \"alpha\", \"beta\" — anchor the call inside one of them."), "{refusal}");
}

#[test]
fn file_anchors_in_packages_of_one_repository_root_at_the_repository() {
    let (_tmp, root) = tree();
    write(&root, "mono/package.json", SENTINEL);
    write(&root, "mono/packages/core/package.json", SENTINEL);
    write(&root, "mono/packages/core/src/a.mjs", "export function coreFn() {\n  return 1;\n}\n");
    write(&root, "mono/packages/schema/package.json", SENTINEL);
    write(&root, "mono/packages/schema/src/b.mjs", "export function schemaFn() {\n  return 2;\n}\n");
    let files = [root.join("mono/packages/core/src/a.mjs"), root.join("mono/packages/schema/src/b.mjs")].map(|p| p.to_string_lossy().into_owned());
    let answer = ask(&root.join("proj"), json!({ "mode": "outline", "files": files })).unwrap();
    assert!(answer.text.contains("coreFn (L1-3)") && answer.text.contains("schemaFn (L1-3)"), "{}", answer.text);
    assert!(answer.dependency_roots.unwrap_or_default().contains(&root.join("mono")));
}

#[test]
fn file_anchors_in_a_tree_no_project_claims_root_at_the_folder_that_holds_them() {
    let (_tmp, root) = tree();
    write(&root, "loose/src/constants/prompts.ts", "export function prompts(): string {\n  return '';\n}\n");
    write(&root, "loose/src/context.ts", "export function context(): number {\n  return 1;\n}\n");
    let files = [root.join("loose/src/constants/prompts.ts"), root.join("loose/src/context.ts")].map(|p| p.to_string_lossy().into_owned());
    let answer = ask(&root.join("proj"), json!({ "mode": "outline", "files": files })).unwrap();
    assert!(answer.text.contains("prompts (L1-3)") && answer.text.contains("context (L1-3)"), "{}", answer.text);
    assert!(answer.dependency_roots.unwrap_or_default().contains(&root.join("loose/src")));
}

#[test]
fn file_anchors_in_sibling_folders_no_project_claims_are_refused_not_rooted_above_them() {
    let (_tmp, root) = tree();
    write(&root, "archive/team-a/x.ts", "export function x(): number {\n  return 1;\n}\n");
    write(&root, "archive/team-b/y.ts", "export function y(): number {\n  return 2;\n}\n");
    let files = [root.join("archive/team-a/x.ts"), root.join("archive/team-b/y.ts")].map(|p| p.to_string_lossy().into_owned());
    let refusal = ask(&root.join("proj"), json!({ "mode": "references", "symbols": "x", "files": files })).err().expect("`archive` is no anchor's folder");
    assert!(refusal.contains("no project root above '") && refusal.ends_with("one call per repository."), "{refusal}");
}

#[test]
fn file_anchors_in_two_checkouts_under_one_marker_are_refused() {
    let (_tmp, root) = tree();
    write(&root, "checkouts/package.json", SENTINEL);
    for name in ["a", "b"] {
        write(&root, &format!("checkouts/{name}/.git/HEAD"), "ref: refs/heads/main\n");
        write(&root, &format!("checkouts/{name}/package.json"), SENTINEL);
        write(&root, &format!("checkouts/{name}/src/m.mjs"), "export function m() {\n  return 1;\n}\n");
    }
    let files = [root.join("checkouts/a/src/m.mjs"), root.join("checkouts/b/src/m.mjs")].map(|p| p.to_string_lossy().into_owned());
    let refusal = ask(&root.join("proj"), json!({ "mode": "outline", "files": files })).err().expect("two repositories are not one project");
    assert!(refusal.contains(&format!("'{}'", root.join("checkouts/a").display())) && refusal.ends_with("one call per repository."), "{refusal}");
}

/// From a folder no project claims, the next fallback (the folder itself, which holds no project at its own level) would
/// combine the two checkouts the project rule refused.
#[test]
fn file_anchors_in_two_checkouts_are_refused_from_a_folder_no_project_claims() {
    let (_tmp, root) = tree();
    write(&root, "ws/group/repos/package.json", SENTINEL);
    for name in ["a", "b"] {
        write(&root, &format!("ws/group/repos/{name}/.git/HEAD"), "ref: refs/heads/main\n");
        write(&root, &format!("ws/group/repos/{name}/src/m.mjs"), "export function m() {\n  return 1;\n}\n");
    }
    let files = ["group/repos/a/src/m.mjs", "group/repos/b/src/m.mjs"];
    let refusal = ask(&root.join("ws"), json!({ "mode": "outline", "files": files })).err().expect("two repositories are never one tree");
    assert!(refusal.contains("is not inside a project") && refusal.ends_with("one call per repository."), "{refusal}");
}

/// Home and temp (and a drive root, or a folder above one of them) are never the indexed tree, whichever rule picks it:
/// files lying directly in one, or a working folder that is one or holds one.
#[test]
fn home_and_temp_are_never_a_selected_root() {
    let (_tmp, root) = tree();
    let (home, temp) = (root.join("users/me"), root.join("users/me/temp"));
    super::roots::LAYOUT.with(|l| *l.borrow_mut() = Some(super::roots::Layout { root: root.clone(), boundaries: Some(vec![home.clone(), temp.clone()]) }));
    for dir in [&home, &temp] {
        write(dir, "a.mjs", "export function a() {\n  return 1;\n}\n");
        write(dir, "b.mjs", "export function b() {\n  return 2;\n}\n");
        let both = [dir.join("a.mjs"), dir.join("b.mjs")].map(|p| p.to_string_lossy().into_owned());
        let refusal = ask(&root.join("proj"), json!({ "mode": "references", "symbols": "a", "files": both })).err().expect("two files");
        assert!(refusal.ends_with("one call per repository."), "{refusal}");
        let one = dir.join("a.mjs").to_string_lossy().into_owned();
        let refusal = ask(&root.join("proj"), json!({ "mode": "outline", "files": [one] })).err().expect("one file");
        assert!(refusal.ends_with("; pass `cwd` set to the root folder of the repository that holds it."), "{refusal}");
        let refusal = ask(dir, json!({ "mode": "references", "symbols": "a", "file": "a.mjs" })).err().expect("a file in the working folder");
        assert!(refusal.ends_with("; pass `cwd` set to the root folder of the repository that holds it."), "{refusal}");
    }
    for cwd in [temp.clone(), root.join("users")] {
        let refusal = ask(&cwd, json!({ "mode": "overview" })).err().expect("the working folder is no root");
        assert!(refusal.contains("Refusing to index an arbitrary tree."), "{refusal}");
    }
}

/// A checkout whose temp folder lies inside it (`TMPDIR=$WORKSPACE/.tmp`) stays the project of its files outside that
/// folder: a marker above temp is a project, not a guess.
#[test]
fn a_marked_project_holding_the_temp_folder_stays_the_project_of_its_files() {
    let (_tmp, root) = tree();
    let repo = root.join("repo");
    write(&repo, "package.json", SENTINEL);
    write(&repo, "src/a.mjs", "export function a() {\n  return 1;\n}\n");
    write(&repo, "lib/b.mjs", "export function b() {\n  return 2;\n}\n");
    write(&repo, ".tmp/scratch.txt", "x\n");
    super::roots::LAYOUT.with(|l| {
        *l.borrow_mut() = Some(super::roots::Layout { root: root.clone(), boundaries: Some(vec![root.join("users/me"), repo.join(".tmp")]) });
    });
    let (a, b) = (repo.join("src/a.mjs").to_string_lossy().into_owned(), repo.join("lib/b.mjs").to_string_lossy().into_owned());
    for files in [vec![a.clone()], vec![a, b]] {
        let answer = ask(&root.join("proj"), json!({ "mode": "outline", "files": &files })).unwrap();
        assert!(answer.dependency_roots.unwrap_or_default().contains(&repo), "{files:?}");
    }
    let answer = ask(&repo, json!({ "mode": "outline", "file": "src/a.mjs" })).unwrap();
    assert!(answer.dependency_roots.unwrap_or_default().contains(&repo), "a file inside the working folder");
}

/// `canonicalize` spells Windows paths `\\?\C:\…`: that `?` is part of the path, not a glob.
#[test]
fn a_windows_verbatim_prefix_is_no_wildcard() {
    assert!(!super::roots::is_wildcard(r"\\?\C:\work\proj\src\a.ts"));
    assert!(!super::roots::is_wildcard("//?/C:/work/proj/src/a.ts"));
    assert!(super::roots::is_wildcard(r"\\?\C:\work\proj\src\*.ts"));
    assert!(super::roots::is_wildcard("src/a?.ts"));
}

#[test]
fn file_anchors_in_separate_repositories_are_refused_with_the_cwd_remedy() {
    let (_tmp, root) = tree();
    write(&root, "loose/src/context.ts", "export function context(): number {\n  return 1;\n}\n");
    let files = [root.join("multi/alpha/src/a.mjs"), root.join("loose/src/context.ts")].map(|p| p.to_string_lossy().into_owned());
    let refusal = ask(&root.join("proj"), json!({ "mode": "outline", "files": files })).err().expect("the call is refused");
    assert!(refusal.contains("the files lie outside the cwd's project '"), "the session cwd is a project: {refusal}");
    assert!(!refusal.contains("is not inside a project"), "{refusal}");
    assert!(refusal.contains(&format!("'{}'", root.join("multi/alpha").display())) && refusal.contains("no project root above '"), "{refusal}");
    assert!(refusal.ends_with("); pass `cwd` set to the root folder of the repository that holds them, one call per repository."), "{refusal}");
}

#[test]
fn an_anchor_that_is_the_working_folder_means_search_here_for_symbol_modes() {
    let (_tmp, root) = tree();
    let proj = root.join("proj");
    let found = ask(&proj, json!({ "mode": "definition", "symbol": "alpha", "file": "." })).unwrap();
    assert!(found.text.contains("src/a.mjs:1-3") && found.text.contains("export function alpha() {"), "{}", found.text);
    assert_eq!(found.dependency_roots, Some(vec![proj.clone()]), "the dropped anchor adds no root");
    let also = ask(&proj, json!({ "mode": "definition", "symbol": "alpha", "files": [".", "./"] })).unwrap();
    assert_eq!(also.text, found.text);
}
