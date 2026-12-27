use std::any::Any;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::rc::Rc;

use mixdog_office_com::com::Call;
use mixdog_office_com::com::ComError;
use mixdog_office_com::com::ComObject;
use mixdog_office_com::com::DISP_E_MEMBERNOTFOUND;
use mixdog_office_com::com::ItemSource;
use mixdog_office_com::com::Kind;
use mixdog_office_com::com::Obj;
use mixdog_office_com::com::Value as Com;
use mixdog_office_com::excel::edit::Editor;
use mixdog_office_com::format::EditContext;
use mixdog_office_com::format::FormatEditor;
use mixdog_office_com::office::Env;
use mixdog_office_com::office::ScriptedApplications;
use mixdog_office_com::platform::FakePlatform;
use mixdog_office_com::ps::json::to_json;
use mixdog_office_com::ps::payload;
use mixdog_office_com::state::ChartExcel;

// ---------------------------------------------------------------------------------------------------------------------
// The scripted workbook.

type Answer = Box<dyn Fn(&str, &Call<'_>) -> Option<Result<Com, ComError>>>;

/// What every object of the tree shares: the log, the answers, how many items a collection holds.
struct Shared {
    log: RefCell<Vec<String>>,
    answer: Answer,
    items: HashMap<String, usize>,
    next_id: Cell<u64>,
}

struct Node {
    id: u64,
    path: String,
    shared: Rc<Shared>,
}

struct Items(VecDeque<Com>);

impl ItemSource for Items {
    fn next_item(&mut self) -> Result<Option<Com>, ComError> {
        Ok(self.0.pop_front())
    }
}

fn failure(message: &str) -> ComError {
    ComError { hresult: -2_146_827_284, inner_hresult: -2_146_827_284, message: message.to_owned(), inner_message: message.to_owned(), unknown_member: false }
}

fn child(shared: &Rc<Shared>, path: String) -> Com {
    let id = shared.next_id.get() + 1;
    shared.next_id.set(id);
    Com::Dispatch(Obj::new(Rc::new(Node { id, path, shared: shared.clone() })))
}

/// A value as a log line shows it.
fn show(value: &Com) -> String {
    match value {
        Com::Str(text) => format!("\"{text}\""),
        Com::I4(n) => format!("i4:{n}"),
        Com::R4(n) => format!("r4:{n}"),
        Com::R8(n) => format!("r8:{n}"),
        Com::Bool(flag) => flag.to_string(),
        Com::Null => "null".to_owned(),
        Com::Empty => "empty".to_owned(),
        Com::Missing => "missing".to_owned(),
        Com::Dispatch(object) => format!("<{}>", object.identity_key()),
        Com::Array(array) => match array.rows() {
            Some(rows) => {
                let lines: Vec<String> = rows.iter().map(|row| row.iter().map(|cell| show(cell)).collect::<Vec<_>>().join("|")).collect();
                format!("array[{}x{}]{{{}}}", rows.len(), rows.first().map_or(0, Vec::len), lines.join(";"))
            }
            None => "array".to_owned(),
        },
        other => format!("{other:?}"),
    }
}

impl ComObject for Node {
    fn invoke(&self, call: &Call<'_>) -> Result<Com, ComError> {
        let args: Vec<String> = call.args.iter().map(show).collect();
        let here = match call.kind {
            Kind::Call => format!("{}.{}({})", self.path, call.member, args.join(", ")),
            Kind::Get if !args.is_empty() => format!("{}.{}({})", self.path, call.member, args.join(", ")),
            _ => format!("{}.{}", self.path, call.member),
        };
        let line = match (call.kind, call.value) {
            (Kind::Put | Kind::PutRef, Some(value)) => format!("put {here} = {}", show(value)),
            (kind, _) => format!("{} {here}", kind.name()),
        };
        self.shared.log.borrow_mut().push(line);
        match (self.shared.answer)(&here, call) {
            Some(answer) => answer,
            None if matches!(call.kind, Kind::Put | Kind::PutRef) => Ok(Com::Empty),
            None => Ok(child(&self.shared, here)),
        }
    }

    fn enum_open(&self) -> Result<Box<dyn ItemSource>, ComError> {
        let count = self.shared.items.get(&self.path).copied().unwrap_or(0);
        Ok(Box::new(Items((0..count).map(|at| child(&self.shared, format!("{}[{at}]", self.path))).collect())))
    }

    fn same_object(&self, other: &dyn ComObject) -> bool {
        other.as_any().downcast_ref::<Node>().is_some_and(|node| node.id == self.id)
    }

    fn identity_key(&self) -> String {
        self.path.clone()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A workbook whose objects answer through `answer` (`None` makes a child object of the path) and enumerate `items` entries.
struct Book {
    shared: Rc<Shared>,
    book: Obj,
}

impl Book {
    fn new(items: &[(&str, usize)], answer: impl Fn(&str, &Call<'_>) -> Option<Result<Com, ComError>> + 'static) -> Book {
        let shared = Rc::new(Shared {
            log: RefCell::new(Vec::new()),
            answer: Box::new(answer),
            items: items.iter().map(|(path, count)| ((*path).to_owned(), *count)).collect(),
            next_id: Cell::new(1),
        });
        let book = child(&shared, "Book".to_owned()).into_obj().expect("an object");
        Book { shared, book }
    }

    fn log(&self) -> Vec<String> {
        self.shared.log.borrow().clone()
    }

    /// Runs one operation: its record as the compact JSON the host writes, or its refusal.
    fn run(&self, op: &str) -> Result<String, String> {
        let platform = FakePlatform::new();
        let applications = ScriptedApplications::new();
        let mut chart_excel = ChartExcel::default();
        let mut context = EditContext { env: Env { platform: &platform, applications: &applications }, chart_excel: &mut chart_excel };
        let op = payload::parse_payload(op).expect("an operation");
        Editor
            .apply_operation(&mut context, &self.book, &op, false, false)
            .map(|record| to_json(&record.expect("the operation answers a record"), 6))
            .map_err(|error| error.message().to_owned())
    }
}

/// A workbook whose sheet is called `Data` and whose every other answer is a child object.
fn plain() -> Book {
    Book::new(&[], |path, _| (path == "Book.ActiveSheet.Name").then(|| Ok(Com::Str("Data".to_owned()))))
}

fn lines_with(log: &[String], needle: &str) -> Vec<String> {
    log.iter().filter(|line| line.contains(needle)).cloned().collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// The registry and the refusals that need no workbook.

#[test]
fn worksheet_names_are_refused_with_the_five_texts() {
    let book = plain();
    let long = "a".repeat(32);
    let cases: Vec<(String, String)> = vec![
        ("  ".to_owned(), "add_sheet requires name".to_owned()),
        (long, "Worksheet names are limited to 31 characters".to_owned()),
        ("a/b".to_owned(), "Worksheet names cannot contain : \\ / ? * [ ] \u{2014} \"a/b\" has /".to_owned()),
        ("'x".to_owned(), "Worksheet names cannot start or end with an apostrophe: 'x".to_owned()),
        ("History".to_owned(), "History is reserved by Excel and cannot name a worksheet".to_owned()),
    ];
    for (name, message) in cases {
        let op = serde_json::json!({"op": "add_sheet", "name": name}).to_string();
        assert_eq!(book.run(&op), Err(message), "{name}");
    }
    assert!(book.log().is_empty(), "no COM call before the name is accepted: {:?}", book.log());
}

#[test]
fn defined_names_are_refused_with_the_four_texts() {
    let book = plain();
    let cases = [
        ("my name", "Excel refuses the defined name \"my name\": it contains a space; use an underscore (my_name)."),
        ("1abc", "Excel refuses the defined name \"1abc\": it must start with a letter, underscore, or backslash."),
        ("a-b", "Excel refuses the defined name \"a-b\": use letters, digits, underscores, or periods."),
        ("AB12", "Excel refuses the defined name \"AB12\": Excel reads it as a cell reference, not a name."),
        ("r", "Excel refuses the defined name \"r\": Excel reads it as a cell reference, not a name."),
    ];
    for (name, message) in cases {
        let op = serde_json::json!({"op": "define_name", "name": name, "refersTo": "A1"}).to_string();
        assert_eq!(book.run(&op), Err(message.to_owned()), "{name}");
    }
    assert!(book.log().is_empty(), "{:?}", book.log());
}

// ---------------------------------------------------------------------------------------------------------------------
// Sheets.

#[test]
fn a_sheet_is_appended_after_the_last_one() {
    let book = Book::new(&[], |path, _| match path {
        "Book.Worksheets.Count" => Some(Ok(Com::I4(3))),
        p if p.contains("Worksheets.Add") && p.ends_with(".Name") => Some(Ok(Com::Str("Report".to_owned()))),
        _ => None,
    });
    let record = book.run(r#"{"op":"add_sheet","name":" Report "}"#).expect("the sheet is added");
    assert_eq!(record, r#"{"op":"add_sheet","changed":true,"sheet":"Report"}"#);
    let log = book.log();
    assert!(log.contains(&"call Book.Worksheets.Add(missing, <Book.Worksheets.Item(i4:3)>)".to_owned()), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with(".Name = \"Report\"") && line.starts_with("put ")), "{log:?}");
}

#[test]
fn a_sheet_that_is_not_there_names_the_sheets_that_are() {
    let book = Book::new(&[("Book.Worksheets", 2)], |path, call| {
        if path.starts_with("Book.Worksheets.Item(") && call.kind == Kind::Get {
            return Some(Err(ComError {
                hresult: DISP_E_MEMBERNOTFOUND,
                inner_hresult: DISP_E_MEMBERNOTFOUND,
                message: "no such sheet".to_owned(),
                inner_message: String::new(),
                unknown_member: false,
            }));
        }
        match path {
            "Book.Worksheets[0].Name" => Some(Ok(Com::Str("Alpha".to_owned()))),
            "Book.Worksheets[1].Name" => Some(Ok(Com::Str("Beta".to_owned()))),
            _ => None,
        }
    });
    assert_eq!(
        book.run(r#"{"op":"clear_cell","sheet":"Gamma","cell":"A1"}"#),
        Err("Worksheet not found: Gamma. Available sheets: Alpha, Beta. Add it with add_sheet or target an existing sheet.".to_owned())
    );
}

#[test]
fn a_protected_sheet_keeps_what_it_still_allows() {
    let book = plain();
    book.run(r#"{"op":"protect_sheet","password":"pw","allowFormattingCells":true,"allowSorting":true}"#).expect("protected");
    assert_eq!(
        lines_with(&book.log(), ".Protect("),
        vec!["call Book.ActiveSheet.Protect(\"pw\", true, true, true, false, true, false, false, false, false, false, false, false, true, false)".to_owned()]
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// Values.

#[test]
fn a_text_excel_would_type_as_a_date_is_put_back_as_text_under_the_old_format() {
    let book = Book::new(&[], |path, call| match path {
        "Book.ActiveSheet.Range(\"A1\").NumberFormat" if call.kind == Kind::Get => Some(Ok(Com::Str("General".to_owned()))),
        // Excel read "1-2" as the second of January.
        "Book.ActiveSheet.Range(\"A1\").Value2" if call.kind == Kind::Get => Some(Ok(Com::R8(46_024.0))),
        _ => None,
    });
    assert_eq!(book.run(r#"{"op":"set_cell","cell":"A1","value":"1-2"}"#), Ok(r#"{"op":"set_cell","changed":true}"#.to_owned()));
    let a1 = "Book.ActiveSheet.Range(\"A1\")";
    assert_eq!(
        book.log(),
        vec![
            "get Book.ActiveSheet".to_owned(),
            format!("get {a1}"),
            format!("get {a1}.NumberFormat"),
            format!("put {a1}.Value2 = array[1x1]{{\"1-2\"}}"),
            format!("get {a1}.Value2"),
            format!("put {a1}.NumberFormat = \"General\""),
            format!("put {a1}.Value2 = array[1x1]{{\"'1-2\"}}"),
        ]
    );
}

#[test]
fn a_text_that_stays_text_is_not_read_back_and_numbers_go_in_as_doubles() {
    let book = plain();
    book.run(r#"{"op":"set_cell","cell":"B2","value":"abc"}"#).expect("text");
    book.run(r#"{"op":"set_cell","cell":"B3","value":5}"#).expect("number");
    book.run(r#"{"op":"set_cell","cell":"B4","value":true}"#).expect("boolean");
    book.run(r#"{"op":"set_cell","cell":"B5"}"#).expect("cleared");
    let puts: Vec<String> = book.log().into_iter().filter(|line| line.contains("Value2") || line.contains("ClearContents")).collect();
    assert_eq!(
        puts,
        vec![
            "put Book.ActiveSheet.Range(\"B2\").Value2 = array[1x1]{\"abc\"}".to_owned(),
            "put Book.ActiveSheet.Range(\"B3\").Value2 = array[1x1]{r8:5}".to_owned(),
            "put Book.ActiveSheet.Range(\"B4\").Value2 = array[1x1]{true}".to_owned(),
            "call Book.ActiveSheet.Range(\"B5\").ClearContents()".to_owned(),
        ]
    );
    assert!(lines_with(&book.log(), "NumberFormat").is_empty());
}

#[test]
fn a_block_that_fills_its_range_goes_in_as_one_array() {
    let book = Book::new(&[], |path, _| {
        if path.ends_with(".Rows.Count") || path.ends_with(".Columns.Count") {
            return Some(Ok(Com::I4(2)));
        }
        None
    });
    let record = book.run(r#"{"op":"set_range","range":"A1:B2","values":[["a",1],["b",2]]}"#).expect("the block goes in");
    assert_eq!(record, r#"{"op":"set_range","changed":true}"#);
    assert_eq!(lines_with(&book.log(), "Value2"), vec!["put Book.ActiveSheet.Range(\"A1:B2\").Value2 = array[2x2]{\"a\"|r8:1;\"b\"|r8:2}".to_owned()]);
}

#[test]
fn rows_of_uneven_length_write_only_the_cells_they_name() {
    let book = Book::new(&[], |path, _| {
        if path.ends_with(".Rows.Count") || path.ends_with(".Columns.Count") {
            return Some(Ok(Com::I4(2)));
        }
        None
    });
    book.run(r#"{"op":"set_range","range":"A1:B2","values":[["a",1],["b"]]}"#).expect("the cells go in");
    let writes = lines_with(&book.log(), ".Value2 = ");
    assert_eq!(writes.len(), 3, "{writes:?}");
    assert!(writes[2].contains("Cells.Item(i4:2, i4:1)") && writes[2].ends_with("array[1x1]{\"b\"}"), "{writes:?}");
}

#[test]
fn a_row_appended_to_an_empty_sheet_is_row_one_and_copies_no_format() {
    let book = Book::new(&[], |path, _| match path {
        "Book.ActiveSheet.UsedRange.Row" => Some(Ok(Com::I4(1))),
        "Book.ActiveSheet.UsedRange.Rows.Count" | "Book.ActiveSheet.UsedRange.Count" => Some(Ok(Com::I4(1))),
        "Book.ActiveSheet.UsedRange.Value2" => Some(Ok(Com::Empty)),
        _ => None,
    });
    assert_eq!(book.run(r#"{"op":"append_row","values":["x"]}"#), Ok(r#"{"op":"append_row","changed":true,"row":1}"#.to_owned()));
    assert!(lines_with(&book.log(), ".Copy(").is_empty());
}

// ---------------------------------------------------------------------------------------------------------------------
// Styles.

#[test]
fn a_colour_format_a_korean_excel_refuses_is_written_in_its_colour_names() {
    // The UI language is read once per thread, so the test runs on a thread of its own.
    std::thread::spawn(|| {
        let book = Book::new(&[], |path, call| {
            if let (Kind::Put, Some(Com::Str(format))) = (call.kind, call.value) {
                if path.ends_with(".NumberFormat") && format.contains("[Red]") {
                    return Some(Err(failure("Unable to set the NumberFormat property of the Range class")));
                }
            }
            path.ends_with("LanguageID(i4:2)").then(|| Ok(Com::I4(1042)))
        });
        book.run(r##"{"op":"set_style","cell":"A1","properties":{"numberFormat":"#,##0;[Red]-#,##0"}}"##).expect("the format is set");
        assert_eq!(
            lines_with(&book.log(), "NumberFormat"),
            vec![
                "put Book.ActiveSheet.Range(\"A1\").NumberFormat = \"#,##0;[Red]-#,##0\"".to_owned(),
                "put Book.ActiveSheet.Range(\"A1\").NumberFormat = \"#,##0;[\u{BE68}\u{AC15}]-#,##0\"".to_owned(),
            ]
        );
    })
    .join()
    .expect("the test body");
}

// ---------------------------------------------------------------------------------------------------------------------
// Rows and columns.

// ---------------------------------------------------------------------------------------------------------------------
// Drawings and charts.

#[test]
fn a_bar_chart_is_drawn_top_down_with_its_title_and_the_codes_of_its_kind() {
    let book = Book::new(&[], |path, _| match path {
        p if p.ends_with(".SeriesCollection().Count") => Some(Ok(Com::I4(1))),
        p if p.ends_with(".Points().Count") => Some(Ok(Com::I4(3))),
        p if p.contains("AddChart2") && p.ends_with(").Name") => Some(Ok(Com::Str("Chart 1".to_owned()))),
        _ => None,
    });
    let record = book.run(r#"{"op":"add_chart","chartType":"bar","range":"A1:B4","title":"Sales","showValues":true}"#).expect("a chart");
    assert_eq!(record, r#"{"op":"add_chart","changed":true,"name":"Chart 1","series":1,"categories":3}"#);
    let log = book.log();
    assert!(log.contains(&"call Book.ActiveSheet.Shapes.AddChart2(i4:-1, i4:57, r4:300, r4:20, r4:480, r4:280)".to_owned()), "{log:?}");
    assert!(log.iter().any(|line| line.contains(".SetSourceData(<Book.ActiveSheet.Range(\"A1:B4\")>, i4:2)")), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with(".ChartTitle.Text = \"Sales\"")), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with(".Axes(i4:1).ReversePlotOrder = true")), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with(".Axes(i4:1).Crosses = i4:2")), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with(".HasLegend = false")), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with(".ChartGroups(i4:1).GapWidth = i4:90")), "{log:?}");
}

// ---------------------------------------------------------------------------------------------------------------------
// Data.

fn sortable(hidden_row: Option<i32>, merged: bool) -> Book {
    Book::new(&[], move |path, _| {
        let target = "Book.ActiveSheet.Range(\"A1:B3\")";
        match path {
            p if p == format!("{target}.Columns.Count") => Some(Ok(Com::I4(2))),
            p if p == format!("{target}.Rows.Count") => Some(Ok(Com::I4(3))),
            p if p == format!("{target}.Column") => Some(Ok(Com::I4(1))),
            "Book.ActiveSheet.Columns(\"Z\").Column" => Some(Ok(Com::I4(26))),
            p if p.ends_with(".Hidden") => Some(Ok(Com::Bool(hidden_row.is_some_and(|row| p.contains(&format!("Rows(i4:{row})")))))),
            p if p.contains(".Rows(i4:") && p.ends_with(").Row") => Some(Ok(Com::I4(hidden_row.unwrap_or(0)))),
            p if p == format!("{target}.MergeCells") => Some(Ok(Com::Bool(merged))),
            _ => None,
        }
    })
}

#[test]
fn a_sort_is_refused_over_a_hidden_row_a_merged_cell_or_a_key_the_range_does_not_cover() {
    assert_eq!(
        sortable(Some(2), false).run(r#"{"op":"sort_range","range":"A1:B3"}"#),
        Err("XLSX sort_range would move values under hidden row 2, leaving a different record withheld. Show them first with set_row_visibility visible: true, or sort a range without them.".to_owned())
    );
    assert_eq!(
        sortable(None, true).run(r#"{"op":"sort_range","range":"A1:B3"}"#),
        Err("XLSX sort_range cannot move rows through a merged cell in A1:B3; Excel refuses the same sort. Unmerge them first with unmerge_cells.".to_owned())
    );
    assert_eq!(
        sortable(None, false).run(r#"{"op":"sort_range","range":"A1:B3","by":"Z"}"#),
        Err("XLSX sort_range by \"Z\" is outside A1:B3; name a column the range covers.".to_owned())
    );
}

#[test]
fn a_sort_passes_the_key_the_order_and_the_header_flag() {
    let book = sortable(None, false);
    assert_eq!(
        book.run(r#"{"op":"sort_range","range":"A1:B3","order":"Descending","hasHeader":false}"#),
        Ok(r#"{"op":"sort_range","changed":true,"range":"A1:B3","order":"desc"}"#.to_owned())
    );
    assert_eq!(
        lines_with(&book.log(), ".Sort("),
        vec![
            "call Book.ActiveSheet.Range(\"A1:B3\").Sort(<Book.ActiveSheet.Range(\"A1:B3\").Columns(i4:1)>, i4:2, null, null, i4:1, null, i4:1, i4:2)"
                .to_owned()
        ]
    );
}

#[test]
fn a_validation_list_is_passed_bare_and_a_range_of_cells_as_a_formula() {
    let book = plain();
    book.run(r#"{"op":"add_validation","range":"A1","formula1":"\"a,b,c\""}"#).expect("a list");
    book.run(r#"{"op":"add_validation","range":"A1","formula1":"$A$1:$A$9"}"#).expect("a range");
    book.run(r#"{"op":"add_validation","range":"A1","type":"whole","operator":"between","formula1":"1","formula2":"9"}"#).expect("a bound");
    book.run(r#"{"op":"add_validation","range":"A1","type":"custom","formula1":"A1>0"}"#).expect("a rule");
    let adds = lines_with(&book.log(), ".Validation.Add(");
    let tail = |line: &String| line.rsplit_once(".Validation.Add(").map(|(_, rest)| rest.to_owned()).unwrap_or_default();
    assert_eq!(
        adds.iter().map(tail).collect::<Vec<_>>(),
        vec![
            "i4:3, i4:1, i4:1, \"a,b,c\")".to_owned(),
            "i4:3, i4:1, i4:1, \"=$A$1:$A$9\")".to_owned(),
            "i4:1, i4:1, i4:1, \"1\", \"9\")".to_owned(),
            "i4:7, i4:1, i4:1, \"=A1>0\")".to_owned(),
        ]
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// The window.

// ---------------------------------------------------------------------------------------------------------------------
// Printing.
