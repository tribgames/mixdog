//! The walks of a file listing and of a text search: ignore's single-threaded `Walk` in what it yields and in what
//! order (siblings in path order, depth first, a folder before its entries), except that the walk's exclusion rules
//! apply to an entry before anything opens it. ignore's `Walk` reads a folder (walkdir `IntoIter::push`,
//! walkdir-2.5.0 lib.rs:901-907) before its rules skip it (`Walk::next`, ignore-0.4.34 walk.rs:1220-1231), so an
//! excluded folder on a dead mount held the walk. Node's server walks with ignore's parallel walker, which applies the
//! rules before it reads a folder (`should_skip_entry` before a folder becomes work, walk.rs:2085), so an excluded
//! folder is never read there either, nor is its read error reported.
//!
//! An entry is held as its folder's listing gave it ([`Listed`]: its path and, on Windows, its type and hidden attribute
//! from the find data `std` keeps without a call). The one way to anything that costs a filesystem call on it — its type
//! when the listing did not give it (an `lstat`), its listing as a folder, and so the open of a file, which is only ever
//! of an entry the walk gave — is [`gate::probe`]. It takes the rules' decision on the entry ([`gate::Decision`]) as its
//! argument and names the volume the call reads on before making it ([`super::Volumes::name`]): the call is the
//! producer's bounded probe, a stall in it charged to that volume and its thread given up within the bounds
//! ([`super::SchedulerConfig::max_stranded_per_volume`]). Only [`gate::judge`] and [`gate::decide`] make a decision, and
//! neither makes one for an entry the rules exclude: they drop it, so nothing can be asked of it. The calls themselves
//! ([`Dirs`]) take an [`Asked`], which only `probe` makes (its constructors are private to [`gate`]).
//!
//! The rules are ignore's own, through its `IncrementalIgnore` (the same rules and precedence as its walk: overrides,
//! `.ignore`, `.gitignore`, `.git/info/exclude`, the global ignore file, parent folders' ignore files), asked of an
//! entry's path relative to the root; hidden entries are judged here, as ignore judges them, after those rules
//! (`Ignore::matched_dir_entry`). What the rules need of an entry:
//! - its path (prune list, overrides, ignore files) and its name (a hidden name starts with `.`): the listing's;
//! - on Windows the hidden attribute: the listing's own (`FindNextFileW` data, which `std`'s `DirEntry::metadata`
//!   returns without a call);
//! - its type, which only a rule that reads differently for a folder than for a file needs (a pattern ending in `/`,
//!   or one that whitelists only one of the two). The listing's when it gave one (Windows); else (Unix, whose `std`
//!   type is the listing's `d_type` or else an `lstat`) asked through `probe` to decide, on the bounded probe, never
//!   inline; a mount point the mount table names is a folder, told without a call. An entry whose rules read the same
//!   either way is judged without its type.
//!
//! The calls of a walk that do not go through `probe`: the root's telling ([`super::Volumes::start`]), and ignore's own
//! as it loads the rules (ignore-0.4.34 incremental.rs `root_ignore`, dir.rs `add_child_path`): the root's `is_dir`, the
//! ignore files of the root's parent folders, of the root and of each folder the walk entered, and in each of those
//! folders a `metadata` of `.git` and an `exists` of `.jj` (which the walk itself excludes), as Node's server's ignore
//! makes them. They are all in the root, its parents and folders the rules let in: an excluded folder's entries are
//! never asked about, so it is never a folder ignore loads the rules of.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::io;
use std::ops::Bound;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use super::locked;
use ignore::IncrementalIgnore;
use ignore::WalkBuilder;
use mixdog_core_api::domain::fs::EntryKind;

pub use gate::Asked;
use gate::Call;
use gate::Decision;
pub use gate::Listed;
use gate::Told;

