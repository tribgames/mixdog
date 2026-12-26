//! `Restore-ExcelCheckpoint` of `office-com-host.ps1`: a workbook put back from the copy taken before an edit.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::Cursor;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

use regex::Regex;
use zip::ZipArchive;

use super::item_with;
use super::items_of;
use crate::com::Error;
use crate::com::Obj;
use crate::com::Result;
use crate::com::SafeArray;
use crate::com::Value as Com;
use crate::excel::cells::int_of;
use crate::excel::cells::string_of;

/// `xlWorksheet` (a chart sheet has no tables), `xlSheetVisible`, `xlExcelLinks`, `xlLinkTypeExcelLinks`.
const WORKSHEET: i64 = -4167;
const SHEET_VISIBLE: i32 = -1;
const EXCEL_LINKS: i32 = 1;

fn is_worksheet(sheet: &Com) -> Result<bool> {
    Ok(sheet.member("Type")?.as_i64() == Some(WORKSHEET))
}

/// A sheet of the checkpoint, and what its copy needs to know of it.
struct Saved {
    sheet: Com,
    name: String,
    visible: Com,
    worksheet: bool,
    tables: bool,
}

/// The checkpoint's sheets, each made visible there: Excel does not copy a very hidden one.
fn saved_sheets(checkpoint: &Com) -> Result<Vec<Saved>> {
    let mut saved = Vec::new();
    for sheet in items_of(&checkpoint.member("Sheets")?)? {
        let worksheet = is_worksheet(&sheet)?;
        let tables = worksheet && sheet.member("ListObjects")?.member("Count")?.as_i64() != Some(0);
        let visible = sheet.member("Visible")?;
        sheet.set_member("Visible", Com::I4(SHEET_VISIBLE))?;
        saved.push(Saved { name: string_of(&sheet.member("Name")?), visible, worksheet, tables, sheet });
    }
    Ok(saved)
}

fn delete_sheets(sheets: &[Com]) -> Result<()> {
    for sheet in sheets {
        sheet.set_member("Visible", Com::I4(SHEET_VISIBLE))?;
        sheet.call_member("Delete", &[])?;
    }
    Ok(())
}

/// Whether a sheet of the workbook is protected and has a table, whose name Excel then does not let go.
fn keeps_table_name(sheet: &Com) -> Result<bool> {
    Ok(is_worksheet(sheet)? && sheet.member("ProtectContents")?.as_bool() == Some(true) && int_of(&sheet.member("ListObjects")?.member("Count")?)? > 0)
}

/// Gives `sheets` of the workbook, and their tables with `tables`, other names, so that the checkpoint's come in under theirs and
/// links and formulas find them. What was renamed is kept in `renamed` with the name it had.
fn free_names(sheets: &[Com], tables: bool, renamed: &mut Vec<(Com, Com)>) -> Result<()> {
    for sheet in sheets {
        let mut named = if tables && is_worksheet(sheet)? { items_of(&sheet.member("ListObjects")?)? } else { Vec::new() };
        named.push(sheet.clone());
        for object in named {
            let name = object.member("Name")?;
            object.set_member("Name", Com::from(format!("mixdog_replaced_{}", renamed.len() + 1)))?;
            renamed.push((object, name));
        }
    }
    Ok(())
}

/// An empty sheet behind the workbook's own.
fn add_spare(book: &Obj) -> Result<Com> {
    let sheets = book.get("Sheets")?;
    let last = item_with(&sheets, sheets.member("Count")?)?;
    let spare = book.get("Worksheets")?.call_member("Add", &[Com::Missing, last])?;
    spare.set_member("Name", Com::from("mixdog_spare"))?;
    Ok(spare)
}

