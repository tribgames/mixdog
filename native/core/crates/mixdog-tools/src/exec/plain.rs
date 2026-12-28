//! The plain reading of a shell command, for the outbound gate: the `gh` writes of a command whose words are certain without
//! knowing more than its shell. Text that is only an argument (a search term, a commit message, a `--state merged`) is data
//! here. Anything whose reading could be wrong (an escape, a comment, a heredoc, a substitution inside quotes, a program that
//! may run the text it is given) makes the whole command not plain, and the caller's loose scan decides it.

use mixdog_core_api::domain::approval::ActionKind;

use super::gh_effect::effect;
use super::guard::GhApi;
use super::guard::GhCommand;
use super::guard::GhVerb;
use super::guard::LEADING_WORDS;
use super::guard::PIPE_READERS;
use super::guard::command_texts;
use super::guard::gh_write_of;
use super::guard::is_loose_quote;
use super::guard::mentions_gh;
use super::guard::program_name;

/// The `gh` commands that merge, delete, comment on and review nothing and whose later words are all arguments.
const GH_HARMLESS: [(&str, &[&str]); 12] = [
    ("auth", &["status"]),
    ("cache", &["list"]),
    ("gist", &["list", "view"]),
    ("issue", &["create", "list", "status", "view"]),
    ("label", &["list"]),
    ("pr", &["checks", "create", "diff", "list", "status", "view"]),
    ("release", &["list", "view"]),
    ("repo", &["list", "view"]),
    ("run", &["list", "view", "watch"]),
    ("ruleset", &["list", "view"]),
    ("search", &["code", "commits", "issues", "prs", "repos"]),
    ("workflow", &["list", "view"]),
];

/// Programs, besides [`PIPE_READERS`], that print, search or list and run nothing they are given.
const TEXT_PROGRAMS: [&str; 17] = [
    "cat",
    "cd",
    "dir",
    "echo",
    "egrep",
    "fgrep",
    "findstr",
    "get-childitem",
    "get-content",
    "ls",
    "printf",
    "rg",
    "select-string",
    "set-location",
    "sls",
    "write-host",
    "write-output",
];

pub(super) fn is_harmless(group: &str, action: &str) -> bool {
    GH_HARMLESS.iter().any(|(name, actions)| *name == group && actions.contains(&action))
}

#[derive(Default)]
struct Word {
    text: String,
    /// It holds a variable, a splat or a glob, so it may become other words.
    expands: bool,
}

impl Word {
    /// Whether the program receives exactly this one word. Windows PowerShell passes an embedded quote, a trailing backslash
    /// and an empty string on unescaped, where they move the borders of the words around them.
    fn is_literal(&self, powershell: bool) -> bool {
        !self.expands && !(powershell && (self.text.is_empty() || self.text.contains('"') || self.text.ends_with('\\')))
    }
}

/// One program and its arguments, redirections taken out.
#[derive(Default)]
struct Stage {
    words: Vec<Word>,
    /// An opening bracket ended it: what the bracket gives may be further arguments.
    open: bool,
    writes_file: bool,
}

#[derive(Default)]
struct Reader {
    stages: Vec<Stage>,
    stage: Stage,
    word: Option<Word>,
    redirect: bool,
}

impl Reader {
    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_default()
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take() else { return };
        if std::mem::take(&mut self.redirect) {
            self.stage.writes_file |= !["/dev/null", "$null", "nul"].contains(&word.text.to_ascii_lowercase().as_str());
        } else {
            self.stage.words.push(word);
        }
    }

    /// `None` for a redirection without its target.
    fn end_stage(&mut self) -> Option<()> {
        self.end_word();
        if self.redirect {
            return None;
        }
        self.stages.push(std::mem::take(&mut self.stage));
        Some(())
    }
}

