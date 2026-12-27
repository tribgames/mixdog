use mixdog_office_com::com::Obj;
use mixdog_office_com::com::fake::Fake;
use mixdog_office_com::format::EditContext;
use mixdog_office_com::format::FormatEditor;
use mixdog_office_com::office::Env;
use mixdog_office_com::office::ScriptedApplications;
use mixdog_office_com::platform::FakePlatform;
use mixdog_office_com::platform::FakeWindow;
use mixdog_office_com::platform::Platform;
use mixdog_office_com::ppt::edit::Editor;
use mixdog_office_com::ps::Value;
use mixdog_office_com::ps::json::to_json;
use mixdog_office_com::ps::payload;
use mixdog_office_com::state::ChartExcel;
use serde_json::Value as Json;
use serde_json::json;

// ---------------------------------------------------------------------------------------------------------------------
// The call log of an operation.

fn s(text: &str) -> Json {
    json!({"t": "str", "v": text})
}

fn i4(number: i32) -> Json {
    json!({"t": "i4", "v": number})
}

fn b(flag: bool) -> Json {
    json!({"t": "bool", "v": flag})
}

fn obj(id: u64) -> Json {
    json!({"t": "obj", "v": id})
}

fn empty() -> Json {
    json!({"t": "empty"})
}

#[derive(Default)]
struct Log {
    lines: Vec<Json>,
}

impl Log {
    fn push(&mut self, mut line: Json) {
        line["seq"] = json!(self.lines.len() + 1);
        self.lines.push(line);
    }

    fn get(&mut self, id: u64, member: &str, result: Json) {
        self.push(json!({"obj": id, "kind": "get", "member": member, "flags": 2, "args": [], "result": result}));
    }

    fn get_with(&mut self, id: u64, member: &str, args: Vec<Json>, result: Json) {
        self.push(json!({"obj": id, "kind": "get", "member": member, "flags": 3, "args": args, "result": result}));
    }

    fn get_fails(&mut self, id: u64, member: &str, message: &str) {
        let error =
            json!({"hresult": -2147352567_i64, "inner_hresult": -2147352567_i64, "message": message, "inner_message": message, "unknown_member": false});
        self.push(json!({"obj": id, "kind": "get", "member": member, "flags": 2, "args": [], "error": error}));
    }

    fn call(&mut self, id: u64, member: &str, args: Vec<Json>, result: Json) {
        self.push(json!({"obj": id, "kind": "call", "member": member, "flags": 3, "args": args, "result": result}));
    }

    fn put(&mut self, id: u64, member: &str, value: Json) {
        self.push(json!({"obj": id, "kind": "put", "member": member, "flags": 4, "args": [], "value": value, "result": empty()}));
    }

    fn next(&mut self, id: u64, result: Json) {
        self.push(json!({"obj": id, "kind": "enum-next", "member": "", "flags": 0, "args": [], "result": result}));
    }

    fn end_of_enumeration(&mut self, id: u64) {
        self.push(json!({"obj": id, "kind": "enum-next", "member": "", "flags": 0, "args": [], "result": null}));
    }

    fn fake(&self) -> Fake {
        Fake::from_lines(&self.lines.iter().map(Json::to_string).collect::<Vec<_>>().join("\n"))
    }

    /// `$presentation.Slides.Item(slide)`: the slide is object `id`, the slides object 2.
    fn slide(&mut self, slide: i32, id: u64) {
        self.get(1, "Slides", obj(2));
        self.get_with(2, "Item", vec![i4(slide)], obj(id));
    }

    /// `$slide.Shapes.Item(shape)`: the shapes are object `shapes`, the shape object `id`.
    fn shape(&mut self, slide_id: u64, shape: i32, shapes: u64, id: u64) {
        self.get(slide_id, "Shapes", obj(shapes));
        self.get_with(shapes, "Item", vec![i4(shape)], obj(id));
    }
}

fn request(value: &Json) -> Value {
    payload::parse_payload(&value.to_string()).expect("a request")
}

fn text_of(value: &Value) -> String {
    to_json(value, 20)
}

struct World {
    platform: FakePlatform,
    applications: ScriptedApplications,
}

impl World {
    fn new() -> World {
        World { platform: FakePlatform::new(), applications: ScriptedApplications::new() }
    }

    fn env(&self) -> Env<'_> {
        Env { platform: &self.platform, applications: &self.applications }
    }
}

/// One operation through the editor over the fake: the record it answers as text, or the refusal's message.
fn apply_in(world: &World, document: &Obj, op: &Json, allow_ui_activation: bool) -> Result<String, String> {
    apply_tracking(world, &mut ChartExcel::default(), document, op, allow_ui_activation)
}