/// The filesystem calls a walk makes, each on what [`gate::probe`] hands over: the tests put a gate in front of them. A
/// walk makes them on its own thread and on its helpers' ([`Tree`]).
pub trait Dirs: Send + Sync {
    /// The root's type (`symlink_metadata`) and whether the walk reads it as a folder (a link to a folder, by
    /// `metadata`, as walkdir follows a root link).
    fn root(&self, root: &Asked<'_>) -> io::Result<(EntryKind, bool)>;
    /// A folder's entries, as its listing gives them.
    fn list(&self, dir: &Asked<'_>) -> io::Result<Vec<io::Result<Listed>>>;
    /// An entry's type, which its listing did not give.
    fn kind(&self, entry: &Asked<'_>) -> io::Result<EntryKind>;
}

/// The real filesystem.
pub struct RealDirs;

impl Dirs for RealDirs {
    fn root(&self, root: &Asked<'_>) -> io::Result<(EntryKind, bool)> {
        let kind = std::fs::symlink_metadata(root.path())?.file_type();
        let dir = if kind.is_symlink() { std::fs::metadata(root.path())?.is_dir() } else { kind.is_dir() };
        Ok((super::entry_kind(kind), dir))
    }

    fn list(&self, dir: &Asked<'_>) -> io::Result<Vec<io::Result<Listed>>> {
        Ok(std::fs::read_dir(dir.path())?.map(|entry| entry.map(Listed::of)).collect())
    }

    fn kind(&self, entry: &Asked<'_>) -> io::Result<EntryKind> {
        entry.stat()
    }
}

/// The one way to a filesystem call on a walk's entry ([module docs](super)): the rules' decision, made only here, and
/// the one function that makes calls with it.
pub mod gate {
    use std::io;
    use std::path::Path;
    use std::path::PathBuf;

    use mixdog_core_api::domain::fs::EntryKind;

    use super::super::Halt;
    use super::super::SharedVolumes;
    use super::super::entry_kind;
    use super::super::locked;
    use super::Dirs;
    use super::Rules;
    use super::Verdict;

    /// An entry as its folder's listing gave it, and nothing that would cost a call on it.
    pub struct Listed {
        path: PathBuf,
        /// Windows: whether the listing marks it hidden (find data). Elsewhere `false`: a hidden entry is one whose name
        /// starts with `.`.
        hidden: bool,
        /// Its type when the listing gave it without a call: Windows' find data. `None` on Unix, whose `std` type is
        /// the listing's `d_type` or else an `lstat` of the entry, which only [`probe`] may ask for.
        kind: Option<EntryKind>,
        /// Windows: modification time from the listing's find data for plain regular files (non-reparse). `None`
        /// elsewhere so callers fall back to non-following `lstat`.
        modified: Option<std::time::SystemTime>,
        /// Unix: the listing's entry, which `std` is asked its type of ([`Asked::stat`]).
        #[cfg(unix)]
        entry: std::fs::DirEntry,
    }

    impl Listed {
        pub(super) fn of(entry: std::fs::DirEntry) -> Self {
            let path = entry.path();
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt as _;
                const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                // On Windows `DirEntry::metadata` is the listing's find data, read without a call.
                let (hidden, kind, modified) = match entry.metadata() {
                    Ok(m) => {
                        let attrs = m.file_attributes();
                        let kind = entry_kind(m.file_type());
                        let modified = if kind == EntryKind::File && (attrs & FILE_ATTRIBUTE_REPARSE_POINT == 0) { m.modified().ok() } else { None };
                        (attrs & FILE_ATTRIBUTE_HIDDEN != 0, Some(kind), modified)
                    }
                    Err(_) => (false, None, None),
                };
                Self { path, hidden, kind, modified }
            }
            #[cfg(unix)]
            return Self { path, hidden: false, kind: None, modified: None, entry };
            #[cfg(not(any(unix, windows)))]
            {
                drop(entry);
                Self { path, hidden: false, kind: None, modified: None }
            }
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        /// The entry as a listing that gives no type gives it (a Unix filesystem without `d_type`).
        #[cfg(test)]
        pub fn untyped(self) -> Self {
            Self { kind: None, ..self }
        }
    }

    /// What a call of [`Dirs`] is made on: made only by [`probe`].
    pub struct Asked<'a> {
        path: &'a Path,
        #[cfg(unix)]
        entry: Option<&'a std::fs::DirEntry>,
    }

    impl<'a> Asked<'a> {
        fn root(path: &'a Path) -> Self {
            Self {
                path,
                #[cfg(unix)]
                entry: None,
            }
        }

        fn entry(listed: &'a Listed) -> Self {
            Self {
                path: &listed.path,
                #[cfg(unix)]
                entry: Some(&listed.entry),
            }
        }

        pub fn path(&self) -> &Path {
            self.path
        }

        /// The entry's type as `std` tells it: on Unix from the listing's entry (its `d_type`, else an `lstat`), else
        /// by `symlink_metadata`.
        pub fn stat(&self) -> io::Result<EntryKind> {
            #[cfg(unix)]
            if let Some(entry) = self.entry {
                return Ok(entry_kind(entry.file_type()?));
            }
            Ok(entry_kind(std::fs::symlink_metadata(self.path)?.file_type()))
        }
    }

    /// The rules' decision on an entry ([`judge`], [`decide`]), the argument [`probe`] reaches it through, or the walk's
    /// root, which no rule judges.
    pub struct Decision(State);

    enum State {
        Root(PathBuf),
        /// Let in; its type once told.
        Admitted {
            listed: Listed,
            kind: Option<EntryKind>,
        },
        /// Read differently for a folder than for a file, its listing having given no type: only its type may be asked.
        Undecided {
            listed: Listed,
            kind: Option<EntryKind>,
            as_dir: Verdict,
            as_file: Verdict,
        },
    }

    impl Decision {
        pub(super) fn root(path: PathBuf) -> Self {
            Self(State::Root(path))
        }

        pub fn path(&self) -> &Path {
            match &self.0 {
                State::Root(path) => path,
                State::Admitted { listed, .. } | State::Undecided { listed, .. } => &listed.path,
            }
        }

        pub fn into_path(self) -> PathBuf {
            match self.0 {
                State::Root(path) => path,
                State::Admitted { listed, .. } | State::Undecided { listed, .. } => listed.path,
            }
        }

        pub fn modified(&self) -> Option<std::time::SystemTime> {
            match &self.0 {
                State::Root(_) => None,
                State::Admitted { listed, .. } | State::Undecided { listed, .. } => listed.modified,
            }
        }

        pub fn into_parts(self) -> (PathBuf, Option<std::time::SystemTime>) {
            match self.0 {
                State::Root(path) => (path, None),
                State::Admitted { listed, .. } | State::Undecided { listed, .. } => (listed.path, listed.modified),
            }
        }
    }

    /// The rules' decision on `listed`: `None`, dropping it, when they exclude it by the type its listing gave, or
    /// whatever its type; undecided when they read it differently for a folder than for a file and the listing gave none.
    /// An entry whose listing gave its type is asked of the rules as that type alone.
    pub fn judge(rules: &mut Rules, listed: Listed) -> Option<Decision> {
        if rules.pruned(&listed.path) {
            return None;
        }
        let verdict = match listed.kind {
            Some(kind) => rules.verdict(&listed.path, kind == EntryKind::Dir),
            None => {
                let (as_dir, as_file) = (rules.verdict(&listed.path, true), rules.verdict(&listed.path, false));
                if as_dir != as_file {
                    return Some(Decision(State::Undecided { listed, kind: None, as_dir, as_file }));
                }
                as_dir
            }
        };
        let kind = listed.kind;
        (!rules.excludes(verdict, &listed.path, listed.hidden)).then_some(Decision(State::Admitted { listed, kind }))
    }

    /// An undecided `decision` judged by the type [`probe`] told: `None`, dropping it, when the rules exclude it.
    pub fn decide(rules: &mut Rules, decision: Decision) -> Option<Decision> {
        match decision.0 {
            State::Undecided { listed, kind: Some(kind), as_dir, as_file } => {
                let verdict = if kind == EntryKind::Dir { as_dir } else { as_file };
                (!rules.excludes(verdict, &listed.path, listed.hidden)).then_some(Decision(State::Admitted { listed, kind: Some(kind) }))
            }
            state => Some(Decision(state)),
        }
    }

    /// A call [`probe`] makes.
    #[derive(Debug, Clone, Copy)]
    pub enum Call {
        /// The root's type.
        Root,
        /// An entry's type.
        Kind,
        /// A folder's entries.
        List,
    }

    /// What a [`Call`] told.
    pub enum Told {
        Root(EntryKind, bool),
        Kind(EntryKind),
        Listing(Vec<io::Result<Listed>>),
    }

    /// The one function that makes a filesystem call on a walk's entry ([module docs](super)): `call` on what
    /// `decision` holds, through `dirs`, once the volume it reads on is named ([`super::super::Volumes::name`]), which
    /// makes it the producer's bounded probe. An entry's type its listing gave, or that the mount table tells (a
    /// mount point is a folder), costs no call. An undecided entry may only be asked its type; the root its type and
    /// its entries; an admitted entry its type and its entries.
    pub fn probe(dirs: &dyn Dirs, volumes: &SharedVolumes, decision: &mut Decision, call: Call) -> io::Result<Told> {
        match (&mut decision.0, call) {
            (State::Root(path), Call::Root) => {
                name(volumes, path)?;
                let (kind, dir) = dirs.root(&Asked::root(path))?;
                Ok(Told::Root(kind, dir))
            }
            (State::Root(path), Call::List) => {
                name(volumes, path)?;
                Ok(Told::Listing(dirs.list(&Asked::root(path))?))
            }
            (State::Admitted { listed, .. }, Call::List) => {
                name(volumes, &listed.path)?;
                Ok(Told::Listing(dirs.list(&Asked::entry(listed))?))
            }
            (State::Admitted { listed, kind } | State::Undecided { listed, kind, .. }, Call::Kind) => {
                if let Some(kind) = *kind {
                    return Ok(Told::Kind(kind));
                }
                let told = if locked(volumes).mount_point(&listed.path) {
                    EntryKind::Dir
                } else {
                    name(volumes, &listed.path)?;
                    dirs.kind(&Asked::entry(listed))?
                };
                *kind = Some(told);
                Ok(Told::Kind(told))
            }
            (_, call) => Err(io::Error::other(format!("{call:?}: not a call this decision allows"))),
        }
    }

    /// Names the volume a call on `path` reads on; its refusal, or the producer's give-up, as the walk's error.
    fn name(volumes: &SharedVolumes, path: &Path) -> io::Result<()> {
        locked(volumes).name(path).map_err(|refusal| io::Error::other(refusal.map_or(Halt::Stopped, Halt::Refused)))
    }
}

/// How the rules read an entry's path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Ignore,
    Whitelist,
    None,
}

/// After this many folders entered, the rules forget the ignore files they loaded (reloaded for the folders the walk is
/// still in as it asks about their entries), so what they keep stays bounded on a tree of any size.
const FOLDERS_REMEMBERED: usize = 4_096;

/// A walk's exclusion rules ([module docs](self)). Each thread a walk lists folders on asks its own copy, which loads the
/// ignore files it needs as the walk's own does.
#[derive(Clone)]
pub struct Rules {
    root: PathBuf,
    fresh: IncrementalIgnore,
    matcher: IncrementalIgnore,
    entered: usize,
    hidden: bool,
    prune: Vec<PathBuf>,
}

impl Rules {
    /// The rules `builder` holds for its one root (its overrides and ignore sources; its hidden flag is ignored),
    /// hidden entries excluded when `hidden`, and the entries at `prune`.
    pub fn new(root: &Path, builder: &mut WalkBuilder, hidden: bool, prune: Vec<PathBuf>) -> Self {
        builder.hidden(false);
        let fresh = builder.build_matchers().pop().expect("a matcher per root");
        Self { root: root.to_path_buf(), matcher: fresh.clone(), fresh, entered: 0, hidden, prune }
    }