/// The checkpoint's sheets copied behind the workbook's own, before `spare`, which stays the last. Answers the copies, in the
/// checkpoint's order.
///
/// Sheets copied in one call keep their formulas, charts and checks to each other. Excel does not copy a table that way (it was seen
/// to crash), so a sheet with one is copied by itself: what reads across is then a link to the checkpoint, which is turned to the
/// workbook itself. A protected sheet refuses that.
fn copy_in(book: &Obj, checkpoint: &Com, saved: &[Saved], spare: &Com) -> Result<Vec<Com>> {
    let sheets = book.get("Sheets")?;
    let before = int_of(&sheets.member("Count")?)?;
    let together: Vec<Com> = saved.iter().filter(|saved| !saved.tables).map(|saved| Com::from(saved.name.as_str())).collect();
    if !together.is_empty() {
        item_with(&checkpoint.member("Sheets")?, SafeArray::one_d(0, together).into())?.call_member("Copy", &[spare.clone()])?;
    }
    for (index, table_sheet) in (before..).zip(saved).filter(|(_, saved)| saved.tables) {
        table_sheet.sheet.call_member("Copy", &[item_with(&sheets, Com::I4(index))?])?;
    }
    book.call("Activate", &[])?;
    spare.call_member("Select", &[])?;
    let source = string_of(&checkpoint.member("FullName")?);
    if let Com::Array(links) = book.call("LinkSources", &[Com::I4(EXCEL_LINKS)])?
        && links.data().iter().any(|link| link.as_str().is_some_and(|link| link.eq_ignore_ascii_case(&source)))
    {
        book.call("ChangeLink", &[Com::from(source), book.get("FullName")?, Com::I4(EXCEL_LINKS)])?;
    }
    let mut copies = Vec::new();
    for (index, saved) in (before..).zip(saved) {
        let copy = item_with(&sheets, Com::I4(index))?;
        if saved.worksheet {
            restore_pivot_sources(&saved.sheet, &copy)?;
        }
        copies.push(copy);
    }
    Ok(copies)
}

/// A copied pivot table reads the checkpoint's cells, and no link shows it: it is given the source it had.
fn restore_pivot_sources(sheet: &Com, copy: &Com) -> Result<()> {
    let (tables, copied) = (items_of(&sheet.call_member("PivotTables", &[])?)?, items_of(&copy.call_member("PivotTables", &[])?)?);
    for (table, copied) in tables.iter().zip(&copied) {
        let source = table.member("SourceData")?;
        if source.as_str().is_some() && copied.member("SourceData")?.as_str() != source.as_str() {
            copied.set_member("SourceData", source)?;
        }
    }
    Ok(())
}

/// The workbook's names made the checkpoint's: a copied sheet brings names of its own where the workbook has the name already, and
/// a name whose sheet was deleted reads nothing.
fn restore_workbook_names(book: &Obj, checkpoint: &Com) -> Result<()> {
    let mut wanted = Vec::new();
    for name in items_of(&checkpoint.member("Names")?)? {
        wanted.push((string_of(&name.member("Name")?), string_of(&name.member("RefersTo")?), name));
    }
    let names = book.get("Names")?;
    let mut held = Vec::new();
    for name in items_of(&names)? {
        let (label, refers_to) = (string_of(&name.member("Name")?), string_of(&name.member("RefersTo")?));
        if wanted.iter().any(|(wanted, _, _)| *wanted == label) {
            held.push((label, refers_to));
        } else {
            name.call_member("Delete", &[])?;
        }
    }
    for (label, refers_to, name) in wanted {
        if !label.contains('!') && !held.iter().any(|(held, to)| *held == label && *to == refers_to) {
            names.call_member("Add", &[Com::from(label), Com::from(refers_to), name.member("Visible")?])?;
        }
    }
    Ok(())
}

/// The checks and conditional formats of a workbook's sheets, by the sheet's name: the cells a formula of one is for, and the formula.
type Checks = BTreeMap<String, BTreeSet<(String, String)>>;

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_once(&format!(" {name}=\""))?.1.split('"').next()
}

/// A drop-down check or conditional format as a whole, in the standard's elements or those of Excel 2010.
fn check_element() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?s)<(?:x14:)?(?:dataValidation|conditionalFormatting)(?:\s[^>]*[^/>])?>.*?</(?:x14:)?(?:dataValidation|conditionalFormatting)>")
            .expect("the check pattern is valid")
    })
}

/// A formula of a check, or of an end or step of a colour scale or bar.
fn check_formula() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r#"<(?:formula[12]?|xm:f)(?:\s[^>]*)?>([^<]*)</|<cfvo\s[^>]*type="formula"[^>]*?\sval="([^"]*)""#).expect("the formula pattern is valid")
    })
}

fn checks_in(xml: &str) -> BTreeSet<(String, String)> {
    let mut checks = BTreeSet::new();
    for element in check_element().find_iter(xml) {
        let element = element.as_str();
        let cells = element.split_once("<xm:sqref>").and_then(|(_, rest)| rest.split('<').next());
        let cells = cells.or_else(|| attribute(element.split('>').next()?, "sqref")).unwrap_or_default();
        for formula in check_formula().captures_iter(element) {
            let formula = formula.get(1).or_else(|| formula.get(2)).map_or("", |formula| formula.as_str());
            checks.extend(cells.split_whitespace().map(|range| (range.to_owned(), formula.to_owned())));
        }
    }
    checks
}

