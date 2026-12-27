use std::any::Any;
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mixdog_office_com::com::Call;
use mixdog_office_com::com::ComError;
use mixdog_office_com::com::ComObject;
use mixdog_office_com::com::ItemSource;
use mixdog_office_com::com::Kind;
use mixdog_office_com::com::Obj;
use mixdog_office_com::com::Value as Com;
use mixdog_office_com::format::EditContext;
use mixdog_office_com::format::FormatEditor;
use mixdog_office_com::office::Env;
use mixdog_office_com::office::ScriptedApplications;
use mixdog_office_com::platform::FakePlatform;
use mixdog_office_com::ps::Value;
use mixdog_office_com::ps::json::to_json;
use mixdog_office_com::ps::payload;
use mixdog_office_com::state::ChartExcel;
use mixdog_office_com::word::Editor;

// ---------------------------------------------------------------------------------------------------------------------
// The scripted object model.

type Method = Rc<dyn Fn(&[Com]) -> Result<Com, ComError>>;

fn failure(message: &str, unknown_member: bool) -> ComError {
    ComError { hresult: -2_147_352_567, inner_hresult: -2_147_352_567, message: message.to_owned(), inner_message: message.to_owned(), unknown_member }
}

struct Mock {
    id: u64,
    log: Rc<RefCell<Vec<String>>>,
    members: RefCell<HashMap<String, Com>>,
    items: Option<Vec<Com>>,
    methods: HashMap<String, Method>,
}

struct Walk {
    items: Vec<Com>,
    at: usize,
}

impl ItemSource for Walk {
    fn next_item(&mut self) -> Result<Option<Com>, ComError> {
        let next = self.items.get(self.at).cloned();
        self.at += 1;
        Ok(next)
    }
}

fn spelled(args: &[Com]) -> String {
    let parts: Vec<String> = args.iter().map(|arg| format!("{arg:?}")).collect();
    if parts.is_empty() { String::new() } else { format!("({})", parts.join(",")) }
}

impl ComObject for Mock {
    fn invoke(&self, call: &Call<'_>) -> Result<Com, ComError> {
        if call.kind == Kind::Put {
            let value = call.value.cloned().unwrap_or(Com::Null);
            self.log.borrow_mut().push(format!("{}.{}={value:?}", self.id, call.member));
            self.members.borrow_mut().insert(call.member.to_owned(), value);
            return Ok(Com::Null);
        }
        self.log.borrow_mut().push(format!("{}.{}{}", self.id, call.member, spelled(call.args)));
        if let Some(method) = self.methods.get(call.member) {
            return method(call.args);
        }
        if let Some(items) = &self.items {
            if call.member == "Count" && call.args.is_empty() {
                return Ok(Com::I4(items.len() as i32));
            }
            if call.member == "Item" {
                let at = match call.args.first() {
                    Some(Com::I4(number)) => i64::from(*number),
                    _ => 0,
                };
                return usize::try_from(at - 1)
                    .ok()
                    .and_then(|at| items.get(at))
                    .cloned()
                    .ok_or_else(|| failure("The requested member of the collection does not exist.", false));
            }
        }
        self.members.borrow().get(call.member).cloned().ok_or_else(|| failure("unknown member", true))
    }

    fn enum_open(&self) -> Result<Box<dyn ItemSource>, ComError> {
        self.log.borrow_mut().push(format!("{}.(enumerate)", self.id));
        Ok(Box::new(Walk { items: self.items.clone().unwrap_or_default(), at: 0 }))
    }

    fn same_object(&self, other: &dyn ComObject) -> bool {
        other.as_any().downcast_ref::<Mock>().is_some_and(|other| other.id == self.id)
    }

    fn identity_key(&self) -> String {
        format!("mock:{}", self.id)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone)]
struct World {
    log: Rc<RefCell<Vec<String>>>,
    ids: Rc<Cell<u64>>,
}

struct Builder {
    mock: Mock,
}

impl World {
    fn new() -> World {
        World { log: Rc::new(RefCell::new(Vec::new())), ids: Rc::new(Cell::new(1)) }
    }

    fn obj(&self) -> Builder {
        let id = self.ids.get();
        self.ids.set(id + 1);
        Builder { mock: Mock { id, log: self.log.clone(), members: RefCell::new(HashMap::new()), items: None, methods: HashMap::new() } }
    }

