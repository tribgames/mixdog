//! The Win32 and process layer: the path normalisation the ROT lookup compares with, the tick arithmetic, the GUID text
//! and the font set. No COM call is made here; the Windows layer is compared in `platform_live`.

use mixdog_office_com::platform::FILETIME_TO_TICKS_OFFSET;
use mixdog_office_com::platform::FontSet;
use mixdog_office_com::platform::guid_text_n;
use mixdog_office_com::platform::normalize_path;
use mixdog_office_com::platform::office_process_name;
use mixdog_office_com::platform::ticks_from_filetime;

#[test]
fn normalize_path_drops_the_bang_and_the_trailing_separators() {
    assert_eq!(normalize_path("!C:\\a\\b.xlsx"), "C:\\a\\b.xlsx");
    assert_eq!(normalize_path("!!C:\\a\\b.xlsx  "), "C:\\a\\b.xlsx");
    assert_eq!(normalize_path("  !C:\\a\\b.xlsx"), "C:\\a\\b.xlsx");
    assert_eq!(normalize_path("C:\\a\\b\\"), "C:\\a\\b");
    assert_eq!(normalize_path("C:\\a\\b\\\\"), "C:\\a\\b");
    assert_eq!(normalize_path("C:/a/b/"), "C:\\a\\b");
    assert_eq!(normalize_path("C:\\"), "C:");
}

#[test]
fn normalize_path_resolves_dots_and_repeated_separators_as_get_full_path_does() {
    assert_eq!(normalize_path("C:\\a\\.\\x\\..\\b.xlsx"), "C:\\a\\b.xlsx");
    assert_eq!(normalize_path("C:/a//b.xlsx"), "C:\\a\\b.xlsx");
    assert_eq!(normalize_path("C:\\..\\a"), "C:\\a");
    assert_eq!(normalize_path("c:\\A\\b.xlsx"), "c:\\A\\b.xlsx");
}

#[test]
fn normalize_path_turns_a_file_uri_into_its_local_path() {
    assert_eq!(normalize_path("file:///C:/a/b%20c.docx"), "C:\\a\\b c.docx");
    assert_eq!(normalize_path("FILE:///C:/a/b.docx"), "C:\\a\\b.docx");
    assert_eq!(normalize_path("file:///C:/a/b.docx#page"), "C:\\a\\b.docx");
    assert_eq!(normalize_path("file:///C:/d%C3%A9j%C3%A0.xlsx"), "C:\\d\u{e9}j\u{e0}.xlsx");
    assert_eq!(normalize_path("file://server/share/x.xlsx"), "\\\\server\\share\\x.xlsx");
    assert_eq!(normalize_path("!file:///C:/a/b.docx"), "C:\\a\\b.docx");
}

#[test]
fn normalize_path_keeps_unc_paths_and_gives_nothing_for_blank_or_invalid_text() {
    assert_eq!(normalize_path("\\\\server\\share\\x\\y\\"), "\\\\server\\share\\x\\y");
    assert_eq!(normalize_path(""), "");
    assert_eq!(normalize_path(" \t\r\n"), "");
    assert_eq!(normalize_path("!"), "");
    assert_eq!(normalize_path("C:\\a\0b"), "");
}

#[cfg(windows)]
#[test]
fn normalize_path_makes_a_relative_path_absolute() {
    let expected = std::path::absolute("a\\b.xlsx").unwrap().to_string_lossy().into_owned();
    assert_eq!(normalize_path("a\\b.xlsx"), expected);
    assert_eq!(normalize_path("!a\\b.xlsx\\"), expected);
}

#[test]
fn ticks_add_the_distance_between_the_filetime_and_the_dotnet_epoch() {
    assert_eq!(FILETIME_TO_TICKS_OFFSET, 504_911_232_000_000_000);
    assert_eq!(ticks_from_filetime(0), 504_911_232_000_000_000);
    // 1970-01-01T00:00:00Z is 116444736000000000 in FILETIME and 621355968000000000 in .NET ticks.
    assert_eq!(ticks_from_filetime(116_444_736_000_000_000), 621_355_968_000_000_000);
}

#[test]
fn guid_text_is_thirty_two_lowercase_hex_digits_in_field_order() {
    let text = guid_text_n(0x0123_4567, 0x89ab, 0xcdef, [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
    assert_eq!(text, "0123456789abcdef0123456789abcdef");
    let padded = guid_text_n(1, 2, 3, [0, 0, 0, 0, 0, 0, 0, 255]);
    assert_eq!(padded, "000000010002000300000000000000ff");
    assert_eq!(padded.len(), 32);
}

#[test]
fn process_names_of_the_formats() {
    assert_eq!(office_process_name("docx"), "WINWORD");
    assert_eq!(office_process_name("xlsx"), "EXCEL");
    assert_eq!(office_process_name("pptx"), "POWERPNT");
    assert_eq!(office_process_name("pdf"), "");
    assert_eq!(office_process_name(""), "");
}

#[test]
fn a_font_set_keeps_the_first_spelling_of_a_name() {
    let mut fonts = FontSet::default();
    assert!(fonts.is_empty());
    fonts.insert("Arial");
    fonts.insert("ARIAL");
    assert_eq!(fonts.iter().collect::<Vec<_>>(), vec!["Arial"]);
}
