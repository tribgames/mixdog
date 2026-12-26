//! The actions against real Microsoft Office. Every test is `#[ignore]`: it starts Office, so it runs only on request
//! (`cargo test -p mixdog-office-com --test it -- --ignored actions_live::`) on a Windows machine with Office and
//! `MIXDOG_TEST_LIVE_OFFICE=1`. Without that variable a test that was asked for ends at once and says it did nothing.
//!
//! The scenarios of `tests/scenarios/actions.json` that need no reader or editor of an application (those are written
//! by the application tasks, and their scenarios are run through the transport once they are registered): a background
//! session of each format created, saved, rendered (a deck twice: the second export needs a reopen), copied and closed, with
//! every rendered PDF on disk and no Office process left that was not there before; the reload of a deck from a file written
//! elsewhere; and a workbook with `horizontalDpi="0"` repaired when the session reopens it (the reader-dependent
//! `post_save_validate` is run once the readers are registered).
#![cfg(windows)]

use std::path::PathBuf;

use mixdog_fsio::Unlaned;
use mixdog_office_com::actions::Actions;
use mixdog_office_com::actions::document::restore_excel_checkpoint;
use mixdog_office_com::actions::reopen::reopen_background_excel_session;
use mixdog_office_com::actions::session_actions::invoke_session_action;
use mixdog_office_com::com::Obj;
use mixdog_office_com::com::Value as Com;
use mixdog_office_com::com::live::Sta;
use mixdog_office_com::drivers::Drivers;
use mixdog_office_com::host::Emitter;
use mixdog_office_com::office::Applications;
use mixdog_office_com::office::Env;
use mixdog_office_com::office::LiveApplications;
use mixdog_office_com::platform::Platform;
use mixdog_office_com::platform::WindowsPlatform;
use mixdog_office_com::ps::Value;
use mixdog_office_com::ps::json::emit_json;
use mixdog_office_com::ps::payload;
use mixdog_office_com::state::SessionState;
use mixdog_office_com::state::close_session;
use mixdog_office_com::state::open_session_state;
use serde_json::Value as Json;
use serde_json::json;

fn live_office() -> bool {
    std::env::var("MIXDOG_TEST_LIVE_OFFICE").as_deref() == Ok("1")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mixdog-office-actions-live-{}-{name}", std::process::id()));
    let _ = mixdog_fsio::remove_dir_all(&Unlaned, &dir);
    mixdog_fsio::create_dir_all(&Unlaned, &dir).expect("a scratch directory");
    dir
}

fn request(value: &Json) -> Value {
    payload::parse_payload(&value.to_string()).expect("a request")
}

fn processes(platform: &WindowsPlatform) -> Vec<Vec<i32>> {
    ["docx", "xlsx", "pptx"].iter().map(|format| platform.office_process_ids(format)).collect()
}

/// One action of the open session, answered as the session host answers it (the line it writes).
fn act(env: &Env<'_>, state: &mut SessionState, body: &Json) -> String {
    let actions = Actions { env: *env, proof: &Unlaned, drivers: Drivers::registered() };
    let mut out = Emitter::stdio();
    match invoke_session_action(&actions, &mut out, state, &request(body)) {
        Ok(answer) => emit_json(&answer),
        Err(message) => panic!("{body}: {message}"),
    }
}

fn open(env: &Env<'_>, format: &str, path: &PathBuf, create: bool) -> SessionState {
    let body = json!({"action": "open_session", "session": format!("live-{format}"), "format": format, "path": path, "mode": "background", "create": create});
    let mut out = Emitter::stdio();
    open_session_state(&Unlaned, env, &mut out, &request(&body)).expect("the session opens")
}

fn close(env: &Env<'_>, state: &mut SessionState, id: &str) {
    let closed = close_session(state, env, &request(&json!({"action": "close_session", "session": id, "save": true}))).expect("the close answers");
    assert!(closed.closed, "{}", emit_json(&closed.result));
}

fn pdf_size(path: &PathBuf) -> u64 {
    mixdog_fsio::metadata(&Unlaned, path).expect("the PDF is on disk").len()
}

