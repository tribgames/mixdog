//! What lies beside TEMP in the folder of a finished sub-agent: it goes once neither the agent nor anything in the entry was used
//! or changed for a day. Until the record goes with the whole folder, these stay: the files and folders the answers of the agent
//! or of a conversation above it name by a path, absolute or relative to the folder, and documents with the files
//! they show. Where an answer or an entry cannot be read, all it could have kept stays. The folder of any other session is never
//! looked at here.

use std::collections::HashSet;
use std::collections::VecDeque;

use super::*;

const IDLE: Duration = Duration::from_secs(24 * 60 * 60);
/// What one minute works on it, and the longest a lane job deletes in one go: there may be tens of gigabytes.
const A_MINUTES_WORK: Duration = Duration::from_secs(20);
const DELETE_STEP: Duration = Duration::from_secs(1);
/// What was said before the oldest agent there still is was made names nothing of it: seven days, and one for the clock.
const ABOVE_SINCE: Duration = Duration::from_secs(8 * 24 * 60 * 60);
/// The entries one lane job takes out: no session whose lock it shares can be opened meanwhile.
const TAKE_STEP: usize = 16;
/// How much of a document is read for the files it shows.
const DOCUMENT_READ: u64 = 4 * 1024 * 1024;

const PAGES: [&str; 5] = ["md", "markdown", "html", "htm", "xhtml"];
const DOCUMENTS: [&str; 25] = [
    "pdf", "doc", "docx", "docm", "dot", "dotx", "rtf", "odt", "xls", "xlsx", "xlsm", "xltx", "ods", "ppt", "pptx", "pptm", "potx", "ppsx", "odp", "hwp",
    "hwpx", "pages", "numbers", "key", "epub",
];

/// The sessions still to be looked at, and those of which only what stays is left, with when the agent last worked.
#[derive(Default)]
pub(super) struct Aside {
    due: Mutex<VecDeque<String>>,
    settled: Mutex<HashMap<String, SystemTime>>,
    /// What the agents and the conversations above them said, as far as it was read: many agents have the same one above them.
    above: Mutex<HashMap<String, Above>>,
    /// Those that may not be judged yet, and when each is looked at again.
    later: Mutex<HashMap<String, tokio::time::Instant>>,
    /// The folder a minute did not suffice for.
    begun: Mutex<Option<Begun>>,
    /// Until when nothing is done, where one step took longer than a minute's work may.
    rests: Mutex<Option<tokio::time::Instant>>,
}

/// A folder that is being cleared.
struct Begun {
    id: String,
    /// When its agent last worked.
    worked: SystemTime,
    plan: Arc<Plan>,
    steps: VecDeque<(PathBuf, Vec<OsString>)>,
    /// How many texts of each conversation above `plan` knows.
    known: HashMap<HeardOf, usize>,
    /// Something is left that may go another time.
    remains: bool,
}

/// A conversation, its log and the record its texts begin at.
type HeardOf = (String, String, u64);

/// What a conversation said from the record `from` on to before `said.next`.
struct Above {
    from: u64,
    said: Said,
}

struct Node {
    name: OsString,
    /// Its path from the scratch folder, as it is compared: in lower case, with `/`.
    path: String,
    parent: Option<usize>,
    folder: bool,
    /// A file itself, no link or device: only this is ever opened.
    file: bool,
    stays: bool,
}

/// What of a folder goes, by the folder it lies in.
pub(super) struct Plan {
    pub going: Vec<(PathBuf, Vec<OsString>)>,
    tree: Tree,
    /// The scratch folder's name, as it is compared.
    folder: String,
    /// Everything left stays for as long as the agent does not work again.
    pub settled: bool,
}

impl Plan {
    /// Whether `answers`, given since, name anything that goes.
    fn is_overtaken(&self, answers: &[Arc<str>], stop: &CancellationToken) -> bool {
        self.tree.named(&self.folder, answers, stop).into_iter().any(|at| at.is_none_or(|at| !self.tree.nodes[at].stays))
    }
}

