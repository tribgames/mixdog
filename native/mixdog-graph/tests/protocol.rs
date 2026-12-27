use std::fs;
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn fixture() -> std::path::PathBuf {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("mixdog-graph-{nonce}"));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/main.ts"), "import { answer } from './dep.js';\nexport function main() { return answer(); }\n").unwrap();
    fs::write(root.join("src/dep.ts"), "export function answer() { return 42; }\n").unwrap();
    fs::create_dir_all(root.join("java/com/acme")).unwrap();
    fs::write(root.join("java/com/acme/User.java"), "package com.acme;\npublic class User { public void save() {} }\n").unwrap();
    fs::write(root.join("java/com/acme/Use.java"), "package com.acme;\nimport com.acme.User;\npublic class Use { User user; }\n").unwrap();
    fs::write(root.join("ignored.txt"), "answer\n").unwrap();
    root
}

#[test]
fn outline_mode_dumps_items_and_members() {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("mixdog-graph-outline-{nonce}"));
    fs::create_dir_all(&root).unwrap();
    let source = "import { x } from './x.js';\nexport class Store {\n  read() {}\n}\n";
    fs::write(root.join("a.ts"), source).unwrap();

    let lines = run(&root, &["--outline", "--files", "a.ts"], None);
    assert_eq!(lines.len(), 2, "one file line plus the summary");
    let file = &lines[0];
    assert_eq!(file["file"], "a.ts");
    assert_eq!(file["lang"], "typescript");
    let items = file["items"].as_array().unwrap();
    let import = items.iter().find(|item| item["isImport"] == true).expect("import item");
    assert_eq!(import["symbolType"], "module");
    assert_eq!(import["name"], "'./x.js'");
    let class = items.iter().find(|item| item["symbolType"] == "class").expect("class item");
    assert_eq!(class["name"], "Store");
    assert_eq!(class["isExported"], true);
    assert_eq!(class["range"]["start"]["line"], 1);
    assert_eq!(class["range"]["start"]["column"], 7);
    assert_eq!(class["range"]["byteOffset"][0], 35);
    let member = &class["members"][0];
    assert_eq!(member["symbolType"], "method");
    assert_eq!(member["name"], "read");
    assert_eq!(member["isPublic"], true);
    assert_eq!(member["range"]["start"]["line"], 2);
    assert_eq!(member["range"]["start"]["column"], 2);
    assert_eq!(member["range"]["end"]["line"], 2);
    let from = member["range"]["byteOffset"][0].as_u64().unwrap() as usize;
    let to = member["range"]["byteOffset"][1].as_u64().unwrap() as usize;
    assert_eq!(&source[from..to], "read() {}");
    assert_eq!(lines[1]["summary"]["files"], 1);
    assert_eq!(lines[1]["summary"]["errors"].as_array().unwrap().len(), 0);

    fs::remove_dir_all(&root).unwrap();
}

