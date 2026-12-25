//! Guards against shell-tool misuse, run
//! before policy, hooks and execution:
//!   1. a leading whole-second sleep of 2 s or more is rejected (a wait belongs to background and
//!      the completion notification);
//!   2. a plain leading `cd <dir>` moves into the `cwd` argument with a note (a `cd` that cannot
//!      be moved without changing the command's meaning is left in the command);
//!   3. a command `cover::covering_tool_calls` proves is covered by offered built-in tools runs
//!      with [`SHELL_FILE_READ_NOTE`] instead of being refused; a command with a part no tool
//!      covers runs without a note;
//!   4. git that does not run from the shell is rejected: a managed-worktree change (the
//!      `worktree` tool's), a configuration write outside the repository, a manual page or a GUI.
//!      Only git as a stage's program counts, so quoted text, heredoc bodies and arguments are
//!      data; best effort, and what it cannot tell runs.
//!
//! The same reading of a stage's program classifies the GitHub writes a command runs with `gh` for the outbound gate
//! ([`gh_outbound_kind`]): by the words themselves where they are certain (`super::plain`), and otherwise with a loose scan that
//! fails closed.

use std::sync::LazyLock;

use mixdog_core_api::domain::approval::ActionKind;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_js::JsRegex;
use mixdog_js::js_trim;

use super::benign::split_pipeline_segments_as;
use super::benign::split_segments_as;
use super::benign::strip_probe_wrappers;
use super::benign::tokenize_as;
use super::scan::decode_base64_lenient;

macro_rules! lazy_re {
    ($pattern:expr, $flags:expr) => {{
        static RE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static($pattern, $flags));
        &*RE
    }};
}

const LEADING_SLEEP_MIN_SECONDS: f64 = 2.0;

/// Whole seconds of the sleep the command starts with.
fn leading_sleep_seconds(command: &str, powershell: bool) -> Option<f64> {
    let m = if powershell {
        lazy_re!(r"^\s*(?:start-sleep|sleep)[ \t]+(?:-s(?:e(?:c(?:o(?:n(?:d(?:s)?)?)?)?)?)?[ \t:]+)?(\d+)(?=\s*(?:$|;|&&|\r?\n))", "i").captures(command)
    } else {
        lazy_re!(r"^\s*sleep[ \t]+(\d+)(?=\s*(?:$|;|&&|\r?\n))", "").captures(command)
    }?;
    Some(mixdog_js::string_to_number(m.get(1)?))
}

fn leading_sleep_failure(command: &str, powershell: bool) -> Option<String> {
    let seconds = leading_sleep_seconds(command, powershell)?;
    if seconds < LEADING_SLEEP_MIN_SECONDS {
        return None;
    }
    let shown = mixdog_js::number_to_string(seconds);
    Some(super::shell::tool_failure(&format!(
        "Blocked: the leading sleep of {shown} s was not run. For a long-running command use background:true; its completion arrives automatically as a notification that starts your next turn, so end the turn instead of waiting — do not poll in a sleep loop. A deliberate delay under {} seconds is allowed.",
        LEADING_SLEEP_MIN_SECONDS as u32
    )))
}

/// `(dir, rest)` for a command that starts with a plain `cd <dir>` and more.
fn split_leading_cd(command: &str, powershell: bool) -> Option<(String, String)> {
    let m = lazy_re!(r#"^\s*(?:cd|set-location)\s+(?:-path\s+)?(?:"([^"$`]+)"|'([^'$`]+)'|([^\s;&|<>"'`$(){}*?[,@%#!]+))\s*(?:;|&&)\s*(\S[\s\S]*)$"#, "i")
        .captures(command)?;
    let dir = m.get(1).or(m.get(2)).or(m.get(3))?;
    let rest = m.get(4)?;
    if lazy_re!(r"^(?:cd|set-location|pushd|popd)(?:\s|;|&|$)", "i").is_match(rest) {
        return None;
    }
    if js_trim(dir).is_empty() || dir.starts_with('-') {
        return None;
    }
    if powershell && lazy_re!(r"[*?[]", "").is_match(dir) {
        return None;
    }
    // `~user` is another account's home; a quoted `~` is a literal directory name.
    if dir.starts_with('~') && (m.get(3).is_none() || !lazy_re!(r"^~(?:[\\/]|$)", "").is_match(dir)) {
        return None;
    }
    // A POSIX backslash escapes; only single quotes keep it literal.
    if !powershell && m.get(2).is_none() && dir.contains('\\') {
        return None;
    }
    Some((dir.to_owned(), rest.to_owned()))
}

// ---- git that does not run from the shell ----

/// The worktree changes Mixdog makes itself, through the `worktree` tool.
const MANAGED_WORKTREE_ACTIONS: [&str; 7] = ["add", "remove", "move", "prune", "lock", "unlock", "repair"];
const GUI_OPERATIONS: [&str; 4] = ["gui", "citool", "difftool", "mergetool"];
const GUI_PROGRAMS: [&str; 2] = ["gitk", "git-gui"];
pub(super) const LEADING_WORDS: [&str; 10] = ["&", "!", "if", "then", "do", "else", "elif", "while", "until", "time"];
const GIT_VALUE_FLAGS: [&str; 6] = ["-C", "-c", "--config-env", "--git-dir", "--work-tree", "--namespace"];
const CONFIG_VALUE_FLAGS: [&str; 6] = ["-f", "--file", "--blob", "--type", "--default", "--comment"];

/// The command and the scripts its PowerShell `-EncodedCommand` carries.
pub(super) fn command_texts(command: &str) -> Vec<String> {
    let mut texts = vec![command.to_owned()];
    for m in lazy_re!(r#"(?:^|[\s'"])[-/]e(?:c|n[a-z]*)?\s+['"]?([A-Za-z0-9+/]{4,}={0,2})"#, "gi").captures_iter(command) {
        let bytes = decode_base64_lenient(m.get(1).unwrap_or("").as_bytes());
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        texts.push(String::from_utf16_lossy(&units));
    }
    texts
}

/// `text` without what the shell reads as data, read in one pass in source order: a `#` that starts a word (to the end of its
/// line), and heredoc bodies for a POSIX shell or here-string bodies and block comments (`<#` to `#>`, across lines, read as one
/// space) for `powershell`. None of them starts inside quotes or at an escaped character (a backslash escapes outside single
/// quotes; for PowerShell a backtick does), and a comment's text opens no quote and no heredoc. A heredoc is opened by a `<<`
/// outside arithmetic, its delimiter the word after it with quotes and escapes removed, and its body runs from the next line to a
/// line that is exactly that word (after leading tabs for `<<-`); a here-string's ends at a line starting with its quote and `@`.
/// An unclosed one runs to the end.
fn without_data(text: &str, powershell: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (mut out, mut quote, mut heredocs) = (String::new(), None::<char>, Vec::<(String, bool)>::new());
    let (mut i, mut escaped, mut last_literal, mut arithmetic) = (0, false, false, 0usize);
    while i < chars.len() {
        let ch = chars[i];
        let literal = std::mem::take(&mut escaped);
        let follows_escape = std::mem::replace(&mut last_literal, literal);
        if literal {
            out.push(ch);
        } else if super::benign::escape_at(&chars, i, quote, powershell) {
            escaped = true;
            out.push(ch);
        } else if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            out.push(ch);
        } else if ch == '\n' && !heredocs.is_empty() {
            out.push(ch);
            i += 1;
            for (delimiter, strip_tabs) in heredocs.drain(..) {
                while i < chars.len() {
                    let end = (i..chars.len()).find(|&k| chars[k] == '\n').unwrap_or(chars.len());
                    let line: String = chars[i..end].iter().collect();
                    i = end + 1;
                    if (if strip_tabs { line.trim_start_matches('\t') } else { line.as_str() }) == delimiter {
                        break;
                    }
                }
            }
            continue;
        } else if powershell
            && ch == '@'
            && let Some(&q @ ('\'' | '"')) = chars.get(i + 1)
            && let Some(open_end) = (i + 2..chars.len()).find(|&k| chars[k] == '\n')
            && chars[i + 2..open_end].iter().all(|c| c.is_whitespace())
        {
            let close = (open_end + 1..chars.len().saturating_sub(1)).find(|&k| chars[k - 1] == '\n' && chars[k] == q && chars[k + 1] == '@');
            out.extend(['@', q, q, '@']);
            i = close.map_or(chars.len(), |k| k + 2);
            continue;
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
            out.push(ch);
        } else if powershell && ch == '<' && chars.get(i + 1) == Some(&'#') {
            let Some(end) = (i + 2..chars.len().saturating_sub(1)).find(|&k| chars[k] == '#' && chars[k + 1] == '>') else { break };
            out.push(' ');
            i = end + 2;
            continue;
        } else if !powershell && (ch == '(' || ch == ')') && chars.get(i + 1) == Some(&ch) && (ch == '(' || arithmetic > 0) {
            arithmetic = if ch == '(' { arithmetic + 1 } else { arithmetic - 1 };
            out.extend([ch, ch]);
            i += 2;
            continue;
        } else if !powershell
            && arithmetic == 0
            && ch == '<'
            && chars.get(i + 1) == Some(&'<')
            && chars.get(i + 2) != Some(&'<')
            && (i == 0 || chars[i - 1] != '<')
        {
            let mut k = i + 2;
            let strip_tabs = chars.get(k) == Some(&'-');
            if strip_tabs {
                k += 1;
            }
            while chars.get(k).is_some_and(|&c| c == ' ' || c == '\t') {
                k += 1;
            }
            let (mut delimiter, mut open) = (String::new(), None::<char>);
            while let Some(&c) = chars.get(k) {
                match open {
                    Some(q) if c == q => open = None,
                    Some(_) => delimiter.push(c),
                    None if c == '\'' || c == '"' => open = Some(c),
                    None if c == '\\' => {
                        k += 1;
                        delimiter.extend(chars.get(k));
                    }
                    None if c.is_whitespace() || ";&|<>()".contains(c) => break,
                    None => delimiter.push(c),
                }
                k += 1;
            }
            if !delimiter.is_empty() {
                heredocs.push((delimiter, strip_tabs));
            }
            out.push_str("<<");
            i += 2;
            continue;
        } else if !follows_escape && super::benign::opens_line_comment(&chars, i) {
            let Some(newline) = (i..chars.len()).find(|&k| chars[k] == '\n') else { break };
            i = newline;
            continue;
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

/// `words` without their redirections (`2>/dev/null`, `>> log`, `2>&1`, `*>$null`, `< in`): they are not arguments.
fn without_redirections(words: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        if word == ">" || word == ">>" || word == "<" {
            if word != "<" && kept.last().is_some_and(|fd| fd.chars().all(|c| c.is_ascii_digit() || c == '*' || c == '&')) {
                kept.pop();
            }
            words.next();
        } else if !word.starts_with('<') {
            kept.push(word);
        }
    }
    kept
}

/// The words of a pipeline stage from its program on: keywords, the call operator, an opening group,
/// assignments, redirections and runners (`sudo`, `env`, `command`, ...) are stepped over. `None` for
/// a stage that runs nothing: `command -v`/`-V` only asks where a program is.
fn program_words(stage: &str, powershell: bool) -> Option<Vec<String>> {
    let mut words = without_redirections(tokenize_as(stage, powershell)?);
    while let Some(first) = words.first() {
        if LEADING_WORDS.contains(&first.to_lowercase().as_str()) {
            words.remove(0);
        } else if first.starts_with(['(', '{']) {
            let rest = first.trim_start_matches(['(', '{']).to_owned();
            if rest.is_empty() {
                words.remove(0);
            } else {
                words[0] = rest;
            }
        } else if first.starts_with('$') && words.get(1).is_some_and(|word| word == "=") {
            words.drain(..2);
        } else {
            break;
        }
    }
    if words.first().is_some_and(|word| word == "command") && words.get(1).is_some_and(|word| word == "-v" || word == "-V") {
        return None;
    }
    Some(strip_probe_wrappers(words))
}

/// Whether `git config <args>` is unmistakably a write: a write subcommand in subcommand position, a
/// write option, or a key and a value with no read option. A read form, whatever its pattern text, is not.
fn config_writes(args: &[String]) -> bool {
    const WRITE_FLAGS: [&str; 8] = ["--add", "--edit", "-e", "--rename-section", "--remove-section", "--replace-all", "--unset", "--unset-all"];
    const READ_FLAGS: [&str; 10] =
        ["--get", "--get-all", "--get-regexp", "--get-urlmatch", "--get-color", "--get-colorbool", "--list", "-l", "--show-origin", "--show-scope"];
    match args.first().map(String::as_str) {
        Some("set" | "unset" | "rename-section" | "remove-section" | "edit") => return true,
        Some("get" | "list") => return false,
        _ => {}
    }
    if args.iter().any(|arg| READ_FLAGS.contains(&arg.as_str())) {
        return false;
    }
    if args.iter().any(|arg| WRITE_FLAGS.contains(&arg.as_str())) {
        return true;
    }
    let mut positional = 0;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if CONFIG_VALUE_FLAGS.contains(&arg.as_str()) {
            index += 2;
            continue;
        }
        if !arg.starts_with('-') {
            positional += 1;
        }
        index += 1;
    }
    positional >= 2
}

/// The program a stage's first word names: lower case, without its folder and `.exe`.
pub(super) fn program_name(word: &str) -> String {
    let program = word.to_lowercase();
    program.strip_suffix(".exe").unwrap_or(&program).rsplit(['/', '\\']).next().unwrap_or("").to_owned()
}

/// Why the git a stage's `words` run does not run from the shell, or `None`.
fn git_refusal_of(words: &[String]) -> Option<String> {
    let program = program_name(words.first()?);
    let program = program.as_str();
    if GUI_PROGRAMS.contains(&program) {
        return Some(format!("{program} opens an interactive GUI and would never return here"));
    }
    if program != "git" {
        return None;
    }
    let mut index = 1;
    while let Some(word) = words.get(index).filter(|word| word.starts_with('-') && *word != "--help") {
        index += if GIT_VALUE_FLAGS.contains(&word.as_str()) { 2 } else { 1 };
    }
    let operation = words.get(index).map_or("", String::as_str);
    let args = words.get(index + 1..).unwrap_or_default();
    // A manual page: `git help <command>` or its viewer flags, `git --help <command>`, `git <command> --help`. Bare
    // `git help` and `git --help` print the terminal usage.
    let help = match operation {
        "help" => args.iter().any(|arg| !arg.starts_with('-') || ["-w", "--web", "-m", "--man", "-i", "--info"].contains(&arg.as_str())),
        "--help" => args.iter().any(|arg| !arg.starts_with('-')),
        _ => args.first().is_some_and(|arg| arg == "--help"),
    };
    if help {
        return Some("git manual help can open an external viewer; use the subcommand -h form for terminal usage".to_owned());
    }
    if GUI_OPERATIONS.contains(&operation) {
        return Some(format!("git {operation} opens an interactive GUI and would never return here; use its non-interactive form (diff, merge, add -p)"));
    }
    if operation == "config" {
        let external = args.iter().find(|arg| ["--global", "--system", "--file", "-f"].contains(&arg.as_str()) || arg.starts_with("--file="))?;
        return config_writes(args).then(|| format!("git config {external} is outside the local repository scope"));
    }
    let action = args.iter().find(|arg| !arg.starts_with('-'))?;
    (operation == "worktree" && MANAGED_WORKTREE_ACTIONS.contains(&action.as_str())).then(|| {
        format!(
            "git worktree {action} does not run from the shell: Mixdog manages worktrees so they are cleaned up. Use the worktree tool (load it with load_tool when it is not listed); git worktree list runs here"
        )
    })
}

/// The words of every stage of `command` from its program on ([`program_words`]), in the texts that mention `needle`: the
/// command and the scripts its PowerShell `-EncodedCommand` carries, without heredoc bodies and comments, read as PowerShell reads
/// them when `powershell` and as a POSIX shell does otherwise.
pub(super) fn program_stages(command: &str, needle: &str, powershell: bool) -> Vec<Vec<String>> {
    command_texts(command)
        .iter()
        .filter(|text| text.to_ascii_lowercase().contains(needle))
        .flat_map(|text| {
            split_segments_as(&without_data(text, powershell), powershell)
                .iter()
                .flat_map(|segment| split_pipeline_segments_as(segment, powershell))
                .filter_map(|stage| program_words(&stage, powershell))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Why `command`'s git does not run from the shell, or `None`.
fn git_refusal(command: &str, powershell: bool) -> Option<String> {
    program_stages(command, "git", powershell).iter().find_map(|words| git_refusal_of(words))
}

// ---- GitHub writes through gh ----

/// A `gh` command that changes something: the one table the plain reading, the precise reading, the loose scan and the card's
/// question all read.
pub(super) struct GhVerb {
    /// The command groups it stands in; any when empty.
    groups: &'static [&'static str],
    /// Its names, also as a part of a hyphenated one (`delete-asset`).
    actions: &'static [&'static str],
    /// It is this write only with one of these flags; always when empty.
    flags: &'static [&'static str],
    /// What the card asks about it.
    pub(super) asks: ActionKind,
    /// What the gate judges it by; `None` where it is not held by itself.
    pub(super) judged: Option<ActionKind>,
}

const GH_VERBS: [GhVerb; 9] = {
    use ActionKind::{Comment, Delete, Merge, Publish, Review, Setting};
    const fn verb(
        groups: &'static [&'static str],
        actions: &'static [&'static str],
        flags: &'static [&'static str],
        asks: ActionKind,
        judged: Option<ActionKind>,
    ) -> GhVerb {
        GhVerb { groups, actions, flags, asks, judged }
    }
    [
        verb(&[], &["delete"], &[], Delete, Some(Delete)),
        verb(&["pr"], &["close"], &["-d", "--delete-branch"], Delete, Some(Delete)),
        verb(&["pr"], &["merge"], &[], Merge, Some(Delete)),
        verb(&["issue", "pr"], &["comment"], &[], Comment, Some(Comment)),
        verb(&["pr"], &["review"], &[], Review, Some(Review)),
        verb(&["release"], &["create", "edit", "upload"], &[], Publish, None),
        verb(&["gist"], &["create"], &[], Publish, None),
        verb(&["repo"], &["archive", "edit", "rename", "unarchive"], &[], Setting, None),
        verb(&["label", "secret", "variable"], &["clone", "create", "edit", "set"], &[], Setting, None),
    ]
};