    fn verdict(&mut self, path: &Path, is_dir: bool) -> Verdict {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        let matched = self.matcher.matched(rel, is_dir);
        if matched.is_ignore() {
            Verdict::Ignore
        } else if matched.is_whitelist() {
            Verdict::Whitelist
        } else {
            Verdict::None
        }
    }

    fn pruned(&self, path: &Path) -> bool {
        self.prune.iter().any(|p| p == path)
    }

    fn hidden_name(&self, path: &Path) -> bool {
        self.hidden && path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
    }

    /// Whether `verdict` leaves out the entry at `path`, which its listing marks hidden or not (`hidden_attribute`).
    fn excludes(&self, verdict: Verdict, path: &Path, hidden_attribute: bool) -> bool {
        match verdict {
            Verdict::Ignore => true,
            Verdict::Whitelist => false,
            Verdict::None => self.hidden_name(path) || (self.hidden && hidden_attribute),
        }
    }

    fn entered(&mut self) {
        self.entered += 1;
        if self.entered.is_multiple_of(FOLDERS_REMEMBERED) {
            self.matcher = self.fresh.clone();
        }
    }
}

/// An entry the walk gives, at its depth below the root: one the rules let in.
pub struct Entry {
    pub path: PathBuf,
    pub kind: EntryKind,
    pub modified: Option<std::time::SystemTime>,
    pub depth: usize,
}

/// The walk ([module docs](self)). A call refused by its volume's bound, or made after the producer was given up, is an
/// error holding [`super::Halt`].
///
/// Once its producer is bound and every call below the root reads on the root's volume ([`super::Volumes::single`]), the
/// walk lists the folders it is about to enter on helper threads too, each in a place its producer's scheduler gives
/// ([`super::Producers::read_places`]) and noted with the producer's other threads, so it is cancelled and given up with
/// them ([`super::cancel_io`]). A helper lists a folder and judges its entries with its own copy of the rules, as this
/// thread would: the walk gives the same entries in the same order whichever thread listed a folder, taking a folder's
/// listing when it reaches the folder, or listing it here when no helper has begun it. A helper starts a folder only while
/// the listings in flight or waiting for the walk are fewer than two per thread listing (one in flight and one ready
/// each), and waits otherwise, so what the walk holds ahead of where it is stays bounded, and a walk its consumer stops
/// lists at most that much past where it stopped. A helper ends with the walk, or when a search waits for a slot.
pub struct Tree {
    reach: Arc<Reach>,
    rules: Rules,
    started: bool,
    /// The folders the walk is in, each its entries not yet given, in path order.
    stack: Vec<Frame>,
    ahead: Arc<Ahead>,
}

/// What the threads a walk lists folders on share: the calls, the volumes they are named on, and how far the walk goes.
struct Reach {
    dirs: Box<dyn Dirs>,
    volumes: super::SharedVolumes,
    root: PathBuf,
    max_depth: Option<usize>,
    /// Folders given but never read: those named here, and dotted ones when `bare_dotted`.
    bare: Vec<String>,
    bare_dotted: bool,
    /// The caller's name rule (`Descent::guard`), compiled: a folder it fails is given and not read.
    guard: Option<Guard>,
    /// Whether the walk lists folders on helper threads ([`Tree::alone`]).
    helped: bool,
}

/// An entry of a folder's listing as the walk gives it: one the rules let in, its type, and whether the walk enters it.
struct Given {
    path: PathBuf,
    kind: EntryKind,
    modified: Option<std::time::SystemTime>,
    enters: bool,
}

/// A folder the walk enters: the rules' decision on it, which its listing is asked through, and its entries' depth.
struct Folder {
    decision: Decision,
    depth: usize,
}

/// A folder's listing as the walk gives it ([`Reach::listing`]), and the folders among its entries the walk enters.
struct Listing {
    given: Vec<io::Result<Given>>,
    folders: Vec<Folder>,
}

impl Reach {
    fn is_bare(&self, dir: &Decision) -> bool {
        let Some(name) = dir.path().file_name().map(|n| n.to_string_lossy()) else { return false };
        (self.bare_dotted && name.starts_with('.'))
            || self.bare.iter().any(|b| if cfg!(windows) { b.eq_ignore_ascii_case(&name) } else { *b == *name })
            || self.guard.as_ref().is_some_and(|guard| guard.fails(&self.root, dir.path()))
    }