fn run(root: &std::path::Path, args: &[&str], stdin: Option<&str>) -> Vec<serde_json::Value> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mixdog-graph"));
    command.arg(root).args(args).stdout(Stdio::piped());
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn().unwrap();
    if let Some(input) = stdin {
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn walk_links_imports_and_keeps_the_v2_symbol_shape() {
    let root = fixture();

    let walk = run(&root, &[], None);
    let main = walk.iter().find(|v| v["rel"] == "src/main.ts").unwrap();
    let dep = walk.iter().find(|v| v["rel"] == "src/dep.ts").unwrap();
    assert_eq!(main["resolvedImports"], serde_json::json!(["src/dep.ts"]));
    assert_eq!(dep["importedBy"], serde_json::json!(["src/main.ts"]));

    let symbols = main["symbols"].as_array().unwrap();
    assert!(symbols.iter().any(|s| s["name"] == "main"));
    for symbol in symbols {
        let object = symbol.as_object().unwrap();
        let keys = object.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>();
        let required: std::collections::BTreeSet<&str> = ["endCol", "endLine", "kind", "name", "startCol", "startLine"].into_iter().collect();
        assert!(required.is_subset(&keys), "{symbol}");
        let optional: std::collections::BTreeSet<&str> = ["exported", "sig", "parent", "owner"].into_iter().collect();
        assert!(keys.difference(&required).all(|key| optional.contains(key)), "unknown symbol field: {symbol}");
        assert!(symbol["name"].is_string() && symbol["kind"].is_string());
        for field in ["endLine", "startLine", "startCol", "endCol"] {
            assert!(symbol[field].as_u64().is_some(), "{field}: {symbol}");
        }
        assert!(symbol["endLine"].as_u64().unwrap() >= symbol["startLine"].as_u64().unwrap());
        if let Some(exported) = symbol.get("exported") {
            assert_eq!(exported, true, "exported is omitted when false: {symbol}");
        }
        for field in ["sig", "parent", "owner"] {
            if let Some(value) = symbol.get(field) {
                assert!(value.as_str().is_some_and(|text| !text.is_empty()), "{field} is omitted when empty: {symbol}");
            }
        }
    }

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reused_jsonl_dependency_is_linked_to_its_importer() {
    let root = fixture();

    let reused = serde_json::json!({
        "rel": "src/dep.ts",
        "lang": "typescript",
        "rawImports": []
    });
    let files = run(&root, &["--files", "src/main.ts"], Some(&format!("{reused}\n")));
    assert_eq!(files.len(), 2);
    assert_eq!(files.iter().find(|v| v["rel"] == "src/main.ts").unwrap()["resolvedImports"], serde_json::json!(["src/dep.ts"]));
    assert_eq!(files.iter().find(|v| v["rel"] == "src/dep.ts").unwrap()["importedBy"], serde_json::json!(["src/main.ts"]));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reused_jsonl_importer_is_linked_to_its_dependency() {
    let root = fixture();

    let reused_importer = serde_json::json!({
        "rel": "src/main.ts",
        "lang": "typescript",
        "rawImports": ["./dep.js"]
    });
    let reused_links = run(&root, &["--files", "src/dep.ts"], Some(&format!("{reused_importer}\n")));
    assert_eq!(reused_links.iter().find(|v| v["rel"] == "src/main.ts").unwrap()["resolvedImports"], serde_json::json!(["src/dep.ts"]));
    assert_eq!(reused_links.iter().find(|v| v["rel"] == "src/dep.ts").unwrap()["importedBy"], serde_json::json!(["src/main.ts"]));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_python_tsconfig_and_hash_imports_resolve() {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("mixdog-graph-holes-{nonce}"));
    fs::create_dir_all(root.join("src/pkg")).unwrap();
    fs::create_dir_all(root.join("src/nested")).unwrap();
    fs::create_dir_all(root.join("apps/web")).unwrap();

    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    fs::write(root.join("src/lib.rs"), "mod helper;\nuse crate::helper;\nuse crate::{helper as h, nested};\n").unwrap();
    fs::write(root.join("src/helper.rs"), "pub fn go() {}\n").unwrap();
    fs::write(root.join("src/nested/mod.rs"), "pub fn n() {}\n").unwrap();
    fs::write(root.join("src/nested/child.rs"), "use super::n;\n").unwrap();

    fs::write(root.join("src/pkg/__init__.py"), "x = 1\n").unwrap();
    fs::write(root.join("src/pkg/mod.py"), "from pkg import x\n").unwrap();
    fs::write(root.join("app.py"), "import pkg.mod\n").unwrap();

    fs::write(root.join("tsconfig.base.json"), r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@/*": ["src/*"] } } }"#).unwrap();
    fs::write(root.join("apps/web/tsconfig.json"), r#"{ "extends": "../../tsconfig.base.json" }"#).unwrap();
    fs::write(root.join("src/util.ts"), "export const n = 1;\n").unwrap();
    fs::write(root.join("apps/web/app.ts"), "import { n } from '@/util';\n").unwrap();

    fs::write(root.join("package.json"), r##"{"name":"demo","imports":{"#lib/*":"./src/*"}}"##).unwrap();
    fs::write(root.join("src/hash.ts"), "import { n } from '#lib/util';\n").unwrap();

    fs::write(root.join("src/types.pyi"), "def typed() -> int: ...\n").unwrap();
    fs::write(root.join("src/box.hh"), "struct Box;\n").unwrap();

    let walk = run(&root, &[], None);
    let find = |rel: &str| walk.iter().find(|v| v["rel"] == rel).unwrap_or_else(|| panic!("missing {rel} in {walk:?}"));

    let lib_imports = find("src/lib.rs")["resolvedImports"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>();
    assert!(lib_imports.contains(&"src/helper.rs"), "{lib_imports:?}");
    assert!(lib_imports.contains(&"src/nested/mod.rs"), "{lib_imports:?}");
    assert_eq!(find("app.py")["resolvedImports"], serde_json::json!(["src/pkg/mod.py"]));
    assert_eq!(find("apps/web/app.ts")["resolvedImports"], serde_json::json!(["src/util.ts"]));
    assert_eq!(find("src/hash.ts")["resolvedImports"], serde_json::json!(["src/util.ts"]));
    assert!(walk.iter().any(|v| v["rel"] == "src/types.pyi"));
    assert!(walk.iter().any(|v| v["rel"] == "src/box.hh"));

    fs::remove_dir_all(root).unwrap();
}

fn spawn_serve_search(
    root: &std::path::Path,
    envs: &[(&str, &str)],
) -> (std::process::Child, std::io::BufReader<std::process::ChildStdout>, std::process::ChildStdin) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mixdog-graph"))
        .arg(root)
        .arg("--serve-search")
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    let stdin = child.stdin.take().unwrap();
    (child, stdout, stdin)
}

fn read_ready<R: BufRead>(stdout: &mut R) {
    let mut ready = String::new();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(ready.trim()).unwrap()["ready"], true);
}

#[test]
fn a_panicking_handler_is_isolated_and_the_server_keeps_serving() {
    let root = fixture();
    let (mut child, mut stdout, mut stdin) = spawn_serve_search(&root, &[("MIXDOG_SEARCH_PANIC_PROBE_ID", "41")]);
    read_ready(&mut stdout);

    let search = |id: u64| {
        serde_json::json!({
            "id": id,
            "cwd": root,
            "args": [
                "--color", "never", "--hidden", "--no-heading", "-H",
                "--line-number", "-e", "answer", "--", "."
            ],
            "offset": 0,
            "limit": 20
        })
    };
    writeln!(stdin, "{}", search(41)).unwrap();
    stdin.flush().unwrap();
    let panicked = read_search_response(&mut stdout, 41);
    assert!(panicked["unsupported"].as_str().is_some_and(|reason| reason.contains("panicked; request isolated")), "{panicked}");

    // The next request proves the process survived with its engine intact,
    // not merely that one error line was written.
    writeln!(stdin, "{}", search(42)).unwrap();
    stdin.flush().unwrap();
    let served = read_search_response(&mut stdout, 42);
    assert!(served.get("unsupported").is_none(), "{served}");
    assert!(served.get("error").is_none(), "{served}");
    assert!(served["lines"].as_array().is_some_and(|lines| !lines.is_empty()), "{served}");
    assert!(child.try_wait().unwrap().is_none(), "search server exited on a handler panic");

    drop(stdin);
    assert!(child.wait().unwrap().success());
    fs::remove_dir_all(root).unwrap();
}

fn read_search_message<R: BufRead>(stdout: &mut R) -> serde_json::Value {
    loop {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let response: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        if response["event"] != "invalidate" {
            return response;
        }
    }
}

fn read_search_response<R: BufRead>(stdout: &mut R, id: u64) -> serde_json::Value {
    let response = read_search_message(stdout);
    assert_eq!(response["id"], id, "{response}");
    response
}

#[test]
fn one_search_server_answers_every_kind_of_request() {
    let root = fixture();
    let write = |rel: &str, text: &str| fs::write(root.join(rel), text).unwrap();
    for index in 0..8 {
        write(&format!("src/hit-{index}.ts"), "export const needle = true;\nexport const other = false;\n");
    }
    write("src/filter-hit.rs", "const needle: bool = true;\n");
    write("src/filter-hit.ts", "export const needle = true;\n");
    write("src/engine.ts", "first needle value\nsecond needle value\nmulti start\nmulti end\n");
    write("src/engine.rs", "needle rust\n");
    write("src/engine-target.ts", "export const needle = true;\n");
    write("src/other.ts", "export const other = true;\n");
    write("src/parallel-runtime.rs", "fn main() {}\n");
    write("src/search-native-client.rs", "fn main() {}\n");
    write("src/search-only.rs", "fn main() {}\n");
    fs::create_dir_all(root.join("src/nested")).unwrap();
    let file = root.join("src/metadata.txt");
    let directory = root.join("src/nested-metadata");
    fs::write(&file, "metadata\n").unwrap();
    fs::create_dir_all(&directory).unwrap();
    for (name, seconds) in [("src/old.rank", 10), ("src/new.rank", 20)] {
        write(name, "rank\n");
        let time = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        fs::OpenOptions::new().write(true).open(root.join(name)).unwrap().set_times(fs::FileTimes::new().set_modified(time)).unwrap();
    }

    let (mut child, mut stdout, mut stdin) = spawn_serve_search(&root, &[]);
    read_ready(&mut stdout);
    let mut id = 0u64;
    let mut ask = |mut request: serde_json::Value| {
        id += 1;
        request["id"] = id.into();
        request["cwd"] = serde_json::json!(root);
        writeln!(stdin, "{request}").unwrap();
        read_search_response(&mut stdout, id)
    };
    let grep = |extra: &[&str], pattern: &str, path: &str, limit: u64| {
        let mut args = vec!["--color", "never", "--hidden", "--no-heading", "-H", "--line-number"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["-e", pattern, "--", path]);
        serde_json::json!({ "args": args, "offset": 0, "limit": limit })
    };
    let lines = |response: &serde_json::Value| -> Vec<String> {
        let lines = response["lines"].as_array().unwrap_or_else(|| panic!("no lines in {response}"));
        lines.iter().map(|line| line.as_str().unwrap().replace('\\', "/")).collect()
    };

    let ranked = ask(serde_json::json!({ "args": ["--files", "--glob", "*.rank", "."], "offset": 0, "limit": 2, "mtimeTopK": true }));
    assert_eq!(ranked["complete"], true, "mtime top k: {ranked}");
    assert_eq!(ranked["totalSeen"], 2, "mtime top k: {ranked}");
    let found = lines(&ranked);
    assert!(found[0].ends_with("new.rank") && found[1].ends_with("old.rank"), "mtime top k is globally ordered: {ranked}");

    let limited = ask(grep(&[], "needle", ".", 3));
    let found = lines(&limited);
    assert_eq!(found.len(), 3, "limited grep: {limited}");
    assert!(found.iter().all(|line| line.contains("needle")), "limited grep: {limited}");
    assert_eq!(limited["complete"], false, "limited grep: {limited}");
    assert!(limited["totalSeen"].as_u64().unwrap() >= 3, "limited grep: {limited}");

    let unlimited = ask(grep(&[], "needle", ".", 0));
    let found = lines(&unlimited);
    assert!(found.len() >= 6 && found.iter().all(|line| line.contains("needle")), "unlimited grep: {unlimited}");
    let second = ask(grep(&[], "other", ".", 2));
    let found = lines(&second);
    assert!(found.len() == 2 && found.iter().all(|line| line.contains("other")), "another pattern over the same files: {second}");

    let globbed = ask(grep(&["--glob", "*.ts"], "needle", ".", 20));
    let found = lines(&globbed);
    assert!(!found.is_empty(), "request glob: {globbed}");
    assert!(found.iter().all(|line| line.contains(".ts:") && !line.contains("filter-hit.rs")), "request glob: {globbed}");

    let target = root.join("src/dep.ts");
    let exact = ask(grep(&["--glob", "*.ts"], "answer", target.to_str().unwrap(), 20));
    let found = lines(&exact);
    assert!(!found.is_empty() && found.iter().all(|line| line.contains("dep.ts:")), "an exact file takes its parent as glob root: {exact}");

    let mode = |extra: &[&str], pattern: &str| grep(&[&["--max-columns=500", "--max-columns-preview"][..], extra].concat(), pattern, ".", 20);
    let only = ask(mode(&["--only-matching"], "needle"));
    assert!(lines(&only).iter().all(|line| line.ends_with(":needle")), "--only-matching: {only}");
    let count = ask(mode(&["--count"], "needle"));
    assert!(lines(&count).iter().any(|line| line.ends_with("engine.ts:2")), "--count: {count}");
    let typed = ask(mode(&["--type", "typescript"], "needle"));
    assert!(lines(&typed).iter().all(|line| line.contains(".ts:") && !line.contains("engine.rs")), "--type: {typed}");
    let multiline = ask(mode(&["-U", "--multiline-dotall"], "multi start.*multi end"));
    assert!(lines(&multiline).iter().any(|line| line.contains("multi start")), "--multiline-dotall: {multiline}");
    let pcre = ask(mode(&["-P"], "(?<=needle )value"));
    assert!(lines(&pcre).iter().any(|line| line.contains("needle value")), "-P: {pcre}");

    let malformed = ask(grep(&[], "except (", ".", 20));
    assert!(malformed["unsupported"].as_str().is_some_and(|message| message.contains("regex parse error")), "malformed regex: {malformed}");

    let directories = ask(serde_json::json!({ "args": ["--files", "--directories", "--no-ignore", "--", "."], "offset": 0, "limit": 0 }));
    let found = lines(&directories);
    assert!(found.iter().any(|line| line.ends_with("src") || line.ends_with("src/")), "--directories: {directories}");
    assert!(found.iter().any(|line| line.ends_with("src/nested")), "--directories: {directories}");

    let find_files = ask(serde_json::json!({
        "args": ["--files", "--directories", "--no-ignore", "--hidden", "--glob", "!**/.git/**", "--iglob", "*engine*", "."],
        "offset": 0,
        "limit": 0
    }));
    assert!(find_files.get("unsupported").is_none(), "find files glob order: {find_files}");
    let found = lines(&find_files);
    assert!(found.iter().any(|line| line.ends_with("src/engine-target.ts")), "find files glob order: {find_files}");
    assert!(!found.iter().any(|line| line.ends_with("src/other.ts")), "find files glob order: {find_files}");

    let metadata = ask(serde_json::json!({ "listMetadata": [file, directory] }));
    let entries = metadata["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "list metadata: {metadata}");
    assert_eq!(entries[0]["type"], "file", "list metadata: {metadata}");
    assert_eq!(entries[0]["size"], 9, "list metadata: {metadata}");
    assert!(entries[0]["mtimeMs"].as_u64().unwrap() > 0, "list metadata: {metadata}");
    assert!(entries[0]["mode"].as_u64().unwrap() > 0, "list metadata: {metadata}");
    assert_eq!(entries[1]["type"], "dir", "list metadata: {metadata}");

    let has = |response: &serde_json::Value, name: &str| {
        response["matches"].as_array().unwrap().iter().any(|path| path.as_str().is_some_and(|path| path.ends_with(name)))
    };
    let fuzzy = ask(serde_json::json!({ "fuzzy": "parallel.rs", "hidden": true, "includeNoise": false, "exclude": ["!.git/**"], "limit": 3 }));
    assert_eq!(fuzzy["class"], "fuzzy", "fuzzy: {fuzzy}");
    assert!(fuzzy["complete"].as_bool().unwrap(), "fuzzy: {fuzzy}");
    assert!(fuzzy["inventoryMs"].as_f64().unwrap() >= 0.0, "fuzzy: {fuzzy}");
    assert!(fuzzy["rankMs"].as_f64().unwrap() >= 0.0, "fuzzy: {fuzzy}");
    assert!(has(&fuzzy, "parallel-runtime.rs"), "fuzzy: {fuzzy}");
    let fragments = ask(serde_json::json!({ "fuzzy": "search client", "hidden": true, "includeNoise": false, "limit": 5 }));
    assert!(fragments["complete"].as_bool().unwrap(), "every fragment: {fragments}");
    assert!(has(&fragments, "search-native-client.rs"), "every fragment: {fragments}");
    assert!(!has(&fragments, "search-only.rs"), "every fragment: {fragments}");

    drop(stdin);
    let _ = child.wait();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn serve_search_accepts_hundreds_of_parallel_requests() {
    let root = fixture();
    for index in 0..32 {
        fs::write(root.join("src").join(format!("parallel-{index}.ts")), format!("export const needle_{index} = true;\n")).unwrap();
    }
    let (mut child, mut stdout, mut stdin) = spawn_serve_search(&root, &[]);
    read_ready(&mut stdout);

    const REQUESTS: u64 = 256;
    for id in 1..=REQUESTS {
        let pattern = format!("needle_{}", id % 32);
        let request = serde_json::json!({
            "id": id,
            "cwd": root,
            "args": [
                "--color", "never",
                "--hidden",
                "--no-heading",
                "-H",
                "--line-number",
                "-e", pattern,
                "--",
                "."
            ],
            "offset": 0,
            "limit": 1
        });
        writeln!(stdin, "{request}").unwrap();
    }

    let mut ids = std::collections::HashSet::new();
    for _ in 0..REQUESTS {
        let response = read_search_message(&mut stdout);
        ids.insert(response["id"].as_u64().unwrap());
        assert_eq!(response["class"], "interactive");
        assert!(response["queueMs"].as_u64().is_some());
        assert!(response["handlerMs"].as_u64().is_some());
        assert_eq!(response["lines"].as_array().unwrap().len(), 1);
    }
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_eq!(ids.len(), REQUESTS as usize);
    fs::remove_dir_all(root).unwrap();
}

struct ServerWatchdog {
    child: std::sync::Arc<std::sync::Mutex<std::process::Child>>,
    timed_out: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: Option<std::sync::mpsc::Sender<()>>,
    watchdog: Option<std::thread::JoinHandle<()>>,
}

impl ServerWatchdog {
    fn arm(child: std::process::Child) -> Self {
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let timed_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (done, deadline) = std::sync::mpsc::channel::<()>();
        let watchdog = {
            let child = std::sync::Arc::clone(&child);
            let timed_out = std::sync::Arc::clone(&timed_out);
            std::thread::spawn(move || {
                if deadline.recv_timeout(std::time::Duration::from_secs(10)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    timed_out.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = child.lock().unwrap_or_else(|e| e.into_inner()).kill();
                }
            })
        };
        Self { child, timed_out, done: Some(done), watchdog: Some(watchdog) }
    }

    fn timed_out(&self) -> bool {
        self.timed_out.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn await_exit(&self) -> std::process::ExitStatus {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let exited = self.child.lock().unwrap().try_wait().unwrap();
            if let Some(status) = exited {
                return status;
            }
            assert!(std::time::Instant::now() < deadline, "server did not exit within 10s of stdin closing");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for ServerWatchdog {
    fn drop(&mut self) {
        drop(self.done.take());
        if let Some(watchdog) = self.watchdog.take() {
            let _ = watchdog.join();
        }
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn wait_for_invalidation<R: BufRead>(stdout: &mut R, created: &std::path::Path, server: &ServerWatchdog) {
    let normal = |path: &str| {
        let slashed = path.replace('\\', "/").trim_end_matches('/').to_string();
        if cfg!(windows) { slashed.to_lowercase() } else { slashed }
    };
    let created = normal(&created.to_string_lossy());
    loop {
        let mut line = String::new();
        assert!(
            stdout.read_line(&mut line).unwrap() > 0,
            "{}",
            if server.timed_out() { "no invalidate event announced the created file within 10s" } else { "server closed before announcing the change" }
        );
        let message: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(message["event"], "invalidate", "{message}");
        if message["paths"].as_array().unwrap().iter().any(|path| {
            path.as_str().is_some_and(|path| {
                let announced = normal(path);
                created == announced || created.starts_with(&format!("{announced}/"))
            })
        }) {
            return;
        }
    }
}

#[test]
fn serve_search_watcher_invalidates_the_shared_inventory() {
    let root = fixture();
    let (child, mut stdout, mut stdin) = spawn_serve_search(&root, &[]);
    let server = ServerWatchdog::arm(child);
    read_ready(&mut stdout);
    let request = |id: u64| {
        serde_json::json!({
            "id": id,
            "cwd": root,
            "fuzzy": "watcher-created",
            "hidden": true,
            "includeNoise": false,
            "limit": 5
        })
    };
    writeln!(stdin, "{}", request(1)).unwrap();
    let first = read_search_response(&mut stdout, 1);
    assert!(first["matches"].as_array().unwrap().is_empty());

    let created = root.join("src/watcher-created.rs");
    fs::write(&created, "fn watched() {}\n").unwrap();
    wait_for_invalidation(&mut stdout, &created, &server);
    writeln!(stdin, "{}", request(2)).unwrap();
    let second = read_search_response(&mut stdout, 2);
    let found = second["matches"].as_array().unwrap().iter().any(|path| path.as_str().is_some_and(|path| path.ends_with("watcher-created.rs")));
    drop(stdin);
    std::io::Read::read_to_end(&mut stdout, &mut Vec::new()).unwrap();
    let status = server.await_exit();
    assert!(!server.timed_out(), "server did not shut down within 10s of stdin closing");
    assert!(status.success());
    assert!(found, "watcher did not invalidate the native inventory");
    fs::remove_dir_all(root).unwrap();
}

fn fuzzy_load_request(root: &std::path::Path, id: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "cwd": root,
        "fuzzy": "load",
        "hidden": true,
        "includeNoise": false,
        "limit": 8,
        "deadlineMs": 30_000
    })
}

fn load_request(root: &std::path::Path, id: u64) -> serde_json::Value {
    match id % 3 {
        0 => serde_json::json!({
            "id": id,
            "cwd": root,
            "args": [
                "--hidden", "--no-heading", "-H", "--line-number",
                "-e", "needle", "--", "."
            ],
            "offset": 0,
            "limit": 8,
            "deadlineMs": 30_000
        }),
        1 => serde_json::json!({
            "id": id,
            "cwd": root,
            "args": ["--files", "--hidden", "--glob", "*.rs", "."],
            "offset": 0,
            "limit": 8,
            "deadlineMs": 30_000
        }),
        _ => fuzzy_load_request(root, id),
    }
}

struct LoadOutcome {
    classes: std::collections::HashSet<String>,
    queue_ms: Vec<u64>,
    cancel_elapsed: std::time::Duration,
}

fn read_load_responses<R: BufRead>(stdout: &mut R, requests: u64, cancel_id: u64, cancel_started: std::time::Instant) -> LoadOutcome {
    let mut ids = std::collections::HashSet::new();
    let mut classes = std::collections::HashSet::new();
    let mut queue_ms = Vec::new();
    let mut cancel_elapsed = None;
    while ids.len() < requests as usize || cancel_elapsed.is_none() {
        let response = read_search_message(stdout);
        if response["id"] == cancel_id && response["event"] == "cancelled" {
            cancel_elapsed = Some(cancel_started.elapsed());
            continue;
        }
        assert!(response.get("error").is_none(), "{response}");
        assert!(response.get("unsupported").is_none(), "{response}");
        assert_ne!(response["timeout"], true, "{response}");
        assert_ne!(response["partial"], true, "{response}");
        let id = response["id"].as_u64().unwrap();
        assert!((1..=requests).contains(&id), "{response}");
        assert!(ids.insert(id), "duplicate response id {id}");
        classes.insert(response["class"].as_str().unwrap().to_string());
        queue_ms.push(response["queueMs"].as_u64().unwrap());
    }
    LoadOutcome { classes, queue_ms, cancel_elapsed: cancel_elapsed.unwrap() }
}

#[test]
fn serve_search_parallel_load_keeps_one_server_responsive() {
    let root = fixture();
    for index in 0..512 {
        fs::write(root.join("src").join(format!("load-{index:04}.rs")), format!("pub const NEEDLE_{index}: &str = \"needle\";\n")).unwrap();
    }
    let (mut child, mut stdout, mut stdin) = spawn_serve_search(&root, &[]);
    read_ready(&mut stdout);

    const REQUESTS: u64 = 96;
    for id in 1..=REQUESTS {
        writeln!(stdin, "{}", load_request(&root, id)).unwrap();
    }
    let cancel_id = REQUESTS + 1;
    writeln!(stdin, "{}", fuzzy_load_request(&root, cancel_id)).unwrap();
    writeln!(stdin, "{}", serde_json::json!({ "cancel": cancel_id })).unwrap();
    let cancel_started = std::time::Instant::now();
    stdin.flush().unwrap();

    let mut outcome = read_load_responses(&mut stdout, REQUESTS, cancel_id, cancel_started);
    assert_eq!(outcome.classes, ["interactive", "fuzzy", "bulk"].into_iter().map(str::to_string).collect());
    outcome.queue_ms.sort_unstable();
    let p95 = outcome.queue_ms[(outcome.queue_ms.len() * 95 / 100).min(outcome.queue_ms.len() - 1)];
    assert!(p95 < 10_000, "queue p95 too high: {p95}ms");
    assert!(child.try_wait().unwrap().is_none(), "search server exited under load");
    assert!(outcome.cancel_elapsed < std::time::Duration::from_secs(1), "cancel acknowledgement exceeded 1s");

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn convention_imports_resolve_across_languages() {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("mixdog-graph-langs-{nonce}"));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("lib/foo")).unwrap();
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::create_dir_all(root.join("Sources/Foo")).unwrap();
    fs::create_dir_all(root.join("com/acme")).unwrap();

    fs::write(root.join("composer.json"), r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#).unwrap();
    fs::write(root.join("src/User.php"), "<?php\nclass User {}\n").unwrap();
    fs::write(root.join("src/boot.php"), "<?php\nuse App\\User;\nrequire './User.php';\n").unwrap();

    fs::write(root.join("pubspec.yaml"), "name: demo\n").unwrap();
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::write(root.join("lib/a.dart"), "class A {}\n").unwrap();
    fs::write(root.join("lib/b.dart"), "import 'package:demo/a.dart';\n").unwrap();

    fs::write(root.join("lib/foo/bar.ex"), "defmodule Foo.Bar do\nend\n").unwrap();
    fs::write(root.join("lib/foo/use.ex"), "defmodule Foo.Use do\n  alias Foo.Bar\nend\n").unwrap();

    fs::write(root.join("util.zig"), "pub const n = 1;\n").unwrap();
    fs::write(root.join("main.zig"), "const util = @import(\"util.zig\");\n").unwrap();

    fs::write(root.join("Foo.h"), "@interface Foo\n@end\n").unwrap();
    fs::write(root.join("main.m"), "#import \"Foo.h\"\n").unwrap();

    fs::write(root.join("Sources/Foo/Foo.swift"), "public struct Foo {}\n").unwrap();
    fs::write(root.join("Sources/Foo/Use.swift"), "import Foo\n").unwrap();

    fs::write(root.join("com/acme/User.scala"), "package com.acme\nclass User\n").unwrap();
    fs::write(root.join("com/acme/Use.scala"), "package com.acme\nimport com.acme.User\n").unwrap();

    let walk = run(&root, &[], None);
    let find = |rel: &str| walk.iter().find(|v| v["rel"] == rel).unwrap();

    assert_eq!(find("src/boot.php")["resolvedImports"], serde_json::json!(["src/User.php"]));
    assert_eq!(find("lib/b.dart")["resolvedImports"], serde_json::json!(["lib/a.dart"]));
    assert_eq!(find("lib/foo/use.ex")["resolvedImports"], serde_json::json!(["lib/foo/bar.ex"]));
    assert_eq!(find("main.zig")["resolvedImports"], serde_json::json!(["util.zig"]));
    assert_eq!(find("main.m")["resolvedImports"], serde_json::json!(["Foo.h"]));
    assert!(find("Sources/Foo/Use.swift")["resolvedImports"].as_array().unwrap().iter().any(|v| v == "Sources/Foo/Foo.swift"));
    assert_eq!(find("com/acme/Use.scala")["resolvedImports"], serde_json::json!(["com/acme/User.scala"]));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn everyday_aliases_mods_headers_and_brace_use_resolve() {
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("mixdog-graph-polish-{nonce}"));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("include/acme")).unwrap();
    fs::create_dir_all(root.join("packages/util")).unwrap();

    fs::write(
        root.join("tsconfig.json"),
        r#"{
          "compilerOptions": {
            "baseUrl": ".",
            "paths": { "@/*": ["src/*"] }
          }
        }"#,
    )
    .unwrap();
    fs::write(root.join("src/util.ts"), "export const n = 1;\n").unwrap();
    fs::write(root.join("src/app.ts"), "import { n } from '@/util';\n").unwrap();

    fs::write(root.join("packages/util/package.json"), r#"{"name":"@demo/util","main":"index.ts"}"#).unwrap();
    fs::write(root.join("packages/util/index.ts"), "export const k = 2;\n").unwrap();
    fs::write(root.join("src/pkg.ts"), "import { k } from '@demo/util';\n").unwrap();

    fs::write(root.join("src/lib.rs"), "mod helper;\n").unwrap();
    fs::write(root.join("src/helper.rs"), "pub fn go() {}\n").unwrap();

    fs::write(root.join("include/acme/box.h"), "struct Box;\n").unwrap();
    fs::write(root.join("src/box.c"), "#include <acme/box.h>\n").unwrap();

    fs::write(root.join("composer.json"), r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#).unwrap();
    fs::write(root.join("src/User.php"), "<?php\nclass User {}\n").unwrap();
    fs::write(root.join("src/Post.php"), "<?php\nclass Post {}\n").unwrap();
    fs::write(root.join("src/models.php"), "<?php\nuse App\\{User, Post};\n").unwrap();

    let walk = run(&root, &[], None);
    let find = |rel: &str| walk.iter().find(|v| v["rel"] == rel).unwrap();

    assert_eq!(find("src/app.ts")["resolvedImports"], serde_json::json!(["src/util.ts"]));
    assert_eq!(find("src/pkg.ts")["resolvedImports"], serde_json::json!(["packages/util/index.ts"]));
    assert_eq!(find("src/lib.rs")["resolvedImports"], serde_json::json!(["src/helper.rs"]));
    assert_eq!(find("src/box.c")["resolvedImports"], serde_json::json!(["include/acme/box.h"]));
    let php = find("src/models.php")["resolvedImports"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(php.contains(&"src/User.php".to_string()), "{php:?}");
    assert!(php.contains(&"src/Post.php".to_string()), "{php:?}");

    fs::remove_dir_all(root).unwrap();
}

/// Wire v2 tuple `[name, line, col, kind, recv, inSymbol]` → the readable
/// object the fixtures are written in. `endCol` and the `kind` token are
/// derived, and an empty `recv` means "no receiver", so the key is dropped.
fn call_tuple_to_object(call: &serde_json::Value) -> serde_json::Value {
    let tuple = call.as_array().unwrap_or_else(|| panic!("call must be a v2 tuple, got {call}"));
    assert_eq!(tuple.len(), 6, "v2 tuple has 6 elements: {call}");
    let name = tuple[0].as_str().expect("name");
    let col = tuple[2].as_u64().expect("col");
    let kind = match tuple[3].as_u64().expect("kind") {
        0 => "call",
        1 => "method",
        2 => "new",
        other => panic!("unknown kind code {other} in {call}"),
    };
    let recv = tuple[4].as_str().expect("recv");
    let mut object = serde_json::Map::new();
    object.insert("name".into(), name.into());
    object.insert("line".into(), tuple[1].clone());
    object.insert("col".into(), tuple[2].clone());
    object.insert("endCol".into(), (col + name.chars().count() as u64).into());
    object.insert("kind".into(), kind.into());
    if !recv.is_empty() {
        object.insert("recv".into(), recv.into());
    }
    object.insert("inSymbol".into(), tuple[5].clone());
    serde_json::Value::Object(object)
}

#[test]
fn call_fixtures_match_expected_calls_exactly() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/calls");
    if !root.is_dir() {
        eprintln!("call fixtures skipped: {} does not exist yet (fixtures are authored separately)", root.display());
        return;
    }

    let mut dirs: Vec<std::path::PathBuf> =
        fs::read_dir(&root).unwrap().filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    dirs.sort();

    let mut checked: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    for dir in dirs {
        let lang = dir.file_name().unwrap().to_string_lossy().to_string();
        let sample =
            fs::read_dir(&dir).unwrap().filter_map(Result::ok).map(|entry| entry.path()).find(|path| path.file_stem().is_some_and(|stem| stem == "sample"));
        let expected_path = dir.join("expected.json");
        let (Some(sample), true) = (sample, expected_path.is_file()) else {
            skipped.push(lang);
            continue;
        };

        let rel = format!("{lang}/{}", sample.file_name().unwrap().to_string_lossy());
        let records = run(&root, &["--files", &rel], Some(""));
        let record = records.iter().find(|value| value["rel"] == rel).unwrap_or_else(|| panic!("{rel}: no FileRecord emitted"));
        let actual = serde_json::Value::Array(
            record.get("calls").and_then(|calls| calls.as_array()).map(|calls| calls.iter().map(call_tuple_to_object).collect()).unwrap_or_default(),
        );

        let expected: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&expected_path).unwrap()).unwrap_or_else(|error| panic!("{}: {error}", expected_path.display()));
        let expected = expected.get("calls").cloned().unwrap_or_else(|| panic!("{}: no `calls` key", expected_path.display()));

        if actual == expected {
            checked.push(lang);
        } else {
            failures.push(format!("{lang}:\n  expected {}\n  actual   {}", serde_json::to_string(&expected).unwrap(), serde_json::to_string(&actual).unwrap()));
        }
    }

    if !skipped.is_empty() {
        eprintln!("call fixtures skipped (no sample/expected.json yet): {}", skipped.join(", "));
    }
    assert!(failures.is_empty(), "call fixtures differ:\n{}", failures.join("\n"));
    eprintln!("call fixtures checked: {}", checked.join(", "));
}

#[test]
fn oversized_and_non_extraction_files_produce_no_record() {
    let root = fixture();
    let padding = "x".repeat(2 * 1024 * 1024);
    fs::write(root.join("src/big.ts"), format!("export const pad = \"{padding}\";\nexport const used = pad.length;\n")).unwrap();
    fs::write(root.join("src/data.json"), "{\"a\": 1}\n").unwrap();

    let walk = run(&root, &[], None);
    assert!(walk.iter().all(|value| value["rel"] != "src/big.ts"), "a file over the size cap must not be indexed at all");
    assert!(walk.iter().all(|value| value["rel"] != "src/data.json"), "a non-extraction extension must not be indexed at all");
    // Control: the walk itself worked and still answers `calls` for a file it
    // did parse.
    let main = walk.iter().find(|value| value["rel"] == "src/main.ts").expect("src/main.ts");
    assert!(main.get("calls").is_some(), "{main}");

    // Explicit --files selection answers the same way: skipped, not empty.
    let files = run(&root, &["--files", "src/big.ts", "src/data.json", "src/main.ts"], Some(""));
    let rels: Vec<&str> = files.iter().map(|value| value["rel"].as_str().unwrap()).collect();
    assert_eq!(rels, vec!["src/main.ts"], "{rels:?}");

    fs::remove_dir_all(root).unwrap();
}
