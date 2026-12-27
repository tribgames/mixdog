//! What the panels put on the screen: each panel is painted into a grid and its rows are read back as text.

use mixdog_term::frame::Grid;
use mixdog_term::paint::Painter;
use mixdog_tui_widgets::picker::{PickerItem, PickerProps, paint_picker, picker_rows};
use mixdog_tui_widgets::sign_in_url::CopyStatus;
use mixdog_tui_widgets::text_entry::{TextEntryDraft, TextEntryProps, paint_text_entry};

/// Paints with `draw` onto a grid `columns` wide and returns the rows it reports and the text of every row.
fn screen(columns: u16, draw: impl Fn(&mut Painter) -> u16) -> (u16, Vec<String>) {
    let mut tall = Grid::new(columns, 60);
    let rows = draw(&mut Painter::new(&mut tall));
    let mut grid = Grid::new(columns, rows.max(1));
    draw(&mut Painter::new(&mut grid));
    (rows, (0..rows.max(1)).map(|y| grid.row_text(y).trim_end().to_owned()).collect())
}

fn has_row(rows: &[String], needle: &str) -> bool {
    rows.iter().any(|row| row.contains(needle))
}

// ---- the confirm bar -----------------------------------------------------------------------------------------------------

// ---- the command palette ------------------------------------------------------------------------------------------------

// ---- the picker -----------------------------------------------------------------------------------------------------------

#[test]
fn a_picker_lists_its_items_under_the_title_and_reports_its_height() {
    let items = vec![PickerItem::new("a", "Alpha"), PickerItem::new("b", "Beta"), PickerItem::new("c", "Gamma")];
    let mut props = PickerProps::new(items, "Pick one");
    props.description = "Choose carefully".to_owned();
    props.columns = 60;
    let (rows, text) = screen(60, |painter| paint_picker(painter, 0, 0, &props, 1, -1, CopyStatus::Idle));
    assert_eq!(rows, picker_rows(&props, 1));
    let title = text.iter().position(|row| row.contains("Pick one")).expect("the title");
    let alpha = text.iter().position(|row| row.contains("Alpha")).expect("Alpha");
    assert!(title < text.iter().position(|row| row.contains("Choose carefully")).expect("description"));
    assert!(alpha < text.iter().position(|row| row.contains("Beta")).expect("Beta"));
    assert!(has_row(&text, "Gamma"));
    assert!(text.iter().all(|row| row.chars().count() <= 60));
}

#[test]
fn a_long_list_shows_one_page_with_the_selected_row_in_it() {
    let items: Vec<PickerItem> = (0..30).map(|index| PickerItem::new(&format!("v{index}"), &format!("Item{index:02}"))).collect();
    let mut props = PickerProps::new(items, "Many");
    props.columns = 60;
    let (_, text) = screen(60, |painter| paint_picker(painter, 0, 0, &props, 20, -1, CopyStatus::Idle));
    assert!(has_row(&text, "Item20"), "the selected item is on screen");
    assert!(!has_row(&text, "Item00") && !has_row(&text, "Item29"), "only a page is drawn");
    let shown = text.iter().filter(|row| row.contains("Item")).count();
    assert!((1..=8).contains(&shown), "{shown} items drawn");
}

#[test]
fn a_sign_in_address_is_drawn_whole_under_the_list_and_never_cut() {
    let url = format!("https://example.test/auth?state={}", "x".repeat(80));
    let mut props = PickerProps::new(vec![PickerItem::new("a", "Alpha")], "Sign in");
    props.detail = url.clone();
    props.columns = 60;
    let (_, text) = screen(60, |painter| paint_picker(painter, 0, 0, &props, 0, -1, CopyStatus::Idle));
    let joined: String = text.iter().filter(|row| row.contains("example.test") || row.contains("xxxx")).map(|row| row.trim()).collect();
    assert!(joined.contains(&url), "{joined}");
}

// ---- the sign-in address block -----------------------------------------------------------------------------------------------

// ---- the text entry -----------------------------------------------------------------------------------------------------------

#[test]
fn a_masked_entry_never_paints_the_secret() {
    let mut props = TextEntryProps::new("API key");
    props.mask = true;
    let draft = TextEntryDraft::new("sk-secret-value");
    let (_, text) = screen(80, |painter| paint_text_entry(painter, 0, 0, &props, &draft, CopyStatus::Idle));
    assert!(!text.join("\n").contains("secret"), "{text:?}");
}

// ---- the question panel ------------------------------------------------------------------------------------------------------------