    /// `listed` and its type if `rules` let it in; its type asked to judge it only when they read it differently for a
    /// folder than for a file and its listing gave none.
    fn admit(&self, rules: &mut Rules, listed: Listed) -> io::Result<Option<(Decision, EntryKind)>> {
        let Some(mut decision) = gate::judge(rules, listed) else { return Ok(None) };
        let Told::Kind(kind) = gate::probe(&*self.dirs, &self.volumes, &mut decision, Call::Kind)? else { unreachable!("a type is told a type") };
        Ok(gate::decide(rules, decision).map(|decision| (decision, kind)))
    }

    /// `dir`'s entries, at `depth`, as the walk gives them, all judged ([`Reach::judge`]).
    fn listing(&self, rules: &mut Rules, dir: &mut Decision, depth: usize) -> io::Result<Listing> {
        let mut raw = self.list(rules, dir, depth)?;
        Ok(self.judge(rules, &mut raw, usize::MAX))
    }

    /// `dir`'s listing, at `depth`, in path order (walkdir's sort with ignore's `sort_by_file_path`), its errors first;
    /// not yet judged.
    fn list(&self, rules: &mut Rules, dir: &mut Decision, depth: usize) -> io::Result<Raw> {
        let Told::Listing(mut entries) = gate::probe(&*self.dirs, &self.volumes, dir, Call::List)? else { unreachable!("a listing is told a listing") };
        entries.sort_by(|a, b| match (a, b) {
            (Ok(a), Ok(b)) => a.path().cmp(b.path()),
            (Err(_), Err(_)) => std::cmp::Ordering::Equal,
            (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
            (Err(_), Ok(_)) => std::cmp::Ordering::Less,
        });
        rules.entered();
        Ok(Raw { entries: entries.into_iter(), depth })
    }

    /// At most `at_most` more of `raw`'s entries as the walk gives them: its listing's errors, then the entries `rules`
    /// let in, each with its type, a call's error in its entry's place; and the folders among them the walk enters. A
    /// refused call, one after the producer was given up, or the producer's stream letting go of it ends the listing
    /// there, as it ends the walk.
    fn judge(&self, rules: &mut Rules, raw: &mut Raw, at_most: usize) -> Listing {
        let depth = raw.depth;
        let mut given = Vec::with_capacity(raw.entries.len().min(at_most));
        let mut folders = Vec::new();
        // Once the producer's stream has let go of it, the rest of a large folder is judged for no one.
        let ticket = locked(&self.volumes).ticket.clone();
        let let_go = || ticket.as_ref().is_some_and(|ticket| ticket.state.load(Ordering::SeqCst) != super::RUNNING);
        for entry in raw.entries.by_ref().take(at_most) {
            if let_go() {
                given.push(Err(io::Error::other(super::Halt::Stopped)));
                raw.entries = Vec::new().into_iter();
                break;
            }
            let (decision, kind) = match entry.and_then(|listed| self.admit(rules, listed)) {
                Ok(Some(admitted)) => admitted,
                Ok(None) => continue,
                Err(error) => {
                    let halted = super::halt_of(&error).is_some();
                    given.push(Err(error));
                    if halted {
                        raw.entries = Vec::new().into_iter();
                        break;
                    }
                    continue;
                }
            };
            let enters = kind == EntryKind::Dir && self.max_depth.is_none_or(|max| depth < max) && !self.is_bare(&decision);
            if enters {
                let modified = decision.modified();
                given.push(Ok(Given { path: decision.path().to_path_buf(), kind, modified, enters }));
                folders.push(Folder { decision, depth: depth + 1 });
            } else {
                let (path, modified) = decision.into_parts();
                given.push(Ok(Given { path, kind, modified, enters }));
            }
        }
        Listing { given, folders }
    }
}

/// A folder's listing not yet judged ([`Reach::list`]), and the depth of its entries.
struct Raw {
    entries: std::vec::IntoIter<io::Result<Listed>>,
    depth: usize,
}

/// A folder the walk is in: its entries judged and not yet given, and, when the walk listed it itself, those not yet
/// judged, judged [`QUEUE`](super::QUEUE) at a time as it reaches them: the stream holds at most that many entries
/// ahead of its consumer, so a consumer that stops early leaves the rest of a large folder unjudged.
struct Frame {
    given: std::vec::IntoIter<io::Result<Given>>,
    raw: Option<Raw>,
}

/// The folders a walk lists ahead of where it is ([`Tree`]), shared with its helpers.
#[derive(Default)]
struct Ahead {
    state: Mutex<Lookahead>,
    changed: Condvar,
    /// The walk ended or was let go of: its helpers start no other folder.
    over: AtomicBool,
}

#[derive(Default)]
struct Lookahead {
    /// The folders the walk enters that no thread has begun to list, by path: path order is the order the walk reaches
    /// them in.
    pending: BTreeMap<PathBuf, Folder>,
    /// The folders helpers are listing.
    listing: usize,
    /// The folders helpers listed, waiting for the walk to reach them.
    listed: HashMap<PathBuf, io::Result<Vec<io::Result<Given>>>>,
    /// The helpers alive.
    helpers: usize,
}

impl Lookahead {
    /// Whether a helper may start a folder: fewer listings in flight or waiting than two per thread listing, this
    /// walk's own included.
    fn room(&self) -> bool {
        self.listing + self.listed.len() < 2 * (self.helpers + 1)
    }
}

impl Ahead {
    fn lock(&self) -> MutexGuard<'_, Lookahead> {
        locked(&self.state)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, Lookahead>) -> MutexGuard<'a, Lookahead> {
        self.changed.wait(state).unwrap_or_else(PoisonError::into_inner)
    }

