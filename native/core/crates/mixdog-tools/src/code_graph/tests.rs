//! Golden tests: every `fixtures/tools/code_graph/*.json` case against a small project.
#![allow(clippy::disallowed_methods, reason = "the test builds a project on disk with blocking filesystem calls")]

use std::fs;
use std::path::Path;

use serde_json::Value;

use super::args::Args;
use super::dispatch;

fn project_with_sentinel() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("src/a.mjs"), "export const a = 1;\n").unwrap();
    fs::write(root.join("src/b.mjs"), "import { a } from './a.mjs';\nexport const b = a;\n").unwrap();
    let root = root.canonicalize().unwrap();
    (tmp, root)
}

/// A cache in a temp directory that lives as long as the returned guard.
/// Disables the freshness window so unit tests that mutate disk directly without write notices verify immediately.
fn no_cache() -> (tempfile::TempDir, super::GraphCache) {
    let dir = tempfile::tempdir().unwrap();
    let cache = super::GraphCache::new(dir.path().join("cache")).with_freshness_window(std::time::Duration::ZERO);
    (dir, cache)
}

struct NoTrust;

#[async_trait::async_trait]
impl super::TrustedRoots for NoTrust {
    async fn registered(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }

    async fn selected(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

/// A trust snapshot that knows no registered, selected or cached root.
fn no_roots() -> super::federation::TrustSnapshot {
    super::federation::TrustSnapshot::default()
}

fn run_with(input: Value, cwd: &Path) -> super::dispatch::Answer {
    let (_dir, cache) = no_cache();
    let env = dispatch::Env { trust: &no_roots(), cache: &cache, session_cwd: cwd, cancel: None };
    dispatch::run(&Args::parse(&input), cwd, &env).unwrap()
}

#[test]
fn a_build_reuses_cached_files_only_while_their_signature_matches() {
    let (_tmp, root) = project_with_sentinel();
    fs::write(root.join("src/a.mjs"), "export const alpha_sym = 1;\n").unwrap();
    fs::write(root.join("src/b.mjs"), "import { alpha_sym } from './a.mjs';\nexport const b = alpha_sym;\n").unwrap();
    let (cache_dir, cache) = no_cache();
    let symbol_of = |graph: &super::graph::Graph| graph.node("src/a.mjs").unwrap().symbols.get(0).name.to_owned();
    let first = super::graph::Graph::build(&root, &[], &cache).unwrap();
    assert_eq!(symbol_of(&first), "alpha_sym");
    cache.flush().unwrap();
    // Alter the cached copy in place: a build that answers with it has reused the entry.
    let payload =
        fs::read_dir(cache_dir.path().join("cache/v12")).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "cgidx")).unwrap();
    let stored = fs::read(&payload).unwrap();
    assert!(!stored.windows(b"export const alpha_sym".len()).any(|w| w == b"export const alpha_sym"), "the payload holds no source text");
    super::store::patch_symbol_text_in_idx(&payload, "alpha_sym", "omega_sym");
    let reused = super::graph::Graph::build(&root, &[], &cache).unwrap();
    assert_eq!(symbol_of(&reused), "omega_sym", "an unchanged file comes from the cache");
    // A changed file (new size) is read and parsed again.
    fs::write(root.join("src/a.mjs"), "export const alpha_sym = 123;\n").unwrap();
    let reparsed = super::graph::Graph::build(&root, &[], &cache).unwrap();
    assert_eq!(symbol_of(&reparsed), "alpha_sym");
    assert_eq!(reparsed.node("src/a.mjs").unwrap().read().text(), "export const alpha_sym = 123;\n");
    assert_eq!(reparsed.imports("src/b.mjs"), vec!["src/a.mjs".to_owned()]);
}

/// What a graph answers, per file: its symbols, the imports it resolves and the files that depend on it.
fn answers(graph: &super::graph::Graph) -> Vec<(String, Vec<String>, Vec<String>, Vec<String>)> {
    let mut rows: Vec<_> = graph
        .nodes
        .iter()
        .map(|node| (node.rel.clone(), node.symbols.iter().map(|s| s.name.to_owned()).collect(), graph.imports(&node.rel), graph.dependents(&node.rel)))
        .collect();
    rows.sort();
    rows
}

/// A scoped build (the root minus a nested project) is held and refreshed like a whole root's: a second call reuses it, and
/// after edits, an addition and a deletion it answers exactly as a build from nothing does, parsing only what changed.
#[test]
fn a_scoped_build_is_held_and_refreshed_and_answers_as_a_build_from_nothing() {
    let (_tmp, root) = project_with_sentinel();
    let nested = root.join("nested");
    fs::create_dir_all(nested.join("src")).unwrap();
    fs::write(nested.join("package.json"), "{}").unwrap();
    fs::write(nested.join("src/n.mjs"), "export const n = 1;\n").unwrap();
    let excluded = vec![nested.clone()];
    let (_dir, cache) = no_cache();
    let fresh = || {
        let (_dir, other) = no_cache();
        answers(&super::graph::Graph::build(&root, &excluded, &other).unwrap())
    };
    let first = cache.graph(&root, &excluded).unwrap();
    assert!(first.node("nested/src/n.mjs").is_none(), "the nested project is left out");
    assert_eq!(answers(&first.graph), fresh());
    let second = cache.graph(&root, &excluded).unwrap();
    assert_eq!(cache.builds(), 1, "the scoped build is held");
    assert!(std::sync::Arc::ptr_eq(&first.graph, &second.graph));
    let base = parsed();
    fs::write(root.join("src/a.mjs"), "export const a = 1;\nexport function more() {}\n").unwrap();
    let edited = cache.graph(&root, &excluded).unwrap();
    assert_eq!(parsed() - base, 1, "only the changed file is parsed again");
    assert_eq!(answers(&edited.graph), fresh());
    fs::write(root.join("src/c.mjs"), "import { b } from './b.mjs';\nexport const c = b;\n").unwrap();
    assert_eq!(answers(&cache.graph(&root, &excluded).unwrap().graph), fresh());
    fs::remove_file(root.join("src/a.mjs")).unwrap();
    assert_eq!(answers(&cache.graph(&root, &excluded).unwrap().graph), fresh());
    // The whole root's graph is its own: the scope does not stand in for it.
    assert!(cache.graph(&root, &[]).unwrap().node("nested/src/n.mjs").is_some());
}

fn parsed() -> usize {
    super::graph::PARSED.with(std::cell::Cell::get)
}

fn ask(cache: &super::GraphCache, root: &Path, input: Value) -> super::dispatch::Answer {
    let env = dispatch::Env { trust: &no_roots(), cache, session_cwd: root, cancel: None };
    dispatch::run(&Args::parse(&input), root, &env).unwrap()
}

/// A change is picked up whoever made it: an outside write, and a session write told to the cache (even one that leaves the
/// size and the modification time as they were), give the same fresh answer, and only the changed file is parsed again.
#[test]
fn an_outside_write_and_a_session_write_give_the_same_fresh_answer_and_only_the_changed_file_is_parsed() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    cache.graph(&root, &[]).unwrap();
    let base = parsed();
    fs::write(root.join("src/a.mjs"), "export const a = 1;\nexport function outside() {}\n").unwrap();
    let outside = cache.graph(&root, &[]).unwrap();
    assert!(outside.node("src/a.mjs").unwrap().symbols.iter().any(|s| s.name == "outside"));
    assert_eq!(outside.dependents("src/a.mjs"), ["src/b.mjs"]);
    assert_eq!(parsed() - base, 1, "b.mjs did not change and is not parsed again");
    // The same size and the same modification time: only the session's own notice can tell.
    let path = root.join("src/b.mjs");
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "import { a } from './a.mjs';\nexport const q = a;\n").unwrap();
    fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
    let unseen = cache.graph(&root, &[]).unwrap();
    assert!(unseen.node("src/b.mjs").unwrap().symbols.iter().any(|s| s.name == "b"), "no notice, no change in the inventory: the old record stands");
    cache.note_changed(&[path.to_string_lossy().replace('\\', "/")]);
    let session = cache.graph(&root, &[]).unwrap();
    assert!(session.node("src/b.mjs").unwrap().symbols.iter().any(|s| s.name == "q"));
    assert_eq!(parsed() - base, 2, "only the noticed file was parsed");
}

/// Additions, deletions, renames and a file's eligibility changing are all reconciled, and the links are made again over
/// the result: an import that did not resolve resolves when its target appears.
#[test]
fn additions_deletions_renames_and_eligibility_changes_are_reconciled() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let first = cache.graph(&root, &[]).unwrap();
    assert_eq!(first.dependents("src/a.mjs"), ["src/b.mjs"]);
    fs::remove_file(root.join("src/a.mjs")).unwrap();
    let deleted = cache.graph(&root, &[]).unwrap();
    assert!(deleted.node("src/a.mjs").is_none());
    assert!(deleted.imports("src/b.mjs").is_empty());
    assert!(deleted.dependents("src/a.mjs").is_empty());
    fs::write(root.join("src/a.mjs"), "export const a = 1;\n").unwrap();
    let added = cache.graph(&root, &[]).unwrap();
    assert_eq!(added.imports("src/b.mjs"), ["src/a.mjs"], "a previously unresolved import resolves");
    assert_eq!(added.dependents("src/a.mjs"), ["src/b.mjs"]);
    fs::rename(root.join("src/a.mjs"), root.join("src/c.mjs")).unwrap();
    let renamed = cache.graph(&root, &[]).unwrap();
    assert!(renamed.node("src/a.mjs").is_none() && renamed.node("src/c.mjs").is_some());
    assert!(renamed.imports("src/b.mjs").is_empty());
    // No longer eligible (a type the graph does not index), then eligible again.
    fs::rename(root.join("src/c.mjs"), root.join("src/c.txt")).unwrap();
    assert!(cache.graph(&root, &[]).unwrap().node("src/c.mjs").is_none());
    fs::rename(root.join("src/c.txt"), root.join("src/a.mjs")).unwrap();
    let back = cache.graph(&root, &[]).unwrap();
    assert_eq!(back.imports("src/b.mjs"), ["src/a.mjs"]);
}

/// A symbol added to a file that was not a candidate for it before: the empty answer of a moment ago is populated.
#[test]
fn a_symbol_added_to_a_file_that_was_not_a_candidate_populates_a_previously_empty_answer() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let query = serde_json::json!({ "mode": "definition", "symbol": "freshly_added" });
    let before = ask(&cache, &root, query.clone());
    assert!(!before.text.contains("src/b.mjs"), "{}", before.text);
    fs::write(root.join("src/b.mjs"), "import { a } from './a.mjs';\nexport function freshly_added() { return a; }\n").unwrap();
    let after = ask(&cache, &root, query);
    assert!(after.text.contains("src/b.mjs"), "{}", after.text);
}

/// A source that changes during a call re-parses only that file; a source that keeps failing verification
/// past retries is omitted as unverified with a completeness warning instead of failing with "run it again".
#[test]
fn a_source_that_changes_during_a_call_reparses_instead_of_failing() {
    let (_tmp, root) = project_with_sentinel();
    let input = serde_json::json!({ "mode": "references", "symbol": "a" });
    super::graph::FORCED_MISMATCHES.with(|n| n.set(1));
    let retried = run_with(input.clone(), &root);
    assert!(retried.complete && retried.text.contains("src/b.mjs"), "one changed read is answered by re-parsing that file: {}", retried.text);
    assert_eq!(super::graph::FORCED_MISMATCHES.with(std::cell::Cell::get), 0, "the references mode reads sources");
    // Another project, every read of which finds its file changed: omits unverified files rather than failing.
    let (_other, root) = project_with_sentinel();
    super::graph::FORCED_MISMATCHES.with(|n| n.set(1000));
    let (_dir, cache) = no_cache();
    let env = dispatch::Env { trust: &no_roots(), cache: &cache, session_cwd: &root, cancel: None };
    let degraded = dispatch::run(&Args::parse(&input), &root, &env).expect("continuous mismatch degrades to unverified warning");
    super::graph::FORCED_MISMATCHES.with(|n| n.set(0));
    assert!(!degraded.complete && !degraded.warnings.is_empty(), "{}", degraded.text);
    let wrapped = super::output::wrap(degraded.text, &degraded.warnings, &Args::parse(&input));
    assert!(wrapped.starts_with("[warning] graph incomplete"), "{wrapped}");
}

#[test]
fn the_heap_budget_and_entry_count_evict_the_oldest_graph() {
    let (_t1, one) = project_with_sentinel();
    let (_t2, two) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    // A graph over the whole budget serves its call and is not held, nor kept alive by a pending write.
    let tiny = cache.with_graph_budget(6, 1);
    tiny.graph(&one, &[]).unwrap();
    assert!(tiny.held_roots().is_empty() && !tiny.has_pending());
    tiny.graph(&one, &[]).unwrap();
    assert_eq!(tiny.builds(), 2, "an oversized graph is built again");
    // A budget that fits one graph and not two evicts the oldest.
    let fits_one = super::graph::Graph::build(&one, &[], &tiny).unwrap().base_heap_bytes() * 3 / 2;
    let (_dir, cache) = no_cache();
    let cache = cache.with_graph_budget(6, fits_one);
    cache.graph(&one, &[]).unwrap();
    cache.graph(&two, &[]).unwrap();
    assert_eq!(cache.held_roots(), vec![super::roots::path_key(&two)], "over budget the oldest goes");
    cache.graph(&one, &[]).unwrap();
    assert_eq!(cache.builds(), 3, "the evicted root is built again");
    let (_dir, cache) = no_cache();
    let cache = cache.with_graph_budget(1, u64::MAX);
    cache.graph(&one, &[]).unwrap();
    cache.graph(&two, &[]).unwrap();
    assert_eq!(cache.held_roots(), vec![super::roots::path_key(&two)], "the entry count bounds the cache");
}

