//! Post-edit syntax check over tree-sitter grammars verified by the repository corpus test.
//!
//! Only languages whose bundled tree-sitter grammar parses real files in this repository and
//! modern language constructs without `ERROR` or `MISSING` nodes are enabled here; all others are
//! excluded to prevent false warnings.

use std::path::Path;

use ast_grep_core::tree_sitter::LanguageExt;
use ast_grep_language::SupportLang;
use tree_sitter::{Node, Parser};

use crate::scan_lang::{ScanLang, scan_lang_for_path};

/// Files larger than 512 KiB are skipped silently.
///
/// Measured basis (release `mixdog-graph`, `tree-sitter 0.27` + `ast-grep-language 0.45.3` on this
/// machine, median of 3–5 runs net of process startup):
/// - ~2 MiB (`2,095,029`–`2,095,075` B) single parse: Python 716 ms (dense data literal 1,262 ms),
///   Go 659 ms, Java 594 ms — up to ~1.2–2.5 s when a broken edit parses both `after` and `before`.
/// - ~1 MiB (`1,048,502`–`1,048,527` B) single parse: Python 350 ms, Go 327 ms, Java 294 ms.
/// - ~512 KiB (`524,194`–`524,209` B) single parse: Python 178 ms, Go 171 ms, Java 149 ms
///   (~300–356 ms worst-case when broken).
/// Capping at 512 KiB keeps clean post-edit checks under ~180 ms on the durability lane while
/// covering normal source files.
pub const MAX_SYNTAX_CHECK_BYTES: usize = 512 * 1024;

/// Grammars verified by the corpus test (`corpus_enabled_languages_parse_cleanly`) to parse every
/// real file in this repository and modern constructs with zero `ERROR`/`MISSING` nodes.
///
/// Excluded grammars (18 of 31 in `ScanLang`):
/// - `rust`: fails Rust 2024 `unsafe extern` and 4 real `.rs` files in this repo (`#[cfg(...)]` in
///   struct destructuring, `if let x @ Some(_)`).
/// - `json`: fails JSONC comments and trailing commas common in `.json` config files.
/// - `bash`: fails zsh syntax (`local -a`, `${(j:,:)arr}`, glob qualifiers) and valid bash
///   `((10#$octet <= 255))` in this repo.
/// - `css`: fails SCSS (variables, nesting, `&`) and 10 real `.css` files in this repo
///   (`@container`, `var(--x,)`, `:is(...)::after`, decimal keyframe percentages).
/// - `c`, `cpp`, `objc`: fail preprocessor macros without trailing semicolons (`DECLARE_VAR(x)`,
///   `Q_OBJECT`).
/// - `javascript`: fails valid ES2018 `String.raw` tagged templates containing `\x` in this repo.
/// - `typescript`, `tsx`: fail `import('...').Type` inline import types in 7 real repo files.
/// - `kotlin`: fails valid single-line class/interface/object bodies without a semicolon before
///   `}` (`sealed interface S { data object Empty : S }`): `_class_member_declarations` requires
///   `_semi` after every member and its external scanner suppresses automatic semicolons before
///   `}` on the same line.
/// - `swift`: fails `as? [String: String] ?? [:]` / `as? Bool ?? false` in 2 real repo files.
/// - `csharp`: fails C# 11 list patterns (`[1, .. var rest]`).
/// - `php`: bundled `php_only` grammar fails valid mixed HTML+PHP templates (`<?php ... ?>`).
/// - `elixir`: fails Elixir/Phoenix LiveView triple-quoted sigils (`~H"""..."""`).
/// - `yaml`: external scanner overflows a 16-bit row counter at line 32,768, flagging valid long
///   YAML files as whole-file `ERROR`.
/// - `html`, `markdown`: error-tolerant markup/prose grammars that do not flag syntax errors.
pub const ENABLED_LANGS: &[ScanLang] = &[
    ScanLang::Builtin(SupportLang::Python),
    ScanLang::Builtin(SupportLang::Go),
    ScanLang::Builtin(SupportLang::Java),
    ScanLang::Builtin(SupportLang::Ruby),
    ScanLang::Builtin(SupportLang::Scala),
    ScanLang::Builtin(SupportLang::Lua),
    ScanLang::Builtin(SupportLang::Dart),
    ScanLang::Zig,
    ScanLang::R,
    ScanLang::Builtin(SupportLang::Solidity),
    ScanLang::Builtin(SupportLang::Haskell),
    ScanLang::Builtin(SupportLang::Hcl),
    ScanLang::Builtin(SupportLang::Nix),
];