    fn over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }
}

impl super::Crew for Ahead {
    fn began(&self) {
        self.lock().helpers += 1;
    }

    fn ended(&self) {
        self.lock().helpers -= 1;
        self.changed.notify_all();
    }

    fn wake(&self) {
        let _state = self.lock();
        self.changed.notify_all();
    }
}

/// A walk's helper thread ([`Tree`]): lists folders with its own copy of the rules.
struct Helper {
    reach: Arc<Reach>,
    ahead: Arc<Ahead>,
    rules: Rules,
    /// Whether a search waits for a slot ([`super::Producers::crowded`]): the helper then gives its place back.
    crowded: Arc<AtomicBool>,
}

impl Helper {
    /// Lists folders until the walk is over or a search waits for a slot, waiting meanwhile while no folder is left to
    /// start or the listings ahead are at their bound: a helper lives as long as the walk, so its thread and its copy of
    /// the rules are made once, not for each folder.
    fn run(mut self) {
        let mut last: Option<PathBuf> = None;
        let mut state = self.ahead.lock();
        loop {
            if self.ahead.over() || self.crowded.load(Ordering::SeqCst) {
                return;
            }
            let next = if state.room() { next_folder(&state.pending, last.as_deref()) } else { None };
            let Some(path) = next else {
                state = self.ahead.wait(state);
                continue;
            };
            let mut folder = state.pending.remove(&path).expect("the folder just found");
            state.listing += 1;
            drop(state);
            let listed = self.reach.listing(&mut self.rules, &mut folder.decision, folder.depth);
            state = self.ahead.lock();
            state.listing -= 1;
            let listed = listed.map(|Listing { given, folders }| {
                state.pending.extend(folders.into_iter().map(|folder| (folder.decision.path().to_path_buf(), folder)));
                given
            });
            state.listed.insert(path.clone(), listed);
            self.ahead.changed.notify_all();
            last = Some(path);
        }
    }
}