/// The resolver reads manifests, so editing only one must not return the edges built from the old one.
#[test]
fn a_manifest_only_edit_invalidates_the_held_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    for (rel, text) in [
        ("package.json", "{}"),
        ("tsconfig.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["web/lib/*"]}}}"#),
        ("web/alias.ts", "import { add } from '@lib/math';\nexport const x = add;\n"),
        ("web/lib/math.ts", "export const add = 1;\n"),
        ("web/other/math.ts", "export const add = 2;\n"),
    ] {
        fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
        fs::write(root.join(rel), text).unwrap();
    }
    let (_dir, cache) = no_cache();
    let first = cache.graph(&root, &[]).unwrap();
    assert_eq!(first.imports("web/alias.ts"), vec!["web/lib/math.ts".to_owned()]);
    fs::write(root.join("tsconfig.json"), r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["web/other/*"]}}}"#).unwrap();
    let before = parsed();
    let second = cache.graph(&root, &[]).unwrap();
    assert_eq!(second.imports("web/alias.ts"), vec!["web/other/math.ts".to_owned()]);
    assert_eq!(second.dependents("web/other/math.ts"), ["web/alias.ts"]);
    assert!(second.dependents("web/lib/math.ts").is_empty());
    assert_eq!(parsed(), before, "a manifest change links again and parses no source");
}

/// The resolver follows `extends`: an alias edited only in the base config must not leave the old edges.
#[test]
fn an_edit_to_an_extended_config_invalidates_the_held_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    for (rel, text) in [
        ("package.json", "{}"),
        ("tsconfig.json", r#"{"extends":"./base.json"}"#),
        ("base.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["web/lib/*"]}}}"#),
        ("web/alias.ts", "import { add } from '@lib/math';\nexport const x = add;\n"),
        ("web/lib/math.ts", "export const add = 1;\n"),
        ("web/other/math.ts", "export const add = 2;\n"),
    ] {
        fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
        fs::write(root.join(rel), text).unwrap();
    }
    let (_dir, cache) = no_cache();
    let first = cache.graph(&root, &[]).unwrap();
    assert_eq!(first.imports("web/alias.ts"), vec!["web/lib/math.ts".to_owned()]);
    fs::write(root.join("base.json"), r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["web/other/*"]}}}"#).unwrap();
    let second = cache.graph(&root, &[]).unwrap();
    assert_eq!(second.imports("web/alias.ts"), vec!["web/other/math.ts".to_owned()]);
}

/// A project past the 10,000-file cap the graph once had (it dropped the files that sort last, `z/`) is indexed whole.
#[test]
fn a_project_past_ten_thousand_files_is_indexed_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    fs::create_dir_all(root.join("a")).unwrap();
    fs::create_dir_all(root.join("z")).unwrap();
    for i in 0..10_000 {
        fs::write(root.join(format!("a/f{i}.mjs")), format!("export const v{i} = {i};\n")).unwrap();
    }
    fs::write(root.join("z/last.mjs"), "export const last = 1;\n").unwrap();
    let (_dir, cache) = no_cache();
    let graph = cache.graph(&root, &[]).unwrap();
    assert!(!graph.incomplete());
    assert!(graph.nodes.iter().any(|n| n.rel == "z/last.mjs"));
}

/// The edges Node's graph takes from the `mixdog-graph` binary: a go.mod module path, a Java package, a C# namespace,
/// Rust `mod`/`use`, a tsconfig path alias, a workspace package, and a Python module looked up from the root, `src/`
/// and `lib/` (never beside the importer). A rebuild with every file from the cache keeps what the index keys on.
#[test]
fn imports_resolve_through_manifests_packages_and_namespaces_as_the_binary_does() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    let files = [
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"]}"#),
        ("tsconfig.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["web/lib/*"]}}}"#),
        ("packages/shared/package.json", r#"{"name":"@acme/shared","main":"index.ts"}"#),
        ("packages/shared/index.ts", "export function sharedThing(): number { return 1; }\n"),
        ("web/lib/math.ts", "export function add(a: number, b: number): number { return a + b; }\n"),
        ("web/alias.ts", "import { add } from '@lib/math';\nexport function viaAlias() { return add(3, 4); }\n"),
        ("web/pkg.ts", "import { sharedThing } from '@acme/shared';\nexport function viaPkg() { return sharedThing(); }\n"),
        ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/main.rs", "mod geom;\nuse crate::geom::shapes::circle_area;\n\nfn main() {\n    println!(\"{}\", circle_area(1.0));\n}\n"),
        ("src/geom/mod.rs", "pub mod shapes;\n"),
        ("src/geom/shapes.rs", "pub fn circle_area(r: f64) -> f64 {\n    3.14 * r * r\n}\n"),
        ("go.mod", "module example.com/demo\n\ngo 1.21\n"),
        ("gopkg/geo/geo.go", "package geo\n\nfunc Total(xs []float64) float64 {\n\treturn xs[0]\n}\n"),
        ("gopkg/cmd/main.go", "package main\n\nimport \"example.com/demo/gopkg/geo\"\n\nfunc main() {\n\t_ = geo.Total([]float64{1, 2})\n}\n"),
        ("java/com/acme/util/Calc.java", "package com.acme.util;\n\npublic class Calc {\n    public static int twice(int x) { return x * 2; }\n}\n"),
        (
            "java/com/acme/app/Main.java",
            "package com.acme.app;\n\nimport com.acme.util.Calc;\n\npublic class Main {\n    public static void main(String[] a) { System.out.println(Calc.twice(2)); }\n}\n",
        ),
        ("cs/Util/Helper.cs", "namespace Acme.Util {\n    public static class Helper {\n        public static int Triple(int x) { return x * 3; }\n    }\n}\n"),
        (
            "cs/App/Program.cs",
            "using Acme.Util;\n\nnamespace Acme.App {\n    class Program {\n        static void Main() { System.Console.WriteLine(Helper.Triple(2)); }\n    }\n}\n",
        ),
        ("pyproj/geo.py", "def area(r):\n    return r * r\n"),
        ("pyproj/use.py", "from geo import area\n\n\ndef run():\n    return area(2)\n"),
        ("src/pkg/__init__.py", ""),
        ("src/pkg/core.py", "def thing():\n    return 1\n"),
        ("app.py", "from pkg.core import thing\n\n\ndef go():\n    return thing()\n"),
    ];
    for (rel, text) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let expected = [
        ("web/alias.ts", vec!["web/lib/math.ts"]),
        ("web/pkg.ts", vec!["packages/shared/index.ts"]),
        ("src/main.rs", vec!["src/geom/mod.rs", "src/geom/shapes.rs"]),
        ("src/geom/mod.rs", vec!["src/geom/shapes.rs"]),
        ("gopkg/cmd/main.go", vec!["gopkg/geo/geo.go"]),
        ("java/com/acme/app/Main.java", vec!["java/com/acme/util/Calc.java"]),
        ("cs/App/Program.cs", vec!["cs/Util/Helper.cs"]),
        ("pyproj/use.py", vec![]),
        ("app.py", vec!["src/pkg/core.py"]),
    ];
    let (_dir, cache) = no_cache();
    let fresh = super::graph::Graph::build(&root, &[], &cache).unwrap();
    cache.flush().unwrap();
    let cached = super::graph::Graph::build(&root, &[], &cache).unwrap();
    for graph in [&fresh, &cached] {
        for (rel, imports) in &expected {
            assert_eq!(graph.imports(rel), *imports, "{rel}");
        }
        assert_eq!(graph.dependents("gopkg/geo/geo.go"), vec!["gopkg/cmd/main.go".to_owned()]);
        // packageName / namespaceName / goPackageName as the binary's record carries them, fresh and from the cache.
        let names = |rel: &str| {
            let node = graph.node(rel).unwrap();
            (node.package_name.clone(), node.namespace_name.clone(), node.go_package_name.clone())
        };
        assert_eq!(names("java/com/acme/util/Calc.java"), ("com.acme.util".to_owned(), String::new(), String::new()));
        assert_eq!(names("cs/Util/Helper.cs"), (String::new(), "Acme.Util".to_owned(), String::new()));
        assert_eq!(names("gopkg/geo/geo.go"), (String::new(), String::new(), "geo".to_owned()));
    }
}

#[test]
fn a_fanned_out_call_with_one_missing_file_is_incomplete() {
    let (_tmp, root) = project_with_sentinel();
    let good = run_with(serde_json::json!({ "mode": "imports", "files": ["src/a.mjs", "src/b.mjs"] }), &root);
    assert!(good.complete, "{}", good.text);
    let mixed = run_with(serde_json::json!({ "mode": "imports", "files": ["src/a.mjs", "src/none.mjs"] }), &root);
    assert!(mixed.text.contains("# imports src/none.mjs\nError:"), "{}", mixed.text);
    assert!(!mixed.complete);
    let symbols = run_with(serde_json::json!({ "mode": "definition", "symbol": "a", "files": ["src/a.mjs", "src/none.mjs"] }), &root);
    assert!(!symbols.complete, "{}", symbols.text);
}

/// `guardCodeGraph` (`arg-guard.mjs`): the refusal texts, the hidden `prewarm` mode, and the symbols a file mode drops.
#[test]
fn the_argument_guard_answers_with_the_texts_of_the_argument_guard() {
    let refusal = |args: serde_json::Value| super::guard_args(args).unwrap_err();
    assert_eq!(refusal(serde_json::json!({})), "Error: code_graph requires \"mode\"");
    assert_eq!(refusal(serde_json::json!({"mode": 4})), "Error: code_graph arg \"mode\" must be a string (got number)");
    assert_eq!(
        refusal(serde_json::json!({"mode": "bogus"})),
        "Error: code_graph arg \"mode\" must be one of outline|definition|name_search|callers|callees|references|imports|importers|impact|overview|prewarm (got \"bogus\")"
    );
    assert_eq!(refusal(serde_json::Value::Null), "Error: code_graph requires arguments object (got null)");
    assert!(super::guard_args(serde_json::json!({"mode": " prewarm "})).is_ok());
    let kept = super::guard_args(serde_json::json!({"mode": "imports", "file": "a.rs", "symbol": "x", "symbols": ["y"], "files": [[], null]})).unwrap();
    assert_eq!(kept, serde_json::json!({"mode": "imports", "file": "a.rs"}));
    let symbols = super::guard_args(serde_json::json!({"mode": "callers", "symbol": "x"})).unwrap();
    assert_eq!(symbols["symbol"], "x");
    // A `file` list joins `files` ahead of its anchors, or takes the place of a `files` that is no list.
    let joined = super::guard_args(serde_json::json!({"mode": "outline", "file": ["a", ["b"]], "files": ["c"]})).unwrap();
    assert_eq!(joined, serde_json::json!({"mode": "outline", "files": ["a", "b", "c"]}));
    let replaced = super::guard_args(serde_json::json!({"mode": "outline", "file": [], "files": "c"})).unwrap();
    assert_eq!(replaced, serde_json::json!({"mode": "outline", "files": []}));
    let one = super::guard_args(serde_json::json!({"mode": "outline", "file": "a"})).unwrap();
    assert_eq!(one, serde_json::json!({"mode": "outline", "file": "a"}));
}

// File versions: what a record stands for is the digest of the bytes it was parsed from.

/// A rewrite that keeps the size and the modification time, as an outside writer within the clock's granularity would.
fn same_size_rewrite(path: &Path, text: &str) {
    let stamp = fs::metadata(path).unwrap().modified().unwrap();
    fs::write(path, text).unwrap();
    fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(stamp).unwrap();
}

fn tell(cache: &super::GraphCache, path: &Path) {
    cache.note_changed(&[path.to_string_lossy().replace('\\', "/")]);
}

fn calls_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(root.join("src/c.mjs"), "export function f() { return g(); }\n").unwrap();
    fs::write(root.join("src/b.mjs"), "export const b = 1;\n").unwrap();
    let root = root.canonicalize().unwrap();
    (tmp, root)
}

/// What a node says of its file, three ways: the outline, the body and the call sites. They must always agree.
fn view(graph: &super::graph::Graph) -> (Vec<String>, String, Vec<String>) {
    let node = graph.node("src/c.mjs").unwrap();
    (node.symbols.iter().map(|s| s.name.to_owned()).collect(), node.read().text().to_owned(), node.calls().unwrap().iter().map(|c| c.name.clone()).collect())
}

/// A hinted edit that leaves size and mtime as they were, with the call-site cache populated: symbols, bodies and calls
/// all show the new bytes.
#[test]
fn a_hinted_same_stamp_edit_is_seen_by_symbols_bodies_and_calls() {
    let (_tmp, root) = calls_project();
    let (_dir, cache) = no_cache();
    let first = cache.graph(&root, &[]).unwrap();
    assert_eq!(view(&first), (vec!["f".to_owned()], "export function f() { return g(); }\n".to_owned(), vec!["g".to_owned()]));
    same_size_rewrite(&root.join("src/c.mjs"), "export function q() { return h(); }\n");
    tell(&cache, &root.join("src/c.mjs"));
    let second = cache.graph(&root, &[]).unwrap();
    assert_eq!(view(&second), (vec!["q".to_owned()], "export function q() { return h(); }\n".to_owned(), vec!["h".to_owned()]));
}

// Unstable input: one observation per file.

fn grow_while_read(path: std::path::PathBuf, always: bool) {
    let mut writes = 0usize;
    super::graph::AFTER_READ.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            if always || writes == 0 {
                let mut text = fs::read_to_string(&path).unwrap();
                text.push_str("// grown while it was read\n");
                fs::write(&path, text).unwrap();
            }
            writes += 1;
        }));
    });
}

fn stop_growing() {
    super::graph::AFTER_READ.with(|hook| *hook.borrow_mut() = None);
}

/// An unavailable fact is never an authoritative negative: a file that could not be verified is "ask again", not "absent".
#[test]
fn a_file_that_could_not_be_verified_is_never_answered_as_absent() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    grow_while_read(root.join("src/a.mjs"), true);
    let outline = ask(&cache, &root, serde_json::json!({ "mode": "imports", "file": "src/a.mjs" }));
    stop_growing();
    assert!(outline.text.contains("changed while it was being read") && !outline.text.contains("no file exists"), "{}", outline.text);
    assert!(!outline.complete);
}

// Memory: nothing is left out for size; retention is the held budget's to decide; tokens follow what is live.

// Timing: one row per call, attributed per call.

const B_Q: &str = "import { a } from './a.mjs';\nexport const q = a;\n";
const B_R: &str = "import { a } from './a.mjs';\nexport const r = a;\n";

/// Rewrites a file with the size and modification time it had: only a hint can tell.
fn rewrite_keeping_stamp(path: &Path, text: &str) {
    let stamp = fs::metadata(path).unwrap().modified().unwrap();
    fs::write(path, text).unwrap();
    fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(stamp).unwrap();
}

fn told(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn symbols_of(graph: &super::graph::Graph, rel: &str) -> Vec<String> {
    graph.node(rel).unwrap().symbols.iter().map(|s| s.name.to_owned()).collect()
}

fn revision_of(cache: &super::GraphCache, root: &Path, rel: &str) -> Option<u64> {
    cache.ledger().snapshot(&super::roots::identity_key(root).unwrap()).get(&identity_of(root, rel)).copied()
}

/// The identity a file has: its link-resolved, normalised path.
fn identity_of(root: &Path, rel: &str) -> String {
    super::roots::identity_key(&root.join(rel)).unwrap()
}

/// The revision `graph` acknowledged of the file `rel` under `root`.
fn receipt_of(graph: &super::graph::Graph, root: &Path, rel: &str) -> Option<u64> {
    graph.receipts.get(&identity_of(root, rel)).copied()
}

use super::cache::LedgerHooks;

/// Position one of the publication race: a write has reserved its revision and is paused holding the ledger. A refresh of
/// another change cannot snapshot past it, so it processes the hint once the write is published.
#[test]
fn a_write_paused_under_the_ledger_lock_cannot_be_passed_by_a_refresh() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    cache.graph(&root, &[]).unwrap();
    let path = root.join("src/b.mjs");
    rewrite_keeping_stamp(&path, B_Q);
    let ledger = cache.ledger();
    let (reserved_tx, reserved_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    ledger.set_hooks(LedgerHooks {
        under_note: Some(Box::new(move || {
            reserved_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        })),
        ..Default::default()
    });
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| cache.note_changed(&[told(&path)]));
        reserved_rx.recv().unwrap();
        let (at_lock_tx, at_lock_rx) = std::sync::mpsc::channel();
        ledger.set_hooks(LedgerHooks { before_snapshot: Some(Box::new(move || at_lock_tx.send(()).unwrap())), ..Default::default() });
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (cache, root) = (&cache, &root);
        let refresher = scope.spawn(move || {
            let graph = cache.graph(root, &[]).unwrap();
            done_tx.send(()).unwrap();
            graph
        });
        at_lock_rx.recv().unwrap();
        assert!(done_rx.try_recv().is_err(), "the refresh cannot finish past a reserved, unpublished revision");
        release_tx.send(()).unwrap();
        writer.join().unwrap();
        let graph = refresher.join().unwrap();
        assert!(symbols_of(&graph, "src/b.mjs").contains(&"q".to_owned()), "the refresh processed the hint");
        assert_eq!(receipt_of(&graph, &root, "src/b.mjs"), revision_of(&cache, &root, "src/b.mjs"));
        assert!(receipt_of(&graph, &root, "src/b.mjs").is_some());
    });
}

/// Revision A is hinted and a refresh takes its snapshot; revision B is published before the refresh ends. Returns the
/// revisions and the generation A's refresh published.
fn publish_b_during_refresh_of_a(cache: &std::sync::Arc<super::GraphCache>, root: &Path) -> (u64, u64, super::cache::Lease) {
    cache.graph(root, &[]).unwrap();
    let path = root.join("src/b.mjs");
    rewrite_keeping_stamp(&path, B_Q);
    cache.note_changed(&[told(&path)]);
    let revision_a = revision_of(cache, root, "src/b.mjs").unwrap();
    let (writer, writer_path) = (cache.clone(), path.clone());
    cache.ledger().set_hooks(LedgerHooks {
        after_snapshot: Some(Box::new(move || {
            rewrite_keeping_stamp(&writer_path, B_R);
            writer.note_changed(&[told(&writer_path)]);
        })),
        ..Default::default()
    });
    let during = cache.graph(root, &[]).unwrap();
    let revision_b = revision_of(cache, root, "src/b.mjs").unwrap();
    assert!(revision_b > revision_a);
    (revision_a, revision_b, during)
}

#[test]
fn a_revision_published_during_a_refresh_is_not_acknowledged_by_it() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let cache = std::sync::Arc::new(cache);
    let (revision_a, revision_b, during) = publish_b_during_refresh_of_a(&cache, &root);
    assert_eq!(receipt_of(&during, &root, "src/b.mjs"), Some(revision_a));
    let base = parsed();
    let next = cache.graph(&root, &[]).unwrap();
    assert_eq!(parsed() - base, 1, "the held generation never processed B: the file is parsed again");
    assert!(symbols_of(&next, "src/b.mjs").contains(&"r".to_owned()));
    assert_eq!(receipt_of(&next, &root, "src/b.mjs"), Some(revision_b));
}

/// A directory link: a symlink, or a junction on Windows (no privilege needed).
fn link_dir(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn alias_of(root: &Path) -> std::path::PathBuf {
    let alias = root.parent().unwrap().join("alias");
    link_dir(&alias, root);
    alias
}

/// A graph whose every source a query has read: the old record and its reads are both present when the file is rewritten.
fn warm(cache: &super::GraphCache, root: &Path) {
    let graph = cache.graph(root, &[]).unwrap();
    for node in &graph.nodes {
        node.read();
    }
}

#[test]
fn a_write_notified_through_an_alias_reaches_the_graph_of_the_real_root() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let alias = alias_of(&root);
    warm(&cache, &root);
    rewrite_keeping_stamp(&root.join("src/b.mjs"), B_Q);
    cache.note_changed(&[told(&alias.join("src/b.mjs"))]);
    let graph = cache.graph(&root, &[]).unwrap();
    assert!(symbols_of(&graph, "src/b.mjs").contains(&"q".to_owned()));
    assert!(receipt_of(&graph, &root, "src/b.mjs").is_some());
}

#[test]
fn a_write_notified_through_the_real_path_reaches_the_graph_of_an_alias_root() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let alias = alias_of(&root);
    warm(&cache, &alias);
    rewrite_keeping_stamp(&root.join("src/b.mjs"), B_Q);
    cache.note_changed(&[told(&root.join("src/b.mjs"))]);
    let graph = cache.graph(&alias, &[]).unwrap();
    assert!(symbols_of(&graph, "src/b.mjs").contains(&"q".to_owned()));
    assert!(receipt_of(&graph, &root, "src/b.mjs").is_some());
}

/// A deleted file notified through an alias whose linked parent survives is identified through that parent.
#[test]
fn a_deleted_file_notified_through_an_alias_is_identified_by_its_surviving_linked_parent() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let alias = alias_of(&root);
    warm(&cache, &root);
    fs::remove_file(root.join("src/b.mjs")).unwrap();
    assert!(cache.note_resolved(&[told(&alias.join("src/b.mjs"))]).is_empty());
    assert!(revision_of(&cache, &root, "src/b.mjs").is_some(), "keyed by the real path, not the alias");
    let graph = cache.graph(&root, &[]).unwrap();
    assert!(graph.node("src/b.mjs").is_none());
    assert_eq!(receipt_of(&graph, &root, "src/b.mjs"), revision_of(&cache, &root, "src/b.mjs"), "established as contributing no record");
}

/// A directory link whose target is gone: a path through it cannot be resolved.
fn dangling_alias(root: &Path) -> std::path::PathBuf {
    let gone = root.parent().unwrap().join("gone-target");
    fs::create_dir_all(&gone).unwrap();
    let dangling = root.parent().unwrap().join("dangling-alias");
    link_dir(&dangling, &gone);
    fs::remove_dir(&gone).unwrap();
    dangling
}

/// A notice whose location cannot be resolved is a change at an unknown location: every root parses once, then holds the
/// receipt; a later ordinary notice still targets only its path.
#[test]
fn an_unresolvable_notice_makes_every_root_parse_once_and_a_later_notice_targets_only_its_path() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let dangling = dangling_alias(&root);
    warm(&cache, &root);
    rewrite_keeping_stamp(&root.join("src/b.mjs"), B_Q);
    assert_eq!(cache.note_resolved(&[told(&dangling.join("src/b.mjs"))]).len(), 1);
    let base = parsed();
    let first = cache.graph(&root, &[]).unwrap();
    assert!(symbols_of(&first, "src/b.mjs").contains(&"q".to_owned()), "the held record was not reused unverified");
    assert_eq!(parsed() - base, 2, "both source files are parsed");
    assert!(first.receipts.contains_key(super::cache::Ledger::UNKNOWN));
    let base = parsed();
    cache.graph(&root, &[]).unwrap();
    assert_eq!(parsed() - base, 0, "the receipt is held: the second query reuses");
    rewrite_keeping_stamp(&root.join("src/b.mjs"), B_R);
    cache.note_changed(&[told(&root.join("src/b.mjs"))]);
    let after = cache.graph(&root, &[]).unwrap();
    assert!(symbols_of(&after, "src/b.mjs").contains(&"r".to_owned()));
    assert_eq!(parsed() - base, 1, "an ordinary notice reparses only its file");
}

fn reader_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let (tmp, root) = project_with_sentinel();
    fs::write(
        root.join("src/lib.mjs"),
        "export function target() {}\nexport function x() {}\nexport const y = 1;\nexport const z = 2;\nexport function lonely() {}\n",
    )
    .unwrap();
    fs::write(root.join("src/user.mjs"), "import { target } from './lib.mjs';\nexport function go() { target(); }\n").unwrap();
    fs::write(root.join("src/other.mjs"), "function x() {}\nconst y = x();\nexport function run() { x(); return y; }\n").unwrap();
    (tmp, root)
}

/// Each of the ten modes answers with its own text.
#[test]
fn each_mode_dispatches_to_its_own_answer() {
    let (_tmp, root) = reader_project();
    let cases = [
        (serde_json::json!({ "mode": "outline", "files": "src/lib.mjs" }), "export function target (L1)"),
        (serde_json::json!({ "mode": "definition", "symbols": "target" }), "# best declaration candidate\nsrc/lib.mjs:1"),
        (serde_json::json!({ "mode": "name_search", "symbols": "targ" }), "# name_search keyword=targ "),
        (serde_json::json!({ "mode": "callers", "symbols": "target" }), "src/user.mjs:2"),
        (serde_json::json!({ "mode": "callees", "symbols": "go", "files": "src/user.mjs" }), "# callees of go in src/user.mjs\n"),
        (serde_json::json!({ "mode": "references", "symbols": "target" }), "\n\n# references\n"),
        (serde_json::json!({ "mode": "imports", "files": "src/user.mjs" }), "src/lib.mjs"),
        (serde_json::json!({ "mode": "importers", "files": "src/lib.mjs" }), "src/user.mjs:1"),
        (serde_json::json!({ "mode": "impact", "files": "src/lib.mjs" }), "\nimporters\t1\nstructural\t1\n"),
        (serde_json::json!({ "mode": "overview" }), "files\t"),
    ];
    assert_eq!(cases.iter().map(|(input, _)| input["mode"].as_str().unwrap()).collect::<Vec<_>>(), super::SCHEMA_MODES);
    for (input, marker) in cases {
        let text = run_with(input.clone(), &root).text;
        assert!(text.contains(marker), "{input}: {text}");
    }
}

#[test]
fn impact_counts_only_references_that_resolve_to_the_file() {
    let (_tmp, root) = reader_project();
    let text = run_with(serde_json::json!({ "mode": "impact", "files": ["src/lib.mjs"] }), &root).text;
    assert!(text.starts_with("# impact: importer-restricted name matches; not binding-resolved references.\n"), "{text}");
    assert!(text.contains("matching_files\t1\n") && text.contains("external_name_matches\t"), "{text}");
    assert!(!text.contains("other.mjs"), "{text}");
}

#[test]
fn callers_follow_star_and_aliased_reexports_through_cycles() {
    let (_tmp, root) = project_with_sentinel();
    fs::write(root.join("src/defs.mjs"), "export function target() {}\n").unwrap();
    fs::write(root.join("src/barrel.mjs"), "export * from './defs.mjs';\nexport * from './loop.mjs';\n").unwrap();
    fs::write(root.join("src/loop.mjs"), "export * from './barrel.mjs';\n").unwrap();
    fs::write(root.join("src/alias.mjs"), "export { target as renamed } from './defs.mjs';\n").unwrap();
    fs::write(root.join("src/viastar.mjs"), "import { target } from './loop.mjs';\nexport function a() { target(); }\n").unwrap();
    fs::write(root.join("src/viaalias.mjs"), "import { renamed } from './alias.mjs';\nexport function b() { renamed(); }\n").unwrap();
    let text = run_with(serde_json::json!({ "mode": "callers", "files": ["src/defs.mjs"], "symbol": "target" }), &root).text;
    assert!(text.contains("src/viastar.mjs") && text.contains("src/viaalias.mjs"), "{text}");
}

#[test]
fn callers_of_a_declaration_include_other_languages_and_never_call_a_passed_name_unreferenced() {
    let (_tmp, root) = project_with_sentinel();
    fs::write(root.join("src/lib.mjs"), "export function handler() {}\nexport function passed() {}\n").unwrap();
    fs::write(root.join("src/user.ts"), "import { handler } from './lib.mjs';\nexport function go() { handler(); }\n").unwrap();
    fs::write(root.join("src/reg.mjs"), "import { passed } from './lib.mjs';\nexport function setup(register) { register(passed); }\n").unwrap();
    let text = run_with(serde_json::json!({ "mode": "callers", "files": ["src/lib.mjs"], "symbol": "handler" }), &root).text;
    assert!(text.contains("src/user.ts"), "{text}");
    let text = run_with(serde_json::json!({ "mode": "callers", "files": ["src/lib.mjs"], "symbol": "passed" }), &root).text;
    assert!(
        text.starts_with("(no caller name matches found)")
            && text.contains("does not establish that 'passed' is unused")
            && !text.contains("genuinely unreferenced"),
        "{text}"
    );
    let text = run_with(serde_json::json!({ "mode": "callers", "files": ["src/user.ts"], "symbol": "passed" }), &root).text;
    assert!(text.starts_with("(no declaration named 'passed' found in the requested files)"), "{text}");
}

#[test]
fn callers_with_unresolved_imports_stay_in_the_targets_language_family() {
    let (_tmp, root) = project_with_sentinel();
    fs::write(root.join("src/lib.rs"), "pub fn expand() {}\npub fn search() { expand(); }\n").unwrap();
    fs::write(root.join("src/tool.mjs"), "import { globSync } from 'node:fs';\nexport function check(expand = globSync) { expand(); }\n").unwrap();
    fs::write(root.join("src/lib.mjs"), "export function expand() {}\n").unwrap();
    fs::write(root.join("src/alias.ts"), "import { expand } from '@generated/lib';\nexport function useAlias() { expand(); }\n").unwrap();
    let callers = |file: &str| run_with(serde_json::json!({ "mode": "callers", "files": file, "symbols": "expand" }), &root).text;
    let rust = callers("src/lib.rs");
    assert!(rust.contains("src/lib.rs:2:") && !rust.contains("src/tool.mjs") && !rust.contains("src/alias.ts"), "{rust}");
    let script = callers("src/lib.mjs");
    assert!(script.contains("src/alias.ts:2:"), "{script}");
}

#[test]
fn transitive_callers_expand_each_named_caller_in_its_own_file() {
    let (_tmp, root) = reader_project();
    for side in ["left", "right"] {
        fs::write(root.join(format!("src/{side}.mjs")), "import { target } from './lib.mjs';\nexport function step() { target(); target(); }\n").unwrap();
        fs::write(root.join(format!("src/{side}-entry.mjs")), format!("import {{ step }} from './{side}.mjs';\nexport function {side}() {{ step(); }}\n"))
            .unwrap();
    }
    fs::write(root.join("src/unrelated.mjs"), "function step() {}\nexport function stray() { step(); }\n").unwrap();
    let text = run_with(serde_json::json!({ "mode": "callers", "files": "src/lib.mjs", "symbols": "target", "depth": 2 }), &root).text;
    assert_eq!(text.matches("  step\t").count(), 2, "{text}");
    for side in ["left", "right"] {
        assert!(text.contains(&format!("  step\tsrc/{side}.mjs:2\n    {side}\tsrc/{side}-entry.mjs:2")), "{text}");
    }
    assert!(!text.contains("stray"), "{text}");
}

#[test]
fn impact_scans_every_symbol_and_transitive_output_ends_without_a_completeness_claim() {
    let (_tmp, root) = reader_project();
    let mut lib = String::new();
    for i in 0..12 {
        lib.push_str(&format!("export function f{i}() {{}}\n"));
    }
    fs::write(root.join("src/lib.mjs"), lib).unwrap();
    fs::write(root.join("src/user.mjs"), "import { f11 } from './lib.mjs';\nexport function go() { f11(); }\n").unwrap();
    let text = run_with(serde_json::json!({ "mode": "impact", "files": ["src/lib.mjs"] }), &root).text;
    assert!(text.contains("scanned_symbols\t12\n") && text.contains("f11\tname_matches="), "{text}");
    let text = run_with(serde_json::json!({ "mode": "callers", "files": ["src/lib.mjs"], "symbol": "f11", "depth": 2 }), &root).text;
    assert!(text.ends_with("# END — end of collected caller-name matches, not a complete binding-resolved caller set. Verify with grep/read."), "{text}");
}

/// Refreshes of one root queue on its turn and the one after finds the generation the first published; writes made while
/// the refreshes run are not lost.
#[test]
fn simultaneous_refreshes_of_one_root_publish_one_generation_and_lose_no_write() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    cache.graph(&root, &[]).unwrap();
    let base = parsed();
    let turn = cache.hold_root(&root);
    let guard = turn.lock().unwrap();
    fs::write(root.join("src/a.mjs"), "export const a = 1;\nexport function w0() {}\n").unwrap();
    let leases: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4).map(|_| scope.spawn(|| cache.graph(&root, &[]).unwrap())).collect();
        cache.wait_root_flight(&root, 3);
        drop(guard);
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(leases.iter().all(|g| std::sync::Arc::ptr_eq(&g.graph, &leases[0].graph)), "one published generation");
    assert!(leases[0].node("src/a.mjs").unwrap().symbols.iter().any(|s| s.name == "w0"));
    // Writers racing readers: whatever the interleaving, the last write is what the next query sees.
    let last = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for n in 0..30 {
                let path = root.join("src/a.mjs");
                fs::write(&path, format!("export const a = 1;\nexport function w{n}() {{}}\n")).unwrap();
                cache.note_changed(&[path.to_string_lossy().replace('\\', "/")]);
            }
            29
        });
        for _ in 0..30 {
            // A file rewritten again and again under the resolver's three passes is refused, and says so (the dispatcher
            // retries it once); no other failure is allowed.
            if let Err(refused) = cache.graph(&root, &[]) {
                assert!(refused.contains("kept changing while its imports were linked"), "{refused}");
            }
        }
        writer.join().unwrap()
    });
    let end = cache.graph(&root, &[]).unwrap();
    assert!(end.node("src/a.mjs").unwrap().symbols.iter().any(|s| s.name == format!("w{last}")));
    assert!(parsed() - base < 60, "unchanged b.mjs was never parsed again");
}
/// A root's refresh turn, an unretained graph's lease and another root's persistence are not what a different root waits on.
#[test]
fn a_different_roots_progress_does_not_depend_on_another_roots_turn_or_an_unretained_lease() {
    let (_t1, one) = project_with_sentinel();
    let (_t2, two) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let cache = cache.with_graph_budget(6, 1);
    let unretained = cache.graph(&one, &[]).unwrap();
    assert!(cache.held_roots().is_empty(), "the graph was served and not kept");
    let turn = cache.hold_root(&one);
    let _guard = turn.lock().unwrap();
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| sent.send(cache.graph(&two, &[]).map(|g| g.nodes.len())).unwrap());
        let nodes = received.recv_timeout(std::time::Duration::from_secs(20)).expect("another root's refresh must not wait").unwrap();
        assert_eq!(nodes, 2);
    });
    drop(unretained);
}
/// Queries on several roots at once, each retiring the others' graphs while they are in use, all complete.
#[test]
fn concurrent_queries_on_several_roots_all_complete_while_graphs_are_retired() {
    let projects: Vec<_> = (0..3).map(|_| project_with_sentinel()).collect();
    let (_sized, sizer) = no_cache();
    let fits_one = super::graph::Graph::build(&projects[0].1, &[], &sizer).unwrap().base_heap_bytes() * 3 / 2;
    let (_dir, cache) = no_cache();
    let cache = std::sync::Arc::new(cache.with_graph_budget(6, fits_one));
    let (done, finished) = std::sync::mpsc::channel();
    for n in 0..6 {
        let (cache, root, done) = (cache.clone(), projects[n % 3].1.clone(), done.clone());
        std::thread::spawn(move || {
            for _ in 0..3 {
                let lease = cache.graph(&root, &[]).unwrap();
                std::thread::yield_now();
                drop(lease);
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..6 {
        finished.recv_timeout(std::time::Duration::from_secs(60)).expect("a query stalled");
    }
}
/// Memory of a real tree under the bounded representation (run with `--ignored --nocapture`): this repository's own
/// sources. "Before" is what the same graph held when every node kept its file's text.
#[test]
#[ignore = "a measurement, not a check"]
fn measure_the_heap_of_this_repositorys_graph() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).unwrap().to_path_buf();
    let (_dir, cache) = no_cache();
    let started = std::time::Instant::now();
    let graph = super::graph::Graph::build(&repo, &[], &cache).unwrap();
    let built = started.elapsed();
    let source_bytes: u64 = graph.nodes.iter().filter_map(|n| n.fingerprint).map(|(size, _)| size).sum();
    let now = graph.base_heap_bytes();
    for (name, (count, bytes)) in ["tokens", "callees"].into_iter().zip(graph.posting_payloads()) {
        println!("{name}: {count} postings, {bytes} bytes ({} bytes at 32 bits)", count * size_of::<u32>());
    }
    let (tokens, unique_tokens, unique_text_bytes) = graph.with_words(|words| {
        // What the tokens weighed as a `Vec<String>` per node (the representation before the word table).
        let tokens: u64 = graph.nodes.iter().map(|n| n.tokens.iter().map(|id| 24 + words.word(*id).len() as u64).sum::<u64>()).sum();
        let unique_text_bytes: usize = words.iter().map(str::len).sum();
        (tokens, words.len(), unique_text_bytes)
    });
    // What the call sites would weigh if every node kept them (they are extracted on demand now).
    let (calls, call_bytes) = graph.nodes.iter().filter_map(|n| n.calls()).fold((0usize, 0u64), |(count, bytes), calls| {
        let weight: u64 = calls.iter().map(|c| (std::mem::size_of_val(c) + c.name.len() + c.recv.len() + c.in_symbol.len()) as u64).sum();
        (count + calls.len(), bytes + weight)
    });
    let compact_call_bytes: u64 = graph.nodes.iter().filter_map(|n| n.compact_calls()).map(|c| c.heap_bytes()).sum();
    let symbols: usize = graph.nodes.iter().map(|n| n.symbols.len()).sum();
    let symbol_bytes: u64 = graph.nodes.iter().map(|n| n.symbols.heap_bytes()).sum();
    let token_count: usize = graph.nodes.iter().map(|n| n.tokens.len()).sum();
    println!(
        "calls={calls} ({:.1}MiB if raw, {:.1}MiB compact) symbols={symbols} ({:.1}MiB) tokens={token_count} unique_tokens={unique_tokens} (unique text {:.1}MiB)",
        call_bytes as f64 / 1048576.0,
        compact_call_bytes as f64 / 1048576.0,
        symbol_bytes as f64 / 1048576.0,
        unique_text_bytes as f64 / 1048576.0,
    );
    cache.flush().unwrap();
    let payload: u64 =
        fs::read_dir(_dir.path().join("cache/v12")).unwrap().flatten().filter(|e| e.file_name() != "manifest.json").map(|e| e.metadata().unwrap().len()).sum();
    println!(
        "files={} omitted={} source={:.1}MiB heap_now={:.1}MiB (tokens as per-node strings would be {:.1}MiB) payload={:.1}MiB built_in={built:?}",
        graph.nodes.len(),
        graph.unverified.len(),
        source_bytes as f64 / 1048576.0,
        now as f64 / 1048576.0,
        tokens as f64 / 1048576.0,
        payload as f64 / 1048576.0,
    );
}

/// The `code_graph` tool over a host that answers in this process, its cache in `dir`.
fn tool_over(dir: &tempfile::TempDir, trust: impl super::TrustedRoots + 'static) -> super::CodeGraphTool {
    super::CodeGraphTool::new(std::sync::Arc::new(trust), std::sync::Arc::new(super::testing::InProcessHost::new(dir.path().join("cache"))))
}

/// [`tool_over`] with the helper's output budget at `budget` bytes.
fn tool_budgeted(dir: &tempfile::TempDir, budget: usize) -> super::CodeGraphTool {
    let mut engine = super::engine::GraphEngine::new(dir.path().join("cache")).unwrap();
    engine.output_budget = Some(budget);
    super::CodeGraphTool::new(std::sync::Arc::new(NoTrust), std::sync::Arc::new(super::testing::InProcessHost::of(engine)))
}

fn tool_context(root: &Path) -> mixdog_core_api::domain::tool::ToolContext {
    use mixdog_core_api::domain::common::AbsPath;
    let tokens = mixdog_rt::testing::tokens();
    mixdog_core_api::domain::tool::ToolContext {
        call_id: mixdog_protocol::ToolCallId::from("c"),
        thread_id: mixdog_protocol::ThreadId::from("t"),
        turn_id: mixdog_protocol::TurnId::from("r"),
        tool: "code_graph".into(),
        cwd: AbsPath::new(root).unwrap(),
        surface: mixdog_core_api::domain::tool::SurfaceKind::Lead,
        cancel: tokio_util::sync::CancellationToken::new(),
        deadline: None,
        progress: std::sync::Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
        io: mixdog_core_api::domain::tool::ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: std::sync::Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default()),
        files: std::sync::Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
        processes: std::sync::Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
        options: Default::default(),
        review: None,
    }
}

#[tokio::test]
async fn graph_source_rows_edit_their_own_files_only_after_delivery() {
    use mixdog_core_api::domain::tool::{Tool, ToolPart};
    use serde_json::json;

    let (_tmp, root) = project_with_sentinel();
    let files = ["a.mjs", "b.mjs", "c.mjs"];
    for (i, name) in files.iter().enumerate() {
        fs::write(root.join("src").join(name), format!("export function target() {{\n  return {i};\n}}\n")).unwrap();
    }
    let state = std::sync::Arc::new(crate::fs::ReadState::new(None));
    state.set_line_edits(true);
    let cache = tempfile::tempdir().unwrap();
    let graph = tool_over(&cache, NoTrust).with_state(state.clone());
    let edit = crate::fs::EditTool::new().with_state(state.clone());
    let mut ctx = tool_context(&root.join("src"));
    ctx.options.response = Some(1);
    let found = graph.call(&ctx, json!({ "mode": "definition", "files": files, "symbols": ["missing", "target", "TARGET"] })).await.unwrap();
    let [ToolPart::Text(text)] = found.parts.as_slice() else { panic!("{found:?}") };
    let misses = text.split_once("# definition target").unwrap().0;
    assert_eq!(misses.matches("no symbol matches").count(), 1, "{text}");
    assert_eq!(text.matches("different casing: target").count(), 1, "{text}");
    assert!(files.iter().all(|file| misses.contains(file)), "{text}");
    for i in 0..files.len() {
        assert!(text.contains(&format!("\n2\t  return {i};")), "{text}");
    }
    let change = |name: &str| json!({ "file_path": name, "edits": [{ "lines": [2, 2], "text": "  return 42;" }] });
    ctx.call_id = "edit".into();
    assert!(edit.call(&ctx, change("a.mjs")).await.is_err());
    ctx.options.response = Some(2);
    edit.call(&ctx, change("b.mjs")).await.unwrap();
    assert_eq!(fs::read_to_string(root.join("src/b.mjs")).unwrap(), "export function target() {\n  return 42;\n}\n");
    fs::write(root.join("src/c.mjs"), "export function target() {\n  return 9;\n}\n").unwrap();
    assert!(edit.call(&ctx, change("c.mjs")).await.is_err());
    assert!(fs::read_to_string(root.join("src/c.mjs")).unwrap().contains("return 9;"));
    ctx.options.response = Some(3);
    ctx.call_id = "cut".into();
    graph.call(&ctx, json!({ "mode": "definition", "files": "c.mjs", "symbols": "target" })).await.unwrap();
    state.withhold_results("t", 3, &["cut".to_owned()]);
    ctx.options.response = Some(4);
    assert!(edit.call(&ctx, change("c.mjs")).await.is_err());
}

#[tokio::test]
async fn an_outside_agent_edits_only_graph_body_rows_under_the_returned_file_tag() {
    use mixdog_core_api::domain::tool::{Tool, ToolPart};
    use serde_json::json;

    let (_tmp, root) = reader_project();
    let cache = tempfile::tempdir().unwrap();
    let state = std::sync::Arc::new(crate::fs::ReadState::new(None));
    state.set_line_edits(true);
    let graph = tool_over(&cache, NoTrust).with_state(state.clone());
    let edit = crate::fs::EditTool::new().with_state(state);
    let mut ctx = tool_context(&root);
    ctx.options.outside_context = true;
    let file = "src/lib.mjs";
    let args = json!({ "mode": "definition", "files": file, "symbols": "target" });
    let result = graph.call(&ctx, args).await.unwrap();
    let [ToolPart::Text(text)] = result.parts.as_slice() else { panic!("{result:?}") };
    let tag = text.lines().find(|line| crate::fs::is_view_header(line)).unwrap_or_else(|| panic!("{text}"));
    assert!(tag.starts_with("[src/lib.mjs#") && text.split_once(tag).unwrap().0.contains("\n1\texport function target() {}"), "{text}");
    let change = |n: u64| json!({ "file_path": file, "view": tag, "edits": [{ "lines": [n, n], "text": "export function changed() {}" }] });
    let mut unnamed = change(1);
    unnamed.as_object_mut().unwrap().remove("view");
    assert!(edit.call(&ctx, unnamed).await.is_err());
    assert!(edit.call(&ctx, change(2)).await.is_err());
    edit.call(&ctx, change(1)).await.unwrap();
    assert!(fs::read_to_string(root.join(file)).unwrap().starts_with("export function changed() {}\nexport function x() {}\n"));
    let mut stale = change(1);
    stale["edits"][0]["text"] = json!("export function stale() {}");
    assert!(edit.call(&ctx, stale).await.is_err());
}

#[tokio::test]
async fn graph_line_edits_exclude_summaries_and_the_tail_cut_from_a_body() {
    use mixdog_core_api::domain::tool::{Tool, ToolPart};
    use serde_json::json;

    let (_tmp, root) = project_with_sentinel();
    let file = "src/a.mjs";
    fs::write(root.join(file), format!("export function target() {{\n  const start = 1;\n{}  return start;\n}}\n", "  // padding\n".repeat(80))).unwrap();
    let state = std::sync::Arc::new(crate::fs::ReadState::new(None));
    state.set_line_edits(true);
    let cache = tempfile::tempdir().unwrap();
    let graph = tool_budgeted(&cache, 512).with_state(state.clone());
    let edit = crate::fs::EditTool::new().with_state(state);
    let mut ctx = tool_context(&root);
    ctx.options.response = Some(1);
    let mut args = json!({ "mode": "references", "files": file, "symbols": "target" });
    graph.call(&ctx, args.clone()).await.unwrap();
    let change = |n: u64| json!({ "file_path": file, "edits": [{ "lines": [n, n], "text": "  const start = 2;" }] });
    ctx.options.response = Some(2);
    assert!(edit.call(&ctx, change(1)).await.is_err());
    args["body"] = json!(true);
    ctx.options.response = Some(3);
    let result = graph.call(&ctx, args).await.unwrap();
    let [ToolPart::Text(text)] = result.parts.as_slice() else { panic!("{result:?}") };
    assert!(text.contains("\n2\t  const start = 1;") && !text.contains("\n83\t  return start;"), "{text}");
    ctx.options.response = Some(4);
    assert!(edit.call(&ctx, change(83)).await.is_err());
    edit.call(&ctx, change(2)).await.unwrap();
    let after = fs::read_to_string(root.join(file)).unwrap();
    assert!(after.contains("const start = 2;") && after.contains("return start;"));
}

#[tokio::test]
async fn a_byte_capped_graph_result_delivers_whole_rows_and_marks_the_tool_result_incomplete() {
    use mixdog_core_api::domain::tool::{Tool, ToolPart};

    let (_tmp, root) = project_with_sentinel();
    let source: String = (0..12).map(|i| format!("export function named_symbol_{i:02}(parameter) {{ return parameter; }}\n")).collect();
    fs::write(root.join("src/outline.mjs"), source).unwrap();
    let (wide_dir, narrow_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let ctx = tool_context(&root);
    let input = serde_json::json!({ "mode": "outline", "files": ["src/outline.mjs"] });
    let whole = tool_budgeted(&wide_dir, 4_096).call(&ctx, input.clone()).await.unwrap();
    assert_eq!(whole.meta.unwrap()[super::COMPLETE_META], true);
    let capped = tool_budgeted(&narrow_dir, 400).call(&ctx, input).await.unwrap();
    assert_eq!(capped.meta.unwrap()[super::COMPLETE_META], false);
    let ([ToolPart::Text(full)], [ToolPart::Text(short)]) = (whole.parts.as_slice(), capped.parts.as_slice()) else { panic!("expected text answers") };
    let (rows, footer) = short.rsplit_once('\n').unwrap();
    assert!(short.len() <= 400);
    assert!(rows.contains("named_symbol_00") && !rows.contains("named_symbol_11"), "{short}");
    assert!(rows.lines().eq(full.lines().take(rows.lines().count())), "{short}");
    assert!(footer.contains("remainder for file=\"src/outline.mjs\" omitted"), "{footer}");
}

#[test]
fn file_scoped_definition_and_multi_file_outlines_do_not_walk_the_project() {
    let (_tmp, root) = project_with_sentinel();
    fs::write(root.join("src/c.mjs"), "export function c_fn() { return 3; }\n").unwrap();
    fs::write(root.join("src/other.mjs"), "export function unrelated() { return 4; }\n").unwrap();
    let (_dir, cache) = no_cache();
    let inv_before = super::graph::INVENTORIES.with(std::cell::Cell::get);
    let parsed_before = parsed();

    let single = ask(&cache, &root, serde_json::json!({ "mode": "outline", "file": "src/a.mjs" }));
    assert!(single.complete && single.text.contains("a (L1)"), "{}", single.text);
    assert_eq!(super::graph::INVENTORIES.with(std::cell::Cell::get) - inv_before, 0);
    assert_eq!(parsed() - parsed_before, 1);

    let multi = ask(&cache, &root, serde_json::json!({ "mode": "outline", "files": ["src/a.mjs", "src/b.mjs", "src/c.mjs"] }));
    assert!(multi.complete && multi.text.contains("c_fn"), "{}", multi.text);
    assert_eq!(super::graph::INVENTORIES.with(std::cell::Cell::get) - inv_before, 0, "multi-file outlines must not walk the project");
    assert_eq!(parsed() - parsed_before, 4, "only the three requested files were parsed");

    let scoped_find = ask(&cache, &root, serde_json::json!({ "mode": "definition", "file": "src/c.mjs", "symbol": "c_fn" }));
    assert!(scoped_find.complete && scoped_find.text.contains("export function c_fn()"), "{}", scoped_find.text);
    assert_eq!(super::graph::INVENTORIES.with(std::cell::Cell::get) - inv_before, 0, "file-scoped definition must not walk the project");
    assert_eq!(parsed() - parsed_before, 5, "only the requested file was parsed");
    assert_eq!(cache.builds(), 0);
    assert!(cache.held_roots().is_empty());
}

#[test]
fn unscoped_query_on_loaded_graph_does_not_read_and_hash_every_source_file() {
    let (_tmp, root) = project_with_sentinel();
    for i in 0..20 {
        fs::write(root.join(format!("src/f{i:02}.mjs")), format!("export function fn_{i:02}() {{ return {i}; }}\n")).unwrap();
    }
    let (_dir, cache) = no_cache();
    cache.graph(&root, &[]).unwrap();
    assert_eq!(cache.builds(), 1);

    let verified_before = super::graph::VERIFIED_READS.with(std::cell::Cell::get);
    let parsed_before = parsed();
    let overview = ask(&cache, &root, serde_json::json!({ "mode": "overview" }));
    assert!(overview.complete && overview.text.contains("files\t22"), "{}", overview.text);
    assert_eq!(super::graph::VERIFIED_READS.with(std::cell::Cell::get) - verified_before, 0, "overview must not hash source files");
    assert_eq!(parsed() - parsed_before, 0);

    let search = ask(&cache, &root, serde_json::json!({ "mode": "name_search", "symbol": "fn_07" }));
    assert!(search.complete && search.text.contains("fn_07"), "{}", search.text);
    assert_eq!(super::graph::VERIFIED_READS.with(std::cell::Cell::get) - verified_before, 0, "name_search must not hash source files");

    let found = ask(&cache, &root, serde_json::json!({ "mode": "definition", "symbol": "fn_07" }));
    assert!(found.complete && found.text.contains("export function fn_07()"), "{}", found.text);
    let reads = super::graph::VERIFIED_READS.with(std::cell::Cell::get) - verified_before;
    assert!(reads <= 3, "definition should read only the matched file, not all 22 files (got {reads})");
    assert_eq!(cache.builds(), 1, "loaded graph was reused without rebuilding");
}

#[test]
fn file_scoped_definition_and_name_search_preserve_full_graph_answers_when_scope_does_not_suffice() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();

    // `a` is imported in `src/b.mjs` and declared in `src/a.mjs`: must report the outside declaration, not a mentions-only miss.
    let imported = ask(&cache, &root, serde_json::json!({ "mode": "definition", "symbol": "a", "file": "src/b.mjs" }));
    assert!(imported.complete, "{}", imported.text);
    assert!(imported.text.contains("declared outside the requested files: src/a.mjs:1"), "{}", imported.text);
    assert!(!imported.text.contains("mentions only"), "{}", imported.text);

    // No-match definition and name_search must report the real project node count, not `nodes=1`.
    let missing_find = ask(&cache, &root, serde_json::json!({ "mode": "definition", "symbol": "nonexistent", "file": "src/a.mjs" }));
    assert!(missing_find.text.contains("graph: nodes=2"), "{}", missing_find.text);
    let missing_search = ask(&cache, &root, serde_json::json!({ "mode": "name_search", "symbol": "nonexistent", "file": "src/a.mjs" }));
    assert!(missing_search.text.contains("graph: nodes=2"), "{}", missing_search.text);

    // When `name_search` matches in the requested file, it avoids walking the project.
    let (_dir2, fresh_cache) = no_cache();
    let inv_before = super::graph::INVENTORIES.with(std::cell::Cell::get);
    let hit_search = ask(&fresh_cache, &root, serde_json::json!({ "mode": "name_search", "symbol": "a", "file": "src/a.mjs" }));
    assert!(hit_search.complete && hit_search.text.contains("src/a.mjs:1"), "{}", hit_search.text);
    assert_eq!(super::graph::INVENTORIES.with(std::cell::Cell::get) - inv_before, 0);
}

#[test]
fn manifest_changes_during_a_call_relink_once_and_disclose_continued_changes_without_spinning() {
    let (_tmp, root) = project_with_sentinel();
    for (rel, text) in [
        ("tsconfig.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["src/a/*"]}}}"#),
        ("src/use.ts", "import { x } from '@lib/x';\nexport const y = x;\n"),
        ("src/a/x.ts", "export const x = 1;\n"),
        ("src/b/x.ts", "export const x = 2;\n"),
    ] {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (_dir, cache) = no_cache();
    let imports_query = serde_json::json!({ "mode": "imports", "file": "src/use.ts" });
    assert_eq!(ask(&cache, &root, imports_query.clone()).text.lines().next(), Some("src/a/x.ts"));

    // 1) Manifest changes once while the query runs: relinks once and serves fresh, complete edges.
    let tsconfig = root.join("tsconfig.json");
    let mut checks = 0usize;
    super::graph::BEFORE_RESOLVER_CHECK.with(|hook| {
        let tsconfig = tsconfig.clone();
        *hook.borrow_mut() = Some(Box::new(move || {
            checks += 1;
            // Check 1 is inside `reconcile` (`is_fresh`); check 2 is after `answer_sections`.
            if checks == 2 {
                fs::write(&tsconfig, r#"{"compilerOptions":{"baseUrl":".","paths":{"@lib/*":["src/b/*"]}}}"#).unwrap();
            }
        }));
    });
    let relinked = ask(&cache, &root, imports_query.clone());
    super::graph::BEFORE_RESOLVER_CHECK.with(|hook| *hook.borrow_mut() = None);
    assert!(relinked.complete && relinked.warnings.is_empty(), "{}", relinked.text);
    assert_eq!(relinked.text.lines().next(), Some("src/b/x.ts"));

    // 2) Manifest keeps changing after the relink with nothing else stale: terminates and discloses warning.
    let mut seq = 0usize;
    super::graph::BEFORE_RESOLVER_CHECK.with(|hook| {
        let tsconfig = tsconfig.clone();
        *hook.borrow_mut() = Some(Box::new(move || {
            seq += 1;
            if seq >= 2 {
                let target = if seq % 2 == 0 { "src/a/*" } else { "src/b/*" };
                fs::write(&tsconfig, format!(r#"{{"compilerOptions":{{"baseUrl":".","paths":{{"@lib/*":["{target}"]}}}}}} // {seq}"#)).unwrap();
            }
        }));
    });
    let manifest_only = ask(&cache, &root, imports_query.clone());
    super::graph::BEFORE_RESOLVER_CHECK.with(|hook| *hook.borrow_mut() = None);
    assert!(!manifest_only.complete && !manifest_only.warnings.is_empty(), "{}", manifest_only.text);
    let wrapped = super::output::wrap(manifest_only.text, &manifest_only.warnings, &Args::parse(&imports_query));
    assert!(wrapped.contains("[warning] graph incomplete:") && wrapped.contains("manifest(s) changed") && wrapped.contains("tsconfig.json"), "{wrapped}");

    // 3) Manifest keeps changing while a source file is also dropped into `unverified`: must not spin forever.
    let refs_query = serde_json::json!({ "mode": "references", "symbol": "x" });
    let mut seq2 = 0usize;
    super::graph::FORCED_MISMATCHES.with(|n| n.set(1000));
    super::graph::BEFORE_RESOLVER_CHECK.with(|hook| {
        let tsconfig = tsconfig.clone();
        *hook.borrow_mut() = Some(Box::new(move || {
            seq2 += 1;
            if seq2 >= 2 {
                let target = if seq2 % 2 == 0 { "src/a/*" } else { "src/b/*" };
                fs::write(&tsconfig, format!(r#"{{"compilerOptions":{{"baseUrl":".","paths":{{"@lib/*":["{target}"]}}}}}} // r{seq2}"#)).unwrap();
            }
        }));
    });
    let both = ask(&cache, &root, refs_query.clone());
    super::graph::BEFORE_RESOLVER_CHECK.with(|hook| *hook.borrow_mut() = None);
    super::graph::FORCED_MISMATCHES.with(|n| n.set(0));
    assert!(!both.complete && !both.warnings.is_empty(), "{}", both.text);
    let wrapped_both = super::output::wrap(both.text, &both.warnings, &Args::parse(&refs_query));
    assert!(wrapped_both.contains("file(s) changed while they were being read"), "{wrapped_both}");
    assert!(wrapped_both.contains("manifest(s) changed") && wrapped_both.contains("tsconfig.json"), "{wrapped_both}");
}

fn engine_in(dir: &tempfile::TempDir) -> super::engine::GraphEngine {
    super::engine::GraphEngine::new(dir.path().join("cache")).unwrap()
}

/// A call as the core sends it: its arguments past the argument guard.
fn engine_query(engine: &super::engine::GraphEngine, cwd: &Path, args: Value, registered: &[std::path::PathBuf]) -> Result<super::engine::Rendered, String> {
    engine.query(cwd, &super::guard_args(args).unwrap(), registered.to_vec(), Vec::new())
}

fn ask_engine(engine: &super::engine::GraphEngine, cwd: &Path, args: Value) -> super::engine::Rendered {
    engine_query(engine, cwd, args, &[]).unwrap()
}

fn lossy(roots: Option<Vec<std::path::PathBuf>>) -> Option<Vec<String>> {
    roots.map(|roots| roots.iter().map(|root| root.to_string_lossy().into_owned()).collect())
}

struct Registered(Vec<std::path::PathBuf>);

#[async_trait::async_trait]
impl super::TrustedRoots for Registered {
    async fn registered(&self) -> Vec<std::path::PathBuf> {
        self.0.clone()
    }

    async fn selected(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

/// An answer as a caller sees it: the text, the dependency roots (`None`: none recorded) and, with roots, whether it is whole;
/// or the refusal's message.
type Seen = Result<(String, Option<Vec<String>>, Option<bool>), String>;

async fn seen_by_tool(tool: &super::CodeGraphTool, cwd: &Path, args: Value) -> Seen {
    use mixdog_core_api::domain::tool::{Tool, ToolPart};
    match tool.call(&tool_context(cwd), args).await {
        Ok(output) => {
            let [ToolPart::Text(text)] = output.parts.as_slice() else { panic!("{output:?}") };
            let meta = output.meta.unwrap_or_default();
            let roots = meta.get(super::DEPENDENCY_ROOTS_META).map(|roots| serde_json::from_value(roots.clone()).unwrap());
            Ok((text.clone(), roots, meta.get(super::COMPLETE_META).and_then(Value::as_bool)))
        }
        Err(error) => Err(error.message_for_model),
    }
}

fn seen_by_engine(engine: &super::engine::GraphEngine, cwd: &Path, args: Value, registered: &[std::path::PathBuf]) -> Seen {
    engine_query(engine, cwd, args, registered).map(|answer| {
        let complete = answer.dependency_roots.is_some().then_some(answer.complete);
        (answer.text, lossy(answer.dependency_roots), complete)
    })
}

/// What the tool answers `args` with, and what the engine answers the same call with.
async fn tool_and_engine(
    tool: &super::CodeGraphTool,
    engine: &super::engine::GraphEngine,
    cwd: &Path,
    args: Value,
    registered: &[std::path::PathBuf],
) -> (Seen, Seen) {
    (seen_by_tool(tool, cwd, args.clone()).await, seen_by_engine(engine, cwd, args, registered))
}

/// The engine answers every mode with the tool's bytes: fan-outs, pagination, an answer that records no roots and the
/// dispatcher's refusal included.
#[tokio::test]
async fn the_engine_answers_each_mode_with_the_tools_text_roots_and_completeness() {
    let (_tmp, root) = reader_project();
    let (tool_dir, engine_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tool = tool_over(&tool_dir, NoTrust);
    let engine = engine_in(&engine_dir);
    let calls = [
        serde_json::json!({ "mode": "overview" }),
        serde_json::json!({ "mode": "imports", "file": "src/user.mjs" }),
        serde_json::json!({ "mode": "importers", "file": "src/lib.mjs" }),
        serde_json::json!({ "mode": "impact", "file": "src/lib.mjs" }),
        serde_json::json!({ "mode": "outline", "files": ["src/lib.mjs", "src/user.mjs"] }),
        serde_json::json!({ "mode": "definition", "symbols": ["target", "lonely"] }),
        serde_json::json!({ "mode": "name_search", "symbol": "targ" }),
        serde_json::json!({ "mode": "references", "symbol": "target" }),
        serde_json::json!({ "mode": "callers", "symbol": "target" }),
        serde_json::json!({ "mode": "callers", "symbols": ["target"], "files": ["src/lib.mjs"], "depth": 2, "limit": 1 }),
        serde_json::json!({ "mode": "callees", "symbol": "go", "file": "src/user.mjs" }),
    ];
    for args in calls {
        let (by_tool, by_engine) = tool_and_engine(&tool, &engine, &root, args.clone(), &[]).await;
        assert!(by_tool.as_ref().is_ok_and(|(_, roots, _)| roots.is_some()), "{args}: {by_tool:?}");
        assert_eq!(by_engine, by_tool, "{args}");
    }
    let (by_tool, by_engine) = tool_and_engine(&tool, &engine, &root, serde_json::json!({ "mode": "imports", "file": "src/nope.mjs" }), &[]).await;
    assert!(by_tool.as_ref().is_ok_and(|(_, roots, _)| roots.is_none()), "a missing file records no roots: {by_tool:?}");
    assert_eq!(by_engine, by_tool);
    let (by_tool, by_engine) = tool_and_engine(&tool, &engine, &root, serde_json::json!({ "mode": "outline", "node_offset": 5 }), &[]).await;
    assert!(by_tool.as_ref().is_err_and(|message| message.starts_with("code_graph: node_offset requires")), "{by_tool:?}");
    assert_eq!(by_engine, by_tool);
}

/// A folder holding two registered projects: the engine, told the registered roots, federates exactly as the tool does.
#[tokio::test]
async fn a_federated_answer_from_the_engine_is_the_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let multi = tmp.path().join("multi");
    for (name, rel, text) in
        [("alpha", "src/a.mjs", "export function shared() {\n  return 1;\n}\n"), ("beta", "lib/b.mjs", "export function shared() {\n  return 2;\n}\n")]
    {
        fs::create_dir_all(multi.join(name).join(rel).parent().unwrap()).unwrap();
        fs::write(multi.join(name).join("package.json"), "{}").unwrap();
        fs::write(multi.join(name).join(rel), text).unwrap();
    }
    let multi = multi.canonicalize().unwrap();
    let registered = vec![multi.join("alpha"), multi.join("beta")];
    let (tool_dir, engine_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let tool = tool_over(&tool_dir, Registered(registered.clone()));
    let engine = engine_in(&engine_dir);
    for args in [serde_json::json!({ "mode": "definition", "symbols": "shared" }), serde_json::json!({ "mode": "overview" })] {
        let (by_tool, by_engine) = tool_and_engine(&tool, &engine, &multi, args.clone(), &registered).await;
        assert!(by_tool.as_ref().is_ok_and(|(text, _, _)| text.contains("# project alpha [") && text.contains("# project beta [")), "{args}: {by_tool:?}");
        assert_eq!(by_engine, by_tool, "{args}");
    }
}

/// A same-stamp rewrite made while no worker ran: the next worker's disk copy has the old record at the very stamp the file
/// has now and no notice of the write, so a query that reads no source (one naming only a symbol) is right only because the
/// record is verified against its digest. The file whose bytes still match is reused, not parsed.
#[test]
fn a_same_stamp_edit_between_two_workers_is_seen_by_a_symbol_only_query() {
    let (_tmp, root) = calls_project();
    let dir = tempfile::tempdir().unwrap();
    let first = engine_in(&dir);
    let old = ask_engine(&first, &root, serde_json::json!({ "mode": "definition", "symbols": "f" }));
    assert!(old.text.contains("src/c.mjs:1"), "{}", old.text);
    first.drain().unwrap();
    drop(first);
    same_size_rewrite(&root.join("src/c.mjs"), "export function q() { return h(); }\n");
    let next = engine_in(&dir);
    let found = ask_engine(&next, &root, serde_json::json!({ "mode": "definition", "symbols": "q" }));
    assert!(found.text.contains("src/c.mjs:1") && found.text.contains("export function q() { return h(); }"), "{}", found.text);
    let graph = found.timings.graph;
    assert_eq!((graph.parsed, graph.reused, graph.verified), (1, 1, 2), "the changed record is parsed, the matching one reused: {graph:?}");
}

/// No timer releases what the engine holds: a graph stays until its worker exits, and a drain first writes what is staged.
/// The successor starts from that disk copy and answers alike without parsing.
#[test]
fn a_held_graph_leaves_with_its_engine_and_the_successor_answers_from_the_drained_copy() {
    let (_tmp, root) = reader_project();
    let dir = tempfile::tempdir().unwrap();
    let engine = engine_in(&dir);
    let args = serde_json::json!({ "mode": "callers", "symbol": "target" });
    let first = ask_engine(&engine, &root, args.clone());
    let again = ask_engine(&engine, &root, args.clone());
    assert_eq!(engine.cache().builds(), 1, "taking the held generation again builds nothing");
    assert_eq!(again.timings.graph.retained, Some(true));
    engine.drain().unwrap();
    drop(engine);
    let files = super::GraphCache::new(dir.path().join("cache")).load(&root).map(|files| files.len());
    assert_eq!(files, Some(5), "the drain wrote every indexed file");
    let next = engine_in(&dir);
    let answer = ask_engine(&next, &root, args);
    assert_eq!((answer.timings.graph.parsed, answer.timings.graph.reused), (0, 5), "{:?}", answer.timings.graph);
    assert_eq!((answer.text, answer.dependency_roots, answer.complete), (first.text, first.dependency_roots, first.complete));
}

/// A write that failed (the debounce runs this same flush) leaves its graph staged: the drain after it writes the graph again and
/// fails with it, instead of acknowledging a graph that never reached the disk, and writes it once it can.
#[test]
fn a_drain_after_a_failed_write_reports_it_and_writes_the_graph_once_it_can() {
    let (_tmp, root) = project_with_sentinel();
    let dir = tempfile::tempdir().unwrap();
    // A file where the cache directory goes: no write stores anything.
    let blocker = dir.path().join("cache");
    fs::write(&blocker, "").unwrap();
    let engine = engine_in(&dir);
    ask_engine(&engine, &root, serde_json::json!({ "mode": "overview" }));
    assert!(engine.cache().flush().is_err(), "the write fails");
    assert!(engine.drain().is_err(), "the drain finds the graph still staged and cannot write it either");
    fs::remove_file(&blocker).unwrap();
    engine.drain().unwrap();
    assert_eq!(super::GraphCache::new(blocker).load(&root).map(|files| files.len()), Some(2), "the drain wrote the graph");
}

/// Through the worker's handler: a write notice resolved when the write was made reaches the next query, a same-stamp rewrite
/// included; a change at an unknown location makes every file of the root parsed again once; a refusal is the dispatcher's.
#[test]
fn change_notices_reach_the_next_query() {
    use mixdog_graph_host::wire;
    use mixdog_graph_host::worker::{Handler, Rejection};
    let (_tmp, root) = calls_project();
    let dir = tempfile::tempdir().unwrap();
    let worker = super::engine::Worker(engine_in(&dir));
    let ask = |args: Value| {
        Handler::query(&worker, wire::Query { session_cwd: root.clone(), args: super::guard_args(args).unwrap(), registered: Vec::new(), selected: Vec::new() })
    };
    ask(serde_json::json!({ "mode": "definition", "symbols": "f" })).unwrap();
    let path = root.join("src/c.mjs");
    same_size_rewrite(&path, "export function q() { return h(); }\n");
    let identity = super::engine::change_identities(&[path.to_string_lossy().into_owned()]).remove(0).unwrap();
    Handler::changed(&worker, wire::Changed { files: vec![wire::FileIdentity::Known { identity }] });
    let seen = ask(serde_json::json!({ "mode": "definition", "symbols": "q" })).unwrap();
    assert!(seen.text.contains("src/c.mjs:1"), "{}", seen.text);
    assert_eq!(seen.timings.files_parsed, 1, "only the noticed file is parsed");
    Handler::changed(&worker, wire::Changed { files: vec![wire::FileIdentity::Unknown] });
    assert_eq!(ask(serde_json::json!({ "mode": "overview" })).unwrap().timings.files_parsed, 2, "a change at an unknown location reparses every file");
    let refused = ask(serde_json::json!({ "mode": "outline", "node_offset": 5 }));
    assert!(matches!(&refused, Err(Rejection::Refused(refusal)) if refusal.message.starts_with("code_graph: node_offset requires")), "{refused:?}");
}

/// A writer the serve loop's replies are collected in.
#[derive(Clone, Default)]
struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The worker's serve loop over the engine: a query answered with the tool's text and roots (as paths), then a drain that
/// writes the graph before it is acknowledged.
#[tokio::test]
async fn the_worker_serves_the_tools_answer_and_drains_before_it_acknowledges() {
    use mixdog_graph_host::{frame, wire, worker};
    let (_tmp, root) = reader_project();
    let args = serde_json::json!({ "mode": "definition", "symbols": "target" });
    let tool_dir = tempfile::tempdir().unwrap();
    let tool = tool_over(&tool_dir, NoTrust);
    let by_tool = seen_by_tool(&tool, &root, args.clone()).await;
    let query = wire::Query { session_cwd: root.clone(), args: super::guard_args(args).unwrap(), registered: Vec::new(), selected: Vec::new() };
    let mut input = Vec::new();
    for message in [wire::ToWorker::Query { id: 1, query }, wire::ToWorker::DrainAndExit { id: 2 }] {
        input.extend(frame::encode(&message).unwrap());
    }
    let dir = tempfile::tempdir().unwrap();
    let output = Sink::default();
    let handler = std::sync::Arc::new(super::engine::Worker(engine_in(&dir)));
    assert_eq!(worker::serve(handler, input.as_slice(), output.clone()), worker::EXIT_DONE);
    let written = output.0.lock().unwrap().clone();
    let mut reader = frame::FrameReader::new(written.as_slice());
    let mut replies = Vec::new();
    while let Some(message) = reader.read::<wire::FromWorker>().unwrap() {
        replies.push(message);
    }
    let [
        wire::FromWorker::Ready { .. },
        wire::FromWorker::Reply { id: 1, reply: wire::Reply::Answer { answer } },
        wire::FromWorker::Reply { id: 2, reply: wire::Reply::DrainAck { ack } },
    ] = replies.as_slice()
    else {
        panic!("{replies:?}")
    };
    assert_eq!(Ok((answer.text.clone(), lossy(answer.dependency_roots.clone()), Some(answer.complete))), by_tool);
    assert_eq!(answer.timings.files_parsed, 5);
    assert_eq!(ack.failure, None);
    assert_eq!(super::GraphCache::new(dir.path().join("cache")).load(&root).map(|files| files.len()), Some(5), "the drain wrote the graph");
}

#[test]
fn scoped_references_do_not_inherit_unrelated_language_declaration() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("package.json"), "{}\n").unwrap();
    fs::write(root.join("types.ts"), "export type Shared = string;\n").unwrap();
    fs::create_dir_all(root.join("crates/deep/src")).unwrap();
    fs::write(root.join("crates/deep/Cargo.toml"), "[package]\nname = \"deep\"\n").unwrap();
    fs::write(root.join("crates/deep/src/lib.rs"), "pub type Shared = u32;\npub mod use_it;\n").unwrap();
    fs::write(root.join("crates/deep/src/use_it.rs"), "use crate::Shared;\npub fn take(v: Shared) -> Shared { v }\n").unwrap();

    let answer = run_with(serde_json::json!({ "mode": "references", "symbols": "Shared", "files": "crates/deep/src" }), &root);
    assert!(answer.text.contains("crates/deep/src/lib.rs"), "declaration should be Rust: {}", answer.text);
    assert!(answer.text.contains("crates/deep/src/use_it.rs:2:"), "scoped Rust references must appear: {}", answer.text);
    assert!(!answer.text.contains("types.ts"), "shallow TS declaration must not hijack Rust scope: {}", answer.text);
}

#[test]
fn rust_qualified_and_cross_crate_calls_appear_in_callers_and_importers() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/alpha\", \"crates/beta\"]\n").unwrap();
    fs::create_dir_all(root.join("crates/alpha/src/sub")).unwrap();
    fs::create_dir_all(root.join("crates/beta/src")).unwrap();
    fs::write(root.join("crates/alpha/Cargo.toml"), "[package]\nname = \"alpha\"\n").unwrap();
    fs::write(root.join("crates/beta/Cargo.toml"), "[package]\nname = \"beta\"\n").unwrap();
    fs::write(root.join("crates/alpha/src/lib.rs"), "pub mod a;\npub mod caller_crate;\npub mod sub;\n").unwrap();
    fs::write(root.join("crates/alpha/src/a.rs"), "pub fn ping() -> u32 { 1 }\n").unwrap();
    fs::write(root.join("crates/alpha/src/caller_crate.rs"), "pub fn run_crate() -> u32 { crate::a::ping() }\n").unwrap();
    fs::write(root.join("crates/alpha/src/sub/mod.rs"), "pub fn run_super() -> u32 { super::a::ping() }\n").unwrap();
    fs::write(root.join("crates/beta/src/lib.rs"), "pub fn run_other() -> u32 { alpha::a::ping() }\n").unwrap();

    let callers = run_with(serde_json::json!({ "mode": "callers", "symbols": "ping" }), &root);
    assert!(callers.text.contains("crates/alpha/src/caller_crate.rs:1:"), "{}", callers.text);
    assert!(callers.text.contains("crates/alpha/src/sub/mod.rs:1:"), "{}", callers.text);
    assert!(callers.text.contains("crates/beta/src/lib.rs:1:"), "{}", callers.text);

    let deps = run_with(serde_json::json!({ "mode": "importers", "files": "crates/alpha/src/a.rs" }), &root);
    assert!(deps.text.contains("crates/alpha/src/caller_crate.rs"), "{}", deps.text);
    assert!(deps.text.contains("crates/alpha/src/sub/mod.rs"), "{}", deps.text);
    assert!(deps.text.contains("crates/beta/src/lib.rs"), "{}", deps.text);
}

#[test]
fn rust_pub_use_reexport_facade_forwards_callers() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::create_dir_all(root.join("src/exec")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::write(root.join("src/lib.rs"), "pub mod exec;\npub fn top() { crate::exec::norm(); }\n").unwrap();
    fs::write(root.join("src/exec/mod.rs"), "mod task;\nmod shell;\npub(crate) use task::norm;\n").unwrap();
    fs::write(root.join("src/exec/task.rs"), "pub(crate) fn norm() {}\n").unwrap();
    fs::write(root.join("src/exec/shell.rs"), "use super::norm;\npub fn run() { norm(); }\n").unwrap();

    let callers = run_with(serde_json::json!({ "mode": "callers", "symbols": "norm" }), &root);
    assert!(callers.text.contains("src/exec/shell.rs:2:"), "re-exported use super::norm caller must appear: {}", callers.text);
    assert!(callers.text.contains("src/lib.rs:2:"), "qualified crate::exec::norm caller through facade must appear: {}", callers.text);
}

#[test]
fn absolute_files_outside_session_project_reroot_to_their_project() {
    let tmp = tempfile::tempdir().unwrap();
    let proj_a = tmp.path().join("proj_a");
    let proj_b = tmp.path().join("proj_b");
    fs::create_dir_all(proj_a.join("src")).unwrap();
    fs::create_dir_all(proj_b.join("src")).unwrap();
    fs::write(proj_a.join("package.json"), "{}\n").unwrap();
    fs::write(proj_a.join("src/a.mjs"), "export function onlyA() {}\n").unwrap();
    fs::write(proj_b.join("Cargo.toml"), "[package]\nname = \"proj_b\"\n").unwrap();
    fs::write(proj_b.join("src/lib.rs"), "pub fn only_b() -> u32 { 7 }\npub fn call_b() -> u32 { only_b() }\n").unwrap();

    let b_file = proj_b.join("src/lib.rs").to_string_lossy().into_owned();
    let syms = run_with(serde_json::json!({ "mode": "outline", "files": [&b_file] }), &proj_a);
    assert!(syms.text.contains("only_b (L1)"), "{}", syms.text);

    let callers = run_with(serde_json::json!({ "mode": "callers", "symbols": "only_b", "files": [&b_file] }), &proj_a);
    assert!(callers.text.contains("src/lib.rs:2:"), "{}", callers.text);
}

#[test]
fn callees_prefer_imported_declaration_over_shallower_global_match() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::create_dir_all(root.join("src/pkg")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::write(root.join("src/lib.rs"), "pub mod pkg;\npub fn lookup() -> u32 { 0 }\n").unwrap();
    fs::write(root.join("src/pkg/mod.rs"), "pub mod store;\npub mod user;\n").unwrap();
    fs::write(root.join("src/pkg/store.rs"), "pub struct Store;\nimpl Store {\n    pub fn lookup(&self) -> u32 { 1 }\n}\n").unwrap();
    fs::write(root.join("src/pkg/user.rs"), "use super::store::Store;\npub fn run(s: &Store) -> u32 {\n    s.lookup()\n}\n").unwrap();

    let callees = run_with(serde_json::json!({ "mode": "callees", "symbols": "run", "files": "src/pkg/user.rs" }), &root);
    assert!(callees.text.contains("decl src/pkg/store.rs:3"), "method callee must resolve to imported store.rs: {}", callees.text);
    assert!(!callees.text.contains("decl src/lib.rs"), "{}", callees.text);
}

#[test]
fn incremental_edit_and_v8_reload_match_fresh_build_across_all_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("package.json"), "{}\n").unwrap();
    fs::write(root.join("src/leaf.mjs"), "export function computeValue(x) { return x + 1; }\n").unwrap();
    fs::write(root.join("src/barrel.mjs"), "export { computeValue as calcValue } from './leaf.mjs';\n").unwrap();
    fs::write(root.join("src/mid.mjs"), "import { calcValue } from './barrel.mjs';\nexport function runMid(v) { return calcValue(v) * 2; }\n").unwrap();
    fs::write(root.join("src/top.mjs"), "import { runMid } from './mid.mjs';\nexport function runTop(v) { return runMid(v) + 10; }\n").unwrap();
    let root = root.canonicalize().unwrap();

    let (cache_dir, cache) = no_cache();
    let _ = cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();

    // Edit one file so refresh takes the incremental path and flush appends a .cglog delta frame.
    let mid_path = root.join("src/mid.mjs");
    fs::write(
        &mid_path,
        "import { calcValue } from './barrel.mjs';\nexport function runMid(v) { return calcValue(v) * 3; }\nexport function extraMid(v) { return runMid(v); }\n",
    )
    .unwrap();
    tell(&cache, &mid_path);
    let _ = cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();

    // Reload cold (.cgidx + .cglog) into a brand-new GraphCache.
    let reloaded = super::GraphCache::new(cache_dir.path().join("cache"));

    let queries: Vec<Value> = vec![
        serde_json::json!({ "mode": "overview" }),
        serde_json::json!({ "mode": "outline", "files": "src/mid.mjs" }),
        serde_json::json!({ "mode": "imports", "files": "src/mid.mjs" }),
        serde_json::json!({ "mode": "importers", "files": "src/leaf.mjs" }),
        serde_json::json!({ "mode": "impact", "files": "src/leaf.mjs" }),
        serde_json::json!({ "mode": "definition", "symbols": "computeValue" }),
        serde_json::json!({ "mode": "definition", "symbols": "extraMid" }),
        serde_json::json!({ "mode": "name_search", "symbols": "Value" }),
        serde_json::json!({ "mode": "name_search", "symbols": "Mid" }),
        serde_json::json!({ "mode": "references", "symbols": "calcValue" }),
        serde_json::json!({ "mode": "callers", "symbols": "computeValue" }),
        serde_json::json!({ "mode": "callers", "symbols": "computeValue", "depth": 3 }),
        serde_json::json!({ "mode": "callees", "symbols": "runMid", "files": "src/mid.mjs" }),
    ];

    for query in queries {
        let fresh = run_with(query.clone(), &root).text;
        let incremental = ask(&cache, &root, query.clone()).text;
        let cold_reloaded = ask(&reloaded, &root, query.clone()).text;
        assert_eq!(incremental, fresh, "incremental graph diverged from fresh build on {query}");
        assert_eq!(cold_reloaded, fresh, "cold v8 reload diverged from fresh build on {query}");
    }
}

#[test]
fn overlapping_callers_perform_single_reconcile_and_adopt_generation() {
    let (_tmp, root) = project_with_sentinel();
    let (_dir, cache) = no_cache();
    let cache = std::sync::Arc::new(cache);
    let initial = cache.graph(&root, &[]).unwrap();
    assert_eq!(cache.builds(), 1);

    // Block the root's turn while editing a file and launching 4 overlapping callers.
    let turn = cache.hold_root(&root);
    let guard = turn.lock().unwrap();
    let a_path = root.join("src/a.mjs");
    fs::write(&a_path, "export const a = 1;\nexport function adopted_fn() { return a; }\n").unwrap();
    tell(&cache, &a_path);

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let leases: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let cache = cache.clone();
                let root = root.clone();
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    cache.graph(&root, &[]).unwrap()
                })
            })
            .collect();
        cache.wait_root_flight(&root, 3);
        drop(guard);
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    assert_eq!(cache.reconciles(), 2, "all 4 overlapping callers must share exactly one reconcile");
    assert_eq!(cache.builds(), 2, "all 4 overlapping callers must share exactly one build");
    assert!(!std::sync::Arc::ptr_eq(&leases[0].graph, &initial.graph));
    assert!(leases.iter().all(|l| std::sync::Arc::ptr_eq(&l.graph, &leases[0].graph)), "every waiter adopts the leader's published generation");
    assert!(leases[0].node("src/a.mjs").unwrap().symbols.iter().any(|s| s.name == "adopted_fn"));

    // Warm overlapping callers with no changes also run only one reconcile.
    let turn2 = cache.hold_root(&root);
    let guard2 = turn2.lock().unwrap();
    let barrier2 = std::sync::Arc::new(std::sync::Barrier::new(4));
    let warm: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let cache = cache.clone();
                let root = root.clone();
                let barrier = barrier2.clone();
                scope.spawn(move || {
                    barrier.wait();
                    cache.graph(&root, &[]).unwrap()
                })
            })
            .collect();
        cache.wait_root_flight(&root, 3);
        drop(guard2);
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(cache.reconciles(), 3, "warm overlapping callers share one reconcile");
    assert_eq!(cache.builds(), 2, "warm unchanged reconcile reuses held graph without rebuilding");
    assert!(warm.iter().all(|l| std::sync::Arc::ptr_eq(&l.graph, &leases[0].graph)));
}

#[test]
fn legacy_v7_json_cache_triggers_automatic_rebuild_and_cleanup() {
    let (_tmp, root) = project_with_sentinel();
    let (dir, cache) = no_cache();
    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(&cache_dir).unwrap();
    let key = super::roots::identity_key(&root).unwrap();
    let legacy_hash = "deadbeef01234567";
    let legacy = cache_dir.join(format!("{legacy_hash}.json"));
    fs::write(&legacy, format!(r#"{{"version":6,"key":{key:?},"files":[]}}"#)).unwrap();
    fs::write(
        cache_dir.join("manifest.json"),
        serde_json::json!({
            key: {
                "hash": legacy_hash,
                "builtAt": 1,
                "bytes": 38,
                "root": root.to_string_lossy(),
            }
        })
        .to_string(),
    )
    .unwrap();

    let before_parse = parsed();
    let graph = cache.graph(&root, &[]).unwrap();
    assert_eq!(parsed() - before_parse, 2, "legacy v6 JSON cache forces one automatic rebuild");
    assert_eq!(graph.nodes.len(), 2);
    cache.flush().unwrap();
    assert!(legacy.exists(), "a core of an older version may still use its files");
    let unused = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 60 * 60);
    fs::OpenOptions::new().write(true).open(cache_dir.join("manifest.json")).unwrap().set_modified(unused).unwrap();
    fs::write(root.join("later.mjs"), "export const later = 1;\n").unwrap();
    cache.graph(&root, &[]).unwrap();
    cache.flush().unwrap();

    let left: Vec<_> = fs::read_dir(&cache_dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, ["v12"], "the files no core uses any more are gone");
    let has_cgidx = fs::read_dir(cache_dir.join("v12")).unwrap().flatten().any(|e| e.path().extension().is_some_and(|ext| ext == "cgidx"));
    assert!(has_cgidx, "automatic rebuild writes v8 .cgidx snapshot");
    // Reloading now reuses the new snapshot with 0 parses.
    let before_reload = parsed();
    let reloaded = super::GraphCache::new(cache_dir).graph(&root, &[]).unwrap();
    assert_eq!(parsed() - before_reload, 0);
    assert_eq!(reloaded.nodes.len(), 3);
}

#[test]
fn indexed_edges_and_fast_verify_track_reexport_changes_and_match_fresh_build() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("barrel-proj");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("package.json"), "{}\n").unwrap();
    fs::write(root.join("src/leaf.mjs"), "export function leafFn(x) { return x + 1; }\n").unwrap();
    fs::write(root.join("src/mid.mjs"), "import { leafFn } from './leaf.mjs';\nexport function midFn(x) { return leafFn(x); }\n").unwrap();
    fs::write(root.join("src/top.mjs"), "import { midFn } from './mid.mjs';\nexport function topFn(x) { return midFn(x); }\n").unwrap();
    let root = root.canonicalize().unwrap();

    let (dir, cache) = no_cache();
    let cache_dir = dir.path().join("cache");

    // Initial cold build + warm queries use fast DirSnapshot verify (0 full walks) and zero disk reads on non-barrel importers.
    let _ = ask(&cache, &root, serde_json::json!({"mode": "overview"}));
    let walks_before = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let reads_before = super::graph::VERIFIED_READS.with(std::cell::Cell::get);
    let warm_callers = ask(&cache, &root, serde_json::json!({"mode": "callers", "symbols": ["leafFn"], "depth": 3})).text;
    let warm_impact = ask(&cache, &root, serde_json::json!({"mode": "impact", "files": ["src/leaf.mjs"]})).text;
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - walks_before, 0, "warm calls must use DirSnapshot fast verify, not full walks");
    assert_eq!(
        super::graph::VERIFIED_READS.with(std::cell::Cell::get) - reads_before,
        1,
        "only explicit anchor file verification runs; non-barrel importers are not read"
    );
    assert!(warm_callers.contains("midFn") && warm_callers.contains("topFn"), "transitive callers: {warm_callers}");
    assert!(warm_impact.contains("leafFn") && warm_impact.contains("src/mid.mjs"), "impact: {warm_impact}");

    // Flip `src/mid.mjs` from a plain importer into a re-export barrel and add a consumer of the alias.
    let mid_path = root.join("src/mid.mjs");
    fs::write(&mid_path, "export { leafFn as leafAlias } from './leaf.mjs';\nexport function midFn(x) { return x; }\n").unwrap();
    let consumer_path = root.join("src/consumer.mjs");
    fs::write(&consumer_path, "import { leafAlias } from './mid.mjs';\nexport function useAlias(x) { return leafAlias(x); }\n").unwrap();
    tell(&cache, &mid_path);
    tell(&cache, &consumer_path);

    let after_edit = ask(&cache, &root, serde_json::json!({"mode": "callers", "symbols": ["leafFn"], "depth": 3})).text;
    let after_impact = ask(&cache, &root, serde_json::json!({"mode": "impact", "files": ["src/leaf.mjs"]})).text;
    assert!(after_edit.contains("useAlias"), "new barrel re-export must be observed after edit: {after_edit}");
    assert!(after_impact.contains("src/consumer.mjs"), "impact must include consumer via new barrel: {after_impact}");
    cache.flush().unwrap();

    // Cold reload and fresh empty-cache build must produce identical answers.
    let reloaded = super::GraphCache::new(cache_dir);
    let (_fresh_dir, fresh) = no_cache();
    for query in [
        serde_json::json!({"mode": "callers", "symbols": ["leafFn"], "depth": 3}),
        serde_json::json!({"mode": "impact", "files": ["src/leaf.mjs"]}),
        serde_json::json!({"mode": "definition", "symbols": ["leafFn"]}),
        serde_json::json!({"mode": "references", "symbols": ["leafFn"]}),
    ] {
        let r = ask(&reloaded, &root, query.clone()).text;
        let f = ask(&fresh, &root, query.clone()).text;
        assert_eq!(r, f, "v9 reload must match fresh build for {query}");
    }
}

#[test]
fn many_ignored_source_files_still_retain_dir_snapshot_and_avoid_full_walks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("many-ignored");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join("package.json"), "{}\n").unwrap();
    fs::write(root.join(".gitignore"), "*.gen.mjs\n").unwrap();
    for d in 0..20 {
        let dir = root.join(format!("d_{d:02}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("real.mjs"), format!("export const real_{d} = {d};\n")).unwrap();
        for i in 0..60 {
            fs::write(dir.join(format!("ign_{i:02}.gen.mjs")), format!("export const ign_{d}_{i} = {i};\n")).unwrap();
        }
    }
    let root = root.canonicalize().unwrap();
    let (_dir, cache) = no_cache();

    let g1 = cache.graph(&root, &[]).unwrap();
    assert_eq!(g1.nodes.len(), 20);
    assert!(g1.has_dir_snapshot(), "snapshot must be kept even when ignored source files exceed max(indexed, 1024)");
    let snap_bytes_before = g1.dir_snapshot_heap_bytes();

    let walks_before = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    for _ in 0..3 {
        let g = cache.graph(&root, &[]).unwrap();
        assert!(std::sync::Arc::ptr_eq(&g1.graph, &g.graph));
    }
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - walks_before, 0, "warm calls must not repeat full walks");

    // Modifying an existing ignored file in place must keep the fast path (0 full walks).
    fs::write(root.join("d_00/ign_00.gen.mjs"), "export const ign_modified = 999;\n").unwrap();
    let g1_ign_edit = cache.graph(&root, &[]).unwrap();
    assert!(std::sync::Arc::ptr_eq(&g1.graph, &g1_ign_edit.graph));
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - walks_before, 0);

    // Adding an unknown eligible file (ignored or real) must go to a full filtered walk — never assumed ignored.
    for i in 0..100 {
        fs::write(root.join(format!("d_00/more_{i:03}.gen.mjs")), format!("export const more_{i} = {i};\n")).unwrap();
    }
    fs::write(root.join("d_00/extra.gen.mjs"), "export const extraIgn = 1;\n").unwrap();
    fs::write(root.join("d_00/extra.mjs"), "export const extraReal = 2;\n").unwrap();
    let g2 = cache.graph(&root, &[]).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - walks_before, 1, "unknown eligible files must trigger one full filtered walk");
    assert!(g2.node("d_00/extra.mjs").is_some());
    assert!(g2.node("d_00/extra.gen.mjs").is_none());
    // Per-directory digest keeps snapshot memory O(visited dirs): 101 more ignored files add 0 bytes.
    assert_eq!(g2.dir_snapshot_heap_bytes(), snap_bytes_before, "snapshot heap size must not grow with ignored-file count");

    // Once refreshed, subsequent warm calls stay fast again (0 full walks).
    let walks_after_refresh = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let g2_warm = cache.graph(&root, &[]).unwrap();
    assert!(std::sync::Arc::ptr_eq(&g2.graph, &g2_warm.graph));
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - walks_after_refresh, 0);

    // Editing .gitignore must still invalidate and expose newly un-ignored files.
    fs::write(root.join(".gitignore"), "# unignored\n").unwrap();
    let g3 = cache.graph(&root, &[]).unwrap();
    assert!(g3.node("d_00/extra.gen.mjs").is_some(), ".gitignore edit must take effect on the next call");
}

#[test]
fn unchanged_full_walk_adopts_fresh_snapshot_after_ignored_file_removal_and_gitignore_comment_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("adopt-snapshot");
    let deep = root.join("a/b/c/d");
    let nested = root.join("nested_pkg");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(&deep).unwrap();
    fs::create_dir_all(&nested).unwrap();
    fs::write(root.join("package.json"), "{}\n").unwrap();
    fs::write(root.join(".gitignore"), "*.gen.mjs\n").unwrap();
    // Place files past depth 3 (outside the shallow manifest walk's listings) so
    // ignored-file removal leaves `base.is_fresh()` true and exercises the unchanged-base branch.
    fs::write(deep.join("a.mjs"), "export const aVal = 1;\n").unwrap();
    fs::write(deep.join("b.mjs"), "export const bVal = 2;\n").unwrap();
    fs::write(deep.join("ign_1.gen.mjs"), "export const ign1 = 1;\n").unwrap();
    fs::write(deep.join("ign_2.gen.mjs"), "export const ign2 = 2;\n").unwrap();
    fs::write(nested.join("package.json"), "{}\n").unwrap();
    fs::write(nested.join("inner.mjs"), "export const inner = 1;\n").unwrap();

    let root = root.canonicalize().unwrap();
    let nested = nested.canonicalize().unwrap();
    let (_dir, cache) = no_cache();

    // Whole-root path (`reconcile_over_meta`):
    let g1 = cache.graph(&root, &[]).unwrap();
    assert!(g1.has_dir_snapshot());
    assert!(g1.node("a/b/c/d/a.mjs").is_some());
    assert!(g1.node("a/b/c/d/b.mjs").is_some());

    // 1. Removing an ignored eligible file triggers 1 full walk, retains `base`, and adopts the
    //    fresh snapshot so subsequent warm calls do 0 full walks.
    fs::remove_file(root.join("a/b/c/d/ign_1.gen.mjs")).unwrap();
    let fw0 = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let g_rm = cache.graph(&root, &[]).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw0, 1);
    assert!(std::sync::Arc::ptr_eq(&g1.graph, &g_rm.graph));
    for _ in 0..2 {
        let g_warm = cache.graph(&root, &[]).unwrap();
        assert!(std::sync::Arc::ptr_eq(&g1.graph, &g_warm.graph));
    }
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw0, 1, "warm calls after ignored-file removal must not repeat full walks");

    // 2. An ignored eligible file growing past MAX_FILE_BYTES triggers 1 full walk and adopts the
    //    fresh snapshot so following warm calls do 0 full walks.
    fs::write(root.join("a/b/c/d/ign_2.gen.mjs"), format!("export const bigIgn = 1;\n// {}\n", "x".repeat(mixdog_graph::MAX_FILE_BYTES as usize + 64)))
        .unwrap();
    let fw1 = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let g_grow = cache.graph(&root, &[]).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw1, 1);
    assert!(std::sync::Arc::ptr_eq(&g1.graph, &g_grow.graph));
    let g_grow_warm = cache.graph(&root, &[]).unwrap();
    assert!(std::sync::Arc::ptr_eq(&g1.graph, &g_grow_warm.graph));
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw1, 1, "warm calls after ignored file exceeds MAX_FILE_BYTES must not repeat full walks");

    // 3. A comment-only `.gitignore` edit triggers 1 full walk, retains `base`, and adopts the
    //    fresh snapshot so following warm calls do 0 full walks.
    fs::write(root.join(".gitignore"), "*.gen.mjs\n# comment-only edit\n").unwrap();
    let fw2 = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let g_gi = cache.graph(&root, &[]).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw2, 1);
    assert!(std::sync::Arc::ptr_eq(&g1.graph, &g_gi.graph));
    for _ in 0..2 {
        let g_warm = cache.graph(&root, &[]).unwrap();
        assert!(std::sync::Arc::ptr_eq(&g1.graph, &g_warm.graph));
    }
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw2, 1, "warm calls after comment-only .gitignore edit must not repeat full walks");

    // 4. After adopting the fresh snapshot, a changed, added, or removed indexed file is still seen.
    fs::write(root.join("a/b/c/d/a.mjs"), "export const aValUpdated = 99;\n").unwrap();
    let fw3 = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let g_edit = cache.graph(&root, &[]).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw3, 0, "in-place edit uses fast verify");
    assert!(g_edit.node("a/b/c/d/a.mjs").unwrap().symbols.iter().any(|s| s.name == "aValUpdated"));

    fs::write(root.join("a/b/c/d/c.mjs"), "export const cVal = 3;\n").unwrap();
    let g_add = cache.graph(&root, &[]).unwrap();
    assert!(g_add.node("a/b/c/d/c.mjs").is_some(), "added indexed file must be seen");

    fs::remove_file(root.join("a/b/c/d/b.mjs")).unwrap();
    let g_del = cache.graph(&root, &[]).unwrap();
    assert!(g_del.node("a/b/c/d/b.mjs").is_none(), "removed indexed file must be seen");

    // Scoped path (`reconcile_scoped`, excluding `nested`):
    fs::write(root.join("a/b/c/d/scoped_ign.gen.mjs"), "export const scIgn = 1;\n").unwrap();
    let gs1 = cache.graph(&root, std::slice::from_ref(&nested)).unwrap();
    assert!(gs1.has_dir_snapshot());
    assert!(gs1.node("nested_pkg/inner.mjs").is_none());

    fs::remove_file(root.join("a/b/c/d/scoped_ign.gen.mjs")).unwrap();
    let fw_s0 = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let gs_rm = cache.graph(&root, std::slice::from_ref(&nested)).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw_s0, 1);
    assert!(std::sync::Arc::ptr_eq(&gs1.graph, &gs_rm.graph));
    let gs_rm_warm = cache.graph(&root, std::slice::from_ref(&nested)).unwrap();
    assert!(std::sync::Arc::ptr_eq(&gs1.graph, &gs_rm_warm.graph));
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw_s0, 1, "scoped warm calls after ignored-file removal must not repeat full walks");

    fs::write(root.join(".gitignore"), "*.gen.mjs\n# scoped comment edit\n").unwrap();
    let fw_s1 = super::graph::FULL_WALKS.with(std::cell::Cell::get);
    let gs_gi = cache.graph(&root, std::slice::from_ref(&nested)).unwrap();
    assert_eq!(super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw_s1, 1);
    assert!(std::sync::Arc::ptr_eq(&gs1.graph, &gs_gi.graph));
    let gs_gi_warm = cache.graph(&root, std::slice::from_ref(&nested)).unwrap();
    assert!(std::sync::Arc::ptr_eq(&gs1.graph, &gs_gi_warm.graph));
    assert_eq!(
        super::graph::FULL_WALKS.with(std::cell::Cell::get) - fw_s1,
        1,
        "scoped warm calls after comment-only .gitignore edit must not repeat full walks"
    );

    fs::write(root.join("a/b/c/d/c.mjs"), "export const cValUpdated = 4;\n").unwrap();
    let gs_edit = cache.graph(&root, std::slice::from_ref(&nested)).unwrap();
    assert!(gs_edit.node("a/b/c/d/c.mjs").unwrap().symbols.iter().any(|s| s.name == "cValUpdated"));
}

#[test]
fn cooperative_cancel_aborts_engine_and_cache_promptly_without_corrupting_cache() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use mixdog_graph_host::wire;
    use mixdog_graph_host::worker::{Handler, Rejection};

    let (_tmp, root) = project_with_sentinel();
    let dir = tempfile::tempdir().unwrap();
    let worker = Arc::new(super::engine::Worker(engine_in(&dir)));
    let overview_args = super::guard_args(serde_json::json!({ "mode": "overview" })).unwrap();

    // 1. Pre-cancelled query and prewarm exit immediately without building.
    let pre_cancelled = AtomicBool::new(true);
    let err = worker.0.query_cancellable(&root, &overview_args, Vec::new(), Vec::new(), &pre_cancelled).unwrap_err();
    assert!(err.contains(super::cache::CANCELLED_ERR), "{err}");
    assert!(!worker.0.prewarm_cancellable(&root, &pre_cancelled));
    assert_eq!(worker.0.cache().builds(), 0);

    // 2. A cancelled single-flight waiter wakes and aborts via `on_cancel` while the root lock is still held.
    let turn = worker.0.cache().hold_root(&root);
    let guard = turn.lock().unwrap();
    let (waiter_tx, waiter_rx) = std::sync::mpsc::channel();
    let waiter_cancel = Arc::new(AtomicBool::new(false));
    let leader_handle = {
        let (worker, root, args) = (worker.clone(), root.clone(), overview_args.clone());
        std::thread::spawn(move || {
            Handler::query_cancellable(
                worker.as_ref(),
                wire::Query { session_cwd: root, args, registered: Vec::new(), selected: Vec::new() },
                &Arc::new(AtomicBool::new(false)),
            )
        })
    };
    worker.0.cache().wait_root_flight(&root, 0);

    let waiter_handle = {
        let (worker, root, args, cancel) = (worker.clone(), root.clone(), overview_args.clone(), waiter_cancel.clone());
        std::thread::spawn(move || {
            let res =
                Handler::query_cancellable(worker.as_ref(), wire::Query { session_cwd: root, args, registered: Vec::new(), selected: Vec::new() }, &cancel);
            let _ = waiter_tx.send(res);
        })
    };
    worker.0.cache().wait_root_flight(&root, 1);

    waiter_cancel.store(true, Ordering::Release);
    Handler::on_cancel(worker.as_ref(), 1);
    let waiter_res = waiter_rx.recv_timeout(Duration::from_secs(5)).expect("cancelled waiter must wake promptly while leader is still blocked");
    assert!(matches!(waiter_res, Err(Rejection::Failed(_))), "{waiter_res:?}");

    drop(guard);
    assert!(leader_handle.join().unwrap().is_ok());
    waiter_handle.join().unwrap();

    // 3. A cancelled leader releases the root lock cleanly without corrupting the cache for subsequent queries.
    let a_path = root.join("src/a.mjs");
    fs::write(&a_path, "export const a = 1;\nexport function after_cancel_ok() { return a; }\n").unwrap();
    tell(worker.0.cache(), &a_path);

    let turn2 = worker.0.cache().hold_root(&root);
    let guard2 = turn2.lock().unwrap();
    let leader_cancel = Arc::new(AtomicBool::new(false));
    let cancelled_leader = {
        let (worker, root, cancel) = (worker.clone(), root.clone(), leader_cancel.clone());
        std::thread::spawn(move || worker.0.cache().graph_with_cancel(&root, &[], Some(&cancel)))
    };
    worker.0.cache().wait_root_flight(&root, 0);
    leader_cancel.store(true, Ordering::Release);
    drop(guard2);

    let err = match cancelled_leader.join().unwrap() {
        Err(err) => err,
        Ok(_) => panic!("expected cancellation error"),
    };
    assert!(err.contains(super::cache::CANCELLED_ERR), "{err}");

    let find_args = super::guard_args(serde_json::json!({ "mode": "definition", "symbols": "after_cancel_ok" })).unwrap();
    let rendered = worker.0.query(&root, &find_args, Vec::new(), Vec::new()).unwrap();
    assert!(rendered.text.contains("after_cancel_ok"), "{}", rendered.text);
}

/// A crate whose methods live in `impl Type`, `impl Trait for Type` and `impl` blocks in files other than the type's,
/// one through a `use`, one through the type's path.
fn rust_impl_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("crate");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::write(root.join("src/lib.rs"), "pub mod caller;\npub mod run;\npub mod run_more;\npub mod run_ops;\npub mod store;\npub mod user;\n").unwrap();
    fs::write(
        root.join("src/store.rs"),
        "pub struct Store;\npub struct ReadPool;\nimpl Store {\n    pub fn put(&self) -> u32 { 1 }\n    pub fn put_with(&self) -> u32 { self.put() }\n}\nimpl ReadPool {\n    pub fn close(&self) {}\n}\nimpl std::fmt::Debug for Store {\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { let _ = f; Ok(()) }\n}\n",
    )
    .unwrap();
    fs::write(root.join("src/run.rs"), "pub struct Run<'a>(&'a str);\n").unwrap();
    fs::write(
        root.join("src/run_ops.rs"),
        "use crate::run::Run;\nimpl Run<'_> {\n    pub fn push(&mut self) -> u32 { helper() }\n}\nfn helper() -> u32 { 0 }\n",
    )
    .unwrap();
    // No `use`: the `impl` names the type by its path alone.
    fs::write(root.join("src/run_more.rs"), "impl crate::run::Run<'_> {\n    pub fn pop(&mut self) -> u32 { 0 }\n}\n").unwrap();
    fs::write(root.join("src/user.rs"), "use crate::store::Store;\npub fn use_store(s: &Store) -> u32 {\n    s.put_with()\n}\n").unwrap();
    // Imports the type's file, never the files of the `impl` blocks that declare `push` and `pop`.
    fs::write(
        root.join("src/caller.rs"),
        "use crate::run::Run;\npub fn drive(r: &mut Run<'_>) -> u32 {\n    r.push()\n}\npub fn drain(r: &mut Run<'_>) -> u32 {\n    r.pop()\n}\n",
    )
    .unwrap();
    let root = root.canonicalize().unwrap();
    (tmp, root)
}

#[test]
fn owner_qualified_names_find_rust_impl_methods_in_every_symbol_mode() {
    let (_tmp, root) = rust_impl_project();

    let put = run_with(serde_json::json!({ "mode": "definition", "symbols": "Store/put" }), &root);
    assert!(put.text.contains("src/store.rs:4") && put.text.contains("path=Store/put"), "{}", put.text);
    let fmt = run_with(serde_json::json!({ "mode": "definition", "symbols": "Store/fmt", "body": false }), &root);
    assert!(fmt.text.contains("src/store.rs:11") && fmt.text.contains("path=Store/fmt"), "a trait impl method: {}", fmt.text);
    // The type is declared in another file than the `impl` holding the method, and the call is narrowed to that file.
    let push = run_with(serde_json::json!({ "mode": "definition", "symbols": "Run/push", "files": ["src/run_ops.rs"] }), &root);
    assert!(push.text.contains("src/run_ops.rs:3") && push.text.contains("path=Run/push"), "{}", push.text);

    let refs = run_with(serde_json::json!({ "mode": "references", "symbols": "Store/put" }), &root);
    assert!(refs.text.contains("src/store.rs:4") && refs.text.contains("path=Store/put"), "{}", refs.text);
    assert!(refs.text.contains("# usages of the name 'put'") && refs.text.contains("src/store.rs:5:"), "{}", refs.text);

    let callers = run_with(serde_json::json!({ "mode": "callers", "symbols": "Store/put_with" }), &root);
    assert!(callers.text.contains("src/user.rs:3:"), "{}", callers.text);
    let transitive = run_with(serde_json::json!({ "mode": "callers", "symbols": "Store/put", "depth": 2 }), &root);
    assert!(transitive.text.contains("Store/put_with\tsrc/store.rs:5") && transitive.text.contains("use_store\tsrc/user.rs:3"), "{}", transitive.text);

    let callees = run_with(serde_json::json!({ "mode": "callees", "symbols": "Store/put_with" }), &root);
    assert!(callees.text.starts_with("# callees of Store/put_with in src/store.rs\n") && callees.text.contains("put\tL5:"), "{}", callees.text);
    let push_callees = run_with(serde_json::json!({ "mode": "callees", "symbols": "Run/push" }), &root);
    assert!(push_callees.text.contains("helper\tL3:"), "{}", push_callees.text);
}

#[test]
fn owner_qualified_names_find_typescript_class_methods_in_usage_modes() {
    let (_tmp, root) = project_with_sentinel();
    fs::write(root.join("src/store.ts"), "export class Store {\n  put(): number { return 1; }\n  putWith(): number { return this.put(); }\n}\n").unwrap();
    fs::write(root.join("src/user.ts"), "import { Store } from './store';\nexport function useStore(s: Store): number {\n  return s.putWith();\n}\n").unwrap();

    let found = run_with(serde_json::json!({ "mode": "definition", "symbols": "Store/putWith", "body": false }), &root);
    assert!(found.text.contains("src/store.ts:3") && found.text.contains("path=Store/putWith"), "{}", found.text);
    let refs = run_with(serde_json::json!({ "mode": "references", "symbols": "Store/put" }), &root);
    assert!(refs.text.contains("src/store.ts:3:"), "{}", refs.text);
    let callers = run_with(serde_json::json!({ "mode": "callers", "symbols": "Store/putWith" }), &root);
    assert!(callers.text.contains("src/user.ts:3:"), "{}", callers.text);
    let callees = run_with(serde_json::json!({ "mode": "callees", "symbols": "Store/putWith" }), &root);
    assert!(callees.text.contains("put\tL3:"), "{}", callees.text);
}

#[test]
fn callers_of_a_split_file_impl_method_come_through_its_type() {
    let (_tmp, root) = rust_impl_project();
    let callers = run_with(serde_json::json!({ "mode": "callers", "symbols": "Run/push" }), &root);
    assert!(callers.text.contains("src/caller.rs:3:") && callers.text.contains("caller=drive"), "{}", callers.text);
}

/// `impl` blocks of a type from another module, beside a local type of the same last name, one with its path spaced and
/// one through a raw identifier; methods of a type local to a function body, beside a nested function; and two types
/// whose methods share a name, one of them implemented also through its own path.
fn rust_owner_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("crate");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"owners\"\n").unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub mod a;\npub mod both;\npub mod host;\npub mod pool;\npub mod raw;\npub mod spaced;\npub mod r#type {\n    pub struct Raw;\n}\n",
    )
    .unwrap();
    fs::write(root.join("src/a.rs"), "pub struct B;\n").unwrap();
    fs::write(
        root.join("src/both.rs"),
        "mod local {\n    pub struct B;\n}\nimpl crate::a::B {\n    pub fn method(&self) {}\n}\nmod inner {\n    impl crate::a::B {\n        pub fn close(&self) {}\n    }\n}\n",
    )
    .unwrap();
    fs::write(root.join("src/spaced.rs"), "mod local {\n    pub struct B;\n    impl crate::a:: B {\n        pub fn spaced(&self) {}\n    }\n}\n").unwrap();
    fs::write(root.join("src/raw.rs"), "impl crate::r#type::Raw {\n    pub fn raw(&self) {}\n}\n").unwrap();
    fs::write(
        root.join("src/host.rs"),
        "pub fn start() -> u32 {\n    struct Early;\n    impl Early {\n        fn emit(&self) -> u32 { 1 }\n    }\n    fn unused() -> u32 { deep() }\n    Early.emit() + shallow()\n}\nfn deep() -> u32 { 0 }\nfn shallow() -> u32 { 0 }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/pool.rs"),
        "pub struct Shelf;\npub struct Pool;\nimpl Pool {\n    pub fn close(&self) { disconnect() }\n}\nimpl Shelf {\n    pub fn close(&self) { flush() }\n}\nfn disconnect() {}\nfn flush() {}\nimpl crate::pool::Shelf {\n    pub fn drain(&self) { purge() }\n}\nfn purge() {}\n",
    )
    .unwrap();
    let root = root.canonicalize().unwrap();
    (tmp, root)
}

#[test]
fn an_impl_owner_never_claims_a_local_type_and_keeps_the_lexical_path() {
    let (_tmp, root) = rust_owner_project();
    let local = run_with(serde_json::json!({ "mode": "definition", "symbols": "local/B/method" }), &root);
    assert!(local.text.starts_with("(no symbol matches in cwd="), "`method` belongs to `a::B`, not `local::B`: {}", local.text);
    let owned = run_with(serde_json::json!({ "mode": "definition", "symbols": "B/method", "body": false }), &root);
    assert!(owned.text.contains("src/both.rs:5") && owned.text.contains("path=B/method"), "the path of `a::B` in `a.rs`: {}", owned.text);
    let lexical = run_with(serde_json::json!({ "mode": "definition", "symbols": "inner/close", "body": false }), &root);
    assert!(lexical.text.contains("src/both.rs:9") && lexical.text.contains("path=inner/close"), "{}", lexical.text);
}

#[test]
fn callees_of_a_type_are_the_calls_of_its_own_methods() {
    let (_tmp, root) = rust_owner_project();
    for symbol in ["Shelf", "/Shelf"] {
        let callees = run_with(serde_json::json!({ "mode": "callees", "symbols": symbol }), &root);
        assert!(callees.text.contains("flush\tL7:"), "{symbol}: the out-of-line `impl Shelf`: {}", callees.text);
        assert!(callees.text.contains("purge\tL12:"), "{symbol}: the `impl` naming the type by its path: {}", callees.text);
        assert!(!callees.text.contains("disconnect"), "{symbol}: `Pool::close` shares only the name: {}", callees.text);
    }
}

#[test]
fn callees_of_a_function_are_its_own_calls_not_those_of_functions_it_declares() {
    let (_tmp, root) = rust_owner_project();
    let callees = run_with(serde_json::json!({ "mode": "callees", "symbols": "start" }), &root);
    assert!(callees.text.contains("shallow\tL7:") && callees.text.contains("emit\tL7:"), "{}", callees.text);
    assert!(!callees.text.contains("deep"), "`unused` is never called: {}", callees.text);
}

/// A call's encloser is resolved only among the declarations its caller name matches, and a type's members are told at
/// one lookup per declaration and owner: 4 checks for a function's own calls, at most 2 per declaration plus its calls
/// for a type, where weighing every declaration for every call, or every member for every declaration, is a million.
#[test]
fn callees_weigh_only_declarations_named_by_the_caller() {
    use std::sync::atomic::Ordering;
    let checked = |root: &Path, symbol: &str| {
        let before = super::refs::CONTAINMENT_CHECKS.load(Ordering::Relaxed);
        let callees = run_with(serde_json::json!({ "mode": "callees", "symbols": symbol }), root);
        assert!(callees.text.contains("helper\tL"), "{symbol}: {}", callees.text);
        super::refs::CONTAINMENT_CHECKS.load(Ordering::Relaxed) - before
    };
    let tmp = tempfile::tempdir().unwrap();
    let js = tmp.path().join("js");
    fs::create_dir_all(js.join("src")).unwrap();
    fs::write(js.join("package.json"), "{}").unwrap();
    let mut source: String = (0..500).map(|i| format!("function f{i}() {{\n  helper();\n  helper();\n  helper();\n  helper();\n}}\n")).collect();
    source.push_str("class Shelf {\n  put() {\n    helper();\n  }\n  take() {\n    helper();\n  }\n}\nfunction helper() {}\n");
    fs::write(js.join("src/big.mjs"), source).unwrap();
    let js = js.canonicalize().unwrap();
    let checks = checked(&js, "f7");
    assert!(checks <= 4, "f7: {checks} checks");
    let checks = checked(&js, "Shelf");
    assert!(checks <= 2 * 504 + 2, "Shelf: {checks} checks");

    let rust = tmp.path().join("rust");
    fs::create_dir_all(rust.join("src")).unwrap();
    fs::write(rust.join("Cargo.toml"), "[package]\nname = \"big\"\n").unwrap();
    let mut source = String::from("pub struct Big;\nimpl Big {\n    pub fn m0(&self) { helper() }\n");
    source.extend((1..300).map(|i| format!("    pub fn m{i}(&self) {{}}\n")));
    source.push_str("}\n");
    source.extend((0..3000).map(|i| format!("pub fn u{i}() {{}}\n")));
    source.push_str("fn helper() {}\n");
    fs::write(rust.join("src/lib.rs"), source).unwrap();
    let rust = rust.canonicalize().unwrap();
    let checks = checked(&rust, "Big");
    assert!(checks <= 2 * 3310 + 1, "Big: {checks} checks");
}
