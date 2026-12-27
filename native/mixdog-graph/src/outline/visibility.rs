use std::collections::HashSet;

use super::signature::{has_any_modifier, has_modifier, is_word_byte, skip_spaces, starts_word_at};
use super::symbols::Candidate;

pub(super) enum FileVisibility {
    None,
    /// Names an `export { a, b as c }` clause or an `export default a`
    /// statement makes visible, none of which touch the declaration itself.
    Script(HashSet<String>),
    /// `(byte offset, hides what follows)` for each bare `private` /
    /// `protected` / `public` line and each marker RESET (a class/module body
    /// opening, a dedented `end`).
    Ruby(Vec<(usize, bool)>),
    /// `Some(names)` = the module header has an export list and only those
    /// names leave the module; `None` = no export list, so everything does.
    Haskell(Option<HashSet<String>>),
}

impl FileVisibility {
    pub(super) fn of(graph_lang: &str, text: &str) -> Self {
        match graph_lang {
            "typescript" | "javascript" => Self::Script(export_clause_names(text)),
            "ruby" => Self::Ruby(ruby_sections(text)),
            "haskell" => Self::Haskell(haskell_export_list(text)),
            _ => Self::None,
        }
    }

    /// The file states that `name` leaves the module, without saying so on
    /// the declaration.
    fn names(&self, name: &str) -> bool {
        match self {
            Self::Script(names) => names.contains(name),
            _ => false,
        }
    }
}

pub(super) fn is_exported(graph_lang: &str, candidate: &Candidate, head: &str, top_level: bool, local: bool, text: &str, visibility: &FileVisibility) -> bool {
    let name = candidate.name.as_str();
    if local {
        return false;
    }
    match graph_lang {
        "typescript" | "javascript" => !candidate.member && candidate.kind != "method" && (candidate.rule_exported || visibility.names(name)),
        // `#[macro_export]` is an attribute item ABOVE the declaration, so it
        // is the one export marker that is not in the head.
        "rust" => has_modifier(head, "pub") || (candidate.kind == "macro" && macro_exported(text, candidate.start_byte)),
        "zig" => has_modifier(head, "pub"),
        "go" => name.starts_with(|ch: char| ch.is_uppercase()),
        "python" => top_level && !name.starts_with('_'),
        "java" | "csharp" => has_modifier(head, "public"),
        "kotlin" | "scala" | "swift" => !has_any_modifier(head, &["private", "protected", "internal", "fileprivate"]),
        "php" => !has_any_modifier(head, &["private", "protected"]),
        "ruby" => match visibility {
            FileVisibility::Ruby(sections) => ruby_exported(text, sections, candidate.start_byte),
            _ => true,
        },
        // Elixir marks a private definition with a trailing `p` on the
        // defining form: `defp` / `defmacrop` / `defguardp` are private,
        // `def` / `defmacro` / `defmodule` / `defprotocol` are not.
        "elixir" => !head.split(|ch: char| !ch.is_alphanumeric() && ch != '_').next().is_some_and(|form| form.ends_with('p')),
        // The module header IS the file's identity and an instance is global
        // in Haskell: neither one is ever named in an export list.
        "haskell" => match (candidate.kind, visibility) {
            ("module" | "instance", _) => true,
            (_, FileVisibility::Haskell(Some(names))) => names.contains(name),
            _ => true,
        },
        // A contract function states its visibility; a FILE-LEVEL free
        // function may not carry one at all and is importable by any file.
        "solidity" => match candidate.kind {
            "function" => top_level || has_any_modifier(head, &["public", "external"]),
            _ => true,
        },
        "c" | "cpp" | "objc" => !has_modifier(head, "static"),
        "dart" => !name.starts_with('_'),
        // `local function helper()` is exactly Lua's file-private form.
        "lua" => !has_modifier(head, "local"),
        "bash" | "r" | "hcl" => true,
        _ => candidate.rule_exported,
    }
}

