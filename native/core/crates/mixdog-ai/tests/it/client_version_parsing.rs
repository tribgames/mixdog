use mixdog_ai::client_versions::max_semver;
use mixdog_ai::client_versions::parse_cursor_install_build;
use mixdog_ai::client_versions::parse_npm_latest;

#[test]
fn the_highest_valid_version_wins_by_number_not_by_text_and_the_invalid_are_ignored() {
    assert_eq!(max_semver(&[Some("1.9.9"), Some("1.10.0")]).as_deref(), Some("1.10.0"));
    assert_eq!(max_semver(&[Some("2.0.0"), Some("10.0.0"), Some("9.9.9")]).as_deref(), Some("10.0.0"));
    assert_eq!(max_semver(&[None, Some(""), Some("nope"), Some(" 1.2.3 "), Some("1.2")]).as_deref(), Some("1.2.3"), "candidates are trimmed first");
    assert_eq!(max_semver(&[Some("1.2.3"), Some("1.2.3")]).as_deref(), Some("1.2.3"));
    assert_eq!(max_semver(&[Some("1.0.0"), Some("1.0.1"), Some("0.9.9")]).as_deref(), Some("1.0.1"));
    assert_eq!(max_semver(&[None, Some("x")]), None);
    assert_eq!(max_semver(&[]), None);
}

#[test]
fn npms_latest_is_the_registry_documents_version_when_it_is_a_plain_version() {
    assert_eq!(parse_npm_latest(r#"{"name": "x", "version": "2.1.5"}"#).as_deref(), Some("2.1.5"));
    assert_eq!(parse_npm_latest(r#"{"version": " 2.1.5 "}"#).as_deref(), Some("2.1.5"));
    for body in [
        r#"{"version": "2.1"}"#,
        r#"{"version": "2.1.5-rc.1"}"#,
        r#"{"version": 215}"#,
        r#"{"version": null}"#,
        r#"{"version": ""}"#,
        r#"{"name": "x"}"#,
        "not json",
        "",
        "[]",
    ] {
        assert_eq!(parse_npm_latest(body), None, "{body}");
    }
}

#[test]
fn cursors_installer_script_names_the_build_in_its_download_url() {
    let script = "#!/bin/sh\nURL=https://downloads.cursor.com/lab/2025.08.12-0a1b2c3d4e/linux/x64/agent-cli.tar.gz\n";
    assert_eq!(parse_cursor_install_build(script).as_deref(), Some("cli-2025.08.12-0a1b2c3d4e"));
    let twice = "x downloads.cursor.com/lab/2025.01.01-aaaaaa/ y downloads.cursor.com/lab/2026.01.01-bbbbbb/";
    assert_eq!(parse_cursor_install_build(twice).as_deref(), Some("cli-2025.01.01-aaaaaa"), "the first build named");
    for body in [
        "",
        "downloads.cursor.com/lab/2025.08.12-ABCDEF/",
        "downloads.cursor.com/lab/2025.08.12-abcde/",
        "downloads.cursor.com/lab/2025.8.12-abcdef/",
        "downloads.cursor.com/lab/2025.08.12-abcdef",
        "downloads.example.com/lab/2025.08.12-abcdef/",
    ] {
        assert_eq!(parse_cursor_install_build(body), None, "{body}");
    }
}
