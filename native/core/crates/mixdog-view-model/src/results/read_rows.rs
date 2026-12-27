//! Read-row line numbers (`shared/read-row-numbers.mjs`), shared by the read tool and every transcript surface.
//!
//! Every row is numbered internally as `<n>→<content>`; the model-facing result shows `<n>\t<content>`. Results stored before
//! that drop the numbers: each run of consecutive rows is one `[lines a-b]` marker line followed by the bare rows. Displays
//! rebuild the numbered rows from either.

use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::number_to_string;
use mixdog_js::string_to_number;

pub const READ_LINE_NO_SEP: char = '→';

static RUN_MARKER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\[lines (\d+)-(\d+)\]$", ""));
/// A row as the read tool shows it to the model: `<n>\t<content>`.
static TAB_ROW: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\d+\t", ""));
/// The `[path#TAG]` line naming the view the rows below it show, for `edit` by lines; not file text.
static VIEW_HEADER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\[[^\n]+#[0-9A-F]{8}\]$", ""));

/// Whether `line` is the line naming a read's view (`[path#TAG]`).
pub fn is_view_header(line: &str) -> bool {
    VIEW_HEADER.is_match(line)
}

pub(super) fn replaces_batch_header(batch: bool, previous: &str) -> bool {
    batch && !previous.contains(" [ok]")
}

/// The `<n>→<content>` display row of a `<n>\t<content>` row; any other line as it is.
pub fn numbered_row_for_display(line: &str) -> String {
    if TAB_ROW.is_match(line) { line.replacen('\t', "→", 1) } else { line.to_owned() }
}

/// `readRowsForDisplay`: numbered `<n>→<content>` rows from the model's `<n>\t<content>` rows, or rebuilt from the run
/// markers of a result stored before them.
pub fn read_rows_for_display(text: &str) -> String {
    if !text.contains("[lines ") && !text.contains('\t') {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let run = RUN_MARKER.captures(lines[i]).map(|caps| {
            let start = string_to_number(caps.get(1).unwrap_or_default());
            (start, string_to_number(caps.get(2).unwrap_or_default()) - start + 1.0)
        });
        match run {
            Some((start, count)) if count >= 1.0 && (i as f64) + count < lines.len() as f64 => {
                let count = count as usize;
                for k in 0..count {
                    out.push(format!("{}{READ_LINE_NO_SEP}{}", number_to_string(start + k as f64), lines[i + 1 + k]));
                }
                i += count;
            }
            _ if is_view_header(lines[i]) => {
                if i > 0 && replaces_batch_header(text.starts_with("read "), lines[i - 1]) {
                    let (path, _) = lines[i][1..].rsplit_once('#').expect("view header");
                    out.push(format!("{} [ok]", path.strip_prefix("./").unwrap_or(path)));
                }
            }
            _ => out.push(numbered_row_for_display(lines[i])),
        }
        i += 1;
    }
    out.join("\n")
}
