//! Whole call sequences over delimited files through the Office tool.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mixdog_fsio::Unlaned;
use mixdog_office::engine::Platform as _;
use mixdog_office::session::SessionHandle;
use mixdog_office::session::mode::OfficeHost;
use mixdog_office::session::open::{LegacyConverter, SessionEnv, open_session, resolve_session};
use mixdog_office::session::registry::{Registry, lock};
use mixdog_office_base::write_note::NoWriteNote;
use mixdog_office_design::library::Context;
use mixdog_rt::CancellationToken;
use serde_json::{Value, json};

use crate::support::{Harness, TestPlatform, find};

/// One cell of `path` edited in a batch without a session; the session it opened, if it did, is closed again.
fn edit_and_close(office: &Harness, path: &str, output: Option<&str>, value: &str) -> Value {
    let operations = json!([{ "op": "set_cell", "cell": "A1", "value": value }]);
    let mut call = json!({ "action": "batch", "path": path, "mode": "portable", "operations": operations });
    if let Some(output) = output {
        call["output"] = json!(output);
    }
    let answer = office.call(call);
    if answer["session"].is_string() {
        office.call(json!({ "action": "close", "session": session_of(&answer) }));
    }
    answer
}

fn session_of(answer: &Value) -> String {
    answer["session"].as_str().unwrap_or_else(|| panic!("no session in {answer}")).to_owned()
}

#[test]
fn describe_lists_the_actions_and_a_misspelled_operation_names_the_nearest() {
    let office = Harness::new();
    let answer = office.call(json!({ "action": "describe" }));
    let actions: Vec<&str> = answer["actions"].as_array().expect("actions").iter().map(|name| name.as_str().expect("name")).collect();
    assert_eq!(
        actions,
        [
            "detect",
            "transactions",
            "recover",
            "describe",
            "author",
            "create",
            "attach",
            "open",
            "secure",
            "begin",
            "snapshot",
            "get",
            "query",
            "batch",
            "diff",
            "commit",
            "rollback",
            "issues",
            "qa",
            "validate",
            "render",
            "save",
            "finalize",
            "close"
        ]
    );
    let unknown = office.call(json!({ "action": "describe", "format": "xlsx", "operation": "add_chrt" }));
    assert_eq!(unknown["error"], "Error: Unknown XLSX operation \"add_chrt\". Did you mean: add_chart? Call describe with format:\"xlsx\" to list operations.");
}

#[test]
fn a_call_cancelled_before_it_starts_answers_cancelled_and_does_nothing() {
    let office = Harness::new();
    let text = office.text_of(json!({ "action": "create", "path": "never.csv", "format": "csv" }), true);
    let answer: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(answer["ok"], false);
    assert_eq!(answer["code"], "cancelled");
    assert_eq!(answer["message"], "Office Use operation was cancelled");
    assert!(!office.docs.join("never.csv").exists());
}

#[test]
fn creating_a_delimited_file_with_initial_operations_writes_them_and_opens_an_owned_session() {
    let office = Harness::new();
    let answer = office.call(json!({ "action": "create", "path": "table.csv", "operations": [{ "op": "append_row", "values": ["original"] }] }));
    assert_eq!(answer["mode"], "portable");
    assert_eq!(answer["backend"], "mixdog-tabular");
    assert_eq!(answer["fileKind"], "csv");
    assert_eq!(answer["ownership"], "owned");
    assert_eq!(answer["batch"]["ok"], true);
    assert!(office.read("table.csv").contains("original"));
}

#[test]
fn opening_with_an_output_edits_a_copy_and_leaves_the_source_alone() {
    let office = Harness::new();
    office.put("table.csv", "name,n\nrow,1\n");
    let answer = office.call(json!({ "action": "open", "path": "table.csv", "output": "edited.csv", "mode": "portable", "operations": [{ "op": "append_row", "values": ["edited", 2] }] }));
    assert_eq!(answer["backend"], "mixdog-tabular");
    assert_eq!(office.read("table.csv"), "name,n\nrow,1\n", "the source is untouched");
    let edited = office.read("edited.csv").replace("\r\n", "\n");
    assert!(edited.starts_with("name,n\nrow,1"), "{edited}");
    assert!(edited.contains("edited,2"), "{edited}");
}

