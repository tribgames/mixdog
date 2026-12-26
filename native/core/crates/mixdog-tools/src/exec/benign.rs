use std::sync::LazyLock;

use super::scan::JsRegex;
use super::scan::cs;
use super::scan::js_trim;

/// Whether a backslash escapes the character after it: anything outside quotes, only `"` or `\`
/// inside double quotes, never inside single quotes.
fn starts_escape(quote: Option<char>, next: Option<char>) -> bool {
    match quote {
        Some('\'') => false,
        Some(_) => matches!(next, Some('"' | '\\')),
        None => true,
    }
}

/// Whether `chars[i]` escapes the character after it: a POSIX backslash ([`starts_escape`]), or for PowerShell a backtick
/// outside single quotes, where a backslash is literal.
pub(super) fn escape_at(chars: &[char], i: usize, quote: Option<char>, powershell: bool) -> bool {
    if powershell { chars[i] == '`' && quote != Some('\'') } else { chars[i] == '\\' && starts_escape(quote, chars.get(i + 1).copied()) }
}

fn push_trimmed(parts: &mut Vec<String>, current: &mut String) {
    let trimmed = js_trim(current);
    if !trimmed.is_empty() {
        parts.push(trimmed.to_owned());
    }
    current.clear();
}

/// `text` split where `separator` (the width of a separator starting at `chars[i]`, if one does) finds one outside quotes
/// and escapes ([`escape_at`]); each part trimmed, empty parts dropped.
fn split_unquoted(text: &str, powershell: bool, separator: impl Fn(&[char], usize) -> Option<usize>) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut parts, mut current) = (Vec::new(), String::new());
    let (mut quote, mut escaped) = (None, false);
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            current.push(ch);
            escaped = false;
        } else if escape_at(&chars, i, quote, powershell) {
            current.push(ch);
            escaped = true;
        } else if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
        } else if let Some(width) = separator(&chars, i) {
            push_trimmed(&mut parts, &mut current);
            i += width - 1;
        } else {
            current.push(ch);
        }
        i += 1;
    }
    push_trimmed(&mut parts, &mut current);
    parts
}

/// `shellSplitSegments`: on newlines, `;`, `&&` and `||`.
pub fn split_segments(command: &str) -> Vec<String> {
    split_segments_as(command, false)
}

/// [`split_segments`], reading PowerShell's escapes when `powershell`.
pub(super) fn split_segments_as(command: &str, powershell: bool) -> Vec<String> {
    split_unquoted(command, powershell, |chars, i| match chars[i] {
        '\n' | ';' => Some(1),
        ch @ ('&' | '|') if chars.get(i + 1) == Some(&ch) => Some(2),
        _ => None,
    })
}

/// The statements `command` runs one after another: split on newlines, `;` and `&&`.
pub(super) fn split_statements_as(command: &str, powershell: bool) -> Vec<String> {
    split_unquoted(command, powershell, |chars, i| match chars[i] {
        '\n' | ';' => Some(1),
        '&' if chars.get(i + 1) == Some(&'&') => Some(2),
        _ => None,
    })
}

/// `statement` split on what it is piped or redirected into; a redirect takes the stream it names (`2>`) with it.
pub(super) fn split_outputs_as(statement: &str, powershell: bool) -> Vec<String> {
    split_unquoted(statement, powershell, |chars, i| match chars[i] {
        '|' | '>' => Some(1),
        ch if ch.is_ascii_digit() && chars.get(i + 1) == Some(&'>') && i > 0 && chars[i - 1].is_whitespace() => Some(2),
        _ => None,
    })
}

/// Whether two parts of `text` are joined by an unquoted, unescaped `separator`.
fn joined_by(text: &str, separator: &str) -> bool {
    let separator: Vec<char> = separator.chars().collect();
    split_unquoted(text, false, |chars, i| chars[i..].starts_with(&separator).then_some(separator.len())).len() > 1
}

/// `shellSplitPipelineSegments`: on `|` and `|&`.
pub fn split_pipeline_segments(segment: &str) -> Vec<String> {
    split_pipeline_segments_as(segment, false)
}

/// [`split_pipeline_segments`], reading PowerShell's escapes when `powershell`.
pub(super) fn split_pipeline_segments_as(segment: &str, powershell: bool) -> Vec<String> {
    split_unquoted(segment, powershell, |chars, i| (chars[i] == '|').then(|| if chars.get(i + 1) == Some(&'&') { 2 } else { 1 }))
}