impl GhVerb {
    /// The row of `command`, whatever its flags.
    pub(super) fn of(command: &GhCommand<'_>) -> Option<&'static Self> {
        let (group, action) = match command.words.as_slice() {
            ["repo", "autolink" | "deploy-key", action, ..] => ("repo", *action),
            [group, action, ..] => (*group, *action),
            _ => return None,
        };
        GH_VERBS.iter().find(|verb| {
            (verb.groups.is_empty() || verb.groups.contains(&group))
                && verb.actions.iter().any(|name| *name == action || action.split('-').any(|part| part == *name))
        })
    }

    /// Whether a command of this row with `args` is its write.
    pub(super) fn applies(&self, args: &[String]) -> bool {
        self.flags.is_empty() || args.iter().any(|arg| self.flags.iter().any(|flag| gives_flag(arg, flag)))
    }

    /// Whether `text` holds one of its flags as a word, a long one also as the name a splat gives it by.
    pub(super) fn is_spelled_in(&self, text: &str) -> bool {
        loose_variants(text).iter().any(|variant| loose_words(variant).into_iter().any(|word| self.is_flag_word(word)))
    }

    fn is_flag_word(&self, word: &str) -> bool {
        self.flags.iter().any(|flag| word == *flag || flag.strip_prefix("--").is_some_and(|name| word.trim_start_matches('-') == name))
    }

    /// Whether the loose scan's `words` of `variant` may run this row: a word that is no flag holds its name. A row with flags
    /// needs one of them: a long one, or where `short_flags` count a short one after its group and its name, or one a variable
    /// is given and may bring there.
    fn may_run(&self, variant: &str, words: &[&str], short_flags: bool) -> bool {
        if self.flags.is_empty() {
            return self.actions.iter().any(|name| words.iter().any(|word| !word.starts_with('-') && !STATE_WORDS.contains(word) && word.contains(name)));
        }
        let given =
            |words: &[&str], long: bool| words.iter().any(|word| self.flags.iter().any(|flag| flag.starts_with("--") == long && gives_flag(word, flag)));
        given(words, true) || self.names_command(words).is_some_and(|words| short_flags && given(words, false) || self.is_assigned_in(variant))
    }

    /// The words from its group on, where its name follows.
    fn names_command<'w, 'a>(&self, words: &'w [&'a str]) -> Option<&'w [&'a str]> {
        let words = &words[words.iter().position(|word| self.groups.contains(word))?..];
        let named = |word: &&str| self.actions.iter().any(|name| word.strip_prefix(name).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric)));
        words.iter().any(named).then_some(words)
    }

    /// Whether `variant` uses a variable or splat and gives one a flag of this row: in a statement that starts with an
    /// assignment, or right behind a `=`, `(` or `,`.
    fn is_assigned_in(&self, variant: &str) -> bool {
        let is_flag = |text: &str| loose_words(text).first().is_some_and(|word| self.is_flag_word(word));
        variant.contains(['$', '@', '%'])
            && variant.split([';', '&', '|', '\n', '\r']).any(|statement| {
                let assigns = statement.split_whitespace().next().is_some_and(|word| word.contains(['=', '$']));
                assigns && loose_words(statement).into_iter().any(|word| self.is_flag_word(word))
                    || statement.match_indices(['=', '(', ',']).any(|(at, _)| is_flag(&statement[at + 1..]))
            })
    }
}

/// Whether the loose scan finds a command of [`GH_VERBS`] that is a deletion only by a flag, with that flag.
pub(super) fn states_flagged_delete(command: &str) -> bool {
    command_texts(command).iter().flat_map(|text| loose_variants(text)).any(|variant| {
        let variant = variant.to_lowercase();
        let words = loose_words(&variant);
        let states = |verb: &GhVerb| {
            !verb.flags.is_empty() && verb.asks == ActionKind::Delete && verb.names_command(&words).is_some() && verb.may_run(&variant, &words, false)
        };
        has_gh(&words) && GH_VERBS.iter().any(states)
    })
}

/// Whether `arg` gives the boolean `flag`: a short one also with others or a value behind it, a long one unless it says false.
fn gives_flag(arg: &str, flag: &str) -> bool {
    match arg.strip_prefix(flag) {
        Some("") => true,
        Some(rest) if flag.starts_with("--") => rest.strip_prefix('=').is_some_and(|value| !["0", "f", "false"].contains(&value.to_ascii_lowercase().as_str())),
        rest => rest.is_some(),
    }
}

/// The command `gh`'s arguments name.
pub(super) struct GhCommand<'a> {
    /// Its words up to the third (`api` alone), flags and the repository they name stepped over.
    pub(super) words: Vec<&'a str>,
    /// Where the arguments go on after each of them.
    pub(super) ends: Vec<usize>,
    /// Only the repository's flags stand before the action: any other may take the next word as its value.
    pub(super) sure: bool,
}

impl<'a> GhCommand<'a> {
    pub(super) fn read(args: &'a [String]) -> Self {
        let mut command = Self { words: Vec::new(), ends: Vec::new(), sure: true };
        let mut at = 0;
        while let Some(word) = args.get(at) {
            at += if word == "-R" || word == "--repo" { 2 } else { 1 };
            if !word.starts_with('-') {
                command.words.push(word);
                command.ends.push(at);
                if command.words.len() == 3 || command.words == ["api"] {
                    break;
                }
            } else if command.words.len() < 2 && !word.starts_with("-R") && word != "--repo" && !word.starts_with("--repo=") {
                command.sure = false;
            }
        }
        command
    }
}
/// The options of `gh api` that take a value, and which of them make it send fields (a POST unless a method is given).
const GH_API_VALUE_FLAGS: [&str; 17] = [
    "-X",
    "--method",
    "-f",
    "--raw-field",
    "-F",
    "--field",
    "--input",
    "-H",
    "--header",
    "-q",
    "--jq",
    "-t",
    "--template",
    "--hostname",
    "-p",
    "--preview",
    "--cache",
];
const GH_API_METHOD_FLAGS: [&str; 2] = ["-X", "--method"];
const GH_API_FIELD_FLAGS: [&str; 5] = ["-f", "--raw-field", "-F", "--field", "--input"];
/// The options of `gh api` that take no value.
const GH_API_PLAIN_FLAGS: [&str; 6] = ["-i", "--include", "--paginate", "--silent", "--slurp", "--verbose"];

/// The arguments of a `gh api` request.
#[derive(Default)]
pub(super) struct GhApi {
    method: Option<String>,
    endpoint: Option<String>,
    /// The flags that send fields, with their values.
    fields: Vec<(String, String)>,
    /// A word that may mean something this reading does not know.
    unknown: bool,
}