fn apply_tracking(world: &World, chart_excel: &mut ChartExcel, document: &Obj, op: &Json, allow_ui_activation: bool) -> Result<String, String> {
    let mut context = EditContext { env: world.env(), chart_excel };
    Editor
        .apply_operation(&mut context, document, &request(op), false, allow_ui_activation)
        .map(|record| record.map_or_else(String::new, |record| text_of(&record)))
        .map_err(|error| error.message().to_owned())
}

fn apply(fake: &Fake, op: &Json) -> Result<String, String> {
    apply_in(&World::new(), &fake.object(1), op, true)
}

// ---------------------------------------------------------------------------------------------------------------------
// The registry.

// ---------------------------------------------------------------------------------------------------------------------
// Text.

#[test]
fn replace_text_rewrites_only_the_matched_characters_and_counts_shapes() {
    let mut log = Log::default();
    log.get(1, "Slides", obj(2));
    log.next(2, obj(3));
    log.end_of_enumeration(2);
    log.get(3, "HasNotesPage", b(false));
    log.get(3, "Shapes", obj(4));
    log.next(4, obj(5));
    log.end_of_enumeration(4);
    log.get(5, "HasTextFrame", b(true));
    log.get(5, "TextFrame", obj(6));
    log.get(6, "HasText", b(true));
    log.get(5, "TextFrame", obj(6));
    log.get(6, "TextRange", obj(7));
    log.get(7, "Text", s("Hello world, hello world"));
    // From the last match to the first: Characters(start + 1, length).
    log.call(7, "Characters", vec![i4(20), i4(5)], obj(8));
    log.put(8, "Text", s("there"));
    log.call(7, "Characters", vec![i4(7), i4(5)], obj(9));
    log.put(9, "Text", s("there"));
    let fake = log.fake();
    let answer = apply(&fake, &json!({"op": "replace_text", "find": "world", "replace": "there"}));
    assert_eq!(answer, Ok("{\"op\":\"replace_text\",\"changed\":true,\"count\":2,\"shapes\":1}".to_owned()));
    fake.finish();
}

// ---------------------------------------------------------------------------------------------------------------------
// Slides.

// ---------------------------------------------------------------------------------------------------------------------
// Footer.

// ---------------------------------------------------------------------------------------------------------------------
// Charts.

// ---------------------------------------------------------------------------------------------------------------------
// Tables.

// ---------------------------------------------------------------------------------------------------------------------
// Chart data.

/// The same, in the Excel whose window is `hwnd`.
fn chart_data_written_in(log: &mut Log, chart_type: i32, hwnd: i32) {
    log.slide(1, 3);
    log.shape(3, 1, 4, 5);
    log.get(5, "HasChart", b(true));
    log.get(5, "Chart", obj(6));
    log.call(6, "SeriesCollection", vec![], obj(7));
    log.get(7, "Count", i4(0));
    log.get(6, "ChartData", obj(8));
    log.call(8, "Activate", vec![], empty());
    log.get(8, "Workbook", obj(9));
    log.get(9, "Worksheets", obj(10));
    log.get(10, "Count", i4(1));
    log.get_with(10, "Item", vec![i4(1)], obj(11));
    log.get(11, "Cells", obj(12));
    log.call(12, "Clear", vec![], empty());
    log.call(11, "Range", vec![s("A1:B2")], obj(13));
    log.put(13, "Value2", json!({"t": "array", "dims": [[0, 2], [0, 2]], "data": [s("Category"), s("A"), s("S"), i4(1)]}));
    log.get(11, "Name", s("Sheet1"));
    log.call(6, "SetSourceData", vec![s("='Sheet1'!$A$1:$B$2"), i4(2)], empty());
    log.get(9, "Application", obj(14));
    log.get(14, "Hwnd", i4(hwnd));
    log.call(6, "Refresh", vec![], empty());
    log.call(6, "Axes", vec![i4(1), i4(1)], obj(15));
    log.put(15, "CategoryType", i4(2));
    log.put(15, "TickLabelPosition", i4(4));
    log.get(15, "TickLabels", obj(16));
    log.put(16, "Orientation", i4(0));
    log.call(6, "SeriesCollection", vec![], obj(7));
    log.get(7, "Count", i4(1));
    log.call(6, "SeriesCollection", vec![], obj(7));
    log.get_with(7, "Item", vec![i4(1)], obj(17));
    log.call(9, "Close", vec![b(true)], empty());
    log.get(6, "ChartType", i4(chart_type));
}

/// The calls after the chart's own fields: the data sheet closed and the points' colours (none given).
fn chart_data_closed(log: &mut Log) {
    chart_data_closed_in(log, 1);
}