#[test]
fn a_portable_open_works_on_a_copy_beside_the_source() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    let opened = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable" }));
    let output = opened["output"].as_str().expect("output").replace('\\', "/");
    assert!(output.ends_with("/hubs.csv"), "{output}");
    assert!(!office.docs.join("hubs.mixdog-edit.csv").exists(), "no working copy before the first edit");
    let session = session_of(&opened);
    let edited = office.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "cell": "A1", "value": "changed" }] }));
    let edit_output = edited["output"].as_str().expect("batch output").replace('\\', "/");
    assert!(edit_output.ends_with("/hubs.mixdog-edit.csv"), "{edit_output}");
    assert_eq!(office.read("hubs.csv"), "a,b\n1,2\n");
    assert!(office.read("hubs.mixdog-edit.csv").starts_with("changed,b"));
}

#[test]
fn editing_a_document_again_takes_a_free_name_and_keeps_every_earlier_copy() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    let open = || session_of(&office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable" })));
    let set = |session: &str, value: &str| {
        let operation = json!({ "op": "set_cell", "sheet": "hubs", "cell": "A1", "value": value });
        let edited = office.call(json!({ "action": "batch", "session": session, "operations": [operation] }));
        assert_eq!(edited["ok"], true, "{edited}");
        edited["output"].as_str().expect("output").replace('\\', "/").rsplit('/').next().expect("name").to_owned()
    };
    let close = |session: &str| office.call(json!({ "action": "close", "session": session }));
    let first = open();
    assert_eq!(set(&first, "first"), "hubs.mixdog-edit.csv");
    close(&first);
    // Opened again while a session is still on its copy: a second session, on the source as it is.
    let second = open();
    assert_eq!(set(&second, "second"), "hubs.mixdog-edit-2.csv");
    let third = open();
    assert_ne!(second, third);
    assert_eq!(set(&third, "third"), "hubs.mixdog-edit-3.csv");
    assert_eq!(set(&second, "second again"), "hubs.mixdog-edit-2.csv");
    close(&second);
    close(&third);
    for (name, value) in [("hubs.mixdog-edit.csv", "first,b"), ("hubs.mixdog-edit-2.csv", "second again,b"), ("hubs.mixdog-edit-3.csv", "third,b")] {
        assert!(office.read(name).starts_with(value), "{name}");
    }
    // A copy the person has taken over as the document holds nothing of its own any more.
    office.put("hubs.csv", &office.read("hubs.mixdog-edit.csv"));
    let fourth = open();
    assert_eq!(set(&fourth, "fourth"), "hubs.mixdog-edit.csv");
    let lists = mixdog_fsio::read_dir(&Unlaned, office.data.join("office-copies")).expect("the lists").count();
    assert_eq!(lists, 1, "one list for the document, however often it was edited");
}

#[test]
fn a_named_output_is_written_again_and_only_a_file_of_the_persons_own_is_refused() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    office.put("other.csv", "x\n");
    office.put("mine.csv", "mine\n");
    let edit = |path: &str, output: &str, value: &str| {
        let operations = json!([{ "op": "set_cell", "cell": "A1", "value": value }]);
        let opened = office.call(json!({ "action": "open", "path": path, "mode": "portable", "output": output, "operations": operations }));
        if let Some(session) = opened["session"].as_str() {
            office.call(json!({ "action": "close", "session": session }));
        }
        opened
    };
    let refused = edit("hubs.csv", "mine.csv", "x");
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("already exists")), "{refused}");
    assert_eq!(office.read("mine.csv"), "mine\n");
    assert!(edit("hubs.csv", "out.csv", "first")["error"].is_null());
    let again = edit("hubs.csv", "out.csv", "second");
    assert!(again["setAside"].as_str().is_some_and(|path| path.ends_with("out-2.csv")), "{again}");
    assert!(office.read("out.csv").starts_with("second,b"));
    assert!(office.read("out-2.csv").starts_with("first,b"));
    assert!(edit("other.csv", "out.csv", "x")["error"].is_string(), "a copy of another document");
    // A file that held the same is still there after an unedited session on it ends.
    office.put("same.csv", "a,b\n1,2\n");
    let opened = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable", "output": "same.csv" }));
    office.call(json!({ "action": "close", "session": session_of(&opened) }));
    assert_eq!(office.read("same.csv"), "a,b\n1,2\n");
}