/// The stages of `command`, a bracket starting one of its own; `None` where the text is not plain.
fn stages(command: &str, powershell: bool) -> Option<Vec<Stage>> {
    let chars: Vec<char> = command.chars().collect();
    if chars.iter().any(|&c| !c.is_ascii() && (is_loose_quote(c) || c.is_whitespace())) {
        return None;
    }
    let mut reader = Reader::default();
    let mut i = 0;
    while let Some(&ch) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        match ch {
            '\'' | '"' => {
                let starts_word = reader.word.is_none();
                let word = reader.word();
                loop {
                    i += 1;
                    let inner = *chars.get(i)?;
                    let after = chars.get(i + 1).copied();
                    if inner == ch {
                        if !(powershell && after == Some(ch)) {
                            break;
                        }
                        i += 1;
                    } else if ch == '"' {
                        match inner {
                            '`' => return None,
                            '\\' if !powershell => return None,
                            '$' if after == Some('(') => return None,
                            '$' => word.expands = true,
                            _ => {}
                        }
                    }
                    word.text.push(inner);
                }
                // PowerShell starts a new argument right after a string that began one.
                let ends = chars.get(i + 1).is_none_or(|c| c.is_whitespace() || ";&|)},".contains(*c));
                if powershell && starts_word && !ends {
                    return None;
                }
            }
            '\n' | ';' | '|' | ')' | '}' => reader.end_stage()?,
            '\r' if powershell => reader.end_stage()?,
            ' ' | '\t' => reader.end_word(),
            '&' if next != Some('>') => reader.end_stage()?,
            '{' if !powershell
                && reader.word.is_some()
                && ["{owner}", "{repo}", "{branch}"].iter().any(|name| chars[i..].starts_with(&name.chars().collect::<Vec<_>>())) =>
            {
                while chars[i] != '}' {
                    reader.word().text.push(chars[i]);
                    i += 1;
                }
                reader.word().text.push('}');
            }
            '(' | '{' => {
                reader.stage.open = true;
                reader.end_stage()?;
            }
            '<' | '>' => {
                if reader.word.as_ref().is_some_and(|word| word.text.chars().all(|c| c.is_ascii_digit() || c == '*')) {
                    reader.word = None;
                }
                reader.end_word();
                if reader.redirect {
                    return None;
                }
                if ch == '>' && next == Some('>') {
                    i += 1;
                }
                match chars.get(i + 1)? {
                    '&' => {
                        let digits = chars[i + 2..].iter().take_while(|c| c.is_ascii_digit() || **c == '-').count();
                        if digits == 0 {
                            return None;
                        }
                        i += 1 + digits;
                    }
                    '<' | '>' | '(' | '|' | '#' => return None,
                    _ => reader.redirect = true,
                }
            }
            '$' if matches!(next, Some('\'' | '"' | '{')) => return None,
            '\\' if !powershell || next.is_none_or(|c| c.is_whitespace() || ";&|(){}<>".contains(c)) => return None,
            '@' if powershell && matches!(next, Some('\'' | '"')) => return None,
            '`' | '#' | '&' => return None,
            _ if ch.is_whitespace() || ch.is_control() => return None,
            _ => {
                let word = reader.word();
                word.expands |= "$*?[".contains(ch) || (ch == '@' && word.text.is_empty());
                word.text.push(ch);
            }
        }
        i += 1;
    }
    reader.end_stage()?;
    let stages = reader.stages;
    stages.iter().flat_map(|stage| &stage.words).all(|word| word.text != "--%").then_some(stages)
}

/// The words of `stage` from its program on: keywords and an assignment before it are stepped over.
fn program_on(stage: &Stage, powershell: bool) -> &[Word] {
    let mut words = stage.words.as_slice();
    loop {
        words = match words {
            [first, rest @ ..] if LEADING_WORDS.contains(&first.text.to_lowercase().as_str()) => rest,
            [first, rest @ ..] if !powershell && super::scan::is_assignment(&first.text) && !mentions_gh(&first.text) => rest,
            [first, equals, rest @ ..] if first.text.starts_with('$') && equals.text == "=" => rest,
            _ => return words,
        };
    }
}

/// Whether `name` run with `args` only prints, searches or lists, so that a command its arguments spell stays text.
fn only_text(name: &str, args: &[Word]) -> bool {
    let has = |flags: &[&str]| args.iter().any(|arg| flags.iter().any(|flag| arg.text.starts_with(flag)));
    match name {
        "git" => {
            args.first().is_some_and(|arg| ["commit", "diff", "grep", "log", "show", "status"].contains(&arg.text.as_str()))
                && !has(&["-O", "--open-files-in-pager", "--output"])
        }
        "rg" => !has(&["--pre"]),
        "sort" => !has(&["-o", "--output", "--compress-program"]),
        _ => TEXT_PROGRAMS.contains(&name) || PIPE_READERS.contains(&name),
    }
}

/// Whether a flag `args` do not show is not given: no bracket and no moved word border may hide one.
fn shows_every_flag(stage: &Stage, args: &[Word], powershell: bool) -> bool {
    !stage.open && args.iter().all(|word| word.expands || word.is_literal(powershell))
}

/// Whether `args` may become other words: one expands, or a bracket gives more of them.
fn may_grow(stage: &Stage, args: &[Word]) -> bool {
    stage.open || args.iter().any(|word| word.expands)
}

/// Whether a word that expands may carry a flag of a [`GhVerb`] row.
type Carried<'a> = &'a dyn Fn(&GhVerb) -> bool;

/// Whether the text of `stages` around the arguments of the one at `own` spells a flag of `verb` that a variable, a splat or a
/// pipeline may bring there. An option of a git, `gh` or reader stage is that program's own where the verb has a short flag it
/// may share.
fn carries_flag(stages: &[Stage], own: usize, verb: &GhVerb, powershell: bool) -> bool {
    stages.iter().enumerate().any(|(at, stage)| {
        let words = program_on(stage, powershell);
        let before = &stage.words[..stage.words.len() - words.len()];
        let name = words.first().map(|word| program_name(&word.text)).unwrap_or_default();
        let assigned = before.iter().any(|word| word.text.contains('=')) && at != own;
        let own_options = !assigned && verb.has_short_flag() && (name == "git" || name == "gh" || PIPE_READERS.contains(&name.as_str()));
        let words = if at == own { &[] } else { words };
        before.iter().chain(words.iter().filter(|word| !(own_options && word.text.starts_with('-')))).any(|word| verb.is_spelled_in(&word.text))
    })
}