static ESCAPABLE: LazyLock<JsRegex> = LazyLock::new(|| cs(r#"^[\s"'$`;&|<>()*?]$"#));

/// How [`tokenize_with`] reads a backslash outside quotes and a backtick.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    /// A backslash escapes only a shell metacharacter, so a Windows path keeps its backslashes.
    Lenient,
    /// A backslash escapes any character, as a POSIX shell reads it.
    Posix,
    /// A backtick outside single quotes escapes the character after it and a backslash is literal.
    PowerShell,
}

/// `shellTokenize`; `None` for unbalanced quotes.
pub fn tokenize(segment: &str) -> Option<Vec<String>> {
    tokenize_with(segment, Escapes::Lenient)
}

/// [`tokenize`] as the shell that runs `segment` reads it: PowerShell when `powershell`, a POSIX shell otherwise.
pub(super) fn tokenize_as(segment: &str, powershell: bool) -> Option<Vec<String>> {
    tokenize_with(segment, if powershell { Escapes::PowerShell } else { Escapes::Posix })
}

fn tokenize_with(segment: &str, escapes: Escapes) -> Option<Vec<String>> {
    let chars: Vec<char> = segment.chars().collect();
    let (mut tokens, mut current) = (Vec::new(), String::new());
    let mut quote: Option<char> = None;
    let push = |tokens: &mut Vec<String>, current: &mut String| {
        if !current.is_empty() {
            tokens.push(std::mem::take(current));
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if escapes == Escapes::PowerShell && escape_at(&chars, i, quote, true) {
            if let Some(&n) = chars.get(i + 1) {
                current.push(n);
                i += 1;
            }
        } else if escapes != Escapes::PowerShell && ch == '\\' && quote != Some('\'') {
            let next = chars.get(i + 1).copied();
            let escaping = match quote {
                Some(_) => matches!(next, Some('"' | '\\')),
                None => escapes == Escapes::Posix || next.is_some_and(|n| ESCAPABLE.is_match(&n.to_string())),
            };
            if !escaping {
                current.push(ch);
            } else if let Some(n) = next {
                current.push(n);
                i += 1;
            }
        } else if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if super::scan::is_js_space(ch) {
            push(&mut tokens, &mut current);
        } else if ch == '>' {
            push(&mut tokens, &mut current);
            if chars.get(i + 1) == Some(&'>') {
                tokens.push(">>".into());
                i += 1;
            } else {
                tokens.push(">".into());
            }
        } else {
            current.push(ch);
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    push(&mut tokens, &mut current);
    Some(tokens)
}

/// `stripShellProbeWrappers`.
pub fn strip_probe_wrappers(tokens: Vec<String>) -> Vec<String> {
    let mut out = tokens;
    while out.first().is_some_and(|t| super::scan::is_assignment(t)) {
        out.remove(0);
    }
    let mut idx = 0;
    while idx < out.len() {
        let tok = out[idx].to_lowercase();
        if tok.is_empty() {
            idx += 1;
        } else if matches!(tok.as_str(), "sudo" | "nohup" | "exec") {
            out.remove(idx);
        } else if tok == "command" {
            out.remove(idx);
            while idx < out.len() && out[idx].starts_with('-') {
                out.remove(idx);
            }
        } else if tok == "env" {
            out.remove(idx);
            while idx < out.len() {
                let lower = out[idx].to_lowercase();
                if super::scan::is_assignment(&out[idx]) || lower == "-i" {
                    out.remove(idx);
                } else if lower == "-u" && idx + 1 < out.len() {
                    out.drain(idx..idx + 2);
                } else {
                    break;
                }
            }
        } else {
            break;
        }
    }
    out
}

static AMBIGUOUS: LazyLock<JsRegex> = LazyLock::new(|| cs(r"\$\(|\$\{|<\(|>\(|`|\\\s*(?:\||&|;|\n)"));
static OR_CHAIN: LazyLock<JsRegex> = LazyLock::new(|| cs(r"\|\|"));

/// Whether the `#` at `chars[i]` opens a line comment: it starts a word.
pub(super) fn opens_line_comment(chars: &[char], i: usize) -> bool {
    chars[i] == '#'
        && (i == 0 || {
            let p = chars[i - 1];
            super::scan::is_js_space(p) || matches!(p, ';' | '&' | '|' | '(')
        })
}

/// A comment ends at the newline; later lines are still live commands.
pub(super) fn strip_shell_comment(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            out.push(ch);
            if ch == q {
                quote = None;
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
            out.push(ch);
        } else if opens_line_comment(&chars, i) {
            match (i..chars.len()).find(|&k| chars[k] == '\n') {
                None => break,
                Some(nl) => i = nl - 1,
            }
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

const SEARCH_HEADS: [&str; 6] = ["select-string", "sls", "grep", "egrep", "fgrep", "findstr"];
const GIT_DIFF_EXIT_SIGNAL_FLAGS: [&str; 3] = ["--exit-code", "--quiet", "--check"];
const GIT_GLOBAL_VALUE_OPTS: [&str; 7] = ["-c", "-C", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--config-env"];

/// The whole line git prints for a file it would convert, filtered as the old git tool did.
static LINE_ENDING_WARNING: LazyLock<JsRegex> = LazyLock::new(|| {
    cs(r"^warning: in the working copy of '.*', (?:LF will be replaced by CRLF|CRLF will be replaced by LF) the next time Git touches it\r?$")
});

pub(super) fn is_line_ending_warning(line: &str) -> bool {
    LINE_ENDING_WARNING.is_match(line)
}

/// Whether every non-blank line of `stderr` is a line-ending warning.
pub(super) fn only_line_ending_warnings(stderr: &str) -> bool {
    stderr.lines().all(|line| js_trim(line).is_empty() || is_line_ending_warning(line))
}

fn normalize_head(token: &str) -> String {
    let lower = token.to_lowercase();
    let no_ext = lower.strip_suffix(".exe").unwrap_or(&lower);
    no_ext.rsplit(['\\', '/']).next().unwrap_or("").to_owned()
}

/// Programs that say on stderr why they failed.
const TELLING_HEADS: &str = "cat type echo printf ls dir head tail sort uniq tr cut wc nl tac rev du df ps tasklist netstat gci gc \
    write-output where-object where select-object select sort-object out-string";
const TELLING_GIT: [&str; 11] = ["log", "show", "status", "diff", "ls-files", "ls-tree", "branch", "tag", "remote", "blame", "grep"];

/// The place of git's subcommand in `tokens`, whose first is git.
fn git_subcommand(tokens: &[String]) -> usize {
    let mut i = 1;
    while i < tokens.len() && tokens[i].starts_with('-') {
        i += if GIT_GLOBAL_VALUE_OPTS.contains(&tokens[i].as_str()) && !tokens[i].contains('=') { 2 } else { 1 };
    }
    i
}

/// Whether `stage`, whose exit status a later stage of its pipe hides, would have shown its failure on the command's stderr.
fn fails_in_sight(stage: &str) -> bool {
    let Some(tokens) = tokenize(stage) else { return false };
    let tokens = strip_probe_wrappers(tokens.into_iter().skip_while(|token| token == "&").collect());
    let Some(head) = tokens.first().map(|token| normalize_head(token)) else { return false };
    let count = |ch: char| stage.matches(ch).count();
    // Another command stands beside it or in its group, or its stderr goes elsewhere.
    if joined_by(stage, "&") || tokens.iter().any(|token| token == ">" || token == ">>") || count(')') > count('(') || count('}') > count('{') {
        return false;
    }
    let flag = |lowered: &[&str]| tokens.iter().any(|token| lowered.iter().any(|flag| token.to_lowercase().starts_with(flag)));
    match head.as_str() {
        "git" => {
            let at = git_subcommand(&tokens);
            tokens.get(at).is_some_and(|sub| TELLING_GIT.contains(&sub.as_str()))
                && !tokens.iter().any(|token| GIT_DIFF_EXIT_SIGNAL_FLAGS.contains(&token.as_str()))
        }
        "find" => !flag(&["-exec", "-ok"]),
        "grep" | "egrep" | "fgrep" | "rg" => {
            !flag(&["--no-messages"]) && !tokens.iter().any(|token| token.starts_with('-') && !token.starts_with("--") && token.contains('s'))
        }
        head => {
            let tells = SEARCH_HEADS.contains(&head) || head.starts_with("get-") || TELLING_HEADS.split(' ').any(|telling| telling == head);
            tells && !flag(&["-ea", "-erroraction"])
        }
    }
}

/// `_isBenignSearchExitOne`, and the git tool's outcomes: what an exit 1 stands for when the
/// command's last stage is a search that found nothing (`no-match`, also `git diff
/// --exit-code/--quiet/--check` reporting a difference), or when the whole command is one `git diff
/// --no-index` whose patch is the answer (`differs`) or one conflicted `git merge-tree` reporting
/// them (`conflicts`): behind a chain or a pipe the exit 1 may be another program's. A search needs
/// an empty stderr; git's outcomes stand beside its line-ending warnings. A stage before the last that can fail with nothing
/// said ([`fails_in_sight`]) leaves the exit plain. `None` when the exit is
/// a failure; `has_stdout`: the command printed something.
pub fn benign_exit_one(command: &str, exit_code: i32, signal: bool, stderr: &str, has_stdout: bool) -> Option<&'static str> {
    if signal || exit_code != 1 {
        return None;
    }
    let quiet = js_trim(stderr).is_empty();
    let only_warnings = quiet || only_line_ending_warnings(stderr);
    let text = strip_shell_comment(command);
    if AMBIGUOUS.is_match(&text) {
        return None;
    }
    let segments = split_segments(&text);
    let last_segment = segments.last()?;
    if segments.len() > 1 && OR_CHAIN.is_match(&text) {
        return None;
    }
    let stages = split_pipeline_segments(last_segment);
    let last = stages.last().unwrap_or(last_segment);
    if stages.len() > 1 && (joined_by(last_segment, "|&") || !stages[..stages.len() - 1].iter().all(|stage| fails_in_sight(stage))) {
        return None;
    }
    // PowerShell's call operator runs the program after it.
    let words: Vec<String> = tokenize(last)?.into_iter().skip_while(|token| token == "&").collect();
    // A later `&` starts another command beside this one; `2>&1` is a redirection.
    let beside = words
        .iter()
        .enumerate()
        .any(|(at, word)| word.contains('&') && !(word.starts_with('&') && !word[1..].contains('&') && at > 0 && words[at - 1].starts_with('>')));
    let sole = segments.len() == 1 && stages.len() == 1 && !beside;
    let tokens = strip_probe_wrappers(words);
    let head = normalize_head(tokens.first()?);
    if SEARCH_HEADS.contains(&head.as_str()) {
        return quiet.then_some("no-match");
    }
    if head != "git" || !only_warnings {
        return None;
    }
    let i = git_subcommand(&tokens);
    let args = tokens.get(i + 1..).unwrap_or_default();
    match tokens.get(i).map(String::as_str) {
        Some("grep") => Some("no-match"),
        Some("merge-tree") => (sole && has_stdout).then_some("conflicts"),
        Some("diff") => {
            let flags = &args[..args.iter().position(|a| a == "--").unwrap_or(args.len())];
            if sole && has_stdout && flags.iter().any(|a| a == "--no-index") {
                Some("differs")
            } else {
                args.iter().any(|t| GIT_DIFF_EXIT_SIGNAL_FLAGS.contains(&t.as_str())).then_some("no-match")
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Node's own cases (`destructive-warning.test.mjs`, benign search exit).
    fn benign(command: &str, exit_code: i32, signal: bool, stderr: &str) -> bool {
        benign_exit_one(command, exit_code, signal, stderr, false) == Some("no-match")
    }

    #[test]
    fn comments_end_at_newline_and_only_start_a_word() {
        assert!(benign("grep x f # note", 1, false, ""));
        assert!(benign("grep x f;# note", 1, false, ""));
        assert!(!benign("grep x f # note\nfalse", 1, false, ""));
        assert!(benign("false; echo a#b; grep x f", 1, false, ""));
        assert!(!benign("grep x f; echo a#b", 1, false, ""));
    }

    #[test]
    fn only_a_provable_search_stage_with_exit_one_is_benign() {
        assert!(benign("cat f | grep x", 1, false, "  \n"));
        assert!(benign("git --no-pager diff --exit-code", 1, false, ""));
        assert!(benign("git -C d grep x", 1, false, ""));
        assert!(benign("C:\\bin\\Grep.EXE x f", 1, false, ""));
        assert!(!benign("git diff", 1, false, ""));
        assert!(!benign("grep x f || true", 1, false, ""));
        assert!(!benign("grep x f", 2, false, ""));
        assert!(!benign("grep x f", 1, true, ""));
        assert!(!benign("grep x f", 1, false, "err"));
        assert!(!benign("echo $(grep x f)", 1, false, ""));
        assert!(!benign("grep 'x f", 1, false, ""));
    }

    /// The exit is the search's own; a stage before it that failed counts as unseen unless its program says so on stderr and
    /// that stderr is the command's.
    #[test]
    fn a_search_behind_a_stage_that_can_fail_unseen_is_not_a_no_match() {
        for command in [
            "cat f | grep x",
            "ls -la | sort | grep x",
            "git -C d log --oneline | grep x",
            "Get-ChildItem -Recurse | Select-String x",
            "false; grep a f | grep b",
            "echo 'a>b' | grep x",
            "cat f | grep 'a|&b'",
            "echo \"a|&b\" | grep x",
        ] {
            assert!(benign(command, 1, false, ""), "{command}");
        }
        for command in [
            "cargo test | grep x",
            "cargo test 2>&1 | sort | findstr x",
            "npm test | git grep x",
            "cat f 2>/dev/null | grep x",
            "cat f |& grep x",
            "git diff --exit-code | grep x",
            "(false; echo done) | grep x",
            "false & cat f | grep x",
            "find . -exec false {} + | grep x",
            "grep -rs a d | grep b",
            "Get-Content f -ErrorAction SilentlyContinue | Select-String x",
            "curl -s https://example.com | grep x",
        ] {
            assert!(!benign(command, 1, false, ""), "{command}");
        }
    }
    /// The two outcomes the git tool had: a `--no-index` diff's patch and a conflicted merge-tree's report are results.
    #[test]
    fn a_no_index_patch_and_merge_tree_conflicts_are_results_not_failures() {
        assert_eq!(benign_exit_one("git diff --no-index a.txt b.txt", 1, false, "", true), Some("differs"));
        assert_eq!(benign_exit_one("git -C r merge-tree --write-tree main topic", 1, false, "", true), Some("conflicts"));
        assert_eq!(benign_exit_one("git diff --no-index a.txt b.txt", 1, false, "", false), None);
        assert_eq!(benign_exit_one("git merge-tree main topic", 1, false, "fatal: x", true), None);
        assert_eq!(benign_exit_one("git diff -- --no-index", 1, false, "", true), None);
    }

    /// The outcomes hold through PowerShell's call operator and beside the line-ending warnings git prints (which the old
    /// git tool filtered); any other stderr is still a failure.
    #[test]
    fn git_outcomes_hold_after_the_call_operator_and_beside_line_ending_warnings() {
        assert_eq!(benign_exit_one("& git merge-tree --write-tree main topic", 1, false, "", true), Some("conflicts"));
        assert_eq!(benign_exit_one("& 'C:\\Git\\cmd\\git.exe' diff --no-index a b", 1, false, "", true), Some("differs"));
        let crlf = "warning: in the working copy of 'a.txt', LF will be replaced by CRLF the next time Git touches it\r\n";
        assert_eq!(benign_exit_one("git diff --no-index a.txt b.txt", 1, false, crlf, true), Some("differs"));
        assert_eq!(benign_exit_one("git diff --exit-code", 1, false, crlf, false), Some("no-match"));
        assert_eq!(benign_exit_one("git diff --no-index a b", 1, false, &format!("{crlf}error: could not access 'b'\n"), true), None);
        assert_eq!(benign_exit_one("grep x f", 1, false, crlf, false), None);
    }

    /// Only git's whole sentence is a line-ending warning: a line that starts like it, or says more after it, is not.
    #[test]
    fn a_line_ending_warning_is_the_whole_sentence() {
        for line in [
            "warning: in the working copy of 'a b.txt', LF will be replaced by CRLF the next time Git touches it",
            "warning: in the working copy of 'a.txt', CRLF will be replaced by LF the next time Git touches it\r",
        ] {
            assert!(is_line_ending_warning(line), "{line:?}");
        }
        for line in [
            "warning: in the working copy of 'a.txt', LF will be replaced by CRLF the next time Git touches it; aborting",
            "warning: in the working copy of a.txt LF will be replaced soon",
            "warning: in the working copy of 'a.txt', LF will be replaced by CRLF",
        ] {
            assert!(!is_line_ending_warning(line), "{line:?}");
            assert!(!only_line_ending_warnings(line), "{line:?}");
            assert_eq!(benign_exit_one("git diff --exit-code", 1, false, line, false), None, "{line:?}");
        }
    }

    /// Behind a chain or in a pipeline the exit 1 may be another program's: a `--no-index` diff or merge-tree there keeps its
    /// plain exit status.
    #[test]
    fn a_git_outcome_needs_the_whole_command_to_be_that_git() {
        for command in [
            "echo checking && test -f missing && git diff --no-index a b",
            "test -f missing; git merge-tree --write-tree main topic",
            "false | git diff --no-index a b",
            "git merge-tree --write-tree main topic | cat",
            "git diff --no-index a a & python -c 'raise SystemExit(1)'",
            "git diff --no-index a a 2>&1& python -c 'raise SystemExit(1)'",
        ] {
            assert_eq!(benign_exit_one(command, 1, false, "", true), None, "{command}");
        }
        assert_eq!(benign_exit_one("git diff --no-index a b 2>&1", 1, false, "", true), Some("differs"));
    }
}
