//! The `gh` writes a command states, for the outbound gate of a bot's own attended chat: what each `gh` that is the program of a
//! statement says by its own group, verb and flags. Strings, comments, here-documents and other programs' arguments are data. What
//! a command hides (a variable, a nested shell's text, an alias) is not looked for; `super::guard` does that for rooms and runs.

use mixdog_core_api::domain::approval::ActionKind;

use super::gh_effect::GRAVITY;
use super::gh_effect::request_effect;
use super::guard::GhApi;
use super::guard::GhCommand;
use super::guard::GhVerb;
use super::guard::Heredoc;
use super::guard::after_heredocs;
use super::guard::asks_help;
use super::guard::distinct;
use super::guard::from_program;
use super::guard::gives_flag;
use super::guard::here_string_at;
use super::guard::heredoc_at;
use super::guard::program_name;
use super::guard::split_leading_cd;
use super::scan::peel_wrappers;

/// The statement being read.
#[derive(Default)]
struct Statement {
    words: Vec<String>,
    word: Option<String>,
    /// The next word is the target of this redirection.
    redirects: Option<char>,
    writes_file: bool,
}

impl Statement {
    fn text(&mut self) -> &mut String {
        self.word.get_or_insert_default()
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take() else { return };
        match self.redirects.take() {
            None => self.words.push(word),
            Some(sign) => self.writes_file |= sign == '>' && !["1", "2", "-", "/dev/null", "$null"].contains(&word.as_str()),
        }
    }

    /// Ends the statement; the file it writes stands behind it as a statement of its own, `>`.
    fn end(&mut self, statements: &mut Vec<Vec<String>>) {
        self.end_word();
        let Self { words, writes_file, .. } = std::mem::take(self);
        statements.push(words);
        statements.extend(writes_file.then(|| vec![">".to_owned()]));
    }
}

/// Reads a command into its statements, those of its groups and substitutions included; a group stands as `()` in the words
/// around it, or as written where it holds no blank (`{owner}`).
struct Reader {
    chars: Vec<char>,
    at: usize,
    powershell: bool,
    statements: Vec<Vec<String>>,
}