/// The row the `gh` of a stage runs with `args`: the flagged one also where a word that may grow brings its flag. `None` where
/// a flag may be hidden: always for a command that is a write only with it, else where the text spells it.
fn row(stage: &Stage, args: &[Word], command: &GhCommand<'_>, powershell: bool, carried: Carried<'_>) -> Option<Option<&'static GhVerb>> {
    let given: Vec<String> = args.iter().map(|word| word.text.clone()).collect();
    let verb = GhVerb::of(command, &given);
    let Some(flagged) = GhVerb::flagged(command).filter(|flagged| !flagged.applies(&given)) else { return Some(verb) };
    let brought = carried(flagged);
    if brought && may_grow(stage, args) {
        return Some(Some(flagged));
    }
    let spelled = || brought || args.iter().any(|word| flagged.is_spelled_in(&word.text));
    (shows_every_flag(stage, args, powershell) || verb.is_some_and(|verb| verb.applies(&given)) && !spelled()).then_some(verb)
}

/// What the `gh` of a stage does with `args`; `None` where that is not certain.
fn gh_kind(stage: &Stage, words: &[Word], powershell: bool, carried: Carried<'_>) -> Option<Option<ActionKind>> {
    let args = &words[1..];
    let literal = |words: &[Word]| words.iter().all(|word| word.is_literal(powershell));
    let texts = |words: &[Word]| words.iter().map(|word| word.text.clone()).collect::<Vec<_>>();
    let whole = !stage.open && literal(args);
    if whole && gh_write_of(&texts(words)).is_some_and(|(_, help)| help) {
        return Some(None);
    }
    let given = texts(args);
    let command = GhCommand::read(&given);
    if command.words == ["api"] {
        return (command.ends == [1] && whole && GhApi::read(&given[1..]).only_reads()).then_some(None);
    }
    let [group, action, ..] = command.words.as_slice() else { return None };
    if !literal(&args[..command.ends[1]]) {
        return None;
    }
    let Some(verb) = row(stage, args, &command, powershell, carried)? else { return (command.sure && is_harmless(group, action)).then_some(None) };
    let judged = verb.judged?;
    // Without its flag it is no held write.
    Some((verb.applies(&given) || may_grow(stage, args) && carried(verb)).then_some(judged))
}

/// What the `gh` of a stage changes ([`effect`]); `None` where its request or its command is not certain.
fn gh_effect(stage: &Stage, words: &[Word], powershell: bool, carried: Carried<'_>) -> Option<Option<ActionKind>> {
    let literal = |words: &[Word]| words.iter().all(|word| word.is_literal(powershell));
    let given: Vec<String> = words.iter().map(|word| word.text.clone()).collect();
    let command = GhCommand::read(&given[1..]);
    let verb = row(stage, &words[1..], &command, powershell, carried)?;
    if let Some(verb) = verb.filter(|verb| !verb.applies(&given[1..]) && may_grow(stage, words) && carried(verb)) {
        return Some(Some(verb.asks));
    }
    let certain = if command.words == ["api"] { !stage.open && literal(words) } else { command.ends.get(1).is_some_and(|end| literal(&words[..=*end])) };
    certain.then(|| effect(&given))
}

/// What each `gh` of `command` changes when its reading is certain, `None` when it is not.
pub(super) fn plain_effects(command: &str, powershell: bool) -> Option<Vec<ActionKind>> {
    read_plain(command, powershell, |stage, words, carried| gh_effect(stage, words, powershell, carried))
}

/// The `gh` writes of `command` when its reading is certain, `None` when it is not. Text that names `gh` is data only while no
/// program of the command could run it and no file takes it.
pub(super) fn plain_writes(command: &str, powershell: bool) -> Option<Vec<ActionKind>> {
    read_plain(command, powershell, |stage, words, carried| gh_kind(stage, words, powershell, carried))
}

/// What `judge` makes of each `gh` stage of `command`, `None` where the command's reading or one of its stages is not certain.
fn read_plain(command: &str, powershell: bool, judge: impl Fn(&Stage, &[Word], Carried<'_>) -> Option<Option<ActionKind>>) -> Option<Vec<ActionKind>> {
    if command_texts(command).iter().skip(1).any(|text| mentions_gh(text)) {
        return None;
    }
    let (mut kinds, mut named, mut may_run) = (Vec::new(), false, false);
    let stages = stages(command, powershell)?;
    for (at, stage) in stages.iter().enumerate() {
        may_run |= stage.writes_file;
        let words = program_on(stage, powershell);
        let Some((program, args)) = words.split_first() else { continue };
        let name = program_name(&program.text);
        let names_gh = args.iter().any(|word| mentions_gh(&word.text));
        named |= names_gh;
        if name == "gh" {
            kinds.extend(judge(stage, words, &|verb| carries_flag(&stages, at, verb, powershell))?);
        } else if !only_text(&name, args) {
            if names_gh || mentions_gh(&program.text) {
                return None;
            }
            may_run = true;
        }
    }
    (!(named && may_run)).then_some(kinds)
}