fn export_clause_names(text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let bytes = text.as_bytes();
    for (start, _) in text.match_indices("export") {
        if !starts_word_at(text, start, "export") || start.checked_sub(1).is_some_and(|before| is_word_byte(bytes[before])) {
            continue;
        }
        let mut at = skip_spaces(bytes, start + "export".len());
        if starts_word_at(text, at, "default") {
            // `export default expression;` exports a declaration only when
            // the expression IS one name (`export default Panel;`).
            let value_start = skip_spaces(bytes, at + "default".len());
            let value_end =
                text[value_start..].find(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$')).map_or(text.len(), |offset| value_start + offset);
            let rest = text[value_end..].trim_start_matches([' ', '\t', '\r']);
            if value_end > value_start && (rest.starts_with(';') || rest.starts_with('\n')) {
                names.insert(text[value_start..value_end].to_string());
            }
            continue;
        }
        if starts_word_at(text, at, "type") {
            at = skip_spaces(bytes, at + "type".len());
        }
        if bytes.get(at) != Some(&b'{') {
            continue;
        }
        let Some(close) = text[at..].find('}').map(|offset| at + offset) else {
            continue;
        };
        // `export { … } from '…'` re-exports another module's names.
        if text[close + 1..].trim_start().starts_with("from") {
            continue;
        }
        for entry in text[at + 1..close].split(',') {
            let entry = entry.trim();
            let entry = entry.strip_prefix("type ").unwrap_or(entry).trim();
            let local = entry.split_whitespace().next().unwrap_or_default();
            if !local.is_empty() && local != "default" {
                names.insert(local.to_string());
            }
        }
    }
    names
}

/// The declaration at `start` is preceded by a `#[macro_export]` attribute.
fn macro_exported(text: &str, start: usize) -> bool {
    text[..start].trim_end().rsplit('\n').next().is_some_and(|line| line.trim_start().starts_with("#[macro_export]"))
}

fn ruby_sections(text: &str) -> Vec<(usize, bool)> {
    let mut sections = Vec::new();
    let mut marker_indent: Option<usize> = None;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        match trimmed {
            "private" | "protected" => {
                sections.push((offset, true));
                marker_indent = Some(indent);
            }
            "public" => {
                sections.push((offset, false));
                marker_indent = Some(indent);
            }
            _ => {
                let opens_body = ["class", "module"].iter().any(|keyword| starts_word_at(trimmed, 0, keyword));
                let closes_body = trimmed == "end" && marker_indent.is_some_and(|marker| indent < marker);
                if opens_body || closes_body {
                    sections.push((offset, false));
                    marker_indent = None;
                }
            }
        }
        offset += line.len();
    }
    sections
}

/// A Ruby method is private when the nearest preceding section marker hides
/// it, or when its own line starts with `private`/`protected` (`private def
/// helper`).
fn ruby_exported(text: &str, sections: &[(usize, bool)], start: usize) -> bool {
    let line_start = text[..start].rfind('\n').map_or(0, |index| index + 1);
    let prefix = text[line_start..start].trim_end();
    if prefix.ends_with("private") || prefix.ends_with("protected") {
        return false;
    }
    // `<=`, not `<`: a reset sits at the START of the `class`/`module` line
    // that the declaration itself opens, so it has to count for that
    // declaration too.
    match sections.partition_point(|(offset, _)| *offset <= start) {
        0 => true,
        count => !sections[count - 1].1,
    }
}

/// Names in a Haskell module's export list, or `None` when the header has no
/// export list (which exports everything). Every identifier inside the list is
/// collected, so `Class(method)` and `Type(..)` export their members too.
fn haskell_export_list(text: &str) -> Option<HashSet<String>> {
    let mut offset = 0usize;
    let mut header_start = None;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("module ") {
            header_start = Some(offset + (line.len() - line.trim_start().len()));
            break;
        }
        offset += line.len();
    }
    let rest = &text[header_start?..];
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut list_start = None;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' => {
                depth += 1;
                if depth == 1 {
                    list_start = Some(index + 1);
                }
            }
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let start = list_start?;
                    return Some(haskell_export_names(&rest[start..index]));
                }
            }
            _ => {
                // `where` before any parenthesis: no export list at all.
                // Compare bytes: `index` walks every byte, so slicing the
                // str here would panic inside a multi-byte character.
                if depth == 0 && bytes[index..].starts_with(b"where") && index > 0 {
                    return None;
                }
            }
        }
    }
    None
}

fn haskell_export_names(list: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut current = String::new();
    for ch in list.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '\'' {
            current.push(ch);
            continue;
        }
        if !current.is_empty() {
            names.insert(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        names.insert(current);
    }
    names
}