impl Reader {
    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.at).copied();
        self.at += usize::from(ch.is_some());
        ch
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Steps behind the next `end`.
    fn skip_to(&mut self, end: &[char]) {
        self.at = self.chars[self.at..].windows(end.len()).position(|window| window == end).map_or(self.chars.len(), |found| self.at + found + end.len());
    }

    /// The text of the string behind its opening `quote`; `ansi`: a `$'…'`, where a backslash escapes.
    fn string(&mut self, quote: char, ansi: bool) -> String {
        let mut text = String::new();
        while let Some(ch) = self.next() {
            let after = self.peek();
            let expands = quote == '"';
            let escapes = if self.powershell { ch == '`' && expands } else { ch == '\\' && (ansi || expands && after.is_some_and(|c| "\\\"$`\n".contains(c))) };
            if escapes {
                text.extend(self.next().filter(|c| *c != '\n'));
            } else if ch == quote {
                if !(self.powershell && after == Some(quote)) {
                    break;
                }
                text.extend(self.next());
            } else if expands && (ch == '`' || ch == '$' && after == Some('(')) {
                self.at += usize::from(ch == '$');
                self.read(Some(if ch == '`' { '`' } else { ')' }), false);
                text.push_str("$()");
            } else {
                text.push(ch);
            }
        }
        text
    }

    /// Reads statements up to the bracket that closes them; in `arithmetic` a `<<` shifts.
    fn read(&mut self, close: Option<char>, arithmetic: bool) {
        let powershell = self.powershell;
        let mut statement = Statement::default();
        let mut heredocs = Vec::<Heredoc>::new();
        while let Some(ch) = self.next() {
            let start = self.at - 1;
            let before = start.checked_sub(1).map(|at| self.chars[at]);
            match ch {
                '`' | '\\' if (ch == '`') == powershell => match self.next() {
                    Some('\n') | None => {}
                    Some(escaped) => statement.text().push(escaped),
                },
                '\'' | '"' => {
                    let text = self.string(ch, !powershell && ch == '\'' && before == Some('$'));
                    statement.text().push_str(&text);
                }
                '@' if powershell && statement.word.is_none() && here_string_at(&self.chars, start).is_some() => {
                    let (_, from, end) = here_string_at(&self.chars, start).unwrap_or_default();
                    let to = end.unwrap_or(self.chars.len());
                    statement.text().extend(&self.chars[from..to]);
                    self.at = end.map_or(to, |end| end + 2);
                }
                _ if Some(ch) == close => break,
                '(' | '{' | '`' => {
                    if ch == '{' && before == Some('$') {
                        self.skip_to(&['}']);
                    } else {
                        let closes = match ch {
                            '(' => ')',
                            '{' => '}',
                            ch => ch,
                        };
                        self.read(Some(closes), !powershell && ch == '(' && before == Some('('));
                    }
                    let group: String = self.chars[start..self.at].iter().collect();
                    statement.text().push_str(if group.contains(char::is_whitespace) { "()" } else { &group });
                }
                // `2>&1`, `&>file`, `>|file`: the redirection goes on.
                '&' | '|' if matches!(before, Some('>' | '<')) || ch == '&' && self.peek() == Some('>') => {}
                '\n' | ';' | '&' | '|' | ')' | '}' => {
                    statement.end(&mut self.statements);
                    if ch == '\n' {
                        self.at = after_heredocs(&self.chars, self.at, &mut heredocs).min(self.chars.len());
                    }
                }
                '<' if powershell && self.peek() == Some('#') => self.skip_to(&['#', '>']),
                '<' | '>' => {
                    if statement.word.as_ref().is_some_and(|word| word.chars().all(|c| c.is_ascii_digit() || c == '*')) {
                        statement.word = None;
                    }
                    statement.end_word();
                    if !powershell && ch == '<' && !arithmetic && self.chars[self.at..].starts_with(&['<', '<']) {
                        self.at += 2;
                    } else if !powershell && ch == '<' && !arithmetic && self.peek() == Some('<') {
                        let (heredoc, end) = heredoc_at(&self.chars, start);
                        heredocs.push(heredoc);
                        self.at = end.min(self.chars.len());
                        continue;
                    }
                    statement.redirects = Some(ch);
                }
                '#' if statement.word.is_none() => {
                    self.at = (self.at..self.chars.len()).find(|&at| self.chars[at] == '\n').unwrap_or(self.chars.len());
                }
                // `$x=gh …` assigns what the program behind the sign gives.
                '=' if powershell && statement.words.is_empty() && statement.word.as_ref().is_some_and(|word| word.starts_with('$')) => {
                    statement.end_word();
                    statement.words.push("=".to_owned());
                }
                _ if ch.is_whitespace() => statement.end_word(),
                _ => statement.text().push(ch),
            }
        }
        statement.end(&mut self.statements);
    }
}

/// The statements of `command`, in the order they end.
fn statements(command: &str, powershell: bool) -> Vec<Vec<String>> {
    // PowerShell reads the typographic quotes as the plain ones.
    let plain = |c: char| match c {
        '\u{2018}'..='\u{201B}' if powershell => '\'',
        '\u{201C}'..='\u{201E}' if powershell => '"',
        c => c,
    };
    let chars = command.replace("\r\n", "\n").chars().map(plain).collect();
    let mut reader = Reader { chars, at: 0, powershell, statements: Vec::new() };
    reader.read(None, false);
    reader.statements.retain(|words| !words.is_empty());
    reader.statements
}

/// The arguments of the `gh` that is the program of `statement`, or that its `xargs` runs.
fn gh_args(statement: &[String]) -> Option<Vec<String>> {
    let words = from_program(statement.to_vec())?;
    let (program, args) = peel_wrappers(&words).split_first()?;
    let is_gh = |word: &String| program_name(word) == "gh";
    if is_gh(program) {
        return Some(args.to_vec());
    }
    let at = args.iter().position(is_gh).filter(|_| program_name(program) == "xargs")?;
    let is_flag = |at: usize| args[at].starts_with('-');
    (0..at).all(|before| is_flag(before) || before > 0 && is_flag(before - 1)).then(|| args[at + 1..].to_vec())
}