#[test]
fn the_newest_copy_with_earlier_edits_is_named_when_its_document_is_opened_or_edited_again() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    let named = |answer: &Value| answer["earlierEdits"].as_str().and_then(|note| note.split(" holds earlier edits").next()).map(str::to_owned);
    let open = |path: &str| office.call(json!({ "action": "open", "path": path, "mode": "portable" }));
    let batch = |path: &str, output: Option<&str>, value: &str| {
        let answer = edit_and_close(&office, path, output, value);
        assert_eq!(answer["ok"], true, "{answer}");
        answer
    };
    let reading = open("hubs.csv");
    assert_eq!(named(&reading), None, "{reading}");
    assert_eq!(named(&batch("hubs.csv", Some("out.csv"), "first")), None);
    // The session that reads the document was opened before the edit.
    let again = open("hubs.csv");
    assert!(named(&again).is_some_and(|path| path.ends_with("out.csv")), "{again}");
    office.call(json!({ "action": "close", "session": session_of(&again) }));

    let second = batch("hubs.csv", Some("out.csv"), "second");
    assert!(second["setAside"].as_str().is_some_and(|path| path.ends_with("out-2.csv")), "{second}");
    assert!(named(&second).is_some_and(|path| path.ends_with("out-2.csv")), "{second}");
    let third = batch("hubs.csv", None, "third");
    assert!(named(&third).is_some_and(|path| path.ends_with("out.csv")), "{third}");
    // What went on from a copy is the newest of the document too.
    batch("hubs.mixdog-edit.csv", Some("next.csv"), "fourth");
    let opened = open("hubs.csv");
    assert!(named(&opened).is_some_and(|path| path.ends_with("next.csv")), "{opened}");
}

#[test]
fn a_file_of_the_persons_own_is_never_taken_for_an_edited_copy_whatever_its_name_or_time() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    let batch = |output: Option<&str>, value: &str| edit_and_close(&office, "hubs.csv", output, value);
    let earlier = || {
        let opened = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable" }));
        office.call(json!({ "action": "close", "session": session_of(&opened) }));
        opened["earlierEdits"].as_str().map(|note| note.replace('\\', "/"))
    };
    // Named as a copy would be: other content, then the very content of the document.
    for content in ["the person's\n", "a,b\n1,2\n"] {
        office.put("hubs.mixdog-edit.csv", content);
        assert_eq!(earlier(), None);
        assert_eq!(batch(Some("hubs.mixdog-edit.csv"), "x")["error"].is_string(), content != "a,b\n1,2\n");
        office.put("hubs.mixdog-edit.csv", content);
    }
    assert_eq!(batch(None, "first")["ok"], true);
    assert_eq!(office.read("hubs.mixdog-edit.csv"), "a,b\n1,2\n");
    assert!(office.read("hubs.mixdog-edit-2.csv").starts_with("first,b"));
    assert_eq!(batch(None, "second")["ok"], true);
    assert!(earlier().is_some_and(|note| note.contains("/hubs.mixdog-edit-3.csv holds")));
    // The order is the edits', not the files': the older copy is written again with what it holds.
    let first = office.read("hubs.mixdog-edit-2.csv");
    office.put("hubs.mixdog-edit-2.csv", &first);
    assert!(earlier().is_some_and(|note| note.contains("/hubs.mixdog-edit-3.csv holds")));
    // A file the person put in a copy's place is theirs.
    office.put("hubs.mixdog-edit-3.csv", "the person's\n");
    assert!(earlier().is_some_and(|note| note.contains("/hubs.mixdog-edit-2.csv holds")));
    assert!(batch(Some("hubs.mixdog-edit-3.csv"), "x")["error"].as_str().is_some_and(|error| error.contains("already exists")));
    assert_eq!(office.read("hubs.mixdog-edit-3.csv"), "the person's\n");
}