/// Read from the file: Excel itself answers a formula by where its cursor is, and does not list the checks of a protected sheet.
fn checks_of(file: &Path) -> std::result::Result<Checks, String> {
    let bytes = mixdog_fsio::read(&mixdog_fsio::Unlaned, file).map_err(|error| error.to_string())?;
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|error| error.to_string())?;
    let mut part = |name: &str| -> std::result::Result<String, String> {
        let mut text = String::new();
        archive.by_name(name).map_err(|error| error.to_string())?.read_to_string(&mut text).map_err(|error| error.to_string())?;
        Ok(text)
    };
    let relationships = part("xl/_rels/workbook.xml.rels")?;
    let targets: BTreeMap<&str, &str> = relationships.split('<').filter_map(|tag| Some((attribute(tag, "Id")?, attribute(tag, "Target")?))).collect();
    let mut checks = Checks::new();
    for tag in part("xl/workbook.xml")?.split('<').filter(|tag| tag.starts_with("sheet ")) {
        let (Some(name), Some(target)) = (attribute(tag, "name"), attribute(tag, "r:id").and_then(|id| targets.get(id))) else {
            return Err("a sheet of the workbook names no part".to_owned());
        };
        let target = target.strip_prefix('/').map_or_else(|| format!("xl/{target}"), str::to_owned);
        checks.insert(name.to_owned(), checks_in(&part(&target)?));
    }
    Ok(checks)
}