/// The folder a helper that listed `last` lists next: the first below it, or else below the nearest folder above it that
/// has one, so it goes on where its rules have the ignore files loaded; else the first the walk reaches after its next.
/// The folder the walk reaches next (the first pending in path order) is left to the walk's own thread: a helper only
/// lists ahead of it, so a walk with nothing else to list (a chain of single folders) hands no folder between threads.
fn next_folder(pending: &BTreeMap<PathBuf, Folder>, last: Option<&Path>) -> Option<PathBuf> {
    let mut keys = pending.keys();
    let walks_next = keys.next()?;
    let mut under = last;
    while let Some(dir) = under {
        let mut below = pending.range::<Path, _>((Bound::Excluded(dir), Bound::Unbounded)).map(|(path, _)| path).take_while(|path| path.starts_with(dir));
        if let Some(path) = below.find(|path| *path != walks_next) {
            return Some(path.clone());
        }
        under = dir.parent();
    }
    keys.next().cloned()
}

impl Tree {
    pub fn new(root: &Path, rules: Rules, max_depth: Option<usize>, dirs: Box<dyn Dirs>, volumes: super::SharedVolumes) -> Self {
        let reach = Reach { dirs, volumes, root: root.to_path_buf(), max_depth, bare: Vec::new(), bare_dotted: false, guard: None, helped: true };
        Self { reach: Arc::new(reach), rules, started: false, stack: Vec::new(), ahead: Arc::default() }
    }

