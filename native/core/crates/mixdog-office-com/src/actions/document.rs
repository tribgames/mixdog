//! What a document is made to do beyond reading and editing: `Save-DocumentCopy`, `Restore-ExcelCheckpoint`,
//! `Rollback-LiveDocument` and `Render-Document` of `office-com-host.ps1`. (`Save-Document` is [`crate::office::save_document`].)

use std::time::Duration;

use mixdog_fsio::WriteProof;

use super::Actions;
use super::null_call;
use super::text;
use crate::com::Error;
use crate::com::Obj;
use crate::com::Result;
use crate::com::SafeArray;
use crate::com::Value as Com;
use crate::office::save_format_for_path;

/// How long a rendered file is waited for.
const RENDER_WAIT: Duration = Duration::from_secs(30);

/// How long the wait pauses between looks.
const RENDER_POLL_MS: u32 = 150;

/// The PDF type of a workbook's export (`xlTypePDF`) and of a document's (`wdExportFormatPDF`).
const EXCEL_PDF: i32 = 0;
const WORD_PDF: i32 = 17;
/// `ppSaveAsPDF`.
const POWERPOINT_PDF: i32 = 32;

/// `$collection.Item($index)`: a parameterized property read; `$null` has no method to call.
pub(crate) fn item_with(collection: &Com, index: Com) -> Result<Com> {
    match collection.as_obj() {
        Some(collection) => collection.get_with("Item", &[index]),
        None => Err(null_call()),
    }
}

/// `@($collection)`: the items of a collection, or the one value that is not one.
pub(crate) fn items_of(value: &Com) -> Result<Vec<Com>> {
    match value.as_obj() {
        Some(collection) => collection.items(),
        None => Ok(vec![value.clone()]),
    }
}

/// `Save-DocumentCopy`: a workbook's `SaveCopyAs(path)` and a deck's `SaveCopyAs(path, format)`. Word has no copy command (`SaveAs2`
/// would move the document to the new file), so its document is saved where it is and that file is copied: the session stays on
/// its own target and a later edit and save land there.
pub fn save_document_copy(document: &Obj, format: &str, output: &str) -> Result<()> {
    match format {
        "docx" => {
            document.call("Save", &[])?;
            let full_name = document.get("FullName")?;
            let source = full_name.as_str().ok_or_else(|| Error::host("The document has no file to copy".to_owned()))?;
            copy_saved_file(source, output)
        }
        "xlsx" => document.call("SaveCopyAs", &[Com::from(output)]).map(|_| ()),
        "pptx" => {
            let save_format = save_format_for_path(format, output).unwrap_or(24);
            document.call("SaveCopyAs", &[Com::from(output), Com::I4(save_format)]).map(|_| ())
        }
        other => Err(Error::host(format!("Save-copy is unsupported for .{other}"))),
    }
}

/// A saved document's file copied to `output`.
fn copy_saved_file(source: &str, output: &str) -> Result<()> {
    mixdog_fsio::copy(&mixdog_fsio::Unlaned, source, output)
        .map(|_| ())
        .map_err(|error| Error::host(format!("Save-copy of {source} to {output} failed: {error}")))
}

/// `xlWorksheet` (a chart sheet has no tables), `xlSheetVisible`, `xlExcelLinks`, `xlLinkTypeExcelLinks`, `xlCellTypeAllValidation`.
const WORKSHEET: i64 = -4167;
const SHEET_VISIBLE: i32 = -1;
const EXCEL_LINKS: i32 = 1;
const VALIDATED_CELLS: i32 = -4174;

/// A sheet of the checkpoint, and what its copy needs to know of it.
struct Saved {
    sheet: Com,
    name: String,
    visible: Com,
    worksheet: bool,
    tables: bool,
}

fn text_member(object: &Com, name: &str) -> Result<String> {
    Ok(object.member(name)?.as_str().unwrap_or_default().to_owned())
}