#[test]
fn edits_of_one_length_right_after_each_other_leave_the_copy_known_as_mixdogs() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    let opened = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable", "output": "out.csv" }));
    let session = session_of(&opened);
    let act = |action: &str, value: &str| {
        office.call(json!({ "action": action, "session": session, "operations": [{ "op": "set_cell", "cell": "A1", "value": value }] }))
    };
    let reused = || {
        let answer = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable", "output": "out.csv" }));
        office.call(json!({ "action": "close", "session": session_of(&answer) }));
        answer["setAside"].is_string()
    };
    for value in ["b", "c", "d", "e", "f", "g", "h", "i"] {
        assert_eq!(act("batch", value)["ok"], true);
    }
    act("begin", "");
    assert_eq!(act("batch", "j")["ok"], true);
    assert_eq!(act("rollback", "")["rolledBack"], true);
    act("close", "");
    assert!(office.read("out.csv").starts_with("i,b"));
    assert!(reused());
    // What the person wrote is not taken over by a save that writes nothing.
    let opened = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable", "output": "own.csv" }));
    let operations = json!([{ "op": "set_cell", "cell": "A1", "value": "x" }]);
    assert_eq!(office.call(json!({ "action": "batch", "session": session_of(&opened), "operations": operations }))["ok"], true);
    office.put("own.csv", "the person's\n");
    office.call(json!({ "action": "save", "session": session_of(&opened) }));
    office.call(json!({ "action": "close", "session": session_of(&opened) }));
    let refused = office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable", "output": "own.csv" }));
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("already exists")), "{refused}");
}

#[test]
fn closing_an_unedited_session_deletes_its_copy_only_while_it_holds_what_mixdog_wrote() {
    let office = Harness::new();
    office.put("hubs.csv", "a,b\n1,2\n");
    let open = || office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable", "output": "out.csv" }));
    let close = |opened: &Value| assert_eq!(office.call(json!({ "action": "close", "session": session_of(opened) }))["closed"], true);
    let opened = open();
    assert!(office.docs.join("out.csv").exists());
    close(&opened);
    assert!(!office.docs.join("out.csv").exists(), "an untouched copy goes");
    let opened = open();
    office.put("out.csv", "the person's\n");
    close(&opened);
    assert_eq!(office.read("out.csv"), "the person's\n");
}

