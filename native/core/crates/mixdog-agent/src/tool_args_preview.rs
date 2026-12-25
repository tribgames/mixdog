//! A started tool call's arguments as its row names the call while the model still streams them: only the fields the
//! committed row's heading names it by (its subject), cut short and redacted, never a body or the call's whole input.
//! Display only: the call runs, is stored and is sent with its completed arguments.

use serde_json::Map;
use serde_json::Value;

use crate::compact::redact::redact_raw_secret_string;

/// The characters of a path or a pattern a preview keeps.
const FIELD_CHARS: usize = 160;
/// The characters of a command a preview keeps: its head.
const COMMAND_CHARS: usize = 80;
const KEY_CHARS: usize = 64;

/// The fields that name a call, by tool, each a group of the keys one subject goes by: the ones the heading's summary
/// reads (mixdog-view-model `summarize_tool_args`, the desktop's `TOOL_SUBJECTS` in transcript-tool-format.ts). A body
/// (a write's content, an edit's strings, a patch) is no subject; a tool not named here shows its name alone.
fn subject_of(name: &str) -> &'static [&'static [&'static str]] {
    const PATH: &[&[&str]] = &[&["path", "file_path"]];
    const LIST: &[&[&str]] = &[&["path", "dir", "cwd"]];
    const GREP: &[&[&str]] = &[&["pattern", "query"], &["path"], &["glob"]];
    const GLOB: &[&[&str]] = &[&["pattern", "glob"], &["path"]];
    const FIND: &[&[&str]] = &[&["query", "fuzzy"], &["path"]];
    const COMMAND: &[&[&str]] = &[&["command", "cmd"]];
    const AGENT: &[&[&str]] = &[&["action"], &["type"]];
    const TASK: &[&[&str]] = &[&["action"], &["type"], &["task_id"]];
    const SKILL: &[&[&str]] = &[&["name", "skill", "skill_name"]];
    let name = canonical(name);
    if is_command(&name) {
        return COMMAND;
    }
    match name.as_str() {
        "read" | "view_image" | "write" | "edit" | "multi_edit" | "multiedit" | "str_replace" | "strreplace" | "search_replace" => PATH,
        "list" | "ls" => LIST,
        "grep" => GREP,
        "glob" => GLOB,
        "find" => FIND,
        "agent" => AGENT,
        "task" => TASK,
        "skill" | "skill_view" | "use_skill" | "skill_execute" => SKILL,
        _ => &[],
    }
}