#[test]
#[ignore = "starts Microsoft Office; MIXDOG_TEST_LIVE_OFFICE=1"]
fn a_background_session_of_each_format_saves_renders_and_leaves_no_office_process() {
    if !live_office() {
        eprintln!("MIXDOG_TEST_LIVE_OFFICE is not 1: nothing was run");
        return;
    }
    let _apartment = Sta::enter().expect("an apartment");
    let platform = WindowsPlatform::new().expect("the Windows layer");
    let env = Env { platform: &platform, applications: &LiveApplications };
    let dir = scratch("sessions");
    for format in ["docx", "xlsx", "pptx"] {
        let before = processes(&platform);
        let path = dir.join(format!("live.{format}"));
        let mut state = open(&env, format, &path, true);
        let id = format!("live-{format}");
        assert!(act(&env, &mut state, &json!({"action": "save", "session": id})).contains("\"saved\":true"), "{format}: save");
        let first = dir.join(format!("{format}-1.pdf"));
        act(&env, &mut state, &json!({"action": "render", "session": id, "output": first}));
        assert!(pdf_size(&first) > 0, "{format}: the first render");
        if format == "pptx" {
            let second = dir.join("pptx-2.pdf");
            act(&env, &mut state, &json!({"action": "render", "session": id, "output": second}));
            assert!(pdf_size(&second) > 0, "the second render of a deck in one session needs a reopen and gets one");
        }
        if format != "docx" {
            let copy = dir.join(format!("copy.{format}"));
            act(&env, &mut state, &json!({"action": "save_copy", "session": id, "output": copy}));
            assert!(mixdog_fsio::is_file(&Unlaned, &copy), "{format}: the copy");
        }
        close(&env, &mut state, &id);
        assert!(mixdog_fsio::is_file(&Unlaned, &path), "{format}: the document was saved");
        assert_eq!(processes(&platform), before, "{format}: no Office process was left that was not there before");
    }
    let _ = mixdog_fsio::remove_dir_all(&Unlaned, &dir);
}