fn unescaped(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// `file` with `prefix` before its name.
fn beside(file: &str, prefix: &str) -> PathBuf {
    let file = Path::new(file);
    file.with_file_name(format!("{prefix}-{}", file.file_name().unwrap_or_default().to_string_lossy()))
}

/// Whether the workbook, now put back, has every check and conditional format of the checkpoint, with the formulas they had there.
fn assert_checks_kept(book: &Obj, checkpoint: &str) -> Result<()> {
    let file = Path::new(checkpoint);
    let restored = beside(checkpoint, "restored");
    let saved = book.call("SaveCopyAs", &[Com::from(restored.to_string_lossy().into_owned())]).map_err(|error| error.message().to_owned());
    let compared = saved.and_then(|_| Ok((checks_of(file)?, checks_of(&restored)?)));
    let _ = mixdog_fsio::remove_file(&mixdog_fsio::Unlaned, &restored);
    let (wanted, held) = compared.map_err(|error| {
        Error::host(format!(
            "The workbook was put back, but whether its drop-down checks and conditional formats came along could not be read: {error}; its state before the edit is kept in {checkpoint}"
        ))
    })?;
    let mut lost = Vec::new();
    for (sheet, checks) in &wanted {
        let kept = held.get(sheet);
        let cells: BTreeSet<&str> = checks.iter().filter(|check| !kept.is_some_and(|kept| kept.contains(*check))).map(|(cells, _)| cells.as_str()).collect();
        if !cells.is_empty() {
            lost.push(format!("{} ({})", unescaped(sheet), cells.into_iter().collect::<Vec<_>>().join(", ")));
        }
    }
    if lost.is_empty() {
        return Ok(());
    }
    Err(Error::host(format!(
        "The workbook was put back, but drop-down checks or conditional formats are gone or read other cells in {}; its state before the edit is kept in {checkpoint}",
        lost.join(", ")
    )))
}

/// The workbook's own sheets deleted, now that the checkpoint's `copies` are in, and the names and what is shown settled.
fn settle(book: &Obj, checkpoint: &Com, saved: &[Saved], originals: &[Com], copies: &[Com], spare: &Com) -> Result<()> {
    delete_sheets(originals)?;
    restore_workbook_names(book, checkpoint)?;
    for (saved, copy) in saved.iter().zip(copies) {
        copy.set_member("Visible", saved.visible.clone())?;
    }
    spare.call_member("Delete", &[])?;
    let active = string_of(&checkpoint.member("ActiveSheet")?.member("Name")?);
    item_with(&book.get("Sheets")?, Com::from(active))?.call_member("Select", &[]).map(drop)
}

/// The sheets behind the workbook's own `count` deleted and the names it had given back. With none of its own left it keeps what came in.
fn take_back(book: &Obj, count: usize, renamed: Vec<(Com, Com)>) -> Result<()> {
    if count > 0 {
        delete_sheets(items_of(&book.get("Sheets")?)?.get(count..).unwrap_or_default())?;
    }
    renamed.into_iter().rev().try_for_each(|(object, name)| object.set_member("Name", name))
}

/// The workbook put back from the open checkpoint. Its own sheets are deleted only once every sheet of the checkpoint is in whole,
/// linked to the others; until then a failure leaves them as they were.
///
/// A protected sheet with a table keeps the table's name from the checkpoint's as long as it is there. It is deleted before the copies
/// that stay, after a trial showed that every sheet comes in, and the workbook as it was is kept in a file should they fail then.
fn put_back(book: &Obj, checkpoint: &Com, file: &str) -> Result<()> {
    let refused =
        |error: Error| Error::host(format!("The workbook was not put back to its state before the edit, which is kept in {file}: {}", error.message()));
    let saved = saved_sheets(checkpoint).map_err(refused)?;
    let originals = items_of(&book.get("Sheets")?)?;
    let active = book.get("ActiveSheet")?;
    let (mut free, mut keeping, mut deleted) = (Vec::new(), Vec::new(), Vec::new());
    for sheet in &originals {
        if keeps_table_name(sheet).map_err(refused)? { keeping.push(sheet.clone()) } else { free.push(sheet.clone()) }
    }
    let as_it_was = beside(file, "replaced");
    if !keeping.is_empty() {
        book.call("SaveCopyAs", &[Com::from(as_it_was.to_string_lossy().into_owned())]).map_err(refused)?;
    }
    let mut renamed = Vec::new();
    let mut bring_in = || -> Result<(Vec<Com>, Com)> {
        let spare = add_spare(book)?;
        free_names(&free, true, &mut renamed)?;
        let own = renamed.len();
        free_names(&keeping, false, &mut renamed)?;
        if !keeping.is_empty() {
            let trial = copy_in(book, checkpoint, &saved, &spare)?;
            delete_sheets(&trial)?;
            for sheet in &keeping {
                delete_sheets(std::slice::from_ref(sheet))?;
                deleted.push(string_of(&renamed.remove(own).1));
            }
        }
        Ok((copy_in(book, checkpoint, &saved, &spare)?, spare))
    };
    let brought = bring_in();
    if !keeping.is_empty() && (brought.is_ok() || deleted.is_empty()) {
        let _ = mixdog_fsio::remove_file(&mixdog_fsio::Unlaned, &as_it_was);
    }
    let (copies, spare) = match brought {
        Ok(brought) => brought,
        Err(error) => {
            let mut told = error.message().to_owned();
            if let Err(left) = take_back(book, originals.len() - deleted.len(), renamed) {
                told = format!("{told}. Some of its own sheets still have another name or the checkpoint's sheets beside them: {}", left.message());
            }
            if !deleted.is_empty() {
                told = format!("{told}. It is without its sheets {}; the workbook as it was is kept in {}", deleted.join(", "), as_it_was.display());
            }
            let _ = active.call_member("Select", &[]);
            return Err(refused(Error::host(told)));
        }
    };
    let settled = settle(book, checkpoint, &saved, &free, &copies, &spare);
    book.put("Saved", Com::Bool(false))?;
    settled.map_err(|error| {
        Error::host(format!(
            "The workbook has every sheet of its state before the edit, but not all else was put back; that state is kept in {file}: {}",
            error.message()
        ))
    })
}

/// `Restore-ExcelCheckpoint`: with the application's alerts off (and put back as they were), the checkpoint opened read-only and
/// its sheets, names and tables put in place of the workbook's, which stays open in its window. An error says what state the
/// workbook is in; the caller then keeps the checkpoint.
pub fn restore_excel_checkpoint(book: &Obj, checkpoint: &str) -> Result<()> {
    let app = book.get("Application")?;
    let in_front = app.member("ActiveWorkbook")?;
    let alerts = app.member("DisplayAlerts")?;
    app.set_member("DisplayAlerts", Com::Bool(false))?;
    let opened = app.member("Workbooks").and_then(|books| books.call_member("Open", &[Com::from(checkpoint), Com::Null, Com::Bool(true)]));
    let outcome = opened.and_then(|opened| {
        let outcome = put_back(book, &opened, checkpoint);
        let _ = opened.call_member("Close", &[Com::Bool(false)]);
        outcome.and_then(|()| assert_checks_kept(book, checkpoint))
    });
    let _ = in_front.call_member("Activate", &[]);
    app.set_member("DisplayAlerts", alerts)?;
    outcome
}