impl GhApi {
    pub(super) fn read(args: &[String]) -> Self {
        let mut api = Self::default();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            let (flag, attached) = match word.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => (flag.to_owned(), Some(value.to_owned())),
                _ if !word.starts_with("--") && word.starts_with('-') && word.len() > 1 => {
                    // Short flags stand together (`-iX`), the last one with its value behind it, after a `=` or not.
                    let mut short = &word[1..];
                    while short.len() > 1 && short.starts_with('i') {
                        short = &short[1..];
                    }
                    let name = short.chars().next().unwrap_or_default();
                    let value = &short[name.len_utf8()..];
                    (format!("-{name}"), (!value.is_empty()).then(|| value.strip_prefix('=').unwrap_or(value).to_owned()))
                }
                _ => (word.clone(), None),
            };
            let flag = flag.as_str();
            if GH_API_VALUE_FLAGS.contains(&flag) {
                let value = attached.or_else(|| words.next().cloned());
                api.unknown |= value.as_ref().is_none_or(|value| value.to_lowercase().contains("method-override"));
                if GH_API_METHOD_FLAGS.contains(&flag) {
                    api.method = value.map(|value| value.to_uppercase());
                } else if GH_API_FIELD_FLAGS.contains(&flag) {
                    api.fields.push((flag.to_owned(), value.unwrap_or_default()));
                }
            } else if !word.starts_with('-') && api.endpoint.is_none() {
                api.endpoint = Some(word.clone());
            } else {
                api.unknown |= attached.is_some() || !GH_API_PLAIN_FLAGS.contains(&flag);
            }
        }
        api
    }

    pub(super) fn is_unknown(&self) -> bool {
        self.unknown
    }

    /// Its method and its endpoint's path.
    pub(super) fn request(&self) -> (String, &str) {
        let method = self.method.clone().unwrap_or_else(|| if self.fields.is_empty() { "GET" } else { "POST" }.to_owned());
        (method, self.endpoint.as_deref().unwrap_or_default().split(['?', '#']).next().unwrap_or_default())
    }

    /// Whether the request certainly changes nothing: a GET, or a GraphQL document that is a query.
    pub(super) fn only_reads(&self) -> bool {
        let Some(endpoint) = self.endpoint.as_deref().filter(|_| !self.unknown) else { return false };
        match self.method.as_deref() {
            Some("GET" | "HEAD") => true,
            None if self.fields.is_empty() => true,
            None | Some("POST") if endpoint.trim_start_matches('/') == "graphql" => {
                let reads = |text: &str| (text.starts_with("query") || text.starts_with('{')) && !text.contains("mutation");
                let mut documents = self.fields.iter().filter(|(_, value)| value.starts_with("query=") || value.starts_with("query[")).peekable();
                documents.peek().is_some()
                    && documents.all(|(_, value)| value.strip_prefix("query=").is_some_and(|text| reads(text.trim_start())))
                    && self.fields.iter().all(|(flag, _)| flag != "--input")
            }
            _ => false,
        }
    }
}

/// What a `gh api` request does outside the machine, read from its method and endpoint when both are unmistakable.
fn gh_api_kind(args: &[String]) -> Option<ActionKind> {
    let api = GhApi::read(args);
    let (method, path) = api.request();
    let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    match (method.as_str(), segments.as_slice()) {
        ("POST", ["repos", _, _, "issues" | "pulls", _, "comments"]) => Some(ActionKind::Comment),
        ("POST", ["repos", _, _, "pulls", _, "reviews"]) => Some(ActionKind::Review),
        ("PUT", ["repos", _, _, "pulls", _, "merge"]) => Some(ActionKind::Delete),
        ("DELETE", ["repos", _, _] | ["repos", _, _, "releases", _] | ["repos", _, _, "actions", "caches", ..]) => Some(ActionKind::Delete),
        _ => None,
    }
}

/// A write `gh` would make ([`gh_write_of`]): its kind, and whether the command only asks for its help page.
pub(super) type GhWrite = (ActionKind, bool);

/// Whether a standalone `-h`/`--help` among the `args` of `gh` makes it a help request.
pub(super) fn asks_help(args: &[String]) -> bool {
    // A flag before it, unless `--flag=value`, may take it as its value, as `-b --help` does.
    let takes_value = |word: &String| word.starts_with('-') && word.len() > 1 && !word.contains('=');
    args.iter()
        .enumerate()
        .take_while(|(_, arg)| *arg != "--")
        .any(|(index, arg)| (arg == "--help" || arg == "-h") && (index == 0 || !takes_value(&args[index - 1])))
}

/// What the `gh` a stage's `words` run would do outside the machine, whether or not it only asks for its help page: an issue or
/// pull-request comment, a review, or a merge or deletion, which takes the kind schedule and webhook runs never do; and whether
/// a standalone `-h`/`--help` makes it a help request. Any other form is none.
pub(super) fn gh_write_of(words: &[String]) -> Option<GhWrite> {
    if program_name(words.first()?) != "gh" {
        return None;
    }
    let args = words.get(1..).unwrap_or_default();
    let help = asks_help(args);
    let command = GhCommand::read(args);
    let kind = match command.words.as_slice() {
        ["api"] => gh_api_kind(args.get(command.ends[0]..).unwrap_or_default()),
        _ => GhVerb::of(&command).filter(|verb| verb.applies(args)).and_then(|verb| verb.judged),
    };
    kind.map(|kind| (kind, help))
}

/// The writes of the `gh` that is a stage's program when `command` is read as PowerShell (`powershell`) or a POSIX shell reads
/// it: quoted text, heredoc bodies, comments and other programs' arguments are data.
fn precise_writes(command: &str, powershell: bool) -> Vec<GhWrite> {
    program_stages(command, "gh", powershell).into_iter().filter_map(|words| gh_write_of(&words)).collect()
}