/// The same, with `workbooks` left in the Excel; an empty one is told to quit.
fn chart_data_closed_in(log: &mut Log, workbooks: i32) {
    log.get(6, "ChartData", obj(8));
    log.get(8, "Workbook", obj(9));
    log.get(9, "Application", obj(14));
    log.call(6, "SeriesCollection", vec![], obj(7));
    log.get(7, "Count", i4(1));
    log.call(9, "Close", vec![b(true)], empty());
    log.get(14, "Workbooks", obj(19));
    log.get(19, "Count", i4(workbooks));
    if workbooks == 0 {
        log.get(14, "Hwnd", i4(CHART_WINDOW));
        log.put(14, "DisplayAlerts", b(false));
        log.call(14, "Quit", vec![], empty());
    }
    log.call(6, "SeriesCollection", vec![], obj(7));
    log.get(7, "Count", i4(1));
}

fn chart_data_op(extra: Json) -> Json {
    let mut op = json!({"op": "set_chart_data", "slide": 1, "shape": 1, "categories": ["A"], "series": [{"name": "S", "values": [1]}]});
    for (key, value) in extra.as_object().expect("fields") {
        op[key] = value.clone();
    }
    op
}

// ---------------------------------------------------------------------------------------------------------------------
// The Excel of a chart and the Excel of the user.

const CHART_WINDOW: i32 = 77;
const CHART_EXCEL: i32 = 700;
const USERS_EXCEL: i32 = 800;

/// A world where the chart's Excel and the user's both start after the edit has begun.
fn two_excels() -> World {
    let world = World::new();
    let mut window = FakeWindow::new(i64::from(CHART_WINDOW), CHART_EXCEL, "XLMAIN", "Chart in Microsoft PowerPoint");
    window.visible = false;
    world.platform.add_window(window);
    world.platform.add_process_after_listings(2, CHART_EXCEL, "EXCEL", 1_000);
    world.platform.add_process_after_listings(2, USERS_EXCEL, "EXCEL", 1_001);
    world
}

/// The question of the session's cleanup: how many workbooks the chart's Excel holds.
fn workbooks_counted(log: &mut Log, workbooks: i32) {
    log.get(14, "Workbooks", obj(19));
    log.get(19, "Count", i4(workbooks));
}

#[test]
fn an_excel_the_user_starts_during_a_chart_edit_is_not_the_edits_to_end() {
    let world = two_excels();
    let mut log = Log::default();
    chart_data_written_in(&mut log, 51, CHART_WINDOW);
    chart_data_closed_in(&mut log, 0);
    log.get_fails(14, "Workbooks", "The object invoked has disconnected from its clients.");
    let fake = log.fake();
    let mut chart_excel = ChartExcel::default();
    apply_tracking(&world, &mut chart_excel, &fake.object(1), &chart_data_op(json!({})), true).expect("edited");
    assert_eq!(chart_excel.process_ids(), [CHART_EXCEL], "only the process of the chart workbook's own application");
    chart_excel.close(true, &world.env());
    assert!(world.platform.process_exists(USERS_EXCEL), "the user's Excel is still running");
    fake.finish();
}

#[test]
fn a_chart_edit_that_fails_half_way_ends_only_its_own_empty_excel() {
    let world = two_excels();
    let mut log = Log::default();
    chart_data_written_in(&mut log, 57, CHART_WINDOW);
    workbooks_counted(&mut log, 0);
    log.put(14, "DisplayAlerts", b(false));
    log.call(14, "Quit", vec![], empty());
    let fake = log.fake();
    let mut chart_excel = ChartExcel::default();
    apply_tracking(&world, &mut chart_excel, &fake.object(1), &chart_data_op(json!({"categoryOrder": "sideways"})), true).expect_err("refused");
    chart_excel.close(true, &world.env());
    assert!(world.platform.process_exists(USERS_EXCEL), "the user's Excel is still running");
    fake.finish();
}

#[test]
fn a_file_the_user_opened_in_the_charts_excel_keeps_that_excel_running() {
    for fails in [false, true] {
        let world = two_excels();
        let mut log = Log::default();
        chart_data_written_in(&mut log, if fails { 57 } else { 51 }, CHART_WINDOW);
        if !fails {
            chart_data_closed(&mut log);
        }
        workbooks_counted(&mut log, 1);
        let fake = log.fake();
        let mut chart_excel = ChartExcel::default();
        let op = chart_data_op(if fails { json!({"categoryOrder": "sideways"}) } else { json!({}) });
        assert_eq!(apply_tracking(&world, &mut chart_excel, &fake.object(1), &op, true).is_err(), fails);
        chart_excel.close(true, &world.env());
        assert!(world.platform.process_exists(CHART_EXCEL), "neither quit nor killed with the user's file in it");
        fake.finish();
    }
}