/// When `path` was last used or changed, `None` when it cannot be told: a file's last reading counts where the file system notes it.
fn last_used(lane: &InLane<MaintenanceIo>, path: &Path, meta: &std::fs::Metadata) -> Option<SystemTime> {
    let changed = arrived_at(lane, path, meta)?;
    Some(if meta.is_file() { meta.accessed().map_or(changed, |read| read.max(changed)) } else { changed })
}

/// Adds the entry `name` of `real` and all below it to `nodes`: as one node that stays where something in it was used or changed
/// within the day or cannot be read.
fn walk(lane: &InLane<MaintenanceIo>, real: &Path, name: &OsString, now: SystemTime, stop: &CancellationToken, nodes: &mut Vec<Node>) {
    let first = nodes.len();
    let node = |name: OsString, parent: Option<usize>, above: &str, meta: Option<&std::fs::Metadata>| {
        let own = name.to_string_lossy().to_lowercase();
        let path = if above.is_empty() { own } else { format!("{above}/{own}") };
        let (folder, file) = (meta.is_some_and(std::fs::Metadata::is_dir), meta.is_some_and(std::fs::Metadata::is_file));
        Node { name, path, parent, folder, file, stays: false }
    };
    let mut look = || -> Option<()> {
        let top = real.join(name);
        let meta = mixdog_fsio::symlink_metadata(lane, &top).ok()?;
        nodes.push(node(name.clone(), None, "", Some(&meta)));
        let mut unread = vec![(top, meta, first)];
        while let Some((path, meta, at)) = unread.pop() {
            mixdog_rt::job_progress();
            if stop.is_cancelled() {
                return None;
            }
            let used = last_used(lane, &path, &meta)?;
            if now.duration_since(used).unwrap_or_default() < IDLE {
                return None;
            }
            if !meta.is_dir() {
                continue;
            }
            for entry in mixdog_fsio::read_dir(lane, &path).ok()? {
                let path = entry.ok()?.path();
                let meta = mixdog_fsio::symlink_metadata(lane, &path).ok()?;
                let below = node(path.file_name().unwrap_or_default().to_owned(), Some(at), &nodes[at].path, Some(&meta));
                nodes.push(below);
                unread.push((path, meta, nodes.len() - 1));
            }
        }
        Some(())
    };
    if look().is_none() {
        nodes.truncate(first);
        nodes.push(Node { stays: true, ..node(name.clone(), None, "", None) });
    }
}