#[test]
fn a_document_saved_as_a_named_output_leaves_no_working_copy_beside_it() {
    let files = |office: &Harness| {
        let mut names: Vec<String> = mixdog_fsio::read_dir(&Unlaned, &office.docs)
            .expect("docs")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let source = "a,b\n1,2\n";
    let office = Harness::new();
    office.put("hubs.csv", source);
    let open = || session_of(&office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable" })));
    let set = |session: &str, value: &str| {
        let operations = json!([{ "op": "set_cell", "cell": "A1", "value": value }]);
        assert_eq!(office.call(json!({ "action": "batch", "session": session, "operations": operations }))["ok"], true);
    };
    let save = |session: &str, output: &str| {
        let saved = office.call(json!({ "action": "save", "session": session, "output": output }));
        assert!(saved["output"].as_str().is_some_and(|path| path.ends_with(output)), "{saved}");
    };
    let close = |session: &str| assert_eq!(office.call(json!({ "action": "close", "session": session }))["closed"], true);

    // One document filled twice from one session: each output keeps what it was saved with.
    let session = open();
    set(&session, "first");
    save(&session, "one.csv");
    assert_eq!(files(&office), ["hubs.csv", "one.csv"]);
    save(&session, "one.csv");
    set(&session, "second");
    save(&session, "two.csv");
    assert_eq!(files(&office), ["hubs.csv", "one.csv", "two.csv"]);
    assert!(office.read("one.csv").starts_with("first,b") && office.read("two.csv").starts_with("second,b"));

    // An edit that was not saved under a name stays in its copy.
    set(&session, "third");
    close(&session);
    assert!(office.read("hubs.mixdog-edit.csv").starts_with("third,b"));

    // An earlier copy, one another session was opened from and one somebody else changed stay as they are.
    let session = open();
    set(&session, "fourth");
    let reader = office.call(json!({ "action": "open", "path": "hubs.mixdog-edit-2.csv", "mode": "portable", "output": "from-copy.csv" }));
    save(&session, "four.csv");
    close(&session);
    assert!(office.read("hubs.mixdog-edit-2.csv").starts_with("fourth,b"));
    close(&session_of(&reader));
    let session = open();
    set(&session, "fifth");
    office.put("hubs.mixdog-edit-3.csv", "the person's\n");
    save(&session, "five.csv");
    close(&session);
    assert_eq!(office.read("hubs.mixdog-edit-3.csv"), "the person's\n");
    assert!(office.read("hubs.mixdog-edit.csv").starts_with("third,b"));
    assert_eq!(office.read("hubs.csv"), source);

    // An output in the other Hangul format does not hold the copy's bytes: the copy goes when the session ends.
    let office = Harness::new();
    let form = crate::hwp_fixture::hwpx(&crate::hwp_fixture::p(&crate::hwp_fixture::t("2025년")));
    mixdog_fsio::write(&Unlaned, office.docs.join("form.hwpx"), form).expect("write");
    let session = session_of(&office.call(json!({ "action": "open", "path": "form.hwpx" })));
    let operations = json!([{ "op": "replace_text", "find": "2025년", "replace": "2026년" }]);
    assert_eq!(office.call(json!({ "action": "batch", "session": session, "operations": operations }))["ok"], true);
    office.call(json!({ "action": "save", "session": session, "output": "filled.hwp" }));
    assert_eq!(files(&office), ["filled.hwp", "form.hwpx", "form.mixdog-edit.hwpx"]);
    let finished = office.call(json!({ "action": "finalize", "session": session }));
    assert_eq!(finished["finalized"], true, "{finished}");
    assert_eq!(files(&office), ["filled.hwp", "form.hwpx"]);
}

/// Microsoft Office as open sees it, with nothing started.
struct InstalledOffice;

impl OfficeHost for InstalledOffice {
    fn supported(&self) -> bool {
        true
    }
    async fn detect(&self, format: &str, _path: &str) -> Value {
        json!({ "applications": [{ "format": format, "installed": true }] })
    }
    async fn open_session(&self, _payload: &Value, _cancel: Option<&CancellationToken>) -> Value {
        json!({ "ok": true, "ownership": "owned" })
    }
}

struct NoLegacy;

impl LegacyConverter for NoLegacy {
    fn convert(&self, _path: &Path, _output: &Path) -> Result<(), String> {
        Err("no conversion here".to_owned())
    }
}

fn office_file(path: &Path, bytes: &[u8]) {
    mixdog_fsio::write(&Unlaned, path, bytes).expect("write");
}

#[test]
fn a_document_edited_before_is_still_read_with_microsoft_office_installed() {
    tokio::runtime::Builder::new_current_thread().build().expect("runtime").block_on(read_after_an_edit());
}

async fn read_after_an_edit() {
    let root = tempfile::tempdir().expect("temp dir");
    let platform = TestPlatform::new(root.path(), root.path());
    let registry = Registry::new();
    let design = Context { lane: &Unlaned, env: platform.design_environment(), fetch: platform.fetch(), indexer: platform.indexer() };
    let cwd = root.path().to_string_lossy().into_owned();
    let env = SessionEnv {
        design: &design,
        note: &NoWriteNote,
        registry: &registry,
        host: &InstalledOffice,
        legacy: &NoLegacy,
        data_dir: root.path(),
        cwd: &cwd,
        cancel: None,
    };
    let target = |handle: &SessionHandle| PathBuf::from(&lock(handle).target);
    office_file(&root.path().join("report.docx"), b"source");
    let args = json!({ "path": "report.docx" });
    let first = open_session(&env, &args, true).await.expect("opened").handle;
    let edited = root.path().join("report.mixdog-edit.docx");
    assert_eq!(target(&first), edited);
    office_file(&edited, b"edited");
    registry.release(platform.design_environment(), &first);

    let read = open_session(&env, &args, true).await.expect("read again");
    assert_eq!(target(&read.handle), root.path().join("report.mixdog-edit-2.docx"));
    assert_eq!(std::fs::read(&edited).expect("read"), b"edited");
    let same = open_session(&env, &args, true).await.expect("the session that has it");
    assert!(same.reused && Arc::ptr_eq(&same.handle, &read.handle));
    // The output of an action that only looks is not the document's copy.
    let page = root.path().join("page.pdf");
    office_file(&page, b"rendered before");
    let rendered = resolve_session(&env, &json!({ "path": "report.docx", "output": "page.pdf" }), true).await.expect("resolved");
    assert!(Arc::ptr_eq(&rendered.opened.handle, &read.handle));
    assert_eq!(std::fs::read(&page).expect("read"), b"rendered before");
}

#[test]
fn an_extracted_pdf_replaces_a_file_only_with_overwrite() {
    let office = Harness::new();
    let created = office.call(json!({ "action": "create", "path": "sample.pdf", "blocks": [{ "type": "paragraph", "text": "Page." }] }));
    office.put("part.pdf", "mine");
    let extract = |overwrite: bool| {
        let operation = json!({ "op": "extract_pages", "page": 1, "output": "part.pdf", "overwrite": overwrite });
        office.call(json!({ "action": "batch", "session": session_of(&created), "operations": [operation] }))
    };
    let refused = extract(false);
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("already exists")), "{refused}");
    assert_eq!(office.read("part.pdf"), "mine");
    assert_eq!(extract(true)["ok"], true);
    assert_ne!(std::fs::read(office.docs.join("part.pdf")).expect("read"), b"mine");
}