/// `text` with its ANSI-C escapes (`\xHH`, `\uHHHH`, `\UHHHHHHHH`, `\NNN`) read as the characters they stand for.
fn ansi_c_decoded(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        if chars[at] == '\\' {
            let digits = |from: usize, max: usize, radix: u32| chars[from..].iter().take(max).take_while(|c| c.is_digit(radix)).count();
            let (skip, len, radix) = match chars.get(at + 1) {
                Some('x') => (2, digits(at + 2, 2, 16), 16),
                Some('u') => (2, digits(at + 2, 4, 16), 16),
                Some('U') => (2, digits(at + 2, 8, 16), 16),
                Some('0'..='7') => (1, digits(at + 1, 3, 8), 8),
                _ => (0, 0, 0),
            };
            let code: String = chars[at + skip..at + skip + len].iter().collect();
            if let Some(decoded) = (len > 0).then(|| u32::from_str_radix(&code, radix).ok().and_then(char::from_u32)).flatten() {
                out.push(decoded);
                at += skip + len;
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// `text` with its PowerShell `` `u{H…} `` escapes read as the characters they stand for.
fn powershell_unicode_decoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("`u{") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 3..];
        let decoded = after.find('}').and_then(|end| u32::from_str_radix(&after[..end], 16).ok().and_then(char::from_u32).map(|c| (c, end)));
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str("`u{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Quoting and escape characters the loose scan drops: ASCII quotes, backtick and the Unicode quotation marks PowerShell also
/// reads as quotes.
pub(super) fn is_loose_quote(c: char) -> bool {
    matches!(c, '\'' | '"' | '`' | '\u{AB}' | '\u{BB}' | '\u{2018}'..='\u{201F}' | '\u{2039}' | '\u{203A}' | '\u{FF02}' | '\u{FF07}')
}

/// Programs that only read their input: what stands after one's name reaches no `gh`.
pub(super) const PIPE_READERS: [&str; 14] = [
    "select-object",
    "select",
    "sort-object",
    "measure-object",
    "format-table",
    "format-list",
    "out-string",
    "head",
    "tail",
    "cut",
    "sort",
    "uniq",
    "wc",
    "grep",
];

/// `text` without the trailing pipeline stages that cannot be anything else: each follows a single unescaped `|`, holds only plain
/// words (no quote, variable, bracket, escape, redirection or line break, so the `|` stands in no open quote) and runs one of
/// [`PIPE_READERS`]. Everything stays when a stage's program may be another one, as its name is used before or a statement before
/// it could define it, and after PowerShell's `--%`, where an escaped quote keeps the `|` an argument.
fn without_reader_stages(text: &str) -> &str {
    let mut kept = text;
    while let Some((before, stage)) = kept.rsplit_once('|') {
        let stage = stage.to_ascii_lowercase();
        let program = stage.split(' ').find(|word| !word.is_empty()).unwrap_or_default();
        let plain = |c: char| c.is_ascii_alphanumeric() || " .,_-/:@+".contains(c);
        let names = |word: &str| before.split(|c: char| !(c.is_ascii_alphanumeric() || "_-".contains(c))).any(|named| named.eq_ignore_ascii_case(word));
        if !before.ends_with(|c: char| c.is_ascii_alphanumeric() || " '\"".contains(c))
            || !stage.chars().all(plain)
            || stage.contains("gh")
            || !PIPE_READERS.contains(&program)
            || names(program)
            || before.contains("--%")
            || before.replace(">&", "").contains([';', '&', '\n', '\r'])
        {
            break;
        }
        kept = before;
    }
    kept
}

/// Words that hold `merge` or `delete` and only ask for or filter by a state (`--state merged`, `--json mergedAt`).
const STATE_WORDS: [&str; 8] = ["deleted", "merged", "mergeable", "mergecommit", "mergedat", "mergedby", "mergestatestatus", "potentialmergecommit"];

/// `text` as the loose scan reads it, without the shell's grammar: its ANSI-C and PowerShell escapes decoded, its quotes
/// ([`is_loose_quote`]) removed, with its line continuations (backslash or backtick before a line end) joined or
/// not, and with a backslash dropped (an escape) or read as a separator (a Windows path).
fn loose_variants(text: &str) -> [String; 4] {
    let text = powershell_unicode_decoded(&ansi_c_decoded(text));
    let joined = text.replace("\\\r\n", "").replace("\\\n", "").replace("`\r\n", "").replace("`\n", "");
    [(&text, false), (&text, true), (&joined, false), (&joined, true)]
        .map(|(variant, backslash_splits)| variant.chars().filter(|c| !is_loose_quote(*c) && (backslash_splits || *c != '\\')).collect())
}

/// The words of a loose variant: they end at spaces, separators, redirections, braces, `=`, `,`, `/` and `:`.
fn loose_words(variant: &str) -> Vec<&str> {
    variant
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '{' | '}' | '<' | '>' | '=' | ',' | '/' | ':' | '\\'))
        .map(|word| word.trim_start_matches('$'))
        .filter(|word| !word.is_empty())
        .collect()
}

fn has_gh(words: &[&str]) -> bool {
    words.iter().any(|word| program_name(word) == "gh")
}

/// Whether the loose scan finds a `gh` program in `text`.
pub(super) fn mentions_gh(text: &str) -> bool {
    loose_variants(text).iter().any(|variant| has_gh(&loose_words(variant)))
}

/// Each `gh` of `command` with the words behind it in its statement, read as the loose scan reads them, so also the one inside a
/// text another program may run. What is quoted loses its borders: good to find what the words state, not what they are data of.
pub(super) fn loose_runs(command: &str) -> Vec<Vec<String>> {
    let mut runs = Vec::new();
    for variant in command_texts(command).iter().flat_map(|text| loose_variants(text)) {
        for statement in variant.split([';', '&', '|', '(', ')', '<', '>', '\n', '\r']) {
            let words: Vec<&str> = statement.split(|c: char| c.is_whitespace() || matches!(c, '{' | '}' | ',')).filter(|word| !word.is_empty()).collect();
            for (at, word) in words.iter().enumerate() {
                if program_name(word.rsplit(['=', '$']).next().unwrap_or_default()) == "gh" {
                    runs.push(std::iter::once("gh").chain(words[at + 1..].iter().copied()).map(str::to_owned).collect());
                }
            }
        }
    }
    runs
}

/// The writes `command` may make through `gh`, read without the shell's grammar so that no quoting, escape, comment, heredoc,
/// redirection, brace or line continuation the precise reading misreads hides one. Each text ([`command_texts`]) is read in its
/// [`loose_variants`], lower-cased. When a word of it is a `gh` program, every held row of [`GH_VERBS`] its words may run counts
/// ([`GhVerb::may_run`]), and an `api` with a method or field flag, also bundled with other short flags (`-iX`), as a deletion;
/// no short flag is looked for in the trailing stages [`without_reader_stages`] drops. A mention is read as the write.
///
/// What comes here is every command [`plain_writes`](super::plain::plain_writes) cannot read for certain: a `gh` inside the text
/// or the arguments of another program (`bash -c`, `cmd /c`, `pwsh -Command`, `xargs`, `Start-Process`, an encoded command, a
/// script piped or written to a file), inside a substitution in quotes or backticks, beside a comment, a heredoc, an escape or a
/// continuation, and a `gh` whose command word or request holds a variable, a bracket or a flag the plain reading does not know.
fn loose_kinds(command: &str) -> Vec<ActionKind> {
    let mut kinds = Vec::new();
    let texts = command_texts(command);
    for (text, short_flags) in texts.iter().flat_map(|text| [(text.as_str(), false), (without_reader_stages(text), true)]) {
        for variant in loose_variants(text) {
            let variant = variant.to_lowercase();
            let words = loose_words(&variant);
            if !has_gh(&words) {
                continue;
            }
            kinds.extend(GH_VERBS.iter().filter(|verb| verb.judged.is_some() && verb.may_run(&variant, &words, short_flags)).filter_map(|verb| verb.judged));
            let sends = |word: &&str| {
                GH_API_METHOD_FLAGS.iter().chain(&GH_API_FIELD_FLAGS).any(|flag| match flag.strip_prefix("--") {
                    Some(long) => word.strip_prefix("--") == Some(long),
                    None => word.strip_prefix('-').is_some_and(|short| {
                        !short.starts_with('-')
                            && short.chars().take_while(char::is_ascii_alphabetic).any(|c| flag[1..].eq_ignore_ascii_case(c.encode_utf8(&mut [0; 4])))
                    }),
                })
            };
            if short_flags && words.contains(&"api") && words.iter().any(sends) {
                kinds.push(ActionKind::Delete);
            }
        }
    }
    kinds
}

/// What `command`'s `gh` does outside the machine, for the outbound gate of bots and runs (`Tool::bot_outbound_kind`). A command
/// whose reading is certain in every shell of `shells` it may run in (`true`: PowerShell, `false`: a POSIX shell) is what its
/// words say ([`plain_writes`](super::plain::plain_writes)): a read, a search term or a message that names a write is none. Any
/// other command fails closed: a write the precise reading finds in any of the shells, unless it only asks for its help page, and
/// every write the loose scan ([`loose_kinds`]) finds. A merge or deletion wins over a comment or a review in the same command.
/// Best effort: words a substitution, variable, script, alias or extension produces at run time are not seen.
pub(crate) fn gh_outbound_kind(command: &str, shells: &[bool]) -> Option<ActionKind> {
    if let Some(plain) = shells.iter().map(|&powershell| super::plain::plain_writes(command, powershell)).collect::<Option<Vec<_>>>() {
        return strictest(plain.into_iter().flatten());
    }
    let precise = shells.iter().flat_map(|&powershell| precise_writes(command, powershell)).filter(|(_, help)| !help).map(|(kind, _)| kind);
    strictest(precise.chain(loose_kinds(command)))
}

/// A merge or deletion over a comment or a review; otherwise the first kind.
fn strictest(kinds: impl IntoIterator<Item = ActionKind>) -> Option<ActionKind> {
    let kinds: Vec<ActionKind> = kinds.into_iter().collect();
    kinds.iter().copied().find(|kind| *kind == ActionKind::Delete).or_else(|| kinds.first().copied())
}

pub const SHELL_FILE_READ_NOTE: &str = "Note: use the read / grep / list tools for files instead of the shell.";

/// What the guards decided for one call.
#[derive(Debug, PartialEq, Eq)]
pub enum Guarded {
    /// The call is refused; the text is the whole result.
    Refused(String),
    /// The call runs with this command and cwd (a leading `cd` moved into `cwd`) and these
    /// advisory lines added to its result.
    Run { command: String, cwd: Option<String>, notes: Vec<String> },
}

/// Applies the guards to a shell call.
pub fn guard_shell_call(command: &str, cwd: Option<&str>, background: bool, powershell: bool) -> Guarded {
    let (mut command, mut cwd, mut notes) = (command.to_owned(), cwd.map(str::to_owned), Vec::new());
    if cwd.is_none()
        && let Some((dir, rest)) = split_leading_cd(&command, powershell)
    {
        notes.push(format!("Moved `cd {dir}` into cwd."));
        command = rest;
        cwd = Some(dir);
    }
    if !background && let Some(failure) = leading_sleep_failure(&command, powershell) {
        return Guarded::Refused(failure);
    }
    if let Some(refusal) = git_refusal(&command, powershell) {
        return Guarded::Refused(super::shell::tool_failure(&format!("Blocked: {refusal}.")));
    }
    Guarded::Run { command, cwd, notes }
}

/// [guard_shell_call] with the session's tool surface: a command the built-in tools cover whole
/// still runs, with [`SHELL_FILE_READ_NOTE`] added when the session offers every tool that covers
/// it. A call that runs elsewhere than the session directory (its own cwd, a leading cd) is never
/// covered, since the tools resolve paths in the session's.
pub(crate) async fn guard_call(ctx: &ToolContext, command: &str, cwd: Option<&str>, background: bool, powershell: bool) -> Guarded {
    let mut guarded = guard_shell_call(command, cwd, background, powershell);
    let Guarded::Run { command, cwd: None, notes } = &mut guarded else { return guarded };
    let Some(offered) = &ctx.options.offered_tools else { return guarded };
    if let Some(calls) = super::cover::covering_tool_calls(ctx, command, powershell).await
        && calls.iter().all(|call| offered.iter().any(|name| name == call.tool))
    {
        notes.push(SHELL_FILE_READ_NOTE.to_owned());
    }
    guarded
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods, reason = "tests write their fixture tree on the test thread")]

    use std::sync::Arc;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::mock::MockApprovalGate;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::domain::mock::MockProgress;
    use mixdog_core_api::domain::tool::SurfaceKind;
    use mixdog_core_api::domain::tool::Tool;
    use mixdog_core_api::domain::tool::ToolIo;
    use mixdog_core_api::domain::tool::ToolPart;
    use mixdog_protocol::JsonValue;
    use mixdog_protocol::ThreadId;
    use mixdog_protocol::ToolCallId;
    use mixdog_protocol::TurnId;
    use tokio_util::sync::CancellationToken;

    use super::*;

    /// A call's context over a fixture tree (the session directory), offering `offers` (`None`: no session information).
    fn session(offers: Option<&[&str]>) -> (tempfile::TempDir, ToolContext) {
        let dir = tempfile::tempdir().unwrap();
        for (rel, text) in [
            ("small.txt", "alpha\nFoo bar\nomega foo\n"),
            ("other.txt", "beta\n"),
            ("d/one.txt", "1\n"),
            ("d/.hidden", "h\n"),
            ("d/inner/deep.txt", "deep\n"),
            ("my dir/small.txt", "quoted\n"),
        ] {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let tokens = mixdog_rt::testing::tokens();
        let mut ctx = ToolContext {
            call_id: ToolCallId::from("c"),
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("r"),
            tool: "shell".into(),
            cwd: AbsPath::new(dir.path()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
            processes: Arc::new(MockProcessManager::default()),
            options: Default::default(),
            review: None,
        };
        ctx.options.offered_tools = offers.map(|tools| Arc::new(tools.iter().map(|t| (*t).to_owned()).collect()));
        (dir, ctx)
    }

    const ALL: Option<&[&str]> = Some(&["read", "grep", "list"]);

    fn runs_unchanged(guarded: Guarded, command: &str) {
        assert_eq!(guarded, Guarded::Run { command: command.to_owned(), cwd: None, notes: Vec::new() }, "{command}");
    }

    /// The published spec of `tool`, applied by hand: only its properties, of their types and ranges, and its required ones.
    fn assert_in_spec(tool: &str, args: &JsonValue) {
        let def = match tool {
            "read" => include_str!("../fs/specs/read.json"),
            "grep" => include_str!("../fs/specs/grep.json"),
            "list" => include_str!("../fs/specs/list.json"),
            other => panic!("{other} is not a replacement tool"),
        };
        let schema = serde_json::from_str::<JsonValue>(def).unwrap()["inputSchema"].clone();
        fn fits(value: &JsonValue, schema: &JsonValue) -> bool {
            if let Some(options) = schema["anyOf"].as_array() {
                return options.iter().any(|o| fits(value, o));
            }
            match schema["type"].as_str() {
                Some("string") => value.is_string(),
                Some("boolean") => value.is_boolean(),
                Some("integer") => value
                    .as_i64()
                    .is_some_and(|n| schema["minimum"].as_i64().is_none_or(|min| n >= min) && schema["maximum"].as_i64().is_none_or(|max| n <= max)),
                _ => true,
            }
        }
        for (key, value) in args.as_object().unwrap() {
            let property = schema["properties"].get(key).unwrap_or_else(|| panic!("{tool} has no argument {key}"));
            assert!(fits(value, property), "{tool} {key}: {value}");
        }
        for key in schema["required"].as_array().into_iter().flatten() {
            assert!(args.get(key.as_str().unwrap()).is_some(), "{tool} needs {key}");
        }
    }

    async fn answer(tool: &str, ctx: &ToolContext, args: JsonValue) -> String {
        let outcome = match tool {
            "read" => crate::fs::ReadTool::new(None, None).call(ctx, args).await,
            "grep" => crate::fs::GrepTool::new().call(ctx, args).await,
            "list" => crate::fs::ListTool::new().call(ctx, args).await,
            other => panic!("{other} is not a replacement tool"),
        };
        match outcome {
            Ok(out) => match &out.parts[0] {
                ToolPart::Text(text) => text.clone(),
                _ => panic!("not text"),
            },
            Err(e) => panic!("{}", e.message_for_model),
        }
    }

    /// Every command the table covers runs with [`SHELL_FILE_READ_NOTE`] instead of being refused;
    /// the covering call is inside the tool's spec and returns what the shell command prints.
    #[tokio::test]
    async fn a_covered_command_runs_with_advisory_note_instead_of_refusal() {
        let (_dir, ctx) = session(ALL);
        let cases: [(&str, bool, &str, &[&str], &[&str]); 8] = [
            ("cat small.txt", false, "read", &["alpha", "Foo bar", "omega foo"], &[]),
            ("head -n 2 small.txt", false, "read", &["alpha", "Foo bar"], &["omega foo"]),
            ("tail -n 1 small.txt", false, "read", &["omega foo"], &["alpha"]),
            ("grep -i foo small.txt", false, "grep", &["Foo bar", "omega foo"], &["alpha"]),
            ("ls d", false, "list", &["one.txt", "inner"], &[".hidden", "deep.txt"]),
            ("Get-Content small.txt -TotalCount 1", true, "read", &["alpha"], &["Foo bar"]),
            ("Select-String foo small.txt", true, "grep", &["Foo bar", "omega foo"], &["alpha"]),
            ("cat small.txt | head -n 2", false, "read", &["alpha", "Foo bar"], &["omega foo"]),
        ];
        for (command, powershell, tool, shows, hides) in cases {
            let calls = super::super::cover::covering_tool_calls(&ctx, command, powershell).await.unwrap_or_else(|| panic!("{command} is covered"));
            assert_eq!(calls.len(), 1, "{command}");
            assert_eq!(calls[0].tool, tool, "{command}");
            assert_in_spec(tool, &calls[0].args);
            let guarded = guard_call(&ctx, command, None, false, powershell).await;
            assert_eq!(guarded, Guarded::Run { command: command.to_owned(), cwd: None, notes: vec![SHELL_FILE_READ_NOTE.to_owned()] }, "{command}");
            let text = answer(tool, &ctx, calls[0].args.clone()).await;
            for line in shows {
                assert!(text.contains(line), "{command}: {line} missing from {text}");
            }
            for line in hides {
                assert!(!text.contains(line), "{command}: {line} in {text}");
            }
        }
    }

    /// Commands with a part no tool covers run with no note and no suggestion: a recursive listing (with a size column), a
    /// flag that changes the output, a sort / filter pipeline, several statements.
    #[tokio::test]
    async fn a_command_with_a_part_no_tool_covers_runs_without_a_note() {
        let (_dir, ctx) = session(ALL);
        for (command, powershell) in [
            ("ls -lR d | sort -k5 -n", false),
            ("ls -lR d", false),
            ("ls -l d", false),
            ("ls -a d", false),
            ("find d -type f -size +0 | sort", false),
            ("du -a d | sort -n", false),
            ("Get-ChildItem d -Recurse | Sort-Object Length", true),
            ("Get-ChildItem d", true),
            ("ls d", true),
            ("grep -c foo small.txt", false),
            ("cat small.txt | sort", false),
            ("cat small.txt | sort | head -n 2", false),
            ("grep foo small.txt | wc -l", false),
            ("Get-Content small.txt | Sort-Object", true),
            ("cat small.txt; cat other.txt", false),
            ("cat small.txt && ls d", false),
            ("cat small.txt\ncat other.txt", false),
            ("Get-Content small.txt; Get-Content other.txt", true),
        ] {
            runs_unchanged(guard_call(&ctx, command, None, false, powershell).await, command);
        }
    }

    /// A tool the session does not offer is never named: the same covered commands run when the replacement is missing or
    /// the session says nothing about its tools.
    #[tokio::test]
    async fn a_replacement_the_session_does_not_offer_is_not_suggested() {
        for (offers, command, powershell) in [
            (Some(&["grep", "list"][..]), "cat small.txt", false),
            (Some(&["read", "list"][..]), "grep foo small.txt", false),
            (Some(&["read", "grep"][..]), "ls d", false),
            (Some(&[][..]), "cat small.txt", false),
            (Some(&["grep", "list"][..]), "Get-Content small.txt", true),
            (None, "cat small.txt", false),
            (None, "ls d", false),
        ] {
            let (_dir, ctx) = session(offers);
            assert!(super::super::cover::covering_tool_calls(&ctx, command, powershell).await.is_some(), "{command} is covered");
            runs_unchanged(guard_call(&ctx, command, None, false, powershell).await, command);
        }
    }

    /// A leading `cd` moves into `cwd` with its note; with an explicit `cwd` it stays in the command; a command that ran
    /// elsewhere than the session directory is never covered; a quoted directory moves, one the shell would expand does not.
    #[tokio::test]
    async fn a_leading_cd_is_moved_with_its_note_and_left_alone_when_it_cannot_be_moved() {
        let (_dir, ctx) = session(ALL);
        let moved = |command: &str, cwd: Option<&str>, powershell| guard_shell_call(command, cwd, false, powershell);
        let run = |command: &str, cwd: Option<&str>| Guarded::Run { command: command.to_owned(), cwd: cwd.map(str::to_owned), notes: Vec::new() };
        let run_moved = |command: &str, dir: &str| Guarded::Run {
            command: command.to_owned(),
            cwd: Some(dir.to_owned()),
            notes: vec![format!("Moved `cd {dir}` into cwd.")],
        };

        assert_eq!(moved("cd /tmp && ls", None, false), run_moved("ls", "/tmp"));
        assert_eq!(moved("Set-Location src; Get-ChildItem", None, true), run_moved("Get-ChildItem", "src"));
        // quoted
        assert_eq!(moved(r#"cd "my dir" && cat small.txt"#, None, false), run_moved("cat small.txt", "my dir"));
        assert_eq!(moved("cd 'my dir' && cat small.txt", None, false), run_moved("cat small.txt", "my dir"));
        for command in [r#"cd "$HOME/x" && ls"#, "cd '~' && ls", "cd ~root && ls", "cd -- x && ls", "cd a && cd b && ls"] {
            assert_eq!(moved(command, None, false), run(command, None), "{command}");
        }
        // an explicit cwd: the cd is the command's own
        assert_eq!(moved("cd d && cat small.txt", Some("my dir"), false), run("cd d && cat small.txt", Some("my dir")));
        assert_eq!(guard_call(&ctx, "cd d && cat small.txt", Some("my dir"), false, false).await, run("cd d && cat small.txt", Some("my dir")));
        // `small.txt` is not in `d`: covering the moved command in the session directory would name the wrong file
        assert_eq!(guard_call(&ctx, "cd d && cat small.txt", None, false, false).await, run_moved("cat small.txt", "d"));
        assert_eq!(guard_call(&ctx, r#"cd "my dir" && cat small.txt"#, None, false, false).await, run_moved("cat small.txt", "my dir"));
        assert_eq!(guard_call(&ctx, "cat small.txt", Some("d"), false, false).await, run("cat small.txt", Some("d")));
    }

    /// The strictest write the precise reading alone finds in `command`, read as PowerShell (`powershell`) or a POSIX shell reads it.
    fn precise(command: &str, powershell: bool) -> Option<ActionKind> {
        strictest(precise_writes(command, powershell).into_iter().filter(|(_, help)| !help).map(|(kind, _)| kind))
    }

    fn precise_posix(command: &str) -> Option<ActionKind> {
        precise(command, false)
    }

    fn precise_powershell(command: &str) -> Option<ActionKind> {
        precise(command, true)
    }

    fn guarded(command: &str, cwd: Option<&str>, background: bool, powershell: bool) -> Guarded {
        guard_shell_call(command, cwd, background, powershell)
    }

    fn refusal_text(guarded: Guarded) -> String {
        match guarded {
            Guarded::Refused(text) => text,
            Guarded::Run { command, .. } => panic!("expected a refusal, {command:?} runs"),
        }
    }

    /// Git that does not run from the shell is refused where it is a stage's program: a managed-worktree change, a
    /// configuration write outside the repository, a manual page, a GUI. Its mentions as data, reads and `worktree list` run.
    #[test]
    fn git_that_does_not_run_from_the_shell_is_refused_and_its_mentions_as_data_run() {
        for (command, start) in [
            ("git worktree add ../x", "git worktree add does not run from the shell"),
            ("npm test && git -C b worktree remove w", "git worktree remove does not run from the shell"),
            ("$r = & git.exe worktree prune", "git worktree prune does not run from the shell"),
            ("git config --global user.name me", "git config --global is outside the local repository scope"),
            ("git config -f ~/.gitconfig --unset core.editor", "git config -f is outside the local repository scope"),
            ("git help commit", "git manual help can open an external viewer"),
            ("git log --help", "git manual help can open an external viewer"),
            ("gitk --all", "gitk opens an interactive GUI"),
            ("git status | git mergetool", "git mergetool opens an interactive GUI"),
        ] {
            let text = refusal_text(guarded(command, None, false, false));
            assert!(text.starts_with(&format!("Error: [shell-tool-failed] Blocked: {start}")), "{command:?}: {text}");
        }
        for command in [
            "git status",
            "git worktree list",
            "git config --global --list",
            "git config --global user.name",
            "git config user.name me",
            "git log -h",
            "echo \"git worktree add x\"",
            "git commit -m 'git worktree add x' -m --help",
            "grep -r 'git help commit' .",
            "cat <<EOF > notes.md\ngit worktree add x\nEOF",
            "git commit -F - <<'EOF'\ngit config --global a b\nEOF",
            "$m = @'\ngit worktree add x\n'@",
        ] {
            assert!(matches!(guarded(command, None, false, false), Guarded::Run { .. }), "{command:?}");
        }
    }

    /// What only looks like a refused form runs: terminal usage, `--help` as an option's value or after `--`, redirections,
    /// every configuration read whatever its pattern text, and the queries for where a program is. A configuration write
    /// outside the repository is still refused when its form is unmistakable.
    #[test]
    fn usage_reads_redirections_and_availability_queries_are_not_refused() {
        for command in [
            "git --help",
            "git help",
            "git grep -e --help",
            "git diff -- --help",
            "git log --grep --help",
            "git config --global user.name 2>/dev/null",
            "git config --global user.name 2>&1 >> log.txt",
            "git config --global --get-regexp set",
            "git config --global --get user.email edit",
            "git config --system -l",
            "git config get --global user.name",
            "git config list --global",
            "git config --file ./x.cfg remove-section",
            "command -v gitk",
            "which gitk",
            "Get-Command gitk",
            "git config --global user.name # inspect identity",
            "git --help # usage",
        ] {
            assert!(matches!(guarded(command, None, false, false), Guarded::Run { .. }), "{command:?}");
        }
        for (command, start) in [
            ("git config --global --add a.b c", "git config --global is outside"),
            ("git config set --global user.name me", "git config --global is outside"),
            ("git config --global --replace-all a.b c 2>/dev/null", "git config --global is outside"),
            ("git --help commit", "git manual help"),
        ] {
            let text = refusal_text(guarded(command, None, false, false));
            assert!(text.starts_with(&format!("Error: [shell-tool-failed] Blocked: {start}")), "{command:?}: {text}");
        }
    }
    #[test]
    fn a_leading_sleep_of_two_seconds_or_more_is_refused_in_a_foreground_command() {
        for (command, seconds) in [("sleep 5", "5"), ("sleep 2; echo done", "2"), ("sleep 3 && ls", "3"), ("  sleep 3\nls", "3")] {
            let want = format!(
                "Error: [shell-tool-failed] Blocked: the leading sleep of {seconds} s was not run. For a long-running command use background:true; its completion arrives automatically as a notification that starts your next turn, so end the turn instead of waiting — do not poll in a sleep loop. A deliberate delay under 2 seconds is allowed."
            );
            assert_eq!(refusal_text(guarded(command, None, false, false)), want, "{command:?}");
        }
    }

    #[test]
    fn a_short_or_background_or_later_sleep_is_not_refused() {
        for (command, background) in
            [("sleep 1", false), ("sleep 2.5", false), ("sleep 10", true), ("sleep 3 | cat", false), ("echo a; sleep 9", false), ("Start-Sleep 5", false)]
        {
            assert!(matches!(guarded(command, None, background, false), Guarded::Run { .. }), "{command:?}");
        }
    }

    #[test]
    fn a_file_reading_command_runs_unchanged_and_without_a_note() {
        for command in [
            "cat file.txt",
            "cat a b | head -5",
            "head -n 5 file",
            "tail -n +5 file",
            "grep foo file",
            "grep -e foo file",
            "ls src",
            "ls src | wc -l",
            "find . -name \"*.rs\"",
            "rg foo src",
            "cat a > /dev/null",
        ] {
            let Guarded::Run { command: run, notes, .. } = guarded(command, None, false, false) else { panic!("{command:?} was refused") };
            assert_eq!((run.as_str(), notes), (command, Vec::new()), "{command:?}");
        }
        for command in ["cat", "grep foo", "ls", "ls src | xargs rm", "find . -name x -delete", "find . -type f", "cat a > b", "Get-Content a.txt"] {
            let Guarded::Run { notes, .. } = guarded(command, None, false, false) else { panic!("{command:?} was refused") };
            assert!(notes.is_empty(), "{command:?}: {notes:?}");
        }
    }

    #[test]
    fn a_leading_cd_moves_into_the_working_folder_only_when_it_is_one_plain_literal_directory() {
        for powershell in [false, true] {
            for (command, want_command, cwd) in [
                ("cd /tmp && ls", "ls", "/tmp"),
                ("cd /tmp; ls", "ls", "/tmp"),
                ("cd \"/my dir\" && ls", "ls", "/my dir"),
                ("cd ~ && ls", "ls", "~"),
                ("cd 'a\\b' && ls", "ls", "a\\b"),
            ] {
                let Guarded::Run { command: run, cwd: got, .. } = guarded(command, None, false, powershell) else { panic!("{command:?} was refused") };
                assert_eq!((run.as_str(), got.as_deref()), (want_command, Some(cwd)), "{command:?}");
            }
            for command in ["cd $HOME && ls", "cd ~user && ls", "cd - && ls", "cd /tmp && cd /var && ls", "cd /tmp", "cd src/*; ls", "pushd x; ls"] {
                let Guarded::Run { command: run, cwd: got, .. } = guarded(command, None, false, powershell) else { panic!("{command:?} was refused") };
                assert_eq!((run.as_str(), got), (command, None), "{command:?}");
            }
            // An unquoted backslash escapes in a POSIX shell, so the directory is not the literal text; PowerShell takes it as is.
            for (command, want_command, cwd) in [("cd a\\b && ls", "ls", "a\\b"), ("Set-Location -Path C:\\x; Get-ChildItem", "Get-ChildItem", "C:\\x")] {
                let Guarded::Run { command: run, cwd: got, .. } = guarded(command, None, false, powershell) else { panic!("{command:?} was refused") };
                let want = if powershell { (want_command, Some(cwd)) } else { (command, None) };
                assert_eq!((run.as_str(), got.as_deref()), want, "{command:?} powershell={powershell}");
            }
            let Guarded::Run { command: run, cwd: got, .. } = guarded("cd /tmp && ls", Some("/x"), false, powershell) else { panic!("refused") };
            assert_eq!((run.as_str(), got.as_deref()), ("cd /tmp && ls", Some("/x")), "an explicit working folder keeps the cd as the command's own");
        }
    }

    /// The GitHub writes a command runs with `gh` as a stage's program are outbound: a comment, a review, and a merge or deletion
    /// as the strictest kind; through `gh api` only with an unmistakable method and endpoint. A merge or deletion wins in a
    /// command that also comments.
    #[test]
    fn a_gh_write_run_as_a_program_is_classified_outbound() {
        use ActionKind::{Comment, Delete, Review};
        for (command, kind) in [
            ("gh issue comment 12 --body 'thanks'", Comment),
            ("gh pr comment 7 -b LGTM", Comment),
            ("npm test && gh pr comment 7 --body-file notes.md", Comment),
            ("gh pr -R o/r comment 3 -b x", Comment),
            ("gh pr review 7 --approve", Review),
            ("gh pr review --request-changes -b 'fix the test'", Review),
            ("gh cache delete --all", Delete),
            ("gh release delete v1.0 --yes", Delete),
            ("gh repo delete o/r --yes", Delete),
            ("gh pr merge 7 --squash --delete-branch", Delete),
            ("/usr/local/bin/gh pr merge 9", Delete),
            ("$r = & gh.exe release delete v2 -y", Delete),
            ("git push && sudo gh repo delete o/r --yes", Delete),
            ("gh api -X POST repos/o/r/issues/3/comments -f body=hi", Comment),
            ("gh api repos/{owner}/{repo}/issues/3/comments -f body=hi", Comment),
            ("gh api --method=POST /repos/o/r/pulls/4/comments --input c.json", Comment),
            ("gh api --method POST repos/o/r/pulls/4/reviews -f event=APPROVE", Review),
            ("gh api -XPUT repos/o/r/pulls/4/merge", Delete),
            ("gh api -X DELETE repos/o/r", Delete),
            ("gh api -X DELETE repos/o/r/releases/123", Delete),
            ("gh api --method DELETE 'repos/o/r/actions/caches?key=abc'", Delete),
            ("gh pr comment 1 -b done && gh pr merge 1", Delete),
        ] {
            assert_eq!(precise_posix(command), Some(kind), "{command:?}");
        }
    }

    /// The precise reading classifies every other command as any shell command is: `gh` reads, writes this does not recognise,
    /// help pages, and every mention of a write as data (a quoted string, an argument of another program, a heredoc or
    /// here-string body, a comment), as well as git, npm and the rest. The loose scan still counts the mentions.
    #[test]
    fn gh_reads_and_mentions_of_a_gh_write_as_data_are_not_outbound() {
        for command in [
            "gh pr view 7",
            "gh run list --limit 5",
            "gh issue list --label bug",
            "gh pr checks 7 && gh run view 99 --log-failed",
            "gh auth status",
            "gh api repos/o/r/issues/3/comments",
            "gh api -X GET repos/o/r/pulls/4/reviews -f per_page=100",
            "gh api -X POST repos/o/r/issues -f title=x",
            "gh api graphql -f query='mutation { addComment }'",
            "gh pr merge --help",
            "gh pr comment -h",
            "gh pr create --fill",
            "git push origin main",
            "npm publish",
            "echo \"gh pr merge 7\"",
            "grep -r 'gh repo delete' .",
            "git commit -m 'gh pr comment 3 -b x'",
            "cat <<EOF > notes.md\ngh pr merge 7\nEOF",
            "$m = @'\ngh release delete v1\n'@",
            "ls # gh pr merge 7",
        ] {
            assert_eq!(precise_posix(command), None, "{command:?}");
        }
    }

    /// Quotes (with their escapes), comments and heredoc bodies are read in one pass: an escaped quote does not close its
    /// string, a `<<` in a comment or quotes opens no heredoc, and `--help` is a help request only as a flag of its own.
    #[test]
    fn quotes_comments_and_heredocs_are_read_in_one_pass_and_help_only_as_its_own_flag() {
        use ActionKind::{Comment, Delete};
        for (command, kind) in [
            ("echo \"\\\" #\"; gh pr merge 7", Delete),
            ("echo hi # <<EOF\ngh pr merge 7", Delete),
            ("echo \"<<EOF\"\ngh pr merge 7", Delete),
            ("echo \\ #; gh pr merge 7", Delete),
            ("cat <<EOF\ngh pr view 7\nEOF\ngh pr merge 7", Delete),
            ("gh pr comment 7 -b --help", Comment),
            ("gh pr merge 7 \"\\\\\"", Delete),
            ("gh pr comment 7 -b \"a\\\\\" && echo \"\\\\\"", Comment),
            ("gh -R --help pr merge 7", Delete),
            ("gh pr merge 7 -- --help", Delete),
            ("echo @\"\n\"; gh pr merge 7", Delete),
            ("true <# || gh pr merge 7", Delete),
            ("cat <<EOF\n  EOF\necho \"\nEOF\ngh pr merge 7", Delete),
            ("cat <<-EOF\n  EOF\n\tEOF\ngh pr merge 7", Delete),
            ("cat <<EOF-1\nEOF\nEOF-1\ngh pr merge 7", Delete),
            ("cat <<\\EOF\nx\nEOF\ngh pr merge 7", Delete),
            ("cat <<\"EOF\"\nx\nEOF\ngh pr merge 7", Delete),
            ("echo $((1<<2))\ngh pr merge 7", Delete),
            ("gh pr comment 7 -b \\\\\"hi\"", Comment),
            ("gh p\\r merge 7", Delete),
        ] {
            assert_eq!(precise_posix(command), Some(kind), "{command:?}");
        }
        for command in [
            "gh pr merge 7 --help",
            "gh pr comment 7 -b x --help",
            "gh pr merge --subject=x -h",
            "echo \"a # b; gh pr merge 7\"",
            "echo \"\\\" # gh pr merge 7\"",
            "echo \"\\\\\" # gh pr merge 7",
            "cat <<'EOF' > notes.md\ngh pr merge 7 # it's done\nEOF",
            "cat <<-EOF\n\tgh repo delete o/r --yes\n\tEOF",
        ] {
            assert_eq!(precise_posix(command), None, "{command:?}");
        }
    }

    /// A PowerShell command is read as PowerShell reads it: a backtick escapes, a backslash is literal, `''` stays in its string
    /// and a here-string is data. Where the shell is not known, a write either reading finds counts.
    #[test]
    fn a_powershell_command_is_read_with_powershell_escapes() {
        use ActionKind::{Comment, Delete};
        for (command, kind) in [
            ("echo \"a`\" # \"; gh pr merge 7", Delete),
            ("echo \"a\\\" ; gh pr merge 7 #\"", Delete),
            ("Write-Host 'it''s'; gh pr comment 3 -b `\"hi`\"", Comment),
            ("$m = @\"\ngh pr view 7\n\"@\ngh pr merge 7", Delete),
            ("$x = @\"\n  \"@\n<#\n\"@\ngh pr merge 7", Delete),
        ] {
            assert_eq!(precise_powershell(command), Some(kind), "{command:?}");
        }
        assert_eq!(precise_posix("echo \"a\\\" ; gh pr merge 7 #\""), None);
        assert_eq!(gh_outbound_kind("echo \"a\\\" ; gh pr merge 7 #\"", &[true, false]), Some(Delete));
        for command in ["echo \"a`\" ; gh pr merge 7\"", "Write-Host 'it''s # x; gh pr merge 7'", "echo a`; gh pr merge 7", "$m = @'\ngh pr merge 7\n'@"] {
            assert_eq!(precise_powershell(command), None, "{command:?}");
        }
    }

    /// A PowerShell block comment (`<#` to `#>`, on one line or across several) is data for both readings of a stage's program:
    /// a `gh` write or a refused git form inside it is neither classified nor refused, a command after it is, and the same
    /// text in quotes is a string.
    #[test]
    fn a_powershell_block_comment_is_data() {
        for command in [
            "<# gh pr merge 7 #>",
            "<#\nRelease steps:\ngh release delete v1 --yes\ngit worktree add ../x\n#>\nGet-Date",
            "Get-Date <# then: gh repo delete o/r #>; npm test",
            "<# unclosed\ngh pr merge 7",
        ] {
            assert_eq!(precise_powershell(command), None, "{command:?}");
            assert!(matches!(guarded(command, None, false, true), Guarded::Run { .. }), "{command:?}");
        }
        assert_eq!(precise_powershell("<# merge it #>\ngh pr merge 7"), Some(ActionKind::Delete));
        assert_eq!(precise_powershell("Write-Host '<#' ; gh pr comment 3 -b hi"), Some(ActionKind::Comment));
        assert!(matches!(guarded("<# note #> git worktree add ../x", None, false, true), Guarded::Refused(_)));
    }

    /// Both kinds of comment are read in one pass in source order: a line comment's apostrophe opens no quote, so a block comment
    /// after it is still data, and a `<#` inside a line comment opens no block, so the next line still runs.
    #[test]
    fn line_and_block_comments_are_read_in_source_order() {
        for command in
            ["# don't run these examples\n<#\ngh pr merge 7\n#>\nGet-Date", "Get-Date # it's fine\n<# gh repo delete o/r --yes\ngit worktree add ../x #>"]
        {
            assert_eq!(precise_powershell(command), None, "{command:?}");
            assert!(matches!(guarded(command, None, false, true), Guarded::Run { .. }), "{command:?}");
        }
        assert_eq!(precise_powershell("# see <# below\ngh pr merge 7"), Some(ActionKind::Delete));
        assert_eq!(precise_powershell("# don't\nWrite-Host '<# x #>'; gh pr comment 3 -b hi"), Some(ActionKind::Comment));
    }

    /// A command whose reading is not certain fails closed: whatever grammar the precise reading misreads (quotes and their
    /// escapes, comments, heredoc and here-string forms, substitutions, continuations, CRs, an escaped program name), a write any
    /// `gh` word in the text spells is outbound in every shell, and a `-h` that is only text excuses none. Reads and commands
    /// without `gh` stay allowed.
    #[test]
    fn a_gh_write_the_precise_reading_misreads_is_still_outbound() {
        use ActionKind::{Comment, Delete};
        let shells: [&[bool]; 3] = [&[false], &[true], &[true, false]];
        for (command, kind) in [
            ("echo \"\\\" #\"; gh pr merge 7", Delete),
            ("echo hi # <<EOF\ngh pr merge 7", Delete),
            ("gh pr comment 7 -b --help", Comment),
            ("gh pr merge 7 \"\\\\\"", Delete),
            ("echo \"a`\" # \"; gh pr merge 7", Delete),
            ("echo @\"\n\"; gh pr merge 7", Delete),
            ("true <# || gh pr merge 7", Delete),
            ("cat <<EOF\n  EOF\necho \"\nEOF\ngh pr merge 7", Delete),
            ("$x = @\"\n  \"@\n<#\n\"@\ngh pr merge 7", Delete),
            ("cat <<EOF-1\nx\nEOF-1\ngh pr merge 7", Delete),
            ("cat <<\\EOF\nx\nEOF\ngh pr merge 7", Delete),
            ("gh pr comment 7 -b \\\\\"hi\"", Comment),
            ("gh p\\r merge 7", Delete),
            ("echo \"a\\\n\" # \"\ngh pr merge 7", Delete),
            ("echo $'\\' #'; gh pr merge 7", Delete),
            ("gh pr \\\nmerge 7", Delete),
            ("gh pr `\nmerge 7", Delete),
            ("(true)#\"\ngh pr merge 7", Delete),
            ("{ true; }#'\ngh pr merge 7", Delete),
            ("cat <<\"E\\\"OF\"\nx\nE\"OF\ngh pr merge 7", Delete),
            ("cat <<''\n\ngh pr merge 7", Delete),
            ("cat <<$'EOF'\nx\nEOF\ngh pr merge 7", Delete),
            ("cat <<EOF > out; gh pr merge 7\nx\nEOF", Delete),
            ("echo $(( 1<<EOF ))\ngh pr merge 7", Delete),
            ("(( x <<EOF ))\ngh pr merge 7", Delete),
            ("Write-Host a<#b\ngh pr merge 7", Delete),
            ("echo \"$(echo \")\"; gh pr merge 7)\"", Delete),
            ("echo \"`gh pr merge 7`\"", Delete),
            ("cat <<EOF\r\nx\r\nEOF\r\ngh pr merge 7", Delete),
            ("g\\h pr merge 7", Delete),
            ("g`h pr merge 7", Delete),
            ("gh pr merge 7 --subject \"x -h\"", Delete),
            ("echo \"$(echo \")\"; gh pr merge 7 -t \"a -h\")\"", Delete),
            ("gh -R \"o/r;x\" pr merge --help; echo \"$(echo \")\"; gh pr merge 7)\"", Delete),
            ("gh 0</dev/null pr merge 7", Delete),
            ("gh << EOF pr merge 7\nx\nEOF", Delete),
            ("gh >/dev/null \\\n  pr merge 7", Delete),
            ("gh >$null `\n  pr merge 7", Delete),
            ("g\\h >/dev/null pr merge 7", Delete),
            ("g`h >$null pr merge 7", Delete),
            ("echo $(gh api repos/{owner}/{repo}/pulls/4/merge -X PUT)", Delete),
            ("gh \u{2018}pr\u{2019} merge 7", Delete),
            ("echo a``\ng`h pr merge 7", Delete),
            ("gh $'p\\x72' merge 7", Delete),
            ("gh p\\\nr merge 7", Delete),
            ("gh \"p\\\nr\" merge 7", Delete),
            ("g\\\nh pr merge 7", Delete),
            ("echo $(gh api -H \"Accept: application/vnd.github+json\" -X DELETE repos/o/r)", Delete),
            ("gh api 0</dev/null -X DELETE repos/o/r", Delete),
            ("echo $(gh api -X DELETE repos/o/r) # -X GET", Delete),
            ("&{ gh pr merge}", Delete),
            ("echo $(gh pr merge 7); &{gh pr merge --help }", Delete),
            ("gh $'p\\U00000072' merge 7", Delete),
            ("gh \u{201A}pr\u{201B} merge 7", Delete),
            ("gh api \\\n  repos/o/r/issues/3/comments -f body=hi && gh api -X GET repos/o/r", Delete),
            ("echo $(gh api repos/o/r/issues/3/comments -f body=hi) # -X GET", Delete),
            ("&{ gh api -f body=hi 'repos/{owner}/{repo}/issues/3/comments'}", Delete),
            ("gh pr 'merge'#note", Delete),
            ("gh pr \"merge\"#note", Delete),
            ("gh \"p`u{72}\" merge 7", Delete),
            ("g\\h pr <<< -s merge 7", Delete),
            ("gh pr <<< -s \\\n  merge 7", Delete),
            ("echo $(gh pr $(: -s) merge 7)", Delete),
            ("g`h pr $($null = '-s') merge 7", Delete),
            ("gh pr 'merge'#/", Delete),
            ("gh pr \"merge\"#/", Delete),
            ("gh api -if body=hi repos/o/r/issues/3/comments", Delete),
            ("gh api -iX PUT repos/o/r/pulls/4/merge", Delete),
            ("echo $(& 'C:\\Program Files\\GitHub CLI\\gh.exe' pr merge 7)", Delete),
            ("& 'C:\\bin\\gh.exe' api -if body=hi repos/o/r/issues/3/comments", Delete),
            ("& 'C:\\bin\\gh.exe' pr `\n  merge 7", Delete),
            ("$x=gh pr merge 7", Delete),
            ("gh pr {--repo=o/r,merge} 7", Delete),
            // A mention asks where the text may be run or is written to a file.
            ("echo 'gh pr merge 7' | sh", Delete),
            ("echo 'gh pr merge 7' > release.sh", Delete),
            ("gh pr list --json number --jq '.[] | \"gh pr merge 7\"' | sh", Delete),
            ("gh pr list --state merged; bash -c 'gh pr merge 7'", Delete),
            ("Set-Alias echo iex; echo 'gh pr merge 7'", Delete),
            ("cat <<'EOF' > release.sh\ngh release delete v1 --yes\nEOF", Delete),
        ] {
            for shells in shells {
                assert_eq!(gh_outbound_kind(command, shells), Some(kind), "{command:?} {shells:?}");
            }
        }
        for command in [
            "git status",
            "git log --oneline -n 5",
            "git commit -m \"fix\"",
            "npm test",
            "cargo build",
            "gh pr view 7",
            "gh pr list",
            "gh pr status",
            "gh pr checks 7 && gh run view 99 --log-failed",
            "gh api repos/o/r/pulls/3 --jq '.[] | .state'",
            "gh issue view 5 --comments",
        ] {
            for shells in shells {
                assert_eq!(gh_outbound_kind(command, shells), None, "{command:?} {shells:?}");
            }
        }
    }

    const EVERY_SHELL: [&[bool]; 3] = [&[false], &[true], &[true, false]];

    /// Regression: `--state merged` made a permanent delete of a command that only reads. A read is none in every shell, whatever
    /// its arguments, its search terms, the text it prints or the programs beside it say; other programs are not this gate's.
    #[test]
    fn a_command_that_only_reads_is_no_delete() {
        for command in [
            "gh pr list -R awesomedata/awesome-public-datasets --state merged --limit 8 --json number,title,url; gh api repos/awesomedata/awesome-public-datasets/contents/Datasets --jq '.[].name'",
            "gh pr list --state merged --limit $n # recent",
            "gh pr list --search merge",
            "gh pr list --search \"delete\"",
            "gh pr list --json title --jq '.[] | select(.title | test(\"delete|merge|close\"))'",
            "gh pr list --state closed --json number # then cut -d, -f1",
            "gh pr list --search \"close $n\" | cut -d, -f1",
            "gh api -iX GET repos/o/r",
            "gh --repo=o/r pr list --state merged",
            "gh pr list --search 'delete OR merge' --json number,mergedAt,mergeStateStatus",
            "gh pr list --state merged --json number | ConvertFrom-Json | ForEach-Object { $_.number }",
            "$prs = gh pr list --state merged --json number 2>$null; $prs.Count",
            "gh -R o/r issue list --label delete && gh issue view 5 --comments | head -5",
            "gh pr view 7 --json mergeCommit,reviews --jq .mergeCommit.oid",
            "gh search prs 'merge conflict' --limit 5",
            "gh release list; gh release view delete-old",
            "gh run list --workflow delete-old.yml",
            "gh api repos/o/r/issues/3/comments",
            "gh api -X GET search/issues -f q='repo:o/r is:merged' --paginate",
            "gh api 'repos/o/r/pulls?state=closed' --jq '.[] | select(.merged_at) | .number' | sort -n",
            "gh api graphql -f query='query { viewer { login } }'",
            "gh pr merge --help",
            "gh repo delete -h",
            "echo 'gh pr merge 7'",
            "rg 'gh repo delete' docs | head -5",
            "grep -rn \"gh release delete\" .",
            "Select-String -Pattern 'gh pr merge|rm -rf' -Path docs/*.md",
            "git commit -m \"docs: merge with gh pr merge 7 after review\"",
            "git log --grep 'gh pr merge' --oneline",
            "git diff --stat; git log -5; git clean -n",
            "gh pr list --state merged; git log --oneline -n 5 | grep delete",
            "rg 'delete|rm' src",
            "grep -rn 'rm -rf' .",
            "Select-String 'Remove-Item' *.ps1",
            "curl -s https://api.github.com/repos/o/r",
            "npm view left-pad && cargo search delete",
            "docker ps -a | grep delete",
            "kubectl get pods; aws s3 ls; az group list",
            "Get-ChildItem | ForEach-Object { $_.Name }",
            "Get-ChildItem > list.txt 2>&1",
            "echo 'rm -rf build'",
        ] {
            for shells in EVERY_SHELL {
                assert_eq!(gh_outbound_kind(command, shells), None, "{command:?} {shells:?}");
            }
        }
    }

    #[test]
    fn a_gh_delete_beside_reads_still_asks_and_a_comment_that_names_one_is_a_comment() {
        use ActionKind::{Comment, Delete, Review};
        for (command, kind) in [
            ("gh repo delete o/r --yes", Delete),
            ("gh release delete v1 --yes", Delete),
            ("gh -R o/r release delete v1", Delete),
            ("gh issue delete 5 --yes", Delete),
            ("gh run delete 99", Delete),
            ("gh repo deploy-key delete 5", Delete),
            ("gh api -X DELETE repos/o/r/git/refs/heads/x", Delete),
            ("gh api repos/o/r/issues/comments/5 --method DELETE", Delete),
            ("gh api -X GET repos/o/r -X DELETE", Delete),
            ("gh api -H 'X-HTTP-Method-Override: DELETE' -X POST repos/o/r", Delete),
            ("gh api graphql -f query='mutation { deleteIssue(input: {issueId: 1}) { clientMutationId } }'", Delete),
            ("gh api graphql -f query='query a { x } mutation b { y }' -f operationName=b", Delete),
            ("gh pr list --state merged; gh pr merge 7", Delete),
            ("gh pr list --state merged && gh release delete v1", Delete),
            ("gh pr list --json number --jq '.[].number' | xargs -I{} gh pr merge {}", Delete),
            ("gh pr list --json number | ConvertFrom-Json | ForEach-Object { gh pr merge $_.number }", Delete),
            ("if (gh pr list --state open) { gh repo delete o/r }", Delete),
            ("$x = gh pr merge 7", Delete),
            ("gh pr merge -b --help", Delete),
            ("gh pr $verb 7; echo merge", Delete),
            ("gh (echo pr) merge 7", Delete),
            ("cd repo; gh.exe pr merge 7 2>&1 | Select-Object -First 5", Delete),
            ("gh pr comment 7 -b 'please merge, then delete the branch'", Comment),
            ("gh pr review 7 --approve -b 'ok to merge'", Review),
            ("gh api graphql -f query='query { x }' -f=query='mutation { y }'", Delete),
            ("gh api graphql -f query='query { x }' -if query='mutation { y }'", Delete),
            ("gh api graphql -f query='query { x }' -f 'query[]=mutation { y }'", Delete),
            ("echo hi\rgh repo delete o/r --yes", Delete),
        ] {
            for shells in EVERY_SHELL {
                assert_eq!(gh_outbound_kind(command, shells), Some(kind), "{command:?} {shells:?}");
            }
        }
    }

    /// Every held row of the table is held in every form that reaches the loose scan, by each of its flags, and a deletion asks as one.
    #[test]
    fn every_held_verb_and_flag_is_held_in_every_form_the_plain_reading_leaves() {
        let mut wrong = Vec::new();
        for verb in GH_VERBS.iter().filter(|verb| verb.judged.is_some()) {
            let group = verb.groups.first().copied().unwrap_or("release");
            for flag in if verb.flags.is_empty() { &[""] } else { verb.flags } {
                let run = |target: &str| format!("gh {group} {} {target} {flag}", verb.actions[0]);
                let base = run("7");
                let forms = [
                    base.clone(),
                    format!("gh --repo=o/r {group} {} 7 {flag}", verb.actions[0]),
                    format!("gh {group} -R o/r {} 7 {flag}", verb.actions[0]),
                    format!("gh pr list --json number | ConvertFrom-Json | ForEach-Object {{ {} }}", run("$_.number")),
                    format!("gh pr list --json number --jq '.[].number' | xargs -I{{}} {}", run("{}")),
                    format!("bash -c '{base}'"),
                    format!("cmd /c \"{base}\""),
                    format!("pwsh -Command \"{base}\""),
                    format!("Start-Process gh -ArgumentList '{group}','{}','7','{flag}'", verb.actions[0]),
                    format!("echo \"$({base})\""),
                    format!("echo \"`{base}`\""),
                    format!("echo '{base}' | sh"),
                    format!("{base} # note"),
                    format!("cat <<EOF > x.sh\n{base}\nEOF"),
                    format!("echo hi\r{base}"),
                    base.replace(' ', " \\\n"),
                    base.replace(' ', " `\n"),
                ];
                for command in forms {
                    for shells in EVERY_SHELL {
                        let (kind, question) = (gh_outbound_kind(&command, shells), super::super::gh_effect::gh_question(&command, shells));
                        if kind != verb.judged || (verb.asks == ActionKind::Delete && question != Some(ActionKind::Delete)) {
                            wrong.push(format!("{command:?} {shells:?}: {kind:?}, asks {question:?}"));
                        }
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// Regression: a word that expands hid a flag the command's own text gives it. Every flag of the table, however it is brought.
    #[test]
    fn a_flag_an_expanding_word_may_carry_is_held_as_given() {
        let mut wrong = Vec::new();
        for verb in GH_VERBS.iter().filter(|verb| verb.judged.is_some()) {
            for flag in verb.flags {
                let gh = format!("gh {} {} 7", verb.groups[0], verb.actions[0]);
                let mut forms = vec![
                    format!("flag={flag}; {gh} $flag"),
                    format!("$f = '{flag}'; {gh} $f"),
                    format!("a='-c x {flag}'; {gh} $a"),
                    format!("export f={flag} && {gh} $f"),
                    format!("set -- {flag}; {gh} $@"),
                    format!("$a = @('{flag}'); {gh} @a"),
                    format!("'{flag}' | ForEach-Object {{ {gh} $_ }}"),
                    format!("f={flag}; {gh} ${{f}}"),
                    format!("args=({flag}); {gh} \"${{args[@]}}\""),
                    format!("$f = '{flag}'; {gh} $f # note"),
                    format!("bash -c 'f={flag}; {gh} $f'"),
                ];
                if let Some(name) = flag.strip_prefix("--") {
                    forms.push(format!("$a = @{{ '{name}' = $true }}; {gh} @a"));
                }
                for command in forms {
                    for shells in EVERY_SHELL {
                        let got = (gh_outbound_kind(&command, shells), super::super::gh_effect::gh_question(&command, shells));
                        if got != (verb.judged, Some(verb.asks)) {
                            wrong.push(format!("{command:?} {shells:?}: {got:?}"));
                        }
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
        for command in [
            "gh pr close $n",
            "$n = 7; gh pr close $n",
            "gh pr close $n -c 'drop -d'",
            "gh pr list --json number | ConvertFrom-Json | ForEach-Object { gh pr close $_.number }",
            "gh pr list | cut -d, -f1 | ForEach-Object { gh pr close $_ }",
            "git branch -d x; gh pr close $n",
            "git branch -D x; gh pr close ${n}",
            "gh pr create -d -t x; gh pr close $n",
        ] {
            for shells in EVERY_SHELL {
                assert_eq!(gh_outbound_kind(command, shells), None, "{command:?} {shells:?}");
            }
        }
    }

    /// The gate classifies `gh` alone: a delete by any other program is not asked here.
    #[test]
    fn deletes_outside_the_gh_commands_are_not_this_gates() {
        for command in [
            "gh pr close 7",
            "gh pr close 7 --delete-branch=false",
            "gh pr close 7 -c 'merge later' && git branch -d x",
            "gh pr close $n; git branch -D x",
            "git clean -fd",
            "git branch -D x",
            "git push origin --delete x",
            "git reset --hard",
            "git stash drop",
            "curl -X DELETE https://api.github.com/repos/o/r",
            "npm unpublish x --force",
            "cargo yank --version 1.0.0 x",
            "docker system prune -af",
            "kubectl delete ns prod",
            "aws s3 rm s3://b --recursive",
            "az group delete -n x --yes",
            "Remove-Item -Recurse -Force build",
            "rd /s /q build",
            "del /f x",
            "rm -rf build",
        ] {
            for shells in EVERY_SHELL {
                assert_eq!(gh_outbound_kind(command, shells), None, "{command:?} {shells:?}");
            }
        }
        assert_eq!(gh_outbound_kind("gh pr comment 7 --delete-last --yes", &[true]), Some(ActionKind::Comment));
    }

    /// Every form of a method or field flag of `gh api` asks.
    #[test]
    fn every_form_of_a_gh_api_write_flag_is_held() {
        let shells: [&[bool]; 3] = [&[false], &[true], &[true, false]];
        for flags in [
            "-X DELETE",
            "-XDELETE",
            "-iX DELETE",
            "-iXDELETE",
            "'-X' 'DELETE'",
            "-X=DELETE",
            "--method DELETE",
            "--method=DELETE",
            "-f body=hi",
            "-fbody=hi",
            "-if body=hi",
            "-ifbody=hi",
            "-F n=1",
            "-Fn=1",
            "-f 'body=hi there'",
            "-f \"body\"=hi",
            "-f${key}=hi",
            "-f 'labels[]'",
            "-F 'files[my notes.txt][content]=@notes.txt'",
            "-f \\\n  body=hi",
            "-f `\n  body=hi",
            "-f 2>/dev/null body=hi",
            "-f >$null body=hi",
            "{-f,body=hi}",
            "-f $field",
            "-if $field",
            "-f$field",
            "-f $(echo body=hi)",
            "-f `echo body=hi`",
            "-f `\n  $field",
            "{-F,labels[]}",
            "{-i,-f} body=hi",
            "('-f') 'body=hi'",
            "$(echo -f) body=hi",
            "-f <# note #> body=hi",
            "-f 2>'my log.txt' body=hi",
            "2>&1 -f $field",
            "--field n=1",
            "--raw-field body=hi",
            "--input body.json",
            "-First=value",
        ] {
            for command in [
                format!("gh api repos/o/r/issues {flags}"),
                format!("gh api {flags} repos/o/r/issues | Select-Object -First 5"),
                format!("bash -c \"gh api repos/o/r/issues {flags}\""),
            ] {
                for shells in shells {
                    assert_eq!(gh_outbound_kind(&command, shells), Some(ActionKind::Delete), "{command:?} {shells:?}");
                }
            }
        }
        for command in [
            "gh api graphql -f query='mutation { closeIssue(input: {issueId: 1}) { clientMutationId } }'",
            "Start-Process gh -ArgumentList 'api', 'repos/o/r/issues', '-f', 'title=x'",
            "Start-Process gh -ArgumentList 'api','repos/o/r/issues','-F','labels[]','x'",
            "echo $(gh api repos/o/r/issues -F 'labels[]')",
            "echo $'\\''; gh api repos/o/r/issues -f $field",
            "@\"\ngh api repos/o/r/issues -f $field\n\"@ | iex",
            "gh api repos/o/r/issues --jq '.a | .b' -f title=x",
            "gh api repos/o/r/issues --jq '.a | .b' -f $field",
            "gh api repos/o/r/issues --jq '.a | .b' -f \"$(echo title=x)\"",
            "gh api repos/o/r/issues --jq '.a | .b' -f 2>/dev/null title=x",
            "gh api repos/o/r/issues --jq '.a |\n.b' -f $field",
            "gh api 'repos/o/r/issues?a=1&b=2' -f $field",
            "gh api repos/o/r/issues -H 'Content-Type: application/json; charset=utf-8' -f $field",
            "gh api repos/o/r/issues &>/dev/null -f $field",
        ] {
            for shells in shells {
                assert_eq!(gh_outbound_kind(command, shells), Some(ActionKind::Delete), "{command:?} {shells:?}");
            }
        }
    }

    /// A `gh api` write inside another command (a substitution, a nested shell, a script text) is held whatever its arguments
    /// before the flag hold, a quoted separator included, and also when the field, the method or the flag is a variable.
    #[test]
    fn a_nested_gh_api_write_is_held_past_quoted_separators_and_with_variables() {
        let mut wrong = Vec::new();
        let mut expect = |command: &str, kind: Option<ActionKind>| {
            for shells in [&[false][..], &[true], &[true, false]] {
                if gh_outbound_kind(command, shells) != kind {
                    wrong.push(format!("{command:?} {shells:?} is not {kind:?}"));
                }
            }
        };
        let quote = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
        let nestings = |inner: &str| {
            [
                format!("url=$({inner})"),
                format!("echo \"$({inner})\""),
                format!("url=`{inner}`"),
                format!("bash -c \"{}\"", quote(inner)),
                format!("bash -c \"bash -c \\\"{}\\\"\"", quote(&quote(inner))),
                format!("bash -c '{}'", inner.replace('\'', "'\\''")),
                format!("pwsh -Command \"{}\"", inner.replace("\\\"", "\"\"").replace('"', "`\"")),
                format!("$url = $({inner})"),
                format!("echo \"it's\" # don't\necho $({inner})"),
            ]
        };
        for before in [
            "",
            "--jq '.a | .b'",
            "--jq \".a | .b\"",
            "--jq ' .a | .b '",
            "-q' .a | .b'",
            "--jq '.a | \"x; y\" | .b'",
            "--jq \"it's | x\"",
            "--jq $'.a\\' | .b'",
            "-H 'a; b' --jq '.a |\n.b'",
            "-H \"$(echo \"a | b\")\"",
            "-H $(echo a; echo b)",
            "-H \\\" --jq '.a | .b'",
            "-H \"a \\\" | b\"",
            "\"repos/$r/issues?a=1&b=2\"",
        ] {
            for flag in ["-f \"$field\"", "-f $field", "-F \"$field\"", "-if $field", "-f\"title$rest\"", "-X \"$method\"", "--method $method", "--input $file"]
            {
                for command in nestings(&format!("gh api repos/o/r/issues {before} {flag}")) {
                    expect(&command, Some(ActionKind::Delete));
                }
            }
        }
        for command in [
            "x=$(gh api repos/o/r/issues -f`cat field`)",
            "x=$(gh api repos/o/r/issues `echo a; echo b` -f $field)",
            "x=$(gh -f $field api repos/o/r/issues)",
            "x=$(gh api repos/o/r/issues --jq $'.a | \\x27b' -f $field)",
            "$x = $(gh api repos/o/r/issues <# a; b #> -f $field)",
            "f=-f; gh api repos/o/r/issues $f title=x",
            "args=(-f \"$field\"); gh api repos/o/r/issues \"${args[@]}\"",
            "cmd /c gh api repos/o/r/issues -f%field%",
            "cmd /c gh api repos/o/r/issues --jq .a^|.b -f %field%",
            "pwsh -Command '$f=\"title=x\"; gh api repos/o/r/issues --jq ''.a | .b'' -f $f'",
            "bash -c \"gh api repos/o/r/issues -ftitle\\$rest\"",
            "x=$(gh api repos/o/r/issues <&- -f $field)",
            "sh -c 'gh api repos/o/r/issues --jq '\"'\"'.a | \"x; y\" | .b'\"'\"' -f $field'",
            "$x = $(gh api repos/o/r/issues --jq “.a | .b” -f $field)",
        ] {
            expect(command, Some(ActionKind::Delete));
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// Only trailing stages that run a plain reader are not searched for a `gh api` flag: a write that reaches `gh` through a
    /// stage, a `|` that is no pipe or a program named after a reader is held.
    #[test]
    fn a_gh_api_read_piped_to_a_reader_is_free_and_nothing_else_after_a_pipe_is() {
        let shells: [&[bool]; 3] = [&[false], &[true], &[true, false]];
        for command in [
            "gh api repos/o/r/pulls --jq '.[] | .title' | Select-Object -First 5",
            "gh api repos/o/r/pulls --jq '.[] | .title' | tail -f",
            "gh api repos/o/r/pulls --jq '.[] | .title' | cut -d, -f1 | sort -f",
            "gh api 'repos/o/r/compare/a...b' --jq '[.commits[] | {sha: .sha[0:8], msg: (.commit.message | split(\"\\n\")[0])}]' 2>&1 | Select-Object -First 60",
        ] {
            for shells in shells {
                assert_eq!(gh_outbound_kind(command, shells), None, "{command:?} {shells:?}");
            }
        }
        for command in [
            "gh api repos/o/r/issues -f $field | tail -f",
            "gh api repos/o/r/issues --jq '.a | tail' -f $field",
            "gh api repos/o/r/issues --jq .a\\|tail --input body.json",
            "cmd /c gh api repos/o/r/issues --jq .a^|tail --input body.json",
            "gh api repos/o/r/issues --jq .a`|tail --input body.json",
            "gh api repos/o/r/issues --jq .a\\u007ctail --input body.json",
            "gh --% api repos/o/r/issues --jq \\\".a |tail --input body.json",
            "gh api repos/o/r/issues >|tail --input body.json",
            "cat body.json | gh api repos/o/r/issues --input -",
            "echo 'gh api repos/o/r/issues \"$@\"' | sh -s -- --input body.json",
            "echo gh | xargs -I x x api repos/o/r/issues --input body.json",
            "alias g=gh; cat body.json | g api repos/o/r/issues --input -",
            "alias tail='gh api'; cat body.json | tail repos/o/r/issues --input -",
            "alias ta${e}il='gh api'\ncat body.json | tail repos/o/r/issues --input -",
            "gh api (Set-Alias tail gh) | tail api repos/o/r/issues --input body.json",
        ] {
            for shells in shells {
                assert_eq!(gh_outbound_kind(command, shells), Some(ActionKind::Delete), "{command:?} {shells:?}");
            }
        }
    }
}