/// Returns the verified syntax-check grammar for `path`, or `None` when the file's language is
/// unknown or excluded by the corpus.
pub fn lang_for_path(path: &Path) -> Option<ScanLang> {
    let lang = scan_lang_for_path(path)?;
    if ENABLED_LANGS.contains(&lang) { Some(lang) } else { None }
}

/// Whether `path` uses a syntax-check grammar enabled by the corpus.
pub fn is_supported_path(path: &Path) -> bool {
    lang_for_path(path).is_some()
}

/// A newly introduced syntax error found in the edited file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxIssue {
    /// 1-based line number in `after`, never earlier than the first changed line (clamped to
    /// `after`'s last line when trailing lines were deleted).
    pub line: usize,
    /// `true` when the reported site is a tree-sitter `MISSING` node rather than an `ERROR` node.
    pub missing: bool,
}

/// Checks whether an edit from `before` (`None` for a newly created file) to `after` newly
/// introduced a syntax error. Returns `None` when clean, unsupported, oversized, or when `before`
/// already had syntax errors.
pub fn check_edit(path: &Path, before: Option<&str>, after: &str) -> Option<SyntaxIssue> {
    let lang = lang_for_path(path)?;
    check_edit_with_lang(lang, before, after)
}

/// UTF-8 byte-slice wrapper around [`check_edit`]. Non-UTF-8 or oversized buffers return `None`.
pub fn check_edit_bytes(path: &Path, before: Option<&[u8]>, after: &[u8]) -> Option<SyntaxIssue> {
    let lang = lang_for_path(path)?;
    if after.len() > MAX_SYNTAX_CHECK_BYTES || before.map_or(false, |b| b.len() > MAX_SYNTAX_CHECK_BYTES) {
        return None;
    }
    let after_str = std::str::from_utf8(after).ok()?;
    let before_str = match before {
        Some(bytes) => Some(std::str::from_utf8(bytes).ok()?),
        None => None,
    };
    check_edit_with_lang(lang, before_str.map(strip_bom), strip_bom(after_str))
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn check_edit_with_lang(lang: ScanLang, before: Option<&str>, after: &str) -> Option<SyntaxIssue> {
    if after.len() > MAX_SYNTAX_CHECK_BYTES || before.map_or(false, |b| b.len() > MAX_SYNTAX_CHECK_BYTES) {
        return None;
    }
    let mut parser = Parser::new();
    parser.set_language(&lang.get_ts_language()).ok()?;

    // Fast path: a clean edit only parses `after`.
    let after_tree = parser.parse(after, None)?;
    if !after_tree.root_node().has_error() {
        return None;
    }

    let before_text = before.unwrap_or("");
    if !before_text.is_empty() {
        let before_tree = parser.parse(before_text, None)?;
        if before_tree.root_node().has_error() {
            return None;
        }
    }

    let first_changed_row = first_changed_line_0(before_text, after);
    let last_line_row = last_line_0(after);
    let anchor = first_changed_row.min(last_line_row);
    let errors = collect_innermost_errors(after_tree.root_node());

    if let Some(&(start, _, missing)) = errors.iter().filter(|&&(start, _, _)| start >= anchor).min_by_key(|&&(start, _, missing)| (start, !missing)) {
        return Some(SyntaxIssue { line: start.min(last_line_row) + 1, missing });
    }

    let any_missing = errors.iter().any(|&(_, _, m)| m);
    Some(SyntaxIssue { line: anchor + 1, missing: any_missing })
}

/// Formats one or more `(shown_path, SyntaxIssue)` findings into a single feedback line, or `None`
/// when `issues` is empty.
pub fn format_warning_line(issues: &[(&str, SyntaxIssue)]) -> Option<String> {
    match issues {
        [] => None,
        [(shown, issue)] => Some(format!("Syntax error in {shown}:{}", issue.line)),
        many => {
            const MAX_LISTED: usize = 5;
            let listed: Vec<String> = many.iter().take(MAX_LISTED).map(|(p, i)| format!("{p}:{}", i.line)).collect();
            let extra = many.len().saturating_sub(MAX_LISTED);
            if extra > 0 {
                Some(format!("Syntax errors in {} (+{extra} more)", listed.join(", ")))
            } else {
                Some(format!("Syntax errors in {}", listed.join(", ")))
            }
        }
    }
}

/// 0-based index of the first line where `before` and `after` differ (ignoring `\r` differences).
fn first_changed_line_0(before: &str, after: &str) -> usize {
    let mut b_lines = before.split('\n');
    let mut a_lines = after.split('\n');
    let mut line = 0usize;
    loop {
        match (b_lines.next(), a_lines.next()) {
            (Some(b), Some(a)) if b.trim_end_matches('\r') == a.trim_end_matches('\r') => line += 1,
            (None, None) => return line.saturating_sub(1),
            _ => return line,
        }
    }
}

fn last_line_0(text: &str) -> usize {
    text.lines().count().saturating_sub(1)
}

/// Collects innermost syntax error spans iteratively: every `MISSING` node, and every `ERROR` node
/// that contains no descendant `ERROR` or `MISSING` node.
fn collect_innermost_errors(root: Node<'_>) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    if !root.has_error() {
        return out;
    }
    let mut stack: Vec<(Node<'_>, bool, bool)> = vec![(root, false, false)];
    while let Some((node, visited, child_specific)) = stack.pop() {
        if node.is_missing() {
            let row = node.start_position().row;
            out.push((row, row, true));
            if let Some(parent) = stack.last_mut() {
                parent.2 = true;
            }
            continue;
        }
        if !visited {
            stack.push((node, true, false));
            let mut cursor = node.walk();
            if cursor.goto_first_child() {
                let start_len = stack.len();
                loop {
                    let child = cursor.node();
                    if child.has_error() || child.is_missing() {
                        stack.push((child, false, false));
                    }
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                }
                stack[start_len..].reverse();
            }
        } else {
            let self_specific = child_specific || node.is_error();
            if node.is_error() && !child_specific {
                out.push((node.start_position().row, node.end_position().row, false));
            }
            if self_specific {
                if let Some(parent) = stack.last_mut() {
                    parent.2 = true;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn parse_has_error(lang: ScanLang, source: &str) -> bool {
        let mut parser = Parser::new();
        parser.set_language(&lang.get_ts_language()).expect("set_language");
        let tree = parser.parse(source, None).expect("parse");
        tree.root_node().has_error()
    }

    #[test]
    fn corpus_enabled_languages_parse_repo_files_without_errors() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(repo_root.join(".git").exists(), "expected repository root at {}", repo_root.display());

        let files = crate::walk_classified_files(&repo_root, lang_for_path).expect("walk repo");
        assert!(!files.is_empty(), "corpus walk must find real files in this repository");

        let mut failures = Vec::new();
        for (path, lang) in files {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.len() > MAX_SYNTAX_CHECK_BYTES {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            if parse_has_error(lang, strip_bom(text)) {
                failures.push(format!("{} ({})", path.display(), lang.id()));
            }
        }
        assert!(failures.is_empty(), "enabled grammars produced error/missing nodes on real repo files:\n{}", failures.join("\n"));
    }

    #[test]
    fn corpus_enabled_languages_parse_modern_constructs_and_catch_broken_edits() {
        let cases: &[(&str, &str, &str)] = &[
            (
                "sample.py",
                "from __future__ import annotations\ntype Vec[T] = list[T]\nasync def f[T: (int, str)](a: int, /, b: T) -> Vec[T]:\n    match a:\n        case 0 | 1:\n            return [b]\n    return []\n",
                "def f(a:\n    return a\n",
            ),
            (
                "sample.go",
                "package demo\ntype Alias[T comparable] = map[T]struct{}\nfunc F[T ~int](xs []T) T {\n\tfor i := range 3 { _ = i }\n\treturn xs[0]\n}\n",
                "package demo\nfunc F( { return }\n",
            ),
            (
                "Sample.java",
                "sealed interface E permits L {}\nrecord L(int v) implements E {}\nclass C {\n    int f(E e) { return switch (e) { case L(int v) -> v; }; }\n}\n",
                "class C {\n    void f( { }\n}\n",
            ),
            (
                "sample.rb",
                "class S\n  def f(x) = x * 2\n  def g(a:)\n    case { a: }\n    in { a: Integer => n }\n      n\n    end\n  end\nend\n",
                "def f(x\n  x + 1\nend\n",
            ),
            (
                "Sample.scala",
                "opaque type Id = Long\nenum Color:\n  case Red, Green\nextension (c: Color)\n  def isRed: Boolean = c == Color.Red\n",
                "object A {\n  def f(x: Int = {\n}\n",
            ),
            ("sample.lua", "local x <const> = 42\nlocal function f(a) return a + x end\nreturn f(1)\n", "local function f(a\n  return a\nend\n"),
            (
                "sample.dart",
                "sealed class E {}\nfinal class Ok extends E { final (int, int) p; Ok(this.p); }\nint f(E e) => switch (e) { Ok(p: (var a, _)) => a };\n",
                "int f(int x {\n  return x;\n}\n",
            ),
            (
                "sample.zig",
                "const std = @import(\"std\");\npub fn add(comptime T: type, a: T, b: T) T {\n    return a + b;\n}\n",
                "pub fn add(a: i32 {\n    return a;\n}\n",
            ),
            ("sample.r", "f <- \\(x) x + 1\ny <- c(1, 2, 3) |> f()\n", "f <- function(x {\n  x + 1\n}\n"),
            (
                "sample.sol",
                "pragma solidity ^0.8.24;\nerror Bad();\ncontract C { function f(uint x) external pure returns (uint) { unchecked { return x + 1; } } }\n",
                "contract C {\n    function f(uint x {\n}\n",
            ),
            (
                "sample.hs",
                "{-# LANGUAGE GADTs, LambdaCase #-}\nmodule M where\nf :: Maybe Int -> Int\nf = \\case\n  Just x -> x\n  Nothing -> 0\n",
                "module M where\nf x = (\n",
            ),
            ("sample.tf", "locals {\n  items = [for x in [\"a\", \"b\"] : upper(x)]\n}\n", "locals {\n  items = [\n"),
            ("sample.nix", "{ description = \"demo\"; outputs = { self }: let x = 1; in { inherit x; }; }\n", "{ a = 1; b = ; }\n"),
        ];

        assert_eq!(cases.len(), ENABLED_LANGS.len(), "every enabled language must have a corpus case");
        for &(filename, valid, broken) in cases {
            let path = Path::new(filename);
            let lang = lang_for_path(path).unwrap_or_else(|| panic!("{filename} must be enabled"));
            assert!(!parse_has_error(lang, valid), "{filename} valid modern construct must parse cleanly");
            assert!(check_edit(path, Some(valid), broken).is_some(), "{filename} broken edit must be detected (ERROR or MISSING)");
            assert!(check_edit(path, Some(valid), valid).is_none(), "{filename} clean edit must stay silent");
        }
    }

    #[test]
    fn corpus_excluded_languages_fail_known_valid_constructs_and_stay_silent() {
        let excluded_failing_constructs: &[(&str, &str)] = &[
            ("lib.rs", "unsafe extern \"C\" {\n    safe fn foo(x: i32) -> i32;\n}\n"),
            ("tsconfig.json", "{\n  // JSONC comment\n  \"a\": [1, 2,],\n}\n"),
            ("init.zsh", "#!/usr/bin/env zsh\nlocal -a arr=(a b)\nprint -r -- ${(j:,:)arr}\nfor f in *.txt(N); do print $f; done\n"),
            ("script.sh", "#!/usr/bin/env bash\nfor octet in 1 2 3 4; do ((10#$octet <= 255)); done\n"),
            ("style.scss", "$primary: #333;\n.parent {\n  .child { color: $primary; &:hover { color: red; } }\n}\n"),
            ("style.css", "@container chat-pane (max-width: 419px) {\n  .a { color: var(--x,) red; }\n}\n"),
            ("main.c", "#define DECLARE_VAR(name) int name = 0;\nDECLARE_VAR(counter)\nint main(void) { return counter; }\n"),
            ("widget.cpp", "class Widget {\n    Q_OBJECT\npublic:\n    int x;\n};\n"),
            ("view.m", "#define MY_DECL(x) int x;\nMY_DECL(a)\nint f(void) { return a; }\n"),
            ("app.mjs", "const s = String.raw`C:\\Users\\me\\x.py`;\n"),
            ("types.ts", "interface T { ranges: import('monaco-editor').Range[]; }\n"),
            ("comp.tsx", "interface P { key: import('monaco-editor').Range[]; }\n"),
            ("Sample.kt", "sealed interface S { data object Empty : S }\n"),
            ("bridge.swift", "func f(_ d: [String: Any]) -> [String: String] { return d[\"k\"] as? [String: String] ?? [:] }\n"),
            ("pat.cs", "class C { int F(int[] a) => a switch { [1, .. var rest] => rest.Length, _ => 0 }; }\n"),
            ("tmpl.php", "<?php if ($ok): ?><div><?= $x ?></div><?php endif; ?>\n"),
            ("page.ex", "defmodule P do\n  def render(assigns), do: ~H\"\"\"<div><%= @name %></div>\"\"\"\nend\n"),
        ];

        for &(filename, valid_code) in excluded_failing_constructs {
            let path = Path::new(filename);
            assert!(lang_for_path(path).is_none(), "{filename} must be excluded from syntax checking");
            let raw_lang = scan_lang_for_path(path).unwrap_or_else(|| panic!("{filename} must exist in scan_lang"));
            assert!(
                parse_has_error(raw_lang, valid_code),
                "expected bundled grammar for {filename} to reject valid construct; re-evaluate exclusion if upgraded"
            );
            assert!(check_edit(path, Some(""), "((( broken").is_none(), "excluded {filename} must stay silent");
        }

        // YAML external scanner overflows 16-bit row counter at line 32,768.
        let yaml_path = Path::new("big.yml");
        assert!(lang_for_path(yaml_path).is_none(), "yaml must be excluded");
        let long_yaml = format!("items:\n{}", "- a\n".repeat(33_000));
        assert!(parse_has_error(ScanLang::Builtin(SupportLang::Yaml), &long_yaml));

        // HTML and Markdown are error-tolerant markup/prose grammars.
        assert!(lang_for_path(Path::new("index.html")).is_none());
        assert!(lang_for_path(Path::new("README.md")).is_none());
    }

    #[test]
    fn reported_line_is_never_before_first_changed_line_and_sees_missing_nodes() {
        // Defect (3): outer ERROR wrapping lines 1..N must not report line 1 when the edit starts at line 6.
        let before = "def outer():\n    a = 1\n    b = 2\n    c = 3\n    d = 4\n    return a + b + c + d\n";
        let after = "def outer():\n    a = 1\n    b = 2\n    c = 3\n    d = 4\n    return (a + b + c + d\n";
        let issue = check_edit(Path::new("app.py"), Some(before), after).expect("broken edit");
        assert!(issue.line >= 6, "reported line {} must be >= first changed line 6", issue.line);

        // Defect (3): MISSING-only parse error (no ERROR node, only MISSING `)`) is detected.
        let go_before = "package main\n\nfunc ok() {\n\treturn\n}\n";
        let go_after = "package main\n\nfunc ok( {\n\treturn\n}\n";
        let go_issue = check_edit(Path::new("main.go"), Some(go_before), go_after).expect("missing-node error must be detected");
        assert!(go_issue.missing, "expected MISSING-node detection, got {go_issue:?}");
        assert!(go_issue.line >= 3, "reported line {} must be >= first changed line 3", go_issue.line);
    }

    #[test]
    fn preexisting_errors_and_oversized_files_stay_silent() {
        let broken_before = "def f(:\n    return 1\n";
        let broken_after = "def f(:\n    return 2\n";
        assert!(check_edit(Path::new("app.py"), Some(broken_before), broken_after).is_none());

        // File exceeding MAX_SYNTAX_CHECK_BYTES is skipped silently.
        let big = format!("x = 1\n{}\ny = (\n", "a = 1\n".repeat(MAX_SYNTAX_CHECK_BYTES / 6 + 10));
        assert!(big.len() > MAX_SYNTAX_CHECK_BYTES);
        assert!(check_edit(Path::new("big.py"), Some("x = 1\n"), &big).is_none());
    }

    #[test]
    fn warning_format_is_always_single_line() {
        assert_eq!(format_warning_line(&[]), None);
        let one = format_warning_line(&[("src/app.py", SyntaxIssue { line: 12, missing: false })]).unwrap();
        assert_eq!(one, "Syntax error in src/app.py:12");
        assert!(!one.contains('\n'));

        let two = format_warning_line(&[("a.py", SyntaxIssue { line: 4, missing: false }), ("b.go", SyntaxIssue { line: 9, missing: true })]).unwrap();
        assert_eq!(two, "Syntax errors in a.py:4, b.go:9");
        assert!(!two.contains('\n'));
    }
}