#[test]
fn the_issues_of_a_delimited_file_name_ragged_rows_and_values_a_spreadsheet_would_execute() {
    let office = Harness::new();
    office.put("hubs.csv", "지점,출고,비고\n대전,48210,정상\n광주,31880\n부산,40120,=HYPERLINK(\"http://example.com\",\"확인\")\n");
    let session = session_of(&office.call(json!({ "action": "open", "path": "hubs.csv", "mode": "portable" })));
    let answer = office.call(json!({ "action": "issues", "session": session }));
    assert_eq!(answer["issueCount"], 3);
    let issues = answer["issues"].as_array().expect("issues");
    assert_eq!(issues[0]["code"], "ragged_row");
    assert_eq!(issues[0]["path"], "/row[3]");
    assert_eq!(issues[0]["message"], "Row has 2 column(s); the file's rows are 3 wide.");
    assert_eq!(issues[1]["path"], "/row[4]");
    assert_eq!(issues[2]["code"], "formula_like_value");
    assert_eq!(issues[2]["path"], "/sheet[hubs]/cell[C4]");
    assert_eq!(issues[2]["message"], "Value may execute as a formula when opened by spreadsheet software.");
}

#[test]
fn a_rolled_back_transaction_restores_the_file_and_the_cell() {
    let office = Harness::new();
    let session = session_of(&office.call(
        json!({ "action": "create", "path": "table.csv", "operations": [{ "op": "set_range", "range": "A1:B2", "values": [["name", "n"], ["row", 1]] }] }),
    ));
    let target = "/sheet[table]/cell[A1]";
    assert_eq!(office.call(json!({ "action": "get", "session": session, "target": target }))["element"]["value"], "name");
    office.call(json!({ "action": "begin", "session": session }));
    let changed = office
        .call(json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "sheet": "table", "cell": "A1", "value": "temporary" }] }));
    assert_eq!(changed["ok"], true);
    assert_eq!(office.call(json!({ "action": "get", "session": session, "target": target }))["element"]["value"], "temporary");
    let rolled = office.call(json!({ "action": "rollback", "session": session }));
    assert_eq!(rolled["rolledBack"], true);
    assert_eq!(rolled["fingerprintRestored"], true);
    assert_eq!(office.call(json!({ "action": "get", "session": session, "target": target }))["element"]["value"], "name");
    assert!(office.read("table.csv").starts_with("name,n"));
}

#[test]
fn a_snapshot_is_read_in_pages_by_cursor_and_a_cursor_goes_stale_when_the_document_changes() {
    let office = Harness::new();
    let rows: Vec<Value> = (1..=2505).map(|n| json!([format!("row-{n}")])).collect();
    let session = session_of(
        &office.call(json!({ "action": "create", "path": "large.csv", "operations": [{ "op": "set_range", "range": "A1:A2505", "values": rows }] })),
    );
    let first = office.call(json!({ "action": "snapshot", "session": session, "limit": 1000 }));
    let cells = first["document"]["sheets"][0]["cells"].as_array().expect("cells");
    assert!(cells.len() <= 1000 && !cells.is_empty());
    assert_eq!(cells[0]["ref"], "A1");
    let cursor = find(&first, "nextCursor").and_then(Value::as_str).expect("a continuation").to_owned();
    let second = office.call(json!({ "action": "snapshot", "session": session, "cursor": cursor }));
    let next = second["document"]["sheets"][0]["cells"].as_array().expect("cells");
    assert_eq!(next[0]["ref"], format!("A{}", cells.len() + 1), "the next page starts where the first stopped");
    let later = find(&second, "nextCursor").and_then(Value::as_str).expect("another continuation").to_owned();
    office.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "sheet": "large", "cell": "A1", "value": "changed" }] }));
    let stale = office.call(json!({ "action": "snapshot", "session": session, "cursor": later }));
    assert_eq!(stale["error"], "Error: Office snapshot cursor is stale because the document changed");
}