    /// The walk lists every folder on its own thread: a text search's, whose reader threads take its producer's places,
    /// since reading the files is most of its work.
    pub fn alone(mut self) -> Self {
        Arc::get_mut(&mut self.reach).expect("a walk not yet started").helped = false;
        self
    }

    /// The walk gives, and does not read, the folders named `names` (and the dotted ones when `dotted`).
    pub fn bare(mut self, names: Vec<String>, dotted: bool) -> Self {
        let reach = Arc::get_mut(&mut self.reach).expect("a walk not yet started");
        reach.bare = names;
        reach.bare_dotted = dotted;
        self
    }

    /// The walk keeps to `guard`: a folder below which it keeps nothing is given and not read. A rule whose patterns do not
    /// compile is the caller's error.
    pub fn guard(mut self, guard: Option<&mixdog_core_api::domain::fs::NameGuard>) -> Result<Self, regex::Error> {
        Arc::get_mut(&mut self.reach).expect("a walk not yet started").guard = guard.map(Guard::of).transpose()?;
        Ok(self)
    }

    /// `dir`'s listing at `depth`, made on this thread, its entries judged as the walk reaches them ([`Frame`]).
    fn list_here(&mut self, dir: &mut Decision, depth: usize) -> io::Result<Frame> {
        let raw = self.reach.list(&mut self.rules, dir, depth)?;
        Ok(Frame { given: Vec::new().into_iter(), raw: Some(raw) })
    }

    /// The next [`QUEUE`](super::QUEUE) of `raw`'s entries, judged on this thread; the folders among them left for any
    /// thread to list.
    fn judge_here(&mut self, raw: &mut Raw) -> std::vec::IntoIter<io::Result<Given>> {
        let Listing { given, folders } = self.reach.judge(&mut self.rules, raw, super::QUEUE);
        if !folders.is_empty() {
            self.ahead.lock().pending.extend(folders.into_iter().map(|folder| (folder.decision.path().to_path_buf(), folder)));
            self.ahead.changed.notify_all();
            self.grow();
        }
        given.into_iter()
    }

    /// The entries of the folder at `path`, which the walk has reached: a helper's listing, waited for while one lists it,
    /// else listed here.
    fn take(&mut self, path: &Path) -> io::Result<Frame> {
        let mut state = self.ahead.lock();
        loop {
            if let Some(listed) = state.listed.remove(path) {
                drop(state);
                self.ahead.changed.notify_all();
                self.grow();
                return listed.map(|given| Frame { given: given.into_iter(), raw: None });
            }
            if let Some(mut folder) = state.pending.remove(path) {
                drop(state);
                return self.list_here(&mut folder.decision, folder.depth);
            }
            state = self.ahead.wait(state);
        }
    }

