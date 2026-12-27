//! The Win32 and process layer: the path normalisation the ROT lookup compares with, the tick arithmetic, the GUID text
//! and the font set. No COM call is made here; the Windows layer is compared in `platform_live`.

use mixdog_office_com::platform::normalize_path;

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