/// `word` with its percent-encoded bytes decoded.
fn decoded(word: &str) -> String {
    let (mut bytes, mut rest) = (Vec::with_capacity(word.len()), word.as_bytes());
    while let [first, after @ ..] = rest {
        let digit = |at: usize| after.get(at).and_then(|digit| char::from(*digit).to_digit(16)).and_then(|digit| u8::try_from(digit).ok());
        let (byte, next) = match (*first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => (high << 4 | low, &after[2..]),
            (byte, ..) => (byte, after),
        };
        bytes.push(byte);
        rest = next;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `text` as paths are compared: in lower case, every separator, doubled ones too, as one `/`; what is percent-encoded follows
/// decoded.
fn comparable(text: &str) -> String {
    let mut text = text.to_owned();
    if text.contains('%') {
        let words: Vec<String> = text.split_whitespace().filter(|word| word.contains('%')).map(decoded).collect();
        text = format!("{text}\n{}", words.join("\n"));
    }
    let mut plain = String::with_capacity(text.len());
    for letter in text.to_lowercase().chars() {
        let letter = if letter == '\\' { '/' } else { letter };
        if letter != '/' || !plain.ends_with('/') {
            plain.push(letter);
        }
    }
    plain
}

/// Whether a name may go on with `letter`. Only of ASCII: a word of another language may follow a name without a space.
fn goes_on(letter: Option<char>) -> bool {
    letter.is_some_and(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-'))
}

/// Whether the name `rest` was cut after ends there.
fn ends(rest: &str) -> bool {
    let mut letters = rest.chars();
    match letters.next() {
        Some('.') => !letters.next().is_some_and(|letter| letter.is_ascii_alphanumeric()),
        next => !goes_on(next),
    }
}

struct Tree {
    nodes: Vec<Node>,
    /// The entries of each folder; those of the scratch folder itself under `None`.
    below: HashMap<Option<usize>, Vec<usize>>,
}

impl Tree {
    fn new(nodes: Vec<Node>) -> Self {
        let mut below: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for (at, node) in nodes.iter().enumerate() {
            below.entry(node.parent).or_default().push(at);
        }
        Self { nodes, below }
    }

    fn entries(&self, of: Option<usize>) -> &[usize] {
        self.below.get(&of).map_or(&[], Vec::as_slice)
    }

    fn own_name(&self, at: usize) -> &str {
        self.nodes[at].path.rsplit('/').next().unwrap_or_default()
    }

    /// What the path that goes on with `rest` from `at` names; the outer `None`: something that is not there.
    fn follow(&self, mut at: Option<usize>, mut rest: &str) -> Option<Option<usize>> {
        loop {
            let Some(below) = rest.strip_prefix('/') else { return Some(at) };
            let named = |entry: &&usize| below.strip_prefix(self.own_name(**entry)).is_some_and(ends);
            if let Some(entry) = self.entries(at).iter().filter(named).max_by_key(|entry| self.own_name(**entry).len()) {
                rest = &below[self.own_name(*entry).len()..];
                at = Some(*entry);
                continue;
            }
            // Nothing after the separator, or a pattern: the folder is what is named.
            let word = below.split(|letter: char| letter.is_whitespace() || matches!(letter, '`' | '"' | '\'')).next().unwrap_or_default();
            let named =
                !word.trim_start_matches('.').starts_with(|letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-' | '@' | '~' | '+' | '#'));
            // A percent-encoded path is followed decoded; any other `%` is a variable.
            let variable = word.contains('%') && decoded(word) == word;
            let pattern = variable || word.contains(['*', '?', '{', '[', '<', '$', '…']) || word.contains("...");
            return (named || pattern).then_some(at);
        }
    }

    /// What `text` ([`comparable`]) names of the entries of `base`, by a path relative to it.
    fn relative(&self, base: Option<usize>, text: &str, found: &mut HashSet<Option<usize>>) {
        for entry in self.entries(base) {
            let name = self.own_name(*entry);
            for (at, _) in text.match_indices(name) {
                let (before, rest) = (&text[..at], &text[at + name.len()..]);
                let before = before.strip_suffix("./").unwrap_or(before);
                let begins = !before.chars().next_back().is_some_and(|letter| goes_on(Some(letter)) || matches!(letter, '.' | '/' | '~'));
                if !begins || !ends(rest) {
                    continue;
                }
                // The name of a folder alone is a word like any other.
                if self.nodes[*entry].folder && !rest.starts_with('/') && !(before.ends_with('`') && rest.starts_with('`')) {
                    continue;
                }
                found.extend(self.follow(Some(*entry), rest));
            }
        }
    }

    /// All that `answers` name of the scratch folder called `folder`; `None` in it is the folder itself.
    fn named(&self, folder: &str, answers: &[Arc<str>], stop: &CancellationToken) -> HashSet<Option<usize>> {
        let mut found = HashSet::new();
        for text in answers.iter().take_while(|_| !stop.is_cancelled()).map(|text| comparable(text)) {
            mixdog_rt::job_progress();
            for (at, _) in text.match_indices(folder) {
                found.extend(self.follow(None, &text[at + folder.len()..]));
            }
            let var = mixdog_tools::exec::SCRATCH_VAR.to_lowercase();
            for (at, _) in text.match_indices(&var) {
                found.extend(self.follow(None, text[at + var.len()..].trim_start_matches(['}', '%', '"', ')'])));
            }
            // A file said to lie beside one that is named by its whole path.
            let beside: HashSet<usize> = found.iter().filter_map(|at| self.nodes[(*at)?].parent).collect();
            self.relative(None, &text, &mut found);
            for base in beside {
                self.relative(Some(base), &text, &mut found);
            }
        }
        found
    }

    fn extension(&self, at: usize) -> Option<&str> {
        self.own_name(at).rsplit_once('.').map(|(_, extension)| extension)
    }

    /// The files the page `text` at `page` shows or links, by paths relative to it.
    fn shown(&self, page: usize, text: &str, files: &HashMap<&str, usize>, names: &HashSet<&str>) -> Vec<usize> {
        let text = comparable(text);
        let quoted = text.split(['"', '\'', '`']);
        let words = text.split(|letter: char| letter.is_whitespace() || matches!(letter, '"' | '\'' | '`' | '(' | ')' | '<' | '>' | '=' | ',' | ';'));
        let base = self.nodes[page].path.rsplit_once('/').map_or("", |(base, _)| base);
        let place = |word: &str| -> Option<usize> {
            let word = word.split(['?', '#']).next()?;
            if word.starts_with('/') || !names.contains(word.rsplit('/').next()?) {
                return None;
            }
            let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
            for part in word.split('/') {
                match part {
                    "." | "" => {}
                    ".." => drop(parts.pop()?),
                    part => parts.push(part),
                }
            }
            files.get(parts.join("/").as_str()).copied()
        };
        quoted.chain(words).filter_map(place).collect()
    }

    /// Marks `at` and all below it.
    fn keep(&mut self, at: usize) {
        let mut due = vec![at];
        while let Some(at) = due.pop() {
            self.nodes[at].stays = true;
            due.extend_from_slice(self.entries(Some(at)));
        }
    }

    fn path_of(&self, at: usize) -> PathBuf {
        let mut names = Vec::new();
        let mut next = Some(at);
        while let Some(at) = next {
            names.push(&self.nodes[at].name);
            next = self.nodes[at].parent;
        }
        names.into_iter().rev().collect()
    }
}

/// The names in the scratch folder `folder` that are not its TEMP's; `None` when they cannot be read.
pub(super) fn names_beside(lane: &InLane<MaintenanceIo>, folder: &Path) -> Option<(Vec<OsString>, Vec<OsString>)> {
    let all = chosen::names_in(lane, folder)?;
    let temp = CommandTemp::of(lane, folder);
    let own: Vec<OsString> = temp.iter().flat_map(|temp| [temp.dir(), temp.taken_out()]).filter_map(|dir| dir.file_name().map(OsString::from)).collect();
    Some(all.into_iter().partition(|name| own.contains(name) || name.to_string_lossy().starts_with(mixdog_tools::exec::TEMP_RECORD)))
        .map(|(own, beside)| (beside, own))
}

/// What of `folder` goes at `now`, `answers` being all its agent said and those above it since. `None` when the folder cannot be
/// looked at, or `stop` fired.
pub(super) fn plan(lane: &InLane<MaintenanceIo>, data: &Path, folder: &Path, answers: &[Arc<str>], now: SystemTime, stop: &CancellationToken) -> Option<Plan> {
    if is_linked(lane, data, folder) {
        return None;
    }
    // The real path, which on Windows reaches below the path limit.
    let real = mixdog_fsio::canonicalize(lane, folder).ok()?;
    let (names, own) = names_beside(lane, folder)?;
    let mounts = mixdog_workspace::localfs::mount_points();
    let whole =
        |name: &OsString| Node { name: name.clone(), path: name.to_string_lossy().to_lowercase(), parent: None, folder: true, file: false, stays: true };
    let mut nodes = Vec::new();
    for name in &names {
        if mounted(mounts.as_deref(), &real.join(name)) {
            nodes.push(whole(name));
        } else {
            walk(lane, &real, name, now, stop, &mut nodes);
        }
    }
    let settled = nodes.iter().all(|node| !node.stays);
    let looked_at = nodes.len();
    // Known by name only: a path into TEMP does not name the folder around it.
    nodes.extend(own.iter().map(whole));
    let mut tree = Tree::new(nodes);
    mixdog_rt::job_progress();
    let folder = folder.file_name()?.to_string_lossy().to_lowercase();
    for named in tree.named(&folder, answers, stop) {
        match named {
            Some(at) => tree.keep(at),
            None => (0..looked_at).for_each(|at| tree.keep(at)),
        }
    }
    let documents: Vec<(usize, bool)> = (0..looked_at)
        .filter(|at| !tree.nodes[*at].folder)
        .filter_map(|at| {
            let extension = tree.extension(at)?;
            let page = PAGES.contains(&extension);
            (page || DOCUMENTS.contains(&extension)).then_some((at, page && tree.nodes[at].file))
        })
        .collect();
    let mut shown = Vec::new();
    {
        let files: HashMap<&str, usize> = tree.nodes.iter().enumerate().filter(|(_, node)| !node.folder).map(|(at, node)| (node.path.as_str(), at)).collect();
        let names: HashSet<&str> = files.values().map(|at| tree.own_name(*at)).collect();
        for (at, _) in documents.iter().filter(|(_, page)| *page) {
            mixdog_rt::job_progress();
            let path = real.join(tree.path_of(*at));
            // Asked again: a link may have come in its place, and nothing outside the folder is read.
            if stop.is_cancelled() || !mixdog_fsio::symlink_metadata(lane, &path).is_ok_and(|meta| meta.is_file()) {
                return None;
            }
            let mut head = Vec::new();
            let read =
                mixdog_fsio::File::open(lane, path).and_then(|file| std::io::Read::read_to_end(&mut std::io::Read::take(file, DOCUMENT_READ), &mut head));
            // A page that cannot be read may show anything.
            let _ = read.ok()?;
            shown.extend(tree.shown(*at, &String::from_utf8_lossy(&head), &files, &names));
        }
    }
    documents.into_iter().for_each(|(at, _)| tree.keep(at));
    shown.into_iter().for_each(|at| tree.keep(at));

    let mut holds: Vec<bool> = tree.nodes.iter().map(|node| node.stays).collect();
    for at in (0..tree.nodes.len()).rev() {
        if holds[at]
            && let Some(parent) = tree.nodes[at].parent
        {
            holds[parent] = true;
        }
    }
    let (mut all, mut due) = (Vec::new(), vec![None]);
    while let Some(of) = due.pop() {
        let mut going = Vec::new();
        for at in tree.entries(of).iter().copied().filter(|at| *at < looked_at) {
            let node = &tree.nodes[at];
            if !holds[at] {
                going.push(node.name.clone());
            } else if node.folder {
                due.push(Some(at));
            }
        }
        if !going.is_empty() {
            all.push((of.map(|at| tree.path_of(at)).unwrap_or_default(), going));
        }
    }
    (!stop.is_cancelled()).then_some(Plan { going: all, tree, folder, settled })
}

/// Whether nothing in the entry `name` of `real` was used or changed for a day before `now`.
fn is_idle(lane: &InLane<MaintenanceIo>, real: &Path, name: &OsString, now: SystemTime, stop: &CancellationToken) -> bool {
    let mut nodes = Vec::new();
    walk(lane, real, name, now, stop, &mut nodes);
    !nodes[0].stays
}

fn known(above: &[(HeardOf, Vec<Arc<str>>)]) -> HashMap<HeardOf, usize> {
    above.iter().map(|(of, texts)| (of.clone(), texts.len())).collect()
}

fn left(id: &str, error: &str) -> Came {
    tracing::debug!(id, error, "what lies beside a session's TEMP is left: what was said of it is not known yet");
    Came::NotYet
}

/// How far a look at one folder came.
#[derive(PartialEq)]
enum Came {
    /// To the end: the next sweep looks again.
    Through,
    /// The time was up, or an answer came that names what was to go: it goes on at once.
    Partway,
    /// It may not be judged yet.
    NotYet,
}

fn is_up(until: Option<tokio::time::Instant>) -> bool {
    until.is_some_and(|until| tokio::time::Instant::now() >= until)
}

impl TempSweeper {
    /// Every session is looked at from the next sweep of what lies beside TEMP on.
    pub(super) fn aside_is_due(&self, ids: &[String]) {
        let known: HashSet<&str> = ids.iter().map(String::as_str).collect();
        lock(&self.aside.settled).retain(|id, _| known.contains(id.as_str()));
        lock(&self.aside.later).clear();
        *lock(&self.aside.begun) = None;
        *lock(&self.aside.due) = ids.to_vec().into();
    }

    /// Clears what goes of what lies beside TEMP, for a minute's work or, where not `bounded`, to the end.
    pub(super) async fn sweep_aside(&self, bounded: bool, pass: &Pass) {
        let began = tokio::time::Instant::now();
        if bounded && lock(&self.aside.rests).is_some_and(|until| began < until) {
            return;
        }
        let until = bounded.then(|| began + A_MINUTES_WORK);
        let again: Vec<String> = lock(&self.aside.later).extract_if(|_, at| *at <= began).map(|(id, _)| id).collect();
        lock(&self.aside.due).extend(again);
        loop {
            let next = lock(&self.aside.due).pop_front();
            let Some(id) = next else {
                lock(&self.aside.above).clear();
                break;
            };
            match self.clear_aside(&id, until, pass).await {
                Came::Through => {}
                Came::Partway => lock(&self.aside.due).push_front(id),
                Came::NotYet => drop(lock(&self.aside.later).insert(id, began + PARENT_EVERY)),
            }
            if pass.cancel.is_cancelled() || is_up(until) {
                break;
            }
        }
        // A look at a folder is not cut in two; what it took longer comes off the minutes after it.
        let spent = began.elapsed();
        *lock(&self.aside.rests) = (bounded && spent > A_MINUTES_WORK).then(|| began + spent * 3);
    }

    async fn clear_aside(&self, id: &str, until: Option<tokio::time::Instant>, pass: &Pass) -> Came {
        let Some(folder) = session_scratch_dir(&self.data_dir, id) else { return Came::Through };
        let (data, looked) = (self.data_dir.clone(), folder.clone());
        let holds = on_lane(self.lane, &pass.cancel, move |lane| {
            if is_linked(lane, &data, &looked) {
                return (false, false);
            }
            let beside = names_beside(lane, &looked).is_some_and(|(beside, _)| !beside.is_empty());
            let filled = |out: PathBuf| !is_linked(lane, &data, &out) && mixdog_fsio::read_dir(lane, out).is_ok_and(|mut left| left.next().is_some());
            (beside, CommandTemp::of(lane, &looked).is_some_and(|temp| filled(temp.taken_out())))
        });
        let Some((beside, taken)) = pass.told(holds.await) else { return Came::Through };
        // What was taken out is nobody's: its deletion was only cut short.
        if taken && !self.delete_taken_out(&folder, until, pass).await {
            return Came::Partway;
        }
        if !beside {
            return Came::Through;
        }
        // The watch comes before every question: what runs or ends after an answer is seen by it.
        let watch = self.sessions.watch(id);
        let heard = match self.sessions.standing(id).await {
            Ok(Standing::Agent { heard }) => heard,
            Ok(Standing::Conversation) | Err(_) => return Came::Through,
        };
        let Some(worked) = pass.told(self.sessions.last_worked(id).await) else { return Came::Through };
        if pass.now.duration_since(worked).unwrap_or_default() < IDLE || lock(&self.aside.settled).get(id) == Some(&worked) {
            return Came::Through;
        }
        if !heard || self.sessions.in_use(id).await {
            return Came::NotYet;
        }
        let begun = lock(&self.aside.begun).take().filter(|begun| begun.id == id && begun.worked == worked);
        let mut begun = match begun {
            Some(begun) => begun,
            None => match self.begin(id, &folder, worked, until, pass).await {
                Ok(begun) => begun,
                Err(came) => return came,
            },
        };
        while let Some((within, names)) = begun.steps.front().cloned() {
            if is_up(until) {
                *lock(&self.aside.begun) = Some(begun);
                return Came::Partway;
            }
            if pass.cancel.is_cancelled() {
                return Came::Through;
            }
            if self.sessions.in_use(id).await {
                return Came::NotYet;
            }
            // An answer above may have come since the look, and name what is to go.
            let above = match self.said_above(id, until, pass).await {
                Ok(Some(above)) => above,
                Ok(None) => {
                    *lock(&self.aside.begun) = Some(begun);
                    return Came::Partway;
                }
                Err(error) => return left(id, &error),
            };
            let news: Vec<Arc<str>> =
                above.iter().flat_map(|(of, texts)| &texts[begun.known.get(of).copied().unwrap_or(0).min(texts.len())..]).cloned().collect();
            begun.known = known(&above);
            let taken = self.take_aside(&folder, &within, names.clone(), (begun.plan.clone(), news), watch.clone(), pass).await;
            begun.remains |= taken != Ok(names.len());
            match taken {
                Ok(0) => {}
                Ok(entries) => tracing::info!(id, folder = %folder.join(&within).display(), entries, "idle files of a finished sub-agent are removed"),
                Err(ClearRefusal::Changed) => return Came::Partway,
                Err(_) => return Came::NotYet,
            }
            begun.steps.pop_front();
            if !self.delete_taken_out(&folder, until, pass).await {
                *lock(&self.aside.begun) = Some(begun);
                return Came::Partway;
            }
        }
        if !begun.remains {
            lock(&self.aside.settled).insert(id.to_owned(), worked);
        }
        Came::Through
    }

    /// Judges what of `folder` goes.
    async fn begin(&self, id: &str, folder: &Path, worked: SystemTime, until: Option<tokio::time::Instant>, pass: &Pass) -> Result<Begun, Came> {
        let said = self.said_above(id, until, pass).await.map_err(|error| left(id, &error))?.ok_or(Came::Partway)?;
        let known = known(&said);
        let answers: Vec<Arc<str>> = said.into_iter().flat_map(|(_, texts)| texts).collect();
        let (data, looked, now, stop) = (self.data_dir.clone(), folder.to_path_buf(), pass.now, pass.cancel.clone());
        let planned = on_lane(self.lane, &pass.cancel, move |lane| plan(lane, &data, &looked, &answers, now, &stop));
        let plan = pass.told(planned.await).flatten().ok_or(Came::Through)?;
        let steps = plan.going.iter().flat_map(|(within, names)| names.chunks(TAKE_STEP).map(|names| (within.clone(), names.to_vec()))).collect();
        Ok(Begun { id: id.to_owned(), worked, remains: !plan.settled, plan: Arc::new(plan), steps, known })
    }

    /// What the agent `id` and each conversation above it said since it was made; `None` when the time was up before all was read, which the next
    /// call goes on with.
    async fn said_above(&self, id: &str, until: Option<tokio::time::Instant>, pass: &Pass) -> Result<Option<Vec<(HeardOf, Vec<Arc<str>>)>>, String> {
        let (above, made) = self.sessions.above(id).await?;
        let since = made.min(pass.now.checked_sub(ABOVE_SINCE).unwrap_or(SystemTime::UNIX_EPOCH));
        let mut told = Vec::new();
        for id in std::iter::once(id.to_owned()).chain(above) {
            let began = self.sessions.began(&id, since).await?;
            let mut read = lock(&self.aside.above).remove(&id).filter(|read| read.from <= began);
            loop {
                let from = read.as_ref().map_or(began, |read| read.said.next);
                let next = self.sessions.said(&id, from).await?;
                let whole = next.whole;
                match &mut read {
                    Some(read) if read.said.log == next.log => {
                        read.said.texts.extend(next.texts);
                        read.said.next = next.next;
                    }
                    // Another log counts its records anew.
                    Some(_) => {
                        read = None;
                        continue;
                    }
                    None => read = Some(Above { from: began, said: next }),
                }
                if whole {
                    break;
                }
                if pass.cancel.is_cancelled() || is_up(until) {
                    lock(&self.aside.above).extend(read.map(|read| (id, read)));
                    return Ok(None);
                }
            }
            let Some(read) = read else { continue };
            told.push(((id.clone(), read.said.log.clone(), read.from), read.said.texts.clone()));
            lock(&self.aside.above).insert(id, read);
        }
        Ok(Some(told))
    }

    /// Takes `names` out of `within` of the scratch folder `folder`, those still idle; how many went. `Changed` when one of the
    /// `news` said since `plan` was made names anything that goes.
    async fn take_aside(
        &self,
        folder: &Path,
        within: &Path,
        names: Vec<OsString>,
        (plan, news): (Arc<Plan>, Vec<Arc<str>>),
        watch: Arc<dyn UnusedTemp>,
        pass: &Pass,
    ) -> Result<usize, ClearRefusal> {
        let (data, folder, dir, ownership) = (self.data_dir.clone(), folder.to_path_buf(), folder.join(within), self.ownership.clone());
        let (now, stop) = (pass.now, pass.cancel.clone());
        let job = move |lane: &InLane<MaintenanceIo>| {
            if plan.is_overtaken(&news, &stop) {
                return Err(ClearRefusal::Changed);
            }
            if is_linked(lane, &data, &dir) {
                return Ok(0);
            }
            let Ok(real) = mixdog_fsio::canonicalize(lane, &dir) else { return Ok(0) };
            if ownership.revalidate().is_err() {
                return Err(ClearRefusal::Unknown);
            }
            let Some(temp) = CommandTemp::ensure(lane, &folder) else { return Err(ClearRefusal::Unknown) };
            let idle = std::cell::RefCell::new(names);
            let mut look = || {
                idle.borrow_mut().retain(|name| is_idle(lane, &real, name, now, &stop));
                !stop.is_cancelled()
            };
            let closed = watch.while_closed(&mut look, &mut || take_out(lane, &data, &dir, &temp.taken_out(), &idle.borrow()));
            if stop.is_cancelled() {
                return Err(ClearRefusal::Cancelled);
            }
            if !closed {
                return Err(ClearRefusal::Running);
            }
            let names = idle.into_inner();
            Ok(names
                .iter()
                .filter(|name| matches!(mixdog_fsio::symlink_metadata(lane, real.join(name)), Err(error) if error.kind() == std::io::ErrorKind::NotFound))
                .count())
        };
        pass.told(on_lane(self.lane, &pass.cancel, job).await).unwrap_or(Err(ClearRefusal::Unknown))
    }

    /// Deletes what was taken out of `folder`, a step at a time; `false` when the time was up before the end.
    async fn delete_taken_out(&self, folder: &Path, until: Option<tokio::time::Instant>, pass: &Pass) -> bool {
        loop {
            let step = Pass { cancel: pass.cancel.child_token(), ..pass.clone() };
            let (data, folder, ownership, asked) = (self.data_dir.clone(), folder.to_path_buf(), self.ownership.clone(), step.clone());
            let whole = CancellationToken::new();
            let job = on_lane(self.lane, &whole, move |lane| {
                if ownership.revalidate().is_ok()
                    && let Some(temp) = CommandTemp::of(lane, &folder)
                {
                    remove_taken_out(lane, &data, &temp, &asked);
                }
            });
            let mut job = std::pin::pin!(job);
            let done = tokio::select! {
                _ = &mut job => true,
                () = mixdog_rt::time::sleep(DELETE_STEP) => {
                    step.cancel.cancel();
                    let _ = job.await;
                    false
                }
            };
            if done || pass.cancel.is_cancelled() {
                return true;
            }
            if is_up(until) {
                return false;
            }
        }
    }
}