    /// Starts a helper for each folder no thread has begun to list and no helper is alive for, the walk's next left to
    /// it ([`next_folder`]), while a helper could start one, in the places the producer's scheduler gives: only once the
    /// producer is bound and every call below the root reads on the root's volume.
    fn grow(&self) {
        if !self.reach.helped {
            return;
        }
        let wanted = {
            let state = self.ahead.lock();
            if self.ahead.over() || !state.room() {
                return;
            }
            state.pending.len().saturating_sub(1 + state.helpers)
        };
        if wanted == 0 {
            return;
        }
        let (ticket, hold) = {
            let volumes = locked(&self.reach.volumes);
            if !volumes.single() {
                return;
            }
            (volumes.ticket.clone(), volumes.hold.upgrade())
        };
        let (Some(ticket), Some(hold)) = (ticket, hold) else { return };
        let Some(producers) = locked(&ticket.owner).clone() else { return };
        let places = producers.read_places(&ticket, wanted);
        if places.is_empty() {
            return;
        }
        let crew: Arc<dyn super::Crew> = self.ahead.clone();
        // A helper waiting for a folder is woken when a search starts waiting for a slot, and gives its place back.
        producers.watch(crew.clone());
        for id in places {
            let helper = Helper { reach: self.reach.clone(), ahead: self.ahead.clone(), rules: self.rules.clone(), crowded: producers.crowded.clone() };
            let end = super::ReaderEnd::new(&ticket, &crew, id).holding(hold.clone());
            super::spawn_reader(&ticket, end, "mixdog-fs-walk", move || helper.run());
            #[cfg(test)]
            producers.helpers_started.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let helpers = {
            let state = self.ahead.lock();
            self.ahead.over.store(true, Ordering::SeqCst);
            self.ahead.changed.notify_all();
            state.helpers
        };
        // A helper's call nothing waits for any more is cancelled, so the place it holds is free as soon as it returns.
        if helpers > 0
            && let Some(ticket) = locked(&self.reach.volumes).ticket.clone()
        {
            super::cancel_io::readers_until_ended(ticket);
        }
    }
}

/// [`mixdog_core_api::domain::fs::NameGuard`] with its patterns compiled.
struct Guard {
    whole: Option<regex::Regex>,
    rest: Option<regex::Regex>,
    fragment: Option<String>,
    path: bool,
    noise: Vec<String>,
    dotted: bool,
}

impl Guard {
    fn of(rule: &mixdog_core_api::domain::fs::NameGuard) -> Result<Self, regex::Error> {
        let compile = |source: &Option<String>| source.as_deref().map(regex::Regex::new).transpose();
        Ok(Self {
            whole: compile(&rule.whole)?,
            rest: compile(&rule.rest)?,
            fragment: rule.fragment.clone(),
            path: rule.path,
            noise: rule.noise.clone(),
            dotted: rule.dotted,
        })
    }

    /// Whether the folder at `dir` fails the ancestor rule, read over its components below `root` as the caller reads them.
    fn fails(&self, root: &Path, dir: &Path) -> bool {
        let Ok(rel) = dir.strip_prefix(root) else { return false };
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let Some(own) = parts.last() else { return false };
        let subject = if self.path { parts.join("/") } else { own.clone() };
        let named = match (&self.whole, &self.fragment) {
            (Some(whole), _) => whole.is_match(&subject) || self.rest.as_ref().is_some_and(|rest| rest.is_match(&subject)),
            (None, Some(fragment)) => subject.to_lowercase().contains(fragment.as_str()),
            (None, None) => false,
        };
        let inside_noise = parts[..parts.len() - 1]
            .iter()
            .any(|part| self.noise.iter().any(|noise| if cfg!(windows) { noise.eq_ignore_ascii_case(part) } else { noise == part }));
        let hidden = self.dotted && own.starts_with('.');
        !named && (inside_noise || hidden)
    }
}

impl Iterator for Tree {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<io::Result<Entry>> {
        if !self.started {
            self.started = true;
            let mut root = Decision::root(self.reach.root.clone());
            let (kind, dir) = match gate::probe(&*self.reach.dirs, &self.reach.volumes, &mut root, Call::Root) {
                Ok(Told::Root(kind, dir)) => (kind, dir),
                Ok(_) => unreachable!("the root is told the root"),
                Err(error) => return Some(Err(error)),
            };
            // A folder the walk cannot read is an error in its place, as walkdir gives it.
            if dir {
                match self.list_here(&mut root, 1) {
                    Ok(frame) => self.stack.push(frame),
                    Err(error) => return Some(Err(error)),
                }
            }
            return Some(Ok(Entry { path: root.into_path(), kind, modified: None, depth: 0 }));
        }
        loop {
            let depth = self.stack.len();
            let frame = self.stack.last_mut()?;
            let Some(item) = frame.given.next() else {
                match frame.raw.take() {
                    Some(mut raw) if raw.entries.len() > 0 => {
                        let given = self.judge_here(&mut raw);
                        let frame = self.stack.last_mut().expect("the folder just judged");
                        frame.given = given;
                        frame.raw = Some(raw);
                    }
                    _ => {
                        self.stack.pop();
                    }
                }
                continue;
            };
            let Given { path, kind, modified, enters } = match item {
                Ok(given) => given,
                Err(error) => return Some(Err(error)),
            };
            if enters {
                match self.take(&path) {
                    Ok(frame) => self.stack.push(frame),
                    Err(error) => return Some(Err(error)),
                }
            }
            return Some(Ok(Entry { path, kind, modified, depth }));
        }
    }
}