    fn accesses(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

impl Builder {
    fn prop(self, name: &str, value: Com) -> Builder {
        self.mock.members.borrow_mut().insert(name.to_owned(), value);
        self
    }

    fn child(self, name: &str, object: Obj) -> Builder {
        self.prop(name, Com::Dispatch(object))
    }

    fn items(mut self, items: Vec<Obj>) -> Builder {
        self.mock.items = Some(items.into_iter().map(Com::Dispatch).collect());
        self
    }

    fn method(mut self, name: &str, body: impl Fn(&[Com]) -> Result<Com, ComError> + 'static) -> Builder {
        self.mock.methods.insert(name.to_owned(), Rc::new(body));
        self
    }

    fn build(self) -> Obj {
        Obj::new(Rc::new(self.mock))
    }
}

fn text(value: &str) -> Com {
    Com::Str(value.to_owned())
}

fn operate(document: &Obj, request: &str) -> Result<Value, String> {
    let op = payload::parse_payload(request).expect("an operation");
    let platform = FakePlatform::new();
    let applications = ScriptedApplications::new();
    let mut chart_excel = ChartExcel::default();
    let mut context = EditContext { env: Env { platform: &platform, applications: &applications }, chart_excel: &mut chart_excel };
    match Editor.apply_operation(&mut context, document, &op, false, false) {
        Ok(Some(result)) => Ok(result),
        Ok(None) => Err("no result".to_owned()),
        Err(error) => Err(error.message().to_owned()),
    }
}

fn json_of(result: &Value) -> String {
    to_json(result, 8)
}

/// A document that answers `members` and nothing else.
fn bare_document(world: &World, build: impl FnOnce(Builder) -> Builder) -> Obj {
    build(world.obj()).build()
}

// ---------------------------------------------------------------------------------------------------------------------
// The registry.

// ---------------------------------------------------------------------------------------------------------------------
// The author wrapper.

fn application(world: &World) -> (Obj, Obj) {
    let options = world.obj().prop("UseLocalUserInfo", Com::Bool(false)).build();
    let app = world.obj().prop("UserName", text("Owner")).prop("UserInitials", text("OW")).child("Options", options.clone()).build();
    (app, options)
}

#[test]
fn the_user_name_comes_back_when_the_operation_fails() {
    let world = World::new();
    let (app, _) = application(&world);
    let document = bare_document(&world, |document| document.child("Application", app.clone()));
    let error = operate(&document, r#"{"op":"set_header_footer","kind":"sideways","author":"Reviewer A"}"#).unwrap_err();
    // The section is asked for first, and Word here has none: that is the failure, and the name still goes back.
    assert!(!error.is_empty());
    assert!(world.accesses().iter().any(|line| line.ends_with("UserName=Str(\"Owner\")")), "{:?}", world.accesses());
}

// ---------------------------------------------------------------------------------------------------------------------
// Operations.

fn revision(world: &World, author: &str, settled: &Rc<RefCell<Vec<String>>>, label: &'static str) -> Obj {
    let accept = settled.clone();
    let reject = settled.clone();
    world
        .obj()
        .prop("Author", text(author))
        .method("Accept", move |_| {
            accept.borrow_mut().push(format!("accept {label}"));
            Ok(Com::Null)
        })
        .method("Reject", move |_| {
            reject.borrow_mut().push(format!("reject {label}"));
            Ok(Com::Null)
        })
        .build()
}

#[test]
fn revisions_of_one_author_are_settled_one_by_one_from_the_last() {
    let world = World::new();
    let settled = Rc::new(RefCell::new(Vec::new()));
    let revisions = world
        .obj()
        .items(vec![revision(&world, "A", &settled, "one"), revision(&world, "B", &settled, "two"), revision(&world, "A", &settled, "three")])
        .build();
    let application = world.obj().prop("UserName", text("Owner")).build();
    let document = bare_document(&world, |document| document.child("Application", application.clone()).child("Revisions", revisions.clone()));
    let result = operate(&document, r#"{"op":"resolve_revisions","author":"a","resolution":"reject"}"#).expect("the operation");
    assert_eq!(json_of(&result), r#"{"op":"resolve_revisions","changed":true,"resolved":2,"author":"a","resolution":"reject"}"#);
    assert_eq!(*settled.borrow(), ["reject three", "reject one"]);
}

#[test]
fn every_revision_is_settled_at_once_without_an_author() {
    let world = World::new();
    let all = Rc::new(RefCell::new(0));
    let accepted = all.clone();
    let revisions = world.obj().items(vec![world.obj().build(), world.obj().build()]).build();
    let document = bare_document(&world, |document| {
        document.child("Revisions", revisions.clone()).method("AcceptAllRevisions", move |_| {
            *accepted.borrow_mut() += 1;
            Ok(Com::Null)
        })
    });
    let result = operate(&document, r#"{"op":"resolve_revisions","resolution":"accept"}"#).expect("the operation");
    assert_eq!(json_of(&result), r#"{"op":"resolve_revisions","changed":true,"resolved":2,"resolution":"accept"}"#);
    assert_eq!(*all.borrow(), 1);
}

// ---------------------------------------------------------------------------------------------------------------------
// replace_text.

#[test]
fn replace_text_rewrites_only_the_words_past_the_shared_edges_and_resumes_after_the_edit() {
    let world = World::new();
    // The document is "the old way": one match at 0..11, and the search resumed after the edit finds nothing more.
    let searches = Rc::new(Cell::new(0));
    let first_search = searches.clone();
    let find = world
        .obj()
        .method("Execute", move |args| {
            assert_eq!(args.len(), 8);
            first_search.set(first_search.get() + 1);
            Ok(Com::Bool(true))
        })
        .build();
    let range = world.obj().child("Find", find).prop("Start", Com::I4(0)).prop("End", Com::I4(11)).build();
    let content = world.obj().prop("End", Com::I4(11)).child("Duplicate", range).build();
    let last_search = searches.clone();
    let resumed_find = world
        .obj()
        .method("Execute", move |_| {
            last_search.set(last_search.get() + 10);
            Ok(Com::Bool(false))
        })
        .build();
    let resumed = world.obj().child("Find", resumed_find).build();
    let target = world.obj().build();
    let document = bare_document(&world, |document| {
        document.child("Content", content.clone()).prop("TrackRevisions", Com::Bool(false)).method("Range", move |args| match args.first() {
            Some(Com::I4(11)) => Ok(Com::Dispatch(resumed.clone())),
            _ => Ok(Com::Dispatch(target.clone())),
        })
    });
    let result = operate(&document, r#"{"op":"replace_text","find":"the old way","replace":"the new way"}"#).expect("the operation");
    assert_eq!(json_of(&result), r#"{"op":"replace_text","changed":true,"count":1}"#);
    let log = world.accesses();
    // The edit covers "old" alone: 4 characters in from the start and 4 from the end.
    assert!(log.iter().any(|line| line.ends_with("Range(I4(4),I4(7))")), "{log:?}");
    assert!(log.iter().any(|line| line.ends_with("Text=Str(\"new\")")), "{log:?}");
    // The search resumes where the edit ended: the tail of the document from offset 11.
    assert!(log.iter().any(|line| line.ends_with("Range(I4(11),I4(11))")), "{log:?}");
    assert_eq!(searches.get(), 11, "one match, then the resumed search that finds nothing");
}

// ---------------------------------------------------------------------------------------------------------------------
// Tables.

// ---------------------------------------------------------------------------------------------------------------------
// Appended runs.

// ---------------------------------------------------------------------------------------------------------------------
// fill_template.

#[test]
fn a_template_is_filled_by_story_and_counted_by_matches() {
    let world = World::new();
    let find = world
        .obj()
        .method("Execute", |args| {
            assert_eq!(args.len(), 11);
            Ok(Com::Bool(true))
        })
        .build();
    let search = world.obj().child("Find", find).build();
    // The story's range never changes in this model, so the tokens still in it are the ones Word would not have replaced.
    let copy = world.obj().prop("Text", text("{{a}} and {{a}} and {{ b }}")).child("Duplicate", search).build();
    let story = world.obj().child("Duplicate", copy).prop("NextStoryRange", Com::Null).build();
    let story_ranges = world
        .obj()
        .method("Item", move |args| match args.first() {
            Some(Com::I4(1)) => Ok(Com::Dispatch(story.clone())),
            _ => Err(failure("This story does not exist.", false)),
        })
        .build();
    let document = bare_document(&world, |document| document.child("StoryRanges", story_ranges.clone()));
    let result = operate(&document, r#"{"op":"fill_template","tokens":{"a":"x"}}"#).expect("the operation");
    assert_eq!(json_of(&result), r#"{"op":"fill_template","changed":true,"filled":{"a":2},"unfilledTokens":["a","b"],"strict":false}"#);
}

// ---------------------------------------------------------------------------------------------------------------------
// Content controls.

#[test]
fn a_locked_content_control_is_refused_and_an_absent_one_is_named() {
    let world = World::new();
    let locked = world.obj().prop("Tag", text("name")).prop("LockContents", Com::Bool(true)).build();
    let controls = world.obj().items(vec![locked]).build();
    let document = bare_document(&world, |document| document.child("ContentControls", controls.clone()));
    assert_eq!(operate(&document, r#"{"op":"set_content_control","tag":"NAME","text":"x"}"#).unwrap_err(), "DOCX content control NAME is locked for editing");
    assert_eq!(operate(&document, r#"{"op":"set_content_control","tag":"other","text":"x"}"#).unwrap_err(), "DOCX content control not found for tag: other");
    assert_eq!(operate(&document, r#"{"op":"set_content_control","control":4,"text":"x"}"#).unwrap_err(), "DOCX content control 4 not found");
}