fn canonical(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

fn is_command(canonical: &str) -> bool {
    matches!(canonical, "shell" | "bash" | "bash_session" | "shell_command")
}

/// The characters of one subject field a preview keeps.
fn field_bound(command: bool) -> usize {
    if command { COMMAND_CHARS } else { FIELD_CHARS }
}

/// What the card of a completed call shows until the call is committed: the subject of its arguments, each value masked
/// whole and only then cut at a whole word, `{}` for a tool with no known subject. A bridged `call_tool` shows its
/// target's name and the target's subject.
pub fn subject_of_arguments(name: &str, arguments: &Value) -> Value {
    let empty = || Value::Object(Map::new());
    let parsed = match arguments {
        Value::String(text) => serde_json::from_str::<Value>(text).ok(),
        other => Some(other.clone()),
    };
    let Some(Value::Object(object)) = parsed else { return empty() };
    if canonical(name) == "call_tool" {
        let Some(target) = object.get("name").and_then(Value::as_str).map(str::trim).filter(|target| !target.is_empty()) else {
            return empty();
        };
        let target: String = target.chars().take(KEY_CHARS).collect();
        let inner = object.get("arguments").map_or_else(empty, |inner| subject_of_arguments(&target, inner));
        return serde_json::json!({ "name": target, "arguments": inner });
    }
    let bound = field_bound(is_command(&canonical(name)));
    let mut shown = Map::new();
    for keys in subject_of(name) {
        let Some((key, text)) = keys.iter().find_map(|key| object.get(*key).and_then(Value::as_str).map(|text| (*key, text))) else { continue };
        if let Some(text) = whole_words(&redact_raw_secret_string(text), bound) {
            shown.insert(key.to_owned(), Value::String(text));
        }
    }
    Value::Object(shown)
}

/// `text` within `bound` characters: whole, or cut after its last whole word with an ellipsis; none when no word fits.
fn whole_words(text: &str, bound: usize) -> Option<String> {
    if text.chars().count() <= bound {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    // One character past the bound tells whether the last word held ends there.
    let head: String = text.chars().take(bound + 1).collect();
    let kept = head[..head.rfind(char::is_whitespace)?].trim_end();
    (!kept.is_empty()).then(|| format!("{kept}…"))
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    #[default]
    Start,
    Key,
    InKey,
    Colon,
    Value,
    InText,
    SkipText,
    SkipScalar,
    Nested,
    Next,
    Done,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum Escape {
    #[default]
    None,
    Backslash,
    Unicode(u32, u8),
}

/// The body of a JSON string read a character at a time, its escapes decoded whichever fragment splits them: a UTF-16
/// surrogate pair (`\ud83d\ude00`) is one character.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct StringBody {
    escape: Escape,
    high: Option<u32>,
}

impl StringBody {
    /// One character of the body: what it adds (`push`), and whether it closes the string.
    fn step(&mut self, c: char, push: &mut impl FnMut(char)) -> bool {
        match self.escape {
            Escape::None => match c {
                '"' => {
                    self.lone_high(push);
                    return true;
                }
                '\\' => self.escape = Escape::Backslash,
                c => {
                    self.lone_high(push);
                    push(c);
                }
            },
            Escape::Backslash => {
                self.escape = Escape::None;
                let decoded = match c {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' => {
                        self.escape = Escape::Unicode(0, 0);
                        return false;
                    }
                    c => c,
                };
                self.lone_high(push);
                push(decoded);
            }
            Escape::Unicode(code, digits) => {
                let code = code * 16 + c.to_digit(16).unwrap_or(0);
                if digits < 3 {
                    self.escape = Escape::Unicode(code, digits + 1);
                    return false;
                }
                self.escape = Escape::None;
                match (self.high.take(), code) {
                    (Some(high), 0xDC00..=0xDFFF) => push(char::from_u32(0x10000 + ((high - 0xD800) << 10) + (code - 0xDC00)).unwrap_or('\u{FFFD}')),
                    (high, 0xD800..=0xDBFF) => {
                        if high.is_some() {
                            push('\u{FFFD}');
                        }
                        self.high = Some(code);
                    }
                    (high, code) => {
                        if high.is_some() {
                            push('\u{FFFD}');
                        }
                        push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                    }
                }
            }
        }
        false
    }

    /// A high surrogate no low one followed.
    fn lone_high(&mut self, push: &mut impl FnMut(char)) {
        if self.high.take().is_some() {
            push('\u{FFFD}');
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Field {
    group: usize,
    key: String,
    text: String,
    chars: usize,
    closed: bool,
    cut: bool,
}

/// One call's arguments read a fragment at a time for its subject: each character is looked at once, and none once the
/// preview can no longer change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArgsPreview {
    subject: &'static [&'static [&'static str]],
    command: bool,
    state: State,
    body: StringBody,
    key: String,
    key_chars: usize,
    /// Open objects and arrays of a nested value, which the preview skips, and whether it is inside one of its strings.
    depth: u32,
    nested_text: bool,
    fields: Vec<Field>,
    changed: bool,
    /// The fields last given, as given.
    shown: Vec<(String, String)>,
}

impl ArgsPreview {
    /// The reader of a call of tool `name`; none for a tool with no known subject.
    pub(crate) fn new(name: &str) -> Option<Self> {
        let subject = subject_of(name);
        (!subject.is_empty()).then(|| Self {
            subject,
            command: is_command(&canonical(name)),
            state: State::Start,
            body: StringBody::default(),
            key: String::new(),
            key_chars: 0,
            depth: 0,
            nested_text: false,
            fields: Vec::new(),
            changed: false,
            shown: Vec::new(),
        })
    }

    /// Nothing more the arguments carry can change the preview: they ended, or each subject field is read whole or cut.
    pub(crate) fn settled(&self) -> bool {
        self.state == State::Done || (0..self.subject.len()).all(|group| self.fields.iter().any(|field| field.group == group && (field.closed || field.cut)))
    }

    /// Reads `fragment`; the preview as it shows now, when that differs from the one last given.
    pub(crate) fn feed(&mut self, fragment: &str) -> Option<Value> {
        for c in fragment.chars() {
            if self.settled() {
                break;
            }
            self.step(c);
        }
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let shown = self.shown_fields();
        if shown == self.shown {
            return None;
        }
        self.shown = shown;
        Some(Value::Object(self.shown.iter().map(|(key, text)| (key.clone(), Value::String(text.clone()))).collect::<Map<_, _>>()))
    }

    /// Each subject field read so far, redacted as a stored call's arguments are. A string still streaming, or cut at its
    /// bound (whatever comes of the string after), shows only to its last whole word: the redactor masks a span it has
    /// seen whole, and a word cut short (the first characters of a token) is not one; a field cut short ends in an
    /// ellipsis.
    fn shown_fields(&self) -> Vec<(String, String)> {
        self.fields
            .iter()
            .filter_map(|field| {
                let whole = field.closed && !field.cut;
                let text = if whole { field.text.as_str() } else { field.text.rfind(char::is_whitespace).map_or("", |at| field.text[..at].trim_end()) };
                if text.is_empty() {
                    return None;
                }
                let safe = redact_raw_secret_string(text);
                Some((field.key.clone(), if field.cut { format!("{safe}…") } else { safe }))
            })
            .collect()
    }

    /// The subject group `key` belongs to, while none of its fields is read.
    fn open_group(&self) -> Option<usize> {
        let group = self.subject.iter().position(|keys| keys.contains(&self.key.as_str()))?;
        (!self.fields.iter().any(|field| field.group == group)).then_some(group)
    }

    fn step(&mut self, c: char) {
        match self.state {
            State::Start => match c {
                '{' => self.state = State::Key,
                c if c.is_whitespace() => {}
                _ => self.state = State::Done,
            },
            State::Key => match c {
                '"' => {
                    self.key.clear();
                    self.key_chars = 0;
                    self.state = State::InKey;
                }
                '}' => self.state = State::Done,
                _ => {}
            },
            State::InKey => {
                let Self { body, key, key_chars, .. } = self;
                let closed = body.step(c, &mut |c| {
                    if *key_chars < KEY_CHARS {
                        key.push(c);
                        *key_chars += 1;
                    }
                });
                if closed {
                    self.state = State::Colon;
                }
            }
            State::Colon => {
                if c == ':' {
                    self.state = State::Value;
                }
            }
            State::Value => match c {
                c if c.is_whitespace() => {}
                '"' => match self.open_group() {
                    Some(group) => {
                        let key = std::mem::take(&mut self.key);
                        self.fields.push(Field { group, key, text: String::new(), chars: 0, closed: false, cut: false });
                        self.state = State::InText;
                    }
                    None => self.state = State::SkipText,
                },
                '{' | '[' => {
                    self.depth = 1;
                    self.nested_text = false;
                    self.state = State::Nested;
                }
                _ => self.state = State::SkipScalar,
            },
            State::InText => {
                let bound = field_bound(self.command);
                let Self { body, fields, changed, .. } = self;
                let Some(field) = fields.last_mut() else { return };
                let closed = body.step(c, &mut |c| {
                    if field.chars < bound {
                        field.text.push(c);
                        field.chars += 1;
                        *changed = true;
                    } else if !field.cut {
                        field.cut = true;
                        *changed = true;
                    }
                });
                if closed {
                    field.closed = true;
                    *changed = true;
                    self.state = State::Next;
                }
            }
            State::SkipText => {
                if self.body.step(c, &mut |_| {}) {
                    self.state = State::Next;
                }
            }
            State::SkipScalar => {
                if c == ',' || c == '}' || c.is_whitespace() {
                    self.state = State::Next;
                    self.step(c);
                }
            }
            State::Nested => {
                if self.nested_text {
                    if self.body.step(c, &mut |_| {}) {
                        self.nested_text = false;
                    }
                    return;
                }
                match c {
                    '"' => self.nested_text = true,
                    '{' | '[' => self.depth += 1,
                    '}' | ']' => {
                        self.depth -= 1;
                        if self.depth == 0 {
                            self.state = State::Next;
                        }
                    }
                    _ => {}
                }
            }
            State::Next => match c {
                ',' => self.state = State::Key,
                '}' => self.state = State::Done,
                _ => {}
            },
            State::Done => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The last preview given while `fragments` stream, and how many were given.
    fn read(name: &str, fragments: &[&str]) -> (Value, usize) {
        let mut preview = ArgsPreview::new(name).expect("a tool with a subject");
        let mut last = json!({});
        let mut given = 0;
        for fragment in fragments {
            if let Some(shown) = preview.feed(fragment) {
                last = shown;
                given += 1;
            }
        }
        (last, given)
    }

    fn chars(text: &str) -> Vec<String> {
        text.chars().map(String::from).collect()
    }

    #[test]
    fn only_the_subject_fields_show_and_a_tool_with_no_known_subject_shows_none() {
        let write = r#"{"content": "API body", "password": "hunter2", "file_path": "src/a \"b\".ts", "mode": 1, "lines": [1, {"x": "]"}]}"#;
        assert_eq!(read("write", &[write]).0, json!({ "file_path": "src/a \"b\".ts" }));
        let split = chars(write);
        assert_eq!(read("write", &split.iter().map(String::as_str).collect::<Vec<_>>()).0, json!({ "file_path": "src/a \"b\".ts" }), "one character at a time");
        let edit = r#"{"path": "a.rs", "old_string": "let token = 1;", "new_string": "let token = 2;"}"#;
        assert_eq!(read("edit", &[edit]).0, json!({ "path": "a.rs" }));
        assert_eq!(read("grep", &[r#"{"pattern": "fn main", "path": "src", "context": 3}"#]).0, json!({ "pattern": "fn main", "path": "src" }));
        assert_eq!(read("Skill", &[r#"{"name": "docx", "args": "private"}"#]).0, json!({ "name": "docx" }));
        assert!(ArgsPreview::new("deploy").is_none());
        assert!(ArgsPreview::new("apply_patch").is_none(), "a patch is all body");
    }

    #[test]
    fn a_command_shows_its_head_by_whole_words_with_credentials_masked() {
        let (shown, _) = read("shell", &[r#"{"command": "npm te"#]);
        assert_eq!(shown, json!({ "command": "npm" }), "a whole first word shows, the word still streaming does not");
        let (shown, _) = read("shell", &[r#"{"command": "npm run te"#]);
        assert_eq!(shown, json!({ "command": "npm run" }));
        let secret =
            r#"{"command": "curl https://me:pa55w0rd@ex.com?api_key=zz9 -H X-Token:ghp_abcdefghijklmnop1234 && npm run build --workspace=apps/desktop"}"#;
        let streamed = chars(secret);
        let mut preview = ArgsPreview::new("shell").unwrap();
        let mut given = 0;
        for fragment in &streamed {
            if let Some(shown) = preview.feed(fragment) {
                given += 1;
                let text = shown["command"].as_str().unwrap_or("");
                for leaked in ["ghp_abcdef", "pa55w0rd", "zz9"] {
                    assert!(!text.contains(leaked), "{leaked} shown in {text}");
                }
            }
        }
        assert!(given > 1, "the head grows a word at a time");
        let text = preview.shown[0].1.clone();
        assert!(text.starts_with("curl https://") && text.ends_with('…') && text.chars().count() <= COMMAND_CHARS + 1, "{text}");
    }

    #[test]
    fn a_preview_settles_once_its_subject_is_read_and_reads_nothing_after() {
        let mut preview = ArgsPreview::new("write").unwrap();
        assert_eq!(preview.feed(r#"{"path": "notes.md", "#), Some(json!({ "path": "notes.md" })));
        assert!(preview.settled(), "the path is the whole subject");
        let before = preview.clone();
        for _ in 0..1_000 {
            assert_eq!(preview.feed(r#""content": "zzzzzzzzzzzzzzzz"#), None);
        }
        assert_eq!(preview, before, "nothing past the subject is read");
        let mut long = ArgsPreview::new("read").unwrap();
        let shown = long.feed(&format!(r#"{{"file_path": "{}"#, "docs and notes/".repeat(20))).expect("a preview");
        assert!(long.settled(), "a path cut at the bound is done");
        let path = shown["file_path"].as_str().unwrap();
        assert!(path.chars().count() <= FIELD_CHARS + 1 && path.starts_with("docs and notes/") && path.ends_with('…'), "{path}");
        let mut unbroken = ArgsPreview::new("read").unwrap();
        assert_eq!(unbroken.feed(&format!(r#"{{"file_path": "{}"#, "d/".repeat(FIELD_CHARS))), None, "a cut word is never shown");
        assert!(unbroken.settled());
    }

    #[test]
    fn a_streaming_subject_never_shows_the_start_of_a_token_the_redactor_masks_whole() {
        let whole = r#"{"pattern": "sk-ant-api03-abcdefghijkl", "path": "src"}"#;
        let mut preview = ArgsPreview::new("grep").unwrap();
        let mut shown = Vec::new();
        for fragment in chars(whole) {
            if let Some(preview) = preview.feed(&fragment) {
                shown.push(preview);
            }
        }
        assert!(!shown.is_empty());
        for preview in &shown {
            let pattern = preview.get("pattern").and_then(Value::as_str);
            assert!(pattern.is_none_or(|pattern| !pattern.contains("sk-")), "{preview}");
        }
        assert_eq!(shown.last().unwrap()["path"], "src");
    }
    #[test]
    fn an_escaped_surrogate_pair_is_one_character_whichever_fragment_splits_it() {
        let whole = r#"{"path": "a\ud83d\ude00b.txt"}"#;
        assert_eq!(read("read", &[whole]).0, json!({ "path": "a😀b.txt" }));
        let split = chars(whole);
        assert_eq!(read("read", &split.iter().map(String::as_str).collect::<Vec<_>>()).0, json!({ "path": "a😀b.txt" }));
        assert_eq!(read("read", &[r#"{"path": "a\ud83dz\u00e9\n"}"#]).0, json!({ "path": "a\u{FFFD}zé\n" }), "a lone high surrogate");
    }

    #[test]
    fn a_value_cut_across_a_token_shows_no_part_of_it_whatever_follows() {
        // A token begins ten characters before the bound and runs past it; the path after keeps the reader going and
        // the pattern's string closes after the cut.
        let pattern = format!("{}ghp_abcdefghijklmnopqrstuvwxyz1234 tail", "word ".repeat((FIELD_CHARS - 10) / 5));
        let whole = json!({ "pattern": pattern, "path": "src" }).to_string();
        let mut preview = ArgsPreview::new("grep").unwrap();
        for fragment in chars(&whole) {
            if let Some(shown) = preview.feed(&fragment) {
                assert!(!shown.to_string().contains("ghp_"), "{shown}");
            }
        }
        assert!(preview.shown.iter().any(|(key, text)| key == "pattern" && text.ends_with('…')));
        let subject = subject_of_arguments("grep", &json!({ "pattern": pattern, "path": "src" }));
        assert!(!subject.to_string().contains("ghp_"), "{subject}");
        assert_eq!(subject["path"], "src");
    }

    #[test]
    fn a_completed_calls_card_shows_only_its_masked_subject() {
        let write = json!({ "file_path": "a.rs", "content": "API body", "password": "hunter2" });
        assert_eq!(subject_of_arguments("write", &write), json!({ "file_path": "a.rs" }));
        let command = json!({ "command": "curl https://me:pa55w0rd@ex.com/x", "timeout": 5 });
        assert_eq!(subject_of_arguments("shell", &command)["command"], "curl https://[redacted]@ex.com/x");
        assert_eq!(subject_of_arguments("deploy", &json!({ "token": "s3cr3t" })), json!({}));
        assert_eq!(subject_of_arguments("read", &json!({ "__invalidToolArgs": true, "__rawArguments": "{\"path\": \"x" })), json!({}));
        assert_eq!(subject_of_arguments("read", &json!(r#"{"path": "b.rs", "limit": 4}"#)), json!({ "path": "b.rs" }), "arguments as JSON text");
        assert_eq!(subject_of_arguments("task", &json!({ "action": "cancel", "task_id": "t1", "lines": 5 })), json!({ "action": "cancel", "task_id": "t1" }));
        let bridged = json!({ "name": "edit", "arguments": { "path": "c.rs", "new_string": "body" } });
        assert_eq!(subject_of_arguments("call_tool", &bridged), json!({ "name": "edit", "arguments": { "path": "c.rs" } }));
    }
}