#[test]
#[ignore = "starts Microsoft PowerPoint; MIXDOG_TEST_LIVE_OFFICE=1"]
fn a_deck_written_elsewhere_is_reloaded_into_the_running_application() {
    if !live_office() {
        eprintln!("MIXDOG_TEST_LIVE_OFFICE is not 1: nothing was run");
        return;
    }
    let _apartment = Sta::enter().expect("an apartment");
    let platform = WindowsPlatform::new().expect("the Windows layer");
    let env = Env { platform: &platform, applications: &LiveApplications };
    let dir = scratch("reload");
    let source_path = dir.join("source.pptx");
    let mut source = open(&env, "pptx", &source_path, true);
    close(&env, &mut source, "live-pptx");
    let target = dir.join("target.pptx");
    let mut state = open(&env, "pptx", &target, true);
    let answer = act(&env, &mut state, &json!({"action": "reload_document", "session": "live-pptx", "source": source_path}));
    assert!(answer.contains("\"reloaded\":true"), "{answer}");
    assert!(!mixdog_fsio::is_file(&Unlaned, &source_path), "the source was moved onto the session path");
    close(&env, &mut state, "live-pptx");
    let _ = mixdog_fsio::remove_dir_all(&Unlaned, &dir);
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn a_workbook_with_a_zero_dpi_is_repaired_when_the_session_reopens_it() {
    if !live_office() {
        eprintln!("MIXDOG_TEST_LIVE_OFFICE is not 1: nothing was run");
        return;
    }
    let _apartment = Sta::enter().expect("an apartment");
    let platform = WindowsPlatform::new().expect("the Windows layer");
    let env = Env { platform: &platform, applications: &LiveApplications };
    let dir = scratch("dpi");
    let path = dir.join("zero.xlsx");
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("inputs").join("zero-dpi.xlsx");
    mixdog_fsio::copy(&Unlaned, &input, &path).expect("the workbook");
    let mut state = open(&env, "xlsx", &path, false);
    let actions = Actions { env, proof: &Unlaned, drivers: Drivers::registered() };
    reopen_background_excel_session(&actions, &mut state, "").expect("the workbook reopens");
    assert_eq!(state.excel_dpi_repairs, 1, "the one worksheet with a zero DPI was repaired");
    close(&env, &mut state, "live-xlsx");
    let _ = mixdog_fsio::remove_dir_all(&Unlaned, &dir);
}

/// The checks of a restored workbook: its sheets, names, formulas, what they show, tables, chart series, checks and protection.
fn read_workbook(book: &Obj) -> Vec<String> {
    let member = |object: &Com, name: &str| object.member(name).unwrap_or(Com::Null);
    let list = |object: Com| object.as_obj().map(|object| object.items().expect("items")).unwrap_or_default();
    let mut read = Vec::new();
    for sheet in list(book.get("Sheets").expect("sheets")) {
        let mut line = format!("{:?} {:?} {:?}", member(&sheet, "Name"), member(&sheet, "Visible"), member(&sheet, "ProtectContents"));
        if member(&sheet, "Type").as_i64() == Some(-4167) {
            for cell in ["A1", "B1", "B2", "C1", "D1"] {
                let cell = sheet.as_obj().expect("a sheet").get_with("Range", &[Com::from(cell)]).expect("a cell");
                line += &format!(" {:?}={:?}", member(&cell, "Formula"), member(&cell, "Text"));
            }
            for table in list(member(&sheet, "ListObjects")) {
                line += &format!(" table {:?}", member(&table, "Name"));
            }
            for chart in list(sheet.call_member("ChartObjects", &[]).expect("charts")) {
                let series = member(&chart, "Chart").call_member("SeriesCollection", &[Com::I4(1)]).expect("a series");
                line += &format!(" chart {:?}", member(&series, "Formula"));
            }
            line += &format!(" formats {:?}", member(&member(&member(&sheet, "Cells"), "FormatConditions"), "Count"));
        }
        read.push(line);
    }
    for name in list(book.get("Names").expect("names")) {
        read.push(format!("{:?} {:?}", member(&name, "Name"), member(&name, "RefersTo")));
    }
    read
}

fn sheet_of(book: &Obj, name: &str) -> Obj {
    book.get("Worksheets")
        .and_then(|sheets| sheets.as_obj().expect("sheets").get_with("Item", &[Com::from(name)]))
        .expect("a sheet")
        .into_obj()
        .expect("a sheet")
}

fn cell(sheet: &Obj, address: &str) -> Obj {
    sheet.get_with("Range", &[Com::from(address)]).expect("a range").into_obj().expect("a range")
}

/// `Data` with the cells, `Calc` with formulas, a name, a chart and a conditional format that read them, and a very hidden `Deep`.
fn restorable_workbook(app: &Obj, path: &str, table: bool, protected: &[&str]) -> Obj {
    let books = app.get("Workbooks").expect("books");
    let book = books.call_member("Add", &[]).expect("a workbook").into_obj().expect("a workbook");
    let data = book
        .get("Worksheets")
        .and_then(|sheets| sheets.as_obj().expect("sheets").get_with("Item", &[Com::I4(1)]))
        .expect("a sheet")
        .into_obj()
        .expect("a sheet");
    data.put("Name", Com::from("Data")).expect("a name");
    let sheets = book.get("Worksheets").expect("sheets");
    for name in ["Calc", "Deep"] {
        let last = sheets.as_obj().expect("sheets").get_with("Item", &[sheets.member("Count").expect("a count")]).expect("the last");
        sheets.call_member("Add", &[Com::Missing, last]).and_then(|sheet| sheet.set_member("Name", Com::from(name))).expect("a sheet");
    }
    let (calc, deep) = (sheet_of(&book, "Calc"), sheet_of(&book, "Deep"));
    for (address, value) in [("A1", "Item"), ("B1", "Cost"), ("A2", "a"), ("A3", "b")] {
        cell(&data, address).put("Value2", Com::from(value)).expect("a value");
    }
    for (address, value) in [("B2", 20), ("B3", 30)] {
        cell(&data, address).put("Value2", Com::I4(value)).expect("a value");
    }
    book.get("Names").and_then(|names| names.call_member("Add", &[Com::from("Total"), Com::from("=Data!$B$2:$B$3")])).expect("a name");
    if table {
        let tables = data.get("ListObjects").expect("tables");
        let range = Com::from(cell(&data, "A1:B3"));
        tables
            .call_member("Add", &[Com::I4(1), range, Com::Missing, Com::I4(1)])
            .and_then(|table| table.set_member("Name", Com::from("Costs")))
            .expect("a table");
        cell(&calc, "C1").put("Formula", Com::from("=SUM(Costs[Cost])")).expect("a formula");
    }
    cell(&calc, "A1").put("Formula", Com::from("=Data!B2+Deep!A1")).expect("a formula");
    cell(&calc, "B1").put("Formula", Com::from("=SUM(Total)")).expect("a formula");
    // Alone protected, the table's sheet reads no other: what it reads across could not be put back.
    let reads = if protected == ["Data"] { "=B2" } else { "=Calc!B1" };
    cell(&data, "D1").put("Formula", Com::from(reads)).expect("a formula");
    cell(&deep, "A1").put("Formula", Com::from("=Calc!B1*2")).expect("a formula");
    cell(&calc, "A6")
        .get("FormatConditions")
        .and_then(|formats| formats.call_member("Add", &[Com::I4(2), Com::I4(0), Com::from("=Data!$B$2>1")]))
        .expect("a format");
    let chart = calc
        .call("ChartObjects", &[])
        .and_then(|charts| charts.call_member("Add", &[Com::I4(100), Com::I4(100), Com::I4(200), Com::I4(100)]))
        .expect("a chart");
    chart.member("Chart").and_then(|chart| chart.call_member("SetSourceData", &[Com::from(cell(&data, "A1:B3"))])).expect("chart data");
    deep.put("Visible", Com::I4(2)).expect("hidden");
    for name in protected {
        sheet_of(&book, name).call("Protect", &[Com::from("pw")]).expect("protected");
    }
    data.call("Activate", &[]).expect("in front");
    book.call("SaveAs", &[Com::from(path), Com::I4(51)]).expect("saved");
    book
}

#[test]
#[ignore = "starts Microsoft Excel; MIXDOG_TEST_LIVE_OFFICE=1"]
fn a_workbook_is_put_back_as_its_checkpoint_has_it_or_left_as_it_is() {
    if !live_office() {
        eprintln!("MIXDOG_TEST_LIVE_OFFICE is not 1: nothing was run");
        return;
    }
    let _apartment = Sta::enter().expect("an apartment");
    let dir = scratch("restore");
    let app = LiveApplications.create("Excel.Application").expect("Excel");
    app.put("DisplayAlerts", Com::Bool(false)).expect("no alerts");
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(app.get("Visible").expect("visible"), Com::Bool(false), "a new hidden instance");
        let every: &[&str] = &["Data", "Calc"];
        // A table's sheet is copied by itself, so what a protected sheet reads across it cannot be put back.
        const LOSS: &str = "read other cells in Calc (A6);";
        const REFUSED: &str = "was not put back";
        let cases = [
            ("plain", false, &[][..], ""),
            ("protected", false, every, ""),
            ("table", true, &["Deep"][..], LOSS),
            ("table-open", true, &[][..], LOSS),
            ("table-locked", true, &["Data"][..], LOSS),
            ("both", true, every, REFUSED),
        ];
        for (name, table, protected, said) in cases {
            for deleted in [false, true] {
                let path = dir.join(format!("{name}-{deleted}.xlsx")).to_string_lossy().into_owned();
                let checkpoint = dir.join(format!("{name}-{deleted}-cp.xlsx")).to_string_lossy().into_owned();
                let book = restorable_workbook(&app, &path, table, protected);
                let before = read_workbook(&book);
                book.call("SaveCopyAs", &[Com::from(checkpoint.as_str())]).expect("a checkpoint");
                if deleted {
                    sheet_of(&book, "Data").call("Delete", &[]).expect("deleted");
                } else {
                    sheet_of(&book, "Data").put("Name", Com::from("Renamed")).expect("renamed");
                }
                let damaged = read_workbook(&book);
                let windows = || book.get("Windows").and_then(|windows| windows.member("Count")).expect("windows");
                let shown = windows();
                let answer = restore_excel_checkpoint(&book, &checkpoint).map_or_else(|error| error.message().to_owned(), |()| String::new());
                assert!(answer.contains(said) && answer.is_empty() == said.is_empty(), "{name} {deleted}: {answer}");
                let mut expected = if said == REFUSED { damaged } else { before };
                if said == LOSS {
                    for line in &mut expected {
                        *line = line.replace(" formats I4(1)", " formats I4(0)");
                    }
                }
                assert_eq!(read_workbook(&book), expected, "{name} {deleted}");
                assert_eq!(windows(), shown, "{name} {deleted}: its window");
                book.call("Close", &[Com::Bool(false)]).expect("closed");
            }
        }
    }));
    app.call("Quit", &[]).expect("quit");
    drop(app);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    let _ = mixdog_fsio::remove_dir_all(&Unlaned, &dir);
}