/// Whether the command names a GraphQL mutation, wherever it stands.
fn names_mutation(command: &str) -> bool {
    command.match_indices("mutation").any(|(at, word)| !command[at + word.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// Whether a GraphQL query from `source` (`@file`, `$q`, `$(…)`) comes from what the command does not show: it shows a
/// here-document, the file one of them writes, and the text it assigns to a variable.
fn hides_query(source: &str, command: &str, statements: &[Vec<String>]) -> bool {
    let file = source.strip_prefix('@').filter(|file| *file != "-").unwrap_or_default();
    let shows_document = ["<<", "@'", "@\""].iter().any(|sign| command.contains(sign)) && command.matches(file).count() != 1;
    let name = source.trim_matches(['$', '{', '}']);
    let assigns =
        |words: &Vec<String>| words.concat().trim_start_matches('$').strip_prefix(name).is_some_and(|rest| rest.starts_with('=') && rest.contains('{'));
    source.starts_with(['@', '$', '(']) && !shows_document && !statements.iter().any(assigns)
}

/// The text a new issue or pull request, or a close with a comment, sends; one made in the browser (`--web`) sends nothing.
fn sent_text(command: &GhCommand<'_>, args: &[String]) -> Option<ActionKind> {
    let gives = |long: &str, short: &str| args.iter().any(|arg| gives_flag(arg, long) || arg == short);
    match command.words.as_slice() {
        ["issue" | "pr", "create" | "new", ..] => (!gives("--web", "-w")).then_some(ActionKind::Publish),
        ["issue" | "pr", "close", ..] => args.iter().any(|arg| arg.starts_with("-c") || gives_flag(arg, "--comment")).then_some(ActionKind::Comment),
        _ => None,
    }
}

/// What a `gh` with `args` states it changes; `None` for a read, a help page, a setting the gate never held and what cannot be read.
fn stated(args: &[String], command_text: &str, statements: &[Vec<String>]) -> Option<ActionKind> {
    if asks_help(args) {
        return None;
    }
    let command = GhCommand::read(args);
    if command.words == ["api"] {
        let api = GhApi::read(&args[command.ends[0]..]);
        return api.states_write(names_mutation(command_text), |source| hides_query(source, command_text, statements)).then(|| request_effect(&api));
    }
    let Some(verb) = GhVerb::of(&command, args).filter(|verb| verb.applies(args)) else { return sent_text(&command, args) };
    (verb.judged.is_some() || verb.asks.rememberable()).then_some(verb.asks)
}

fn effects(command: &str, shells: &[bool]) -> Vec<ActionKind> {
    let read = |&powershell: &bool| {
        let statements = statements(command, powershell);
        statements.iter().filter_map(|words| stated(&gh_args(words)?, command, &statements)).collect::<Vec<_>>()
    };
    shells.iter().flat_map(read).collect()
}

/// The kinds the gate judges `command` by, each once: a text that goes out as itself, any other write as a deletion, which
/// comes first.
pub(crate) fn stated_kinds(command: &str, shells: &[bool]) -> Vec<ActionKind> {
    distinct(effects(command, shells).into_iter().map(|kind| if kind.rememberable() { kind } else { ActionKind::Delete }))
}

/// What the card asks about `command`: the gravest of what it states.
pub(crate) fn stated_question(command: &str, shells: &[bool]) -> Option<ActionKind> {
    let effects = effects(command, shells);
    GRAVITY.into_iter().find(|kind| effects.contains(kind))
}

/// The files whose text the `gh` writes of `command` send, as it names them, and the folder a leading `cd` moves to. Only `gh`
/// may run before them, and none that writes a file, as the folder or the file could change first; empty where a path is not
/// literal.
pub(crate) fn body_files(command: &str, shells: &[bool]) -> (Option<String>, Vec<String>) {
    const FLAGS: [&str; 3] = ["--body-file", "--notes-file", "-F"];
    let powershell = shells.last().is_some_and(|powershell| *powershell);
    let (folder, rest) = split_leading_cd(command, powershell).map_or((None, command.to_owned()), |(folder, rest)| (Some(folder), rest));
    let statements = statements(&rest, powershell);
    let mut files = Vec::new();
    for args in statements.iter().map_while(|words| gh_args(words)) {
        if stated(&args, &rest, &statements).is_none() || GhCommand::read(&args).words == ["api"] {
            continue;
        }
        for (at, arg) in args.iter().enumerate() {
            let Some(given) = FLAGS.iter().find_map(|flag| arg.strip_prefix(flag)) else { continue };
            // `--title "-Fix"`: right behind a flag it may be that flag's value.
            if arg.starts_with("-F") && !given.is_empty() && at > 0 && args[at - 1].starts_with('-') && !args[at - 1].contains('=') {
                continue;
            }
            let file = if given.is_empty() { args.get(at + 1).cloned().unwrap_or_default() } else { given.trim_start_matches('=').to_owned() };
            if file.is_empty() || file == "-" || file.contains(['$', '(', '`']) {
                return (None, Vec::new());
            }
            files.push(file);
        }
    }
    (folder, files)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SH: &[bool] = &[false];
    const PS: &[bool] = &[true];
    const BOTH: &[bool] = &[true, false];

    /// Regression: "comment" and "merge" in a script, a filter or a comment beside a `gh` read made a write of it.
    #[test]
    fn only_what_a_gh_says_itself_is_a_write() {
        use ActionKind::{Comment, Delete, Merge, Publish, RemoteWrite, Review, Setting};
        let script = "const data = await fetch('https://hn.algolia.com/api/v1/search?tags=comment&n=5'); // it's\nconsole.log(`${data} merge`);\ngh pr merge 7";
        let read = "gh api \"repos/o/r/releases?per_page=3\" --jq '.[] | {tag: .tag_name, merge: [.assets[] | {name}]}'";
        let mut wrong = Vec::new();
        let mut expect = |command: &str, shells: &[bool], asks: Option<ActionKind>| {
            let got = (stated_kinds(command, shells), stated_question(command, shells));
            let judged = asks.map(|kind| if kind.rememberable() { kind } else { Delete });
            if got != (judged.into_iter().collect(), asks) {
                wrong.push(format!("{command:?} {shells:?}: {got:?}, not {asks:?}"));
            }
        };
        for (command, shells) in [
            (format!("@'\n{script}\n'@ | node -\n{read} 2>$null"), PS),
            (format!("node - <<'EOF'\n{script}\nEOF\n{read} 2>/dev/null"), SH),
            (format!("x=$(node - <<-EOF\n{script}\n\tEOF\n); {read}"), SH),
            ("foreach ($id in 1,2) { gh api \"repos/o/r/jobs/$id/logs\" | Select-String 'merge' -Context 0,6 }".into(), PS),
            ("gh api \"repos/o/r/jobs/$id/logs\" | Select-String 'merge' -Context 0,6".into(), BOTH),
            ("gh pr view 7 # merge later".into(), BOTH),
            ("gh pr view 7 <# gh pr merge 7 #>".into(), PS),
            ("gh pr list --search 'merge' | grep -f delete; git branch -D x; curl -X DELETE $u".into(), BOTH),
            ("gh api -X GET search/issues -f q=merge; gh api graphql -f query='query { x }'".into(), BOTH),
            ("$q = '{ user { name } }'; gh api graphql -f query=$q".into(), PS),
            ("q=$(cat <<'EOF'\nquery { x }\nEOF\n); gh api graphql -f query=\"$q\"".into(), SH),
            ("cat > q.graphql <<'EOF'\nquery { x }\nEOF\ngh api graphql -F query=@q.graphql".into(), SH),
            ("gh api graphql --input - <<'EOF'\n{\"query\":\"{ x }\"}\nEOF".into(), SH),
            ("gh api graphql -f query='{ __schema { mutationType { name } } }'".into(), BOTH),
            ("gh api https://api.github.com/graphql -f query='query { x }'; gh api 'graphql?x=1' -f query='{ x }'".into(), BOTH),
            ("gh pr list | xargs -n 1 echo gh pr merge; xargs -I{} gh pr view {}".into(), BOTH),
            (format!("node - <<'EOF'\r\n{script}\r\nEOF\r\n{read}"), SH),
            ("echo 'gh pr merge 7'; git commit -m \"gh pr merge 7; gh pr comment 7\"".into(), BOTH),
            ("gh pr merge 7 --help; command -v gh".into(), BOTH),
            ("gh pr close 7; gh issue close 7 -r completed; gh repo edit --visibility public".into(), BOTH),
            ("gh pr create --fill --web; gh issue create -t x -w".into(), BOTH),
            ("echo $((1<<2)); gh pr view 7".into(), SH),
            ("bash -c 'gh pr merge 7'; eval \"gh pr merge 7\"; g=gh; $g pr merge 7".into(), SH),
        ] {
            expect(&command, shells, None);
        }
        for (command, shells, kind) in [
            ("gh pr comment 7 --body \"$text\"", BOTH, Comment),
            ("gh pr comment 7 --body-file - <<'EOF'\nplease merge; it's\nEOF", SH, Comment),
            ("@'\nplease merge; it's\n'@ | gh pr comment 7 --body-file -", PS, Comment),
            ("gh pr comment 7 -b \"$(cat <<'EOF'\nit's \"done\"; gh pr merge 7\nEOF\n)\"", SH, Comment),
            ("git commit -m \"$(cat <<'EOF'\nit's \"done\" (now\nEOF\n)\" && gh pr merge 7", SH, Merge),
            ("gh pr review 7 --approve", BOTH, Review),
            ("gh release create v1 --notes 'merge fixes'", BOTH, Publish),
            ("gh issue create -t x -b 'delete it'", BOTH, Publish),
            ("gh -R o/r pr create --fill --web=false", BOTH, Publish),
            ("gh pr new --title x --body-file a.md", BOTH, Publish),
            ("gh issue close 7 -c 'please merge'", BOTH, Comment),
            ("gh pr close 7 --comment=\"$text\"", BOTH, Comment),
            ("gh pr close 7 -c done -d", BOTH, Delete),
            ("npm test && gh pr merge 7", BOTH, Merge),
            ("npm test 2>&1 | tail -5 && gh pr merge 7", BOTH, Merge),
            ("npm test &> out.txt; gh pr merge 7", SH, Merge),
            ("for n in 1 2; do gh pr merge $n; done", SH, Merge),
            ("foreach ($n in 1,2) { gh pr merge $n }", PS, Merge),
            ("gh pr list --json number | ConvertFrom-Json | ForEach-Object { gh pr merge $_.number }", PS, Merge),
            ("$x = gh pr merge 7", PS, Merge),
            ("$x=gh pr merge 7", PS, Merge),
            ("x=$(gh pr merge 7)", SH, Merge),
            ("x=`gh pr merge 7`", SH, Merge),
            ("echo \"done: $(gh pr merge 7)\"", BOTH, Merge),
            ("if ! gh pr merge 7; then echo $'it\\'s'; fi", SH, Merge),
            ("& 'C:\\Program Files\\GitHub CLI\\gh.exe' pr merge 7", PS, Merge),
            ("GH_TOKEN=x timeout 30 gh pr merge 7", SH, Merge),
            ("gh pr `\n  merge 7", PS, Merge),
            ("gh pr \\\n  merge 7", SH, Merge),
            ("gh --repo o/r pr merge 7 $flags; gh pr $verb 7", BOTH, Merge),
            ("Write-Output “it's”; gh pr merge 7", PS, Merge),
            ("gh api -X DELETE \"repos/o/r/releases/$id\"", BOTH, Delete),
            ("gh api repos/o/r$(id) -X DELETE", BOTH, Delete),
            ("gh pr close 7 -d", BOTH, Delete),
            ("gh api graphql -f query='mutation { closeIssue }'", BOTH, RemoteWrite),
            ("$q = @'\nmutation { closeIssue }\n'@; gh api graphql -f query=$q", PS, RemoteWrite),
            ("q='mutation { closeIssue }'; gh api graphql -f query=\"${q}\"", SH, RemoteWrite),
            ("q=$(cat <<'EOF'\nmutation($id: ID!) { x }\nEOF\n); gh api graphql -f query=\"$q\"", SH, RemoteWrite),
            ("gh api graphql -f query=\"$(cat <<'EOF'\nmutation { x }\nEOF\n)\"", SH, RemoteWrite),
            ("gh api graphql --input - <<'EOF'\n{\"query\":\"\\nmutation { x }\"}\nEOF", SH, RemoteWrite),
            ("gh api graphql --input body.json", BOTH, RemoteWrite),
            ("cat body.json | gh api graphql --input -", BOTH, RemoteWrite),
            ("gh api graphql -F query=@m.graphql", BOTH, RemoteWrite),
            ("cat > notes <<'EOF'\nx\nEOF\ngh api graphql -F query=@m.graphql", SH, RemoteWrite),
            ("gh api graphql -f query=\"$(cat m.graphql)\"", BOTH, RemoteWrite),
            ("$q = Get-Content m.graphql -Raw; gh api graphql -f query=$q", PS, RemoteWrite),
            ("gh api https://api.github.com/graphql -f query='mutation { x }'", BOTH, RemoteWrite),
            ("gh pr list --json number --jq '.[].number' | xargs -n 1 -I {} gh pr merge {}", BOTH, Merge),
            ("gh release list | xargs -I{} gh release delete {} --yes", BOTH, Delete),
            ("cat <<'EOF' > x\r\nit's\r\nEOF\r\ngh pr \\\r\n  merge 7\r\n", SH, Merge),
            ("@'\r\nit's\r\n'@ | node -\r\ngh pr merge 7\r\n", PS, Merge),
            ("gh api repos/{owner}/{repo}/issues/3/comments -f body=hi", SH, Comment),
            ("gh api -X PATCH repos/o/r -F has_wiki=false", BOTH, Setting),
        ] {
            expect(command, shells, Some(kind));
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
        assert_eq!(stated_kinds("gh pr comment 7 -b hi; gh pr review 7 --approve; gh pr merge 7", BOTH), [Delete, Comment, Review]);
    }

    #[test]
    fn a_body_file_is_named_by_a_literal_path_only_gh_stands_before() {
        for (command, folder, files) in [
            ("gh pr comment 7 --body-file 'my notes.md'", None, vec!["my notes.md"]),
            ("cd sub && gh pr view 7; gh release create v1 --notes-file=n.md", Some("sub"), vec!["n.md"]),
            ("gh issue comment 7 -F a.md 2>&1 && gh pr review 7 -c -F b.md > out.txt", None, vec!["a.md", "b.md"]),
            ("gh pr view 7 --json body > a.md; gh pr comment 7 -F a.md", None, vec![]),
            ("gh pr diff 7 >> a.md && gh pr comment 7 -F a.md", None, vec![]),
            ("gh pr view 7 2>/dev/null; gh pr comment 7 -F a.md", None, vec!["a.md"]),
            ("gh pr create --title \"-Fix\" --body x", None, vec![]),
            ("gh pr create --title \"-Fix\" --body-file a.md", None, vec!["a.md"]),
            ("gh pr comment 7 -F $f", None, vec![]),
            ("gh pr comment 7 -F -", None, vec![]),
            ("echo new > a.md; gh pr comment 7 -F a.md", None, vec![]),
            ("gh api repos/o/r/issues/3/comments -F body=hi", None, vec![]),
            ("gh pr create -t x -F a.md", None, vec!["a.md"]),
            ("gh issue create -t x --body-file=a.md", None, vec!["a.md"]),
            ("gh pr create --web -F a.md", None, vec![]),
            ("gh pr create --fill --body-file=a.md", None, vec!["a.md"]),
        ] {
            let (at, named) = body_files(command, BOTH);
            assert_eq!((at.as_deref(), named), (folder, files.into_iter().map(str::to_owned).collect()), "{command}");
        }
    }
}