#[test]
fn finalizing_a_delimited_session_saves_closes_and_reviews_it() {
    let office = Harness::new();
    let session = session_of(&office.call(
        json!({ "action": "create", "path": "table.csv", "operations": [{ "op": "set_range", "range": "A1:B2", "values": [["name", "n"], ["row", 1]] }] }),
    ));
    let done = office.call(json!({ "action": "finalize", "session": session }));
    assert_eq!(done["ok"], true);
    assert_eq!(done["finalized"], true);
    assert_eq!(done["closed"], true);
    let after = office.call(json!({ "action": "get", "session": session, "target": "/sheet[table]/cell[A1]" }));
    assert!(after["error"].is_string(), "a closed session answers with an error: {after}");
}

#[test]
fn calls_made_together_each_from_its_own_thread_all_answer() {
    let office = Harness::new();
    let engine = Arc::clone(&office.engine);
    let answers = Arc::new(Mutex::new(Vec::new()));
    let threads: Vec<_> = (0..12)
        .map(|_| {
            let (engine, answers, docs, data) = (Arc::clone(&engine), Arc::clone(&answers), office.docs.clone(), office.data.clone());
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
                let (result, _) = runtime.block_on(engine.execute(
                    json!({ "action": "describe", "format": "csv" }),
                    docs,
                    Some(data),
                    None,
                    mixdog_rt::CancellationToken::new(),
                ));
                answers.lock().expect("lock").push(result["content"][0]["text"].as_str().expect("text").to_owned());
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("a call that answered");
    }
    let answers = answers.lock().expect("lock");
    assert_eq!(answers.len(), 12);
    assert!(answers.iter().all(|text| text == &answers[0]));
}

fn csv_session(office: &Harness) -> String {
    session_of(&office.call(
        json!({ "action": "create", "path": "table.csv", "operations": [{ "op": "set_range", "range": "A1:B2", "values": [["name", "n"], ["row", 1]] }] }),
    ))
}

#[test]
fn a_committed_transaction_keeps_its_edit_and_the_diff_before_it_names_the_change() {
    let office = Harness::new();
    let session = csv_session(&office);
    office.call(json!({ "action": "begin", "session": session }));
    office.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "sheet": "table", "cell": "A2", "value": "edited" }] }));
    let diff = office.call(json!({ "action": "diff", "session": session }));
    assert_eq!(find(&diff, "modified").and_then(Value::as_u64), Some(1), "{diff}");
    let committed = office.call(json!({ "action": "commit", "session": session }));
    assert_eq!(committed["ok"], true, "{committed}");
    assert!(office.read("table.csv").replace("\r\n", "\n").contains("edited,1"));
}

/// The rule: after every operation of a transaction the session remembers the document's fingerprint and its read; commit and
/// rollback read the document again first and refuse when the fingerprint is not the remembered one, so that a change made
/// outside is never overwritten. The refusal carries both fingerprints and the diff of the remembered read against the new one.
#[test]
fn a_document_changed_by_another_program_during_a_transaction_blocks_commit_and_rollback_and_names_the_cells() {
    let office = Harness::new();
    let session = csv_session(&office);
    let begun = office.call(json!({ "action": "begin", "session": session }));
    let transaction = begun["transaction"]["id"].as_str().expect("a transaction id").to_owned();
    office.call(json!({ "action": "batch", "session": session, "operations": [{ "op": "set_cell", "sheet": "table", "cell": "A2", "value": "mine" }] }));
    office.put("table.csv", "name,n\nsomeone else,9\n");
    for action in ["commit", "rollback"] {
        let blocked = office.call(json!({ "action": action, "session": session }));
        assert_eq!(blocked["ok"], false, "{action}: {blocked}");
        assert_eq!(blocked["code"], "transaction_conflict", "{action}");
        assert_eq!(blocked["session"], session);
        assert_eq!(blocked["transaction"], transaction);
        assert_eq!(
            blocked["message"],
            "The document changed outside Mixdog after the last transaction operation. Commit and rollback are blocked to avoid overwriting user edits."
        );
        assert_ne!(blocked["expectedFingerprint"], blocked["actualFingerprint"]);
        assert!(blocked["actualFingerprint"].is_string());
        let diff = &blocked["externalDiff"];
        assert_eq!(diff["summary"]["modified"], 2, "{diff}");
        let changes = diff["changes"].as_array().expect("changes");
        let paths: Vec<&str> = changes.iter().map(|change| change["path"].as_str().expect("path")).collect();
        assert_eq!(paths, ["/sheet[table]/cell[A2]", "/sheet[table]/cell[B2]"]);
        assert!(changes.iter().all(|change| change["kind"] == "modified"));
    }
    assert!(office.read("table.csv").contains("someone else"), "the other program's text is not overwritten");
}