/// The checkpoint's sheets, each made visible there: Excel does not copy a very hidden one.
fn saved_sheets(checkpoint: &Com) -> Result<Vec<Saved>> {
    let mut saved = Vec::new();
    for sheet in items_of(&checkpoint.member("Sheets")?)? {
        let worksheet = sheet.member("Type")?.as_i64() == Some(WORKSHEET);
        let tables = worksheet && sheet.member("ListObjects")?.member("Count")?.as_i64() != Some(0);
        let visible = sheet.member("Visible")?;
        sheet.set_member("Visible", Com::I4(SHEET_VISIBLE))?;
        saved.push(Saved { name: text_member(&sheet, "Name")?, visible, worksheet, tables, sheet });
    }
    Ok(saved)
}

fn position(index: usize) -> Com {
    Com::I4(i32::try_from(index).unwrap_or(i32::MAX))
}

fn delete_sheets(sheets: &[Com]) -> Result<()> {
    for sheet in sheets {
        sheet.set_member("Visible", Com::I4(SHEET_VISIBLE))?;
        sheet.call_member("Delete", &[])?;
    }
    Ok(())
}

/// The checkpoint's sheets copied behind the workbook's own, once the sheets `replaced` are deleted. Answers the copies, in the
/// checkpoint's order, and the empty sheet after them that kept the workbook from being without one.
///
/// Sheets copied in one call keep their formulas, charts and checks to each other. Excel does not copy a table that way (it was seen
/// to crash), so a sheet with one is copied by itself: what reads across is then a link to the checkpoint, which is turned to the
/// workbook itself. A protected sheet refuses that.
fn copy_in(book: &Obj, checkpoint: &Com, saved: &[Saved], replaced: &[Com]) -> Result<(Vec<Com>, Com)> {
    let sheets = book.get("Sheets")?;
    let last = item_with(&sheets, sheets.member("Count")?)?;
    let spare = book.get("Worksheets")?.call_member("Add", &[Com::Missing, last])?;
    delete_sheets(replaced)?;
    let before = sheets.member("Count")?.as_i64().and_then(|count| usize::try_from(count).ok()).unwrap_or_default();
    let together: Vec<Com> = saved.iter().filter(|saved| !saved.tables).map(|saved| Com::from(saved.name.as_str())).collect();
    if !together.is_empty() {
        item_with(&checkpoint.member("Sheets")?, SafeArray::one_d(0, together).into())?.call_member("Copy", &[spare.clone()])?;
    }
    for (index, table_sheet) in saved.iter().enumerate().filter(|(_, saved)| saved.tables) {
        table_sheet.sheet.call_member("Copy", &[item_with(&sheets, position(before + index))?])?;
    }
    book.call("Activate", &[])?;
    spare.call_member("Select", &[])?;
    let source = text_member(checkpoint, "FullName")?;
    if let Com::Array(links) = book.call("LinkSources", &[Com::I4(EXCEL_LINKS)])?
        && links.data().iter().any(|link| link.as_str().is_some_and(|link| link.eq_ignore_ascii_case(&source)))
    {
        book.call("ChangeLink", &[Com::from(source), book.get("FullName")?, Com::I4(EXCEL_LINKS)])?;
    }
    let mut copies = Vec::new();
    for (index, saved) in saved.iter().enumerate() {
        let copy = item_with(&sheets, position(before + index))?;
        if saved.worksheet {
            restore_pivot_sources(&saved.sheet, &copy)?;
        }
        copies.push(copy);
    }
    Ok((copies, spare))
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
        wanted.push((text_member(&name, "Name")?, text_member(&name, "RefersTo")?, name));
    }
    let names = book.get("Names")?;
    let mut held = Vec::new();
    for name in items_of(&names)? {
        let (label, refers_to) = (text_member(&name, "Name")?, text_member(&name, "RefersTo")?);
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

/// How many conditional formats a sheet has and how many of its cells have a check; a protected sheet does not say the second.
fn check_counts(sheet: &Com) -> Result<(Option<i64>, Option<f64>)> {
    let cells = sheet.member("Cells")?;
    let formats = cells.member("FormatConditions")?.member("Count")?.as_i64();
    let validated = cells.call_member("SpecialCells", &[Com::I4(VALIDATED_CELLS)]).and_then(|cells| cells.member("CountLarge"));
    Ok((formats, validated.ok().and_then(|count| count.as_f64())))
}

/// The workbook's sheets replaced by the checkpoint's. Answers the sheets that lost checks or conditional formats.
fn replace_sheets(book: &Obj, checkpoint: &Com, saved: &[Saved], originals: &[Com]) -> Result<Vec<String>> {
    let (copies, spare) = copy_in(book, checkpoint, saved, originals)?;
    restore_workbook_names(book, checkpoint)?;
    let mut lost = Vec::new();
    let apart = saved.iter().any(|saved| saved.tables);
    for (saved, copy) in saved.iter().zip(&copies) {
        if apart && saved.worksheet && check_counts(&saved.sheet)? != check_counts(copy)? {
            lost.push(saved.name.clone());
        }
        copy.set_member("Visible", saved.visible.clone())?;
    }
    spare.call_member("Delete", &[])?;
    let active = text_member(&checkpoint.member("ActiveSheet")?, "Name")?;
    item_with(&book.get("Sheets")?, Com::from(active))?.call_member("Select", &[])?;
    Ok(lost)
}

/// The workbook put back from the open checkpoint. The sheets are copied in twice: beside the workbook's own, to see that every one
/// comes in whole before any of those is deleted, and then for good, once their names and their tables' names are free.
fn put_back(book: &Obj, checkpoint: &Com, file: &str) -> Result<()> {
    let refused =
        |error: Error| Error::host(format!("The workbook was not put back to its state before the edit, which is kept in {file}: {}", error.message()));
    let saved = saved_sheets(checkpoint).map_err(refused)?;
    let originals = items_of(&book.get("Sheets")?)?;
    let active = book.get("ActiveSheet")?;
    let proven = copy_in(book, checkpoint, &saved, &[]).map(drop);
    let cleared = items_of(&book.get("Sheets")?).and_then(|sheets| delete_sheets(sheets.get(originals.len()..).unwrap_or_default()));
    if let Err(error) = proven.and(cleared) {
        let _ = active.call_member("Select", &[]);
        return Err(refused(error));
    }
    let replaced = replace_sheets(book, checkpoint, &saved, &originals);
    book.put("Saved", Com::Bool(false))?;
    match replaced {
        Ok(lost) if lost.is_empty() => Ok(()),
        Ok(lost) => Err(Error::host(format!(
            "The workbook was put back, but drop-down checks or conditional formats that read another sheet are gone from {}; its state before the edit is kept in {file}",
            lost.join(", ")
        ))),
        Err(error) => Err(Error::host(format!("The workbook was put back only in part; its state before the edit is kept in {file}: {}", error.message()))),
    }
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
        outcome
    });
    let _ = in_front.call_member("Activate", &[]);
    app.set_member("DisplayAlerts", alerts)?;
    outcome
}
/// `Rollback-LiveDocument`: Word's undo stack, a workbook's checkpoint, or PowerPoint's Undo command, once per unit.
pub fn rollback_live_document(document: &Obj, format: &str, checkpoint: &str, undo_units: i32) -> Result<()> {
    match format {
        "docx" => {
            if undo_units > 0 {
                document.call("Undo", &[Com::I4(undo_units)])?;
            }
            Ok(())
        }
        "xlsx" => restore_excel_checkpoint(document, checkpoint),
        "pptx" => {
            for _ in 0..undo_units {
                document.get("Application")?.member("CommandBars")?.call_member("ExecuteMso", &[Com::from("Undo")])?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// What a sheet's page setup was before the render changed it.
struct PageSetupBefore {
    page_setup: Com,
    zoom: Com,
    fit_wide: Com,
    fit_tall: Com,
}

/// `$pageSetup.Zoom -eq $false`: a sheet that declares a fit has no zoom.
fn zoom_is_off(zoom: &Com) -> bool {
    match zoom {
        Com::Bool(flag) => !*flag,
        other => other.as_i64() == Some(0),
    }
}

/// One sheet previewed one page wide, when it has no fit of its own (a sheet that declares a fit prints by it, and the
/// review shows that print); its page setup is kept in `states` to be put back.
fn fit_sheet_to_one_page_wide(sheet: &Com, states: &mut Vec<PageSetupBefore>) -> Result<()> {
    let page_setup = sheet.member("PageSetup")?;
    if zoom_is_off(&page_setup.member("Zoom")?) {
        return Ok(());
    }
    let before = PageSetupBefore {
        page_setup: page_setup.clone(),
        zoom: page_setup.member("Zoom")?,
        fit_wide: page_setup.member("FitToPagesWide")?,
        fit_tall: page_setup.member("FitToPagesTall")?,
    };
    states.push(before);
    page_setup.set_member("Zoom", Com::Bool(false))?;
    page_setup.set_member("FitToPagesWide", Com::I4(1))?;
    page_setup.set_member("FitToPagesTall", Com::Bool(false))
}

fn export_workbook(document: &Obj, output: &str, states: &mut Vec<PageSetupBefore>) -> Result<()> {
    for sheet in items_of(&document.get("Worksheets")?)? {
        let _ = fit_sheet_to_one_page_wide(&sheet, states);
    }
    document.call("ExportAsFixedFormat", &[Com::I4(EXCEL_PDF), Com::from(output)]).map(|_| ())
}

fn restore_page_setups(states: Vec<PageSetupBefore>) {
    for before in states {
        let restore = || -> Result<()> {
            before.page_setup.set_member("Zoom", before.zoom.clone())?;
            before.page_setup.set_member("FitToPagesWide", before.fit_wide.clone())?;
            before.page_setup.set_member("FitToPagesTall", before.fit_tall.clone())
        };
        let _ = restore();
    }
}

/// `Render-Document`: the PDF export of the format, then the wait for the file. PowerPoint honours only the first
/// `SaveCopyAs` PDF export per open presentation and silently ignores later ones, so a session host reopens the deck
/// before every repeat export.
pub fn render_document<P: WriteProof>(actions: &Actions<'_, P>, document: &Obj, format: &str, output: &str) -> std::result::Result<(), String> {
    match format {
        "docx" => {
            document.call("ExportAsFixedFormat", &[Com::from(output), Com::I4(WORD_PDF)]).map_err(text)?;
        }
        "xlsx" => {
            let mut states = Vec::new();
            let exported = export_workbook(document, output, &mut states);
            restore_page_setups(states);
            exported.map_err(text)?;
        }
        "pptx" => {
            document.call("SaveCopyAs", &[Com::from(output), Com::I4(POWERPOINT_PDF)]).map_err(text)?;
        }
        _ => {}
    }
    wait_for_file(actions, output)
}

/// `SaveCopyAs` can return before the PDF is on disk: waits for the file to exist with a stable, non-zero size.
fn wait_for_file<P: WriteProof>(actions: &Actions<'_, P>, output: &str) -> std::result::Result<(), String> {
    let platform = actions.env.platform;
    let deadline = platform.now() + RENDER_WAIT;
    let mut last_size: i64 = -1;
    while platform.now() < deadline {
        if actions.exists(output) {
            let length = mixdog_fsio::metadata(actions.proof, output).map_err(|error| error.to_string())?.len();
            let size = i64::try_from(length).unwrap_or(i64::MAX);
            if size > 0 && size == last_size {
                return Ok(());
            }
            last_size = size;
        }
        platform.sleep(RENDER_POLL_MS);
    }
    Err(format!("Rendered PDF did not appear at {output} within 30 seconds."))
}