#[test]
fn pdf_read_render_close_leaves_source_folder_unchanged() {
    let office = Harness::new();
    let created = office.call(json!({
        "action": "create",
        "path": "sample.pdf",
        "blocks": [{ "type": "paragraph", "text": "Hello read-only PDF." }]
    }));
    let create_session = session_of(&created);
    office.call(json!({ "action": "close", "session": create_session }));

    let list_docs = || -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(&office.docs).expect("read_dir").map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    };
    let before = list_docs();
    assert_eq!(before, vec!["sample.pdf".to_owned()]);

    let opened = office.call(json!({ "action": "open", "path": "sample.pdf" }));
    let session = session_of(&opened);
    let rendered = office.call(json!({ "action": "render", "session": session }));
    assert!(rendered["output"].as_str().expect("render output").contains("previews"), "{rendered}");
    assert_eq!(list_docs(), before, "open + render must not write beside the source");
    let closed = office.call(json!({ "action": "close", "session": session }));
    assert_eq!(closed["closed"], true);
    assert_eq!(list_docs(), before, "close must leave the source folder unchanged");

    // An explicit output working copy left unmodified is removed on close, reporting the source path.
    let copy_opened = office.call(json!({ "action": "open", "path": "sample.pdf", "output": "unmodified-copy.pdf" }));
    let copy_session = session_of(&copy_opened);
    assert!(office.docs.join("unmodified-copy.pdf").exists());
    let copy_closed = office.call(json!({ "action": "close", "session": copy_session }));
    assert!(!office.docs.join("unmodified-copy.pdf").exists(), "unmodified working copy must be removed on close");
    assert!(copy_closed["path"].as_str().expect("closed path").replace('\\', "/").ends_with("/sample.pdf"));
    assert_eq!(list_docs(), before);
}

#[test]
fn pdf_plain_query_finds_text_beyond_100kb_and_layout_honors_max_chars() {
    let office = Harness::new();
    let filler = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(110);
    let mut blocks = Vec::new();
    for _ in 0..20 {
        blocks.push(json!({ "type": "paragraph", "text": filler }));
        blocks.push(json!({ "type": "pagebreak" }));
    }
    blocks.push(json!({ "type": "paragraph", "text": "Final page contains ZEBRAMARK token." }));
    let created = office.call(json!({ "action": "create", "path": "long.pdf", "blocks": blocks }));
    let session = session_of(&created);
    let page_count = created["document"]["pageCount"].as_u64().expect("pageCount");
    assert!(page_count >= 21, "expected multi-page PDF exceeding 100 KB, got {page_count}");

    let found = office.call(json!({ "action": "query", "session": session, "query": "ZEBRAMARK" }));
    let matches = found["matches"].as_array().expect("matches");
    assert!(!matches.is_empty(), "plain text query must find phrase beyond 100 KB: {found}");
    assert_eq!(found["searchedPages"]["count"], json!(page_count));
    assert_eq!(found["searchedPages"]["total"], json!(page_count));

    let layout = office.call(json!({ "action": "query", "session": session, "queryKind": "pdf-layout", "maxChars": 1200 }));
    assert_eq!(layout["truncated"], json!(true), "pdf-layout must honor maxChars: {layout}");
    assert!(layout["pagination"]["nextCursor"].is_string(), "pdf-layout must emit nextCursor when truncated: {layout}");

    let searched_layout = office.call(json!({
        "action": "query",
        "session": session,
        "queryKind": "pdf-layout",
        "query": "ZEBRAMARK"
    }));
    let matched_pages = searched_layout["pages"].as_array().expect("matched pages");
    assert_eq!(matched_pages.len(), 1, "pdf-layout search must list page sizes only for matched pages: {searched_layout}");
    assert_eq!(matched_pages[0]["page"], json!(page_count));
    office.call(json!({ "action": "close", "session": session }));
}
